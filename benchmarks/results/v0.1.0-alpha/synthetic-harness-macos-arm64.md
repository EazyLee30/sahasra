# Sahasra Benchmark Report

> [!CAUTION]
> IRON RULE WARNING (docs/04-project-plan-and-roadmap.md §4.1): Measurements in synthetic-harness mode come from an offline local fixture server and protocol microbenchmark harness — NOT a real Chromium, Obscura, Moli, or Lightpanda browser engine. These results validate harness determinism, offline token-compression fixtures, and gate-evaluation logic only, and MUST NOT be quoted externally as real browser engine performance claims.

## Run Metadata

| Field | Value |
| :--- | :--- |
| Mode | `synthetic-harness` |
| Overall Status | **PASS** |
| Schema Version | `1` |
| Git SHA | `10ea487f51ef` |
| Measured At | `2026-12-01T14:12:28.098Z` |
| OS | darwin 27.0.0 |
| Arch | `arm64` |
| Bun Version | `1.3.11` |
| CPU Count | 10 |
| Total Memory | 24576 MiB |

## Gate Summary

Total: **7** | PASS: **7** | WARN: **0** | FAIL: **0** | SKIP: **0**

| Gate | Name | Primary Milestone | Status | Checks (P/W/F/S) | Duration (ms) |
| :--- | :--- | :---: | :---: | :---: | ---: |
| `BG-01` | Cold Start Latency | `v0.4.0-rc` | **PASS** | 3/0/0/0 | 137.15 |
| `BG-02` | Concurrent Hand Memory & RAM Governor | `v0.4.0-rc` | **PASS** | 5/0/0/0 | 6.75 |
| `BG-03` | Session Resume — Hibernation & Wake Cycle | `v0.4.0-rc` | **PASS** | 6/0/0/0 | 3.42 |
| `BG-04` | AXTree Token Compression & Delta Diff | `v0.4.0-rc` | **PASS** | 4/0/0/0 | 7.28 |
| `BG-05` | Zero-restart Takeover Frame Rate & Pause/Resume Latency | `v0.2.0-mvp` | **PASS** | 4/0/0/0 | 4.87 |
| `BG-06` | Engine Migration Fidelity Matrix (Eco <-> Full) | `v0.4.0-rc` | **PASS** | 4/0/0/0 | 2.39 |
| `BG-07` | Proxy Enclave Leak Detection, Fail-Closed & Audit Overhead | `v0.5.0` | **PASS** | 6/0/0/0 | 1.98 |

## Per-Gate Details

### BG-01: Cold Start Latency (PASS)

- **Subtitle**: Chromium Full vs Eco Engine spawn & first snapshot latency
- **Milestones**: `v0.1.0-alpha`, `v0.2.0-mvp`, `v0.3.0-beta`, `v0.4.0-rc`, `v0.5.0` (primary: `v0.4.0-rc`)
- **Spec Reference**: `docs/04-project-plan-and-roadmap.md#42-七大基准测试计划与验收门禁`
- **Duration**: 137.15 ms

| Metric | Measured | Target | Warn | Unit | Status | Detail |
| :--- | ---: | :---: | :---: | :--- | :---: | :--- |
| `chromium_cdp_ready_p95_ms` | 0.11 | `<= 1500` | `<= 1200` | ms | **PASS** | PASS: measured 0.11 ms meets target (<= 1500 ms). — Offline fixture /health + synthetic CDP handshake parse |
| `eco_speedup_ratio` | 1100.79 | `>= 3` | `>= 3.5` | x | **PASS** | PASS: measured 1100.79 x meets target (>= 3 x). — Synthetic full-AXTree pipeline (21.02 ms) vs eco compact-line scan (0.02 ms) |
| `first_snapshot_p95_ms` | 0.38 | `<= 2500` | `<= 2000` | ms | **PASS** | PASS: measured 0.38 ms meets target (<= 2500 ms). — Offline /docs + /spa fetch + AXTree parse + handle extraction |

