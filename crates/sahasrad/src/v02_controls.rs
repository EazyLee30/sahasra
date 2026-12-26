//! v0.2 control-plane DTOs, strict input validation, screencast framing helpers,
//! and RAM governor arithmetic for `sahasrad`.
//!
//! Covers:
//! - Live Hand viewport screencast query parameters and WebSocket wire frames
//!   ([`ScreencastQuery`], [`ScreencastWireFrame`])
//! - Human takeover interactive pointer/keyboard input validation and conversion
//!   to protocol events ([`HumanInputRequest`], [`ValidatedHumanInput`], [`HumanInputResponse`])
//! - RAM governor telemetry and eviction enforcement contracts
//!   ([`RamGovernorStatus`], [`RamGovernorEnforceRequest`], [`RamGovernorEnforceResponse`])

use chrono::Utc;
use sahasra_core::{SahasraError, SahasraResult};
use sahasra_proto::{
    KeyInputEvent, MouseButton, PointerEventKind, PointerInputEvent, ScreencastConfig,
};
use serde::{Deserialize, Serialize};

/// Minimum supported screencast target frame rate in frames per second.
pub const MIN_SCREENCAST_FPS: u8 = 1;
/// Maximum supported screencast target frame rate in frames per second.
pub const MAX_SCREENCAST_FPS: u8 = 30;
/// Default screencast target frame rate in frames per second when omitted.
pub const DEFAULT_SCREENCAST_FPS: u8 = 15;

/// Minimum allowed JPEG/screencast encoding quality (`10..=100`).
pub const MIN_SCREENCAST_QUALITY: u8 = 10;
/// Maximum allowed JPEG/screencast encoding quality (`10..=100`).
pub const MAX_SCREENCAST_QUALITY: u8 = 100;
/// Default JPEG/screencast encoding quality when omitted.
pub const DEFAULT_SCREENCAST_QUALITY: u8 = 70;

/// Minimum allowed viewport dimension in pixels for screencast frames.
pub const MIN_SCREENCAST_DIMENSION: u32 = 64;
/// Maximum allowed viewport width in pixels for screencast frames (4K UHD width).
pub const MAX_SCREENCAST_WIDTH: u32 = 3840;
/// Maximum allowed viewport height in pixels for screencast frames (4K UHD height).
pub const MAX_SCREENCAST_HEIGHT: u32 = 2160;
/// Default maximum screencast viewport width in pixels when omitted.
pub const DEFAULT_SCREENCAST_MAX_WIDTH: u32 = 1280;
/// Default maximum screencast viewport height in pixels when omitted.
pub const DEFAULT_SCREENCAST_MAX_HEIGHT: u32 = 720;

/// RAM utilization percentage at which the governor enters the `"warn"` watermark.
pub const GOVERNOR_WARN_PCT: u8 = 75;
/// RAM utilization percentage at which the governor enters the `"critical"` watermark.
pub const GOVERNOR_CRITICAL_PCT: u8 = 85;

const MAX_CLICK_COUNT: u32 = 10;
const MAX_MODIFIER_BITMASK: u8 = 0b1111;

/// Pre-encoded valid 1x1 baseline JFIF RGB JPEG used by simulated screencast streams.
const SYNTHETIC_JPEG_1X1_BASE64: &str = concat!(
    "/9j/4AAQSkZJRgABAQAASABIAAD/wAARCAABAAEDASIAAhEBAxEB/8QAHwAAAQUBAQEBAQEAAAAAAAAAAAEC",
    "AwQFBgcICQoL/8QAtRAAAgEDAwIEAwUFBAQAAAF9AQIDAAQRBRIhMUEGE1FhByJxFDKBkaEII0KxwRVS0fAk",
    "M2JyggkKFhcYGRolJicoKSo0NTY3ODk6Q0RFRkdISUpTVFVWV1hZWmNkZWZnaGlqc3R1dnd4eXqDhIWGh4iJ",
    "ipKTlJWWl5iZmqKjpKWmp6ipqrKztLW2t7i5usLDxMXGx8jJytLT1NXW19jZ2uHi4+Tl5ufo6erx8vP09fb3",
    "+Pn6/8QAHwEAAwEBAQEBAQEBAQAAAAAAAAECAwQFBgcICQoL/8QAtREAAgECBAQDBAcFBAQAAQJ3AAECAxEE",
    "BSExBhJBUQdhcRMiMoEIFEKRobHBCSMzUvAVYnLRChYkNOEl8RcYGRomJygpKjU2Nzg5OkNERUZHSElKU1RV",
    "VldYWVpjZGVmZ2hpanN0dXZ3eHl6goOEhYaHiImKkpOUlZaXmJmaoqOkpaanqKmqsrO0tba3uLm6wsPExcbH",
    "yMnK0tPU1dbX2Nna4uPk5ebn6Onq8vP09fb3+Pn6/9sAQwACAgICAgIEAgIEBgQEBAYIBgYGBggKCAgICAgK",
    "DAoKCgoKCgwMDAwMDAwMDg4ODg4OEBAQEBASEhISEhISEhIS/9sAQwEDAwMFBAUIBAQIEw0LDRMTExMTExMT",
    "ExMTExMTExMTExMTExMTExMTExMTExMTExMTExMTExMTExMTExMTExMT/90ABAAB/9oADAMBAAIRAxEAPwD8",
    "W6KKK9088//Z"
);

/// Pre-encoded valid 1x1 RGB PNG used by simulated screencast streams when `"png"` is requested.
const SYNTHETIC_PNG_1X1_BASE64: &str =
    "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAIAAACQd1PeAAAADElEQVR4nGPgF9cCAACJAFEcS6mRAAAAAElFTkSuQmCC";

// -----------------------------------------------------------------------------
// 1. Screencast DTOs
// -----------------------------------------------------------------------------

