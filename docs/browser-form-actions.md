# Browser form actions

Take a snapshot of your Hand and use its compact handles for form actions. The CLI uses kebab-case subcommands. MCP and the SDKs use snake-case wire kinds.

See [guarded browser execution](browser-execution.md) for exact and formatted input, stable value checks after blur, pointer buttons and modifiers, hidden file controls, and recovering an interrupted batch.

| CLI under `sahasra act HAND` | MCP action and wire kind | Behavior |
| --- | --- | --- |
| `fill HANDLE TEXT` | `fill` | Replace the field's contents. An empty string clears it. |
| `clear HANDLE` | `clear` | Delete the field's contents. |
| `check HANDLE` | `check` | Check a native checkbox or radio button. |
| `uncheck HANDLE` | `uncheck` | Uncheck a native checkbox. |
| `focus HANDLE` | `focus` | Move keyboard focus to a focusable element. |
| `double-click HANDLE` | `double_click` | Send a left-button double click at the element's center. |

`fill` and `clear` accept text, search, telephone, URL, password, email and number inputs, and textareas. Full Chromium also accepts contenteditable hosts. Chromium moves focus and delivers trusted `beforeinput` and `input` events for edits. Text controls fire `change` on browser commit, typically when focus leaves. Clearing an already empty field produces no edit event. Chromium's `type` continues to insert text at the current selection and supports `--submit`. A separate `key` action sends Enter to whichever element currently has focus. On pages that move focus automatically, click the intended submit button by handle.

In Chromium, `check` and `uncheck` inspect the native checked state before clicking. Repeating either action at the requested state produces no click, input, or change events. A state change follows Chromium's normal click, input, and change event sequence. `focus` produces normal focus and blur events when focus changes. `double_click` produces two click events with counts 1 and 2, followed by a `dblclick` with count 2.

For `type`, `fill` and `clear`, Chromium checks editability and focus before dispatch, including the focus chain of enclosing frames. If a handler moves focus while the field is being selected, the operation stops before editing the new recipient. If it moves focus after the first line, that text can remain. The driver rechecks focus before sending another line or Enter. Check the page before retrying.

Select uses an enabled option, giving an exact value priority over the displayed label. The selected index distinguishes options that share a value. A disabled or inert ancestor can block the action even across shadow roots and slots.

Hover checks the pointer destination before dispatch, including enclosing frames. An uncovered disabled control can still show a tooltip. An overlay intercepting the pointer blocks hover. Chromium accounts for frame borders, padding and positive axis-aligned CSS transforms such as `transform: scale(2)`. The driver rejects pointer paths it cannot map reliably, including rotated frames.

## Native HTTP Eco

The built-in Native HTTP Eco driver applies `fill`, `clear`, `check`, and `uncheck` to static native controls. Checking a radio clears the checked peer in the same form and radio group. Repeating an edit or checked-state action at the requested value leaves the snapshot revision unchanged. Disabled and inert targets reject these actions. Read-only fields reject edits, and a single-line field rejects input it cannot retain, such as a line break or text beyond `maxlength`.

These operations update the snapshot and the values used by subsequent form submission. They leave keyboard focus alone and produce no DOM events or network requests. Use an explicit submit-button click, or use the existing Eco `type --submit` behavior where implicit submission applies. Contenteditable, `focus`, and `double_click` require Full Chromium. Other Eco engines and the simulated browser report unsupported-action errors for these six actions.

For native controls under `disabled`, `inert` or `aria-disabled`, editing, clicking, selecting and uploading report `TARGET_NOT_ACTIONABLE`. The driver checks the target before reading a file or submitting the form. Text edits and selection changes on read-only controls return an error. Native HTTP Eco returns HTTP 409 for an unsuitable target and HTTP 400 for an operation that requires a renderer. Neither response is retryable.

Static HTML has no rendered viewport. Native HTTP Eco rejects `hover`, `scroll` and keys other than `Enter` or its alias `Return`. Earlier versions accepted some of these actions without an effect. Use Full Chromium when your workflow depends on layout, pointer events or keyboard focus.

## MCP and SDKs

`hand_act` takes a snapshot handle in `ref` or `handle`. For `fill`, pass the replacement as `text` or `value`.

```json
{"hand_id":"h1","action":"fill","ref":"@h1:e2","text":"new value"}
```

`hand_batch` takes mixed MCP shorthand and wire actions in `steps`.

```json
{
  "hand_id": "h1",
  "steps": [
    {"action":"fill","ref":"@h1:e2","value":"new value"},
    {"kind":"check","handle":"@h1:e3"},
    {"kind":"focus","handle":"@h1:e4"}
  ]
}
```

TypeScript accepts the wire objects as `ActKind` in `act` and `batch`. The Python helpers are `act_fill`, `act_clear`, `act_check`, `act_uncheck`, `act_focus`, and `act_double_click`. Python's MCP shorthand normalizer also sends `fill` as a native wire action. In older versions, MCP `fill` used insertion semantics. Use `type` to retain insertion or the `submit` flag.

## Errors and policy

When Chromium repairs a detached handle after a re-render, it requires one live match by role and name in the original document. A node owned by another live handle is ineligible. On `STALE_ELEMENT_REF`, take a new snapshot and confirm the intended target before continuing. Actions fail for unsuitable, disabled, or hidden elements, and edits fail for read-only fields. For `click`, `double_click` and changes to checked state, Chromium tests the center of the target after scrolling and again after moving the mouse. A nested child is a valid hit. A disabled control, an overlay or an unverified iframe path causes an error before mouse-down. Each frame owner is checked in its parent document, including cross-origin and sandboxed frames. Layout changes during a press can still affect where the release lands. If the page cancels an edit or click, or Chromium constrains the requested value, the mutation can fail its state check after input has started.

These actions use the existing Hand write permissions, MCP profile and read-only settings, and supervised enclave policy. `pause_on_actions` accepts each wire kind. Existing `type` pauses also cover `fill` and `clear`. Existing `click` pauses also cover `check`, `uncheck`, and `double_click`.

## Regression

On the release CLI, MCP `fill` with `NEW` on a localhost input containing `old` produced `NEWold`. Two ordinary checkbox clicks left the checkbox unchecked, and two ordinary button clicks produced zero double-click events. The release CLI rejected all six new subcommands.

Run the regression with an installed Chrome or Chromium. The test suite starts a loopback fixture and a disposable headless profile.

```sh
CARGO_BUILD_JOBS=2 SAHASRA_E2E_CHROME_REQUIRED=1 \
  cargo test -p sahasra-proto --test real_chromium_cdp_e2e
```

Run the Native HTTP Eco regressions with the loopback HTTP fixtures.

```sh
cargo test -p sahasra-proto --test native_eco_driver
cargo test -p sahasrad --test native_eco_static_action_errors
```
