# Browser form actions

Take a snapshot of a Full Chromium Hand and use its compact handles for form actions. The CLI uses kebab-case subcommands. MCP and the SDKs use snake-case wire kinds.

| CLI under `sahasra act HAND` | MCP action and wire kind | Behavior |
| --- | --- | --- |
| `fill HANDLE TEXT` | `fill` | Focus the editor and replace its contents. An empty string clears it. |
| `clear HANDLE` | `clear` | Focus the editor and delete its contents. |
| `check HANDLE` | `check` | Check a native checkbox or radio button. |
| `uncheck HANDLE` | `uncheck` | Uncheck a native checkbox. |
| `focus HANDLE` | `focus` | Move keyboard focus to a focusable element. |
| `double-click HANDLE` | `double_click` | Send a left-button double click at the element's center. |

`fill` and `clear` accept text, search, telephone, URL, password, email and number inputs, textareas, and contenteditable hosts. Chromium delivers trusted `beforeinput` and `input` events for edits. Text controls fire `change` on browser commit, typically when focus leaves. Clearing an already empty field produces no edit event. `type` continues to insert text at the current selection and supports `--submit`. To replace a value and press Enter, use a batch with `fill` followed by `key`.

`check` and `uncheck` inspect the native checked state before clicking. Repeating either action at the requested state produces no click, input, or change events. A state change follows Chromium's normal click, input, and change event sequence. `focus` produces normal focus and blur events when focus changes. `double_click` produces two click events with counts 1 and 2, followed by a `dblclick` with count 2.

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

Take a fresh snapshot if the handle has detached or belongs to another Hand. Actions fail for unsuitable, disabled, or hidden elements, and edits fail for read-only fields. For `click`, `double_click` and changes to checked state, Chromium tests the center of the target after scrolling and again after moving the mouse. A nested child is a valid hit. A disabled control, an overlay or an unverified iframe path causes an error before mouse-down. Each frame owner is checked in its parent document, including cross-origin and sandboxed frames. Layout changes during a press can still affect where the release lands. If the page cancels an edit or click, or Chromium constrains the requested value, the mutation can fail its state check after input has started. Enable the Full Chromium engine to use these actions. Eco engines and the simulated browser report an unsupported-action error.

These actions use the existing Hand write permissions, MCP profile and read-only settings, and supervised enclave policy. `pause_on_actions` accepts each wire kind. Existing `type` pauses also cover `fill` and `clear`. Existing `click` pauses also cover `check`, `uncheck`, and `double_click`.

## Regression

On the release CLI, MCP `fill` with `NEW` on a localhost input containing `old` produced `NEWold`. Two ordinary checkbox clicks left the checkbox unchecked, and two ordinary button clicks produced zero double-click events. The release CLI rejected all six new subcommands.

Run the regression with an installed Chrome or Chromium. The test suite starts a loopback fixture and a disposable headless profile.

```sh
CARGO_BUILD_JOBS=2 SAHASRA_E2E_CHROME_REQUIRED=1 \
  cargo test -p sahasra-proto --test real_chromium_cdp_e2e real_chromium_native_form_actions
```
