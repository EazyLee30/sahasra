use super::{
    ActKind, BrowserDriver, ChromeProcessGuard, ChromeResolution, ChromiumCdpDriver,
    FixtureServerGuard, HandId, PathBuf, SnapshotMode, SnapshotRequest, SnapshotResponse,
    TestResult, Value, eval_js_value, find_handle_by_role_and_name, form_act, fs, json,
    poll_page_ws_debugger_url, resolve_chrome_for_test, wait_for_page_load_complete,
};
use sahasra_core::SahasraResult;

struct Fixture {
    driver: ChromiumCdpDriver,
    hand: HandId,
    _chrome: ChromeProcessGuard,
    _server: FixtureServerGuard,
    file: PathBuf,
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.file);
    }
}

impl Fixture {
    async fn start(body: &str) -> TestResult<Option<Self>> {
        let ChromeResolution::Found(chrome_bin) = resolve_chrome_for_test()? else {
            eprintln!("SKIP real Chromium file/AX checks: no Chrome/Chromium binary found");
            return Ok(None);
        };
        let server = FixtureServerGuard::start().await?;
        let mut chrome = ChromeProcessGuard::spawn(&chrome_bin)?;
        let driver =
            ChromiumCdpDriver::connect(poll_page_ws_debugger_url(&mut chrome).await?).await?;
        driver.navigate(server.base_url()).await?;
        wait_for_page_load_complete(&driver, server.base_url()).await?;
        eval_js_value(
            &driver,
            &format!("document.body.innerHTML={};true", json!(body)),
        )
        .await?;
        let file =
            std::env::temp_dir().join(format!("sahasra-upload-{}.txt", uuid::Uuid::new_v4()));
        fs::write(&file, b"approval fixture")?;
        Ok(Some(Self {
            driver,
            hand: HandId::new("h1"),
            _chrome: chrome,
            _server: server,
            file,
        }))
    }

    async fn snapshot(&self) -> SahasraResult<SnapshotResponse> {
        self.driver
            .snapshot(&self.hand, &SnapshotRequest::default())
            .await
    }

    async fn eval(&self, expr: &str) -> TestResult<Value> {
        eval_js_value(&self.driver, expr).await
    }

    async fn upload(&self, handle: &str) -> SahasraResult<()> {
        form_act(
            &self.driver,
            &self.hand,
            vec![ActKind::Upload {
                handle: handle.to_owned(),
                files: vec![self.file.to_string_lossy().into_owned()],
            }],
        )
        .await
    }
}

