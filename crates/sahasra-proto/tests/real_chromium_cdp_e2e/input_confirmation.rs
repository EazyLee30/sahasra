use super::{
    ActKind, BrowserDriver, ChromeProcessGuard, ChromeResolution, ChromiumCdpDriver,
    FixtureServerGuard, HandId, Instant, SnapshotRequest, TestResult, Value, eval_js_value,
    find_handle_by_role_and_name, form_act, json, poll_page_ws_debugger_url,
    resolve_chrome_for_test, wait_for_page_load_complete,
};
use sahasra_core::{ClickButton, ClickModifier, SahasraError, SahasraResult};

struct Fixture {
    driver: ChromiumCdpDriver,
    hand: HandId,
    edit: String,
    button: String,
    _chrome: ChromeProcessGuard,
    _server: FixtureServerGuard,
}

impl Fixture {
    async fn start() -> TestResult<Option<Self>> {
        let ChromeResolution::Found(chrome_bin) = resolve_chrome_for_test()? else {
            eprintln!("SKIP real Chromium input confirmation: no Chrome/Chromium binary found");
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
            r#"
            document.body.innerHTML =
                '<input id="field" type="tel" aria-label="Phone" value="old">' +
                '<button id="target">Action</button>';
            window.changes = [];
            for (const type of ["focus", "beforeinput", "input", "change"]) {
                field.addEventListener(type, e => changes.push([type, e.isTrusted]));
            }
            true
            "#,
        )
        .await?;
        let hand = HandId::new("h1");
        let snapshot = driver.snapshot(&hand, &SnapshotRequest::default()).await?;
        Ok(Some(Self {
            driver,
            hand,
            edit: find_handle_by_role_and_name(&snapshot, "textbox", "Phone")?,
            button: find_handle_by_role_and_name(&snapshot, "button", "Action")?,
            _chrome: chrome,
            _server: server,
        }))
    }

    async fn act(&self, action: ActKind) -> SahasraResult<()> {
        form_act(&self.driver, &self.hand, vec![action]).await
    }

    async fn eval(&self, expr: &str) -> TestResult<Value> {
        eval_js_value(&self.driver, expr).await
    }

    fn fill(&self, text: &str) -> ActKind {
        ActKind::Fill {
            handle: self.edit.clone(),
            text: text.to_owned(),
        }
    }

    fn digits(&self, text: &str) -> ActKind {
        ActKind::FillDigits {
            handle: self.edit.clone(),
            text: text.to_owned(),
        }
    }

    fn wait(&self, text: &str, stable_ms: u64, timeout_ms: u64) -> ActKind {
        ActKind::WaitForValue {
            handle: self.edit.clone(),
            text: text.to_owned(),
            stable_ms,
            timeout_ms,
        }
    }

    fn click(&self, button: ClickButton, modifiers: &[ClickModifier]) -> ActKind {
        ActKind::PointerClick {
            handle: self.button.clone(),
            button,
            modifiers: modifiers.to_vec(),
        }
    }
}

#[tokio::test]
async fn maxlength_is_checked_before_focus_in_utf16_units() -> TestResult {
    let Some(f) = Fixture::start().await? else {
        return Ok(());
    };
    f.eval("field.maxLength = 3").await?;
    for action in [f.fill("123456"), f.digits("123456"), f.fill("🙂🙂")] {
        let err = f
            .act(action)
            .await
            .err()
            .ok_or("action unexpectedly succeeded")?;
        assert!(matches!(err, SahasraError::InputTooLong), "{err}");
        assert!(err.to_string().contains("maxlength"));
        assert_eq!(f.eval("[field.value,changes]").await?, json!(["old", []]));
    }
    f.eval("field.maxLength = 10; field.onfocus = () => queueMicrotask(() => {field.maxLength = 3}); true").await?;
    let result = f.act(f.fill("123456")).await;
    assert!(
        matches!(result, Err(SahasraError::TargetNotActionable(_))),
        "{result:?}"
    );
    assert_eq!(f.eval("field.value").await?, json!("old"));
    // The second microtask runs after the selection probe has resolved.
    // Native insertion must still refuse the newly tightened constraint.
    f.eval("field.blur(); field.maxLength=10; field.onfocus=()=>queueMicrotask(()=>queueMicrotask(()=>{field.maxLength=3})); true").await?;
    let late = f.act(f.fill("123456")).await;
    assert!(
        matches!(late, Err(SahasraError::TargetNotActionable(_))),
        "{late:?}"
    );
    assert_eq!(
        f.eval("[field.value,changes]").await?,
        json!(["old", [["focus", true], ["focus", true]]])
    );
    f.act(f.fill("🙂a")).await?;
    assert_eq!(f.eval("field.value").await?, json!("🙂a"));
    f.driver.close().await?;
    Ok(())
}

