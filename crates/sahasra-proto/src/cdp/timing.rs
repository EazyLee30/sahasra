//! Opt in with SAHASRA_CDP_TIMING=1 at process startup. Track each request
//! until it leaves the pending map, including out-of-order pipeline replies.
//! Do not print request data, identifiers, response payloads or errors.

use std::io::Write as _;
use std::sync::LazyLock;
use std::time::Instant;

static ENABLED: LazyLock<bool> =
    LazyLock::new(|| std::env::var("SAHASRA_CDP_TIMING").as_deref() == Ok("1"));

// CdpClient also accepts arbitrary caller-supplied method strings. Only emit
// known static RPC names, never untrusted input, even if it resembles a name.
const METHODS: &[&str] = &[
    "Accessibility.enable",
    "Accessibility.getFullAXTree",
    "Browser.cancelDownload",
    "Browser.close",
    "Browser.getVersion",
    "Browser.setDownloadBehavior",
    "DOM.describeNode",
    "DOM.enable",
    "DOM.focus",
    "DOM.getBoxModel",
    "DOM.getFrameOwner",
    "DOM.resolveNode",
    "DOM.scrollIntoViewIfNeeded",
    "DOM.setFileInputFiles",
    "Fetch.continueRequest",
    "Fetch.continueResponse",
    "Fetch.disable",
    "Fetch.enable",
    "Fetch.failRequest",
    "Input.cancelDragging",
    "Input.dispatchKeyEvent",
    "Input.dispatchMouseEvent",
    "Input.insertText",
    "Network.enable",
    "Network.getAllCookies",
    "Network.getCookies",
    "Network.getRequestPostData",
    "Network.getResponseBody",
    "Network.setBlockedURLs",
    "Network.setCookies",
    "Page.addScriptToEvaluateOnNewDocument",
    "Page.bringToFront",
    "Page.captureScreenshot",
    "Page.createIsolatedWorld",
    "Page.enable",
    "Page.getFrameTree",
    "Page.getLayoutMetrics",
    "Page.getNavigationHistory",
    "Page.handleJavaScriptDialog",
    "Page.navigate",
    "Page.navigateToHistoryEntry",
    "Page.printToPDF",
    "Page.reload",
    "Page.removeScriptToEvaluateOnNewDocument",
    "Page.screencastFrameAck",
    "Page.startScreencast",
    "Page.stopScreencast",
    "Runtime.callFunctionOn",
    "Runtime.enable",
    "Runtime.evaluate",
    "Runtime.getProperties",
    "Runtime.releaseObject",
    "Runtime.releaseObjectGroup",
    "Target.activateTarget",
    "Target.attachToTarget",
    "Target.closeTarget",
    "Target.createBrowserContext",
    "Target.createTarget",
    "Target.disposeBrowserContext",
    "Target.getBrowserContexts",
    "Target.getTargetInfo",
    "Target.getTargets",
];

fn method_label(method: &str) -> &'static str {
    METHODS
        .binary_search(&method)
        .map_or("other", |index| METHODS[index])
}

pub(super) struct Timer {
    method: &'static str,
    started: Instant,
}

pub(super) fn start(method: &str) -> Option<Box<Timer>> {
    ENABLED.then(|| {
        Box::new(Timer {
            method: method_label(method),
            started: Instant::now(),
        })
    })
}

impl Drop for Timer {
    fn drop(&mut self) {
        let elapsed_us = self.started.elapsed().as_micros();
        let _ = writeln!(
            std::io::stderr().lock(),
            "sahasra_cdp method={} elapsed_us={elapsed_us}",
            self.method
        );
    }
}

#[cfg(test)]
mod tests {
    use super::{METHODS, method_label};

    #[test]
    fn timing_never_logs_caller_supplied_contents() {
        assert!(METHODS.is_sorted());
        for method in METHODS {
            assert_eq!(method_label(method), *method);
        }
        for unknown in ["Runtime.secret", "Input.insertText\nsecret", "@h3:e1", ""] {
            assert_eq!(method_label(unknown), "other");
        }
    }
}
