# Sahasra `v0.1.0-alpha` Local Benchmark Results (`macos-arm64`)

> [!IMPORTANT]
> **§4.1 Iron Rule Boundary (`docs/04-project-plan-and-roadmap.md`):**
> All numbers in [`live-daemon-macos-arm64.json`](./live-daemon-macos-arm64.json) and [`live-daemon-macos-arm64.md`](./live-daemon-macos-arm64.md) were measured against a real `sahasrad --driver chromium` daemon controlling real headless Google Chrome on the exact host recorded below. Unimplemented Phase 5/6 control-plane APIs and Tauri/NetNS harnesses are left honestly `SKIP` and are never fabricated.
>
> Measurements in [`synthetic-harness-macos-arm64.json`](./synthetic-harness-macos-arm64.json) and [`synthetic-harness-macos-arm64.md`](./synthetic-harness-macos-arm64.md) come from the offline fixture microbenchmark harness (`--mode harness`) and validate deterministic harness/gate logic only — they **MUST NOT** be quoted as real browser engine performance.

---

## 1. Host Hardware, OS, Browser & Toolchain

| Component | Verified Value |
| :--- | :--- |
| **OS** | macOS `27.0.1` (Build `26A434`), Darwin Kernel `27.0.0` (`RELEASE_ARM64_T8142`) |
| **Architecture** | `arm64` |
| **CPU** | Apple M5 (`10` logical cores) |
| **Physical RAM** | `24,576 MiB` (`25,769,803,776` bytes / 24 GiB) |
| **Browser Binary** | `/Applications/Google Chrome.app/Contents/MacOS/Google Chrome` |
| **Browser Version** | `Google Chrome 158.0.8127.88` |
| **Rust Toolchain** | `rustc 1.94.1 (e408947bf 2026-03-25)` / `cargo 1.94.1 (29ea6fb6a 2026-03-24)` (Edition `2024`) |
| **Bun Runtime** | `1.3.11` |
| **`sahasrad` Build Profile** | `--release` (`cargo build --release -p sahasrad`, binary `target/release/sahasrad`) |
| **Git Baseline** | `10ea487f51ef` (`feat/real-chromium-cdp-e2e` forked from `v0.1.0-alpha`) |
| **Benchmark Config** | `--gate all --warmup 1 --rounds 5 --format both` |

---

## 2. Artifacts in This Directory

| File | Mode | Purpose |
| :--- | :--- | :--- |
| [`live-daemon-macos-arm64.json`](./live-daemon-macos-arm64.json) | `live-daemon` | Schema v1 machine-readable report against real `sahasrad --driver chromium` + Chrome 158 |
| [`live-daemon-macos-arm64.md`](./live-daemon-macos-arm64.md) | `live-daemon` | Human-readable Markdown report for the live Chromium run |
| [`synthetic-harness-macos-arm64.json`](./synthetic-harness-macos-arm64.json) | `synthetic-harness` | Schema v1 machine-readable offline harness report (`--mode harness`) |
| [`synthetic-harness-macos-arm64.md`](./synthetic-harness-macos-arm64.md) | `synthetic-harness` | Human-readable Markdown report for the offline synthetic harness |

---

## 3. Live Chromium Daemon Summary (`live-daemon-macos-arm64`)

Overall gate summary: **3 PASS / 1 WARN / 1 FAIL / 2 SKIP** (exit code `1` due to honest `BG-02` RSS threshold check).

