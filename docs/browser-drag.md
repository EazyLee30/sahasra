# Browser drag and drop

Use two handles from a Full Chromium Hand's snapshot. The first handle is the source and the second is the destination.

```sh
sahasra act h1 drag '@h1:e1' '@h1:e2'
```

For MCP `hand_act`, pass the source as `ref` and the destination as `value`. The shorthand also accepts `target_ref` in place of `value`.

```json
{"hand_id":"h1","action":"drag","ref":"@h1:e1","value":"@h1:e2"}
```

For `hand_batch`, TypeScript `act` and `batch`, and the daemon API, use the wire action below. In Python, `act_drag("@h1:e1", "@h1:e2")` builds the same object.

```json
{"kind":"drag","handle":"@h1:e1","target_handle":"@h1:e2"}
```

Chromium holds the left mouse button while moving between the element centers. This drives pointer-based widgets and native HTML5 drag-and-drop. For HTML5, the page supplies the drag payload and decides whether to accept the drop. A successful action means the input sequence completed.

Both endpoints must be in the same document and their centers must be reachable in the viewport after scrolling. An unknown, detached, disabled, or covered endpoint fails the action. If a page handler covers or detaches the destination during the gesture, Sahasra cancels the native drag and attempts to release the button. Page handlers can still observe input that occurred before failure.

Cross-frame drags, drags that need scrolling while the button is held, and external file drops are unsupported. Eco engines and the simulated browser reject `drag`. Use the existing `upload` action for file inputs.

Drag uses the usual Hand write permissions, MCP restrictions, and supervised enclave policy. Both `drag` and `click` in `pause_on_actions` pause a drag.

## Regression

The Chromium tests serve a local fixture and launch a disposable headless profile. They check trusted pointer and HTML5 events, payload delivery, invalid endpoints, and release after a late overlay.

```sh
SAHASRA_E2E_CHROME_REQUIRED=1 cargo test -p sahasra-proto --test real_chromium_cdp_e2e real_chromium_drag
```
