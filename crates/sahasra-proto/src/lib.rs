//! Pluggable browser protocol drivers, thin native CDP WebSocket client,
//! built-in pure-Rust native HTTP Eco driver, compact AXTree pruner,
//! Delta Diff engine, and deterministic mock driver.

pub mod axtree;
mod browser_dialogs;
pub mod cdp;
pub mod driver;
pub mod eco;
pub mod mock;
pub mod native_eco;

pub use axtree::{
    BoundingBox, RawAxNode, ResolvedElement, STALE_ELEMENT_REF_CODE, SnapshotEngine,
    parse_cdp_ax_tree,
};
pub use cdp::{CdpClient, CdpEvent, ChromiumCdpDriver, discover_ws_debugger_url};
pub use driver::{
    BrowserDriver, CookieRecord, DriverCapabilities, KeyEventKind, KeyInputEvent, MouseButton,
    NavigationResult, NetworkBodyAccess, PointerEventKind, PointerInputEvent, ScreencastConfig,
    ScreencastFrameData, StorageSnapshot,
};
pub use eco::{
    AvailableEngines, DEFAULT_LITE_BLOCKED_URL_PATTERNS, EcoCapabilityProbe, EcoCdpDriver,
    EcoFallbackReason, EcoPageSignals, EcoRouteDecision, EcoRoutingPolicy, LIGHTPANDA_BYOB_NOTICE,
    LITE_CHROMIUM_ARGS, LITE_CHROMIUM_PROFILE_FLAGS, LightpandaExternalDriver, LiteChromiumConfig,
    LiteChromiumDriver, MoliCdpDriver, NativeEcoSupportSummary, ObscuraCdpDriver,
    probe_cdp_capabilities,
};
pub use mock::{MockBrowserDriver, MockPage};
pub use native_eco::{
    NativeHttpEcoConfig, NativeHttpEcoDriver, UrlPolicyValidator, parse_html_to_ax_nodes,
};
