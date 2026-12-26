# Local browser comparison

Use the same Chrome executable and a loopback fixture server for Sahasra, Playwright MCP, Chrome DevTools MCP and agent-browser. The optional cua-driver test lists MCP tools only. The screenshot rows use Chrome DevTools without desktop control or vision inference.

Use the separate [action outcome suite](outcomes.md) to check form replacement, focus, clicks and blocked targets against events recorded by the page.

## Run

From the repository root, with Bun and the tools installed, run

```bash
bun run benchmarks/head-to-head/runner.ts --warmup 1 --rounds 7 \
  --tokenizer o200k_base --output benchmarks/results/local/head-to-head
```

Exact counts require `python3` with `tiktoken` and the `o200k_base` encoding available locally. To cache it in advance run `python3 -c 'import tiktoken; tiktoken.get_encoding("o200k_base")'`. The default `--tokenizer estimate` uses the approximate offline estimator. Tokenization happens outside timed operations. Counts refer to the indicated text or serialized tool array. Model-specific tool wrapping, client context selection and image pricing vary.

Use `--suites B1,B3` to select suites. Without an output prefix the runner prints Markdown. Executables are resolved before the timers start. Use `SAHASRA_BIN`, `SAHASRAD_BIN`, `SAHASRA_CHROMIUM_BIN`, `PLAYWRIGHT_MCP_BIN`, `CHROME_DEVTOOLS_MCP_BIN`, `AGENT_BROWSER_BIN` and `CUA_DRIVER_BIN` to pin paths. Discovery can find an optimized local build, PATH executables or cached npm tools. Check the versions in each report.

## Verify browser writes and queue behavior

Build the CLI and daemon from this checkout and set their paths as below. Use a disposable directory for the JSON evidence. The P0 suite bundles a local React fixture using the locked Desk dependencies. Set `REACT_DIR` to a directory containing compatible `react` and `react-dom` packages to use another local installation.

```sh
cargo build --locked --release -p sahasra-cli -p sahasrad
export SAHASRA_BIN="$PWD/target/release/sahasra"
export SAHASRAD_BIN="$PWD/target/release/sahasrad"
(cd apps/sahasra-desk && bun install --frozen-lockfile)
results=$(mktemp -d)
TRIALS=3 bun run benchmarks/head-to-head/browser-p0.ts --output "$results/browser-p0.json"
bun run benchmarks/head-to-head/browser-scheduling.ts --output "$results/browser-scheduling.json"
python3 -B scripts/tests/test_browser_sdks.py --bin-dir target/release
SAHASRA_E2E_CHROME_REQUIRED=1 cargo test -p sahasrad --test browser_operation_recovery -- --ignored --test-threads=1
```

