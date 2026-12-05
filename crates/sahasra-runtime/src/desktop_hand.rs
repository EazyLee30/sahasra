//! Supervised OS desktop GUI Hand with enclave policy enforcement, deterministic mock
//! backend, and safety-gated native OS backend.
//!
//! [`DesktopHand`] wraps an [`EnclaveConfig`] and a pluggable [`DesktopBackend`] to enforce
//! [`EnclavePolicyMode::HumanOnly`] and [`EnclavePolicyMode::Supervised`] approval gates
//! before any desktop inspection or input action reaches the backend.

use std::collections::BTreeMap;
#[cfg(target_os = "macos")]
use std::process::Stdio;
use std::sync::{Arc, Mutex, PoisonError};
#[cfg(target_os = "macos")]
use std::time::Duration;
use std::time::Instant;

use async_trait::async_trait;
use sahasra_core::{
    CallerSource, EnclaveConfig, EnclavePolicyMode, HandId, SahasraError, SahasraResult,
};
use serde::{Deserialize, Serialize};
#[cfg(target_os = "macos")]
use tokio::process::Command;
use tracing::{debug, warn};

/// Bounded timeout applied to read-only macOS `osascript` probes.
#[cfg(target_os = "macos")]
const OSASCRIPT_TIMEOUT: Duration = Duration::from_secs(5);

#[cfg(target_os = "macos")]
const LIST_WINDOWS_JXA: &str = r#"
function isPermError(err) {
  const msg = String(err).toLowerCase();
  return msg.includes("1002")
    || msg.includes("25211")
    || msg.includes("1743")
    || msg.includes("assistive")
    || msg.includes("not authorized")
    || msg.includes("accessibility");
}
function run() {
  const se = Application("System Events");
  const procs = se.applicationProcesses.whose({ backgroundOnly: false })();
  const out = [];
  let idx = 0;
  for (const proc of procs) {
    let appName = "";
    let frontmost = false;
    try {
      appName = String(proc.name());
      frontmost = Boolean(proc.frontmost());
    } catch (err) {
      if (isPermError(err)) { throw err; }
      continue;
    }
    let wins = [];
    try {
      wins = proc.windows();
    } catch (err) {
      if (isPermError(err)) { throw err; }
      continue;
    }
    for (let wIdx = 0; wIdx < wins.length; wIdx++) {
      const win = wins[wIdx];
      let title = "";
      let pos = [0, 0];
      let size = [0, 0];
      try { title = String(win.name() || ""); } catch (err) { if (isPermError(err)) { throw err; } }
      try { pos = win.position(); } catch (err) { if (isPermError(err)) { throw err; } }
      try { size = win.size(); } catch (err) { if (isPermError(err)) { throw err; } }
      out.push({
        window_id: appName + ":" + idx,
        app_name: appName,
        title: title,
        bounds: {
          x: Math.trunc(Number(pos[0]) || 0),
          y: Math.trunc(Number(pos[1]) || 0),
          width: Math.max(0, Math.trunc(Number(size[0]) || 0)),
          height: Math.max(0, Math.trunc(Number(size[1]) || 0))
        },
        focused: frontmost && wIdx === 0
      });
      idx += 1;
    }
  }
  return JSON.stringify(out);
}
"#;

#[cfg(target_os = "macos")]
const READ_ACCESSIBILITY_TREE_JXA: &str = r#"
function isPermError(err) {
  const msg = String(err).toLowerCase();
  return msg.includes("1002")
    || msg.includes("25211")
    || msg.includes("1743")
    || msg.includes("assistive")
    || msg.includes("not authorized")
    || msg.includes("accessibility");
}
function run(argv) {
  const appName = argv[0] || "";
  const parsedDepth = parseInt(argv[1] || "2", 10);
  const maxDepth = Math.max(0, Math.min(16, Number.isNaN(parsedDepth) ? 0 : parsedDepth));
  const se = Application("System Events");
  const procs = se.applicationProcesses.whose({ name: appName })();
  if (procs.length === 0) {
    throw new Error("desktop application not found: " + appName);
  }
  function walk(elem, depth) {
    let role = "AXUnknown";
    let name = "";
    let title = "";
    try { role = String(elem.role() || "AXUnknown"); } catch (err) { if (isPermError(err)) { throw err; } }
    try { name = String(elem.name() || ""); } catch (err) { if (isPermError(err)) { throw err; } }
    try { title = String(elem.title() || ""); } catch (err) { if (isPermError(err)) { throw err; } }
    const node = { role: role, name: name, title: title, children: [] };
    if (depth >= maxDepth) {
      return node;
    }
    let kids = [];
    try { kids = elem.uiElements(); } catch (err) { if (isPermError(err)) { throw err; } }
    const limit = Math.min(kids.length, 64);
    for (let i = 0; i < limit; i++) {
      node.children.push(walk(kids[i], depth + 1));
    }
    if (kids.length > limit) {
      node.truncated = true;
    }
    return node;
  }
  const proc = procs[0];
  const root = { role: "AXApplication", name: appName, children: [] };
  if (maxDepth > 0) {
    const wins = proc.windows();
    const winLimit = Math.min(wins.length, 16);
    for (let i = 0; i < winLimit; i++) {
      root.children.push(walk(wins[i], 1));
    }
    if (wins.length > winLimit) {
      root.truncated = true;
    }
  }
  return JSON.stringify(root);
}
"#;

#[cfg(target_os = "macos")]
const FOCUS_WINDOW_JXA: &str = r#"
function run(argv) {
  const appName = argv[0] || "";
  if (!appName) {
    throw new Error("focus_window requires a non-empty app_name");
  }
  const app = Application(appName);
  app.activate();
  return JSON.stringify({ focused_app: appName, activated: true });
}
"#;

const CG_EVENT_FLAG_MASK_SHIFT: u64 = 0x0002_0000;
const CG_EVENT_FLAG_MASK_CONTROL: u64 = 0x0004_0000;
const CG_EVENT_FLAG_MASK_ALTERNATE: u64 = 0x0008_0000;
const CG_EVENT_FLAG_MASK_COMMAND: u64 = 0x0010_0000;
#[cfg(target_os = "macos")]
const MACOS_UTF16_CHUNK_UNITS: usize = 16;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum MacosMouseButton {
    Left,
    Right,
    Middle,
}

impl MacosMouseButton {
    #[cfg(target_os = "macos")]
    const fn canonical_name(self) -> &'static str {
        match self {
            Self::Left => "left",
            Self::Right => "right",
            Self::Middle => "middle",
        }
    }

    #[cfg(target_os = "macos")]
    const fn cg_event_types_and_button(self) -> (u32, u32, u32) {
        match self {
            // kCGEventLeftMouseDown (1), kCGEventLeftMouseUp (2), kCGMouseButtonLeft (0)
            Self::Left => (1, 2, 0),
            // kCGEventRightMouseDown (3), kCGEventRightMouseUp (4), kCGMouseButtonRight (1)
            Self::Right => (3, 4, 1),
            // kCGEventOtherMouseDown (25), kCGEventOtherMouseUp (26), kCGMouseButtonCenter (2)
            Self::Middle => (25, 26, 2),
        }
    }
}

fn parse_macos_mouse_button(button: &str) -> SahasraResult<MacosMouseButton> {
    let normalized = button.trim().to_ascii_lowercase();
    match normalized.as_str() {
        "left" => Ok(MacosMouseButton::Left),
        "right" => Ok(MacosMouseButton::Right),
        "middle" => Ok(MacosMouseButton::Middle),
        "" => Err(SahasraError::InvalidConfig(
            "click requires a non-empty button (`left`, `right`, or `middle`)".to_owned(),
        )),
        other => Err(SahasraError::InvalidConfig(format!(
            "unsupported mouse button `{other}`; expected `left`, `right`, or `middle`"
        ))),
    }
}

#[cfg(any(target_os = "macos", test))]
fn validate_click_coordinates(x: f64, y: f64) -> SahasraResult<(f64, f64)> {
    if !x.is_finite() || !y.is_finite() {
        return Err(SahasraError::InvalidConfig(format!(
            "click coordinates must be finite numbers (got x={x}, y={y})"
        )));
    }
    Ok((x, y))
}

#[cfg(any(target_os = "macos", test))]
fn split_utf16_chunks(text: &str, max_units: usize) -> Vec<Vec<u16>> {
    let limit = max_units.max(2);
    let mut chunks = Vec::new();
    let mut current: Vec<u16> = Vec::new();
    let mut buf = [0_u16; 2];

    for ch in text.chars() {
        let encoded = ch.encode_utf16(&mut buf);
        if !current.is_empty() && current.len() + encoded.len() > limit {
            chunks.push(std::mem::take(&mut current));
        }
        current.extend_from_slice(encoded);
    }

    if !current.is_empty() {
        chunks.push(current);
    }
    chunks
}

