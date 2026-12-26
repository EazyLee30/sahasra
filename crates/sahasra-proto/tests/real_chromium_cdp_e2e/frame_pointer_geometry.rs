use super::{
    ActKind, ActRequest, BrowserDriver, ChromeProcessGuard, ChromeResolution, ChromiumCdpDriver,
    FixtureServerGuard, HandId, SnapshotRequest, TestResult, eval_js_value,
    find_handle_by_role_and_name, json, poll_page_ws_debugger_url, resolve_chrome_for_test,
    wait_for_page_load_complete,
};
use sahasra_core::SahasraError;

pub(super) const HTML: &str = r#"<!doctype html>
<title>Frame pointer geometry</title>
<style>
  body { margin: 36px; }
  #owner { transform-origin: 0 0; width: max-content; }
  #frame {
    display: block;
    width: 140px; height: 100px; border: 0;
    transform: scale(2);
    transform-origin: 0 0;
  }
  #frame.bordered {
    box-sizing: border-box;
    width: 175px; height: 133px;
    border-style: solid;
    border-width: 6px 8px 10px 12px;
    padding: 4px 7px 9px 8px;
    transform: none;
  }
</style>
<button id="apply-btn">Ready</button>
<div id="owner">
  <iframe id="frame" title="Pointer geometry frame" srcdoc="<!doctype html>
    <style>
      body { margin: 0; }
      button { position:absolute; padding:0; }
      #decoy { left:30px; top:23px; width:30px; height:20px; }
      #target { left:70px; top:52px; width:40px; height:28px; }
    </style>
    <button id='decoy'>Decoy</button>
    <button id='target' aria-label='Intended target'>Go</button>
    <script>
      window.hits = [];
      for (const id of ['target', 'decoy']) {
        for (const type of ['mouseenter', 'click', 'dblclick']) {
          document.getElementById(id).addEventListener(type, e => hits.push([id, type, e.isTrusted]));
        }
      }
    </script>"></iframe>
</div>
<script>
  window.parentMoves = 0;
  document.addEventListener("mousemove", () => parentMoves++);
</script>
"#;

#[tokio::test]
async fn real_chromium_pointer_uses_scaled_frame_content_coordinates() -> TestResult {
    let ChromeResolution::Found(chrome_bin) = resolve_chrome_for_test()? else {
        eprintln!("SKIP real Chromium frame pointer geometry: no Chrome/Chromium binary found");
        return Ok(());
    };
    let server = FixtureServerGuard::start().await?;
    let mut chrome = ChromeProcessGuard::spawn(&chrome_bin)?;
    let driver = ChromiumCdpDriver::connect(poll_page_ws_debugger_url(&mut chrome).await?).await?;
    let url = format!("{}frame-pointer-geometry", server.base_url());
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
    let handle = find_handle_by_role_and_name(&snapshot, "button", "Intended target")?;
    let hover = ActKind::Hover {
        handle: handle.clone(),
    };
    let click = ActKind::Click {
        handle: handle.clone(),
    };
    let double_click = ActKind::DoubleClick { handle };
    let hits = "document.getElementById('frame').contentWindow.hits";

    // The old forward map added a local center of (90, 66) to the outer
    // frame origin unchanged. In the scaled viewport that hit (45, 33).
    assert_eq!(
        eval_js_value(
            &driver,
            "document.getElementById('frame').contentDocument.elementFromPoint(45, 33).id"
        )
        .await?,
        json!("decoy")
    );

    assert_rotation_blocked(&driver, &hand, [&hover, &click, &double_click]).await?;
    assert_eq!(eval_js_value(&driver, hits).await?, json!([]));
    assert_eq!(eval_js_value(&driver, "parentMoves").await?, json!(0));

    eval_js_value(
        &driver,
        "document.getElementById('owner').style.transform = ''",
    )
    .await?;
    assert_eq!(
        driver
            .act(
                &hand,
                &ActRequest {
                    actions: vec![hover.clone(), click.clone()]
                }
            )
            .await?
            .applied,
        2
    );
    assert_eq!(
        eval_js_value(&driver, hits).await?,
        json!([["target", "mouseenter", true], ["target", "click", true]])
    );

    // Scale the frame via an ancestor and give its border box asymmetric
    // borders and padding so a pre-scale border offset cannot pass.
    eval_js_value(&driver, "document.getElementById('frame').className = 'bordered'; document.getElementById('owner').style.transform = 'scale(1.5, 1.25)'; document.getElementById('frame').contentWindow.hits.length = 0").await?;
    assert_eq!(
        driver
            .act(
                &hand,
                &ActRequest {
                    actions: vec![hover, click]
                }
            )
            .await?
            .applied,
        2
    );
    let recorded = eval_js_value(&driver, hits).await?;
    assert!(
        recorded.as_array().is_some_and(|events| {
            events.contains(&json!(["target", "click", true]))
                && events
                    .iter()
                    .all(|event| event[0] == "target" && event[2].as_bool() == Some(true))
        }),
        "{recorded}"
    );
    driver.close().await?;
    Ok(())
}

async fn assert_rotation_blocked(
    driver: &ChromiumCdpDriver,
    hand: &HandId,
    actions: [&ActKind; 3],
) -> TestResult {
    eval_js_value(
        driver,
        "document.getElementById('owner').style.transform = 'rotate(7deg)'",
    )
    .await?;
    for action in actions {
        let result = driver
            .act(
                hand,
                &ActRequest {
                    actions: vec![action.clone()],
                },
            )
            .await;
        assert!(
            matches!(&result, Err(SahasraError::TargetNotActionable(reason)) if reason.contains("pointer geometry")),
            "{result:?}"
        );
    }
    Ok(())
}
