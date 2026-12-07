# Sahasra Head-to-Head Browser Automation Benchmark (`v1.3.2`)

> [!IMPORTANT]
> **§4.1 Iron Rule Compliance**: All numbers below were measured live on the recorded host hardware against real local binaries and a deterministic offline fixture server (127.0.0.1:0). Results apply strictly to this hardware, OS, browser, and contender version snapshot.

## Test Environment & Reproducibility Stamp

| Field | Recorded Value |
| :--- | :--- |
| **Timestamp (UTC)** | `2026-12-07T14:15:42.087Z` |
| **Git SHA** | `c02474486132` (dirty working tree) |
| **Host OS & Arch** | `darwin arm64 (27.0.0)` |
| **CPU / RAM** | Apple M5 (10 logical cores) · 24 GiB RAM |
| **Runtime / Viewport** | Bun `1.3.11` · `1280x720` headless Chrome |
| **Warmup / Measured Rounds** | 1 warmup + 3 measured rounds |
| **Token Estimator** | `approx-bpe-4char-offline (deterministic offline approximation of tiktoken o200k_base)` |
| **Fixture Origin** | Deterministic offline `Bun.serve` on `127.0.0.1:0` (zero external network jitter) |

### Measured Contender Binary Versions (Direct Local Binaries — Zero `npx` Overhead)

| Contender | Detected Version |
| :--- | :--- |
| `chrome` | `Google Chrome 158.0.8127.108` |
| `sahasra` | `sahasra 1.3.2` |
| `sahasrad` | `sahasrad 1.3.2` |
| `playwrightMcp` | `Version 0.0.86` |
| `chromeDevtoolsMcp` | `1.15.0` |
| `agentBrowser` | `agent-browser 0.45.0` |
| `cuaDriver` | `cua-driver 0.70.0` |

## B1 — MCP Tool-Schema Context Tax (`tools/list`)

Measures the fixed prompt-context footprint injected into every LLM turn before the agent opens a single page.

| Contender | Transport | Tools | Schema Bytes | Est. Tokens | Init + List (ms) | Notes |
| :--- | :--- | ---: | ---: | ---: | ---: | :--- |
| Sahasra MCP (`sahasra mcp`) | MCP stdio | 24 | 23,493 | 8,013 | 6.6 | 24 tools incl. ToolAnnotations (4 boolean hints on every tool) |
| Playwright MCP (`@playwright/mcp`) | MCP stdio | 25 | 21,199 | 7,059 | 144.6 | Default browser capability toolset (no --caps vision/pdf/devtools) |
| Chrome DevTools MCP (`chrome-devtools-mcp`) | MCP stdio | 33 | 33,210 | 10,985 | 119.5 | Default DevTools + Lighthouse + network/console/a11y toolset |
| Vercel `agent-browser` | CLI (no MCP server) | 0 | 0 | 0 | 0.0 | CLI-first: 0 persistent MCP tool-schema tokens (invoked via shell tool) |
| CUA Driver (`cua-driver mcp`) | MCP stdio | 63 | 205,858 | 69,619 | 35.3 | Full native desktop + browser CUA MCP toolset |

## B2 — Cold Start + First Readable Snapshot Latency (`/docs`)

Wall-clock latency from cold start to first readable page representation containing verified `/docs` content (`1280×720`). Both Sahasra warm-daemon (normal usage) and cold-daemon (worst-case from zero processes) are shown for fairness.

| Contender | Measured Scope | P50 (ms) | P95 (ms) | Mean (ms) | Min–Max (ms) | Notes |
| :--- | :--- | ---: | ---: | ---: | ---: | :--- |
| Sahasra `eco` (pure-Rust HTTP/AXTree) | Warm daemon -> cold Eco Hand + /docs snapshot | 1.8 | 2.1 | 1.9 | 1.7–2.1 | Zero Chromium subprocess; deterministic HTML->AXTree extraction (static/SSR pages) |
| Sahasra `full` (warm daemon -> cold Chromium) | Warm daemon -> cold Chromium Hand + /docs snapshot | 537.6 | 552.3 | 542.2 | 535.0–553.9 | Standard daemonized Sahasra workflow; spawns fresh headless Chrome per Hand |
| Sahasra `full` (cold daemon + MCP + Chrome) | Cold sahasrad + MCP init + cold Chrome + /docs snapshot | 1058.9 | 1085.5 | 1055.6 | 1019.4–1088.4 | Worst-case cold boot from zero running processes (apples-to-apples with cold MCP server) |
| Playwright MCP (`@playwright/mcp`) | Cold MCP + Chrome -> navigate + browser_snapshot | 825.7 | 955.7 | 870.0 | 814.3–970.1 | Uses cached local binary directly (no npx download/resolution overhead) |
| Chrome DevTools MCP (`chrome-devtools-mcp`) | Cold MCP + Chrome -> new_page + take_snapshot | 896.5 | 910.4 | 899.6 | 890.4–911.9 | Uses cached local binary directly (no npx startup overhead) |
| Vercel `agent-browser` | Cold session + Chrome -> open + snapshot -c | 3175.9 | 3566.2 | 3258.7 | 2990.5–3609.6 | Native Rust CLI + headless Chrome daemon spawned on first open |
| CUA / Vision Screenshot Baseline (1280×720 PNG) | Cold Chrome -> new_page + take_screenshot (PNG) | 930.2 | 936.5 | 926.3 | 911.5–937.2 | Measures real browser PNG capture only; excludes vision-model inference latency |

