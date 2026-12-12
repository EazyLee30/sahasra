//! Regression coverage for Type against live Chromium with a disposable profile.

use sahasra_core::{ActResponse, ErrorCode, SahasraResult};
use serde_json::Value;
use std::time::Duration;

use super::{
    ActKind, ActRequest, BrowserDriver, ChromeProcessGuard, ChromeResolution, ChromiumCdpDriver,
    FixtureServerGuard, HandId, SnapshotRequest, SnapshotResponse, TestResult, eval_js_value,
    find_handle_by_role_and_name, json, poll_page_ws_debugger_url, resolve_chrome_for_test,
    wait_for_page_load_complete,
};

pub(super) const HTML: &str = r#"<!doctype html>
<meta charset="utf-8">
<title>Type target fixture</title>
<form id="form">
  <label>First field <input id="first" value="abcd"></label>
  <button type="submit">Submit form</button>
</form>
<label>Read only <input id="readonly" value="locked" readonly></label>
<label>Disabled field <input id="disabled" value="locked" disabled></label>
<label>Checkbox <input id="checkbox" type="checkbox"></label>
<button id="apply-btn">Ordinary button</button>
<label>Hidden later <input id="hidden"></label>
<label>Detached field <input id="detached"></label>
<label>Replacement field <input id="replace"></label>
<label>Redirect field <input id="redirect"></label>
<label>Deferred redirect <input id="deferred"></label>
<div id="edit" contenteditable role="textbox" aria-label="Editable region"></div>
<iframe id="local-frame" title="Local frame" srcdoc="<label>Local frame editor <input></label>"></iframe>
<iframe id="remote-frame" title="Remote frame"></iframe>
<script>
  const first = document.querySelector('#first');
  document.querySelector('#redirect').onfocus = () => first.focus();
  document.querySelector('#deferred').onfocus = () => queueMicrotask(() => first.focus());
  window.typeEvents = [];
  window.submitted = [];
  for (const kind of ['keydown', 'beforeinput', 'input', 'click']) {
    document.addEventListener(kind, ev => typeEvents.push([ev.type, ev.target.id, ev.isTrusted]), true);
  }
  document.querySelector('#form').onsubmit = ev => {
    ev.preventDefault();
    submitted.push([first.value, ev.isTrusted]);
  };
  const remote = new URL('/type-target-frame', location.href);
  remote.hostname = 'localhost';
  document.querySelector('#remote-frame').src = remote;
</script>
"#;

pub(super) const FRAME_HTML: &str =
    r#"<!doctype html><meta charset="utf-8"><label>Cross-origin editor <input></label>"#;

struct TypeFixture {
    driver: ChromiumCdpDriver,
    hand: HandId,
    snapshot: SnapshotResponse,
    _chrome: ChromeProcessGuard,
    _server: FixtureServerGuard,
}

impl TypeFixture {
    async fn start() -> TestResult<Option<Self>> {
        let ChromeResolution::Found(chrome_bin) = resolve_chrome_for_test()? else {
            eprintln!("SKIP real Chromium Type targets: no Chrome/Chromium binary found");
            return Ok(None);
        };
        let server = FixtureServerGuard::start().await?;
        let mut chrome = ChromeProcessGuard::spawn(&chrome_bin)?;
        let driver =
            ChromiumCdpDriver::connect(poll_page_ws_debugger_url(&mut chrome).await?).await?;
        let url = format!("{}type-targets", server.base_url());
        driver.navigate(&url).await?;
        wait_for_page_load_complete(&driver, &url).await?;
        let hand = HandId::new("h1");
        let request = SnapshotRequest {
            include_iframes: true,
            ..SnapshotRequest::default()
        };
        let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
        let snapshot = loop {
            let snapshot = driver.snapshot(&hand, &request).await?;
            if snapshot
                .nodes
                .iter()
                .any(|node| node.name == "Cross-origin editor")
            {
                break snapshot;
            }
            if tokio::time::Instant::now() >= deadline {
                return Err(format!(
                    "cross-origin iframe missing from snapshot:\n{}",
                    snapshot.text
                )
                .into());
            }
            tokio::time::sleep(Duration::from_millis(40)).await;
        };
        Ok(Some(Self {
            driver,
            hand,
            snapshot,
            _chrome: chrome,
            _server: server,
        }))
    }

    async fn type_on(
        &self,
        handle: String,
        text: &str,
        submit: bool,
    ) -> SahasraResult<ActResponse> {
        self.driver
            .act(
                &self.hand,
                &ActRequest {
                    actions: vec![ActKind::Type {
                        handle,
                        text: text.to_owned(),
                        submit,
                    }],
                },
            )
            .await
    }

    fn textbox(&self, name: &str) -> TestResult<String> {
        find_handle_by_role_and_name(&self.snapshot, "textbox", name)
    }

