# Sahasra Benchmark Report

> [!IMPORTANT]
> IRON RULE NOTICE (docs/04-project-plan-and-roadmap.md §4.1): Measurements in live-daemon mode were collected against a live sahasrad control plane on the exact hardware, OS, and git commit recorded in this report. Results apply strictly to that recorded configuration and must be reproduced on Reference Machines before external publication.

## Run Metadata

| Field | Value |
| :--- | :--- |
| Mode | `live-daemon` |
| Overall Status | **PASS** |
| Schema Version | `1` |
| Git SHA | `b5ce5b45ace6` |
| Measured At | `2026-12-12T12:04:26.422Z` |
| OS | darwin 27.0.0 |
| Arch | `arm64` |
| Bun Version | `1.3.11` |
| CPU Count | 10 |
| Total Memory | 24576 MiB |

## Gate Summary

Total: **8** | PASS: **8** | WARN: **0** | FAIL: **0** | SKIP: **0**

| Gate | Name | Primary Milestone | Status | Checks (P/W/F/S) | Duration (ms) |
| :--- | :--- | :---: | :---: | :---: | ---: |
| `BG-01` | Cold Start Latency | `v0.4.0-rc` | **PASS** | 3/0/0/0 | 8172.88 |
| `BG-02` | Concurrent Hand Memory & RAM Governor | `v0.4.0-rc` | **PASS** | 4/0/0/1 | 2516.07 |
| `BG-03` | Session Resume — Hibernation & Wake Cycle | `v0.4.0-rc` | **PASS** | 6/0/0/0 | 14589.39 |
| `BG-04` | AXTree Token Compression & Delta Diff | `v0.4.0-rc` | **PASS** | 4/0/0/0 | 2491.21 |
| `BG-05` | Zero-restart Takeover Frame Rate & Pause/Resume Latency | `v0.2.0-mvp` | **PASS** | 3/0/0/1 | 13958.11 |
| `BG-06` | Engine Migration Fidelity Matrix (Eco <-> Full) | `v0.4.0-rc` | **PASS** | 4/0/0/0 | 25362.56 |
| `BG-07` | Proxy Enclave Leak Detection, Fail-Closed & Audit Overhead | `v0.5.0` | **PASS** | 3/0/0/3 | 55.93 |
| `BG-08` | Turbo Scheduler — Hybrid Protocol vs Browser Trigger Latency | `v1.1.0` | **PASS** | 2/0/0/1 | 18127.23 |

## Per-Gate Details

### BG-01: Cold Start Latency (PASS)

- **Subtitle**: Chromium Full vs Eco Engine spawn & first snapshot latency
- **Milestones**: `v0.1.0-alpha`, `v0.2.0-mvp`, `v0.3.0-beta`, `v0.4.0-rc`, `v0.5.0` (primary: `v0.4.0-rc`)
- **Spec Reference**: `docs/04-project-plan-and-roadmap.md#42-seven-benchmark-plans--verification-gates`
- **Duration**: 8172.88 ms

| Metric | Measured | Target | Warn | Unit | Status | Detail |
| :--- | ---: | :---: | :---: | :--- | :---: | :--- |
| `chromium_cdp_ready_p95_ms` | 1144.15 | `<= 1500` | `<= 1200` | ms | **PASS** | PASS: measured 1144.15 ms meets target (<= 1500 ms). — Live POST /v1/hands cold Chromium spawn + CDP page-target ready latency |
| `eco_speedup_ratio` | 428.63 | `>= 3` | `>= 3.5` | x | **PASS** | PASS: measured 428.63 x meets target (>= 3 x). — Full P50 652.98 ms vs Eco P50 1.52 ms across 7 live cold spawns |
| `first_snapshot_p95_ms` | 1255.97 | `<= 2500` | `<= 2000` | ms | **PASS** | PASS: measured 1255.97 ms meets target (<= 2500 ms). — Live createHand + navigate(/docs) + first full AXTree snapshot latency |

**Notes:**
- Connected to live sahasrad v1.3.4 (edition=community, active_hands=0).

### BG-02: Concurrent Hand Memory & RAM Governor (PASS)

- **Subtitle**: 6 / 12 / 24 concurrent Hand RSS budget enforcement & OOM prevention
- **Milestones**: `v0.1.0-alpha`, `v0.2.0-mvp`, `v0.3.0-beta`, `v0.4.0-rc`, `v0.5.0` (primary: `v0.4.0-rc`)
- **Spec Reference**: `docs/04-project-plan-and-roadmap.md#42-seven-benchmark-plans--verification-gates`
- **Duration**: 2516.07 ms