**Notes:**
- Synthetic harness (Chromium Full vs Eco Engine spawn & first snapshot latency): offline fixture HTTP + JSON protocol handshake only; does not launch real Chromium/Obscura/Moli processes.

### BG-02: Concurrent Hand Memory & RAM Governor (PASS)

- **Subtitle**: 6 / 12 / 24 concurrent Hand RSS budget enforcement & OOM prevention
- **Milestones**: `v0.1.0-alpha`, `v0.2.0-mvp`, `v0.3.0-beta`, `v0.4.0-rc`, `v0.5.0` (primary: `v0.4.0-rc`)
- **Spec Reference**: `docs/04-project-plan-and-roadmap.md#42-七大基准测试计划与验收门禁`
- **Duration**: 6.75 ms

| Metric | Measured | Target | Warn | Unit | Status | Detail |
| :--- | ---: | :---: | :---: | :--- | :---: | :--- |
| `single_hand_delta_rss_mb` | 0.33 | `<= 350` | `<= 250` | MiB | **PASS** | PASS: measured 0.33 MiB meets target (<= 350 MiB). — Harness state buffer footprint across 6 simulated hands |
| `governor_overshoot_pct` | 0 | `<= 15` | `<= 10` | % | **PASS** | PASS: measured 0 % meets target (<= 15 %). — 24-task admission queue under 2048 MiB simulated cap |
| `governor_response_ms` | 0.04 | `<= 5000` | `<= 3000` | ms | **PASS** | PASS: measured 0.04 ms meets target (<= 5000 ms). — Simulated RAM Governor queue admission & idle eviction decision loop |
| `eco_to_full_rss_ratio_pct` | 0.27 | `<= 35` | `<= 30` | % | **PASS** | PASS: measured 0.27 % meets target (<= 35 %). — Compact Eco state (5589 B) vs Full DOM/AX/Frame state (2055068 B) |
| `oom_kills` | 0 | `= 0` | — | count | **PASS** | PASS: measured 0 count meets target (== 0 count). |

**Notes:**
- Synthetic harness: measures Bun process RSS delta, in-memory state footprints, and simulated RAM Governor admission control (not real Chromium multi-process trees).

### BG-03: Session Resume — Hibernation & Wake Cycle (PASS)

- **Subtitle**: Zero-residual child hibernation and checkpoint wake fidelity
- **Milestones**: `v0.4.0-rc`, `v0.5.0` (primary: `v0.4.0-rc`)
- **Spec Reference**: `docs/04-project-plan-and-roadmap.md#42-七大基准测试计划与验收门禁`
- **Duration**: 3.42 ms

| Metric | Measured | Target | Warn | Unit | Status | Detail |
| :--- | ---: | :---: | :---: | :--- | :---: | :--- |
| `hibernated_child_processes` | 0 | `= 0` | — | count | **PASS** | PASS: measured 0 count meets target (== 0 count). — Zero child browser processes retained while checkpointed in harness |
| `hibernated_child_rss_mb` | 0 | `= 0` | — | MiB | **PASS** | PASS: measured 0 MiB meets target (== 0 MiB). — Serialized checkpoint size: 977 bytes |
| `resume_full_p95_ms` | 0.29 | `<= 2500` | `<= 2000` | ms | **PASS** | PASS: measured 0.29 ms meets target (<= 2500 ms). — Checkpoint deserialize + /api/session cookie echo + /checkout full AXTree restore |
| `resume_eco_p95_ms` | 0.13 | `<= 800` | `<= 600` | ms | **PASS** | PASS: measured 0.13 ms meets target (<= 800 ms). — Checkpoint deserialize + /api/session cookie echo + compact snapshot restore |
| `cookie_url_recovery_pct` | 100 | `= 100` | — | % | **PASS** | PASS: measured 100 % meets target (== 100 %). |
| `local_storage_recovery_pct` | 100 | `= 100` | — | % | **PASS** | PASS: measured 100 % meets target (== 100 %). |

**Notes:**
- Synthetic harness: validates checkpoint serialization/deserialization and HttpOnly Set-Cookie echo against local /api/session endpoint.

