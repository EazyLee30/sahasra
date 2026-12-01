//! Pluggable browser protocol drivers, thin native CDP WebSocket client,
//! compact AXTree pruner, Delta Diff engine, and deterministic mock driver.

pub mod axtree;
pub mod cdp;
pub mod driver;
pub mod mock;

pub use axtree::{
    BoundingBox, RawAxNode, ResolvedElement, STALE_ELEMENT_REF_CODE, SnapshotEngine,
    parse_cdp_ax_tree,
};
pub use cdp::{CdpClient, CdpEvent, ChromiumCdpDriver, discover_ws_debugger_url};
pub use driver::{
    BrowserDriver, CookieRecord, DriverCapabilities, KeyEventKind, KeyInputEvent, MouseButton,
    NavigationResult, PointerEventKind, PointerInputEvent, ScreencastConfig, ScreencastFrameData,
    StorageSnapshot,
};
pub use mock::{MockBrowserDriver, MockPage};
