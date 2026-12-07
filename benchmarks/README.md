# Sahasra Benchmarks (`@sahasra/benchmarks`)

Zero-dependency TypeScript + Bun benchmark suite implementing the seven Verification Gates (`BG-01` through `BG-07`) specified in [docs/04-project-plan-and-roadmap.md](../docs/04-project-plan-and-roadmap.md#4-benchmark--verification-gates).

> [!CAUTION]
> **§4.1 Iron Rule (`synthetic-harness` vs `live-daemon`)**
>
> Per `docs/04-project-plan-and-roadmap.md` §4.1, **all historical target numbers are unverified hypotheses until measured on real Reference Machines**:
>
> - **`synthetic-harness` (`--mode harness`)**: Runs completely offline against the local fixture server (`127.0.0.1:0`) and protocol microbenchmarks. It does **NOT** launch Chromium, Obscura, Moli, or Lightpanda. It validates harness determinism, offline token-compression fixtures, and gate-evaluation logic only, and **MUST NOT** be quoted as real browser engine performance claims.
> - **`live-daemon` (`--mode daemon`)**: Connects to a running `sahasrad` control plane over Unix Domain Socket (`--socket`) or HTTP (`--base-url`) using `@sahasra/sdk`. Results are stamped with host hardware, OS, Bun version, timestamp, and git SHA, and apply strictly to that recorded configuration.

## Benchmark Gates (`BG-01`..`BG-07`)

| Gate | Focus | Primary Milestone | Binding Milestones |
| :--- | :--- | :---: | :--- |
| `BG-01` | Cold Start Latency (Chromium Full vs Eco Engine) | `v0.4.0-rc` | `v0.1.0-alpha`..`v0.5.0` |
| `BG-02` | Concurrent Hand Memory & RAM Budget Governor | `v0.4.0-rc` | `v0.1.0-alpha`..`v0.5.0` |
| `BG-03` | Session Resume — Hibernation & Wake Fidelity | `v0.4.0-rc` | `v0.4.0-rc`, `v0.5.0` |
| `BG-04` | AXTree Token Compression, Delta Diff & Interactive Recall | `v0.4.0-rc` | `v0.1.0-alpha`..`v0.5.0` |
| `BG-05` | Zero-restart Takeover Frame Rate & Input/Control RTT | `v0.2.0-mvp` | `v0.2.0-mvp`..`v0.5.0` |
| `BG-06` | Engine Migration Fidelity Matrix (`Eco <-> Full`) | `v0.4.0-rc` | `v0.4.0-rc`, `v0.5.0` |
| `BG-07` | Proxy Enclave Leak Detection, Fail-Closed & Audit Overhead | `v0.5.0` | `v0.5.0` |

## Live Daemon Mode (`--mode daemon`) — Phase 4–6 Capabilities & Graceful Degradation

When running `--mode daemon` against a `sahasrad` instance that exposes the Phase 4–6 `/v1` control-plane endpoints, `runner.ts` measures all seven gates (`BG-01`..`BG-07`) live via `@sahasra/sdk`:

- **`BG-01` (Cold Start Latency & Eco Speedup)**: Measures Full Chromium `createHand` + `/docs` first compact snapshot (`chromium_cdp_ready_p95_ms`, `first_snapshot_p95_ms`) and probes `engine_mode: 'eco'` cold spawns across `warmup + rounds` to compute `eco_speedup_ratio` (Full P50 / Eco P50).
- **`BG-02` (Full vs Eco Steady-State RSS & Live RAM Governor)**: Captures `/stress` marginal RSS for a Full Hand (`single_hand_delta_rss_mb`, `oom_kills`), probes an Eco Hand on `/stress` (`eco_to_full_rss_ratio_pct`), and exercises live `GET /v1/governor/status`, dry-run `POST /v1/governor/enforce` (`dry_run: true`), and a two-hand LRU eviction probe (`bench-bg02-gov-1`, `bench-bg02-gov-2` with `dry_run: false` and `force_target_mb` set below observed `used_mb`) to measure real `governor_overshoot_pct` and `governor_response_ms`.
- **`BG-03` (Hibernation & Session Resume)**: Exercises live `POST /v1/hands/{id}/hibernate` -> zero-residual check (`hibernated_child_processes`, `hibernated_child_rss_mb`) -> `POST /v1/hands/{id}/resume` (`from_hibernate: true`) + full snapshot wake cycles across Full (`resume_full_p95_ms`) and Eco (`resume_eco_p95_ms`) Hands, recording real `cookie_url_recovery_pct` and `local_storage_recovery_pct`.
- **`BG-04` (Compact AXTree Compression & Delta Diff)**: Navigates all four offline fixtures, executes real `/act` mutations, and measures live compact snapshot token reduction, post-interaction diff reduction, and interactive handle recall.
- **`BG-05` (Zero-Restart Takeover, Live Screencast FPS & Human Input RTT)**: Measures live `POST /v1/hands/{id}/takeover` transitions (`takeover_ttff_p95_ms`), probes live `POST /v1/hands/{id}/input` pointer/key dispatch RTT (`input_rtt_p95_ms`, falling back cleanly to `POST /v1/hands/{id}/resume` RTT on HTTP `404`/`501`), and subscribes to `WS /v1/hands/{id}/stream` (`fps=24`, `quality=70`) over a ~500 ms Takeover window to compute real arrived-frame `focus_measured_fps`.
- **`BG-06` (Bidirectional `Eco <-> Full` Migration Matrix)**: Exercises live `POST /v1/hands/{id}/migrate` in both `eco -> full` and `full -> eco` directions across `/docs`, `/spa?state=filtered`, `/checkout?step=mfa`, and `/stress`, measuring `static_migration_success_pct`, `spa_route_fidelity_pct`, `auth_session_retention_pct`, and `indexeddb_warning_emitted_pct`.
- **`BG-07` (Enclave Proxy Fail-Closed & Audit Overhead)**: Measures live `GET /v1/audit` latency (`audit_overhead_p95_ms`) and exercises `POST /v1/enclaves/default/proxy/start` -> `GET .../proxy/status` -> live listener probe -> `POST .../proxy/stop` -> post-stop fail-closed probes with zero direct fallback (`fail_closed_block_rate_pct`, `fail_closed_escaped_bytes`).

### Honest Graceful `SKIP` Fallback (§4.1 Iron Rule)

Against older `v0.1.0-alpha` daemons or environments missing optional engines/harnesses, `live-daemon` mode **never fails or fabricates measurements**:

- **Missing `v0.2.0-mvp` Governor / Screencast / Input Endpoints (`404` / `501` / 0 Frames)**:
  - If `GET /v1/governor/status` or `POST /v1/governor/enforce` returns HTTP `404` or `501`, `BG-02` preserves its RSS probes and cleanly leaves `governor_overshoot_pct` and `governor_response_ms` as `SKIP` with an explicit diagnostic note.
  - If `POST /v1/hands/{id}/input` returns HTTP `404` or `501`, `BG-05` disables `/input` probing for remaining rounds and falls back cleanly to measuring `POST /v1/hands/{id}/resume` RTT for `input_rtt_p95_ms` with an explicit fallback note.
  - If `WS /v1/hands/{id}/stream` fails (e.g., `404`/`501`, connection refused, or unsupported UDS WebSocket) or yields `0` frames during the ~500 ms Takeover window, `BG-05` leaves `focus_measured_fps` as `SKIP` with an explicit diagnostic note rather than fabricating FPS.
- **Missing Phase 5/6 Endpoints (`404` / `501`)**: If `/hibernate`, `/migrate`, or `/v1/enclaves/{name}/proxy/*` returns HTTP `404` or `501`, the affected gate or sub-metrics cleanly record `SKIP` with an explicit diagnostic note (e.g., `BG-03` and `BG-06` degrade to `SKIP`, while `BG-07` still records `audit_overhead_p95_ms` and skips fail-closed checks).
- **Unavailable or Fallback Eco Engine**: If `createHand({ engine_mode: 'eco' })` fails (`400`/`404`/`501`/`503`/`BROWSER_NOT_FOUND`) or silently falls back to `engine_mode !== 'eco'`, Eco-dependent metrics (`eco_speedup_ratio`, `eco_to_full_rss_ratio_pct`, `resume_eco_p95_ms`) are left `SKIP` with an honest note.
- **External Hardware/Kernel/GUI Harnesses**: Metrics requiring external instrumentation (`grid6_desk_cpu_pct`, `dns_leak_queries`, `webrtc_non_proxied_candidates`, `strict_isolation_shared_cache_hit_pct`) remain `SKIP` in daemon CLI probes rather than being estimated.

## CLI Usage

Run all 7 gates in offline synthetic-harness mode (Markdown output):

```bash
bun run benchmarks/runner.ts --mode harness --gate all --warmup 1 --rounds 5
```

Run selected gates and emit JSON:

```bash
bun run benchmarks/runner.ts --mode harness --gate BG-01,BG-04 --warmup 1 --rounds 3 --format json
```

Write both JSON and Markdown reports to a file prefix:

```bash
bun run benchmarks/runner.ts --mode harness --gate all --format both --output benchmarks/results/local-harness
```

Run against a live `sahasrad` daemon over Unix Domain Socket:

```bash
bun run benchmarks/runner.ts --mode daemon --socket ~/.sahasra/run/sahasrad.sock --gate all
```

Run against a live `sahasrad` daemon over HTTP with bearer auth:

```bash
bun run benchmarks/runner.ts --mode daemon --base-url http://127.0.0.1:8787 --token "$SAHASRA_TOKEN" --gate BG-01,BG-04,BG-05,BG-07
```

Run tests:

```bash
bun test benchmarks/tests/benchmarks.test.ts
```

## Module Layout

- `fixtures/pages.ts` — Deterministic offline HTML pages (`static-docs`, `interactive-spa`, `auth-checkout`, `high-dom-stress`), unpruned AXTree JSON, compact `@hN:eM` snapshots, and mutated delta diffs.
- `fixtures/server.ts` — Local `Bun.serve` fixture HTTP server on `127.0.0.1:0` (zero external network access).
- `gates.ts` — Canonical `BG-01`..`BG-07` threshold definitions, milestone bindings, and `PASS`/`WARN`/`FAIL`/`SKIP` evaluator.
- `stats.ts` — Pure zero-dependency statistical summaries (`min`, `max`, `mean`, `p50`, `p95`, `p99`, `stddev`), `tokenReductionPct`, and offline approximate BPE-like `estimateTokens`.
- `reporter.ts` — Schema v1 JSON and GitHub-flavored Markdown report formatter with mandatory §4.1 Iron Rule disclaimers.
- `runner.ts` — CLI entrypoint and programmatic `runBenchmarks` orchestrator for `harness` and `daemon` modes.
- `bun-compat.d.ts` — Minimal standalone Bun/Node ambient declarations enabling `tsc --noEmit -p benchmarks/tsconfig.json` without `node_modules`.
- `head-to-head/` — Live head-to-head comparison harness ([README](head-to-head/README.md)) benchmarking Sahasra (`full` & `eco`) against Playwright MCP, Chrome DevTools MCP, Vercel `agent-browser`, and CUA/Vision screenshots across schema tax, cold start, snapshot tokens, interaction latency, and process-tree RSS memory ([`wave-k` latest](results/wave-k/head-to-head.md) · [`v1.3.2` baseline](results/v1.3.2/head-to-head.md)).