### BG-04: AXTree Token Compression & Delta Diff (PASS)

- **Subtitle**: Compact @hN:eM snapshot token reduction and lossless interactive recall
- **Milestones**: `v0.1.0-alpha`, `v0.2.0-mvp`, `v0.3.0-beta`, `v0.4.0-rc`, `v0.5.0` (primary: `v0.4.0-rc`)
- **Spec Reference**: `docs/04-project-plan-and-roadmap.md#42-七大基准测试计划与验收门禁`
- **Duration**: 7.28 ms

| Metric | Measured | Target | Warn | Unit | Status | Detail |
| :--- | ---: | :---: | :---: | :--- | :---: | :--- |
| `axtree_token_reduction_pct` | 98.81 | `>= 60` | `>= 65` | % | **PASS** | PASS: measured 98.81 % meets target (>= 60 %). — Mean across 4 fixture pages |
| `raw_html_token_reduction_pct` | 94.18 | `>= 85` | `>= 88` | % | **PASS** | PASS: measured 94.18 % meets target (>= 85 %). — Mean across 4 fixture pages |
| `delta_diff_reduction_pct` | 82.09 | `>= 70` | `>= 75` | % | **PASS** | PASS: measured 82.09 % meets target (>= 70 %). — Post-interaction delta diff vs full compact snapshot |
| `interactive_recall_pct` | 100 | `>= 98` | `>= 99` | % | **PASS** | PASS: measured 100 % meets target (>= 98 %). — 90/90 expected interactive handles recalled |

**Notes:**
- Tokenizer: approx-bpe-4char-offline (deterministic offline approximation of tiktoken o200k_base).
- static-docs: HTML=4771 tok, AXTree=18855 tok, Compact=254 tok, Diff=48 tok (AX -98.65%, HTML -94.68%, Diff -81.1%, Recall 16/16)
- interactive-spa: HTML=5490 tok, AXTree=25439 tok, Compact=348 tok, Diff=81 tok (AX -98.63%, HTML -93.66%, Diff -76.72%, Recall 24/24)
- auth-checkout: HTML=3151 tok, AXTree=17851 tok, Compact=251 tok, Diff=52 tok (AX -98.59%, HTML -92.03%, Diff -79.28%, Recall 14/14)
- high-dom-stress: HTML=17446 tok, AXTree=101569 tok, Compact=640 tok, Diff=56 tok (AX -99.37%, HTML -96.33%, Diff -91.25%, Recall 36/36)

### BG-05: Zero-restart Takeover Frame Rate & Pause/Resume Latency (PASS)

- **Subtitle**: Swarm Grid streaming, Focus Takeover TTFF/FPS, and input round-trip latency
- **Milestones**: `v0.2.0-mvp`, `v0.3.0-beta`, `v0.4.0-rc`, `v0.5.0` (primary: `v0.2.0-mvp`)
- **Spec Reference**: `docs/04-project-plan-and-roadmap.md#42-七大基准测试计划与验收门禁`
- **Duration**: 4.87 ms

| Metric | Measured | Target | Warn | Unit | Status | Detail |
| :--- | ---: | :---: | :---: | :--- | :---: | :--- |
| `takeover_ttff_p95_ms` | 0.22 | `<= 400` | `<= 300` | ms | **PASS** | PASS: measured 0.22 ms meets target (<= 400 ms). — Local loopback pause + synthetic frame decode + ack roundtrip |
| `focus_measured_fps` | 60 | `>= 20` | `>= 24` | fps | **PASS** | PASS: measured 60 fps meets target (>= 20 fps). — Loopback frame pipeline raw throughput 12000 fps (capped at 60 fps display budget) |
| `input_rtt_p95_ms` | 0.64 | `<= 120` | `<= 80` | ms | **PASS** | PASS: measured 0.64 ms meets target (<= 120 ms). — Local loopback key/pointer event dispatch + echo roundtrip |
| `grid6_desk_cpu_pct` | 0.14 | `<= 25` | `<= 20` | % | **PASS** | PASS: measured 0.14 % meets target (<= 25 %). — Normalized across 10 CPU cores for 6-tile loopback decode pass |

