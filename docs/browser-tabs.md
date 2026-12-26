# Browser tabs and popups

Tab management works on live Full Chromium Hands. Chromium pages opened by `window.open()` or a link with `target="_blank"` become visible in the Hand's tab list. A successful click still reports the click as applied. The selected tab stays the same until you select another tab, open a tab through the daemon, or close the active tab through the daemon.

You can still list tabs while a JavaScript dialog is open. [Inspect and resolve it](browser-dialogs.md) before opening, selecting or closing tabs. This keeps the dialog attached to the page that created it.

## CLI

```sh
sahasra hand tabs list h1
sahasra hand tabs select h1 <tab-id>
sahasra snapshot h1
sahasra hand tabs open h1 https://example.org/
sahasra hand tabs close h1 <tab-id>
```

The `*` marks the active tab. Use a tab ID from the list for that Hand. `open` without a URL opens `about:blank`.

## MCP

| Tool | Arguments |
| --- | --- |
| `hand_inspect` | `{"hand_id":"h1","kind":"tabs"}` |
| `hand_act` | `{"hand_id":"h1","action":"tab","value":"select","ref":"<tab-id>"}` |
| `hand_act` | `{"hand_id":"h1","action":"tab","value":"open","url":"https://example.org/"}` |
| `hand_act` | `{"hand_id":"h1","action":"tab","value":"close","ref":"<tab-id>"}` |

`ref` is a tab ID for these operations. List works in read-only MCP. Use `hand_snapshot` after switching tabs.

## REST and SDKs

`GET /v1/hands/{id}/tabs` lists tabs. `POST /v1/hands/{id}/tabs` accepts one request of the following forms.

```json
{"action":"select","tab_id":"<tab-id>"}
{"action":"open","url":"https://example.org/"}
{"action":"close","tab_id":"<tab-id>"}
```

Both endpoints return `hand_id`, `active_tab_id`, and `tabs`. Each tab contains `tab_id`, `url`, and `title`. Listing requires Hand read permission. POST requires Hand management permission and an unfrozen running Hand. Enclave scope and network policy apply. Tabs accept credential-free HTTP and HTTPS URLs and `about:blank`.

The TypeScript SDK exposes `listTabs` and `changeTab`. The synchronous and asynchronous Python clients expose `list_tabs` and `change_tab`.

## Selection and lifecycle

- A pooled host lists only eligible pages in the Hand's isolated browser context. In a dedicated browser, the daemon also tracks the initial page, explicitly opened pages, and popups linked to those pages by Chromium.
- Switching tabs refreshes the Hand's URL and title. Snapshots, element actions, and navigation use the selected page. Take a fresh snapshot after each switch because old element handles and diff baselines expire. Restart an existing screencast or network recording to follow the new page.
- Closing the active tab through the daemon selects a remaining page, preferring the original page if it is available. The daemon refuses to close the last available tab. Use `sahasra hand close` to end the whole Hand.
- When the active tab closes itself, `active_tab_id` becomes `null`. List the remaining tabs and select one, or open a new tab. Tab IDs expire with their Chromium targets.
- Closing or hibernating the Hand releases its Chromium context or dedicated browser process along with its pages. Resume and migration restore the current page using the existing checkpoint flow.