## B3 — Snapshot Payload & Token Efficiency Across 4 Offline Fixtures

Measured across `/docs` (static docs), `/spa` (interactive fleet console), `/checkout` (multi-step form), `/stress` (high-DOM catalog), plus the post-interaction state update on `/spa` (after filtering `"eco"` and clicking `Increment Counter`).

| Contender | Mode | `/docs` tok (bytes) | `/spa` tok (bytes) | `/checkout` tok (bytes) | `/stress` tok (bytes) | Post-Action `/spa` tok (`Live events: 1`?) |
| :--- | :--- | ---: | ---: | ---: | ---: | ---: |
| Sahasra `full` (compact text / CLI & `hand_navigate`) | Interactive AXTree (`snapshot.text`) | 414 (1,122 B) | 719 (1,795 B) | 316 (887 B) | 848 (2,356 B) | 255 (597 B) · NO |
| Sahasra `full` (`include_text=true`) | Interactive + visible text (`snapshot.text`) | 2,452 (7,292 B) | 896 (2,287 B) | 787 (2,179 B) | 963 (2,678 B) | 345 (818 B) · YES |
| Sahasra `full` (raw MCP `hand_snapshot` JSON) | Full MCP wire text (`nodes[]` + `text`) | 1,677 (5,067 B) | 3,348 (10,012 B) | 1,244 (3,772 B) | 3,357 (10,232 B) | 791 (2,052 B) · YES |
| Sahasra `eco` (pure-Rust compact text) | Static HTML -> AXTree (`snapshot.text`) | 428 (1,158 B) | 746 (1,800 B) | 343 (950 B) | 896 (2,512 B) | N/A |
| Playwright MCP (`@playwright/mcp`) | Full ARIA YAML (`browser_snapshot`) | 3,203 (11,089 B) | 1,958 (6,199 B) | 1,267 (4,128 B) | 2,102 (6,497 B) | 1,283 (4,062 B) · YES |
| Chrome DevTools MCP (`chrome-devtools-mcp`) | Full a11y tree (`take_snapshot`) | 2,789 (8,078 B) | 1,264 (3,145 B) | 1,061 (2,887 B) | 1,336 (3,734 B) | 909 (2,333 B) · YES |
| CUA / Vision Screenshot (`1280×720` PNG) | Real PNG bytes + vision tile tokens (Claude=1229 / GPT-4o=1105) | 1,229 (205,236 B) | 1,229 (150,438 B) | 1,229 (143,706 B) | 1,229 (128,130 B) | 1,229 (116,256 B) · YES |
| Vercel `agent-browser` (`snapshot -i -c`) | Interactive compact AXTree | 895 (2,349 B) | 1,349 (3,280 B) | 400 (1,118 B) | 992 (2,773 B) | N/A |
| Vercel `agent-browser` (`snapshot -c` + `--delta`) | Text-preserving compact + `--delta` | 2,826 (9,624 B) | 1,854 (5,800 B) | 998 (3,025 B) | 1,527 (4,448 B) | 1,193 (3,729 B) · YES |

> [!NOTE]
> For **CUA / Vision Screenshot**, real captured 1280×720 PNG sizes are shown in bytes alongside deterministic vision-tile token cost (Claude `ceil(1280×720/750) = 1229` tokens/frame; GPT-4o high-detail `1105` tokens/frame). Also note the honest finding for **Sahasra MCP `hand_snapshot`**: its raw JSON wire payload currently returns both `nodes[]` and `text`, whereas CLI `hand snapshot`, MCP `hand_navigate(return_snapshot=true)`, and MCP `hand_batch(return_diff=true)` emit only the compact `text` representation.

## B4 — Multi-Step Interaction E2E Latency (`/spa`)

Measures warm-page interaction latency for a 2-step user workflow (`fill "Filter hands" = "eco"` -> `click "Increment Counter"` -> observe updated state) with real DOM verification that `Live events: 0` mutated to `Live events: 1`.

