# Sahasra Head-to-Head Browser Automation Benchmark (`sahasra 1.3.4` @ `b5ce5b45ace6`)

> [!IMPORTANT]
> **§4.1 Iron Rule Compliance**: Live local binaries and loopback fixtures. Results apply to the recorded host, versions and command options only. Text counts use tiktoken. Each contender runs sequentially. No LLM or desktop interaction was timed.

## Test Environment & Reproducibility Stamp

| Field | Recorded Value |
| :--- | :--- |
| **Timestamp (UTC)** | `2026-12-12T12:12:45.902Z` |
| **Git SHA** | `b5ce5b45ace6` |
| **Host OS & Arch** | `darwin arm64 (27.0.0)` |
| **CPU / RAM** | Apple M5 (10 logical cores) · 24 GiB RAM |
| **Runtime / Viewport** | Bun `1.3.11` · `1280x713` headless Chrome |
| **B2/B4 warmup / measured rounds** | 4 × (1 warmup + 3 measured), 12 samples per row |
| **Text tokenizer** | `tiktoken / o200k_base (encode_ordinary)` |
| **Fixture Origin** | Deterministic offline `Bun.serve` on `127.0.0.1:0` (zero external network jitter) |

### Measured Contender Binary Versions (Direct Local Binaries — Zero `npx` Overhead)

| Contender | Detected Version |
| :--- | :--- |
| `chrome` | `Google Chrome 159.0.8154.58` |
| `sahasra` | `sahasra 1.3.4` |
| `sahasrad` | `sahasrad 1.3.4` |
| `playwrightMcp` | `Version 0.0.87` |
| `chromeDevtoolsMcp` | `1.16.0` |
| `agentBrowser` | `agent-browser 0.45.0` |
| `cuaDriver` | `cua-driver 0.70.0` |

## B1 — MCP Tool-Schema Context Tax (`tools/list`)

Single initialization and tools/list call per profile. Token counts apply to serialized tool definitions. Clients decide which tools to include in context.

| Contender | Transport | Tools | Schema Bytes | Tokens | Init + List (ms) | Notes |
| :--- | :--- | ---: | ---: | ---: | ---: | :--- |
| Sahasra MCP (`sahasra mcp`, default full) | MCP stdio | 25 | 13,960 | 3,475 | 62.8 | Full toolset (25 tools incl. 4-hint ToolAnnotations) |
| Sahasra MCP (`sahasra mcp --profile core`) | MCP stdio | 11 | 5,608 | 1,400 | 29.6 | Core browser-Hand toolset (11 tools incl. 4-hint ToolAnnotations) |
| Playwright MCP (`@playwright/mcp`) | MCP stdio | 25 | 21,838 | 4,717 | 4144.0 | Default browser capability toolset (no --caps vision/pdf/devtools) |
| Chrome DevTools MCP (`chrome-devtools-mcp`) | MCP stdio | 37 | 36,604 | 8,089 | 753.5 | Default DevTools + Lighthouse + network/console/a11y toolset |
| Vercel `agent-browser` | CLI | N/A | N/A | N/A | N/A | CLI mode has no comparable tools/list response. Shell prompt costs are outside this measurement. |
| CUA Driver (`cua-driver mcp`) | MCP stdio | 63 | 205,858 | 47,163 | 127.8 | Full native desktop + browser CUA MCP toolset |

## B2 — Cold Start + First Readable Snapshot Latency (`/docs`)

Fresh process or Hand to first readable `/docs` snapshot. The PNG row times capture only. Boot may benefit from warm OS caches.