/// Maps a logical key name (for example `"Return"`, `"Tab"`, `"ArrowUp"`, `"a"`, `"F5"`) to its
/// macOS Carbon/CoreGraphics virtual keycode (`CGKeyCode`).
pub fn macos_keycode_for_name(key: &str) -> Option<u16> {
    if key == " " {
        return Some(0x31);
    }
    let normalized = key.trim().to_ascii_lowercase();
    match normalized.as_str() {
        // Control & editing keys (HIToolbox/Events.h)
        "return" | "enter" | "kp_enter" => Some(0x24),
        "tab" => Some(0x30),
        "space" | "spacebar" => Some(0x31),
        "backspace" | "bs" => Some(0x33),
        "escape" | "esc" => Some(0x35),
        "home" => Some(0x73),
        "pageup" | "page_up" | "pgup" => Some(0x74),
        "delete" | "del" | "forwarddelete" | "forward_delete" => Some(0x75),
        "end" => Some(0x77),
        "pagedown" | "page_down" | "pgdn" => Some(0x79),
        "arrowleft" | "arrow_left" | "left" => Some(0x7B),
        "arrowright" | "arrow_right" | "right" => Some(0x7C),
        "arrowdown" | "arrow_down" | "down" => Some(0x7D),
        "arrowup" | "arrow_up" | "up" => Some(0x7E),
        // ANSI letters
        "a" => Some(0x00),
        "s" => Some(0x01),
        "d" => Some(0x02),
        "f" => Some(0x03),
        "h" => Some(0x04),
        "g" => Some(0x05),
        "z" => Some(0x06),
        "x" => Some(0x07),
        "c" => Some(0x08),
        "v" => Some(0x09),
        "b" => Some(0x0B),
        "q" => Some(0x0C),
        "w" => Some(0x0D),
        "e" => Some(0x0E),
        "r" => Some(0x0F),
        "y" => Some(0x10),
        "t" => Some(0x11),
        "o" => Some(0x1F),
        "u" => Some(0x20),
        "i" => Some(0x22),
        "p" => Some(0x23),
        "l" => Some(0x25),
        "j" => Some(0x26),
        "k" => Some(0x28),
        "n" => Some(0x2D),
        "m" => Some(0x2E),
        // ANSI digits
        "1" => Some(0x12),
        "2" => Some(0x13),
        "3" => Some(0x14),
        "4" => Some(0x15),
        "6" => Some(0x16),
        "5" => Some(0x17),
        "9" => Some(0x19),
        "7" => Some(0x1A),
        "8" => Some(0x1C),
        "0" => Some(0x1D),
        // Function keys F1-F12
        "f1" => Some(0x7A),
        "f2" => Some(0x78),
        "f3" => Some(0x63),
        "f4" => Some(0x76),
        "f5" => Some(0x60),
        "f6" => Some(0x61),
        "f7" => Some(0x62),
        "f8" => Some(0x64),
        "f9" => Some(0x65),
        "f10" => Some(0x6D),
        "f11" => Some(0x67),
        "f12" => Some(0x6F),
        // Common ANSI punctuation
        "=" | "equal" => Some(0x18),
        "-" | "minus" => Some(0x1B),
        "]" | "bracketright" => Some(0x1E),
        "[" | "bracketleft" => Some(0x21),
        "'" | "quote" => Some(0x27),
        ";" | "semicolon" => Some(0x29),
        "\\" | "backslash" => Some(0x2A),
        "," | "comma" => Some(0x2B),
        "/" | "slash" => Some(0x2C),
        "." | "period" => Some(0x2F),
        "`" | "backquote" => Some(0x32),
        _ => None,
    }
}

fn single_macos_modifier_flag(modifier: &str) -> Option<u64> {
    match modifier.trim().to_ascii_lowercase().as_str() {
        "cmd" | "command" | "meta" | "super" => Some(CG_EVENT_FLAG_MASK_COMMAND),
        "ctrl" | "control" => Some(CG_EVENT_FLAG_MASK_CONTROL),
        "alt" | "option" | "opt" => Some(CG_EVENT_FLAG_MASK_ALTERNATE),
        "shift" => Some(CG_EVENT_FLAG_MASK_SHIFT),
        _ => None,
    }
}

/// Converts a slice of logical modifier names (`"cmd"`, `"ctrl"`, `"alt"`, `"shift"`, etc.) into
/// a macOS CoreGraphics `CGEventFlags` bitmask.
pub fn macos_modifier_flags(modifiers: &[String]) -> u64 {
    modifiers.iter().fold(0_u64, |acc, modifier| {
        acc | single_macos_modifier_flag(modifier).unwrap_or(0)
    })
}

fn validate_macos_modifiers(modifiers: &[String]) -> SahasraResult<u64> {
    let mut flags = 0_u64;
    for modifier in modifiers {
        let trimmed = modifier.trim();
        if trimmed.is_empty() {
            continue;
        }
        let Some(bit) = single_macos_modifier_flag(trimmed) else {
            return Err(SahasraError::InvalidConfig(format!(
                "unsupported macOS key modifier `{trimmed}`; expected cmd, ctrl, alt/option, or shift"
            )));
        };
        flags |= bit;
    }
    Ok(flags)
}

#[cfg(target_os = "macos")]
#[allow(unsafe_code)]
mod macos_native {
    use std::ffi::c_void;
    use std::ptr;

    use sahasra_core::{SahasraError, SahasraResult};

    use super::{MACOS_UTF16_CHUNK_UNITS, MacosMouseButton, split_utf16_chunks};

    const CG_HID_EVENT_TAP: u32 = 0;

    #[repr(C)]
    #[derive(Debug, Clone, Copy)]
    struct CGPoint {
        x: f64,
        y: f64,
    }

    #[link(name = "ApplicationServices", kind = "framework")]
    unsafe extern "C" {
        fn AXIsProcessTrusted() -> u8;
    }

    #[link(name = "CoreFoundation", kind = "framework")]
    unsafe extern "C" {
        fn CFRelease(cf: *const c_void);
    }

    #[link(name = "CoreGraphics", kind = "framework")]
    unsafe extern "C" {
        fn CGEventCreateMouseEvent(
            source: *const c_void,
            mouse_type: u32,
            mouse_cursor_position: CGPoint,
            mouse_button: u32,
        ) -> *mut c_void;

        fn CGEventCreateKeyboardEvent(
            source: *const c_void,
            virtual_key: u16,
            key_down: bool,
        ) -> *mut c_void;

        fn CGEventKeyboardSetUnicodeString(
            event: *mut c_void,
            string_length: usize,
            unicode_string: *const u16,
        );

        fn CGEventSetFlags(event: *mut c_void, flags: u64);

        fn CGEventPost(tap: u32, event: *mut c_void);
    }

    struct CfEventGuard(*mut c_void);

    impl CfEventGuard {
        fn new(ptr: *mut c_void, context: &str) -> SahasraResult<Self> {
            if ptr.is_null() {
                return Err(SahasraError::ProtocolError(format!(
                    "CoreGraphics failed to allocate CGEvent for {context}"
                )));
            }
            Ok(Self(ptr))
        }

        const fn as_ptr(&self) -> *mut c_void {
            self.0
        }
    }

    impl Drop for CfEventGuard {
        fn drop(&mut self) {
            if !self.0.is_null() {
                // SAFETY: `self.0` was created by a CoreGraphics `CGEventCreate*` function and
                // is owned uniquely by this guard until drop.
                unsafe {
                    CFRelease(self.0.cast_const());
                }
            }
        }
    }

    pub(super) fn ensure_accessibility_trusted() -> SahasraResult<()> {
        // SAFETY: `AXIsProcessTrusted` takes no arguments and returns a C `Boolean` (`0` or `1`).
        let trusted = unsafe { AXIsProcessTrusted() != 0 };
        if !trusted {
            return Err(SahasraError::PolicyDenied(
                "macOS Accessibility permission is required for live desktop input: grant access in System Settings > Privacy & Security > Accessibility".to_owned(),
            ));
        }
        Ok(())
    }

    pub(super) fn post_mouse_click(x: f64, y: f64, button: MacosMouseButton) -> SahasraResult<()> {
        let (down_type, up_type, cg_button) = button.cg_event_types_and_button();
        let point = CGPoint { x, y };

        // SAFETY: Passing `NULL` event source is explicitly documented by CoreGraphics to use
        // default state; the returned `CGEventRef` is checked for null and released on drop.
        let down = CfEventGuard::new(
            unsafe { CGEventCreateMouseEvent(ptr::null(), down_type, point, cg_button) },
            "mouse_down",
        )?;
        let up = CfEventGuard::new(
            unsafe { CGEventCreateMouseEvent(ptr::null(), up_type, point, cg_button) },
            "mouse_up",
        )?;

        // SAFETY: Both `down` and `up` are valid non-null `CGEventRef` handles.
        unsafe {
            CGEventPost(CG_HID_EVENT_TAP, down.as_ptr());
            CGEventPost(CG_HID_EVENT_TAP, up.as_ptr());
        }
        Ok(())
    }

    pub(super) fn post_unicode_text(text: &str) -> SahasraResult<usize> {
        let chunks = split_utf16_chunks(text, MACOS_UTF16_CHUNK_UNITS);
        let mut units_posted = 0usize;

        for chunk in chunks {
            // SAFETY: Valid `CGEventCreateKeyboardEvent` calls with null source and checked output.
            let down = CfEventGuard::new(
                unsafe { CGEventCreateKeyboardEvent(ptr::null(), 0, true) },
                "unicode_key_down",
            )?;
            let up = CfEventGuard::new(
                unsafe { CGEventCreateKeyboardEvent(ptr::null(), 0, false) },
                "unicode_key_up",
            )?;

            // SAFETY: `chunk.as_ptr()` points to `chunk.len()` valid `u16` UTF-16 code units for
            // the duration of `CGEventKeyboardSetUnicodeString`, which copies the buffer into the
            // event before returning.
            unsafe {
                CGEventKeyboardSetUnicodeString(down.as_ptr(), chunk.len(), chunk.as_ptr());
                CGEventPost(CG_HID_EVENT_TAP, down.as_ptr());
                CGEventKeyboardSetUnicodeString(up.as_ptr(), chunk.len(), chunk.as_ptr());
                CGEventPost(CG_HID_EVENT_TAP, up.as_ptr());
            }
            units_posted = units_posted.saturating_add(chunk.len());
        }

        Ok(units_posted)
    }

    pub(super) fn post_key_press(keycode: u16, flags: u64) -> SahasraResult<()> {
        // SAFETY: Valid `CGEventCreateKeyboardEvent` calls with null source and checked output.
        let down = CfEventGuard::new(
            unsafe { CGEventCreateKeyboardEvent(ptr::null(), keycode, true) },
            "key_down",
        )?;
        let up = CfEventGuard::new(
            unsafe { CGEventCreateKeyboardEvent(ptr::null(), keycode, false) },
            "key_up",
        )?;

        // SAFETY: Both `down` and `up` are valid non-null `CGEventRef` handles.
        unsafe {
            if flags != 0 {
                CGEventSetFlags(down.as_ptr(), flags);
                CGEventSetFlags(up.as_ptr(), flags);
            }
            CGEventPost(CG_HID_EVENT_TAP, down.as_ptr());
            CGEventPost(CG_HID_EVENT_TAP, up.as_ptr());
        }
        Ok(())
    }
}

