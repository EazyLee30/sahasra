# Sahasra Benchmarks (`@sahasra/benchmarks`)

Zero-dependency TypeScript + Bun benchmark suite implementing the seven Verification Gates (`BG-01` through `BG-07`) specified in [docs/04-project-plan-and-roadmap.md](../docs/04-project-plan-and-roadmap.md#4-实测基准与质量门禁benchmark--verification-gates).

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
