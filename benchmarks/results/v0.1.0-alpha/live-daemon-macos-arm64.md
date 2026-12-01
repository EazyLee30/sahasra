# Sahasra Benchmark Report

> [!IMPORTANT]
> IRON RULE NOTICE (docs/04-project-plan-and-roadmap.md §4.1): Measurements in live-daemon mode were collected against a live sahasrad control plane on the exact hardware, OS, and git commit recorded in this report. Results apply strictly to that recorded configuration and must be reproduced on Reference Machines before external publication.

## Run Metadata

| Field | Value |
| :--- | :--- |
| Mode | `live-daemon` |
| Overall Status | **FAIL** |
| Schema Version | `1` |
| Git SHA | `10ea487f51ef` |
| Measured At | `2026-12-01T14:12:27.884Z` |
| OS | darwin 27.0.0 |
| Arch | `arm64` |
| Bun Version | `1.3.11` |
| CPU Count | 10 |
| Total Memory | 24576 MiB |

## Gate Summary

Total: **7** | PASS: **3** | WARN: **1** | FAIL: **1** | SKIP: **2**

| Gate | Name | Primary Milestone | Status | Checks (P/W/F/S) | Duration (ms) |
| :--- | :--- | :---: | :---: | :---: | ---: |
| `BG-01` | Cold Start Latency | `v0.4.0-rc` | **PASS** | 2/0/0/1 | 3284.36 |
| `BG-02` | Concurrent Hand Memory & RAM Governor | `v0.4.0-rc` | **FAIL** | 1/0/1/3 | 604.41 |
| `BG-03` | Session Resume — Hibernation & Wake Cycle | `v0.4.0-rc` | **SKIP** | 0/0/0/6 | 0 |
| `BG-04` | AXTree Token Compression & Delta Diff | `v0.4.0-rc` | **WARN** | 3/1/0/0 | 696.48 |
| `BG-05` | Zero-restart Takeover Frame Rate & Pause/Resume Latency | `v0.2.0-mvp` | **PASS** | 2/0/0/2 | 563.23 |
| `BG-06` | Engine Migration Fidelity Matrix (Eco <-> Full) | `v0.4.0-rc` | **SKIP** | 0/0/0/4 | 0 |
| `BG-07` | Proxy Enclave Leak Detection, Fail-Closed & Audit Overhead | `v0.5.0` | **PASS** | 1/0/0/5 | 3.12 |

## Per-Gate Details

### BG-01: Cold Start Latency (PASS)

- **Subtitle**: Chromium Full vs Eco Engine spawn & first snapshot latency
- **Milestones**: `v0.1.0-alpha`, `v0.2.0-mvp`, `v0.3.0-beta`, `v0.4.0-rc`, `v0.5.0` (primary: `v0.4.0-rc`)
- **Spec Reference**: `docs/04-project-plan-and-roadmap.md#42-七大基准测试计划与验收门禁`
- **Duration**: 3284.36 ms

| Metric | Measured | Target | Warn | Unit | Status | Detail |
| :--- | ---: | :---: | :---: | :--- | :---: | :--- |
| `chromium_cdp_ready_p95_ms` | 408.6 | `<= 1500` | `<= 1200` | ms | **PASS** | PASS: measured 408.6 ms meets target (<= 1500 ms). — Live POST /v1/hands cold Chromium spawn + CDP page-target ready latency |
| `eco_speedup_ratio` | — | `>= 3` | `>= 3.5` | x | **SKIP** | Skipped: no finite measurement for eco_speedup_ratio (target >= 3 x). |
| `first_snapshot_p95_ms` | 460.68 | `<= 2500` | `<= 2000` | ms | **PASS** | PASS: measured 460.68 ms meets target (<= 2500 ms). — Live createHand + navigate(/docs) + first full AXTree snapshot latency |

**Notes:**
- Connected to live sahasrad v0.1.0 (edition=community, active_hands=0).
- eco_speedup_ratio left SKIP unless Phase 5 Eco engine driver is installed on target sahasrad.

