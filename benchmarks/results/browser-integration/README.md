# Browser integration on Apple M5

On 16 December 2026 we ran the installed Sahasra 1.3.4 and a source build against the same loopback fixtures as Playwright MCP, Chrome DevTools MCP and agent-browser. The source build passed all 14 targeted action cases. The installed release passed 3. The most consequential differences were where clicks landed, which options changed and whether editing replaced existing text.

**Builds.** The installed binaries came from [v1.3.4](https://github.com/EazyLee30/sahasra/releases/tag/v1.3.4) at [`b5ce5b4`](https://github.com/EazyLee30/sahasra/commit/b5ce5b45ace665949705b5ae840d7dda7bf8f0ea). The candidate was built from [`ad6efba`](https://github.com/EazyLee30/sahasra/commit/ad6efba63716da43ceeb6fb125bfba5ae7fa17b2) in [#76](https://github.com/EazyLee30/sahasra/pull/76). Both print `1.3.4`. The benchmark code came from [`477f2a8`](https://github.com/EazyLee30/sahasra/commit/477f2a8b59d254cf42742717ac7d659676e6aa4f) in [#75](https://github.com/EazyLee30/sahasra/pull/75). In each JSON report, `gitSha` identifies the runner. [Run conditions](conditions.json) maps each file to the CLI and daemon checksums, product revision, command, timestamps, exit code and host load samples.

## What happened on the page

| Action | Installed 1.3.4 | Candidate | Playwright MCP | DevTools MCP | agent-browser |
| --- | --- | --- | --- | --- | --- |
| Hover | Pass | Pass | Pass | Pass | Pass |
| Click child | Pass | Pass | Pass | Pass | Pass |
| Fill prefilled input | Wrong effect | Pass | Pass | Pass | Pass |
| Clear | Wrong effect | Pass | Pass | Pass | Pass |
| Select | Pass | Pass | Pass | Pass | Pass |
| Shift+Tab | Wrong effect | Pass | Pass | Pass | Pass |
| Double click | Rejected | Pass | Pass | Pass | Pass |
| Covered click | Wrong effect | Pass | Pass | Rejected | Pass |
| Disabled click | False success | Pass | Pass | Rejected | Pass |
| Covered hover | Wrong effect | Pass | Pass | Wrong effect | Pass |
| Read-only fill | False success | Pass | Pass | Rejected | Pass |
| Disabled menu | Wrong effect | Pass | Pass | Rejected | Pass |
| Disabled group | Wrong effect | Pass | Pass | Rejected | Wrong effect |
| Duplicate value | Wrong effect | Pass | Rejected | Rejected | Partial events |
| **Passed** | **3/14** | **14/14** | **13/14** | **7/14** | **12/14** |

A pass requires the specified page effect. For a blocked action the tool must identify the relevant obstacle and leave the page untouched. A generic rejection earns no credit. A false success means the tool reported success on a blocked target without the expected error. The [case definitions](../../head-to-head/outcomes.md) explain the precise evidence and command mappings.

- The installed release produced `NEWold` for a replacement and left `old` after clear. A covered click reached the overlay. The candidate produced `NEW`, cleared the field, and rejected the covered click without a stray event.
- Both duplicate options have value `green`, while their labels are `retired` and `available`. The candidate selected the enabled option at index 2 and sent both `input` and `change`. agent-browser selected the same option and sent only `change`. Both other MCP adapters rejected this value-based request.
- In the DevTools run, six operations were rejected and one covered hover reached the overlay. The distinction matters when an unchanged page is the intended outcome.

Each four-tool run used a fresh page for each action. All 42 competitor verdicts matched across the two runs. These cases were selected to reproduce specific issues. The scores cannot estimate overall browser reliability.

| Product under test | Nine actions | Five targeting cases |
| --- | --- | --- |
| Installed 1.3.4 and competitors | [Observations](actions-installed.json) | [Observations](targets-installed.json) |
| [#74](https://github.com/EazyLee30/sahasra/pull/74) at [`b13fb71`](https://github.com/EazyLee30/sahasra/commit/b13fb718abc74e43c63a73c7d88f62c7dc3a2ce6), Sahasra only | [9 passed](actions-guard.json) | [5 passed](targets-guard.json) |
| Candidate and competitors | [Observations](actions-candidate.json) | [Observations](targets-candidate.json) |

## How long the same tasks took

We used the same Google Chrome 159.0.8154.59 executable, 1280 × 713 CSS viewport, Bun 1.3.11 and disposable profiles on a 10-core Apple M5 with 24 GB of RAM running macOS 27.0.1. Each contender ran sequentially in a fixed order. Cold and warm columns show the median and 95th percentile of 15 timed observations per variant, collected in 3 blocks of 5 after one warmup per block. The runner interpolates percentiles linearly. With only 15 observations, the P95 depends heavily on the slowest two. The block medians below show how much the timings moved. Schema, document and memory readings are single observations.

| Tool | MCP tools · tokens | Cold P50 / P95 (ms) | Warm P50 / P95 (ms) | Docs (tokens) | RSS, 1 → 5 sessions (MiB) |
| --- | ---: | ---: | ---: | ---: | ---: |
| Sahasra Full · candidate | 25 · 3,478 | 1,004.1 / 1,390.0 | 46.1 / 75.6 | 1,954 | 496.4 → 1,020.1 |
| Playwright MCP 0.0.87 | 25 · 4,717 | 1,095.7 / 2,932.5 | 595.5 / 901.7 | 2,694 | 734.1 → 1,635.1 |
| Chrome DevTools MCP 1.16.0 | 37 · 8,089 | 1,462.3 / 1,725.6 | 513.8 / 656.6 | 2,318 | 744.3 → 1,216.6 |
| agent-browser 0.45.0 | CLI only | 3,704.9 / 4,359.1 | 79.5 / 115.3 | 2,342 | 1,186.3 → 5,266.4 |

| Tool | Cold medians by block (ms) | Warm medians by block (ms) |
| --- | ---: | ---: |
| Sahasra Full · candidate | 1,066.3 / 959.6 / 838.9 | 35.0 / 56.3 / 46.9 |
| Playwright MCP 0.0.87 | 1,082.3 / 1,652.7 / 1,095.7 | 560.7 / 743.0 / 597.9 |
| Chrome DevTools MCP 1.16.0 | 1,335.0 / 1,462.3 / 1,514.8 | 495.5 / 592.2 / 514.2 |
| agent-browser 0.45.0 | 3,999.1 / 4,166.5 / 3,588.1 | 72.9 / 94.6 / 79.5 |

### Separate run using the installed release

The runner and Chrome version stayed the same. The session order and machine load can affect these numbers. Compare contenders within one run. The two runs cannot isolate the effect of changing the Sahasra build.

| Tool | MCP tools · tokens | Cold P50 / P95 (ms) | Warm P50 / P95 (ms) | Docs (tokens) | RSS, 1 → 5 sessions (MiB) |
| --- | ---: | ---: | ---: | ---: | ---: |
| Sahasra Full · 1.3.4 | 25 · 3,475 | 1,356.9 / 2,436.3 | 42.2 / 86.7 | 1,954 | 554.9 → 878.6 |
| Playwright MCP 0.0.87 | 25 · 4,717 | 1,703.9 / 3,305.6 | 845.1 / 1,110.4 | 2,694 | 790.3 → 1,575.8 |
| Chrome DevTools MCP 1.16.0 | 37 · 8,089 | 2,541.9 / 3,914.1 | 568.2 / 945.1 | 2,318 | 712.2 → 1,150.8 |
| agent-browser 0.45.0 | CLI only | 4,103.3 / 5,527.3 | 123.5 / 214.6 | 2,342 | 1,079.4 → 5,010.5 |

The median one-minute system load average was 16.16 (range 8.07–55.25) for the [candidate run](comparison-candidate.json) and 51.78 (range 18.35–80.41) for the [installed run](comparison-installed.json). The machine was also doing other work. The binary revisions, tool versions and per-block samples are available in the linked data. Small differences can easily reflect host contention.

### Reading the columns

The figures below describe the candidate run unless otherwise indicated.

- **Cold start** runs through the first readable documentation snapshot, including daemon, MCP and browser startup where applicable. The OS may have cached files. With the daemon already running, a new Chromium Hand took 1,037.0 ms. Verified Native HTTP Eco took 8.7 ms on static HTML. It does not execute page JavaScript. The installed release auto-selected its Eco engine, so its Eco identity is unverified.
- **Warm interaction** filters the page to exactly `eco`, clicks and reads the result. Every timed case starts at 0 events and 8 rows and ends at 1 event and 4 rows. Sahasra used a single `hand_batch` call in the table. Two calls took 44.5 ms and three took 47.2 ms. The single call did not consistently win. Each adapter retains its usual waits and responses. agent-browser launches three CLI processes against a warm session.
- **Tokens** count the serialized MCP tool array or the documentation snapshot using tiktoken 0.12.0 with `o200k_base`. The table uses Sahasra `include_text=true`. Its 346-token compact view omits static text, including the counter in the post-action fixture. The candidate core profile listed 11 tools in 5,648 bytes (1,403 tokens). Full listed 25 in 14,000 bytes (3,478 tokens). We collected just the tool list for cua-driver. No model call or image inference was timed.
- **RSS** sums resident memory over the measured process trees and can count shared memory repeatedly. Each sample followed an exact roster and workload check. The five Sahasra Hands used one daemon-owned Chromium host. After all five hibernated, the process tree measured 30.6 MiB. This metric is separate from the daemon's memory budget. The other tools used five Playwright tabs, five DevTools pages or five agent-browser session roots.
- **Storage at load** recorded five fresh cookie and localStorage pairs per browser tool in each run. In the candidate run, Playwright exposed four distinct context names on four pages, DevTools five on five. These observations establish the initial state of two specific keys. They cannot establish lasting isolation. The static Eco fixture runs no probe.

The separate DevTools PNG median of 1,628.8 ms includes MCP initialization, browser startup, navigation and capture. The runner checks the decoded structure and a separate page marker outside the timer. It does not compare pixels.

## Alternating builds on the same machine

The two four-tool runs had different host loads. To check whether warm time and RSS moved consistently, we repeated just B4 and B5 for three Sahasra builds. We used all six orderings of the release, the targeting branch (#74) and the memory branch (#76). Each build ran twice in each position. Each linked run used a fresh benchmark process. This follow-up keeps the same runner, browser, viewport and page checks.

| Build | Warm P50 / P95 (ms) | Two calls P50 (ms) | Three calls P50 (ms) | One Hand (MiB) | Five Hands (MiB) | Five-Hand range (MiB) | Hibernated (MiB) |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| Installed 1.3.4 | 38.3 / 85.0 | 32.9 | 38.9 | 542.5 | 947.5 | 899.6–1,065.7 | 36.3 |
| #74 | 47.3 / 94.8 | 58.8 | 74.5 | 512.0 | 940.4 | 891.5–1,068.9 | 35.4 |
| #76 | 53.2 / 116.4 | 54.0 | 61.4 | 522.0 | 959.8 | 838.6–1,069.7 | 36.7 |

Each latency cell pools 30 measurements from six runs after one warmup per run. Memory columns show medians or the observed range of six process-tree RSS samples. Each of the 18 five-Hand samples used one browser host and included 11 processes. The conditions file records system-wide swap I/O from macOS `vm_stat` counters at the start and end of each process. Those deltas include every application on the host. All five cookie and localStorage probes reported fresh values at load in every run.

| Block | Run order and raw JSON | #76 minus 1.3.4 (ms) | #76 minus 1.3.4 (MiB) | #76 minus #74 (ms) | #76 minus #74 (MiB) |
| --- | --- | ---: | ---: | ---: | ---: |
| 1 | [1.3.4](repeats/pair-01-release.json) → [#74](repeats/pair-01-guard.json) → [#76](repeats/pair-01-pool.json) | -26.6 | -104.4 | -1.9 | -159.5 |
| 2 | [#74](repeats/pair-02-guard.json) → [1.3.4](repeats/pair-02-release.json) → [#76](repeats/pair-02-pool.json) | +44.0 | -11.3 | +19.6 | +69.7 |
| 3 | [1.3.4](repeats/pair-03-release.json) → [#76](repeats/pair-03-pool.json) → [#74](repeats/pair-03-guard.json) | +44.8 | -42.1 | +48.7 | -185.3 |
| 4 | [#76](repeats/pair-04-pool.json) → [#74](repeats/pair-04-guard.json) → [1.3.4](repeats/pair-04-release.json) | -20.4 | +170.1 | -6.6 | +140.7 |
| 5 | [#74](repeats/pair-05-guard.json) → [#76](repeats/pair-05-pool.json) → [1.3.4](repeats/pair-05-release.json) | +45.6 | -107.3 | -7.3 | +6.7 |
| 6 | [#76](repeats/pair-06-pool.json) → [1.3.4](repeats/pair-06-release.json) → [#74](repeats/pair-06-guard.json) | +3.2 | +39.4 | -29.8 | +67.7 |

Within each block we subtracted the per-run median for the one-call warm operation and the single five-Hand RSS sample. The median differences for #76 versus the installed release were **+23.6 ms (4 higher, 2 lower)** for warm interaction and **-26.7 MiB (2 higher, 4 lower)** for memory. Against #74 they were **-4.3 ms (2 higher, 4 lower)** and **+37.2 MiB (4 higher, 2 lower)**.

Five-Hand RSS did not move in a consistent direction. The candidate used less memory than the release in four matched blocks, yet its pooled median was slightly higher. Warm interaction took longer on the candidate in four of the six blocks. The fixture starts with an empty filter input. It can exercise the release even though the same build failed to replace prefilled text in the action suite. Both newer builds verify the edit target and hit testing. These observations cannot assign time to a particular code change.

To reproduce a cell, point the binary variables at the chosen build. Disable the other adapters for this invocation only. Use a fresh output prefix for each measurement. The version stamp marks the excluded tools as absent.

```sh
env PLAYWRIGHT_MCP_BIN= CHROME_DEVTOOLS_MCP_BIN= AGENT_BROWSER_BIN= CUA_DRIVER_BIN= \
  bun run benchmarks/head-to-head/runner.ts --suites B4,B5 --warmup 1 --rounds 5 \
  --blocks 1 --tokenizer o200k_base --output "$out/repeat"
```

## Live daemon checks

Each run used an isolated candidate daemon, one warmup and seven requested rounds. The project applies thresholds separately to each metric. The table reports individual checks across the eight groups. Load is the median one-minute load average. The last three columns are P95 times in milliseconds.

| Run | Load | Pass | Warn | Fail | Skip | Create Chromium | First snapshot | Resume Chromium |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| [1](live-gates.json) | 118.41 | 28 | 1 | 1 | 5 | 1563.07 | 1767.34 | 2072.69 |
| [2](live-gates-repeat.json) | 59.08 | 26 | 1 | 3 | 5 | 8769.3 | 9246.54 | 7229.4 |
| [3](live-gates-final.json) | 16.96 | 27 | 3 | 0 | 5 | 1324.24 | 1510.01 | 1822.06 |

- Run 1 recorded Chromium CDP Ready (P95) 1563.07 ms (fail, target ≤ 1500 ms), Full Engine Resume Latency (P95) 2072.69 ms (warn, warning threshold 2000 ms, target ≤ 2500 ms).
- Run 2 recorded Chromium CDP Ready (P95) 8769.3 ms (fail, target ≤ 1500 ms), First Compact Snapshot (P95) 9246.54 ms (fail, target ≤ 2500 ms), Full Engine Resume Latency (P95) 7229.4 ms (fail, target ≤ 2500 ms), Audit Pipeline Overhead (P95) 4.74 ms (warn, warning threshold 3 ms, target ≤ 5 ms).
- Run 3 recorded Chromium CDP Ready (P95) 1324.24 ms (warn, warning threshold 1200 ms, target ≤ 1500 ms), Single Hand Marginal RSS 261 MiB (warn, warning threshold 250 MiB, target ≤ 350 MiB), RAM Governor Intervention Latency 3281.64 ms (warn, warning threshold 3000 ms, target ≤ 5000 ms).
- Five checks need instrumentation absent from these runs. They cover system out-of-memory kills, CPU for a six-view Desk window, DNS traffic, WebRTC candidates and browser cache sharing. A skip supplies no evidence that the target was met.

Each group below shows **pass / warn / fail / skip** counts. BG-04 uses the project's offline token estimator and a synthetic reference tree. Its percentages have a different basis from the exact tokenizer measurements above.

| Gate | Scope | Run 1 | Run 2 | Run 3 |
| --- | --- | ---: | ---: | ---: |
| BG-01 | Startup | 2 / 0 / 1 / 0 | 1 / 0 / 2 / 0 | 2 / 1 / 0 / 0 |
| BG-02 | Memory and admission | 4 / 0 / 0 / 1 | 4 / 0 / 0 / 1 | 2 / 2 / 0 / 1 |
| BG-03 | Session restore | 5 / 1 / 0 / 0 | 5 / 0 / 1 / 0 | 6 / 0 / 0 / 0 |
| BG-04 | Snapshot size and recall | 4 / 0 / 0 / 0 | 4 / 0 / 0 / 0 | 4 / 0 / 0 / 0 |
| BG-05 | Takeover and input | 3 / 0 / 0 / 1 | 3 / 0 / 0 / 1 | 3 / 0 / 0 / 1 |
| BG-06 | Engine migration | 4 / 0 / 0 / 0 | 4 / 0 / 0 / 0 | 4 / 0 / 0 / 0 |
| BG-07 | Proxy and audit | 3 / 0 / 0 / 3 | 2 / 1 / 0 / 3 | 3 / 0 / 0 / 3 |
| BG-08 | Dispatch and handoff | 3 / 0 / 0 / 0 | 3 / 0 / 0 / 0 | 3 / 0 / 0 / 0 |

### Dispatch and handoff measure different intervals

BG-08 records the scheduler's dispatch time in microseconds and converts it to milliseconds for the report. The client clock starts at schedule creation and includes polling until it observes the handoff on a local test shop. A dispatch ratio cannot predict how long a user waits.

| Run | Hybrid dispatch (ms) | Browser dispatch (ms) | Hybrid handoff (ms) | Browser handoff (ms) | Samples in column order |
| --- | ---: | ---: | ---: | ---: | ---: |
| [1](live-gates.json) | 0.711 | 58.654 | 1509.36 | 1683.85 | 7 / 7 / 7 / 7 |
| [2](live-gates-repeat.json) | 1.3 | 28.101 | 2669.24 | 4640.32 | 7 / 7 / 7 / 7 |
| [3](live-gates-final.json) | 0.568 | 20.497 | 949.73 | 1176.16 | 7 / 7 / 7 / 7 |

All four time columns here are medians. The fixture stops at a local checkout before payment. The JSON also includes a two-step script pipeline and whether it launched a browser.

### Twenty serial starts per build and run

The first readiness failure prompted an additional BG-01 run with the [20 serial starts](../../../docs/04-project-plan-and-roadmap.md#42-seven-benchmark-plans--verification-gates) described in the project plan. After the alternating comparisons we also ran the installed release and candidate back to back. Each run used a new daemon, one warmup, then 20 measured rounds. Load varies within a run and between the two binaries.

| Run | Build | Load | Ready P50 / P95 / P99 (ms) | Check | First snapshot P50 / P95 / P99 (ms) | Check |
| --- | --- | ---: | ---: | --- | ---: | --- |
| [1](startup-20.json) | #76 | 62.35 | 1653.45 / 2777.74 / 2981.34 | FAIL | 1882.50 / 3360.69 / 3815.86 | FAIL |
| [2](startup-release-20.json) | 1.3.4 | 19.21 | 1048.01 / 1298.01 / 1453.85 | WARN | 1192.99 / 1454.55 / 1682.70 | PASS |
| [3](startup-candidate-20.json) | #76 | 17.25 | 1088.02 / 1606.46 / 1730.37 | FAIL | 1243.31 / 1731.52 / 2104.91 | PASS |

The daemon is running when the timer starts. Readiness covers Hand creation with a new Chromium page. The snapshot interval includes creation, navigation and a readable snapshot. The targets are 1,500 and 2,500 ms at P95. The head-to-head cold test also starts the daemon and MCP client. This explains why its values differ from BG-01.

Run this command for each binary pair, choosing a fresh output prefix.

```sh
bun run benchmarks/run-local.ts --gate BG-01 --warmup 1 --rounds 20 --format both --output "$out/startup-20"
```

## Scope and limitations

This is a local regression record for one Apple Silicon machine with other work in progress. It covers loopback fixtures and the adapters bundled here. It does not exercise public websites, Linux performance, other browsers, model reasoning, or a native desktop session. The [reference plan](../../../docs/04-project-plan-and-roadmap.md#41-benchmark-principles--standardized-environment) calls for dedicated replication before making general performance claims.

Earlier exploratory runs with Chrome 159.0.8154.58 and an older runner encountered a DevTools cold-start timeout and a warm-suite close failure under load. A preliminary daemon run also missed both readiness and resume targets. These were separate from the completed runs above. All observations reported in these tables used Chrome 159.0.8154.59 and the pinned benchmark revision.

## Reproduce

Use two source trees to keep the product and runner revisions explicit. The product command below targets Apple Silicon. Choose the matching Rust target and binary directory on other systems. See the [tool setup](../../head-to-head/README.md) for the competitor binary overrides, and cache the tokenizer before measuring. The Chrome path and installed binary locations may differ on your machine.

Build the candidate in the product tree at `ad6efba63716da43ceeb6fb125bfba5ae7fa17b2`.

```sh
cargo build --release --locked --target aarch64-apple-darwin --bin sahasra --bin sahasrad
export SAHASRA_BIN="$PWD/target/aarch64-apple-darwin/release/sahasra"
export SAHASRAD_BIN="$PWD/target/aarch64-apple-darwin/release/sahasrad"
```

From the runner tree at `477f2a8b59d254cf42742717ac7d659676e6aa4f`, use the same shell and the tool versions in the table. Keep `PLAYWRIGHT_MCP_BIN`, `CHROME_DEVTOOLS_MCP_BIN` and `AGENT_BROWSER_BIN` fixed across runs. The test uses temporary state and an empty agent-browser configuration.

```sh
export SAHASRA_CHROMIUM_BIN="/Applications/Google Chrome.app/Contents/MacOS/Google Chrome"
export CHROME_DEVTOOLS_MCP_NO_USAGE_STATISTICS=1
export AGENT_BROWSER_EXECUTABLE_PATH="$SAHASRA_CHROMIUM_BIN"
export AGENT_BROWSER_NAMESPACE="shbench$$"
export NO_PROXY=127.0.0.1,localhost no_proxy=127.0.0.1,localhost
unset SAHASRA_SOCKET SAHASRA_CONFIG SAHASRA_LISTEN_TCP SAHASRA_TOKEN SAHASRA_BASE_URL
out=$(mktemp -d)
export AGENT_BROWSER_CONFIG="$out/agent.json"
printf '%s\n' '{}' > "$AGENT_BROWSER_CONFIG"
shasum -a 256 "$SAHASRA_BIN" "$SAHASRAD_BIN"
git rev-parse HEAD
bun run benchmarks/head-to-head/outcomes.ts --output "$out/actions.json"
bun run benchmarks/head-to-head/outcomes.ts --targeting --output "$out/targets.json"
bun run benchmarks/head-to-head/runner.ts --warmup 1 --rounds 5 --blocks 3 \
  --tokenizer o200k_base --output "$out/comparison"
bun run benchmarks/run-local.ts --gate all --warmup 1 --rounds 7 --format both --output "$out/gates"
```

To repeat the installed comparison, point both binary variables at the released executables and rerun the two action commands and the head-to-head runner in a fresh output directory. To enforce Sahasra-only regression checks, add `--sahasra-only --require-pass` to both action commands. The default comparison records unsuccessful actions as observations. A failed performance gate can return a nonzero exit code after writing its report.

Use [the source guide](../../../docs/browser-verification.md) to try the CLI and MCP operations or reproduce a single gate.
