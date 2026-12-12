use super::{
    ActKind, BrowserDriver, ChromiumCdpDriver, HandId, SnapshotRequest, TestResult, eval_js_value,
    find_handle_by_role_and_name, form_act, json,
};
use sahasra_core::SahasraError;

const ADD_SELECTS: &str = r#"(() => {
    const form = document.createElement('form');
    form.id = 'choice-test';
    form.innerHTML = `
      <fieldset disabled>
        <select aria-label="Locked menu"><option>keep</option><option>other</option></select>
      </fieldset>
      <select aria-label="Choice menu">
        <option>keep</option>
        <option value="forbid" disabled>Not allowed</option>
        <optgroup disabled label="Unavailable"><option value="indirect">Grouped</option></optgroup>
        <option value="same" disabled>First</option>
        <option value="same" label="Available">Second</option>
        <option value="label">key</option>
        <option value="key">Value</option>
      </select>`;
    window.selectionEvents = [];
    for (const type of ['input', 'change']) {
        form.addEventListener(type, e => window.selectionEvents.push([type, e.target.selectedIndex]));
    }
    document.body.append(form);
    return true;
})()"#;

pub(super) async fn verify_option_targeting(
    driver: &ChromiumCdpDriver,
    hand: &HandId,
) -> TestResult<()> {
    eval_js_value(driver, ADD_SELECTS).await?;
    let snapshot = driver.snapshot(hand, &SnapshotRequest::default()).await?;
    let locked = find_handle_by_role_and_name(&snapshot, "combobox", "Locked menu")?;
    let menu = find_handle_by_role_and_name(&snapshot, "combobox", "Choice menu")?;
    let select = |handle: &str, value: &str| ActKind::Select {
        handle: handle.to_owned(),
        value: value.to_owned(),
    };
    for action in [
        select(&locked, "other"),
        select(&menu, "forbid"),
        select(&menu, "Grouped"),
    ] {
        let result = form_act(driver, hand, vec![action]).await;
        assert!(
            matches!(result, Err(SahasraError::TargetNotActionable(_))),
            "{result:?}"
        );
    }
    let state = "[...Array.from(document.querySelectorAll('#choice-test select'),
        el => el.selectedIndex), window.selectionEvents]";
    assert_eq!(eval_js_value(driver, state).await?, json!([0, 0, []]));

    // The enabled duplicate wins. An exact value beats a label, and a
    // visible option label can differ from the node's text content.
    form_act(
        driver,
        hand,
        vec![
            select(&menu, "same"),
            select(&menu, "key"),
            select(&menu, "Available"),
        ],
    )
    .await?;
    assert_eq!(
        eval_js_value(driver, state).await?,
        json!([
            0,
            4,
            [
                ["input", 4],
                ["change", 4],
                ["input", 6],
                ["change", 6],
                ["input", 4],
                ["change", 4]
            ]
        ])
    );
    verify_composed_ancestors(driver, hand).await
}

// Snapshot while the controls are available. Inert and aria-disabled may
// be applied later, outside the DOM tree containing the selected node.
async fn verify_composed_ancestors(driver: &ChromiumCdpDriver, hand: &HandId) -> TestResult<()> {
    let setup = r#"(() => {
        const host = document.createElement('div');
        const slotter = document.createElement('div');
        document.body.append(host, slotter);
        const options = '<option>keep</option><option>next</option>';
        host.attachShadow({ mode: 'open' }).innerHTML =
            '<select aria-label="Shadow menu">' + options + '</select>';
        slotter.attachShadow({ mode: 'open' }).innerHTML = '<div><slot></slot></div>';
        slotter.innerHTML = '<select aria-label="Slotted menu">' + options + '</select>';
        const shadow = host.shadowRoot.querySelector('select');
        const slotted = slotter.firstElementChild;
        const wrapper = slotter.shadowRoot.firstElementChild;
        const edits = [];
        for (const el of [shadow, slotted]) {
            for (const type of ['input', 'change']) {
                el.addEventListener(type, () => edits.push(type));
            }
        }
        window.selectTest = {
            lock(value) {
                host.inert = value;
                wrapper.setAttribute('aria-disabled', String(value));
                return true;
            },
            state() { return [shadow.value, slotted.value, edits]; }
        };
        return true;
    })()"#;
    eval_js_value(driver, setup).await?;
    let snapshot = driver.snapshot(hand, &SnapshotRequest::default()).await?;
    let select = |name| -> TestResult<ActKind> {
        Ok(ActKind::Select {
            handle: find_handle_by_role_and_name(&snapshot, "combobox", name)?,
            value: "next".to_owned(),
        })
    };
    let actions = [select("Shadow menu")?, select("Slotted menu")?];
    eval_js_value(driver, "selectTest.lock(true)").await?;
    for action in &actions {
        let result = form_act(driver, hand, vec![action.clone()]).await;
        assert!(
            matches!(result, Err(SahasraError::TargetNotActionable(_))),
            "{result:?}"
        );
    }
    assert_eq!(
        eval_js_value(driver, "selectTest.state()").await?,
        json!(["keep", "keep", []])
    );
    eval_js_value(driver, "selectTest.lock(false)").await?;
    form_act(driver, hand, Vec::from(actions)).await?;
    assert_eq!(
        eval_js_value(driver, "selectTest.state()").await?,
        json!(["next", "next", ["input", "change", "input", "change"]])
    );
    Ok(())
}
