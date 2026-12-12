//! Type healing and post-input focus tests against an isolated Chromium page.

use sahasra_core::{ActResponse, ErrorCode, SahasraResult};
use sahasra_proto::STALE_ELEMENT_REF_CODE;
use serde_json::Value;

use super::{
    ActKind, ActRequest, BrowserDriver, ChromeProcessGuard, ChromeResolution, ChromiumCdpDriver,
    FixtureServerGuard, HandId, SnapshotRequest, SnapshotResponse, TestResult, eval_js_value,
    find_handle_by_role_and_name, json, poll_page_ws_debugger_url, resolve_chrome_for_test,
    wait_for_page_load_complete,
};

pub(super) const HTML: &str = r#"<!doctype html>
<meta charset="utf-8">
<title>Type identity fixture</title>
<form id="source-form">
  <label>Input redirects focus <input id="redirect"></label>
  <button type="submit">Submit source</button>
</form>
<form id="other-form">
  <label>Other editor <input id="other" value="untouched"></label>
  <button type="submit">Submit other</button>
</form>
<label>Main decoy <input id="decoy" value="main"></label>
<iframe id="source-frame" title="Source frame"
  srcdoc="<label>Selected editor <input id='editor'></label>"></iframe>
<iframe id="sibling-frame" title="Sibling frame"
  srcdoc="<label>Sibling decoy <input id='editor' value='sibling'></label>"></iframe>
<button id="apply-btn">Page is ready</button>
<script>
  window.enterTargets = [];
  window.submitted = [];
  document.getElementById('redirect').oninput = () => {
    document.getElementById('other').focus();
  };
  document.addEventListener('keydown', event => {
    if (event.key === 'Enter') enterTargets.push(event.target.id);
  });
  document.addEventListener('submit', event => {
    event.preventDefault();
    submitted.push(event.target.id);
  });
</script>
"#;

struct IdentityFixture {
    driver: ChromiumCdpDriver,
    hand: HandId,
    snapshot: SnapshotResponse,
    _chrome: ChromeProcessGuard,
    _server: FixtureServerGuard,
}

impl IdentityFixture {
    async fn start() -> TestResult<Option<Self>> {
        let ChromeResolution::Found(chrome_bin) = resolve_chrome_for_test()? else {
            eprintln!("SKIP real Chromium Type identity: no Chrome/Chromium binary found");
            return Ok(None);
        };
        let server = FixtureServerGuard::start().await?;
        let mut chrome = ChromeProcessGuard::spawn(&chrome_bin)?;
        let driver =
            ChromiumCdpDriver::connect(poll_page_ws_debugger_url(&mut chrome).await?).await?;
        let url = format!("{}type-identity", server.base_url());
        driver.navigate(&url).await?;
        wait_for_page_load_complete(&driver, &url).await?;
        let hand = HandId::new("h1");
        let snapshot = driver
            .snapshot(
                &hand,
                &SnapshotRequest {
                    include_iframes: true,
                    ..SnapshotRequest::default()
                },
            )
            .await?;
        Ok(Some(Self {
            driver,
            hand,
            snapshot,
            _chrome: chrome,
            _server: server,
        }))
    }

    fn textbox(&self, name: &str) -> TestResult<String> {
        find_handle_by_role_and_name(&self.snapshot, "textbox", name)
    }

    async fn type_on(&self, handle: &str, text: &str, submit: bool) -> SahasraResult<ActResponse> {
        self.driver
            .act(
                &self.hand,
                &ActRequest {
                    actions: vec![ActKind::Type {
                        handle: handle.to_owned(),
                        text: text.to_owned(),
                        submit,
                    }],
                },
            )
            .await
    }

    async fn eval(&self, expression: &str) -> TestResult<Value> {
        eval_js_value(&self.driver, expression).await
    }
}