| Contender | Measured Scope | P50 (ms) | P95 (ms) | Mean (ms) | Min–Max (ms) | Notes |
| :--- | :--- | ---: | ---: | ---: | ---: | :--- |
| Sahasra `eco` (pure-Rust HTTP/AXTree) | Warm daemon -> cold Eco Hand + /docs snapshot | 4.7 | 11.1 | 6.4 | 3.7–11.7 | Zero Chromium subprocess; deterministic HTML->AXTree extraction (static/SSR pages) |
| Sahasra `full` (warm daemon -> cold Chromium) | Warm daemon -> cold Chromium Hand + /docs snapshot | 783.0 | 1936.6 | 992.2 | 613.0–2323.6 | Standard daemonized Sahasra workflow; spawns fresh headless Chrome per cold pool |
| Sahasra `full` (cold daemon + MCP + Chrome) | Cold sahasrad + MCP init + cold Chrome + /docs snapshot | 1014.4 | 1196.5 | 967.6 | 608.7–1281.8 | Worst-case cold boot from zero running processes (timer stops at first snapshot, before teardown) |
| Playwright MCP (`@playwright/mcp`) | Cold MCP + Chrome -> navigate (snapshot requested only if missing) | 997.3 | 1587.4 | 1150.8 | 850.6–1629.1 | Uses cached local binary directly (timer stops at first snapshot, before teardown) |
| Chrome DevTools MCP (`chrome-devtools-mcp`) | Cold MCP + Chrome -> new_page + take_snapshot | 1402.8 | 1823.8 | 1444.2 | 1112.6–1874.8 | Uses cached local binary directly (timer stops at first snapshot, before teardown) |
| Vercel `agent-browser` | Cold session + Chrome -> open + snapshot -c | 3021.8 | 4315.4 | 3176.8 | 2255.3–4495.1 | Native Rust CLI + headless Chrome daemon spawned on first open (timer stops before close) |
| Chrome DevTools MCP (PNG capture) | Cold Chrome -> new_page + take_screenshot (PNG) | 1642.0 | 2081.1 | 1622.8 | 1153.1–2081.2 | Measures real browser PNG capture only; excludes vision-model inference latency and teardown |

## B3 — Snapshot Payload & Token Efficiency Across 4 Offline Fixtures

Measured across `/docs` (static docs), `/spa` (interactive fleet console), `/checkout` (multi-step form), `/stress` (high-DOM catalog), plus the post-interaction state update on `/spa` (after filtering `"eco"` and clicking `Increment Counter`).

| Contender | Mode | `/docs` tok (bytes) | `/spa` tok (bytes) | `/checkout` tok (bytes) | `/stress` tok (bytes) | Post-Action `/spa` tok (`Live events: 1`?) |
| :--- | :--- | ---: | ---: | ---: | ---: | ---: |
| Sahasra `full` (compact text / CLI & `hand_navigate`) | Interactive AXTree (`snapshot`) | 346 (1,122 B) | 664 (1,795 B) | 282 (887 B) | 720 (2,356 B) | 252 (597 B) · NO |
| Sahasra `full` (`include_text=true`) | Interactive + visible text (`snapshot`) | 1,954 (7,292 B) | 826 (2,287 B) | 675 (2,179 B) | 813 (2,678 B) | 338 (818 B) · YES |
| Sahasra `full` (raw MCP `hand_snapshot` wire JSON) | Compact MCP wire JSON (default `include_nodes=false`) | 422 (1,361 B) | 778 (2,109 B) | 356 (1,127 B) | 826 (2,699 B) | 391 (979 B) · YES |
| Sahasra `eco` (pure-Rust compact text) | Static HTML -> AXTree (`snapshot.text`) | 356 (1,158 B) | 691 (1,800 B) | 303 (950 B) | 768 (2,512 B) | N/A |
| Playwright MCP (`@playwright/mcp`) | Full ARIA YAML (`browser_snapshot`) | 2,694 (11,086 B) | 2,054 (6,202 B) | 1,245 (4,110 B) | 1,985 (6,500 B) | 1,339 (4,062 B) · YES |
| Chrome DevTools MCP (`chrome-devtools-mcp`) | Full a11y tree (`take_snapshot`) | 2,318 (8,078 B) | 1,182 (3,145 B) | 933 (2,887 B) | 1,165 (3,734 B) | 843 (2,333 B) · YES |
| Chrome DevTools MCP (PNG capture) | PNG bytes only (no model inference) | N/A (204,482 B) | N/A (150,226 B) | N/A (143,492 B) | N/A (127,750 B) | N/A (116,080 B) · N/A |
| Vercel `agent-browser` (`snapshot -i -c`) | Interactive compact AXTree | 748 (2,349 B) | 1,192 (3,280 B) | 348 (1,118 B) | 865 (2,773 B) | N/A |
| Vercel `agent-browser` (`snapshot -c` + `--delta`) | Text-preserving compact + `--delta` | 2,342 (9,624 B) | 1,737 (5,800 B) | 849 (3,025 B) | 1,323 (4,448 B) | 1,111 (3,729 B) · YES |