/// Query parameters for `GET /v1/hands/{id}/stream` WebSocket screencast subscriptions.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct ScreencastQuery {
    /// Requested target frame rate in FPS (clamped to `1..=30`, default `15`).
    #[serde(default)]
    pub fps: Option<u8>,
    /// Requested image quality (clamped to `10..=100`, default `70`).
    #[serde(default)]
    pub quality: Option<u8>,
    /// Requested maximum viewport width in pixels (clamped to `64..=3840`, default `1280`).
    #[serde(default)]
    pub max_width: Option<u32>,
    /// Requested maximum viewport height in pixels (clamped to `64..=2160`, default `720`).
    #[serde(default)]
    pub max_height: Option<u32>,
}

impl ScreencastQuery {
    /// Returns the effective target FPS clamped to `1..=30` (default `15`).
    pub fn effective_fps(&self) -> u8 {
        clamp_fps(self.fps.unwrap_or(DEFAULT_SCREENCAST_FPS))
    }

    /// Returns the effective encoding quality clamped to `10..=100` (default `70`).
    pub fn effective_quality(&self) -> u8 {
        clamp_quality(self.quality.unwrap_or(DEFAULT_SCREENCAST_QUALITY))
    }

    /// Returns the effective maximum frame width clamped to `64..=3840` (default `1280`).
    pub fn effective_max_width(&self) -> u32 {
        self.max_width
            .unwrap_or(DEFAULT_SCREENCAST_MAX_WIDTH)
            .clamp(MIN_SCREENCAST_DIMENSION, MAX_SCREENCAST_WIDTH)
    }

    /// Returns the effective maximum frame height clamped to `64..=2160` (default `720`).
    pub fn effective_max_height(&self) -> u32 {
        self.max_height
            .unwrap_or(DEFAULT_SCREENCAST_MAX_HEIGHT)
            .clamp(MIN_SCREENCAST_DIMENSION, MAX_SCREENCAST_HEIGHT)
    }

    /// Converts these query parameters into a sanitized [`ScreencastConfig`] using `"jpeg"` format.
    pub fn to_screencast_config(&self) -> ScreencastConfig {
        ScreencastConfig {
            format: "jpeg".to_owned(),
            quality: self.effective_quality(),
            max_width: self.effective_max_width(),
            max_height: self.effective_max_height(),
            every_nth_frame: fps_to_every_nth_frame(self.effective_fps()),
        }
    }
}

/// JSON frame envelope pushed over `GET /v1/hands/{id}/stream` WebSocket connections.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ScreencastWireFrame {
    /// Identifier of the Hand producing this frame.
    pub hand_id: String,
    /// Monotonically increasing frame sequence number within the stream.
    pub seq: u64,
    /// Encoded image format (`"jpeg"` or `"png"`).
    pub format: String,
    /// Base64-encoded image bytes.
    pub data_base64: String,
    /// Viewport width for input coordinates. The encoded preview may be narrower.
    pub width: u32,
    /// Viewport height for input coordinates. The encoded preview may be shorter.
    pub height: u32,
    /// Capture timestamp in Unix epoch milliseconds.
    pub timestamp_ms: u64,
    /// Target delivery frame rate in FPS for this stream.
    pub fps_target: u8,
}

// -----------------------------------------------------------------------------
// 2. Human Takeover Interactive Input DTOs & Validation
// -----------------------------------------------------------------------------

/// Internally tagged human input payload for `POST /v1/hands/{id}/input`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum HumanInputRequest {
    /// Pointer/mouse/scroll-wheel event forwarded to the active Hand viewport.
    Pointer {
        /// Pointer action: `"move"`, `"down"`, `"up"`, or `"wheel"`.
        event: String,
        /// Horizontal viewport coordinate in CSS pixels (must be finite and `>= 0.0`).
        x: f64,
        /// Vertical viewport coordinate in CSS pixels (must be finite and `>= 0.0`).
        y: f64,
        /// Optional mouse button: `"none"`, `"left"`, `"middle"`, `"right"`, `"back"`, or `"forward"`.
        #[serde(default)]
        button: Option<String>,
        /// Optional click count (`1..=10` for `"down"`/`"up"`, default `1`; default `0` for `"move"`/`"wheel"`).
        #[serde(default)]
        click_count: Option<u32>,
        /// Optional horizontal scroll wheel delta (must be finite when provided).
        #[serde(default)]
        delta_x: Option<f64>,
        /// Optional vertical scroll wheel delta (must be finite when provided).
        #[serde(default)]
        delta_y: Option<f64>,
    },
    /// Keyboard event forwarded to the active Hand viewport.
    Key {
        /// Key action: `"down"`, `"up"`, or `"char"`.
        event: String,
        /// Key name or character payload (must not be empty; single space `" "` is valid).
        key: String,
        /// Optional physical key code override (for example `"KeyA"` or `"Enter"`).
        #[serde(default)]
        code: Option<String>,
        /// Optional inserted text override.
        #[serde(default)]
        text: Option<String>,
        /// Optional CDP modifier bitmask (`0..=15`: `Alt=1`, `Ctrl=2`, `Meta=4`, `Shift=8`).
        #[serde(default)]
        modifiers: Option<u8>,
    },
}

/// Validated protocol-level human input event ready for browser driver dispatch.
#[derive(Debug, Clone, PartialEq)]
pub enum ValidatedHumanInput {
    /// Validated pointer/mouse/wheel protocol event.
    Pointer(PointerInputEvent),
    /// Validated keyboard protocol event.
    Key(KeyInputEvent),
}

