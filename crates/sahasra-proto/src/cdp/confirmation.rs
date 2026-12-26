//! Confirmation uses the same resolved object throughout. Never heal a stale
//! verification target by finding a similar field on the new page.

use super::{
    ChromiumCdpDriver, FormActionTarget, HandId, SahasraError, SahasraResult, WAIT_POLL_INTERVAL,
    json,
};
use std::time::Duration;
use tokio::time::{Instant, sleep, timeout_at};

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum FillRule {
    Exact,
    Digits,
}

// Return only the comparison result. A missing/detached control is distinct
// from a mismatch and must end the wait, even if a new control looks identical.
const VALUE_MATCH_JS: &str = r#"function(expected, digits) {
    if (!this.isConnected || this.nodeType !== 1) return null;
    let actual;
    if (this.localName === "input" || this.localName === "textarea") {
        actual = this.value;
    } else if (this.isContentEditable && !this.parentElement?.isContentEditable) {
        const empty = !this.firstChild ||
            (this.childNodes.length === 1 && this.firstChild.nodeName === "BR");
        actual = empty ? "" : this.innerText;
    } else {
        return null;
    }
    if (typeof actual !== "string") return null;
    if (!digits) return actual === expected;
    if (this.localName !== "input" || !["text", "tel", "search"].includes(this.type))
        return null;
    // Only phone separators may be introduced. Do not use /\D/g: it would
    // silently accept arbitrary letters, decimal points or a changed sign.
    return !/^\s*-/.test(actual) && actual.replace(/[ ()-]/g, "") === expected;
}"#;

impl ChromiumCdpDriver {
    pub(super) async fn form_value_matches(
        &self,
        target: &FormActionTarget,
        text: &str,
        rule: FillRule,
    ) -> SahasraResult<bool> {
        let result = self
            .client
            .call_in_session(
                target.session_id.as_deref(),
                "Runtime.callFunctionOn",
                json!({
                    "objectId": target.remote_object,
                    "functionDeclaration": VALUE_MATCH_JS,
                    "arguments": [{"value": text}, {"value": rule == FillRule::Digits}],
                    "returnByValue": true,
                }),
            )
            .await
            .map_err(|_| SahasraError::ConfirmationFailed)?;
        // Never include page-provided exception text or field contents in
        // errors. The page may be showing credentials or other private data.
        if !result["exceptionDetails"].is_null() {
            return Err(SahasraError::ConfirmationFailed);
        }
        result["result"]["value"]
            .as_bool()
            .ok_or(SahasraError::ConfirmationFailed)
    }

    pub(super) async fn wait_for_value(
        &self,
        hand_id: &HandId,
        handle: &str,
        text: &str,
        stable_ms: u64,
        timeout_ms: u64,
    ) -> SahasraResult<()> {
        // ActKind::validate_options has bounded both durations before dispatch.
        let deadline = Instant::now() + Duration::from_millis(timeout_ms);
        let target = timeout_at(deadline, self.form_action_target(hand_id, handle))
            .await
            .ok()
            .and_then(Result::ok)
            .ok_or(SahasraError::ConfirmationFailed)?;
        let text = text.replace("\r\n", "\n").replace('\r', "\n");
        let stable = Duration::from_millis(stable_ms);
        let result = timeout_at(deadline, async {
            let mut matched_since = None;
            loop {
                let matches = self
                    .form_value_matches(&target, &text, FillRule::Exact)
                    .await?;
                let now = Instant::now();
                if now >= deadline {
                    return Err(SahasraError::ConfirmationFailed);
                }
                let interval = if matches {
                    let elapsed = now.duration_since(*matched_since.get_or_insert(now));
                    if elapsed >= stable {
                        return Ok(());
                    }
                    stable.saturating_sub(elapsed).min(WAIT_POLL_INTERVAL)
                } else {
                    matched_since = None;
                    WAIT_POLL_INTERVAL
                };
                sleep(interval).await;
            }
        })
        .await;
        // A wedged renderer must not add a second full CDP timeout during
        // best-effort cleanup of the resolved node.
        let _ = timeout_at(deadline, self.release_action_target(&target)).await;
        result.unwrap_or(Err(SahasraError::ConfirmationFailed))
    }
}
