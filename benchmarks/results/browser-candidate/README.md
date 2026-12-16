# Browser candidate on Apple M5

The candidate passed all 14 targeted action cases, including replacement of prefilled text, rejection of covered controls and selection of the enabled duplicate option. The installed 1.3.4 passed 3. The candidate also reached the first readable snapshot sooner in all six paired comparisons with that installation. Warm interactions and memory showed mixed results.

These are local engineering measurements from 16–17 December 2026 in Shanghai. The Mac had an Apple M5, 10 cores, 24 GiB of memory, macOS 27.0.1, Chrome 159.0.8154.59 and Bun 1.3.11. All browser viewports measured 1280 × 713 CSS pixels. Tests used loopback pages and local tools. They exclude LLM inference, external sites and real payments. The cases target known bugs and cannot predict general task completion rates.

The [installed build](https://github.com/EazyLee30/sahasra/releases/tag/v1.3.4) and candidate both report `1.3.4`. The candidate CLI and daemon came from [`6035b31`](https://github.com/EazyLee30/sahasra/commit/6035b31efb2780740bd08c29f8df7feb5383220b). The four-tool runs used [`9e2b715`](https://github.com/EazyLee30/sahasra/commit/9e2b715b6e3c7485cf0fdf3d8c35ef2324a78778). Each result's Git SHA identifies the runner. [Run conditions](conditions.json) record the product commit, executable checksums, arguments, wall time, one-minute host load and system swap activity. Logs use UTC. Run `python3 verify.py` from this directory to check the archived measurements offline.

## Four tools on the same fixtures

| Tool | Page cases | Cold P50 / P95 (ms) | Warm P50 / P95 (ms) | Docs (tokens) | RSS at 1 → 5 sessions (MiB) |
| --- | ---: | ---: | ---: | ---: | ---: |
| Sahasra Full [`6035b31`](https://github.com/EazyLee30/sahasra/commit/6035b31efb2780740bd08c29f8df7feb5383220b) | 14/14 | 709.5 / 1182.0 | 37.5 / 57.0 | 1,954 | 485.7 → 909.2 |
| Playwright MCP 0.0.87 | 13/14 | 1109.0 / 1758.8 | 584.6 / 614.9 | 2,694 | 735.3 → 1607.7 |
| Chrome DevTools MCP 1.16.0 | 7/14 | 1342.0 / 2214.8 | 495.5 / 540.1 | 2,318 | 691.3 → 1140.0 |
| agent-browser 0.45.0 | 12/14 | 2682.2 / 3565.1 | 64.1 / 77.3 | 2,342 | 1045.4 → 4861.1 |

[Basic actions](matrix-actions.json) and [target selection](matrix-targets.json) contain 56 observed effects. The competitors' 42 verdicts matched the [earlier four-tool runs](../browser-integration/README.md). The candidate also passed both [basic](actions-cast.json) and [targeting](targets-cast.json) checks separately. A blocked action earned credit only for a matching error with no stray event or edit. Six DevTools actions were rejected and a covered hover reached the overlay. Playwright rejected the duplicate value. agent-browser selected an item in a disabled option group and omitted the input event on the enabled duplicate. See the [case definitions](../../head-to-head/outcomes.md) for adapter mappings.

[Full B1–B5 measurements](comparison-cast.json) include all timed samples. Each timed row used three blocks with one warmup and five measurements per block. Tools ran sequentially in a fixed order. The one-minute load ranged from 6.75 to 39.79. The OS file cache could be warm.

- Cold time covers a fresh tool session, browser startup, navigation and the first readable docs snapshot. The Sahasra row includes daemon and MCP startup. Playwright can return the snapshot with navigation. The separate PNG row includes startup through capture.
- Warm time covers filtering eight rows to four with `eco`, clicking once and observing the effect. Sahasra used one batch. Its two- and three-call medians were 32.3 and 33.4 ms. Playwright and DevTools used two calls, agent-browser three CLI invocations. Default waiting behavior and reply sizes differ.
- Docs counts use a single text-bearing representation per tool with `o200k_base`. Their content differs. B1 counted 3,478 tokens for the full Sahasra tool array, 1,403 for core, 4,717 for Playwright and 8,089 for DevTools. agent-browser used the CLI.
- RSS is a single recursive process-tree sample at each point. Shared memory can be counted more than once. The tools used five Hands on one Chromium host, five tabs, five pages and five session processes respectively. Each roster was verified before measurement. Cookie and localStorage observations describe page load only. After hibernating the five Full Hands, the remaining processes used 33.7 MiB.

## Candidate versus installed 1.3.4

[Six pairs](release-pairs.json) alternated which version ran first. Each run measured five cold starts and five repetitions of each interaction after one warmup, then checked memory. Each row below compares the same workflow across both builds. Timing rows use the median across 30 samples per build. Memory rows use six observations. The last column compares the two medians within each adjacent pair, then counts how often the candidate was lower.

| Metric | Installed | Candidate | Pairs lower |
| --- | ---: | ---: | ---: |
| Cold through first snapshot (ms) | 1211.50 | 926.70 | 6/6 |
| Warm, one call (ms) | 40.90 | 35.80 | 2/6 |
| Warm, two calls (ms) | 33.40 | 42.45 | 2/6 |
| Warm, three calls (ms) | 39.55 | 44.95 | 2/6 |
| One Hand (MiB) | 542.05 | 550.15 | 3/6 |
| Five Hands (MiB) | 971.80 | 980.70 | 4/6 |
| After hibernation (MiB) | 36.15 | 36.85 | 1/6 |

Within pairs, median candidate minus installed time was −208.30 ms for cold start and +7.85 ms for a single warm batch. These statistics summarize paired differences. The two large warm improvements came in the first two pairs. Five-Hand RSS ranges overlapped at 955.6–1053.7 MiB for the installed version and 895.6–1049.3 MiB for the candidate. The installed version cannot verify automatic Eco selection, so the paired table uses Full Chromium throughout.

In the original second pair, the installed build timed out on `hand_snapshot` after 30 seconds during B5. Its earlier suite timings did not survive. [The interrupted pair](interrupted.json) keeps the completed candidate run, the failure and both sets of conditions. Both sides were rerun in the original order as `03b` and `04b`. Only complete pairs enter the table. The runner has since gained [incomplete-run diagnostics](../../head-to-head/README.md#interrupted-comparisons). The same pre-change runner produced every sample in this table.

## Separating the earlier changes

[Interaction pairs](interaction-pairs.json) alternated [`ad6efba`](https://github.com/EazyLee30/sahasra/commit/ad6efba63716da43ceeb6fb125bfba5ae7fa17b2) and [`1546540`](https://github.com/EazyLee30/sahasra/commit/154654061bafc0aab68848baa1be732600c437f5) in 12 pairs. After the change to read final page metadata once per batch, the one-call median across 60 samples per build moved from 44.2 to 38.7 ms. The candidate had a lower median in eight pairs, but P95 rose from 76.02 to 94.95 ms.

[Startup pairs](startup-pairs.json) compared [`1546540`](https://github.com/EazyLee30/sahasra/commit/154654061bafc0aab68848baa1be732600c437f5) and [`4cd70d5`](https://github.com/EazyLee30/sahasra/commit/4cd70d565be83bbe239373395fadbd60cb3f0a05) after removing the unused startup window. Each run measured five starts against an already running daemon. The later build reached CDP readiness sooner in four of six pairs and the first snapshot sooner in three. It missed the 1,500 ms readiness P95 limit in four runs. The [earlier build](ready-final-77.json) and [later build](ready-final-78.json) also missed the limit over 20 starts, at 2316.50 and 1570.82 ms. Other work was running on this Mac. These trials do not establish a consistent speedup from removing that window.

The intermediate build also has a [four-tool comparison](comparison-boot.json), [nine action checks](actions-boot.json), [five target checks](targets-boot.json) and [live gate results](live-gates-boot.json). In the archive, `pool`, `latency`, `boot` and `screencast` identify the successive builds in #76, #77, #78 and #81.

## Live checks

The [seven-round run](live-gates-cast.json) passed 30 checks in eight groups and skipped five. OS out-of-memory kills, total native Desk CPU during six previews, DNS, WebRTC and cross-context cache behavior remain unmeasured. A separate [21-start check](ready-cast-21.json) measured readiness P50 / P95 at 763.02 / 885.68 ms and first snapshot at 884.79 / 1024.12 ms, with a running daemon. This result met both P95 targets. Retain the earlier misses when assessing the startup budget.

- Chromium read back the URL, cookie and localStorage markers in all seven resume rounds. Full resume through snapshot had P95 1211.04 ms.
- Six sockets delivered matching frames. Takeover to the first nonempty WebSocket frame had P95 89.78 ms before display. The focus sample covered 14 frames in 501.53 ms. Input request P95 was 13.41 ms. Neither latency includes the time until a user sees the result.
- Each hybrid schedule reached simulated human handoff. Median daemon dispatch was 0.664 ms for hybrid and 14.53 ms for browser mode. Median client wait through handoff was 1047.06 and 828.85 ms respectively. Faster dispatch did not shorten the observed wait.

## Reproduction

Use the [local runner setup](../../head-to-head/README.md#run) and [browser verification instructions](../../../docs/browser-verification.md). Build both optimized binaries from the product revision, then run the measurements from a clean runner checkout. Set `RUNNER_CHECKOUT` to the absolute path of that checkout. The example uses the default Cargo target directory on Apple Silicon. Point the Chrome and competitor environment variables at the recorded versions. Write outside the checkout so Git continues to report a clean runner.

```sh
# Product checkout
cargo build --locked --release --target aarch64-apple-darwin --bin sahasrad --bin sahasra
export SAHASRA_BIN="$PWD/target/aarch64-apple-darwin/release/sahasra"
export SAHASRAD_BIN="$PWD/target/aarch64-apple-darwin/release/sahasrad"

# Runner checkout
cd "$RUNNER_CHECKOUT"
out=$(mktemp -d)
bun run benchmarks/head-to-head/outcomes.ts --output "$out/actions.json"
bun run benchmarks/head-to-head/outcomes.ts --targeting --output "$out/targets.json"
bun run benchmarks/head-to-head/runner.ts --warmup 1 --rounds 5 --blocks 3 \
  --tokenizer o200k_base --output "$out/compare"
bun run benchmarks/run-local.ts --gate all --warmup 1 --rounds 7 --format both --output "$out/live"
bun run benchmarks/run-local.ts --gate BG-01 --warmup 1 --rounds 21 --format both --output "$out/ready"
```

For the six installed-versus-candidate pairs, select the two binaries for each run in the order recorded in [release-pairs.json](release-pairs.json). Set `run` to the corresponding run label to give each invocation a fresh output prefix.

```sh
env PLAYWRIGHT_MCP_BIN= CHROME_DEVTOOLS_MCP_BIN= AGENT_BROWSER_BIN= CUA_DRIVER_BIN= \
  bun run benchmarks/head-to-head/runner.ts --suites B2,B4,B5 --warmup 1 --rounds 5 \
  --blocks 1 --tokenizer o200k_base --output "$out/$run"
```

Each pair file stores run labels and the original parsed reports. The condition map uses those labels as keys. Its `RESULT` placeholder stands for each run's output prefix. The earlier experiments use [`477f2a8`](https://github.com/EazyLee30/sahasra/commit/477f2a8b59d254cf42742717ac7d659676e6aa4f). Their head-to-head measurement code is identical to the code in [`9e2b715`](https://github.com/EazyLee30/sahasra/commit/9e2b715b6e3c7485cf0fdf3d8c35ef2324a78778). The later live gate runner distinguishes frame delivery from native rendering.