| Contender | Flow | RTTs | Verified `Live events: 1` | P50 (ms) | P95 (ms) | Mean (ms) | Notes |
| :--- | :--- | ---: | :---: | ---: | ---: | ---: | :--- |
| Sahasra `full` (`hand_batch` 1-RTT) | `hand_batch([fill, click], return_diff=true)` | 1 | PASS | 17.7 | 20.1 | 18.5 | Single MCP round-trip returning compact interactive diff (DOM `Live events: 1` post-verified) |
| Sahasra `full` (2-RTT batch + text diff) | `hand_batch([fill, click]) + hand_snapshot(diff, include_text)` | 2 | PASS | 20.9 | 21.0 | 19.9 | Verifies `Live events: 1` directly inside the timed snapshot diff response |
| Sahasra `full` (3-RTT step-by-step) | `hand_act(fill) + hand_act(click) + hand_snapshot(diff, include_text)` | 3 | PASS | 20.0 | 22.3 | 20.3 | Unbatched sequential MCP calls for apples-to-apples multi-RTT comparison |
| Playwright MCP (`@playwright/mcp`) | `browser_type + browser_click (auto snapshot)` | 2 | PASS | 565.3 | 571.1 | 564.2 | Default Playwright settle wait (--timeout-settle=500ms default) plus snapshot capture |
| Chrome DevTools MCP (`chrome-devtools-mcp`) | `fill + click(includeSnapshot=true)` | 2 | PASS | 495.5 | 499.9 | 496.8 | Returns inline full a11y snapshot directly from click tool |
| Vercel `agent-browser` | `CLI fill + CLI click + CLI snapshot -c --delta` | 3 | PASS | 39.0 | 42.4 | 34.9 | Includes 3 native CLI process spawns communicating with the warm session daemon |

## B5 — Real OS Process-Tree RSS Memory (1 vs 5 Concurrent Sessions + Hibernation)

Measured via recursive `ps -axo pid,ppid,rss,command` summing daemon/server + browser + GPU + network + renderer helper processes in MiB.

| Contender | 1 Session RSS (procs) | 5 Concurrent Sessions RSS (procs) | Post-Hibernate 5 RSS (procs) | Reclaimed | Notes |
| :--- | ---: | ---: | ---: | ---: | :--- |
| Sahasra `full` (Enclave-pooled Chrome + isolated contexts) | 717.9 MiB (8) | 1674.5 MiB (16) | 27.6 MiB (1) | 98.4% | Pools one Chromium host per Enclave with isolated `Target.createBrowserContext` per Hand; `hand_hibernate` tears down Chromium when idle, preserving session state on disk |
| Sahasra `eco` (pure-Rust in-daemon HTTP/AXTree) | 19.4 MiB (1) | 20.9 MiB (1) | 21.0 MiB (1) | -0.5% | Zero Chromium processes; entire daemon + 5 Eco Hands stay in a single Rust process (static/SSR pages) |
| Playwright MCP (`@playwright/mcp`, 5 isolated contexts) | 836.8 MiB (8) | 1834.9 MiB (16) | N/A | N/A | Shares one Chromium browser process across 5 isolated browser contexts (no session hibernation primitive) |
| Chrome DevTools MCP (5 isolated contexts) | 882.9 MiB (9) | 1419.6 MiB (13) | N/A | N/A | Shares one Chromium browser process across 5 isolated contexts (no session hibernation primitive) |
| Vercel `agent-browser` (5 `--session` instances) | 1204.3 MiB (13) | 5259.5 MiB (65) | N/A | N/A | Spawns one independent daemon + Chromium tree per `--session` (no hibernation primitive) |
| CUA Driver (`cua-driver`) | N/A | N/A | N/A | N/A | N/A — drives the single foreground OS desktop; cannot isolate 5 concurrent headless browser sessions on one host display |

## Honest Capability Boundaries (Where Each Tool Excels)

| Capability Dimension | Sahasra `v1.3.2` | Playwright MCP | Chrome DevTools MCP | Vercel `agent-browser` | CUA Driver |
| :--- | :---: | :---: | :---: | :---: | :---: |
| **Pure-Rust zero-Chrome Eco mode (static/SSR)** | Native (`eco`) | No | No | No | No |
| **Enclave-scoped Chromium pooling + proxy/RBAC isolation** | Native | Context-level | Context-level | Per-session Chrome | OS-wide |
| **Session Hibernation -> ~0 Browser RSS** | Native (`hand_hibernate`) | No | No | No | No |
| **Single-RTT Multi-Action Batching + Diff** | Native (`hand_batch`) | No (`browser_run_code` JS) | No | CLI sequential | Script runner |
| **Zero-Restart Human Takeover (CAPTCHA / 2FA)** | Native (`hand_takeover` + Desk) | Manual headed only | Manual headed only | Headed only | Direct OS GUI |
| **Firefox / WebKit Cross-Browser Testing** | Chromium / Eco only | **Native (Best)** | Chromium only | Chromium only | Any desktop app |
| **Deep DevTools (Network / LCP / Heap / Console)** | Basic eval + audit | Console + network | **Native (Best)** | Console + network | No |
| **Zero MCP Schema Context Tax (CLI-first)** | CLI + MCP | MCP / CLI | MCP | **CLI-first (0 MCP tok)** | CLI + MCP |
| **Non-Browser Native OS Desktop Apps** | Optional `DesktopHand` | No | No | No | **Native (Best)** |

## Reproduction

```bash
bun run benchmarks/head-to-head/runner.ts --warmup 1 --rounds 3 --output benchmarks/results/v1.3.2/head-to-head
```