/// Screen-space bounding rectangle of a desktop window or UI element.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct DesktopRect {
    /// Horizontal screen coordinate of the top-left corner in pixels.
    pub x: i32,
    /// Vertical screen coordinate of the top-left corner in pixels.
    pub y: i32,
    /// Width of the rectangle in pixels.
    pub width: u32,
    /// Height of the rectangle in pixels.
    pub height: u32,
}

/// Snapshot metadata for a single visible desktop application window.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DesktopWindowInfo {
    /// Stable backend-assigned identifier for the window.
    pub window_id: String,
    /// Owning application name (for example `"Notes"` or `"Safari"`).
    pub app_name: String,
    /// Window title text.
    pub title: String,
    /// Screen-space bounding rectangle of the window.
    pub bounds: DesktopRect,
    /// `true` when this window currently holds desktop input focus.
    pub focused: bool,
}

/// Structured desktop GUI inspection or input action executed by a [`DesktopHand`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum DesktopAction {
    /// Enumerates visible windows across desktop applications.
    ListWindows,
    /// Brings a window belonging to `app_name` to the foreground.
    FocusWindow {
        /// Target application name to focus.
        app_name: String,
    },
    /// Performs a pointer click at screen coordinates `(x, y)` using `button`.
    Click {
        /// Horizontal screen coordinate in pixels.
        x: i32,
        /// Vertical screen coordinate in pixels.
        y: i32,
        /// Pointer button identifier (for example `"left"`, `"right"`, `"middle"`).
        button: String,
    },
    /// Types literal text into the currently focused desktop target.
    TypeText {
        /// UTF-8 text payload to type.
        text: String,
    },
    /// Presses a logical keyboard key with optional modifier keys held.
    PressKey {
        /// Key identifier (for example `"Enter"`, `"Tab"`, `"c"`).
        key: String,
        /// Optional modifier keys (for example `["cmd", "shift"]`).
        #[serde(default)]
        modifiers: Vec<String>,
    },
    /// Reads a depth-bounded accessibility tree for `app_name`.
    ReadAccessibilityTree {
        /// Target application name whose accessibility hierarchy should be inspected.
        app_name: String,
        /// Maximum child traversal depth (`0` returns only the root node).
        max_depth: u32,
    },
}

impl DesktopAction {
    /// Returns the canonical `snake_case` wire discriminator for this action.
    pub const fn kind_str(&self) -> &'static str {
        match self {
            Self::ListWindows => "list_windows",
            Self::FocusWindow { .. } => "focus_window",
            Self::Click { .. } => "click",
            Self::TypeText { .. } => "type_text",
            Self::PressKey { .. } => "press_key",
            Self::ReadAccessibilityTree { .. } => "read_accessibility_tree",
        }
    }

    /// Returns `true` for state-mutating input actions (`Click`, `TypeText`, `PressKey`)
    /// and `false` for non-mutating inspection/navigation actions (`ListWindows`,
    /// `FocusWindow`, `ReadAccessibilityTree`).
    pub const fn is_mutating(&self) -> bool {
        matches!(
            self,
            Self::Click { .. } | Self::TypeText { .. } | Self::PressKey { .. }
        )
    }
}

/// Structured outcome returned after executing a [`DesktopAction`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DesktopActionResult {
    /// Identifier of the Hand that executed the action.
    pub hand_id: HandId,
    /// Canonical `snake_case` action kind matching [`DesktopAction::kind_str`].
    pub action_kind: String,
    /// `true` when the action completed successfully.
    pub ok: bool,
    /// Human-readable one-line summary of the action result.
    pub summary: String,
    /// Relevant window snapshots returned by the action (populated for window queries).
    pub windows: Vec<DesktopWindowInfo>,
    /// Action-specific structured JSON payload (such as an accessibility tree or click receipt).
    pub data: serde_json::Value,
    /// Measured execution latency in milliseconds.
    pub latency_ms: u64,
}

/// Pluggable execution backend for OS desktop inspection and GUI automation.
#[async_trait]
pub trait DesktopBackend: Send + Sync + std::fmt::Debug {
    /// Executes a single [`DesktopAction`] on behalf of `hand_id`.
    async fn execute_action(
        &self,
        hand_id: &HandId,
        action: &DesktopAction,
    ) -> SahasraResult<DesktopActionResult>;

    /// Returns `true` when this backend targets the live host OS desktop rather than
    /// an in-memory test double.
    fn is_live_os_backend(&self) -> bool {
        false
    }
}

#[derive(Debug, Default)]
struct MockDesktopState {
    windows: Vec<DesktopWindowInfo>,
    focused_app: Option<String>,
    recorded_actions: Vec<DesktopAction>,
    recorded_clicks: Vec<(i32, i32, String)>,
    typed_texts: Vec<String>,
    pressed_keys: Vec<(String, Vec<String>)>,
    accessibility_trees: BTreeMap<String, serde_json::Value>,
}

/// Deterministic stateful in-memory [`DesktopBackend`] for unit and integration testing.
#[derive(Debug, Clone, Default)]
pub struct MockDesktopBackend {
    state: Arc<Mutex<MockDesktopState>>,
}

impl MockDesktopBackend {
    /// Creates an empty [`MockDesktopBackend`] with no windows or recorded actions.
    pub fn new() -> Self {
        Self::default()
    }

    /// Creates a [`MockDesktopBackend`] pre-populated with `windows`.
    ///
    /// If any window has `focused == true`, [`Self::focused_app`] is initialized to the
    /// first focused window's `app_name`.
    pub fn with_windows(windows: Vec<DesktopWindowInfo>) -> Self {
        let focused_app = windows
            .iter()
            .find(|win| win.focused)
            .map(|win| win.app_name.clone());
        Self {
            state: Arc::new(Mutex::new(MockDesktopState {
                windows,
                focused_app,
                ..MockDesktopState::default()
            })),
        }
    }

    /// Registers a mock accessibility tree JSON payload for `app_name`.
    pub fn set_accessibility_tree(&self, app_name: impl Into<String>, tree: serde_json::Value) {
        let mut guard = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        guard.accessibility_trees.insert(app_name.into(), tree);
    }

    /// Returns a cloned snapshot of all currently tracked windows.
    pub fn windows(&self) -> Vec<DesktopWindowInfo> {
        let guard = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        guard.windows.clone()
    }

    /// Returns the name of the currently focused application, if any.
    pub fn focused_app(&self) -> Option<String> {
        let guard = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        guard.focused_app.clone()
    }

    /// Returns all [`DesktopAction`] values executed by this mock backend in order.
    pub fn recorded_actions(&self) -> Vec<DesktopAction> {
        let guard = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        guard.recorded_actions.clone()
    }

    /// Returns all recorded pointer clicks as `(x, y, button)` tuples.
    pub fn recorded_clicks(&self) -> Vec<(i32, i32, String)> {
        let guard = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        guard.recorded_clicks.clone()
    }

    /// Returns all text payloads recorded via [`DesktopAction::TypeText`].
    pub fn typed_texts(&self) -> Vec<String> {
        let guard = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        guard.typed_texts.clone()
    }

    /// Returns all key presses recorded via [`DesktopAction::PressKey`] as `(key, modifiers)`.
    pub fn pressed_keys(&self) -> Vec<(String, Vec<String>)> {
        let guard = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        guard.pressed_keys.clone()
    }

    fn execute_list_windows(
        state: &mut MockDesktopState,
        hand_id: &HandId,
        action: &DesktopAction,
        started: Instant,
    ) -> DesktopActionResult {
        state.recorded_actions.push(action.clone());
        let windows = state.windows.clone();
        let count = windows.len();
        DesktopActionResult {
            hand_id: hand_id.clone(),
            action_kind: action.kind_str().to_owned(),
            ok: true,
            summary: format!("listed {count} desktop window(s)"),
            windows,
            data: serde_json::json!({
                "count": count,
                "focused_app": state.focused_app,
            }),
            latency_ms: elapsed_ms(started),
        }
    }

    fn execute_focus_window(
        state: &mut MockDesktopState,
        hand_id: &HandId,
        action: &DesktopAction,
        app_name: &str,
        started: Instant,
    ) -> SahasraResult<DesktopActionResult> {
        let target = app_name.trim();
        if target.is_empty() {
            return Err(SahasraError::InvalidConfig(
                "focus_window requires a non-empty app_name".to_owned(),
            ));
        }

        let match_idx = state
            .windows
            .iter()
            .position(|win| win.app_name == target)
            .or_else(|| {
                state
                    .windows
                    .iter()
                    .position(|win| win.app_name.eq_ignore_ascii_case(target))
            })
            .ok_or_else(|| {
                SahasraError::ProtocolError(format!(
                    "desktop application `{target}` not found in mock window list"
                ))
            })?;

        for (idx, win) in state.windows.iter_mut().enumerate() {
            win.focused = idx == match_idx;
        }
        let matched_app = state.windows[match_idx].app_name.clone();
        let matched_window_id = state.windows[match_idx].window_id.clone();
        state.focused_app = Some(matched_app.clone());
        state.recorded_actions.push(action.clone());

        Ok(DesktopActionResult {
            hand_id: hand_id.clone(),
            action_kind: action.kind_str().to_owned(),
            ok: true,
            summary: format!("focused desktop application `{matched_app}`"),
            windows: state.windows.clone(),
            data: serde_json::json!({
                "focused_app": matched_app,
                "window_id": matched_window_id,
            }),
            latency_ms: elapsed_ms(started),
        })
    }