### BG-02: Concurrent Hand Memory & RAM Governor (FAIL)

- **Subtitle**: 6 / 12 / 24 concurrent Hand RSS budget enforcement & OOM prevention
- **Milestones**: `v0.1.0-alpha`, `v0.2.0-mvp`, `v0.3.0-beta`, `v0.4.0-rc`, `v0.5.0` (primary: `v0.4.0-rc`)
- **Spec Reference**: `docs/04-project-plan-and-roadmap.md#42-七大基准测试计划与验收门禁`
- **Duration**: 604.41 ms

| Metric | Measured | Target | Warn | Unit | Status | Detail |
| :--- | ---: | :---: | :---: | :--- | :---: | :--- |
| `single_hand_delta_rss_mb` | 677 | `<= 350` | `<= 250` | MiB | **FAIL** | FAIL: measured 677 MiB, required <= 350 MiB. — Hand rss_mb=677 (pid=33376); daemon total_rss_mb 0 -> 677 (max_ram_mb=2048) |
| `governor_overshoot_pct` | — | `<= 15` | `<= 10` | % | **SKIP** | Skipped: no finite measurement for governor_overshoot_pct (target <= 15 %). |
| `governor_response_ms` | — | `<= 5000` | `<= 3000` | ms | **SKIP** | Skipped: no finite measurement for governor_response_ms (target <= 5000 ms). |
| `eco_to_full_rss_ratio_pct` | — | `<= 35` | `<= 30` | % | **SKIP** | Skipped: no finite measurement for eco_to_full_rss_ratio_pct (target <= 35 %). |
| `oom_kills` | 0 | `= 0` | — | count | **PASS** | PASS: measured 0 count meets target (== 0 count). |

**Notes:**
- 24-hand RAM Governor overshoot/eviction and Eco-to-Full RSS ratio skipped on single-hand smoke probe.

### BG-03: Session Resume — Hibernation & Wake Cycle (SKIP)

- **Subtitle**: Zero-residual child hibernation and checkpoint wake fidelity
- **Milestones**: `v0.4.0-rc`, `v0.5.0` (primary: `v0.4.0-rc`)
- **Spec Reference**: `docs/04-project-plan-and-roadmap.md#42-七大基准测试计划与验收门禁`
- **Duration**: 0 ms

| Metric | Measured | Target | Warn | Unit | Status | Detail |
| :--- | ---: | :---: | :---: | :--- | :---: | :--- |
| `hibernated_child_processes` | — | `= 0` | — | count | **SKIP** | Skipped: no finite measurement for hibernated_child_processes (target == 0 count). |
| `hibernated_child_rss_mb` | — | `= 0` | — | MiB | **SKIP** | Skipped: no finite measurement for hibernated_child_rss_mb (target == 0 MiB). |
| `resume_full_p95_ms` | — | `<= 2500` | `<= 2000` | ms | **SKIP** | Skipped: no finite measurement for resume_full_p95_ms (target <= 2500 ms). |
| `resume_eco_p95_ms` | — | `<= 800` | `<= 600` | ms | **SKIP** | Skipped: no finite measurement for resume_eco_p95_ms (target <= 800 ms). |
| `cookie_url_recovery_pct` | — | `= 100` | — | % | **SKIP** | Skipped: no finite measurement for cookie_url_recovery_pct (target == 100 %). |
| `local_storage_recovery_pct` | — | `= 100` | — | % | **SKIP** | Skipped: no finite measurement for local_storage_recovery_pct (target == 100 %). |

**Notes:**
- Live Session Resume — Hibernation & Wake Cycle skipped: Phase 5 hibernate/resume control-plane API is not yet exposed on sahasrad.

### BG-04: AXTree Token Compression & Delta Diff (WARN)