#[tokio::test]
async fn type_heals_only_within_the_original_iframe_document() -> TestResult {
    let Some(fixture) = IdentityFixture::start().await? else {
        return Ok(());
    };
    let handle = fixture.textbox("Selected editor")?;
    fixture.eval(r"
        window.iframeSource = document.querySelector('#source-frame');
        window.iframeSibling = document.querySelector('#sibling-frame');
        window.oldEditor = iframeSource.contentDocument.querySelector('#editor');
        oldEditor.replaceWith(oldEditor.cloneNode());
        document.querySelector('#decoy').setAttribute('aria-label', 'Selected editor');
        iframeSibling.contentDocument.querySelector('#editor').setAttribute('aria-label', 'Selected editor');
    ").await?;
    for request in [
        SnapshotRequest {
            selector: Some("#other-form".to_owned()),
            ..SnapshotRequest::default()
        },
        SnapshotRequest {
            max_nodes: Some(1),
            ..SnapshotRequest::default()
        },
    ] {
        let partial = fixture.driver.snapshot(&fixture.hand, &request).await?;
        assert!(partial.nodes.iter().all(|node| node.handle != handle));
    }
    assert_eq!(fixture.type_on(&handle, "healed", false).await?.applied, 1);
    assert_eq!(
        fixture
            .eval("[iframeSource.contentDocument.querySelector('#editor').value, oldEditor.value]")
            .await?,
        json!(["healed", ""]),
    );
    fixture
        .eval(
            r"
        window.healedEditor = iframeSource.contentDocument.querySelector('#editor');
        healedEditor.remove();
    ",
        )
        .await?;
    // Try first with a matching main-frame field, then with only a matching sibling.
    for setup in [
        "void 0",
        "document.querySelector('#decoy').removeAttribute('aria-label')",
    ] {
        fixture.eval(setup).await?;
        let Err(err) = fixture.type_on(&handle, "must not leak", true).await else {
            return Err("Type unexpectedly rebound to a different frame".into());
        };
        assert!(err.to_string().contains(STALE_ELEMENT_REF_CODE), "{err}");
        assert_eq!(
            fixture.eval("[document.querySelector('#decoy').value, iframeSibling.contentDocument.querySelector('#editor').value, enterTargets, submitted]").await?,
            json!(["main", "sibling", [], []]),
        );
    }
    let loaded = fixture.eval(r"
        (async () => {
            const oldDocument = iframeSource.contentDocument;
            await new Promise(resolve => {
                iframeSource.addEventListener('load', resolve, {once:true});
                iframeSource.srcdoc = '<label>Selected editor <input id=editor value=replacement></label>';
            });
            return iframeSource.contentDocument !== oldDocument;
        })()
    ").await?;
    assert_eq!(loaded, json!(true));
    let Err(err) = fixture.type_on(&handle, "must not leak", false).await else {
        return Err("Type unexpectedly rebound after its iframe navigated".into());
    };
    assert!(
        err.to_string().contains("original document has changed"),
        "{err}"
    );
    assert_eq!(
        fixture
            .eval("iframeSource.contentDocument.querySelector('#editor').value")
            .await?,
        json!("replacement"),
    );
    fixture.driver.close().await?;
    Ok(())
}

#[tokio::test]
async fn type_stops_before_enter_and_remaining_text_when_input_redirects_focus() -> TestResult {
    let Some(fixture) = IdentityFixture::start().await? else {
        return Ok(());
    };
    let handle = fixture.textbox("Input redirects focus")?;
    for (text, submit) in [("first", true), ("first\r\nsecond", false)] {
        fixture
            .eval("document.querySelector('#redirect').value = ''")
            .await?;
        let Err(err) = fixture.type_on(&handle, text, submit).await else {
            return Err("Type unexpectedly continued after input redirected focus".into());
        };
        assert_eq!(err.code(), ErrorCode::TargetNotActionable, "{err}");
        assert!(
            err.to_string().contains("did not retain keyboard focus"),
            "{err}"
        );
        assert_eq!(
            fixture
                .eval(
                    r"[
                document.querySelector('#redirect').value,
                document.querySelector('#other').value,
                document.activeElement.id,
                enterTargets,
                submitted
            ]"
                )
                .await?,
            json!(["first", "untouched", "other", [], []]),
        );
    }
    fixture.driver.close().await?;
    Ok(())
}