impl HumanInputRequest {
    /// Returns the canonical wire kind label (`"pointer"` or `"key"`).
    pub const fn kind_str(&self) -> &'static str {
        match self {
            Self::Pointer { .. } => "pointer",
            Self::Key { .. } => "key",
        }
    }

    /// Strictly validates this input request and converts it into a [`ValidatedHumanInput`].
    ///
    /// Returns [`SahasraError::InvalidConfig`] when any field is out of range, non-finite,
    /// empty where prohibited, or unrecognized.
    pub fn to_proto_event(&self) -> SahasraResult<ValidatedHumanInput> {
        match self {
            Self::Pointer {
                event,
                x,
                y,
                button,
                click_count,
                delta_x,
                delta_y,
            } => Self::validate_pointer(
                event,
                *x,
                *y,
                button.as_deref(),
                *click_count,
                *delta_x,
                *delta_y,
            ),
            Self::Key {
                event,
                key,
                code,
                text,
                modifiers,
            } => Self::validate_key(event, key, code.as_deref(), text.as_deref(), *modifiers),
        }
    }

    fn validate_pointer(
        event: &str,
        x: f64,
        y: f64,
        button: Option<&str>,
        click_count: Option<u32>,
        delta_x: Option<f64>,
        delta_y: Option<f64>,
    ) -> SahasraResult<ValidatedHumanInput> {
        let trimmed_event = event.trim();
        let kind = match trimmed_event {
            "move" => PointerEventKind::Move,
            "down" => PointerEventKind::Down,
            "up" => PointerEventKind::Up,
            "wheel" => PointerEventKind::Wheel,
            other => {
                return Err(SahasraError::InvalidConfig(format!(
                    "unsupported pointer event `{other}`; expected one of: move, down, up, wheel"
                )));
            }
        };

        if !x.is_finite() || x < 0.0 {
            return Err(SahasraError::InvalidConfig(format!(
                "pointer x coordinate must be finite and >= 0.0 (got {x})"
            )));
        }
        if !y.is_finite() || y < 0.0 {
            return Err(SahasraError::InvalidConfig(format!(
                "pointer y coordinate must be finite and >= 0.0 (got {y})"
            )));
        }

        let resolved_delta_x = validate_optional_finite("delta_x", delta_x)?;
        let resolved_delta_y = validate_optional_finite("delta_y", delta_y)?;

        let resolved_button = match button {
            Some(raw) => parse_mouse_button(raw)?,
            None => match kind {
                PointerEventKind::Down | PointerEventKind::Up => MouseButton::Left,
                PointerEventKind::Move | PointerEventKind::Wheel => MouseButton::None,
            },
        };

        let resolved_click_count = match (kind, click_count) {
            (PointerEventKind::Down | PointerEventKind::Up, None) => 1,
            (PointerEventKind::Down | PointerEventKind::Up, Some(count))
                if (1..=MAX_CLICK_COUNT).contains(&count) =>
            {
                count
            }
            (PointerEventKind::Down | PointerEventKind::Up, Some(count)) => {
                return Err(SahasraError::InvalidConfig(format!(
                    "pointer click_count for `{trimmed_event}` must be within 1..={MAX_CLICK_COUNT} (got {count})"
                )));
            }
            (PointerEventKind::Move | PointerEventKind::Wheel, None) => 0,
            (PointerEventKind::Move | PointerEventKind::Wheel, Some(count))
                if count <= MAX_CLICK_COUNT =>
            {
                count
            }
            (PointerEventKind::Move | PointerEventKind::Wheel, Some(count)) => {
                return Err(SahasraError::InvalidConfig(format!(
                    "pointer click_count for `{trimmed_event}` must be <= {MAX_CLICK_COUNT} (got {count})"
                )));
            }
        };

        Ok(ValidatedHumanInput::Pointer(PointerInputEvent {
            kind,
            x,
            y,
            button: resolved_button,
            click_count: resolved_click_count,
            delta_x: resolved_delta_x,
            delta_y: resolved_delta_y,
            modifiers: 0,
        }))
    }

    fn validate_key(
        event: &str,
        key: &str,
        code: Option<&str>,
        text: Option<&str>,
        modifiers: Option<u8>,
    ) -> SahasraResult<ValidatedHumanInput> {
        if key.is_empty() {
            return Err(SahasraError::InvalidConfig(
                "key input event requires a non-empty `key` value".to_owned(),
            ));
        }

        let resolved_modifiers = modifiers.unwrap_or(0);
        if resolved_modifiers > MAX_MODIFIER_BITMASK {
            return Err(SahasraError::InvalidConfig(format!(
                "key modifiers bitmask must be <= {MAX_MODIFIER_BITMASK} (got {resolved_modifiers})"
            )));
        }

        let mut proto = match event.trim() {
            "down" => KeyInputEvent::key_down(key),
            "up" => KeyInputEvent::key_up(key),
            "char" => KeyInputEvent::char_input(key),
            other => {
                return Err(SahasraError::InvalidConfig(format!(
                    "unsupported key event `{other}`; expected one of: down, up, char"
                )));
            }
        };

        if let Some(code_override) = code {
            proto.code = Some(code_override.to_owned());
        }
        if let Some(text_override) = text {
            proto.text = Some(text_override.to_owned());
        }
        proto.modifiers = resolved_modifiers;

        Ok(ValidatedHumanInput::Key(proto))
    }
}

fn validate_optional_finite(field: &str, value: Option<f64>) -> SahasraResult<f64> {
    match value {
        Some(v) if v.is_finite() => Ok(v),
        Some(v) => Err(SahasraError::InvalidConfig(format!(
            "pointer {field} must be finite (got {v})"
        ))),
        None => Ok(0.0),
    }
}

fn parse_mouse_button(raw: &str) -> SahasraResult<MouseButton> {
    match raw.trim() {
        "none" => Ok(MouseButton::None),
        "left" => Ok(MouseButton::Left),
        "middle" => Ok(MouseButton::Middle),
        "right" => Ok(MouseButton::Right),
        "back" => Ok(MouseButton::Back),
        "forward" => Ok(MouseButton::Forward),
        other => Err(SahasraError::InvalidConfig(format!(
            "unsupported mouse button `{other}`; expected one of: none, left, middle, right, back, forward"
        ))),
    }
}

/// Response payload returned by `POST /v1/hands/{id}/input`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HumanInputResponse {
    /// Identifier of the Hand that received the input event.
    pub hand_id: String,
    /// Whether the event was accepted and dispatched.
    pub accepted: bool,
    /// Canonical input kind (`"pointer"` or `"key"`).
    pub kind: String,
    /// Measured dispatch round-trip latency in milliseconds.
    pub rtt_ms: u64,
}

// -----------------------------------------------------------------------------
// 3. RAM Governor Telemetry & Enforcement DTOs
// -----------------------------------------------------------------------------