| Metric | Measured | Target | Warn | Unit | Status | Detail |
| :--- | ---: | :---: | :---: | :--- | :---: | :--- |
| `single_hand_delta_rss_mb` | 237 | `<= 350` | `<= 250` | MiB | **PASS** | PASS: measured 237 MiB meets target (<= 350 MiB). — Hand rss_mb=237 (pid=8695); daemon total_rss_mb 0 -> 237 (max_ram_mb=4096) |
| `governor_overshoot_pct` | 0 | `<= 15` | `<= 10` | % | **PASS** | PASS: measured 0 % meets target (<= 15 %). — used_mb=291 -> 0, limit_mb=4096, watermark=normal->normal, evicted_hands=[h19, h20] |
| `governor_response_ms` | 409.97 | `<= 5000` | `<= 3000` | ms | **PASS** | PASS: measured 409.97 ms meets target (<= 5000 ms). — Live POST /v1/governor/enforce latency across dry_run (0 ms reported) and live eviction (force_target_mb=145, 431 ms reported, evicted_hands=[h19, h20]) |
| `eco_to_full_rss_ratio_pct` | 0.84 | `<= 35` | `<= 30` | % | **PASS** | PASS: measured 0.84 % meets target (<= 35 %). — Eco 2 MiB (engine=obscura) vs Full 237 MiB on /stress |
| `oom_kills` | — | `= 0` | — | count | **SKIP** | Skipped: no finite measurement for oom_kills (target == 0 count). |

**Notes:**
- oom_kills left SKIP: the daemon does not expose an OS OOM event counter.
- Live RAM Governor probe: initial status watermark=normal (0/4096 MiB), multi-hand enforce (force_target_mb=145) 292 -> 0 MiB (watermark normal -> normal, evicted_hands=[h19, h20]).

### BG-03: Session Resume — Hibernation & Wake Cycle (PASS)

- **Subtitle**: Zero-residual child hibernation and checkpoint wake fidelity
- **Milestones**: `v0.4.0-rc`, `v0.5.0` (primary: `v0.4.0-rc`)
- **Spec Reference**: `docs/04-project-plan-and-roadmap.md#42-seven-benchmark-plans--verification-gates`
- **Duration**: 14589.39 ms

| Metric | Measured | Target | Warn | Unit | Status | Detail |
| :--- | ---: | :---: | :---: | :--- | :---: | :--- |
| `hibernated_child_processes` | 0 | `= 0` | — | count | **PASS** | PASS: measured 0 count meets target (== 0 count). — Max residual child browser processes observed across 14 hibernated checkpoints |
| `hibernated_child_rss_mb` | 0 | `= 0` | — | MiB | **PASS** | PASS: measured 0 MiB meets target (== 0 MiB). — Max residual child RSS reported by POST /v1/hands/{id}/hibernate across 14 checkpoints |
| `resume_full_p95_ms` | 1907.89 | `<= 2500` | `<= 2000` | ms | **PASS** | PASS: measured 1907.89 ms meets target (<= 2500 ms). — Live POST /v1/hands/{id}/resume (from_hibernate) + full snapshot latency |
| `resume_eco_p95_ms` | 27.75 | `<= 800` | `<= 600` | ms | **PASS** | PASS: measured 27.75 ms meets target (<= 800 ms). — Live Eco engine POST /v1/hands/{id}/resume (from_hibernate) + full snapshot latency |
| `cookie_url_recovery_pct` | 100 | `= 100` | — | % | **PASS** | PASS: measured 100 % meets target (== 100 %). — Exact URL and per-round cookie marker verified in Chromium after resume |
| `local_storage_recovery_pct` | 100 | `= 100` | — | % | **PASS** | PASS: measured 100 % meets target (== 100 %). — Per-round localStorage marker read back after resume |

### BG-04: AXTree Token Compression & Delta Diff (PASS)

- **Subtitle**: Compact @hN:eM snapshot token reduction and lossless interactive recall
- **Milestones**: `v0.1.0-alpha`, `v0.2.0-mvp`, `v0.3.0-beta`, `v0.4.0-rc`, `v0.5.0` (primary: `v0.4.0-rc`)
- **Spec Reference**: `docs/04-project-plan-and-roadmap.md#42-seven-benchmark-plans--verification-gates`
- **Duration**: 2491.21 ms

| Metric | Measured | Target | Warn | Unit | Status | Detail |
| :--- | ---: | :---: | :---: | :--- | :---: | :--- |
| `axtree_token_reduction_pct` | 98.09 | `>= 60` | `>= 65` | % | **PASS** | PASS: measured 98.09 % meets target (>= 60 %). — Mean across 4 live fixture pages vs synthetic fixture AXTree baseline |
| `raw_html_token_reduction_pct` | 90.83 | `>= 85` | `>= 88` | % | **PASS** | PASS: measured 90.83 % meets target (>= 85 %). — Mean across 4 live fixture pages vs raw HTML |
| `delta_diff_reduction_pct` | 75.72 | `>= 70` | `>= 75` | % | **PASS** | PASS: measured 75.72 % meets target (>= 70 %). — Mean post-interaction delta diff reduction across 4/4 mutated pages |
| `interactive_recall_pct` | 100 | `>= 98` | `>= 99` | % | **PASS** | PASS: measured 100 % meets target (>= 98 %). — 90/90 expected interactive controls recalled in live compact snapshots |