#[tokio::test]
async fn mask_requires_opt_in_and_never_hides_a_changed_digit() -> TestResult {
    let Some(f) = Fixture::start().await? else {
        return Ok(());
    };
    for bad in ["", "123-456", "123x", "１２３"] {
        let err = f
            .act(f.digits(bad))
            .await
            .err()
            .ok_or("action unexpectedly succeeded")?;
        assert!(matches!(err, SahasraError::TargetNotActionable(_)), "{err}");
    }
    assert_eq!(f.eval("[field.value,changes]").await?, json!(["old", []]));
    f.eval(r#"field.oninput = () => {field.value = field.value.slice(0,3)+"-"+field.value.slice(3)}; true"#).await?;
    let err = f
        .act(f.fill("123456"))
        .await
        .err()
        .ok_or("action unexpectedly succeeded")?;
    assert!(matches!(err, SahasraError::ValueMismatch), "{err}");
    assert!(!err.is_retryable());
    assert!(!err.to_string().contains("123"));
    assert_eq!(f.eval("field.value").await?, json!("123-456"));
    f.act(f.digits("001234")).await?;
    assert_eq!(
        f.eval("[field.value, changes.at(-1)]").await?,
        json!(["001-234", ["input", true]])
    );
    for actual in [
        "123-457",
        "abc123456",
        "123.456",
        "-123456",
        "123-4560",
        "12345",
    ] {
        f.eval(&format!(
            "field.oninput = () => field.value = {actual:?}; true"
        ))
        .await?;
        let err = f
            .act(f.digits("123456"))
            .await
            .err()
            .ok_or("action unexpectedly succeeded")?;
        assert!(matches!(err, SahasraError::ValueMismatch), "{err}");
        assert!(!err.to_string().contains("123"));
    }
    f.driver.close().await?;
    Ok(())
}

#[tokio::test]
async fn reads_original_field_and_rejects_rollback_or_detachment() -> TestResult {
    let Some(f) = Fixture::start().await? else {
        return Ok(());
    };
    f.eval("field.oninput = event => { window.edited = event.target; }; true")
        .await?;
    f.act(f.fill("private-value")).await?;
    // Fill has verified the edit. Start the rollback timer on WaitForValue's
    // first read so even a slow CDP round trip cannot preempt that sample.
    f.eval(
        r"
        Object.defineProperty(edited, 'value', {
            configurable: true,
            get() {
                delete this.value;
                setTimeout(() => { this.value = 'rollback'; }, 50);
                return this.value;
            }
        });
        true
        ",
    )
    .await?;
    let err = f
        .act(f.wait("private-value", 150, 325))
        .await
        .err()
        .ok_or("action unexpectedly succeeded")?;
    assert!(matches!(err, SahasraError::ConfirmationFailed), "{err}");
    assert!(!err.is_retryable());
    assert!(!err.to_string().contains("private-value"));
    assert_eq!(f.eval("field.value").await?, json!("rollback"));

    // The programmatic update has no input event. A read must not focus,
    // select, or edit the control to detect it.
    f.eval("target.focus(); changes.length = 0; setTimeout(() => {field.value = 'committed'}, 50)")
        .await?;
    let started = Instant::now();
    f.act(f.wait("committed", 150, 1500)).await?;
    assert!(started.elapsed().as_millis() >= 150);
    assert_eq!(
        f.eval("[document.activeElement.id, changes]").await?,
        json!(["target", []])
    );
    f.eval("setTimeout(() => {const copy=field.cloneNode();copy.value='committed';field.replaceWith(copy)}, 40)").await?;
    let err = f
        .act(f.wait("committed", 150, 900))
        .await
        .err()
        .ok_or("action unexpectedly succeeded")?;
    assert!(matches!(err, SahasraError::ConfirmationFailed), "{err}");
    assert_eq!(f.eval("field.value").await?, json!("committed"));
    f.driver.close().await?;
    Ok(())
}

#[tokio::test]
async fn trusted_pointer_click_honors_button_and_modifiers() -> TestResult {
    use ClickButton::{Left, Middle, Right};
    use ClickModifier::{Alt, Ctrl, Meta, Shift};

    let Some(f) = Fixture::start().await? else {
        return Ok(());
    };
    f.eval(r#"
        window.logs = [];
        for (const type of ["mousedown","contextmenu","click","auxclick","keydown"]) {
            target.addEventListener(type, e => {
                e.preventDefault();
                logs.push([type,e.isTrusted,e.button,e.buttons,e.shiftKey,e.metaKey,e.ctrlKey,e.altKey]);
            });
        }
        true
    "#).await?;

    for action in [
        f.click(Left, &[Shift, Shift]),
        f.click(Middle, &[Meta]),
        f.click(Right, &[Shift]),
    ] {
        let err = f
            .act(action)
            .await
            .err()
            .ok_or("action unexpectedly succeeded")?;
        assert!(matches!(err, SahasraError::TargetNotActionable(_)), "{err}");
    }
    assert_eq!(f.eval("logs").await?, json!([]));
    let batch = vec![f.fill("changed"), f.click(Left, &[Meta, Meta])];
    assert!(matches!(
        form_act(&f.driver, &f.hand, batch).await,
        Err(SahasraError::TargetNotActionable(_))
    ));
    assert_eq!(f.eval("[field.value, logs]").await?, json!(["old", []]));
    f.act(f.click(Right, &[])).await?;
    assert_eq!(
        f.eval("logs.filter(e=>e[0]==='click'||e[0]==='contextmenu').map(e=>e.slice(0,3))")
            .await?,
        json!([["contextmenu", true, 2]])
    );
    assert_eq!(
        f.eval("logs[0].slice(0,4)").await?,
        json!(["mousedown", true, 2, 2])
    );
    f.eval("logs.length=0").await?;
    f.act(f.click(Middle, &[])).await?;
    assert_eq!(
        f.eval("logs.map(e=>e.slice(0,4))").await?,
        json!([["mousedown", true, 1, 4], ["auxclick", true, 1, 0]])
    );

    for (modifiers, keys) in [
        (vec![Shift], json!([true, false, false, false])),
        (vec![Alt, Meta, Shift], json!([true, true, false, true])),
        (vec![Ctrl], json!([false, false, true, false])),
        (vec![], json!([false, false, false, false])),
    ] {
        f.eval("logs.length=0").await?;
        f.act(f.click(Left, &modifiers)).await?;
        assert_eq!(
            f.eval("logs[0].slice(0,4)").await?,
            json!(["mousedown", true, 0, 1])
        );
        assert_eq!(f.eval("logs[0].slice(4)").await?, keys);
        assert_eq!(f.eval("logs.filter(e=>e[0]==='keydown')").await?, json!([]));
        if !modifiers.contains(&Ctrl) {
            assert_eq!(
                f.eval("logs.filter(e=>e[0]==='click').map(e=>e.slice(4))")
                    .await?,
                json!([keys])
            );
        }
    }
    // An explicitly modified click must still observe the existing overlay guard.
    f.eval(r#"logs.length=0; document.body.insertAdjacentHTML('beforeend','<div style="position:fixed;inset:0;z-index:999"></div>')"#).await?;
    let err = f
        .act(f.click(Left, &[Shift]))
        .await
        .err()
        .ok_or("action unexpectedly succeeded")?;
    assert!(matches!(err, SahasraError::TargetNotActionable(_)), "{err}");
    assert_eq!(f.eval("logs").await?, json!([]));
    f.driver.close().await?;
    Ok(())
}
