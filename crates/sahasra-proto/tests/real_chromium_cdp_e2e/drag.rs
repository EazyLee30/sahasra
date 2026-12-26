use super::{
    ActKind, ActRequest, BrowserDriver, ChromeProcessGuard, ChromeResolution, ChromiumCdpDriver,
    FixtureServerGuard, HandId, SnapshotRequest, SnapshotResponse, TestResult, eval_js_value,
    find_handle_by_role_and_name, json, poll_page_ws_debugger_url, resolve_chrome_for_test,
    wait_for_page_load_complete,
};

pub(super) const HTML: &str = r##"<!doctype html>
<meta charset="utf-8">
<title>Drag fixture</title>
<style>
  body { font-family: sans-serif; user-select: none; }
  .row { display: flex; gap: 250px; margin: 20px; }
  .box { width: 100px; height: 55px; display: grid; place-items: center; background: #c0ecfc; }
  .cover { position: fixed; z-index: 9; background: #ecc; }
</style>
<div class="row">
  <div id="pointer-source" class="box" role="button" aria-label="Pointer source">Move me</div>
  <div id="pointer-target" class="box" role="button" aria-label="Pointer target"><span>Here</span></div>
</div>
<div class="row">
  <div id="html-source" class="box" draggable="true" role="button" aria-label="Native source">Drag me</div>
  <div id="html-target" class="box" role="button" aria-label="Native target"><span>Drop here</span></div>
</div>
<button id="apply-btn">Recovery click</button>
<iframe title="Drag frame" srcdoc="<button>Frame target</button>"></iframe>
<script>
  window.events = [];
  window.cover = (id) => {
    const { left, top, width, height } = document.getElementById(id).getBoundingClientRect();
    const el = document.createElement("div");
    el.id = "overlay";
    el.className = "cover";
    Object.assign(el.style, { left: left + "px", top: top + "px", width: width + "px", height: height + "px" });
    el.addEventListener("dragover", e => e.preventDefault());
    el.addEventListener("drop", e => events.push(["overlay-drop", e.isTrusted]));
    document.body.append(el);
  };
  for (const type of ["pointerdown", "pointermove", "pointerup"]) {
    document.addEventListener(type, e => {
      if (type !== "pointermove" || e.buttons) {
        events.push([type, e.target.closest("[id]")?.id || "", e.buttons, e.isTrusted]);
      }
    });
  }
  document.querySelector("#apply-btn").addEventListener("click", e => events.push(["click", e.isTrusted]));
  const source = document.querySelector("#html-source");
  const target = document.querySelector("#html-target");
  source.addEventListener("dragstart", e => {
    e.dataTransfer.setData("text/plain", "payload from dragstart");
    events.push(["dragstart", e.isTrusted]);
  });
  target.addEventListener("dragover", e => {
    e.preventDefault();
    events.push(["dragover", e.isTrusted]);
    if (target.dataset.coverOnDragover && !document.getElementById("overlay")) cover(target.id);
  });
  target.addEventListener("drop", e => {
    e.preventDefault();
    events.push(["drop", e.isTrusted, e.dataTransfer.getData("text/plain")]);
  });
  source.addEventListener("dragend", e => events.push(["dragend", e.isTrusted]));
</script>
"##;

struct DragFixture {
    driver: ChromiumCdpDriver,
    hand: HandId,
    snapshot: SnapshotResponse,
    _chrome: ChromeProcessGuard,
    _server: FixtureServerGuard,
}

impl DragFixture {
    async fn start() -> TestResult<Option<Self>> {
        let ChromeResolution::Found(chrome_bin) = resolve_chrome_for_test()? else {
            eprintln!("SKIP real Chromium drag: no Chrome/Chromium binary found");
            return Ok(None);
        };
        let server = FixtureServerGuard::start().await?;
        let mut chrome = ChromeProcessGuard::spawn(&chrome_bin)?;
        let driver =
            ChromiumCdpDriver::connect(poll_page_ws_debugger_url(&mut chrome).await?).await?;
        let url = format!("{}drag", server.base_url());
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

    fn handle(&self, name: &str) -> TestResult<String> {
        find_handle_by_role_and_name(&self.snapshot, "button", name)
    }

    async fn drag(
        &self,
        source: &str,
        target: &str,
    ) -> sahasra_core::SahasraResult<sahasra_core::ActResponse> {
        self.driver
            .act(
                &self.hand,
                &ActRequest {
                    actions: vec![ActKind::Drag {
                        handle: source.to_owned(),
                        target_handle: target.to_owned(),
                    }],
                },
            )
            .await
    }

    async fn events(&self) -> TestResult<Vec<serde_json::Value>> {
        Ok(serde_json::from_value(
            eval_js_value(&self.driver, "events").await?,
        )?)
    }
}

#[tokio::test]
async fn real_chromium_drag_pointer_and_rejects_invalid_endpoints() -> TestResult {
    let Some(fixture) = DragFixture::start().await? else {
        return Ok(());
    };
    let source = fixture.handle("Pointer source")?;
    let target = fixture.handle("Pointer target")?;
    let frame = fixture.handle("Frame target")?;

    for (from, to, error) in [
        ("@h1:e999", target.as_str(), "STALE_ELEMENT_REF"),
        (source.as_str(), "@h1:e999", "STALE_ELEMENT_REF"),
        (source.as_str(), frame.as_str(), "cross-frame"),
    ] {
        let Err(err) = fixture.drag(from, to).await else {
            panic!("drag from {from} to {to} unexpectedly succeeded");
        };
        assert!(err.to_string().contains(error), "{err}");
    }
    for id in ["pointer-source", "pointer-target"] {
        eval_js_value(&fixture.driver, &format!("cover('{id}')")).await?;
        let Err(err) = fixture.drag(&source, &target).await else {
            panic!("drag unexpectedly succeeded with {id} covered");
        };
        assert!(err.to_string().contains("pointer events"), "{err}");
        eval_js_value(
            &fixture.driver,
            "document.getElementById('overlay').remove()",
        )
        .await?;
    }
    assert!(fixture.events().await?.is_empty());

    assert_eq!(fixture.drag(&source, &target).await?.applied, 1);
    let events = fixture.events().await?;
    assert_eq!(
        events.first(),
        Some(&json!(["pointerdown", "pointer-source", 1, true]))
    );
    assert!(
        events.contains(&json!(["pointermove", "pointer-target", 1, true])),
        "{events:?}"
    );
    assert_eq!(
        events.last(),
        Some(&json!(["pointerup", "pointer-target", 0, true]))
    );
    fixture.driver.close().await?;
    Ok(())
}

#[tokio::test]
async fn real_chromium_drag_html5_drop_and_recovers_after_target_is_covered() -> TestResult {
    let Some(fixture) = DragFixture::start().await? else {
        return Ok(());
    };
    let source = fixture.handle("Native source")?;
    let target = fixture.handle("Native target")?;
    eval_js_value(
        &fixture.driver,
        "document.getElementById('html-target').dataset.coverOnDragover = 'true'",
    )
    .await?;
    let Err(err) = fixture.drag(&source, &target).await else {
        panic!("drag unexpectedly succeeded after the drop target was covered");
    };
    assert!(err.to_string().contains("pointer events"), "{err}");
    let events = fixture.events().await?;
    assert!(events.contains(&json!(["dragstart", true])), "{events:?}");
    assert!(events.contains(&json!(["dragover", true])), "{events:?}");
    assert!(events.contains(&json!(["dragend", true])), "{events:?}");
    // An actual mouse-up, with the button cleared, follows Chromium's drag cancellation.
    assert!(
        events.contains(&json!(["pointerup", "overlay", 0, true])),
        "{events:?}"
    );
    assert!(
        !events
            .iter()
            .any(|e| e[0] == "drop" || e[0] == "overlay-drop"),
        "{events:?}"
    );

    eval_js_value(
        &fixture.driver,
        "document.getElementById('overlay').remove(); delete document.getElementById('html-target').dataset.coverOnDragover; events.length = 0",
    ).await?;
    let click = ActKind::Click {
        handle: fixture.handle("Recovery click")?,
    };
    fixture
        .driver
        .act(
            &fixture.hand,
            &ActRequest {
                actions: vec![click],
            },
        )
        .await?;
    assert_eq!(fixture.drag(&source, &target).await?.applied, 1);
    let events = fixture.events().await?;
    for event in [
        json!(["click", true]),
        json!(["dragstart", true]),
        json!(["dragover", true]),
        json!(["drop", true, "payload from dragstart"]),
        json!(["dragend", true]),
    ] {
        assert!(events.contains(&event), "missing {event} in {events:?}");
    }
    fixture.driver.close().await?;
    Ok(())
}