> [!NOTE]
> One capture per page and representation. PNG counts are bytes only. Compact snapshots can omit status text. Use include_text to observe non-interactive changes.

## B4 — Multi-Step Interaction E2E Latency (`/spa`)

Measures warm-page interaction latency for a 2-step user workflow (`fill "Filter hands" = "eco"` -> `click "Increment Counter"` -> observe updated state) with both the counter (0 to 1) and visible rows (8 to 4) checked every round.

| Contender | Flow | RTTs | Both changes verified | P50 (ms) | P95 (ms) | Mean (ms) | Notes |
| :--- | :--- | ---: | :---: | ---: | ---: | ---: | :--- |
| Sahasra `full` (`hand_batch` 1-RTT + text diff) | `hand_batch([fill, click], return_diff=true, include_text=true)` | 1 | PASS | 19.5 | 147.9 | 43.7 | Single MCP round-trip verifying `Live events: 1` directly inside the compact diff response |
| Sahasra `full` (2-RTT batch + text diff) | `hand_batch([fill, click]) + hand_snapshot(diff, include_text)` | 2 | PASS | 20.7 | 116.4 | 40.8 | Verifies `Live events: 1` directly inside the timed snapshot diff response |
| Sahasra `full` (3-RTT step-by-step) | `hand_act(fill) + hand_act(click) + hand_snapshot(diff, include_text)` | 3 | PASS | 24.9 | 38.3 | 25.7 | Unbatched sequential MCP calls for apples-to-apples multi-RTT comparison |
| Playwright MCP (`@playwright/mcp`) | `browser_type + browser_click (auto snapshot)` | 2 | PASS | 602.0 | 683.7 | 615.1 | Default Playwright action waits and automatic snapshots |
| Chrome DevTools MCP (`chrome-devtools-mcp`) | `fill + click(includeSnapshot=true)` | 2 | PASS | 497.6 | 539.0 | 508.0 | Returns inline full a11y snapshot directly from click tool |
| Vercel `agent-browser` | `CLI fill + CLI click + CLI snapshot -c --delta` | 3 | PASS | 70.5 | 78.4 | 69.2 | Includes 3 native CLI process spawns communicating with the warm session daemon |

## B5 — Real OS Process-Tree RSS Memory (1 vs 5 Concurrent Sessions + Hibernation)

One sample per configuration, summing RSS of owned MCP servers, daemons and descendants via ps (MiB). Includes shared pages in each process. Contexts, daemons and static HTTP sessions differ in isolation and functionality.

| Contender | 1 Session RSS (procs) | 5 Concurrent Sessions RSS (procs) | Post-Hibernate 5 RSS (procs) | Reclaimed | Notes |
| :--- | ---: | ---: | ---: | ---: | :--- |
| Sahasra `full` (Chromium Hands) | 503.7 MiB (7) | 791.8 MiB (11) | 23.2 MiB (2) | 97.1% | The daemon reported 1 distinct browser PID for five Hands. All were in its process tree. RSS was sampled again after hibernating all five. |
| Sahasra `eco` (pure-Rust in-daemon HTTP/AXTree) | 30.0 MiB (2) | 29.1 MiB (2) | 29.3 MiB (2) | -0.7% | Daemon + MCP client process, static HTML only |
| Playwright MCP (`@playwright/mcp`, 5 isolated contexts) | 700.8 MiB (8) | 1394.1 MiB (16) | N/A | N/A | Shares one Chromium browser process across 5 isolated browser contexts (no hibernation step measured) |
| Chrome DevTools MCP (5 isolated contexts) | 740.2 MiB (8) | 1148.7 MiB (12) | N/A | N/A | Shares one Chromium browser process across 5 isolated contexts (no hibernation step measured) |
| Vercel `agent-browser` (5 `--session` instances) | 994.2 MiB (13) | 4066.3 MiB (65) | N/A | N/A | Spawns one independent daemon + Chromium tree per `--session` (no hibernation step measured) |
| CUA Driver (`cua-driver`) | N/A | N/A | N/A | N/A | Desktop control and peak desktop RSS are outside this browser-only comparison |

## Reproduction

```bash
bun run benchmarks/head-to-head/runner.ts --suites B1,B2,B3,B4,B5 --warmup 1 --rounds 3 --blocks 4 --tokenizer o200k_base --output benchmarks/results/local/head-to-head
```