    fn execute_click(
        state: &mut MockDesktopState,
        hand_id: &HandId,
        action: &DesktopAction,
        x: i32,
        y: i32,
        button: &str,
        started: Instant,
    ) -> SahasraResult<DesktopActionResult> {
        if button.trim().is_empty() {
            return Err(SahasraError::InvalidConfig(
                "click requires a non-empty button".to_owned(),
            ));
        }
        state.recorded_actions.push(action.clone());
        state.recorded_clicks.push((x, y, button.to_owned()));

        Ok(DesktopActionResult {
            hand_id: hand_id.clone(),
            action_kind: action.kind_str().to_owned(),
            ok: true,
            summary: format!("clicked `{button}` at ({x}, {y})"),
            windows: Vec::new(),
            data: serde_json::json!({
                "x": x,
                "y": y,
                "button": button,
                "focused_app": state.focused_app,
            }),
            latency_ms: elapsed_ms(started),
        })
    }

    fn execute_type_text(
        state: &mut MockDesktopState,
        hand_id: &HandId,
        action: &DesktopAction,
        text: &str,
        started: Instant,
    ) -> DesktopActionResult {
        state.recorded_actions.push(action.clone());
        state.typed_texts.push(text.to_owned());
        let char_count = text.chars().count();

        DesktopActionResult {
            hand_id: hand_id.clone(),
            action_kind: action.kind_str().to_owned(),
            ok: true,
            summary: format!("typed {char_count} character(s)"),
            windows: Vec::new(),
            data: serde_json::json!({
                "text_len": char_count,
                "focused_app": state.focused_app,
            }),
            latency_ms: elapsed_ms(started),
        }
    }

    fn execute_press_key(
        state: &mut MockDesktopState,
        hand_id: &HandId,
        action: &DesktopAction,
        key: &str,
        modifiers: &[String],
        started: Instant,
    ) -> SahasraResult<DesktopActionResult> {
        if key.trim().is_empty() {
            return Err(SahasraError::InvalidConfig(
                "press_key requires a non-empty key".to_owned(),
            ));
        }
        state.recorded_actions.push(action.clone());
        state
            .pressed_keys
            .push((key.to_owned(), modifiers.to_vec()));

        let summary = if modifiers.is_empty() {
            format!("pressed key `{key}`")
        } else {
            format!("pressed key `{}+{key}`", modifiers.join("+"))
        };

        Ok(DesktopActionResult {
            hand_id: hand_id.clone(),
            action_kind: action.kind_str().to_owned(),
            ok: true,
            summary,
            windows: Vec::new(),
            data: serde_json::json!({
                "key": key,
                "modifiers": modifiers,
                "focused_app": state.focused_app,
            }),
            latency_ms: elapsed_ms(started),
        })
    }

    fn execute_read_accessibility_tree(
        state: &mut MockDesktopState,
        hand_id: &HandId,
        action: &DesktopAction,
        app_name: &str,
        max_depth: u32,
        started: Instant,
    ) -> SahasraResult<DesktopActionResult> {
        let target = app_name.trim();
        if target.is_empty() {
            return Err(SahasraError::InvalidConfig(
                "read_accessibility_tree requires a non-empty app_name".to_owned(),
            ));
        }

        state.recorded_actions.push(action.clone());
        let raw_tree = state
            .accessibility_trees
            .get(target)
            .or_else(|| {
                state
                    .accessibility_trees
                    .iter()
                    .find(|(key, _)| key.eq_ignore_ascii_case(target))
                    .map(|(_, val)| val)
            })
            .cloned()
            .unwrap_or_else(|| default_accessibility_tree(target, &state.windows));

        let tree = truncate_accessibility_tree(&raw_tree, max_depth);
        let matching_windows = state
            .windows
            .iter()
            .filter(|win| win.app_name.eq_ignore_ascii_case(target))
            .cloned()
            .collect();

        Ok(DesktopActionResult {
            hand_id: hand_id.clone(),
            action_kind: action.kind_str().to_owned(),
            ok: true,
            summary: format!("read accessibility tree for `{target}` (max_depth={max_depth})"),
            windows: matching_windows,
            data: tree,
            latency_ms: elapsed_ms(started),
        })
    }
}

#[async_trait]
impl DesktopBackend for MockDesktopBackend {
    async fn execute_action(
        &self,
        hand_id: &HandId,
        action: &DesktopAction,
    ) -> SahasraResult<DesktopActionResult> {
        let started = Instant::now();
        let mut guard = self.state.lock().unwrap_or_else(PoisonError::into_inner);

        match action {
            DesktopAction::ListWindows => Ok(Self::execute_list_windows(
                &mut guard, hand_id, action, started,
            )),
            DesktopAction::FocusWindow { app_name } => {
                Self::execute_focus_window(&mut guard, hand_id, action, app_name, started)
            }
            DesktopAction::Click { x, y, button } => {
                Self::execute_click(&mut guard, hand_id, action, *x, *y, button, started)
            }
            DesktopAction::TypeText { text } => Ok(Self::execute_type_text(
                &mut guard, hand_id, action, text, started,
            )),
            DesktopAction::PressKey { key, modifiers } => {
                Self::execute_press_key(&mut guard, hand_id, action, key, modifiers, started)
            }
            DesktopAction::ReadAccessibilityTree {
                app_name,
                max_depth,
            } => Self::execute_read_accessibility_tree(
                &mut guard, hand_id, action, app_name, *max_depth, started,
            ),
        }
    }
}

/// Native host OS [`DesktopBackend`] with fail-closed mutation safety defaults.
///
/// By default (`allow_live_os_mutations == false`), all mutating actions (`Click`,
/// `TypeText`, `PressKey`) and window focus mutations (`FocusWindow`) are immediately
/// denied with [`SahasraError::PolicyDenied`] without spawning any OS subprocess.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct OsDesktopBackend {
    allow_live_os_mutations: bool,
}

impl OsDesktopBackend {
    /// Creates a safe [`OsDesktopBackend`] with `allow_live_os_mutations` disabled (`false`).
    pub const fn new() -> Self {
        Self {
            allow_live_os_mutations: false,
        }
    }

    /// Creates an [`OsDesktopBackend`] with an explicit live-mutation opt-in flag.
    pub const fn with_live_os_mutations(allow_live_os_mutations: bool) -> Self {
        Self {
            allow_live_os_mutations,
        }
    }

    /// Returns whether live OS desktop mutations are opted in on this backend instance.
    #[allow(clippy::trivially_copy_pass_by_ref)]
    pub const fn allow_live_os_mutations(&self) -> bool {
        self.allow_live_os_mutations
    }

    #[cfg(target_os = "macos")]
    async fn list_windows_macos(
        hand_id: &HandId,
        action: &DesktopAction,
    ) -> SahasraResult<DesktopActionResult> {
        let started = Instant::now();
        let stdout = run_osascript_jxa(LIST_WINDOWS_JXA, &[]).await?;
        let windows: Vec<DesktopWindowInfo> =
            serde_json::from_str(stdout.trim()).map_err(|err| {
                SahasraError::ProtocolError(format!(
                    "failed to parse macOS window list JSON for hand `{hand_id}`: {err}"
                ))
            })?;
        let count = windows.len();

        Ok(DesktopActionResult {
            hand_id: hand_id.clone(),
            action_kind: action.kind_str().to_owned(),
            ok: true,
            summary: format!("listed {count} live macOS desktop window(s)"),
            windows,
            data: serde_json::json!({
                "count": count,
                "platform": std::env::consts::OS,
            }),
            latency_ms: elapsed_ms(started),
        })
    }

    #[cfg(target_os = "macos")]
    async fn read_accessibility_tree_macos(
        hand_id: &HandId,
        action: &DesktopAction,
        app_name: &str,
        max_depth: u32,
    ) -> SahasraResult<DesktopActionResult> {
        let target = app_name.trim();
        if target.is_empty() {
            return Err(SahasraError::InvalidConfig(
                "read_accessibility_tree requires a non-empty app_name".to_owned(),
            ));
        }

        let started = Instant::now();
        let depth_arg = max_depth.to_string();
        let stdout =
            run_osascript_jxa(READ_ACCESSIBILITY_TREE_JXA, &[target, depth_arg.as_str()]).await?;
        let raw_tree: serde_json::Value = serde_json::from_str(stdout.trim()).map_err(|err| {
            SahasraError::ProtocolError(format!(
                "failed to parse macOS accessibility tree JSON for `{target}`: {err}"
            ))
        })?;
        let tree = truncate_accessibility_tree(&raw_tree, max_depth);

        Ok(DesktopActionResult {
            hand_id: hand_id.clone(),
            action_kind: action.kind_str().to_owned(),
            ok: true,
            summary: format!(
                "read live macOS accessibility tree for `{target}` (max_depth={max_depth})"
            ),
            windows: Vec::new(),
            data: tree,
            latency_ms: elapsed_ms(started),
        })
    }

    #[cfg(target_os = "macos")]
    async fn focus_window_macos(
        hand_id: &HandId,
        action: &DesktopAction,
        app_name: &str,
    ) -> SahasraResult<DesktopActionResult> {
        let target = app_name.trim();
        if target.is_empty() {
            return Err(SahasraError::InvalidConfig(
                "focus_window requires a non-empty app_name".to_owned(),
            ));
        }

        macos_native::ensure_accessibility_trusted()?;
        let started = Instant::now();
        let stdout = run_osascript_jxa(FOCUS_WINDOW_JXA, &[target]).await?;
        let data: serde_json::Value = serde_json::from_str(stdout.trim()).unwrap_or_else(|_| {
            serde_json::json!({
                "focused_app": target,
                "activated": true,
            })
        });

        Ok(DesktopActionResult {
            hand_id: hand_id.clone(),
            action_kind: action.kind_str().to_owned(),
            ok: true,
            summary: format!("focused live macOS application `{target}`"),
            windows: Vec::new(),
            data,
            latency_ms: elapsed_ms(started),
        })
    }

