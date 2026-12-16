# Sahasra 1.3.4 on Apple M5

We tested the installed release against local HTTP fixtures on 2026-12-12. The CLI and daemon are the macOS arm64 release at [`b5ce5b45ace6`](https://github.com/EazyLee30/sahasra/releases/tag/v1.3.4). The benchmark runner is newer. The git stamp in the generated reports describes the release checkout used as the working directory. Runner revisions are listed below.

## Results

| Tool | MCP tools · tokens | Cold start (ms) | Warm interaction (ms) | Docs text (tokens) | RSS, 1 → 5 sessions (MiB) |
| --- | ---: | ---: | ---: | ---: | ---: |
| Sahasra Full `1.3.4` | 25 · 3,475 | 1,014.4 | 19.5 | 1,954 | 503.7 → 791.8 |
| Playwright MCP `0.0.87` | 25 · 4,717 | 997.3 | 602.0 | 2,694 | 700.8 → 1,394.1 |
| Chrome DevTools MCP `1.16.0` | 37 · 8,089 | 1,402.8 | 497.6 | 2,318 | 740.2 → 1,148.7 |
| agent-browser `0.45.0` | — (CLI) | 3,021.8 | 70.5 | 2,342 | 994.2 → 4,066.3 |

- **Cold start** runs through the first readable documentation snapshot. Sahasra starts its daemon, MCP and Chrome. Playwright may include the snapshot with navigation. DevTools uses a separate snapshot call. The CLI starts a new session. Drivers have different startup work, and filesystem caches can be warm.
- **Warm interaction** verifies a page change. The run starts with an empty filter, eight rows and zero events. Filtering and clicking must leave four rows and one event. Sahasra took 19.5 ms with one MCP batch and 24.9 ms with three separate calls. The other MCP servers took two calls each and the CLI launched three commands. The times include each tool's default waits and reply contents. This case does not exercise replacing existing input or handling overlays.
- **Text** uses exact `tiktoken` 0.12.0 `o200k_base` counts for the serialized tools array or the indicated snapshot text. The documentation column keeps visible text with Sahasra `include_text=true` and agent-browser `snapshot -c`. Representations vary. Sahasra's interactive-only view uses 346 tokens on that page but omits the static counter in the post-action fixture. Core MCP lists 11 tools in 5608 bytes (1400 tokens). The CLI has no comparable MCP schema.
- **Memory** is one recursive RSS reading at each size. Full reported one verified Chrome host for five Hands. After hibernation the process tree used 23.2 MiB. Browser contexts, separate CLI daemon trees and different isolation settings cost different amounts. Shared memory can be counted repeatedly.
- **Static Eco** took 4.7 ms to create a Hand and snapshot the docs page on a warm daemon. This path reads HTML without a JavaScript runtime. The Chromium rows above all use a full browser.

The [full comparison](head-to-head.md) and [raw samples](head-to-head.json) also cover four different page shapes, compact snapshots and PNG sizes. The DevTools PNG row includes MCP startup, browser launch, navigation and capture. The original runner checked the PNG header and dimensions. The optional cua-driver check only lists tools. No vision model or desktop task was timed.

For behavior on prefilled, covered and disabled controls, see the [separate action comparison](action-outcomes.md). It includes a source build and uses no performance timings.

## What this run establishes

This revision checked the counter and row count after the warm interaction. Other four-row filters could also satisfy the check. During the memory test it requested five page configurations and checked individual markers as the pages opened. That leaves the full roster and storage separation at sampling time unverified. The installed CLI selected its Eco driver automatically.

The [later comparison](../browser-integration/README.md) verifies the exact filter, rechecks all five pages before the RSS sample and records two storage markers at page load. Compare tools within a single run because the checks and system load differ.

## How much did the timings change?

The primary run used four blocks. A block exercises each variant in the same order with a fresh session, one warmup and three recorded observations per variant. B2 creates a new browser or Hand for each cold sample. B4 reuses a loaded browser within the block. The table above pools the twelve measured observations for each variant. Only these two suites use repeated timing.

Two earlier runs each measured seven observations after one warmup in a single block. The medians below are milliseconds. Cold-start order changed across runs, including between Sahasra and Playwright. The other work on this machine and fixed tool order limit how far these differences generalize.

| Tool | Cold A | Cold B | Cold primary | Warm A | Warm B | Warm primary |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| Sahasra Full | 1169.2 | 2008.1 | 1014.4 | 21.9 | 17.2 | 19.5 |
| Playwright MCP | 1650.0 | 1257.7 | 997.3 | 576.1 | 571.3 | 602.0 |
| DevTools MCP | 1291.0 | 2522.1 | 1402.8 | 496.8 | 500.8 | 497.6 |
| agent-browser | 3546.2 | 3156.3 | 3021.8 | 39.1 | 103.6 | 70.5 |

The host has ten logical cores, 24 GiB of memory and Darwin 27.0.0. Local Rust builds were paused during measurement. Other applications remained active. Load average includes the benchmark processes themselves. The [timing and load records](run-conditions.json) contain the two earlier sets of timing samples plus host load sampled about every ten seconds for each run.

| Run | Runner commit | Seconds | Median 1-minute load | Load range |
| --- | --- | ---: | ---: | ---: |
| single-block A | `2330349c0d00` | 247.0 | 16.18 | 11.68–21.32 |
| single-block B | `eb44c78fa03e` | 259.7 | 19.60 | 12.84–23.46 |
| four blocks | `0946767fcf53` | 438.6 | 20.30 | 15.86–36.92 |
| live daemon gates | `eb44c78fa03e` | 85.5 | 18.39 | 14.94–21.51 |

## Live daemon checks

The [live gate report](live-gates.md) and [JSON](live-gates.json) record 29 passing checks, 6 skipped checks and no failed checks in eight groups. A passing group can contain skipped checks.

- The hibernation test recovered cookies, URL and localStorage in every measured cycle. Full resume p95 was 1907.89 ms. These checks exercise a live daemon. They do not establish restart or full-profile recovery.
- A takeover frame arrived in 86.2 ms at p95. That timing ends at the WebSocket client, before rendering a native window.
- OOM event counts, native Desk CPU, DNS queries, WebRTC candidates and strict cache isolation had no suitable measurements. These results cannot establish OS-level isolation.
- The release reports whole milliseconds. The local hybrid dispatch median rounded down to zero, so no dispatch ratio was calculated. Client time through the observed sandbox handoff including polling was 1026.28 ms for hybrid and 865.99 ms for browser at p50. No real orders were placed.

## Repeat locally

The [comparison setup](../../head-to-head/README.md) lists executable overrides and tokenizer setup. The tools ran from installed binaries with Bun 1.3.11 and the same Google Chrome 159.0.8154.58 executable, disposable profiles and a measured 1280 × 713 CSS viewport. Use a clean environment without a custom agent-browser config. Set `SAHASRA_BIN` and `SAHASRAD_BIN` to the release binaries and `SAHASRA_CHROMIUM_BIN` to Chrome. Run each command separately from the repository root.

```sh
bun run benchmarks/head-to-head/runner.ts --warmup 1 --rounds 3 --blocks 4 --tokenizer o200k_base --output benchmarks/results/local/head-to-head
bun run benchmarks/run-local.ts --gate all --warmup 1 --rounds 7 --format both --output benchmarks/results/local/live-gates
```

See the [live gate methodology](../../README.md) for per-gate definitions. The gate suite uses its own lightweight token estimator. Its compression percentages and the head-to-head exact text counts measure different things.