/// Current RAM governor telemetry returned by `GET /v1/governor/status`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RamGovernorStatus {
    /// Current watermark (`"normal"`, `"warn"`, or `"critical"`).
    pub watermark: String,
    /// Total tracked Hand resident memory usage in MiB.
    pub used_mb: u64,
    /// Configured RAM budget limit in MiB.
    pub limit_mb: u64,
    /// Integer percentage utilization (`floor(used_mb * 100 / limit_mb)`, saturating at `u16::MAX`).
    pub utilization_pct: u16,
    /// Percentage above `limit_mb` rounded to two decimal places (`0.0` when within budget).
    pub overshoot_pct: f64,
    /// Number of currently active (non-hibernated, non-closed) Hands.
    pub active_hands: usize,
    /// Number of currently hibernated Hands.
    pub hibernated_hands: usize,
    /// Ordered Hand IDs recommended for LRU eviction under pressure.
    pub recommended_evictions: Vec<String>,
}

/// Optional request body for `POST /v1/governor/enforce`.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct RamGovernorEnforceRequest {
    /// When `Some(true)`, simulates eviction planning without mutating Hand states.
    #[serde(default)]
    pub dry_run: Option<bool>,
    /// Optional explicit target memory usage in MiB to reclaim down to.
    #[serde(default)]
    pub force_target_mb: Option<u64>,
}

/// Enforcement report returned by `POST /v1/governor/enforce`.
///
/// When `dry_run == true`, `evicted_hands` lists the candidate Hand IDs that would
/// be evicted while actual Hand states and `used_mb_after` remain unchanged.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RamGovernorEnforceResponse {
    /// Watermark observed before enforcement (`"normal"`, `"warn"`, or `"critical"`).
    pub watermark_before: String,
    /// Watermark observed after enforcement.
    pub watermark_after: String,
    /// Tracked resident memory in MiB before enforcement.
    pub used_mb_before: u64,
    /// Tracked resident memory in MiB after enforcement (unchanged when `dry_run == true`).
    pub used_mb_after: u64,
    /// Configured RAM budget limit in MiB.
    pub limit_mb: u64,
    /// Overshoot percentage above `limit_mb` after enforcement, rounded to two decimal places.
    pub overshoot_pct: f64,
    /// Hand IDs evicted during enforcement, or candidate Hand IDs when `dry_run == true`.
    pub evicted_hands: Vec<String>,
    /// Elapsed wall-clock time spent executing enforcement in milliseconds.
    pub enforcement_ms: u64,
    /// Whether this call ran in simulation mode without mutating Hand states.
    pub dry_run: bool,
}

// -----------------------------------------------------------------------------
// 4. Screencast & Governor Helper Functions
// -----------------------------------------------------------------------------

/// Clamps a requested screencast frame rate into `MIN_SCREENCAST_FPS..=MAX_SCREENCAST_FPS` (`1..=30`).
pub fn clamp_fps(fps: u8) -> u8 {
    fps.clamp(MIN_SCREENCAST_FPS, MAX_SCREENCAST_FPS)
}

/// Clamps a requested screencast encoding quality into `MIN_SCREENCAST_QUALITY..=MAX_SCREENCAST_QUALITY` (`10..=100`).
pub fn clamp_quality(quality: u8) -> u8 {
    quality.clamp(MIN_SCREENCAST_QUALITY, MAX_SCREENCAST_QUALITY)
}

/// Maps a target FPS (`1..=30`) to a CDP `every_nth_frame` stride (`>= 1`) relative to [`MAX_SCREENCAST_FPS`].
///
/// Uses floor division (clamped to `>= 1`) so high-rate Focus Takeover streams such as `24` FPS
/// receive `every_nth_frame = 1` rather than being rounded up to stride `2` (15 FPS).
pub fn fps_to_every_nth_frame(fps: u8) -> u32 {
    let clamped = u32::from(clamp_fps(fps));
    (u32::from(MAX_SCREENCAST_FPS) / clamped).max(1)
}

/// Maps a CDP `every_nth_frame` stride back to a clamped target FPS (`1..=30`).
pub fn every_nth_frame_to_fps(every_nth_frame: u32) -> u8 {
    let step = every_nth_frame.max(1);
    let raw = u32::from(MAX_SCREENCAST_FPS) / step;
    let narrowed = u8::try_from(raw).unwrap_or(MAX_SCREENCAST_FPS);
    clamp_fps(narrowed)
}

/// Returns a sanitized copy of `cfg` with normalized format (`"jpeg"` or `"png"`),
/// clamped quality (`10..=100`), clamped dimensions (`64..=3840` by `64..=2160`),
/// and `every_nth_frame >= 1`.
pub fn sanitize_screencast_config(cfg: &ScreencastConfig) -> ScreencastConfig {
    let format = if cfg.format.trim().eq_ignore_ascii_case("png") {
        "png".to_owned()
    } else {
        "jpeg".to_owned()
    };

    ScreencastConfig {
        format,
        quality: clamp_quality(cfg.quality),
        max_width: cfg
            .max_width
            .clamp(MIN_SCREENCAST_DIMENSION, MAX_SCREENCAST_WIDTH),
        max_height: cfg
            .max_height
            .clamp(MIN_SCREENCAST_DIMENSION, MAX_SCREENCAST_HEIGHT),
        every_nth_frame: cfg.every_nth_frame.max(1),
    }
}

/// Builds a deterministic synthetic [`ScreencastWireFrame`] containing a real 1x1 JPEG
/// (or 1x1 PNG when `cfg.format` normalizes to `"png"`) with current epoch milliseconds,
/// dimensions from the sanitized config, and clamped `fps_target`.
pub fn synthetic_screencast_frame(
    hand_id: &str,
    seq: u64,
    cfg: &ScreencastConfig,
    fps_target: u8,
) -> ScreencastWireFrame {
    let sanitized = sanitize_screencast_config(cfg);
    let data_base64 = if sanitized.format == "png" {
        SYNTHETIC_PNG_1X1_BASE64.to_owned()
    } else {
        SYNTHETIC_JPEG_1X1_BASE64.to_owned()
    };
    let timestamp_ms = u64::try_from(Utc::now().timestamp_millis()).unwrap_or(0);

    ScreencastWireFrame {
        hand_id: hand_id.to_owned(),
        seq,
        format: sanitized.format,
        data_base64,
        width: sanitized.max_width,
        height: sanitized.max_height,
        timestamp_ms,
        fps_target: clamp_fps(fps_target),
    }
}