    #[cfg(target_os = "macos")]
    async fn click_macos(
        hand_id: &HandId,
        action: &DesktopAction,
        x: i32,
        y: i32,
        button: &str,
    ) -> SahasraResult<DesktopActionResult> {
        let parsed_button = parse_macos_mouse_button(button)?;
        let (fx, fy) = validate_click_coordinates(f64::from(x), f64::from(y))?;
        macos_native::ensure_accessibility_trusted()?;

        let started = Instant::now();
        tokio::task::spawn_blocking(move || macos_native::post_mouse_click(fx, fy, parsed_button))
            .await
            .map_err(|err| {
                SahasraError::Internal(format!("macOS CoreGraphics click task join error: {err}"))
            })??;

        let canonical_button = parsed_button.canonical_name();
        Ok(DesktopActionResult {
            hand_id: hand_id.clone(),
            action_kind: action.kind_str().to_owned(),
            ok: true,
            summary: format!("clicked live macOS `{canonical_button}` at ({x}, {y})"),
            windows: Vec::new(),
            data: serde_json::json!({
                "x": x,
                "y": y,
                "button": canonical_button,
                "driver": "coregraphics",
                "platform": std::env::consts::OS,
            }),
            latency_ms: elapsed_ms(started),
        })
    }

    #[cfg(target_os = "macos")]
    async fn type_text_macos(
        hand_id: &HandId,
        action: &DesktopAction,
        text: &str,
    ) -> SahasraResult<DesktopActionResult> {
        macos_native::ensure_accessibility_trusted()?;

        let started = Instant::now();
        let char_count = text.chars().count();
        let owned = text.to_owned();
        let utf16_units = tokio::task::spawn_blocking(move || {
            if owned.is_empty() {
                Ok(0usize)
            } else {
                macos_native::post_unicode_text(&owned)
            }
        })
        .await
        .map_err(|err| {
            SahasraError::Internal(format!(
                "macOS CoreGraphics type_text task join error: {err}"
            ))
        })??;

        Ok(DesktopActionResult {
            hand_id: hand_id.clone(),
            action_kind: action.kind_str().to_owned(),
            ok: true,
            summary: format!("typed {char_count} character(s) via macOS CoreGraphics"),
            windows: Vec::new(),
            data: serde_json::json!({
                "text_len": char_count,
                "utf16_units": utf16_units,
                "driver": "coregraphics",
                "platform": std::env::consts::OS,
            }),
            latency_ms: elapsed_ms(started),
        })
    }

    #[cfg(target_os = "macos")]
    async fn press_key_macos(
        hand_id: &HandId,
        action: &DesktopAction,
        key: &str,
        modifiers: &[String],
    ) -> SahasraResult<DesktopActionResult> {
        let Some(keycode) = macos_keycode_for_name(key) else {
            return Err(SahasraError::InvalidConfig(format!(
                "unsupported macOS key name `{key}`"
            )));
        };
        let flags = validate_macos_modifiers(modifiers)?;
        macos_native::ensure_accessibility_trusted()?;

        let started = Instant::now();
        tokio::task::spawn_blocking(move || macos_native::post_key_press(keycode, flags))
            .await
            .map_err(|err| {
                SahasraError::Internal(format!(
                    "macOS CoreGraphics press_key task join error: {err}"
                ))
            })??;

        let summary = if modifiers.is_empty() {
            format!("pressed live macOS key `{key}`")
        } else {
            format!("pressed live macOS key `{}+{key}`", modifiers.join("+"))
        };

        Ok(DesktopActionResult {
            hand_id: hand_id.clone(),
            action_kind: action.kind_str().to_owned(),
            ok: true,
            summary,
            windows: Vec::new(),
            data: serde_json::json!({
                "key": key,
                "keycode": keycode,
                "modifiers": modifiers,
                "modifier_flags": flags,
                "driver": "coregraphics",
                "platform": std::env::consts::OS,
            }),
            latency_ms: elapsed_ms(started),
        })
    }
}

#[async_trait]
impl DesktopBackend for OsDesktopBackend {
    async fn execute_action(
        &self,
        hand_id: &HandId,
        action: &DesktopAction,
    ) -> SahasraResult<DesktopActionResult> {
        match action {
            DesktopAction::Click { button, .. } => {
                if !self.allow_live_os_mutations {
                    return Err(SahasraError::PolicyDenied(format!(
                        "live OS desktop mutation `{}` for hand `{hand_id}` is disabled (allow_live_os_mutations = false)",
                        action.kind_str()
                    )));
                }
                let _ = parse_macos_mouse_button(button)?;
            }
            DesktopAction::TypeText { .. } => {
                if !self.allow_live_os_mutations {
                    return Err(SahasraError::PolicyDenied(format!(
                        "live OS desktop mutation `{}` for hand `{hand_id}` is disabled (allow_live_os_mutations = false)",
                        action.kind_str()
                    )));
                }
            }
            DesktopAction::PressKey { key, modifiers } => {
                if !self.allow_live_os_mutations {
                    return Err(SahasraError::PolicyDenied(format!(
                        "live OS desktop mutation `{}` for hand `{hand_id}` is disabled (allow_live_os_mutations = false)",
                        action.kind_str()
                    )));
                }
                if key.is_empty() || (key != " " && key.trim().is_empty()) {
                    return Err(SahasraError::InvalidConfig(
                        "press_key requires a non-empty key".to_owned(),
                    ));
                }
                if macos_keycode_for_name(key).is_none() {
                    return Err(SahasraError::InvalidConfig(format!(
                        "unsupported macOS key name `{key}`"
                    )));
                }
                let _ = validate_macos_modifiers(modifiers)?;
            }
            DesktopAction::FocusWindow { app_name } => {
                if !self.allow_live_os_mutations {
                    return Err(SahasraError::PolicyDenied(format!(
                        "live OS desktop `focus_window` for hand `{hand_id}` is disabled (allow_live_os_mutations = false)"
                    )));
                }
                if app_name.trim().is_empty() {
                    return Err(SahasraError::InvalidConfig(
                        "focus_window requires a non-empty app_name".to_owned(),
                    ));
                }
            }
            DesktopAction::ListWindows | DesktopAction::ReadAccessibilityTree { .. } => {}
        }

        #[cfg(target_os = "macos")]
        {
            match action {
                DesktopAction::ListWindows => Self::list_windows_macos(hand_id, action).await,
                DesktopAction::ReadAccessibilityTree {
                    app_name,
                    max_depth,
                } => {
                    Self::read_accessibility_tree_macos(hand_id, action, app_name, *max_depth).await
                }
                DesktopAction::FocusWindow { app_name } => {
                    Self::focus_window_macos(hand_id, action, app_name).await
                }
                DesktopAction::Click { x, y, button } => {
                    Self::click_macos(hand_id, action, *x, *y, button).await
                }
                DesktopAction::TypeText { text } => {
                    Self::type_text_macos(hand_id, action, text).await
                }
                DesktopAction::PressKey { key, modifiers } => {
                    Self::press_key_macos(hand_id, action, key, modifiers).await
                }
            }
        }

        #[cfg(not(target_os = "macos"))]
        {
            Err(SahasraError::ProtocolError(format!(
                "native OS desktop action `{}` for hand `{hand_id}` is not supported on platform `{}`",
                action.kind_str(),
                std::env::consts::OS
            )))
        }
    }

    fn is_live_os_backend(&self) -> bool {
        true
    }
}

/// Enclave-governed OS desktop GUI Hand enforcing caller isolation and supervised approval gates.
#[derive(Debug, Clone)]
pub struct DesktopHand {
    hand_id: HandId,
    enclave: EnclaveConfig,
    backend: Arc<dyn DesktopBackend>,
}

impl DesktopHand {
    /// Constructs a new [`DesktopHand`] bound to `hand_id`, `enclave`, and `backend`.
    pub fn new(hand_id: HandId, enclave: EnclaveConfig, backend: Arc<dyn DesktopBackend>) -> Self {
        Self {
            hand_id,
            enclave,
            backend,
        }
    }

    /// Returns the canonical [`HandId`] of this desktop Hand.
    pub fn hand_id(&self) -> &HandId {
        &self.hand_id
    }

    /// Returns the governing [`EnclaveConfig`] attached to this desktop Hand.
    pub fn enclave(&self) -> &EnclaveConfig {
        &self.enclave
    }

    /// Returns the underlying [`DesktopBackend`] handle.
    pub fn backend(&self) -> &Arc<dyn DesktopBackend> {
        &self.backend
    }