**Notes:**
- Tokenizer: approx-bpe-4char-offline (deterministic offline approximation of tiktoken o200k_base).
- The AXTree reference is synthetic fixture JSON. Only the compact and diff snapshots are live. BG-04 uses the offline token estimator.
- static-docs: HTML=4771 tok, RefAXTree=18855 tok, LiveCompact=414 tok (24 nodes), LiveDiff=116 tok (changed=true, AX -97.8%, HTML -91.32%, Diff -71.98%, Recall 16/16)
- interactive-spa: HTML=5490 tok, RefAXTree=25439 tok, LiveCompact=719 tok (56 nodes), LiveDiff=356 tok (changed=true, AX -97.17%, HTML -86.9%, Diff -50.49%, Recall 24/24)
- auth-checkout: HTML=3151 tok, RefAXTree=17851 tok, LiveCompact=316 tok (17 nodes), LiveDiff=44 tok (changed=true, AX -98.23%, HTML -89.97%, Diff -86.08%, Recall 14/14)
- high-dom-stress: HTML=17446 tok, RefAXTree=101569 tok, LiveCompact=848 tok (49 nodes), LiveDiff=48 tok (changed=true, AX -99.17%, HTML -95.14%, Diff -94.34%, Recall 36/36)

### BG-05: Zero-restart Takeover Frame Rate & Pause/Resume Latency (PASS)

- **Subtitle**: Swarm Grid streaming, Focus Takeover TTFF/FPS, and input round-trip latency
- **Milestones**: `v0.2.0-mvp`, `v0.3.0-beta`, `v0.4.0-rc`, `v0.5.0` (primary: `v0.2.0-mvp`)
- **Spec Reference**: `docs/04-project-plan-and-roadmap.md#42-seven-benchmark-plans--verification-gates`
- **Duration**: 13958.11 ms

| Metric | Measured | Target | Warn | Unit | Status | Detail |
| :--- | ---: | :---: | :---: | :--- | :---: | :--- |
| `takeover_ttff_p95_ms` | 86.2 | `<= 400` | `<= 300` | ms | **PASS** | PASS: measured 86.2 ms meets target (<= 400 ms). — POST takeover through first nonempty WebSocket frame, including stream setup (before display) |
| `focus_measured_fps` | 31.92 | `>= 20` | `>= 24` | fps | **PASS** | PASS: measured 31.92 fps meets target (>= 20 fps). — Live WS /v1/hands/h24/stream: 16 frames in 501.21 ms (format=jpeg, 1280x713, fps_target=24) |
| `input_rtt_p95_ms` | 23.09 | `<= 120` | `<= 80` | ms | **PASS** | PASS: measured 23.09 ms meets target (<= 120 ms). — Live POST /v1/hands/{id}/input human input RTT (server-reported rtt_ms p50=11 ms, p95=20.9 ms) |
| `grid6_desk_cpu_pct` | — | `<= 25` | `<= 20` | % | **SKIP** | Skipped: no finite measurement for grid6_desk_cpu_pct (target <= 25 %). |

**Notes:**
- grid6_desk_cpu_pct left SKIP: live sahasra-desk GUI process was not running alongside headless sahasrad (never fabricated per §4.1 Iron Rule). Concurrent probe (6/6 hands, 6 streams with frames, 54 frames in 4506.37 ms): sahasrad (pid=8160) mean CPU=0.27% (p95=0.7%, 9 samples).

### BG-06: Engine Migration Fidelity Matrix (Eco <-> Full) (PASS)

- **Subtitle**: Cross-engine state fidelity and honest unsupported-state warnings
- **Milestones**: `v0.4.0-rc`, `v0.5.0` (primary: `v0.4.0-rc`)
- **Spec Reference**: `docs/04-project-plan-and-roadmap.md#42-seven-benchmark-plans--verification-gates`
- **Duration**: 25362.56 ms