/// Computes integer RAM utilization percentage (`floor(used_mb * 100 / limit_mb)`),
/// saturating at `u16::MAX` when utilization exceeds `u16::MAX` or `limit_mb == 0` with `used_mb > 0`.
pub fn compute_utilization_pct(used_mb: u64, limit_mb: u64) -> u16 {
    if limit_mb == 0 {
        return if used_mb == 0 { 0 } else { u16::MAX };
    }
    let pct = (u128::from(used_mb) * 100) / u128::from(limit_mb);
    u16::try_from(pct).unwrap_or(u16::MAX)
}

/// Computes percentage overshoot above `limit_mb`, rounded to two decimal places.
///
/// Returns `0.0` when `limit_mb == 0` or `used_mb <= limit_mb`.
#[allow(clippy::cast_precision_loss)]
pub fn compute_overshoot_pct(used_mb: u64, limit_mb: u64) -> f64 {
    if limit_mb == 0 || used_mb <= limit_mb {
        return 0.0;
    }
    let raw = (used_mb - limit_mb) as f64 / limit_mb as f64 * 100.0;
    (raw * 100.0).round() / 100.0
}

/// Evaluates the RAM watermark label (`"normal"`, `"warn"`, or `"critical"`) using exact `u128`
/// threshold arithmetic matching `sahasra_runtime::governor` (`< 75%`, `75..85%`, `>= 85%`).
pub fn watermark_for_usage(used_mb: u64, limit_mb: u64) -> &'static str {
    if limit_mb == 0 {
        return if used_mb == 0 { "normal" } else { "critical" };
    }

    let scaled_used = u128::from(used_mb) * 100;
    let critical_threshold = u128::from(limit_mb) * u128::from(GOVERNOR_CRITICAL_PCT);
    if scaled_used >= critical_threshold {
        return "critical";
    }

    let warn_threshold = u128::from(limit_mb) * u128::from(GOVERNOR_WARN_PCT);
    if scaled_used >= warn_threshold {
        return "warn";
    }

    "normal"
}

/// Returns the largest integer MiB value strictly below [`GOVERNOR_WARN_PCT`] (`75%`) of `limit_mb`.
pub fn target_mb_below_warn(limit_mb: u64) -> u64 {
    let numerator = u128::from(limit_mb) * u128::from(GOVERNOR_WARN_PCT);
    if numerator == 0 {
        return 0;
    }
    u64::try_from((numerator - 1) / 100).unwrap_or(u64::MAX)
}

#[cfg(test)]
mod tests {
    use super::*;
    use sahasra_core::ErrorCode;
    use sahasra_proto::KeyEventKind;

    fn assert_f64_close(actual: f64, expected: f64) {
        assert!(
            (actual - expected).abs() < 1e-9,
            "expected {expected}, got {actual}"
        );
    }

    fn decode_base64_for_test(input: &str) -> Result<Vec<u8>, String> {
        let bytes = input.as_bytes();
        if !bytes.len().is_multiple_of(4) {
            return Err(format!("invalid base64 length: {}", bytes.len()));
        }

        let mut out = Vec::with_capacity((bytes.len() / 4) * 3);
        for chunk in bytes.chunks_exact(4) {
            let v0 = decode_b64_digit(chunk[0])?;
            let v1 = decode_b64_digit(chunk[1])?;
            out.push((v0 << 2) | (v1 >> 4));

            if chunk[2] != b'=' {
                let v2 = decode_b64_digit(chunk[2])?;
                out.push((v1 << 4) | (v2 >> 2));
                if chunk[3] != b'=' {
                    let v3 = decode_b64_digit(chunk[3])?;
                    out.push((v2 << 6) | v3);
                }
            }
        }
        Ok(out)
    }

    fn decode_b64_digit(ch: u8) -> Result<u8, String> {
        match ch {
            b'A'..=b'Z' => Ok(ch - b'A'),
            b'a'..=b'z' => Ok(ch - b'a' + 26),
            b'0'..=b'9' => Ok(ch - b'0' + 52),
            b'+' => Ok(62),
            b'/' => Ok(63),
            other => Err(format!("unexpected base64 byte: {other}")),
        }
    }

    #[test]
    fn screencast_query_defaults_and_clamping() {
        let default_query = ScreencastQuery::default();
        assert_eq!(default_query.effective_fps(), DEFAULT_SCREENCAST_FPS);
        assert_eq!(
            default_query.effective_quality(),
            DEFAULT_SCREENCAST_QUALITY
        );
        assert_eq!(
            default_query.effective_max_width(),
            DEFAULT_SCREENCAST_MAX_WIDTH
        );
        assert_eq!(
            default_query.effective_max_height(),
            DEFAULT_SCREENCAST_MAX_HEIGHT
        );

        let default_cfg = default_query.to_screencast_config();
        assert_eq!(default_cfg.format, "jpeg");
        assert_eq!(default_cfg.quality, 70);
        assert_eq!(default_cfg.max_width, 1280);
        assert_eq!(default_cfg.max_height, 720);
        assert_eq!(default_cfg.every_nth_frame, 2);

        let low = ScreencastQuery {
            fps: Some(0),
            quality: Some(1),
            max_width: Some(12),
            max_height: Some(0),
        };
        assert_eq!(low.effective_fps(), MIN_SCREENCAST_FPS);
        assert_eq!(low.effective_quality(), MIN_SCREENCAST_QUALITY);
        assert_eq!(low.effective_max_width(), MIN_SCREENCAST_DIMENSION);
        assert_eq!(low.effective_max_height(), MIN_SCREENCAST_DIMENSION);

        let mid = ScreencastQuery {
            fps: Some(24),
            quality: Some(70),
            max_width: Some(1920),
            max_height: Some(1080),
        };
        assert_eq!(mid.effective_fps(), 24);
        assert_eq!(mid.effective_quality(), 70);
        assert_eq!(mid.effective_max_width(), 1920);
        assert_eq!(mid.effective_max_height(), 1080);
        assert_eq!(mid.to_screencast_config().every_nth_frame, 1);

        let high = ScreencastQuery {
            fps: Some(99),
            quality: Some(255),
            max_width: Some(7680),
            max_height: Some(4320),
        };
        assert_eq!(high.effective_fps(), MAX_SCREENCAST_FPS);
        assert_eq!(high.effective_quality(), MAX_SCREENCAST_QUALITY);
        assert_eq!(high.effective_max_width(), MAX_SCREENCAST_WIDTH);
        assert_eq!(high.effective_max_height(), MAX_SCREENCAST_HEIGHT);
        assert_eq!(high.to_screencast_config().every_nth_frame, 1);
    }