#[tokio::test]
async fn hidden_upload_one_explicit_gesture_no_handler_or_unrelated_controls() -> TestResult {
    let Some(f) = Fixture::start(r#"
        <input id="t" type="file" hidden aria-label="Target">
        <button onclick="document.getElementById('t').click()">Choose file</button>
        <input id="other" type="file" hidden aria-label="Separate">
        <label for="other">Another upload</label>
        <input type="file" hidden aria-label="Unbound">
        <input hidden aria-label="Secret" value="hidden-password">
        <input type="file" id="ambiguous" hidden aria-label="Ambiguous">
        <button aria-controls="ambiguous">Button A</button>
        <button aria-controls="ambiguous">Button B</button>
        <input id="custom" type="file" hidden aria-label="Handler">
        <button onclick="window.sideEffect=true;document.getElementById('custom').click()">Custom</button>
        <input id="disabled" type="file" hidden disabled aria-label="Disabled">
        <label for="disabled">Disabled label</label>
        <div hidden><input id="ghost" type="file" hidden aria-label="Ghost"></div>
        <label for="ghost">Ghost label</label>
        <fieldset disabled><input type="file" hidden id="blocked" aria-label="Blocked"></fieldset>
        <label for="blocked">Blocked label</label>
        <form action="https://third.invalid/"><input type="file" hidden id="cross" aria-label="Third party">
        <input name="action" type="hidden" value="/same-origin">
        <label for="cross">Third label</label></form>
    "#).await? else {return Ok(())};
    f.eval("window.changes=0;window.clicks=0;t.onchange=()=>changes++;document.addEventListener('click',()=>clicks++);true").await?;
    let snap = f.snapshot().await?;
    let handle = find_handle_by_role_and_name(&snap, "upload", "Target")?;
    assert_eq!(
        snap.nodes.iter().filter(|n| n.role == "upload").count(),
        2,
        "{}",
        snap.text
    );
    find_handle_by_role_and_name(&snap, "upload", "Separate")?;
    assert!(!snap.text.contains("hidden-password"));
    let click = ActKind::Click {
        handle: handle.clone(),
    };
    assert!(form_act(&f.driver, &f.hand, vec![click]).await.is_err());
    f.upload(&handle).await?;
    assert_eq!(f.eval("other.files.length").await?, json!(0));
    assert!(
        f.upload(&handle).await.is_err(),
        "binding must be single-use"
    );
    assert_eq!(
        f.eval("[clicks, changes, t.files.length, t.files[0].name, !!window.sideEffect]")
            .await?,
        json!([
            0,
            1,
            1,
            f.file.file_name().and_then(|name| name.to_str()),
            false
        ])
    );
    f.eval("document.title='Metadata retained';Document.prototype.querySelectorAll=()=>{throw new Error('disabled')};true").await?;
    let visible = f.snapshot().await?;
    assert_eq!(visible.title, "Metadata retained");
    assert_eq!(visible.url, snap.url);
    find_handle_by_role_and_name(&visible, "button", "Choose file")?;
    assert!(visible.nodes.iter().all(|node| node.role != "upload"));
    Ok(())
}

#[tokio::test]
async fn hidden_upload_rejects_conflicting_associations_at_discovery_and_dispatch() -> TestResult {
    let Some(f) = Fixture::start(
        r#"
        <input type="file" id="firstFile" hidden>
        <input type="file" id="secondFile" hidden>
        <label id="attachLabel" role="button" for="firstFile" aria-controls="firstFile">Invoice</label>
        <input type="file" id="otherFile" hidden>
        <label for="otherFile">Separate</label>
    "#,
    )
    .await?
    else {
        return Ok(());
    };
    f.eval("window.changes=0;document.addEventListener('change',()=>changes++);true")
        .await?;
    let handle = find_handle_by_role_and_name(&f.snapshot().await?, "upload", "Invoice")?;
    f.eval("attachLabel.setAttribute('aria-controls','secondFile');true")
        .await?;
    assert!(
        f.upload(&handle).await.is_err(),
        "a conflicting association added after observation must invalidate the binding"
    );
    for change in [
        "true",
        "attachLabel.setAttribute('aria-controls','firstFile secondFile')",
        r#"attachLabel.removeAttribute('aria-controls');attachLabel.setAttribute('onclick',"document.getElementById('secondFile').click()")"#,
        r#"attachLabel.removeAttribute('onclick');attachLabel.innerHTML='<button aria-controls="secondFile">Invoice</button>'"#,
    ] {
        f.eval(&format!("{change};true")).await?;
        let snap = f.snapshot().await?;
        find_handle_by_role_and_name(&snap, "upload", "Separate")?;
        assert_eq!(
            snap.nodes.iter().filter(|n| n.role == "upload").count(),
            1,
            "ambiguous trigger after {change}: {}",
            snap.text
        );
    }
    assert_eq!(
        f.eval("[changes,firstFile.files.length,secondFile.files.length,otherFile.files.length]")
            .await?,
        json!([0, 0, 0, 0])
    );
    f.eval("attachLabel.textContent='Invoice';attachLabel.setAttribute('aria-controls','firstFile');true")
        .await?;
    let handle = find_handle_by_role_and_name(&f.snapshot().await?, "upload", "Invoice")?;
    f.upload(&handle).await?;
    assert_eq!(
        f.eval("[changes,firstFile.files.length,secondFile.files.length,otherFile.files.length]")
            .await?,
        json!([1, 1, 0, 0])
    );
    Ok(())
}

#[tokio::test]
async fn hidden_upload_rechecks_control_and_consumes_cancelled_attempts() -> TestResult {
    let Some(f) = Fixture::start(
        r#"
        <input type="file" id="t" style="display:none" accept=".txt">
        <label id="trigger" for="t">Invoice</label>
    "#,
    )
    .await?
    else {
        return Ok(());
    };
    let handle = find_handle_by_role_and_name(&f.snapshot().await?, "upload", "Invoice")?;
    f.eval("t.accept='image/png';true").await?;
    assert!(f.upload(&handle).await.is_err());
    f.eval("t.accept='.txt';true").await?;
    assert!(f.upload(&handle).await.is_err());
    let handle = find_handle_by_role_and_name(&f.snapshot().await?, "upload", "Invoice")?;
    f.eval("trigger.replaceWith(trigger.cloneNode(true));true")
        .await?;
    assert!(
        f.upload(&handle).await.is_err(),
        "same label cannot retarget a stale request"
    );
    let handle = find_handle_by_role_and_name(&f.snapshot().await?, "upload", "Invoice")?;
    f.eval("t.replaceWith(t.cloneNode(true));true").await?;
    assert!(
        f.upload(&handle).await.is_err(),
        "same name cannot retarget a stale request"
    );
    let handle = find_handle_by_role_and_name(&f.snapshot().await?, "upload", "Invoice")?;
    let cancel = ActKind::Upload {
        handle: handle.clone(),
        files: vec![],
    };
    assert!(form_act(&f.driver, &f.hand, vec![cancel]).await.is_err());
    assert!(f.upload(&handle).await.is_err());
    assert_eq!(f.eval("t.files.length").await?, json!(0));
    let handle = find_handle_by_role_and_name(&f.snapshot().await?, "upload", "Invoice")?;
    f.eval("window.changes=0;t.onchange=()=>{changes++;t.value=''};true")
        .await?;
    assert!(
        f.upload(&handle).await.is_err(),
        "page discarded the selection"
    );
    assert_eq!(f.eval("[changes,t.files.length]").await?, json!([1, 0]));
    Ok(())
}

#[tokio::test]
async fn production_ax_state_diff_and_repeated_cells() -> TestResult {
    let Some(f) = Fixture::start(
        r#"
        <button role="switch" id="t" aria-label="Target" aria-checked="false">Notify</button>
        <table><thead><tr><th>Name</th><th>State</th></tr></thead>
        <tbody><tr><td>RowAlpha</td><td>Pending</td></tr>
        <tr><td>RowBeta</td><td>Pending</td></tr></tbody></table>
    "#,
    )
    .await?
    else {
        return Ok(());
    };
    let first = f.snapshot().await?;
    assert_eq!(
        first.text.matches("\"Pending\"").count(),
        2,
        "{}",
        first.text
    );
    assert!(first.text.contains("[checked=false]"), "{}", first.text);
    let handle = find_handle_by_role_and_name(&first, "switch", "Target")?;
    f.eval("t.setAttribute('aria-checked','true');true").await?;
    let diff = f
        .driver
        .snapshot(
            &f.hand,
            &SnapshotRequest {
                mode: SnapshotMode::Diff,
                since_rev: Some(first.rev),
                ..SnapshotRequest::default()
            },
        )
        .await?;
    assert_eq!(diff.nodes.len(), 1, "{}", diff.text);
    assert_eq!(diff.nodes[0].handle, handle);
    assert!(diff.text.contains("[checked=true]"), "{}", diff.text);
    let full = f.snapshot().await?;
    assert_eq!(full.rev, diff.rev);
    assert!(full.text.contains("[checked=true]"));
    Ok(())
}

#[tokio::test]
async fn hidden_upload_can_only_rearm_by_an_external_snapshot_for_the_same_hand() -> TestResult {
    let Some(f) = Fixture::start(
        r#"
        <input type="file" id="t" hidden aria-label="Invoice" accept=".txt">
        <button aria-controls="t">Attach</button>
        <section id="aside"><button>Different</button></section>
    "#,
    )
    .await?
    else {
        return Ok(());
    };
    f.eval(
        "window.changes=0;window.cancels=0;t.onchange=()=>changes++;t.oncancel=()=>cancels++;true",
    )
    .await?;
    let snap = f.snapshot().await?;
    let handle = find_handle_by_role_and_name(&snap, "upload", "Invoice")?;
    f.upload(&handle).await?;
    f.driver
        .snapshot(&HandId::new("h2"), &SnapshotRequest::default())
        .await?;
    assert!(
        f.upload(&handle).await.is_err(),
        "a different Hand must not rearm this upload"
    );
    let scoped = f
        .driver
        .snapshot(
            &f.hand,
            &SnapshotRequest {
                selector: Some("#aside".into()),
                ..SnapshotRequest::default()
            },
        )
        .await?;
    assert!(scoped.nodes.iter().all(|n| n.role != "upload"));
    let snap = f.snapshot().await?;
    let handle = find_handle_by_role_and_name(&snap, "upload", "Invoice")?;
    let result = f.upload(&handle).await;
    let observed = f.eval("[changes,cancels]").await?;
    assert!(
        result.is_ok() && observed == json!([2, 0]) || result.is_err() && observed == json!([1, 1]),
        "successful selection requires change, not cancel: {result:?} {observed}"
    );
    f.eval("t.setAttribute('aria-label','Invoice revised');t.value='';true")
        .await?;
    let check = sahasra_core::ExecuteRequest {
        if_rev: Some(snap.rev),
        actions: vec![ActKind::Upload {
            handle: handle.clone(),
            files: vec![f.file.to_string_lossy().into_owned()],
        }],
        ..sahasra_core::ExecuteRequest::default()
    };
    assert!(
        f.driver
            .check_execution_guards(&f.hand, &check)
            .await
            .is_err()
    );
    assert!(
        f.upload(&handle).await.is_err(),
        "internal observation checks must not reissue upload bindings"
    );
    let handle = find_handle_by_role_and_name(&f.snapshot().await?, "upload", "Invoice revised")?;
    f.upload(&handle).await?;
    assert_eq!(f.eval("t.files.length").await?, json!(1));
    Ok(())
}