    async fn eval(&self, expression: &str) -> TestResult<Value> {
        eval_js_value(&self.driver, expression).await
    }
}

#[tokio::test]
async fn type_rejects_invalid_targets_without_dispatching_clicks_text_or_enter() -> TestResult {
    let Some(fixture) = TypeFixture::start().await? else {
        return Ok(());
    };
    fixture
        .eval(
            r"
        document.querySelector('#first').focus();
        document.querySelector('#hidden').hidden = true;
        document.querySelector('#apply-btn').contentEditable = 'true';
        document.querySelector('#checkbox').contentEditable = 'true';
        window.oldDetached = document.querySelector('#detached');
        oldDetached.remove();
    ",
        )
        .await?;
    let button = find_handle_by_role_and_name(&fixture.snapshot, "button", "Ordinary button")?;
    let checkbox = find_handle_by_role_and_name(&fixture.snapshot, "checkbox", "Checkbox")?;
    for (handle, name, reason) in [
        (fixture.textbox("Read only")?, "Read only", "read-only"),
        (
            fixture.textbox("Disabled field")?,
            "Disabled field",
            "disabled",
        ),
        (button, "Ordinary button", "editable text input"),
        (checkbox, "Checkbox", "editable text input"),
        (
            fixture.textbox("Hidden later")?,
            "Hidden later",
            "not visible",
        ),
        (
            fixture.textbox("Redirect field")?,
            "Redirect field",
            "keyboard focus",
        ),
        (
            fixture.textbox("Deferred redirect")?,
            "Deferred redirect",
            "keyboard focus",
        ),
    ] {
        let Err(err) = fixture.type_on(handle, "xyz", true).await else {
            let state = fixture
                .eval("[document.activeElement.id, document.querySelector('#first').value, typeEvents, submitted]")
                .await?;
            return Err(format!(
                "Type succeeded on {name} instead of failing with {reason}: {state}"
            )
            .into());
        };
        assert_eq!(err.code(), ErrorCode::TargetNotActionable, "{err}");
        assert!(err.to_string().contains(reason), "{err}");
        assert_eq!(
            fixture.eval("[document.activeElement.id, document.querySelector('#first').value, typeEvents, submitted]").await?,
            json!(["first", "abcd", [], []]),
        );
    }
    let detached = fixture.textbox("Detached field")?;
    assert!(
        fixture
            .type_on(detached, "xyz", true)
            .await
            .is_err_and(|err| err
                .to_string()
                .contains(sahasra_proto::STALE_ELEMENT_REF_CODE))
    );
    assert_eq!(
        fixture.eval("[typeEvents, submitted]").await?,
        json!([[], []])
    );
    fixture.driver.close().await?;
    Ok(())
}

#[tokio::test]
async fn type_keeps_caret_insertion_submit_healing_and_frame_routing() -> TestResult {
    let Some(fixture) = TypeFixture::start().await? else {
        return Ok(());
    };
    fixture
        .eval(
            r"
        document.querySelector('#first').focus();
        document.querySelector('#first').setSelectionRange(2, 2);
        window.oldReplaced = document.querySelector('#replace');
        oldReplaced.replaceWith(oldReplaced.cloneNode());
    ",
        )
        .await?;
    let first = fixture.textbox("First field")?;
    assert_eq!(fixture.type_on(first, "✓", true).await?.applied, 1);
    assert_eq!(fixture.eval("submitted").await?, json!([["ab✓cd", true]]));
    assert!(
        fixture
            .eval("typeEvents.some(e => e[0] === 'input' && e[1] === 'first' && e[2])")
            .await?
            .as_bool()
            .unwrap_or(false)
    );
    for (name, text) in [
        ("Replacement field", "healed"),
        ("Editable region", "editable"),
        ("Local frame editor", "local typed"),
        ("Cross-origin editor", "remote typed"),
    ] {
        assert_eq!(
            fixture
                .type_on(fixture.textbox(name)?, text, false)
                .await?
                .applied,
            1,
            "{name}"
        );
    }
    assert_eq!(
        fixture
            .eval(
                r"[
        document.querySelector('#replace').value, oldReplaced.value,
        document.querySelector('#edit').textContent,
        document.querySelector('#local-frame').contentDocument.querySelector('input').value,
        document.activeElement.id
    ]"
            )
            .await?,
        json!(["healed", "", "editable", "local typed", "remote-frame"])
    );
    let refreshed = fixture
        .driver
        .snapshot(
            &fixture.hand,
            &SnapshotRequest {
                include_iframes: true,
                ..SnapshotRequest::default()
            },
        )
        .await?;
    assert!(
        refreshed
            .nodes
            .iter()
            .any(|node| node.name == "Cross-origin editor"
                && node.value.as_deref() == Some("remote typed")),
        "cross-origin input value missing from {}",
        refreshed.text
    );
    fixture.driver.close().await?;
    Ok(())
}