    #[test]
    fn fps_stride_and_config_sanitization() {
        assert_eq!(clamp_fps(0), 1);
        assert_eq!(clamp_fps(24), 24);
        assert_eq!(clamp_fps(99), 30);

        assert_eq!(clamp_quality(1), 10);
        assert_eq!(clamp_quality(70), 70);
        assert_eq!(clamp_quality(255), 100);

        assert_eq!(fps_to_every_nth_frame(0), 30);
        assert_eq!(fps_to_every_nth_frame(1), 30);
        assert_eq!(fps_to_every_nth_frame(10), 3);
        assert_eq!(fps_to_every_nth_frame(15), 2);
        assert_eq!(fps_to_every_nth_frame(24), 1);
        assert_eq!(fps_to_every_nth_frame(30), 1);
        assert_eq!(fps_to_every_nth_frame(60), 1);

        assert_eq!(every_nth_frame_to_fps(0), 30);
        assert_eq!(every_nth_frame_to_fps(1), 30);
        assert_eq!(every_nth_frame_to_fps(2), 15);
        assert_eq!(every_nth_frame_to_fps(3), 10);
        assert_eq!(every_nth_frame_to_fps(30), 1);
        assert_eq!(every_nth_frame_to_fps(999), 1);

        let raw = ScreencastConfig {
            format: " PNG ".to_owned(),
            quality: 2,
            max_width: 10,
            max_height: 99_999,
            every_nth_frame: 0,
        };
        let clean = sanitize_screencast_config(&raw);
        assert_eq!(clean.format, "png");
        assert_eq!(clean.quality, MIN_SCREENCAST_QUALITY);
        assert_eq!(clean.max_width, MIN_SCREENCAST_DIMENSION);
        assert_eq!(clean.max_height, MAX_SCREENCAST_HEIGHT);
        assert_eq!(clean.every_nth_frame, 1);

        let fallback = sanitize_screencast_config(&ScreencastConfig {
            format: "webp".to_owned(),
            quality: 120,
            max_width: 5000,
            max_height: 32,
            every_nth_frame: 4,
        });
        assert_eq!(fallback.format, "jpeg");
        assert_eq!(fallback.quality, MAX_SCREENCAST_QUALITY);
        assert_eq!(fallback.max_width, MAX_SCREENCAST_WIDTH);
        assert_eq!(fallback.max_height, MIN_SCREENCAST_DIMENSION);
        assert_eq!(fallback.every_nth_frame, 4);
    }

    #[test]
    fn human_input_pointer_serde_and_validation() -> SahasraResult<()> {
        let Ok(move_req) = serde_json::from_str::<HumanInputRequest>(
            r#"{"kind":"pointer","event":" move ","x":120.5,"y":340.0}"#,
        ) else {
            panic!("failed to parse pointer move request");
        };
        assert_eq!(move_req.kind_str(), "pointer");
        let ValidatedHumanInput::Pointer(move_ev) = move_req.to_proto_event()? else {
            panic!("expected ValidatedHumanInput::Pointer");
        };
        assert_eq!(move_ev.kind, PointerEventKind::Move);
        assert_f64_close(move_ev.x, 120.5);
        assert_f64_close(move_ev.y, 340.0);
        assert_eq!(move_ev.button, MouseButton::None);
        assert_eq!(move_ev.click_count, 0);
        assert_f64_close(move_ev.delta_x, 0.0);
        assert_f64_close(move_ev.delta_y, 0.0);

        let Ok(down_req) = serde_json::from_str::<HumanInputRequest>(
            r#"{"kind":"pointer","event":"down","x":10,"y":20}"#,
        ) else {
            panic!("failed to parse pointer down request");
        };
        let ValidatedHumanInput::Pointer(down_ev) = down_req.to_proto_event()? else {
            panic!("expected ValidatedHumanInput::Pointer");
        };
        assert_eq!(down_ev.kind, PointerEventKind::Down);
        assert_eq!(down_ev.button, MouseButton::Left);
        assert_eq!(down_ev.click_count, 1);

        let Ok(up_req) = serde_json::from_str::<HumanInputRequest>(
            r#"{"kind":"pointer","event":"up","x":10,"y":20,"button":"right","click_count":2}"#,
        ) else {
            panic!("failed to parse pointer up request");
        };
        let ValidatedHumanInput::Pointer(up_ev) = up_req.to_proto_event()? else {
            panic!("expected ValidatedHumanInput::Pointer");
        };
        assert_eq!(up_ev.kind, PointerEventKind::Up);
        assert_eq!(up_ev.button, MouseButton::Right);
        assert_eq!(up_ev.click_count, 2);

        let Ok(wheel_req) = serde_json::from_str::<HumanInputRequest>(
            r#"{"kind":"pointer","event":"wheel","x":50,"y":60,"delta_x":-12.5,"delta_y":120.0}"#,
        ) else {
            panic!("failed to parse pointer wheel request");
        };
        let ValidatedHumanInput::Pointer(wheel_ev) = wheel_req.to_proto_event()? else {
            panic!("expected ValidatedHumanInput::Pointer");
        };
        assert_eq!(wheel_ev.kind, PointerEventKind::Wheel);
        assert_eq!(wheel_ev.button, MouseButton::None);
        assert_eq!(wheel_ev.click_count, 0);
        assert_f64_close(wheel_ev.delta_x, -12.5);
        assert_f64_close(wheel_ev.delta_y, 120.0);

        Ok(())
    }