    /// Enforces [`EnclavePolicyMode`] rules before delegating `action` to the backend.
    ///
    /// Enforcement order (always evaluated prior to invoking [`DesktopBackend::execute_action`]):
    /// 1. `HumanOnly` enclaves reject every caller other than [`CallerSource::HumanLocal`] with
    ///    [`SahasraError::PolicyDenied`].
    /// 2. `HumanOnly` enclaves reject mutating actions against live OS backends
    ///    ([`DesktopBackend::is_live_os_backend`] returning `true`) with
    ///    [`SahasraError::PolicyDenied`].
    /// 3. `Supervised` enclaves reject mutating actions when `approved == false` with
    ///    [`SahasraError::PolicyDenied`].
    pub async fn execute(
        &self,
        caller: CallerSource,
        action: &DesktopAction,
        approved: bool,
    ) -> SahasraResult<DesktopActionResult> {
        let enclave_name = &self.enclave.enclave.name;
        let policy_mode = self.enclave.policy.mode;

        if policy_mode == EnclavePolicyMode::HumanOnly && caller != CallerSource::HumanLocal {
            warn!(
                hand_id = %self.hand_id,
                enclave = %enclave_name,
                caller = ?caller,
                action = action.kind_str(),
                "denied desktop action from non-human caller on human_only enclave"
            );
            return Err(SahasraError::PolicyDenied(format!(
                "enclave `{enclave_name}` is `human_only` and denies desktop action `{}` for caller `{caller:?}`",
                action.kind_str()
            )));
        }

        if policy_mode == EnclavePolicyMode::HumanOnly
            && action.is_mutating()
            && self.backend.is_live_os_backend()
        {
            warn!(
                hand_id = %self.hand_id,
                enclave = %enclave_name,
                action = action.kind_str(),
                "denied live OS mutating desktop action on human_only enclave"
            );
            return Err(SahasraError::PolicyDenied(format!(
                "enclave `{enclave_name}` is `human_only` and forbids live OS mutating desktop action `{}`",
                action.kind_str()
            )));
        }

        if policy_mode == EnclavePolicyMode::Supervised && action.is_mutating() && !approved {
            warn!(
                hand_id = %self.hand_id,
                enclave = %enclave_name,
                caller = ?caller,
                action = action.kind_str(),
                "denied unapproved mutating desktop action on supervised enclave"
            );
            return Err(SahasraError::PolicyDenied(format!(
                "enclave `{enclave_name}` is `supervised` and requires explicit human approval for mutating desktop action `{}`",
                action.kind_str()
            )));
        }

        debug!(
            hand_id = %self.hand_id,
            enclave = %enclave_name,
            policy_mode = %policy_mode,
            caller = ?caller,
            action = action.kind_str(),
            approved,
            "dispatching desktop action to backend"
        );

        self.backend.execute_action(&self.hand_id, action).await
    }
}

fn elapsed_ms(started: Instant) -> u64 {
    u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX)
}

fn default_accessibility_tree(app_name: &str, windows: &[DesktopWindowInfo]) -> serde_json::Value {
    let window_nodes: Vec<serde_json::Value> = windows
        .iter()
        .filter(|win| win.app_name.eq_ignore_ascii_case(app_name))
        .map(|win| {
            serde_json::json!({
                "role": "AXWindow",
                "window_id": win.window_id,
                "title": win.title,
                "focused": win.focused,
                "bounds": {
                    "x": win.bounds.x,
                    "y": win.bounds.y,
                    "width": win.bounds.width,
                    "height": win.bounds.height,
                },
                "children": [
                    {
                        "role": "AXGroup",
                        "title": win.title,
                        "children": [
                            {
                                "role": "AXStaticText",
                                "value": win.title,
                                "children": [],
                            }
                        ],
                    }
                ],
            })
        })
        .collect();

    serde_json::json!({
        "role": "AXApplication",
        "name": app_name,
        "children": window_nodes,
    })
}

fn truncate_accessibility_tree(node: &serde_json::Value, max_depth: u32) -> serde_json::Value {
    let serde_json::Value::Object(map) = node else {
        return node.clone();
    };

    let mut cloned = map.clone();
    if let Some(serde_json::Value::Array(children)) = map.get("children") {
        if max_depth == 0 {
            if !children.is_empty() {
                cloned.insert("children".to_owned(), serde_json::Value::Array(Vec::new()));
                cloned.insert("truncated".to_owned(), serde_json::Value::Bool(true));
            }
        } else {
            let next_depth = max_depth - 1;
            let truncated_children = children
                .iter()
                .map(|child| truncate_accessibility_tree(child, next_depth))
                .collect();
            cloned.insert(
                "children".to_owned(),
                serde_json::Value::Array(truncated_children),
            );
        }
    }

    serde_json::Value::Object(cloned)
}

#[cfg(target_os = "macos")]
async fn run_osascript_jxa(script: &str, args: &[&str]) -> SahasraResult<String> {
    let mut command = Command::new("osascript");
    command
        .args(["-l", "JavaScript", "-e", script])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    if !args.is_empty() {
        command.arg("--").args(args);
    }

    let child = command.spawn().map_err(|err| {
        SahasraError::ProtocolError(format!("failed to spawn macOS osascript probe: {err}"))
    })?;

    let output = tokio::time::timeout(OSASCRIPT_TIMEOUT, child.wait_with_output())
        .await
        .map_err(|_elapsed| {
            SahasraError::ProtocolError(format!(
                "macOS osascript probe timed out after {}ms",
                OSASCRIPT_TIMEOUT.as_millis()
            ))
        })?
        .map_err(|err| {
            SahasraError::ProtocolError(format!("failed while waiting on macOS osascript: {err}"))
        })?;

    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        return Err(classify_osascript_error(&stderr, output.status.code()));
    }

    String::from_utf8(output.stdout).map_err(|err| {
        SahasraError::ProtocolError(format!("macOS osascript returned non-UTF-8 output: {err}"))
    })
}