| Metric | Measured | Target | Warn | Unit | Status | Detail |
| :--- | ---: | :---: | :---: | :--- | :---: | :--- |
| `static_migration_success_pct` | 100 | `>= 98` | `>= 99` | % | **PASS** | PASS: measured 100 % meets target (>= 98 %). — 7/7 /docs migrations preserved URL |
| `spa_route_fidelity_pct` | 100 | `>= 90` | `>= 95` | % | **PASS** | PASS: measured 100 % meets target (>= 90 %). — 7/7 /spa?state=filtered round trips preserved route query and localStorage marker |
| `auth_session_retention_pct` | 100 | `>= 85` | `>= 90` | % | **PASS** | PASS: measured 100 % meets target (>= 85 %). — Cookie marker and URL read after 7 Full → Eco → Full cycles on the fixture origin |
| `indexeddb_warning_emitted_pct` | 100 | `= 100` | — | % | **PASS** | PASS: measured 100 % meets target (== 100 %). — 7/7 /stress migrations explicitly emitted IndexedDB/ServiceWorker warnings |

**Notes:**
- Exercised live bidirectional migrations across 7 rounds (Eco -> Full: 14, Full -> Eco: 14).

### BG-07: Proxy Enclave Leak Detection, Fail-Closed & Audit Overhead (PASS)

- **Subtitle**: Fail-closed upstream cutover, DNS/WebRTC leak prevention, and audit latency
- **Milestones**: `v0.5.0` (primary: `v0.5.0`)
- **Spec Reference**: `docs/04-project-plan-and-roadmap.md#42-seven-benchmark-plans--verification-gates`
- **Duration**: 55.93 ms

| Metric | Measured | Target | Warn | Unit | Status | Detail |
| :--- | ---: | :---: | :---: | :--- | :---: | :--- |
| `fail_closed_block_rate_pct` | 100 | `= 100` | — | % | **PASS** | PASS: measured 100 % meets target (== 100 %). — 14/14 explicit HTTP blocks, 14 new proxy fail-closed events |
| `fail_closed_escaped_bytes` | 0 | `= 0` | — | bytes | **PASS** | PASS: measured 0 bytes meets target (== 0 bytes). — POST body bytes received by the loopback destination with the upstream absent |
| `dns_leak_queries` | — | `= 0` | — | count | **SKIP** | Skipped: no finite measurement for dns_leak_queries (target == 0 count). |
| `webrtc_non_proxied_candidates` | — | `= 0` | — | count | **SKIP** | Skipped: no finite measurement for webrtc_non_proxied_candidates (target == 0 count). |
| `strict_isolation_shared_cache_hit_pct` | — | `= 0` | — | % | **SKIP** | Skipped: no finite measurement for strict_isolation_shared_cache_hit_pct (target == 0 %). |
| `audit_overhead_p95_ms` | 1.43 | `<= 5` | `<= 3` | ms | **PASS** | PASS: measured 1.43 ms meets target (<= 5 ms). — Live GET /v1/audit SQLite WAL query latency (50 records) |

**Notes:**
- dns_leak_queries, webrtc_non_proxied_candidates, and strict_isolation_shared_cache_hit_pct left SKIP: require kernel/packet-capture and browser WebRTC/cache isolation harness (never fabricated per §4.1 Iron Rule).

### BG-08: Turbo Scheduler — Hybrid Protocol vs Browser Trigger Latency (PASS)

- **Subtitle**: Server-clock calibration, keep-alive protocol trigger (< 25ms P95), and human payment handoff
- **Milestones**: `v1.1.0` (primary: `v1.1.0`)
- **Spec Reference**: `docs/10-turbo-scheduler-and-ota.md#bg-08-hybrid-protocol-latency-gate`
- **Duration**: 18127.23 ms

| Metric | Measured | Target | Warn | Unit | Status | Detail |
| :--- | ---: | :---: | :---: | :--- | :---: | :--- |
| `hybrid_trigger_p95_ms` | 0 | `<= 25` | `<= 15` | ms | **PASS** | PASS: measured 0 ms meets target (<= 25 ms). — Daemon dispatch time in ms. Zero can indicate sub-millisecond work. |
| `hybrid_vs_browser_speedup_ratio` | — | `>= 10` | `>= 15` | x | **SKIP** | Skipped: no finite measurement for hybrid_vs_browser_speedup_ratio (target >= 10 x). |
| `human_payment_handoff_pct` | 100 | `= 100` | — | % | **PASS** | PASS: measured 100 % meets target (== 100 %). — 7/7 schedules entered waiting_human_payment with checkout_url |

**Notes:**
- Speedup left SKIP: missing dispatch telemetry or median below timer resolution.
- Client create-to-handoff p50 (includes polling): hybrid 1026.28 ms, browser 865.99 ms.
- Live 2-step zero-browser ProtocolPipeline (7 rounds): script_pipeline_latency_ms p50=1.65 ms, p95=2.24 ms, script_pipeline_browser_launched=false (no browser launch reported).
- Executed live sahasrad BG-08 against local benchmark shop http://127.0.0.1:49367 (7 hybrid_protocol + 7 turbo_browser rounds).
