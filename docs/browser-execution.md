# Guard browser writes and run concurrent Hands

Use a Full Chromium Hand and matching CLI and daemon builds. A Hand owns its own operation lock. A single `/execute` request covers preconditions, a sequence of actions, any requested confirmation and the first requested diff. Other commands on that Hand cannot insert an action between these stages. Page scripts, remote systems and users can still change the page. A failed batch leaves any earlier effects in place.

## Verify a save

1. Take a full-page `hand_snapshot` without a selector or node limit. Take the actual URL, revision and handles from this response. If the selected tab matters, obtain its ID with `hand_inspect` and `kind=tabs`.
2. Give the attempt a fresh opaque ID. Ask for a receipt that the application will show after this particular save. Use a unique record identifier in that text. A receipt already present in the visible body fails the precondition.
3. Execute once and examine `execution`. Reopen a read-only view of the record to verify persistence if it matters. A page can show an optimistic message before its server commits anything.

For MCP, send these arguments to `hand_batch` after replacing the illustrative values with the current ones. The shorter core profile also exposes the batch form for a single guarded action.

```json
{
  "hand_id": "h1",
  "operation_id": "save-order-42-cbd2",
  "if_rev": 17,
  "if_url": "https://example.test/orders/42",
  "if_tab_id": "current-tab-id",
  "steps": [
    {"action": "fill", "ref": "@h1:e2", "text": "上海"},
    {"action": "click", "ref": "@h1:e3"}
  ],
  "expect_text": "Saved order 42 revision 5",
  "expect_timeout_ms": 2000,
  "return_diff": true,
  "expected_rev": 17,
  "include_text": true
}
```

The CLI accepts a wire-format request on stdin. Use the same body for `POST /v1/hands/h1/execute`, TypeScript `client.execute`, or Python `client.execute`. To include individual nodes in the response, request both `return_diff` and `return_snapshot`. Omit sensitive input from shell history.

```sh
sahasra --json hand execute h1 --request - <<'JSON'
{
  "operation_id": "verify-phone-7f19",
  "if_rev": 18,
  "actions": [
    {"kind":"fill_digits","handle":"@h1:e2","text":"001234"},
    {"kind":"focus","handle":"@h1:e3"},
    {"kind":"wait_for_value","handle":"@h1:e2","text":"001-234","stable_ms":180,"timeout_ms":800}
  ],
  "return_diff": true,
  "return_snapshot": true,
  "expected_rev": 18
}
JSON
```

`if_rev` checks the last complete observation of this Hand against a fresh reading of the same projection, including accessible state, document identity and target identity. Guarded writes disable automatic remount recovery. A scoped or limited reading cannot authorize such a write. After a rejection, take another explicit full-page snapshot and verify the intended target. `expected_rev` only selects a historical diff baseline and does not prevent a write. Supply `if_url` or `if_tab_id` for exact matches, independently or together.

Hibernation and engine migration preserve the next revision and element counters. They discard the old DOM bindings. Snapshot the restored Hand again before a guarded write. Legacy checkpoints without an element counter start a new numbering range at or above 2³². Treat revisions and element IDs as opaque values.

## Reconcile a write

Use a read-only lookup when transport fails, the daemon restarts or a duplicate ID returns HTTP 409. Keep the original Hand ID and operation ID, even if the Hand has since closed.

| Interface | Read status |
| --- | --- |
| MCP | `hand_inspect` with `{"hand_id":"h1","kind":"operation","operation_id":"save-order-42-cbd2"}` |
| CLI | `sahasra --json hand operation h1 save-order-42-cbd2` |
| HTTP | `GET /v1/hands/h1/operations/save-order-42-cbd2` |
| SDKs | TypeScript `getOperation(handId, id)` or Python `get_operation(hand_id, id)` |

The vault reserves the ID per authenticated principal before browser work. Use 1–96 ASCII letters, digits, underscores or hyphens. Reservations persist across daemon restarts and cannot be reused for another Hand or an amended request. The journal stores scope, identifiers and progress without page text, action arguments, files or receipt contents. There is no automatic ID expiry. Invalid requests rejected before reservation may have no record.

| Outcome | Interpretation |
| --- | --- |
| `not_started` | A precondition, admission deadline or initial length check stopped the write. |
| `dispatched` | An action ran without separate confirmation. Check `error_code` because a formatter can change the value and fail exact comparison. |
| `confirmed` | The requested UI predicate was observed. `evidence` identifies a receipt, value, text, URL or selector. |
| `partial` | A prefix completed before an error or a later verification failed. The failing step may also have effects. |
| `unknown` | A request may still be running or may have been interrupted. Check the journal and inspect the actual record before any further write. |

`completed_steps` counts the acknowledged prefix. `failed_step` is one-based and can be absent when a separate receipt or observation failed. Inspect progress alongside the error, even when an earlier predicate succeeded. A duplicate rejection, timeout, missing record or connection loss cannot by itself establish what a third-party site did. Never replay the same write automatically.

## P0 acceptance