    #[test]
    fn human_input_pointer_rejects_invalid_inputs() {
        let pointer = |event: &str,
                       x: f64,
                       y: f64,
                       button: Option<&str>,
                       click_count: Option<u32>,
                       delta_x: Option<f64>,
                       delta_y: Option<f64>| HumanInputRequest::Pointer {
            event: event.to_owned(),
            x,
            y,
            button: button.map(str::to_owned),
            click_count,
            delta_x,
            delta_y,
        };

        let invalid_cases = vec![
            pointer("drag", 0.0, 0.0, None, None, None, None),
            pointer("move", -1.0, 0.0, None, None, None, None),
            pointer("move", f64::NAN, 10.0, None, None, None, None),
            pointer("move", 10.0, f64::INFINITY, None, None, None, None),
            pointer(
                "wheel",
                10.0,
                10.0,
                None,
                None,
                Some(f64::NEG_INFINITY),
                None,
            ),
            pointer("down", 10.0, 10.0, Some("thumb"), None, None, None),
            pointer("down", 10.0, 10.0, None, Some(0), None, None),
            pointer("up", 10.0, 10.0, None, Some(11), None, None),
        ];

        for invalid in invalid_cases {
            let Err(err) = invalid.to_proto_event() else {
                panic!("expected InvalidConfig for invalid pointer input: {invalid:?}");
            };
            assert_eq!(err.code(), ErrorCode::InvalidConfig);
        }
    }

    #[test]
    fn human_input_key_serde_and_validation() -> SahasraResult<()> {
        let Ok(enter_req) = serde_json::from_str::<HumanInputRequest>(
            r#"{"kind":"key","event":"down","key":"Enter"}"#,
        ) else {
            panic!("failed to parse key down request");
        };
        assert_eq!(enter_req.kind_str(), "key");
        let ValidatedHumanInput::Key(enter_ev) = enter_req.to_proto_event()? else {
            panic!("expected ValidatedHumanInput::Key");
        };
        assert_eq!(enter_ev.kind, KeyEventKind::Down);
        assert_eq!(enter_ev.key, "Enter");
        assert_eq!(enter_ev.code.as_deref(), Some("Enter"));
        assert_eq!(enter_ev.text.as_deref(), Some("\r"));
        assert_eq!(enter_ev.windows_virtual_key_code, Some(13));
        assert_eq!(enter_ev.modifiers, 0);

        let Ok(space_req) = serde_json::from_str::<HumanInputRequest>(
            r#"{"kind":"key","event":"char","key":" ","modifiers":8}"#,
        ) else {
            panic!("failed to parse space char request");
        };
        let ValidatedHumanInput::Key(space_ev) = space_req.to_proto_event()? else {
            panic!("expected ValidatedHumanInput::Key");
        };
        assert_eq!(space_ev.kind, KeyEventKind::Char);
        assert_eq!(space_ev.key, " ");
        assert_eq!(space_ev.text.as_deref(), Some(" "));
        assert_eq!(space_ev.modifiers, 8);

        let Ok(up_req) = serde_json::from_str::<HumanInputRequest>(
            r#"{"kind":"key","event":" up ","key":"a","code":"KeyA","text":"A","modifiers":15}"#,
        ) else {
            panic!("failed to parse key up override request");
        };
        let ValidatedHumanInput::Key(up_ev) = up_req.to_proto_event()? else {
            panic!("expected ValidatedHumanInput::Key");
        };
        assert_eq!(up_ev.kind, KeyEventKind::Up);
        assert_eq!(up_ev.key, "a");
        assert_eq!(up_ev.code.as_deref(), Some("KeyA"));
        assert_eq!(up_ev.text.as_deref(), Some("A"));
        assert_eq!(up_ev.windows_virtual_key_code, Some(65));
        assert_eq!(up_ev.modifiers, 15);

        let invalid_cases = vec![
            HumanInputRequest::Key {
                event: "press".to_owned(),
                key: "a".to_owned(),
                code: None,
                text: None,
                modifiers: None,
            },
            HumanInputRequest::Key {
                event: "down".to_owned(),
                key: String::new(),
                code: None,
                text: None,
                modifiers: None,
            },
            HumanInputRequest::Key {
                event: "down".to_owned(),
                key: "a".to_owned(),
                code: None,
                text: None,
                modifiers: Some(16),
            },
        ];

        for invalid in invalid_cases {
            let Err(err) = invalid.to_proto_event() else {
                panic!("expected InvalidConfig for invalid key input: {invalid:?}");
            };
            assert_eq!(err.code(), ErrorCode::InvalidConfig);
        }

        Ok(())
    }

    #[test]
    fn governor_math_edge_cases() {
        // Zero limit edge cases
        assert_eq!(compute_utilization_pct(0, 0), 0);
        assert_eq!(compute_utilization_pct(100, 0), u16::MAX);
        assert_f64_close(compute_overshoot_pct(0, 0), 0.0);
        assert_f64_close(compute_overshoot_pct(100, 0), 0.0);
        assert_eq!(watermark_for_usage(0, 0), "normal");
        assert_eq!(watermark_for_usage(1, 0), "critical");
        assert_eq!(target_mb_below_warn(0), 0);

        // Threshold boundaries at 75% and 85%
        assert_eq!(compute_utilization_pct(749, 1000), 74);
        assert_eq!(watermark_for_usage(749, 1000), "normal");
        assert_eq!(compute_utilization_pct(750, 1000), 75);
        assert_eq!(watermark_for_usage(750, 1000), "warn");
        assert_eq!(compute_utilization_pct(849, 1000), 84);
        assert_eq!(watermark_for_usage(849, 1000), "warn");
        assert_eq!(compute_utilization_pct(850, 1000), 85);
        assert_eq!(watermark_for_usage(850, 1000), "critical");

        // Over 100% usage and overshoot rounding to 2 decimal places
        assert_eq!(compute_utilization_pct(1200, 1000), 120);
        assert_eq!(watermark_for_usage(1200, 1000), "critical");
        assert_f64_close(compute_overshoot_pct(1000, 1000), 0.0);
        assert_f64_close(compute_overshoot_pct(1050, 1000), 5.0);
        assert_f64_close(compute_overshoot_pct(1001, 300), 233.67);
        assert_f64_close(compute_overshoot_pct(520, 512), 1.56);

        // Largest integer MiB strictly below 75%
        assert_eq!(target_mb_below_warn(1), 0);
        assert_eq!(target_mb_below_warn(100), 74);
        assert_eq!(target_mb_below_warn(512), 383);
        assert_eq!(target_mb_below_warn(1000), 749);
        assert_eq!(target_mb_below_warn(1001), 750);
        assert_eq!(
            watermark_for_usage(target_mb_below_warn(512), 512),
            "normal"
        );
        assert_eq!(
            watermark_for_usage(target_mb_below_warn(512) + 1, 512),
            "warn"
        );
        assert_eq!(
            watermark_for_usage(target_mb_below_warn(1001), 1001),
            "normal"
        );
        assert_eq!(
            watermark_for_usage(target_mb_below_warn(1001) + 1, 1001),
            "warn"
        );
    }