- **Subtitle**: Compact @hN:eM snapshot token reduction and lossless interactive recall
- **Milestones**: `v0.1.0-alpha`, `v0.2.0-mvp`, `v0.3.0-beta`, `v0.4.0-rc`, `v0.5.0` (primary: `v0.4.0-rc`)
- **Spec Reference**: `docs/04-project-plan-and-roadmap.md#42-七大基准测试计划与验收门禁`
- **Duration**: 696.48 ms

| Metric | Measured | Target | Warn | Unit | Status | Detail |
| :--- | ---: | :---: | :---: | :--- | :---: | :--- |
| `axtree_token_reduction_pct` | 97.13 | `>= 60` | `>= 65` | % | **PASS** | PASS: measured 97.13 % meets target (>= 60 %). — Mean across 4 live fixture pages vs unpruned fixture AXTree baseline |
| `raw_html_token_reduction_pct` | 86.62 | `>= 85` | `>= 88` | % | **WARN** | WARN: measured 86.62 % meets hard target (>= 85 %) but crosses warning threshold (>= 88 %). — Mean across 4 live fixture pages vs raw HTML |
| `delta_diff_reduction_pct` | 75.78 | `>= 70` | `>= 75` | % | **PASS** | PASS: measured 75.78 % meets target (>= 70 %). — Mean post-interaction delta diff reduction across 4/4 mutated pages |
| `interactive_recall_pct` | 100 | `>= 98` | `>= 99` | % | **PASS** | PASS: measured 100 % meets target (>= 98 %). — 90/90 expected interactive controls recalled in live compact snapshots |

**Notes:**
- Tokenizer: approx-bpe-4char-offline (deterministic offline approximation of tiktoken o200k_base).
- AXTree baseline uses each fixture page unpruned Chromium-style CDP AXTree JSON (sahasrad HTTP /snapshot returns pruned compact output only).
- static-docs: HTML=4771 tok, RefAXTree=18855 tok, LiveCompact=771 tok (49 nodes), LiveDiff=116 tok (changed=true, AX -95.91%, HTML -83.84%, Diff -84.95%, Recall 16/16)
- interactive-spa: HTML=5490 tok, RefAXTree=25439 tok, LiveCompact=1170 tok (93 nodes), LiveDiff=745 tok (changed=true, AX -95.4%, HTML -78.69%, Diff -36.32%, Recall 24/24)
- auth-checkout: HTML=3151 tok, RefAXTree=17851 tok, LiveCompact=352 tok (19 nodes), LiveDiff=44 tok (changed=true, AX -98.03%, HTML -88.83%, Diff -87.5%, Recall 14/14)
- high-dom-stress: HTML=17446 tok, RefAXTree=101569 tok, LiveCompact=848 tok (49 nodes), LiveDiff=48 tok (changed=true, AX -99.17%, HTML -95.14%, Diff -94.34%, Recall 36/36)

### BG-05: Zero-restart Takeover Frame Rate & Pause/Resume Latency (PASS)

- **Subtitle**: Swarm Grid streaming, Focus Takeover TTFF/FPS, and input round-trip latency
- **Milestones**: `v0.2.0-mvp`, `v0.3.0-beta`, `v0.4.0-rc`, `v0.5.0` (primary: `v0.2.0-mvp`)
- **Spec Reference**: `docs/04-project-plan-and-roadmap.md#42-七大基准测试计划与验收门禁`
- **Duration**: 563.23 ms

| Metric | Measured | Target | Warn | Unit | Status | Detail |
| :--- | ---: | :---: | :---: | :--- | :---: | :--- |
| `takeover_ttff_p95_ms` | 0.52 | `<= 400` | `<= 300` | ms | **PASS** | PASS: measured 0.52 ms meets target (<= 400 ms). — Live POST /v1/hands/{id}/takeover control transition latency |
| `focus_measured_fps` | — | `>= 20` | `>= 24` | fps | **SKIP** | Skipped: no finite measurement for focus_measured_fps (target >= 20 fps). |
| `input_rtt_p95_ms` | 5.71 | `<= 120` | `<= 80` | ms | **PASS** | PASS: measured 5.71 ms meets target (<= 120 ms). — Live POST /v1/hands/{id}/resume roundtrip latency |
| `grid6_desk_cpu_pct` | — | `<= 25` | `<= 20` | % | **SKIP** | Skipped: no finite measurement for grid6_desk_cpu_pct (target <= 25 %). |