[The eleven P0 contracts](../../docs/browser-execution.md#p0-acceptance) each require every variation to pass in every trial. The page reports trusted events, field values and React state separately from the MCP results. The receipt task also reopens a read-only view backed by a loopback ledger.

The scheduling test keeps one receipt pending while issuing requests on a shared stdin stream and from a second client. It compares JSON-RPC IDs, page events, navigations and server writes at the default, one-worker and two-worker limits. It also closes a Hand from a second connection, reuses its old ID as a name and verifies that pending navigations never reach the replacement. Run this functional check on CI. Run the latency gate separately on an idle machine.

## Concurrent Sahasra Hands

See [the Apple M5 browser P0 results](../results/browser-p0/README.md) for measured thresholds, comparison with #84 and the ten-Hand runs.

Run the local concurrency gate against a matching CLI and daemon build. The runner uses temporary Chrome profiles, a private Unix socket and two loopback servers.

```bash
SAHASRA_BIN="$PWD/target/release/sahasra" SAHASRAD_BIN="$PWD/target/release/sahasrad" \
  bun run benchmarks/head-to-head/browser-concurrency.ts --gate \
    --output benchmarks/results/local/browser-concurrency.json
```

With `--gate`, the defaults are `--restarts 3 --rounds 34 --queue-rounds 12 --receipt-rounds 8 --warmup 1 --widths 1,2,5`. Counts apply per daemon start and per mode. Each start creates one Full Chromium Hand per slot and one MCP process per Hand. Shared mode sends all requests through the first process. Separate mode uses each Hand's own process. Both use the same daemon. Width order rotates and mode order alternates.

| Workload | Timing and verification | Gate for each mode |
| --- | --- | --- |
| Queue | Start a 125 ms wait in A. About 10 ms later, time B's docs snapshot and check its URL and page marker. The first shared read includes resolving B's identity. | P95 < 20 ms |
| B4 | Prepare a fresh SPA per Hand. Time concurrent fill, click and returned text diffs until the last response. Check the exact filter, four rows and one click again in independent full snapshots outside the timer. | Five Hands, ≥ 100 groups across ≥ 3 daemon starts, P95 < 60 ms |
| Receipt | Start at editor navigation. Replace prefilled text with a unique Chinese value, save once, wait for a private Chinese receipt after 120 ms and reopen a read-only page. The group ends after the last readback. Check each in-memory record, POST and GET count. | Five Hands, P95 < 350 ms |

Any failed task, timeout, incorrect result or duplicate write fails the run, including warmups. Failed writes are never retried. Negative rounds are B4 and receipt warmups. The queue starts measuring immediately. The JSON retains raw groups, errors and observations. `summary[].wallMs` uses the repository's interpolated P50 and P95 over measured group times, including failed responses. `startups[].firstSharedSnapshotMs` includes the first shared identity lookup and snapshot. `rosterProbeMs` times a separate subsequent roster GET with `refresh_usage=false`.

Without `--gate`, defaults change to one daemon start and twelve B4 rounds. A short check can use `--rounds 1 --queue-rounds 1 --receipt-rounds 1 --warmup 0`. Add `--widths 8,10` for a separate stress run. Stress widths have the same correctness checks and separate timing distributions. Only `--gate` enforces timing thresholds and requires width five. Omit `--output` to write JSON to stdout. Set `SAHASRA_CHROMIUM_BIN` to pin Chrome.

For an eight- and ten-Hand comparison, use the same widths for both runs. A shared connection normally admits seven ordinary calls and reserves one slot for takeover. Additional requests wait. Use a higher limit only when memory and CPU permit it. Both runs below still apply the five-Hand and queue thresholds.

```bash
SAHASRA_MAX_HANDS=10 SAHASRA_MCP_MAX_IN_FLIGHT=8 bun run benchmarks/head-to-head/browser-concurrency.ts \
  --gate --widths 5,8,10 --output benchmarks/results/local/default-wide.json
SAHASRA_MAX_HANDS=10 SAHASRA_MCP_MAX_IN_FLIGHT=12 bun run benchmarks/head-to-head/browser-concurrency.ts \
  --gate --widths 5,8,10 --output benchmarks/results/local/extra-capacity.json
```

## Interrupted comparisons

With `--output PATH`, a suite error returns a nonzero exit code and writes a diagnostic to a new `PATH.incomplete-*/partial.json` directory. Only fully completed suites are in `completed`. The diagnostic names the failed suite and, for a B5 page check, the adapter and page position. For example, page 1 of 1 means verification before the first RSS reading. Page 1 of 5 checks the same page again with four others open.

The runner leaves any prior successful `PATH.json` and `PATH.md` untouched on a suite error. Check the exit code and the run timestamp before reading them. Errors before measurement, a killed process or an unwritable destination can leave no diagnostic. Use a fresh output prefix for a retry.

## How to read the results

| Suite | What the runner measures |
| --- | --- |
| B1 | One MCP initialization and tools/list per profile. CLI-only transport has no comparable schema sample. |
| B2 | Fresh process or Hand to first readable docs snapshot. The PNG row runs from MCP and browser startup through navigation and screenshot. After the timer stops, it checks viewport dimensions, PNG chunk checksums, decompressed scanlines and a page marker from a separate snapshot. Visual fidelity is outside the test. Playwright may return the first snapshot with navigation. OS file caches may be warm. |
| B3 | One payload per fixture and representation. Compact trees omit some text. Post-action cells report whether the counter was present in the returned text. The runner verifies the exact Eco filter, row count and counter after the actions. It uses a separate uncounted snapshot for the compact Sahasra delta that omits status text. PNG sizes use decoded bytes and checked dimensions. |
| B4 | Warm-page filter, click and observation with each tool's default waits. Every round must start at 0 events and 8 visible rows and end at 1 event and 4 rows with the exact filter value `eco`. Timing includes replies and any CLI process launches. |
| B5 | One recursive RSS reading after one session, five concurrent sessions and supported hibernation. The runner checks the live page roster, expected URLs and page contents immediately before both active samples. It rechecks the hibernated Hand roster before sampling the daemon again. Shared pages can be counted repeatedly across MCP, daemon and browser processes. |

B5 checks the exact Playwright and DevTools page lists before sampling, including the page count. It closes the initial DevTools blank page only after verifying its ID and the first loaded fixture. Extra pages invalidate the comparison.

B5 keeps the stress page, docs page, unfiltered fleet, checkout and filtered fleet open together. The two fleet pages must contain the expected rows, including only hands 03 and 07 on the filtered page. Eco uses a dedicated path serving the filtered HTML. Full Hand browser PIDs must belong to the daemon's live process tree. Playwright and DevTools use named contexts where the tool allows the request. Visible context names describe the tool's report and cannot establish storage isolation. The agent-browser row includes the distinct session process roots reported by the CLI and their descendants.

For each of the five browser pages, B5 reads a dedicated session cookie and localStorage key on the same loopback origin, writes the page number and reads both back. The JSON records the two results per page in `storageAtLoad`. A `fresh` result requires an absent key followed by successful readback. Pages that find another page's value report `shared`. A previous value from the same page gives `repeated`, and denied or unsuccessful writes give `unavailable`. The check runs before RSS sampling and only tests these two markers at load time. The static Eco workload has no script probe.

The comparison requests the native HTTP Eco driver when the CLI exposes that option. The daemon must confirm the selected engine. Older CLIs can auto-select a different engine, so those Eco rows are labeled as unverified.

Only B2 and B4 use warmup and repeated samples. Tools run sequentially. Set `--blocks 4 --warmup 1 --rounds 3` to repeat each timed suite four times. Each block starts fresh sessions and runs all contenders in a fixed order, with one warmup and three timed operations per variant. Summaries pool all 12 observations per variant. The raw arrays retain block order. The default is one block. Allow the host to settle before comparative runs. Small-sample percentiles are descriptive, and performance depends on launch flags, caching and the test machine.

A preflight reads the CSS viewport from each renderer. The headless outer window may have different dimensions. If agent-browser differs, check `AGENT_BROWSER_ARGS` (default `--window-size=1280,800`). The runner aborts on a mismatch, a failed command or missing required content. Uninstalled tools appear in the version stamp and may be omitted from individual suites.

## Published runs

- [Browser candidate on Apple M5](../results/browser-candidate/README.md) compares four tools and retains the interrupted and repeated runs from six installed-versus-candidate pairs.
- [Browser integration on Apple M5](../results/browser-integration/README.md) includes 14 observed action outcomes per tool, timed samples, live page inventories and the local performance gates.

- [Sahasra 1.3.4 on Apple M5](../results/v1.3.4/README.md) includes measured viewports, checked page changes, exact text counts and repeat timing under varying host load.

- [`wave-k` Post-Optimization Apple Silicon Reference Report](../results/wave-k/head-to-head.md) ([raw JSON](../results/wave-k/head-to-head.json)) — lean MCP schemas (`--profile core`), compact MCP wire payloads, parallel CDP + pipelined input, and omnibox/BFCache-trimmed Chromium pooling.
- [`v1.3.2` Baseline Apple Silicon Reference Report](../results/v1.3.2/head-to-head.md) ([raw JSON](../results/v1.3.2/head-to-head.json)) — pre-Wave-K baseline on the exact same machine and Chrome version.
