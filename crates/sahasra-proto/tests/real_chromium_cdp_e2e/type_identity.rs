//! Type healing and post-input focus tests against an isolated Chromium page.

use sahasra_core::{ActResponse, ErrorCode, SahasraResult};
use sahasra_proto::STALE_ELEMENT_REF_CODE;
use serde_json::Value;

use super::{
    ActKind, ActRequest, BrowserDriver, ChromeProcessGuard, ChromeResolution, ChromiumCdpDriver,
    FixtureFocus, FixtureServerGuard, HandId, SnapshotRequest, SnapshotResponse, TestResult,
    eval_js_value, find_handle_by_role_and_name, json, poll_page_ws_debugger_url,
    resolve_chrome_for_test, wait_for_page_load_complete,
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
        Self::start_with_focus(FixtureFocus::Shared).await
    }

    async fn start_with_focus(focus: FixtureFocus) -> TestResult<Option<Self>> {
        let ChromeResolution::Found(chrome_bin) = resolve_chrome_for_test()? else {
            eprintln!("SKIP real Chromium Type identity: no Chrome/Chromium binary found");
            return Ok(None);
        };
        let server = FixtureServerGuard::start_with_focus(focus).await?;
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

#[tokio::test]
async fn stale_actions_never_rebind_across_frames_or_steal_another_live_handle() -> TestResult {
    let Some(fixture) = IdentityFixture::start().await? else {
        return Ok(());
    };
    fixture.eval(r"
        window.wrongEvents = [];
        window.child = document.querySelector('#source-frame').contentDocument;
        const addControls = doc => {
            doc.body.insertAdjacentHTML('afterbegin',
                '<button id=pointer>Frame action</button>' +
                '<select id=colour aria-label=Colour><option>red</option><option>blue</option></select>');
        };
        addControls(child);
        document.body.insertAdjacentHTML('beforeend',
            '<input id=gone aria-label=Peer value=removed><input id=kept aria-label=Peer value=preserved>');
        window.addDecoys = () => {
            child.querySelector('#pointer').remove();
            child.querySelector('#colour').remove();
            document.querySelector('#gone').remove();
            addControls(document);
            const btn = document.querySelector('#pointer');
            btn.onclick = btn.onmouseenter = event => wrongEvents.push(event.type);
            document.querySelector('#colour').onchange = () => wrongEvents.push('change');
        };
        true
    ").await?;
    let snapshot = fixture
        .driver
        .snapshot(
            &fixture.hand,
            &SnapshotRequest {
                include_iframes: true,
                ..SnapshotRequest::default()
            },
        )
        .await?;
    let button = find_handle_by_role_and_name(&snapshot, "button", "Frame action")?;
    let menu = find_handle_by_role_and_name(&snapshot, "combobox", "Colour")?;
    let peer = |value| {
        snapshot
            .nodes
            .iter()
            .find(|n| n.name == "Peer" && n.value.as_deref() == Some(value))
            .map(|n| n.handle.clone())
            .ok_or("missing peer")
    };
    let gone = peer("removed")?;
    let kept = peer("preserved")?;
    fixture.eval("addDecoys()").await?;
    for action in [
        ActKind::Click {
            handle: button.clone(),
        },
        ActKind::Hover { handle: button },
        ActKind::Select {
            handle: menu,
            value: "blue".to_owned(),
        },
        ActKind::Type {
            handle: gone,
            text: "leaked".to_owned(),
            submit: false,
        },
    ] {
        let result = super::form_act(&fixture.driver, &fixture.hand, vec![action]).await;
        assert!(
            result.is_err_and(|err| err.code() == ErrorCode::TargetNotActionable
                && err.to_string().contains(STALE_ELEMENT_REF_CODE)),
            "a detached handle must stay in its original document and must not alias a live handle"
        );
        assert_eq!(
            fixture.eval("[wrongEvents, document.querySelector('#colour').value, document.querySelector('#kept').value]").await?,
            json!([[], "red", "preserved"])
        );
    }
    // The existing field still owns its handle.
    assert_eq!(fixture.type_on(&kept, "ok", false).await?.applied, 1);
    assert_eq!(
        fixture
            .eval("document.querySelector('#kept').value.includes('ok')")
            .await?,
        json!(true)
    );
    fixture.driver.close().await?;
    Ok(())
}

#[tokio::test]
async fn form_edits_recheck_focus_and_disabled_shadow_hosts_before_input() -> TestResult {
    let Some(fixture) = IdentityFixture::start().await? else {
        return Ok(());
    };
    fixture.eval(r"
        window.stray = [];
        window.bait = document.querySelector('#other');
        bait.oninput = () => stray.push('other input');
        const move = () => { bait.focus(); bait.select(); };
        document.body.insertAdjacentHTML('beforeend',
            '<input id=delayed aria-label=Deferred value=original>' +
            '<textarea id=multi aria-label=Multiline></textarea><div id=host></div>');
        document.querySelector('#delayed').onfocus = () => queueMicrotask(move);
        document.querySelector('#multi').oninput = move;
        const host = document.querySelector('#host');
        const shadow = host.attachShadow({mode:'open'});
        shadow.innerHTML = '<button>Shadow submit</button><input aria-label=Shadow value=unchanged>';
        shadow.querySelector('button').onclick = () => stray.push('click');
        shadow.querySelector('input').oninput = () => stray.push('shadow input');
        true
    ").await?;
    let snapshot = fixture
        .driver
        .snapshot(&fixture.hand, &SnapshotRequest::default())
        .await?;
    let text = |name| find_handle_by_role_and_name(&snapshot, "textbox", name);
    let delayed = text("Deferred")?;
    let multiline = text("Multiline")?;
    let shadow = text("Shadow")?;
    let button = find_handle_by_role_and_name(&snapshot, "button", "Shadow submit")?;
    fixture
        .eval("document.querySelector('#host').setAttribute('aria-disabled', 'true')")
        .await?;
    for action in [
        ActKind::Focus {
            handle: delayed.clone(),
        },
        ActKind::Fill {
            handle: delayed.clone(),
            text: "wrong".to_owned(),
        },
        ActKind::Clear { handle: delayed },
        ActKind::Click { handle: button },
        ActKind::Fill {
            handle: shadow,
            text: "wrong".to_owned(),
        },
        ActKind::Fill {
            handle: multiline,
            text: "first\nsecond".to_owned(),
        },
    ] {
        let result = super::form_act(&fixture.driver, &fixture.hand, vec![action]).await;
        assert!(
            matches!(
                result,
                Err(sahasra_core::SahasraError::TargetNotActionable(_))
            ),
            "{result:?}"
        );
        assert_eq!(
            fixture
                .eval("[stray, bait.value, document.querySelector('#delayed').value, enterTargets]")
                .await?,
            json!([[], "untouched", "original", []])
        );
    }
    // The first line was accepted before its input handler moved focus.
    assert_eq!(
        fixture
            .eval("document.querySelector('#multi').value")
            .await?,
        json!("first")
    );
    fixture.driver.close().await?;
    Ok(())
}

async fn put_fixture_in_background(fixture: &IdentityFixture) -> TestResult {
    // A blank tab can leave keyboard focus in Chrome's address bar on macOS.
    // Load a second copy of the loopback form and establish a real keyboard
    // recipient before counting events. Never retry the edits under test.
    let client = fixture.driver.client();
    let page = client
        .call(
            "Target.createTarget",
            json!({"url":fixture.snapshot.url,"background":true}),
        )
        .await?;
    let attached = client
        .call(
            "Target.attachToTarget",
            json!({"targetId":page["targetId"], "flatten":true}),
        )
        .await?;
    let session = attached["sessionId"]
        .as_str()
        .ok_or("missing new tab session")?;
    let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(5);
    loop {
        client
            .call_in_session(Some(session), "Page.bringToFront", json!({}))
            .await?;
        let peer = client
            .call_in_session(
                Some(session),
                "Runtime.evaluate",
                json!({
                    "expression": r"(() => {
                        const field = document.getElementById('other');
                        if (!field || document.readyState !== 'complete') return false;
                        field.focus();
                        return document.hasFocus() && document.activeElement === field;
                    })()",
                    "returnByValue": true
                }),
            )
            .await;
        let original = fixture.eval("document.hasFocus()").await?;
        // The initial navigation can replace the peer's execution context
        // between attachment and the first probe.
        if original == json!(false)
            && peer
                .as_ref()
                .is_ok_and(|reply| reply["result"]["value"] == json!(true))
        {
            return Ok(());
        }
        if tokio::time::Instant::now() >= deadline {
            return Err(format!(
                "could not move focus to the second tab, original={original}, peer={peer:?}"
            )
            .into());
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
}

#[tokio::test]
async fn rejected_form_edits_do_not_activate_a_background_page() -> TestResult {
    let Some(fixture) = IdentityFixture::start_with_focus(FixtureFocus::Exclusive).await? else {
        return Ok(());
    };
    let disabled = fixture.textbox("Input redirects focus")?;
    let readonly = fixture.textbox("Other editor")?;
    fixture
        .eval(
            r"
        document.querySelector('#redirect').disabled = true;
        document.querySelector('#other').readOnly = true;
    ",
        )
        .await?;
    put_fixture_in_background(&fixture).await?;
    fixture
        .eval("window.activations = 0; window.addEventListener('focus', () => ++activations)")
        .await?;
    for action in [
        ActKind::Focus { handle: disabled },
        ActKind::Fill {
            handle: readonly.clone(),
            text: "wrong".to_owned(),
        },
        ActKind::Clear {
            handle: readonly.clone(),
        },
    ] {
        let result = super::form_act(&fixture.driver, &fixture.hand, vec![action]).await;
        assert!(result.is_err_and(|err| err.code() == ErrorCode::TargetNotActionable));
        assert_eq!(
            fixture
                .eval("[document.hasFocus(), activations, document.querySelector('#other').value]")
                .await?,
            json!([false, 0, "untouched"])
        );
    }
    fixture
        .eval("document.querySelector('#other').readOnly = false")
        .await?;
    super::form_act(
        &fixture.driver,
        &fixture.hand,
        vec![ActKind::Fill {
            handle: readonly,
            text: "ready".to_owned(),
        }],
    )
    .await?;
    assert_eq!(
        fixture
            .eval("[document.hasFocus(), document.querySelector('#other').value]")
            .await?,
        json!([true, "ready"])
    );
    fixture.driver.close().await?;
    Ok(())
}