**Notes:**
- focus_measured_fps and grid6_desk_cpu_pct left SKIP: require live Tauri Control Deck screencast harness.

### BG-06: Engine Migration Fidelity Matrix (Eco <-> Full) (SKIP)

- **Subtitle**: Cross-engine state fidelity and honest unsupported-state warnings
- **Milestones**: `v0.4.0-rc`, `v0.5.0` (primary: `v0.4.0-rc`)
- **Spec Reference**: `docs/04-project-plan-and-roadmap.md#42-七大基准测试计划与验收门禁`
- **Duration**: 0 ms

| Metric | Measured | Target | Warn | Unit | Status | Detail |
| :--- | ---: | :---: | :---: | :--- | :---: | :--- |
| `static_migration_success_pct` | — | `>= 98` | `>= 99` | % | **SKIP** | Skipped: no finite measurement for static_migration_success_pct (target >= 98 %). |
| `spa_route_fidelity_pct` | — | `>= 90` | `>= 95` | % | **SKIP** | Skipped: no finite measurement for spa_route_fidelity_pct (target >= 90 %). |
| `auth_session_retention_pct` | — | `>= 85` | `>= 90` | % | **SKIP** | Skipped: no finite measurement for auth_session_retention_pct (target >= 85 %). |
| `indexeddb_warning_emitted_pct` | — | `= 100` | — | % | **SKIP** | Skipped: no finite measurement for indexeddb_warning_emitted_pct (target == 100 %). |

**Notes:**
- Live Engine Migration Fidelity Matrix (Eco <-> Full) skipped: Phase 5 cross-engine migration API is not yet exposed on sahasrad.

### BG-07: Proxy Enclave Leak Detection, Fail-Closed & Audit Overhead (PASS)

- **Subtitle**: Fail-closed upstream cutover, DNS/WebRTC leak prevention, and audit latency
- **Milestones**: `v0.5.0` (primary: `v0.5.0`)
- **Spec Reference**: `docs/04-project-plan-and-roadmap.md#42-七大基准测试计划与验收门禁`
- **Duration**: 3.12 ms

| Metric | Measured | Target | Warn | Unit | Status | Detail |
| :--- | ---: | :---: | :---: | :--- | :---: | :--- |
| `fail_closed_block_rate_pct` | — | `= 100` | — | % | **SKIP** | Skipped: no finite measurement for fail_closed_block_rate_pct (target == 100 %). |
| `fail_closed_escaped_bytes` | — | `= 0` | — | bytes | **SKIP** | Skipped: no finite measurement for fail_closed_escaped_bytes (target == 0 bytes). |
| `dns_leak_queries` | — | `= 0` | — | count | **SKIP** | Skipped: no finite measurement for dns_leak_queries (target == 0 count). |
| `webrtc_non_proxied_candidates` | — | `= 0` | — | count | **SKIP** | Skipped: no finite measurement for webrtc_non_proxied_candidates (target == 0 count). |
| `strict_isolation_shared_cache_hit_pct` | — | `= 0` | — | % | **SKIP** | Skipped: no finite measurement for strict_isolation_shared_cache_hit_pct (target == 0 %). |
| `audit_overhead_p95_ms` | 0.47 | `<= 5` | `<= 3` | ms | **PASS** | PASS: measured 0.47 ms meets target (<= 5 ms). — Live GET /v1/audit SQLite WAL query latency (50 records) |

**Notes:**
- Network-level Proxy Enclave leak checks (DNS/WebRTC/Fail-Closed/NetNS) left SKIP: Phase 6 sahasra-net harness required.