**Notes:**
- Synthetic harness: measures local loopback pause/resume/frame-ack transport and CPU overhead (not real CDP Page.startScreencast + Tauri WebView rendering).

### BG-06: Engine Migration Fidelity Matrix (Eco <-> Full) (PASS)

- **Subtitle**: Cross-engine state fidelity and honest unsupported-state warnings
- **Milestones**: `v0.4.0-rc`, `v0.5.0` (primary: `v0.4.0-rc`)
- **Spec Reference**: `docs/04-project-plan-and-roadmap.md#42-七大基准测试计划与验收门禁`
- **Duration**: 2.39 ms

| Metric | Measured | Target | Warn | Unit | Status | Detail |
| :--- | ---: | :---: | :---: | :--- | :---: | :--- |
| `static_migration_success_pct` | 100 | `>= 98` | `>= 99` | % | **PASS** | PASS: measured 100 % meets target (>= 98 %). |
| `spa_route_fidelity_pct` | 100 | `>= 90` | `>= 95` | % | **PASS** | PASS: measured 100 % meets target (>= 90 %). — Verified route query preservation + explicit js_heap_not_migrated warning |
| `auth_session_retention_pct` | 100 | `>= 85` | `>= 90` | % | **PASS** | PASS: measured 100 % meets target (>= 85 %). — Verified HttpOnly session cookie roundtrip via /api/session |
| `indexeddb_warning_emitted_pct` | 100 | `= 100` | — | % | **PASS** | PASS: measured 100 % meets target (== 100 %). — Verified explicit indexeddb_not_migrated + service_worker_not_migrated warnings |

**Notes:**
- Synthetic harness: exercises migration envelope serialization/restore and honest warning contracts across all 4 fixture classes (not real Eco <-> Chromium engine transfer).

### BG-07: Proxy Enclave Leak Detection, Fail-Closed & Audit Overhead (PASS)

- **Subtitle**: Fail-closed upstream cutover, DNS/WebRTC leak prevention, and audit latency
- **Milestones**: `v0.5.0` (primary: `v0.5.0`)
- **Spec Reference**: `docs/04-project-plan-and-roadmap.md#42-七大基准测试计划与验收门禁`
- **Duration**: 1.98 ms

| Metric | Measured | Target | Warn | Unit | Status | Detail |
| :--- | ---: | :---: | :---: | :--- | :---: | :--- |
| `fail_closed_block_rate_pct` | 100 | `= 100` | — | % | **PASS** | PASS: measured 100 % meets target (== 100 %). — 10/10 requests refused after loopback proxy stop |
| `fail_closed_escaped_bytes` | 0 | `= 0` | — | bytes | **PASS** | PASS: measured 0 bytes meets target (== 0 bytes). |
| `dns_leak_queries` | 0 | `= 0` | — | count | **PASS** | PASS: measured 0 count meets target (== 0 count). — Synthetic L2 policy invariant check (remote_socks5h) |
| `webrtc_non_proxied_candidates` | 0 | `= 0` | — | count | **PASS** | PASS: measured 0 count meets target (== 0 count). — Synthetic L2 policy invariant check (disable_non_proxied_udp) |
| `strict_isolation_shared_cache_hit_pct` | 0 | `= 0` | — | % | **PASS** | PASS: measured 0 % meets target (== 0 %). — Verified strict_isolation=true bypasses shared public asset cache |
| `audit_overhead_p95_ms` | 0 | `<= 5` | `<= 3` | ms | **PASS** | PASS: measured 0 ms meets target (<= 5 ms). — JSONL audit record serialize + buffer append (6 records) |

**Notes:**
- Synthetic harness: verifies local closed-port fail-closed refusal, L2 policy invariants, strict cache bypass, and JSONL audit serialization latency (not Linux NetNS/nftables packet capture).
