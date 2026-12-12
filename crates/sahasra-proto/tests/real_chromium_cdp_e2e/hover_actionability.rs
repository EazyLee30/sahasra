use super::{
    ActKind, ActRequest, BrowserDriver, ChromeProcessGuard, ChromeResolution, ChromiumCdpDriver,
    FixtureServerGuard, HandId, SnapshotRequest, TestResult, eval_js_value,
    find_handle_by_role_and_name, json, poll_page_ws_debugger_url, resolve_chrome_for_test,
    wait_for_page_load_complete,
};
use sahasra_core::SahasraError;

pub(super) const HTML: &str = r##"<!doctype html>
<meta charset="utf-8">
<title>Hover actionability fixture</title>
<style>
  body { margin: 48px; }
  button, iframe { display: block; width: 180px; height: 44px; margin: 16px 0; }
  iframe { height: 90px; }
  #overlay { position: fixed; z-index: 9; }
</style>
<button id="apply-btn"><span>Hover target</span></button>
<button id="disabled" disabled>Disabled hover target</button>
<iframe id="child" title="Hover frame" srcdoc="<!doctype html><button id='leaf'>Frame hover target</button><script>
  window.enters = [];
  document.getElementById('leaf').addEventListener('mouseenter', e => enters.push(e.isTrusted));
</script>"></iframe>
<script>
  window.events = [];
  for (const type of ["mouseenter", "mousemove", "pointerdown", "pointerup", "click"]) {
    document.addEventListener(type, e => {
      events.push([type, e.target.id || "", e.isTrusted]);
    }, true);
  }
  window.cover = id => {
    const rect = document.getElementById(id).getBoundingClientRect();
    const overlay = document.createElement("div");
    overlay.id = "overlay";
    Object.assign(overlay.style, {
      left: rect.left + "px", top: rect.top + "px",
      width: rect.width + "px", height: rect.height + "px"
    });
    document.body.append(overlay);
  };
</script>
"##;

#[tokio::test]
async fn real_chromium_hover_checks_leaf_and_frame_before_dispatch() -> TestResult {
    let ChromeResolution::Found(chrome_bin) = resolve_chrome_for_test()? else {
        eprintln!("SKIP real Chromium hover actionability: no Chrome/Chromium binary found");
        return Ok(());
    };
    let server = FixtureServerGuard::start().await?;
    let mut chrome = ChromeProcessGuard::spawn(&chrome_bin)?;
    let driver = ChromiumCdpDriver::connect(poll_page_ws_debugger_url(&mut chrome).await?).await?;
    let url = format!("{}hover-actionability", server.base_url());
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
    let hover = |name| {
        find_handle_by_role_and_name(&snapshot, "button", name).map(|handle| ActRequest {
            actions: vec![ActKind::Hover { handle }],
        })
    };
    let plain = hover("Hover target")?;
    let disabled = hover("Disabled hover target")?;
    let frame = hover("Frame hover target")?;

    for (id, action, reason) in [
        (
            "apply-btn",
            &plain,
            "target does not receive pointer events",
        ),
        (
            "child",
            &frame,
            "target frame does not receive pointer events",
        ),
    ] {
        eval_js_value(&driver, &format!("events.length = 0; cover('{id}')")).await?;
        let result = driver.act(&hand, action).await;
        assert!(
            matches!(&result, Err(SahasraError::TargetNotActionable(detail)) if detail.contains(reason)),
            "{id}: {result:?}"
        );
        assert_eq!(eval_js_value(&driver, "events").await?, json!([]), "{id}");
        assert_eq!(
            eval_js_value(
                &driver,
                "document.getElementById('child').contentWindow.enters"
            )
            .await?,
            json!([])
        );
        eval_js_value(&driver, "document.getElementById('overlay').remove()").await?;
    }

    assert_eq!(driver.act(&hand, &plain).await?.applied, 1);
    assert_eq!(
        eval_js_value(
            &driver,
            "events.some(e => e[0] === 'mouseenter' && e[1] === 'apply-btn' && e[2])"
        )
        .await?,
        json!(true)
    );
    assert_eq!(driver.act(&hand, &disabled).await?.applied, 1);
    assert_eq!(
        eval_js_value(
            &driver,
            "document.querySelector('#disabled').matches(':hover')"
        )
        .await?,
        json!(true)
    );
    assert_eq!(driver.act(&hand, &frame).await?.applied, 1);
    assert_eq!(
        eval_js_value(
            &driver,
            "document.getElementById('child').contentWindow.enters"
        )
        .await?,
        json!([true])
    );
    assert_eq!(
        eval_js_value(
            &driver,
            "events.some(e => ['pointerdown', 'pointerup', 'click'].includes(e[0]))"
        )
        .await?,
        json!(false)
    );

    driver.close().await?;
    Ok(())
}