The case numbers match the browser review. [Run the isolated tests](../benchmarks/head-to-head/README.md#verify-browser-writes-and-queue-behavior) against a local build.

| Case | Behavior to verify |
| --- | --- |
| 18 | Compact text and structured `nodes[].states` retain checked, expanded, selected, disabled and readonly properties. Boolean false, missing state and `"mixed"` are distinct. State changes produce a diff on the same handle. |
| 29 | Exact fill reports `VALUE_MISMATCH` when the page reformats the input. Explicit `normalization: "digits"` in MCP, `fill_digits` on the wire, or CLI `fill HANDLE TEXT --digits` allow phone separators while preserving every ASCII digit. |
| 30 | Overlong replacements are rejected before editing when the limit is known. HTML measures UTF-16 units. A focus listener can change constraints, so the driver checks again. |
| 33 | After blur, `wait_for_value` distinguishes a committed value from the fixture's 90 ms React rollback. `stable_ms` requests matching observations over a window. Sampling can miss transient changes between observations. |
| 36 | Repeated values remain distinct in tables with and without headers. Changing one status preserves the other. In Native HTTP Eco, consecutive passive cells on one row can share a range such as `@h1:e3..e6 cell` in full text. Structured nodes and diffs retain individual handles. Use `include_text` to include static prose. |
| 38 | A single explicit upload to an `upload` handle must produce one trusted file change. The fixture verifies the filename and bytes separately. |
| 51 | `click` with `button: "right"` delivers a context menu event without a primary click. Middle click is also supported. |
| 52 | Primary clicks accept `modifiers: ["Shift"]` and combinations of Shift, Ctrl, Alt and Meta. Unsupported parameters are rejected before executing the batch. |
| 54 | Old revision, URL, tab and same-label replacement guards stop stale writes. |
| 55 | A successful click followed by a blocked click records one completed step and failure at step two. The same operation ID cannot cause a second click. |
| 56 | `expect_text` waits for newly visible text before the first requested diff. A separate read verifies the fixture's 120 ms save and checks for duplicate writes. |

The CLI uses `act h1 click HANDLE --button right`, `act h1 click HANDLE --modifiers shift,ctrl` and `act h1 wait-value HANDLE TEXT --stable-ms 180`. Raw HTTP pointer actions use `kind: "pointer_click"`. The input comparator returns a result without echoing the requested or actual value in a mismatch error. Treat page snapshots, diffs and the files selected for upload as sensitive.

### Hidden file controls

Discovery requires a top-level HTTPS page or loopback HTTP and one unambiguous, visible, hit-tested trigger. Supported associations are a native label, a button with `aria-controls`, or a literal `document.getElementById('id').click()` handler. The driver never evaluates that handler. A form destination must be same-origin. Use the upload-only handle from the snapshot for an explicit `upload` action with the authorized local file paths.

Selection rechecks the document, trigger, file input, multiplicity, extension and recognized MIME hints. Limits are 32 files, 4 MiB per file and 8 MiB total. Directory pickers, ambiguous associations, arbitrary JavaScript chooser flows and cross-origin frames are outside this path. A cancellation consumes the binding. Take another snapshot that actually returns the handle before a deliberate new attempt.

## Concurrent MCP calls

Correlate every response by JSON-RPC ID. Confirmed distinct Hand IDs can run concurrently on one stdio stream. Each Hand retains ordered requests. Aliases and unresolved identities use conservative serialization. Global tools, initialization and lifecycle requests drain earlier work. Independent browser hosts are keyed by enclave and engine mode. Each pooled Hand still gets a separate browser context.

When given an unfamiliar ID such as `h8`, the MCP bridge can query the daemon roster. An ID previously confirmed by this connection must continue to resolve exactly. If another connection closes the Hand and reuses its ID as a name, requests for the closed ID return `HAND_NOT_FOUND`. Refresh with `hand_list` and select the intended current ID. This requires a matching daemon build.

- `SAHASRA_MCP_MAX_IN_FLIGHT` sets the upper bound from 1 to 32, default 8. Above two lanes one is reserved for takeover. A takeover cannot pass earlier work on the same Hand. A memory warning observed via `hand_list` or a budget rejection lowers admission. A streak of eight successful Hand calls restores one slot at a time.
- Frames are capped at 4 MiB. Queued work is bounded at 64 requests, 16 per Hand and 16 MiB total, including reserved takeover capacity. A single writer serializes stdout. EOF drains accepted work.
- The MCP queue defaults to 5 seconds. Use `params._meta["sahasra/queue_timeout_ms"]` from 0 through 60000. An explicit budget follows regular `hand_act`, `hand_batch` and `hand_navigate` (goto) requests through the daemon's Hand lock and preflight. History, tab, dialog and download controls reject explicit budgets. For other tools the budget covers MCP queueing only. HTTP and SDK clients can set `dispatch_before_unix_ms` using the local daemon's clock. A running batch continues past the admission deadline.
- A full queue returns JSON-RPC -32001, expiry in the MCP queue returns -32002, and both include `error.data.execution = "not_dispatched"`. Daemon admission expiry returns `PRECONDITION_FAILED` with `not_started`. A queued `notifications/cancelled` removes the queued request. It cannot undo a dispatched click.
- Enable `RUST_LOG=sahasra_mcp::scheduler=debug` for queue timing on stderr. `SAHASRA_CDP_TIMING=1` enables CDP timing. The headless launcher disables backgrounding of occluded windows for managed Chromium processes. Set `SAHASRA_CHROMIUM_ALLOW_OCCLUSION=1` to use Chromium's default behavior.