    #[test]
    fn synthetic_frames_and_dto_json_roundtrip() {
        let jpeg_cfg = ScreencastConfig {
            format: "jpeg".to_owned(),
            quality: 80,
            max_width: 640,
            max_height: 360,
            every_nth_frame: 2,
        };
        let jpeg_frame = synthetic_screencast_frame("hand-1", 7, &jpeg_cfg, 99);
        assert_eq!(jpeg_frame.hand_id, "hand-1");
        assert_eq!(jpeg_frame.seq, 7);
        assert_eq!(jpeg_frame.format, "jpeg");
        assert_eq!(jpeg_frame.width, 640);
        assert_eq!(jpeg_frame.height, 360);
        assert_eq!(jpeg_frame.fps_target, MAX_SCREENCAST_FPS);
        assert!(jpeg_frame.timestamp_ms > 0);
        assert!(jpeg_frame.data_base64.starts_with("/9j/"));

        let Ok(jpeg_bytes) = decode_base64_for_test(&jpeg_frame.data_base64) else {
            panic!("synthetic JPEG base64 must decode cleanly");
        };
        assert!(jpeg_bytes.starts_with(&[0xFF, 0xD8, 0xFF]));
        assert!(jpeg_bytes.ends_with(&[0xFF, 0xD9]));

        let png_cfg = ScreencastConfig {
            format: "png".to_owned(),
            quality: 50,
            max_width: 10,
            max_height: 5000,
            every_nth_frame: 0,
        };
        let png_frame = synthetic_screencast_frame("hand-2", 8, &png_cfg, 0);
        assert_eq!(png_frame.format, "png");
        assert_eq!(png_frame.width, MIN_SCREENCAST_DIMENSION);
        assert_eq!(png_frame.height, MAX_SCREENCAST_HEIGHT);
        assert_eq!(png_frame.fps_target, MIN_SCREENCAST_FPS);
        assert!(png_frame.data_base64.starts_with("iVBORw0KGgo"));

        let Ok(png_bytes) = decode_base64_for_test(&png_frame.data_base64) else {
            panic!("synthetic PNG base64 must decode cleanly");
        };
        assert!(png_bytes.starts_with(&[0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A]));
        assert!(png_bytes.ends_with(&[b'I', b'E', b'N', b'D', 0xAE, 0x42, 0x60, 0x82]));
    }

    #[test]
    fn v02_control_dtos_json_roundtrip() {
        let jpeg_frame = synthetic_screencast_frame(
            "hand-1",
            7,
            &ScreencastConfig {
                format: "jpeg".to_owned(),
                quality: 80,
                max_width: 640,
                max_height: 360,
                every_nth_frame: 2,
            },
            15,
        );

        assert_json_roundtrip(&ScreencastQuery {
            fps: Some(20),
            quality: Some(75),
            max_width: Some(640),
            max_height: Some(360),
        });
        assert_json_roundtrip(&jpeg_frame);
        assert_json_roundtrip(&HumanInputRequest::Pointer {
            event: "down".to_owned(),
            x: 42.5,
            y: 88.25,
            button: Some("left".to_owned()),
            click_count: Some(1),
            delta_x: None,
            delta_y: None,
        });
        assert_json_roundtrip(&HumanInputRequest::Key {
            event: "down".to_owned(),
            key: "Enter".to_owned(),
            code: Some("Enter".to_owned()),
            text: Some("\r".to_owned()),
            modifiers: Some(2),
        });
        assert_json_roundtrip(&HumanInputResponse {
            hand_id: "hand-1".to_owned(),
            accepted: true,
            kind: "pointer".to_owned(),
            rtt_ms: 4,
        });
        assert_json_roundtrip(&RamGovernorStatus {
            watermark: "critical".to_owned(),
            used_mb: 480,
            limit_mb: 512,
            utilization_pct: 93,
            overshoot_pct: 0.0,
            active_hands: 3,
            hibernated_hands: 1,
            recommended_evictions: vec!["hand-1".to_owned()],
        });
        assert_json_roundtrip(&RamGovernorEnforceRequest {
            dry_run: Some(true),
            force_target_mb: Some(256),
        });
        assert_json_roundtrip(&RamGovernorEnforceResponse {
            watermark_before: "critical".to_owned(),
            watermark_after: "normal".to_owned(),
            used_mb_before: 480,
            used_mb_after: 320,
            limit_mb: 512,
            overshoot_pct: 0.0,
            evicted_hands: vec!["hand-1".to_owned()],
            enforcement_ms: 12,
            dry_run: false,
        });
    }

    fn assert_json_roundtrip<T>(value: &T)
    where
        T: Serialize + for<'de> Deserialize<'de> + PartialEq + std::fmt::Debug,
    {
        let Ok(encoded) = serde_json::to_string(value) else {
            panic!("failed to serialize DTO: {value:?}");
        };
        let Ok(decoded) = serde_json::from_str::<T>(&encoded) else {
            panic!("failed to deserialize DTO from `{encoded}`");
        };
        assert_eq!(&decoded, value);
    }
}
