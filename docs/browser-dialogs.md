# JavaScript dialogs

Live Chromium Hands expose `alert`, `confirm`, `prompt` and `beforeunload` dialogs on their active page target. While a dialog is open, a click, eval or navigation may return a `PROTOCOL_ERROR` indicating that a dialog is pending. The page script can resume after an explicit response. Inspect page state before retrying the interrupted operation, since its effects may already have started. For an interrupted eval, write the result to page state and retrieve it with a fresh eval after resolution.

```sh
sahasra hand dialog status HAND --json
sahasra hand dialog accept HAND DIALOG_ID
sahasra hand dialog accept HAND DIALOG_ID --text 'your answer'
sahasra hand dialog dismiss HAND DIALOG_ID
```

Use the `pending.id` from status. Each opening has a fresh ID. Accepting a prompt without text uses its default. To submit an empty value, pass `--text ''`. CLI arguments can appear in shell history and process listings. The SDKs send prompt text in the request body.

| Surface | Inspect | Resolve |
| --- | --- | --- |
| REST | `GET /v1/hands/{id}/dialog` | `POST /v1/hands/{id}/dialog` with `{"dialog_id":"…","action":"accept","text":"…"}` or `{"dialog_id":"…","action":"dismiss"}` |
| MCP | `hand_inspect` with `kind: "dialog"` | `hand_act` with `action: "dialog"`, `ref` set to the dialog ID, `value` set to `accept` or `dismiss`, and optional `text` for a prompt |
| TypeScript | `client.browserDialog(handId)` | `client.resolveBrowserDialog(handId, request)` |
| Python, sync and async | `client.browser_dialog(hand_id)` | `client.resolve_browser_dialog(hand_id, dialog_id, action, text=...)` |

Status returns `pending: null` when the page has no open dialog. Resolution requires Manage Hands access on the Hand's Enclave and follows its `dialog` action policy. During human takeover, status remains available and the operator can respond in the browser. Read-only MCP sessions can inspect dialogs. A stale ID or missing dialog fails the request. Native Eco, external Eco and simulated Hands return an unsupported error.

Sahasra records the decision and dialog ID in its audit trail. The submitted prompt text is omitted from the resolution response and audit trail. Chromium's dialog command accepts a response for the current page modal. Avoid racing a native browser response or a second DevTools client against the API.