| Gate | Metric | Measured | Target | Warn | Status | Scope / Notes |
| :--- | :--- | ---: | :---: | :---: | :---: | :--- |
| **`BG-01`** | `chromium_cdp_ready_p95_ms` | **408.60 ms** | `<= 1500 ms` | `<= 1200 ms` | **PASS** | P50 `402.63 ms`, P99 `408.83 ms` (`n=5`, cold `POST /v1/hands` Chrome spawn + `/json/list` page target + CDP connect) |
| **`BG-01`** | `first_snapshot_p95_ms` | **460.68 ms** | `<= 2500 ms` | `<= 2000 ms` | **PASS** | P50 `457.60 ms`, P99 `460.82 ms` (`n=5`, cold launch + `/docs` navigate + first full AXTree snapshot) |
| **`BG-01`** | `eco_speedup_ratio` | — | `>= 3 x` | `>= 3.5 x` | **SKIP** | Phase 5 Eco engine driver not yet wired into `sahasrad` |
| **`BG-02`** | `single_hand_delta_rss_mb` | **677 MiB** | `<= 350 MiB` | `<= 250 MiB` | **FAIL** | Full Chrome process-tree BSD `ps` RSS on `/stress` after snapshot (see §4 RSS methodology) |
| **`BG-02`** | `oom_kills` | **0** | `= 0` | — | **PASS** | Zero OS OOM kills during live probe |
| **`BG-02`** | `governor_*` / `eco_to_full_rss_ratio_pct` | — | — | — | **SKIP** | Multi-hand 24-task RAM Governor surge & Eco RSS ratio require Phase 5/6 suite |
| **`BG-03`** | All 6 metrics | — | — | — | **SKIP** | Phase 5 HTTP hibernate/resume control-plane API not yet exposed on `sahasrad` |
| **`BG-04`** | `axtree_token_reduction_pct` | **97.13%** | `>= 60%` | `>= 65%` | **PASS** | Mean across 4 live Chrome pages vs fixture unpruned AXTree baseline (P50 `96.97%`, P95 `98.99%`) |
| **`BG-04`** | `raw_html_token_reduction_pct` | **86.62%** | `>= 85%` | `>= 88%` | **WARN** | Meets hard target `>= 85%`, crosses `>= 88%` warn threshold (real Chrome retains semantic table cells/headings) |
| **`BG-04`** | `delta_diff_reduction_pct` | **75.78%** | `>= 70%` | `>= 75%` | **PASS** | Mean post-`act` real DOM mutation diff across **4/4** fixture pages (P50 `86.23%`, P95 `93.31%`) |
| **`BG-04`** | `interactive_recall_pct` | **100%** | `>= 98%` | `>= 99%` | **PASS** | **90 / 90** expected interactive controls recalled across all 4 live Chrome snapshots |
| **`BG-05`** | `takeover_ttff_p95_ms` | **0.52 ms** | `<= 400 ms` | `<= 300 ms` | **PASS** | P50 `0.38 ms`, P99 `0.54 ms` (`n=5`, live `POST /v1/hands/{id}/takeover` transition RTT) |
| **`BG-05`** | `input_rtt_p95_ms` | **5.71 ms** | `<= 120 ms` | `<= 80 ms` | **PASS** | P50 `5.52 ms`, P99 `5.72 ms` (`n=5`, live `POST /v1/hands/{id}/resume` RTT with CDP snapshot refresh) |
| **`BG-05`** | `focus_measured_fps` / `grid6_desk_cpu_pct` | — | — | — | **SKIP** | Requires live Tauri Control Deck (`sahasra-desk`) screencast harness |
| **`BG-06`** | All 4 metrics | — | — | — | **SKIP** | Phase 5 cross-engine migration API not yet exposed on `sahasrad` |
| **`BG-07`** | `audit_overhead_p95_ms` | **0.47 ms** | `<= 5 ms` | `<= 3 ms` | **PASS** | P50 `0.43 ms`, P99 `0.47 ms` (`n=5`, live `GET /v1/audit?limit=50` over SQLite WAL, 50 records) |
| **`BG-07`** | Fail-closed / DNS / WebRTC / cache checks (5 metrics) | — | — | — | **SKIP** | Requires Phase 6 `sahasra-net` L1/L2/L3 network/NetNS packet harness |

### Per-Page Live Chrome `BG-04` Breakdown

| Fixture Page | Raw HTML (tok) | Ref AXTree (tok) | Live Chrome Compact (tok / nodes) | Post-`act` Live Diff (tok) | AX Reduction | HTML Reduction | Diff Reduction | Interactive Recall |
| :--- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | :---: |
| `static-docs` (`/docs`) | 4,771 | 18,855 | 771 (49 nodes) | 116 | `-95.91%` | `-83.84%` | `-84.95%` | **16 / 16** |
| `interactive-spa` (`/spa`) | 5,490 | 25,439 | 1,170 (93 nodes) | 745 | `-95.40%` | `-78.69%` | `-36.32%` | **24 / 24** |
| `auth-checkout` (`/checkout`) | 3,151 | 17,851 | 352 (19 nodes) | 44 | `-98.03%` | `-88.83%` | `-87.50%` | **14 / 14** |
| `high-dom-stress` (`/stress`) | 17,446 | 101,569 | 848 (49 nodes) | 48 | `-99.17%` | `-95.14%` | `-94.34%` | **36 / 36** |

> On `interactive-spa`, typing `checkout` into the `"Filter hands"` search box hides 6 of 8 table rows, causing the live delta diff to emit explicit `-` removal lines for those rows/buttons (`745` tokens, `-36.32%`), whereas localized mutations on `/docs`, `/checkout`, and `/stress` reduce tokens by `84.95%`–`94.34%`.

---

## 4. RSS Measurement Methodology & `BG-02` Analysis

`LiveChromiumBackend` (`crates/sahasrad/src/live_backend.rs`) populates `HandSummary.rss_mb` and `HealthResponse.total_rss_mb` by aggregating the **full Chromium process-tree resident set size (RSS)** on Unix via `ps -axo pid=,ppid=,rss=` (summing the root browser PID plus all descendant renderer, GPU, network, and utility subprocesses in KiB with `total_kib.div_ceil(1024)`), with fallback to `sahasra_runtime::SysinfoMemorySampler` when `ps` is unavailable.