#[cfg(any(target_os = "macos", test))]
fn classify_osascript_error(stderr: &str, exit_code: Option<i32>) -> SahasraError {
    let trimmed = stderr.trim();
    let lower = trimmed.to_ascii_lowercase();
    let is_tcc_denied = lower.contains("not allowed assistive access")
        || lower.contains("assistive access")
        || lower.contains("1002")
        || lower.contains("-1743")
        || lower.contains("not authorized to send apple events")
        || lower.contains("-25211")
        || lower.contains("accessibility permission");

    if is_tcc_denied {
        return SahasraError::PolicyDenied(format!(
            "macOS Accessibility / Automation permission denied by TCC: {trimmed}"
        ));
    }

    let code_label = exit_code.map_or_else(
        || "terminated by signal".to_owned(),
        |code| format!("exit code {code}"),
    );
    let detail = if trimmed.is_empty() {
        "no stderr output"
    } else {
        trimmed
    };
    SahasraError::ProtocolError(format!("macOS osascript failed ({code_label}): {detail}"))
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use std::sync::Arc;

    use sahasra_core::{CallerSource, EnclaveConfig, EnclavePolicyMode, ErrorCode, HandId};

    use super::{
        CG_EVENT_FLAG_MASK_ALTERNATE, CG_EVENT_FLAG_MASK_COMMAND, CG_EVENT_FLAG_MASK_CONTROL,
        CG_EVENT_FLAG_MASK_SHIFT, DesktopAction, DesktopActionResult, DesktopBackend, DesktopHand,
        DesktopRect, DesktopWindowInfo, MacosMouseButton, MockDesktopBackend, OsDesktopBackend,
        classify_osascript_error, macos_keycode_for_name, macos_modifier_flags,
        parse_macos_mouse_button, split_utf16_chunks, validate_click_coordinates,
        validate_macos_modifiers,
    };

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    fn sample_windows() -> Vec<DesktopWindowInfo> {
        vec![
            DesktopWindowInfo {
                window_id: "win-1".to_owned(),
                app_name: "Notes".to_owned(),
                title: "Daily Scratchpad".to_owned(),
                bounds: DesktopRect {
                    x: 100,
                    y: 120,
                    width: 800,
                    height: 600,
                },
                focused: true,
            },
            DesktopWindowInfo {
                window_id: "win-2".to_owned(),
                app_name: "Finder".to_owned(),
                title: "Desktop".to_owned(),
                bounds: DesktopRect {
                    x: 0,
                    y: 25,
                    width: 1280,
                    height: 720,
                },
                focused: false,
            },
        ]
    }

    fn enclave_with_mode(name: &str, mode: EnclavePolicyMode) -> EnclaveConfig {
        let mut enclave = EnclaveConfig::default_for(name);
        enclave.policy.mode = mode;
        enclave
    }

    #[test]
    fn desktop_action_classification_and_serde_roundtrip() -> TestResult {
        let actions = [
            (DesktopAction::ListWindows, "list_windows", false),
            (
                DesktopAction::FocusWindow {
                    app_name: "Notes".to_owned(),
                },
                "focus_window",
                false,
            ),
            (
                DesktopAction::Click {
                    x: 320,
                    y: 240,
                    button: "left".to_owned(),
                },
                "click",
                true,
            ),
            (
                DesktopAction::TypeText {
                    text: "hello sahasra".to_owned(),
                },
                "type_text",
                true,
            ),
            (
                DesktopAction::PressKey {
                    key: "s".to_owned(),
                    modifiers: vec!["cmd".to_owned()],
                },
                "press_key",
                true,
            ),
            (
                DesktopAction::ReadAccessibilityTree {
                    app_name: "Notes".to_owned(),
                    max_depth: 2,
                },
                "read_accessibility_tree",
                false,
            ),
        ];

        for (action, expected_kind, expected_mutating) in actions {
            assert_eq!(action.kind_str(), expected_kind);
            assert_eq!(action.is_mutating(), expected_mutating);

            let raw = serde_json::to_string(&action)?;
            let value: serde_json::Value = serde_json::from_str(&raw)?;
            assert_eq!(value["kind"], expected_kind);

            let decoded: DesktopAction = serde_json::from_str(&raw)?;
            assert_eq!(decoded, action);
        }

        let result = DesktopActionResult {
            hand_id: HandId::new("h-desk-1"),
            action_kind: "list_windows".to_owned(),
            ok: true,
            summary: "listed 2 desktop window(s)".to_owned(),
            windows: sample_windows(),
            data: serde_json::json!({ "count": 2 }),
            latency_ms: 4,
        };
        let encoded_result = serde_json::to_string(&result)?;
        let decoded_result: DesktopActionResult = serde_json::from_str(&encoded_result)?;
        assert_eq!(decoded_result, result);

        Ok(())
    }

    #[tokio::test]
    async fn mock_desktop_backend_handles_windows_and_input_actions() -> TestResult {
        let empty = MockDesktopBackend::new();
        assert!(empty.windows().is_empty());
        assert_eq!(empty.focused_app(), None);

        let backend = MockDesktopBackend::with_windows(sample_windows());
        assert!(!backend.is_live_os_backend());
        assert_eq!(backend.focused_app().as_deref(), Some("Notes"));

        let hand_id = HandId::new("h-desk-mock");

        let listed = backend
            .execute_action(&hand_id, &DesktopAction::ListWindows)
            .await?;
        assert!(listed.ok);
        assert_eq!(listed.action_kind, "list_windows");
        assert_eq!(listed.windows.len(), 2);

        let focused = backend
            .execute_action(
                &hand_id,
                &DesktopAction::FocusWindow {
                    app_name: "Finder".to_owned(),
                },
            )
            .await?;
        assert!(focused.ok);
        assert_eq!(backend.focused_app().as_deref(), Some("Finder"));
        assert!(!backend.windows()[0].focused);
        assert!(backend.windows()[1].focused);

        let missing_err = backend
            .execute_action(
                &hand_id,
                &DesktopAction::FocusWindow {
                    app_name: "NoSuchApp".to_owned(),
                },
            )
            .await
            .unwrap_err();
        assert_eq!(missing_err.code(), ErrorCode::ProtocolError);
        assert_eq!(backend.focused_app().as_deref(), Some("Finder"));

        let click_res = backend
            .execute_action(
                &hand_id,
                &DesktopAction::Click {
                    x: 420,
                    y: 180,
                    button: "left".to_owned(),
                },
            )
            .await?;
        assert!(click_res.ok);
        assert_eq!(
            backend.recorded_clicks(),
            vec![(420, 180, "left".to_owned())]
        );

        let type_res = backend
            .execute_action(
                &hand_id,
                &DesktopAction::TypeText {
                    text: "quarterly report".to_owned(),
                },
            )
            .await?;
        assert!(type_res.ok);
        assert_eq!(backend.typed_texts(), vec!["quarterly report".to_owned()]);

        let key_res = backend
            .execute_action(
                &hand_id,
                &DesktopAction::PressKey {
                    key: "Enter".to_owned(),
                    modifiers: vec!["cmd".to_owned(), "shift".to_owned()],
                },
            )
            .await?;
        assert!(key_res.ok);
        assert_eq!(
            backend.pressed_keys(),
            vec![(
                "Enter".to_owned(),
                vec!["cmd".to_owned(), "shift".to_owned()]
            )]
        );
        assert_eq!(backend.recorded_actions().len(), 5);

        Ok(())
    }

    #[tokio::test]
    async fn mock_desktop_backend_reads_and_truncates_accessibility_trees() -> TestResult {
        let backend = MockDesktopBackend::with_windows(sample_windows());
        let hand_id = HandId::new("h-desk-ax");

        let default_tree = backend
            .execute_action(
                &hand_id,
                &DesktopAction::ReadAccessibilityTree {
                    app_name: "Notes".to_owned(),
                    max_depth: 1,
                },
            )
            .await?;
        assert!(default_tree.ok);
        assert_eq!(default_tree.data["role"], "AXApplication");
        assert_eq!(default_tree.data["children"][0]["role"], "AXWindow");
        assert_eq!(
            default_tree.data["children"][0]["children"],
            serde_json::json!([])
        );
        assert_eq!(
            default_tree.data["children"][0]["truncated"].as_bool(),
            Some(true)
        );

        backend.set_accessibility_tree(
            "Notes",
            serde_json::json!({
                "role": "AXApplication",
                "name": "Notes",
                "children": [{
                    "role": "AXWindow",
                    "title": "Custom",
                    "children": [{
                        "role": "AXButton",
                        "title": "Save",
                        "children": []
                    }]
                }]
            }),
        );
        let depth_zero = backend
            .execute_action(
                &hand_id,
                &DesktopAction::ReadAccessibilityTree {
                    app_name: "Notes".to_owned(),
                    max_depth: 0,
                },
            )
            .await?;
        assert_eq!(depth_zero.data["children"], serde_json::json!([]));
        assert_eq!(depth_zero.data["truncated"].as_bool(), Some(true));

        let depth_two = backend
            .execute_action(
                &hand_id,
                &DesktopAction::ReadAccessibilityTree {
                    app_name: "Notes".to_owned(),
                    max_depth: 2,
                },
            )
            .await?;
        assert_eq!(
            depth_two.data["children"][0]["children"][0]["role"],
            "AXButton"
        );
        assert!(depth_two.data["children"][0].get("truncated").is_none());
        assert_eq!(backend.recorded_actions().len(), 3);

        Ok(())
    }

    #[tokio::test]
    async fn supervised_enclave_requires_approval_only_for_mutating_actions() -> TestResult {
        let backend = MockDesktopBackend::with_windows(sample_windows());
        let hand = DesktopHand::new(
            HandId::new("h-supervised"),
            enclave_with_mode("ops-supervised", EnclavePolicyMode::Supervised),
            Arc::new(backend.clone()),
        );
        assert_eq!(hand.hand_id().as_str(), "h-supervised");
        assert_eq!(hand.enclave().policy.mode, EnclavePolicyMode::Supervised);

        // Non-mutating actions succeed with approved = false.
        let list_res = hand
            .execute(CallerSource::McpAgent, &DesktopAction::ListWindows, false)
            .await?;
        assert!(list_res.ok);

        let ax_res = hand
            .execute(
                CallerSource::McpAgent,
                &DesktopAction::ReadAccessibilityTree {
                    app_name: "Notes".to_owned(),
                    max_depth: 1,
                },
                false,
            )
            .await?;
        assert!(ax_res.ok);

        let focus_res = hand
            .execute(
                CallerSource::ExternalApi,
                &DesktopAction::FocusWindow {
                    app_name: "Finder".to_owned(),
                },
                false,
            )
            .await?;
        assert!(focus_res.ok);

        let mutating_actions = [
            DesktopAction::Click {
                x: 50,
                y: 60,
                button: "left".to_owned(),
            },
            DesktopAction::TypeText {
                text: "secret".to_owned(),
            },
            DesktopAction::PressKey {
                key: "Return".to_owned(),
                modifiers: Vec::new(),
            },
        ];

        // Mutating actions fail with PolicyDenied when approved = false and record nothing.
        for action in &mutating_actions {
            let err = hand
                .execute(CallerSource::McpAgent, action, false)
                .await
                .unwrap_err();
            assert_eq!(err.code(), ErrorCode::PolicyDenied);
        }
        assert!(backend.recorded_clicks().is_empty());
        assert!(backend.typed_texts().is_empty());
        assert!(backend.pressed_keys().is_empty());
        assert_eq!(backend.recorded_actions().len(), 3);

        // The same mutating actions succeed once explicitly approved.
        for action in &mutating_actions {
            let ok_res = hand.execute(CallerSource::McpAgent, action, true).await?;
            assert!(ok_res.ok);
        }
        assert_eq!(backend.recorded_clicks().len(), 1);
        assert_eq!(backend.typed_texts().len(), 1);
        assert_eq!(backend.pressed_keys().len(), 1);
        assert_eq!(backend.recorded_actions().len(), 6);

        Ok(())
    }

    #[tokio::test]
    async fn human_only_enclave_denies_external_callers_and_live_os_mutations() -> TestResult {
        let mock_backend = MockDesktopBackend::with_windows(sample_windows());
        let enclave = enclave_with_mode("personal-vault", EnclavePolicyMode::HumanOnly);
        let mock_hand = DesktopHand::new(
            HandId::new("h-human-mock"),
            enclave.clone(),
            Arc::new(mock_backend.clone()),
        );

        // External callers are always denied on HumanOnly, even for read-only actions + approved.
        for caller in [CallerSource::McpAgent, CallerSource::ExternalApi] {
            let list_err = mock_hand
                .execute(caller, &DesktopAction::ListWindows, true)
                .await
                .unwrap_err();
            assert_eq!(list_err.code(), ErrorCode::PolicyDenied);

            let click_err = mock_hand
                .execute(
                    caller,
                    &DesktopAction::Click {
                        x: 10,
                        y: 10,
                        button: "left".to_owned(),
                    },
                    true,
                )
                .await
                .unwrap_err();
            assert_eq!(click_err.code(), ErrorCode::PolicyDenied);
        }
        assert!(mock_backend.recorded_actions().is_empty());

        // Local human operator is permitted on non-live mock backend.
        let human_list = mock_hand
            .execute(CallerSource::HumanLocal, &DesktopAction::ListWindows, false)
            .await?;
        assert!(human_list.ok);

        // Live OsDesktopBackend mutating actions are denied under HumanOnly even with
        // allow_live_os_mutations = true, CallerSource::HumanLocal, and approved = true.
        let live_opt_in = OsDesktopBackend::with_live_os_mutations(true);
        assert!(live_opt_in.allow_live_os_mutations());
        assert!(live_opt_in.is_live_os_backend());

        let live_hand =
            DesktopHand::new(HandId::new("h-human-live"), enclave, Arc::new(live_opt_in));
        for action in [
            DesktopAction::Click {
                x: 20,
                y: 30,
                button: "left".to_owned(),
            },
            DesktopAction::TypeText {
                text: "blocked".to_owned(),
            },
            DesktopAction::PressKey {
                key: "a".to_owned(),
                modifiers: vec!["cmd".to_owned()],
            },
        ] {
            let err = live_hand
                .execute(CallerSource::HumanLocal, &action, true)
                .await
                .unwrap_err();
            assert_eq!(err.code(), ErrorCode::PolicyDenied);
        }

        Ok(())
    }

    #[tokio::test]
    async fn os_desktop_backend_safety_defaults_block_mutations_without_spawning() -> TestResult {
        let default_backend = OsDesktopBackend::default();
        let new_backend = OsDesktopBackend::new();
        assert_eq!(default_backend, new_backend);
        assert!(!default_backend.allow_live_os_mutations());
        assert!(default_backend.is_live_os_backend());

        let hand = DesktopHand::new(
            HandId::new("h-os-safe"),
            enclave_with_mode("auto-desktop", EnclavePolicyMode::Autonomous),
            Arc::new(default_backend),
        );

        for action in [
            DesktopAction::Click {
                x: 1,
                y: 2,
                button: "left".to_owned(),
            },
            DesktopAction::TypeText {
                text: "never typed".to_owned(),
            },
            DesktopAction::PressKey {
                key: "Escape".to_owned(),
                modifiers: Vec::new(),
            },
            DesktopAction::FocusWindow {
                app_name: "Finder".to_owned(),
            },
        ] {
            let direct_err = default_backend
                .execute_action(hand.hand_id(), &action)
                .await
                .unwrap_err();
            assert_eq!(direct_err.code(), ErrorCode::PolicyDenied);

            let via_hand_err = hand
                .execute(CallerSource::HumanLocal, &action, true)
                .await
                .unwrap_err();
            assert_eq!(via_hand_err.code(), ErrorCode::PolicyDenied);
        }

        // Pure verification of macOS TCC permission error mapping.
        let tcc_err = classify_osascript_error(
            "execution error: System Events got an error: osascript is not allowed assistive access. (1002)",
            Some(1),
        );
        assert_eq!(tcc_err.code(), ErrorCode::PolicyDenied);

        let apple_events_err = classify_osascript_error(
            "execution error: Not authorized to send Apple events to System Events. (-1743)",
            Some(1),
        );
        assert_eq!(apple_events_err.code(), ErrorCode::PolicyDenied);

        let generic_err = classify_osascript_error("syntax error: unexpected token", Some(1));
        assert_eq!(generic_err.code(), ErrorCode::ProtocolError);

        Ok(())
    }

    #[tokio::test]
    async fn autonomous_enclave_permits_mock_mutations_without_explicit_approval() -> TestResult {
        let backend = MockDesktopBackend::with_windows(sample_windows());
        let hand = DesktopHand::new(
            HandId::new("h-auto-mock"),
            enclave_with_mode("auto-desktop", EnclavePolicyMode::Autonomous),
            Arc::new(backend.clone()),
        );
        assert!(!hand.backend().is_live_os_backend());

        let click = hand
            .execute(
                CallerSource::McpAgent,
                &DesktopAction::Click {
                    x: 12,
                    y: 34,
                    button: "right".to_owned(),
                },
                false,
            )
            .await?;
        assert!(click.ok);
        assert_eq!(
            backend.recorded_clicks(),
            vec![(12, 34, "right".to_owned())]
        );

        Ok(())
    }

    #[test]
    fn macos_keycode_and_modifier_tables_cover_standard_keys_and_aliases() {
        // Control & navigation keys
        assert_eq!(macos_keycode_for_name("Return"), Some(0x24));
        assert_eq!(macos_keycode_for_name("enter"), Some(0x24));
        assert_eq!(macos_keycode_for_name("Tab"), Some(0x30));
        assert_eq!(macos_keycode_for_name("Escape"), Some(0x35));
        assert_eq!(macos_keycode_for_name("esc"), Some(0x35));
        assert_eq!(macos_keycode_for_name("Space"), Some(0x31));
        assert_eq!(macos_keycode_for_name(" "), Some(0x31));
        assert_eq!(macos_keycode_for_name("Backspace"), Some(0x33));
        assert_eq!(macos_keycode_for_name("Delete"), Some(0x75));
        assert_eq!(macos_keycode_for_name("ArrowUp"), Some(0x7E));
        assert_eq!(macos_keycode_for_name("ArrowDown"), Some(0x7D));
        assert_eq!(macos_keycode_for_name("ArrowLeft"), Some(0x7B));
        assert_eq!(macos_keycode_for_name("ArrowRight"), Some(0x7C));
        assert_eq!(macos_keycode_for_name("Home"), Some(0x73));
        assert_eq!(macos_keycode_for_name("End"), Some(0x77));
        assert_eq!(macos_keycode_for_name("PageUp"), Some(0x74));
        assert_eq!(macos_keycode_for_name("PageDown"), Some(0x79));

        // All ASCII letters a-z (case-insensitive) and digits 0-9 map cleanly.
        for ch in 'a'..='z' {
            let lower = ch.to_string();
            let upper = ch.to_ascii_uppercase().to_string();
            assert!(
                macos_keycode_for_name(&lower).is_some(),
                "missing keycode for `{lower}`"
            );
            assert_eq!(
                macos_keycode_for_name(&lower),
                macos_keycode_for_name(&upper)
            );
        }
        for digit in '0'..='9' {
            assert!(
                macos_keycode_for_name(&digit.to_string()).is_some(),
                "missing keycode for `{digit}`"
            );
        }
        for f_num in 1..=12 {
            assert!(
                macos_keycode_for_name(&format!("F{f_num}")).is_some(),
                "missing keycode for `F{f_num}`"
            );
        }
        assert_eq!(macos_keycode_for_name(""), None);
        assert_eq!(macos_keycode_for_name("UnsupportedKey99"), None);

        // Modifiers & aliases
        assert_eq!(macos_modifier_flags(&[]), 0);
        for cmd in ["cmd", "Command", "META", "super"] {
            assert_eq!(
                macos_modifier_flags(&[cmd.to_owned()]),
                CG_EVENT_FLAG_MASK_COMMAND
            );
        }
        for ctrl in ["ctrl", "Control"] {
            assert_eq!(
                macos_modifier_flags(&[ctrl.to_owned()]),
                CG_EVENT_FLAG_MASK_CONTROL
            );
        }
        for alt in ["alt", "Option", "opt"] {
            assert_eq!(
                macos_modifier_flags(&[alt.to_owned()]),
                CG_EVENT_FLAG_MASK_ALTERNATE
            );
        }
        assert_eq!(
            macos_modifier_flags(&["shift".to_owned()]),
            CG_EVENT_FLAG_MASK_SHIFT
        );
        assert_eq!(
            macos_modifier_flags(&[
                "cmd".to_owned(),
                "shift".to_owned(),
                "alt".to_owned(),
                "ctrl".to_owned(),
            ]),
            CG_EVENT_FLAG_MASK_COMMAND
                | CG_EVENT_FLAG_MASK_SHIFT
                | CG_EVENT_FLAG_MASK_ALTERNATE
                | CG_EVENT_FLAG_MASK_CONTROL
        );
        assert!(validate_macos_modifiers(&["cmd".to_owned(), "shift".to_owned()]).is_ok());
        assert_eq!(
            validate_macos_modifiers(&["hyper_unknown".to_owned()])
                .unwrap_err()
                .code(),
            ErrorCode::InvalidConfig
        );
    }

    #[test]
    fn macos_mouse_button_coordinates_and_utf16_chunking_validate_strictly() -> TestResult {
        assert_eq!(parse_macos_mouse_button("left")?, MacosMouseButton::Left);
        assert_eq!(
            parse_macos_mouse_button(" RIGHT ")?,
            MacosMouseButton::Right
        );
        assert_eq!(
            parse_macos_mouse_button("Middle")?,
            MacosMouseButton::Middle
        );
        assert_eq!(
            parse_macos_mouse_button("").unwrap_err().code(),
            ErrorCode::InvalidConfig
        );
        assert_eq!(
            parse_macos_mouse_button("side4").unwrap_err().code(),
            ErrorCode::InvalidConfig
        );

        assert_eq!(validate_click_coordinates(120.0, 340.5)?, (120.0, 340.5));
        assert_eq!(
            validate_click_coordinates(f64::NAN, 10.0)
                .unwrap_err()
                .code(),
            ErrorCode::InvalidConfig
        );
        assert_eq!(
            validate_click_coordinates(10.0, f64::INFINITY)
                .unwrap_err()
                .code(),
            ErrorCode::InvalidConfig
        );

        // UTF-16 chunking handles ASCII, CJK, and surrogate-pair emoji without splitting pairs.
        let sample = "Hello 世界 🚀🎉 Sahasra 2026!";
        let chunks = split_utf16_chunks(sample, 5);
        assert!(chunks.len() > 1);
        let mut rebuilt = String::new();
        for chunk in chunks {
            assert!(chunk.len() <= 5);
            rebuilt.push_str(&String::from_utf16(&chunk)?);
        }
        assert_eq!(rebuilt, sample);
        assert!(split_utf16_chunks("", 16).is_empty());

        Ok(())
    }

    #[tokio::test]
    async fn os_desktop_backend_rejects_invalid_inputs_before_dispatching_live_events() -> TestResult
    {
        let live_opt_in = OsDesktopBackend::with_live_os_mutations(true);
        let hand_id = HandId::new("h-os-validate");

        // Invalid mouse button fails with InvalidConfig without calling CoreGraphics.
        let bad_btn = live_opt_in
            .execute_action(
                &hand_id,
                &DesktopAction::Click {
                    x: 100,
                    y: 200,
                    button: "back_button".to_owned(),
                },
            )
            .await
            .unwrap_err();
        assert_eq!(bad_btn.code(), ErrorCode::InvalidConfig);

        // Unsupported key name fails with InvalidConfig without calling CoreGraphics.
        let bad_key = live_opt_in
            .execute_action(
                &hand_id,
                &DesktopAction::PressKey {
                    key: "NotARealKey".to_owned(),
                    modifiers: vec!["cmd".to_owned()],
                },
            )
            .await
            .unwrap_err();
        assert_eq!(bad_key.code(), ErrorCode::InvalidConfig);

        // Unsupported modifier name fails with InvalidConfig without calling CoreGraphics.
        let bad_mod = live_opt_in
            .execute_action(
                &hand_id,
                &DesktopAction::PressKey {
                    key: "a".to_owned(),
                    modifiers: vec!["bogus_mod".to_owned()],
                },
            )
            .await
            .unwrap_err();
        assert_eq!(bad_mod.code(), ErrorCode::InvalidConfig);

        // Empty app_name fails with InvalidConfig without calling osascript.
        let bad_app = live_opt_in
            .execute_action(
                &hand_id,
                &DesktopAction::FocusWindow {
                    app_name: "   ".to_owned(),
                },
            )
            .await
            .unwrap_err();
        assert_eq!(bad_app.code(), ErrorCode::InvalidConfig);

        Ok(())
    }
}
