# Waiting for CSS selectors

Use a selector wait between an action and the step that depends on its result. For example, a checkout page can keep a hidden button in its HTML while it loads.

```sh
sahasra act h1 wait-selector '#checkout' --state visible --timeout-ms 3000
sahasra act h1 wait-selector '.spinner' --state hidden
```

| State | When the wait finishes |
| --- | --- |
| `attached` (default) | At least one element matches the selector. |
| `detached` | No element matches. |
| `visible` | At least one match has computed visibility `visible` and a client rectangle with positive width and height. |
| `hidden` | No match meets the visible condition, including when the elements are gone. |

Chromium checks the current document, including all matches. Visibility does not check opacity, scroll position, disabled controls or overlays. Use the actual click result to detect blocked interaction. A wait observes a condition at one instant. It does not reserve the element for the next action.

In MCP, pass the state to `hand_act` or a step in `hand_batch`.

```json
{"hand_id":"h1","action":"wait_for_selector","selector":".spinner","state":"hidden","timeout_ms":3000}
```

The HTTP action and TypeScript SDK use `{"kind":"wait_for_selector","selector":".spinner","state":"hidden","timeout_ms":3000}`. In Python, use `act_wait_for_selector(".spinner", 3000, state="hidden")`. Existing requests without `state` still wait for attachment. Rust callers constructing `ActKind::WaitForSelector` explicitly should set `state: SelectorState::Attached` for the previous behavior. Update the daemon before using new states. An older daemon may ignore an unknown field.

The native HTTP Eco engine checks a static document immediately. It supports attachment and simple detachment checks (ASCII tag, ID and class names starting with a letter or underscore, universal selectors, descendants, children and comma-separated lists). It rejects rendering-dependent states and unsupported negative selectors. Simulated and mock drivers accept only the original attached state. External CDP engines need DOM and layout APIs to evaluate visibility. Use Full Chromium for dynamic pages.
