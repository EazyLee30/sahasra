# Sahasra Benchmarks (`@sahasra/benchmarks`)

Zero-dependency TypeScript + Bun benchmark suite implementing eight verification gates (`BG-01` through `BG-08`) specified in [docs/04-project-plan-and-roadmap.md](../docs/04-project-plan-and-roadmap.md#4-benchmark--verification-gates).

> [!CAUTION]
> **§4.1 Iron Rule (`synthetic-harness` vs `live-daemon`)**
>
> Per `docs/04-project-plan-and-roadmap.md` §4.1, **all historical target numbers are unverified hypotheses until measured on real Reference Machines**:
>
> - **`synthetic-harness` (`--mode harness`)**: Runs completely offline against the local fixture server (`127.0.0.1:0`) and protocol microbenchmarks. It does **NOT** launch Chromium, Obscura, Moli, or Lightpanda. It validates harness determinism, offline token-compression fixtures, and gate-evaluation logic only, and **MUST NOT** be quoted as real browser engine performance claims.
> - **`live-daemon` (`--mode daemon`)**: Connects to a running `sahasrad` control plane over Unix Domain Socket (`--socket`) or HTTP (`--base-url`) using `@sahasra/sdk`. Results are stamped with host hardware, OS, Bun version, timestamp, and git SHA, and apply strictly to that recorded configuration.

## Benchmark Gates (`BG-01`..`BG-08`)

| Gate | Focus | Primary Milestone | Binding Milestones |
| :--- | :--- | :---: | :--- |
| `BG-01` | Cold Start Latency (Chromium Full vs Eco Engine) | `v0.4.0-rc` | `v0.1.0-alpha`..`v0.5.0` |
| `BG-02` | Concurrent Hand Memory & RAM Budget Governor | `v0.4.0-rc` | `v0.1.0-alpha`..`v0.5.0` |
| `BG-03` | Session Resume — Hibernation & Wake Fidelity | `v0.4.0-rc` | `v0.4.0-rc`, `v0.5.0` |
| `BG-04` | AXTree Token Compression, Delta Diff & Interactive Recall | `v0.4.0-rc` | `v0.1.0-alpha`..`v0.5.0` |
| `BG-05` | Zero-restart Takeover Frame Rate & Input/Control RTT | `v0.2.0-mvp` | `v0.2.0-mvp`..`v0.5.0` |
| `BG-06` | Engine Migration Fidelity Matrix (`Eco <-> Full`) | `v0.4.0-rc` | `v0.4.0-rc`, `v0.5.0` |
| `BG-07` | Proxy Enclave Leak Detection, Fail-Closed & Audit Overhead | `v0.5.0` | `v0.5.0` |
| `BG-08` | Protocol and browser scheduler dispatch and handoff | `v1.1.0` | `v1.1.0` |

## Local Chromium run

Install Bun, Chrome and `sahasrad`. From the repository root run

```bash
bun run benchmarks/run-local.ts --warmup 1 --rounds 7 --format both --output benchmarks/results/local/gates
```

The wrapper reserves a loopback port, verifies the new daemon PID and Chromium driver, and removes the temporary home on exit. Set `SAHASRAD_BIN` and `SAHASRA_CHROMIUM_BIN` to select binaries explicitly. Use a dedicated idle daemon if invoking `runner.ts --mode daemon` yourself. The memory gate enforces an eviction and BG-07 starts a temporary proxy. The runner rejects active Hands and explicitly simulated drivers and leaves existing proxies alone.

### Interpreting live results

- **BG-01** measures Hand creation and a first snapshot. Eco processes static HTML without JavaScript.
- **BG-02** measures the daemon's per-Hand memory accounting and RAM governor. Whole process-tree RSS is covered by [B5](head-to-head/README.md). The daemon has no OS OOM event counter, so this check stays unmeasured.
- **BG-03** writes a different test cookie and localStorage value each round, then reads them in Chromium after hibernation and resume. A restored URL alone cannot establish that session state survived.
- **BG-04** compares real compact and delta snapshots with fixture HTML and a synthetic full-tree reference using the offline token estimator. For actual competitor output and optional exact text counts, use [B3](head-to-head/README.md).
- **BG-05** times takeover through receipt of the first nonempty WebSocket frame before display. It measures streaming FPS during one window and input RTT independently. HTTP control latencies remain separate. `grid6_streams_with_frames` counts distinct benchmark sockets that received a nonempty frame for the right Hand with positive dimensions and an advancing sequence number. `grid6_daemon_stream_cpu_pct` records process samples during this probe, including partial runs. The notes show stream coverage, early closes and errors.
  A PID from `pgrep` or `SAHASRA_BENCH_DESK_PID` only supplies the single-process `desk_candidate_cpu_pct` diagnostic. OS `ps` averaging varies by platform and excludes separate WebView processes. The benchmark opens its own streams and cannot confirm that a native Desk window rendered all six Hands. The `grid6_desk_cpu_pct` check therefore stays **SKIP** in the daemon and synthetic runners. The synthetic runner records its six loopback requests separately as `synthetic_grid6_loopback_cpu_pct`. Check individual results even if the other BG-05 thresholds pass.
- **BG-06** reads back the same-origin markers after a Full → Eco → Full cycle and checks URL retention and warnings. It does not test a signed-in service or HttpOnly cookies.
- **BG-07** sends POST requests through a running loopback proxy without an upstream. It compares HTTP blocks with the proxy's fail-closed counter and counts bytes delivered at the loopback destination. DNS, WebRTC and cache isolation need separate instrumentation.
- **BG-08** uses a loopback shop. Live mode gives each created schedule 15 seconds to reach handoff. Failed, cancelled, or timed-out handoffs fail the gate even during warmup, and completed measured samples stay in the report. A daemon without the schedules endpoint can skip the gate. Live mode converts daemon dispatch microseconds to milliseconds when available and accepts legacy millisecond telemetry. Missing dispatch samples or a zero median leave speedup skipped. Client end-to-end handoff and script latency are separate.

A gate can pass with skipped checks. Inspect individual results in the Markdown and JSON output. Missing endpoints, an unavailable Eco engine or absent telemetry are reported as skipped. The JSON includes auxiliary measurements outside the gate thresholds.

## CLI Usage

Run all 8 gates in offline synthetic-harness mode (Markdown output):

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
- `gates.ts` — Canonical `BG-01`..`BG-08` threshold definitions, milestone bindings, and `PASS`/`WARN`/`FAIL`/`SKIP` evaluator.
- `stats.ts` — Pure zero-dependency statistical summaries (`min`, `max`, `mean`, `p50`, `p95`, `p99`, `stddev`), `tokenReductionPct`, and offline approximate BPE-like `estimateTokens`.
- `reporter.ts` — Schema v1 JSON and GitHub-flavored Markdown report formatter with mandatory §4.1 Iron Rule disclaimers.
- `runner.ts` — CLI entrypoint and programmatic `runBenchmarks` orchestrator for `harness` and `daemon` modes.
- `bun-compat.d.ts` — Minimal standalone Bun/Node ambient declarations enabling `tsc --noEmit -p benchmarks/tsconfig.json` without `node_modules`.
- `head-to-head/` — [Cross-tool measurements and reproduction guide](head-to-head/README.md).
