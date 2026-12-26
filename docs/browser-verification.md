# Test browser actions from source

Use the matching CLI and daemon from [v1.4.0](https://github.com/EazyLee30/sahasra/releases/tag/v1.4.0) or build both from the same checkout. The published 1.3.4 binaries predate these browser fixes. Record the commit with source builds so the results identify the exact code you tested.

## Check 14 page effects

On macOS or Linux, install Rust, Bun and Chrome or Chromium. From the repository root, run the following in a shell. If your browser has a nonstandard path, set `SAHASRA_CHROMIUM_BIN` to its executable first.

```sh
cargo build --locked -p sahasra-cli -p sahasrad
export SAHASRA_BIN="$PWD/target/debug/sahasra"
export SAHASRAD_BIN="$PWD/target/debug/sahasrad"
results=$(mktemp -d)
git rev-parse HEAD > "$results/commit.txt"
echo "$results"
bun run benchmarks/head-to-head/outcomes.ts \
  --sahasra-only --require-pass --output "$results/actions.json"
bun run benchmarks/head-to-head/outcomes.ts --targeting \
  --sahasra-only --require-pass --output "$results/targets.json"
```

If you use a custom Cargo target directory, point both variables at its debug binaries. The runner creates a temporary daemon home, socket and browser session. It serves pages on loopback, observes the resulting DOM and shuts down its daemon. No running Sahasra service or competitor tools are required for this check.

For example, a successful fill must change `old` to exactly `NEW`. A click on a covered element must return an actionability error and leave both the target and overlay untouched. Inspect the JSON for each observed effect. The command exits with status 1 for a failed check.

The second outcome command checks covered hover, read-only fill, disabled menus and option groups, and duplicate option values. Selecting the enabled duplicate must deliver both input and change events. See the [14 cases](../benchmarks/head-to-head/outcomes.md) and [recorded observations](../benchmarks/results/browser-integration/README.md).

## Choose the right operation

The CLI examples below omit the path to the executable. Use `"$SAHASRA_BIN"` in place of `sahasra` when testing a development build. A Hand is a managed browser session. Use its ID in place of `h1` and take a fresh snapshot to get element handles after navigation or tab changes.

| Task | CLI example | MCP operation and limits |
| --- | --- | --- |
| [Guard and verify a write](browser-execution.md) | `sahasra --json hand execute h1 --request -` | `hand_batch` checks `if_rev` before acting. `expected_rev` only selects the base of a diff. |
| [Reconcile an interrupted write](browser-execution.md#reconcile-a-write) | `sahasra --json hand operation h1 save-42` | Use `hand_inspect` with `kind=operation` and the original `operation_id`. |
| [Replace form text](browser-form-actions.md) | `sahasra act h1 fill '@h1:e2' 'new text'` | `hand_act` supports `fill`, `clear`, `check`, `uncheck`, `focus` and `double_click`. Focus and double-click require a browser. |
| [Use a key chord](key-chords.md) | `sahasra act h1 key Shift+Tab` | Use `hand_act` with `key` for the currently focused element. |
| [Wait for visibility](selector-waits.md) | `sahasra act h1 wait-selector '#next' --state visible` | `hand_act` defaults to `attached`. Visibility alone cannot tell you whether a click will hit an overlay. |
| Go back, forward or reload | `sahasra hand back h1` | Set `action` on `hand_navigate` to `back`, `forward` or `reload`. Use a separate call for each history step. The top-level `sahasra reload` reloads daemon configuration. |
| [Find a popup](browser-tabs.md) | `sahasra hand tabs list h1` | `hand_inspect` lists tabs in the current Chromium context. Select the popup explicitly with `hand_act`. |
| [Handle a prompt](browser-dialogs.md) | `sahasra hand dialog status h1` | Inspect the pending ID with `hand_inspect`, then accept or dismiss it with `hand_act` before switching tabs. |
| [Drag an element](browser-drag.md) | `sahasra act h1 drag '@h1:e2' '@h1:e3'` | Give `hand_act` the source and destination handles. Both must be reachable in the same document. |
| [Read a response](browser-network-detail.md) | `sahasra hand network h1 --request-id 1234.5 --include-body` | Use a request ID from the current target with `hand_inspect`. Text previews are opt-in and limited to 8 KiB when available. |
| [Save an attachment](browser-downloads.md) | `sahasra hand downloads h1 list` | Authorize the exact URL with `hand_act` before clicking. Chromium accepts direct same-origin HTTPS or literal loopback HTTP attachments up to 8 MiB with a known length. Save locally with the CLI. |

Choose Full Chromium for interactive pages. For static forms use `--engine eco --driver native_http_eco` on `hand create`. The built-in HTTP driver handles [form controls](browser-form-actions.md#native-http-eco), [validation and explicit file selection](09-phase7-ecosystem-and-ga.md#31-6-engine-capability-matrix-get-v1engines) without running page JavaScript. A file-bearing form requires the same HTTPS origin or direct same-origin HTTP on a literal loopback address. The limits are 4 MiB per file and 8 MiB across the Hand.

## Measure separately

With the same binary variables, use the live daemon runner for individual checks. BG-08 reports scheduling time separately from the client's wait for handoff. For performance comparisons, build with `--release` and change both binary paths to `target/release` first.

```sh
bun run benchmarks/run-local.ts --gate BG-08 --warmup 1 --rounds 7 \
  --format both --output "$results/bg08"
```

The [candidate results](../benchmarks/results/browser-candidate/README.md) compare four tools on a Mac and include six pairs of runs against the installed release. The [comparison guide](../benchmarks/head-to-head/README.md) describes the required competitor binaries, workload and measurement limits. [Published 1.3.4 timings and memory samples](../benchmarks/results/v1.3.4/README.md) use release binaries. The 14 action cases above measure correctness only.
