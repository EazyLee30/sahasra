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