**Why `single_hand_delta_rss_mb` measured `677 MiB` (`FAIL` vs `<= 350 MiB`):**
- On macOS, BSD `ps` reports each process's resident set size (`RSS`) without proportional de-duplication of read-only shared libraries. A single headless Google Chrome 158 session spawns a browser process plus 3–5 helper processes (renderer, GPU, network, storage/utility), and BSD `ps` counts the shared ~200 MiB `Google Chrome Framework` Mach-O binary inside each process's RSS.
- The root Chrome process alone accounts for ~200 MiB RSS, while the summed multi-process tree RSS is ~620–680 MiB.
- Per the §4.1 Iron Rule, we report the exact unadjusted `677 MiB` measurement rather than masking or relaxing the `BG-02` threshold. This empirically validates both (a) adding proportional/physical-footprint accounting (Linux `/proc/<pid>/smaps_rollup` PSS and macOS physical footprint) in future governor work and (b) Sahasra's Phase 5 Eco lightweight engine roadmap for high-density Hand fleets.

---

## 5. Synthetic Harness Baseline Summary (`synthetic-harness-macos-arm64`)

Run solely to verify offline harness determinism, fixture integrity, and gate evaluator logic (**NOT** real browser engine numbers):

- **Status**: `7/7 PASS` (`0 WARN`, `0 FAIL`, `0 SKIP`)
- `BG-04` offline fixture ratios: AXTree `-98.81%`, Raw HTML `-94.18%`, Delta Diff `-82.09%`, Interactive Recall `100%` (`90/90`).

---

## 6. Exact Reproduction Commands

### A. Live Chromium Daemon Benchmark (`live-daemon-macos-arm64`)

```bash
# 1. Build optimized release sahasrad
cargo build --release -p sahasrad

# 2. Launch isolated sahasrad --driver chromium on a temporary UDS socket
TMP_HOME=$(mktemp -d /tmp/sahasra-bench-live.XXXXXX)
SOCK="$TMP_HOME/sahasrad.sock"
SAHASRA_HOME="$TMP_HOME" ./target/release/sahasrad \
  --driver chromium \
  --socket "$SOCK" &
DAEMON_PID=$!

# 3. Wait for /v1/health readiness
until curl -sS --unix-socket "$SOCK" http://localhost/v1/health | grep -q '"status":"ok"'; do
  sleep 0.1
done

# 4. Run BG-01..BG-07 live-daemon benchmark (warmup=1, rounds=5)
bun run benchmarks/runner.ts \
  --mode daemon \
  --socket "$SOCK" \
  --gate all \
  --warmup 1 \
  --rounds 5 \
  --format both \
  --output benchmarks/results/v0.1.0-alpha/live-daemon-macos-arm64

# 5. Stop sahasrad gracefully and clean up temp state
kill -TERM "$DAEMON_PID" && wait "$DAEMON_PID"
rm -rf "$TMP_HOME"
```

### B. Synthetic Offline Harness Benchmark (`synthetic-harness-macos-arm64`)

```bash
bun run benchmarks/runner.ts \
  --mode harness \
  --gate all \
  --warmup 1 \
  --rounds 5 \
  --format both \
  --output benchmarks/results/v0.1.0-alpha/synthetic-harness-macos-arm64
```

---

## 7. Honest Scope & Iron Rule Disclosures

1. **Offline Tokenizer (`BG-04`)**: Token counts use `approx-bpe-4char-offline` (`benchmarks/stats.ts`), a zero-dependency deterministic approximation of `tiktoken o200k_base`. External publication runs should cross-check against `tiktoken o200k_base`.
2. **AXTree Baseline (`BG-04`)**: Because `POST /v1/hands/{id}/snapshot` returns pruned compact snapshots only (not raw CDP JSON), `axtree_token_reduction_pct` compares live Chrome compact snapshots against each fixture's unpruned Chromium-style CDP AXTree JSON (`benchmarks/fixtures/pages.ts`). Live Chrome's raw `Accessibility.getFullAXTree` JSON on the same pages is equal or larger, making this baseline conservative.
3. **Takeover Control RTT vs. Screencast FPS (`BG-05`)**: `takeover_ttff_p95_ms` and `input_rtt_p95_ms` measure live control-plane `POST /v1/hands/{id}/takeover` and `POST /v1/hands/{id}/resume` (including live CDP snapshot refresh) against the real Chrome Hand. Interactive WebView FPS (`focus_measured_fps`) and 6-tile Control Deck CPU (`grid6_desk_cpu_pct`) remain `SKIP` pending the Tauri Control Deck screencast harness.
4. **Skipped Phase 5/6 Gates**: `BG-03` (hibernation/wake), `BG-06` (Eco <-> Full cross-engine migration), `BG-01` (`eco_speedup_ratio`), `BG-02` (24-hand RAM Governor overshoot/eviction & Eco RSS ratio), and `BG-07` (L1/L2/L3 fail-closed/DNS/WebRTC/NetNS leak checks) remain explicitly `SKIP` until their respective Phase 5/6 control-plane endpoints and OS harnesses land.
