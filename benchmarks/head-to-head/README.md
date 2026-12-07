# Sahasra Head-to-Head Browser Automation Benchmark

Reproducible, zero-dependency benchmark harness comparing **Sahasra** (`full` Chromium CDP & `eco` pure-Rust HTTP/AXTree) against:

- **Playwright MCP** (`@playwright/mcp`)
- **Chrome DevTools MCP** (`chrome-devtools-mcp`)
- **Vercel `agent-browser`**
- **CUA / Vision Screenshot Baseline** (`cua-driver mcp` schema + real 1280×720 headless Chrome PNG capture)

> [!IMPORTANT]
> **§4.1 Iron Rule**: Zero synthetic estimates. Every timing, byte size, token count, and OS process-tree RSS figure is measured live against local binaries and the deterministic offline fixture server (`../fixtures/server.ts` on `127.0.0.1:0`), stamped with host hardware, OS, binary versions, git SHA, and UTC timestamp. Unavailable contenders are recorded as `SKIP` / `N/A`.

## Suites

| Suite | What It Measures |
| :--- | :--- |
| **B1 — MCP Tool-Schema Context Tax** | `tools/list` count, JSON bytes, estimated tokens, and `initialize + tools/list` latency (CLI-first tools report `0` permanent MCP schema tokens). |
| **B2 — Cold Start + First Readable Snapshot (`/docs`)** | Wall-clock P50 / P95 / Mean latency from cold start to a verified readable snapshot on `/docs` (`1280×720`). Measures both Sahasra warm-daemon (normal workflow) and cold-daemon (worst-case from zero processes). |
| **B3 — Snapshot Payload & Token Efficiency** | Exact byte & estimated token payloads across `/docs`, `/spa`, `/checkout`, `/stress`, plus the post-interaction state update on `/spa` (`Live events: 1`). Includes Sahasra compact text, `include_text=true`, raw MCP JSON, and real 1280×720 PNG bytes + published vision-tile token costs. |
| **B4 — Multi-Step Interaction E2E Latency (`/spa`)** | Warm-page latency for `fill("Filter hands", "eco")` → `click("Increment Counter")` → observe updated state, asserting real DOM mutation `Live events: 0 -> 1`. |
| **B5 — Real OS Process-Tree RSS Memory** | Recursive `ps -axo pid,ppid,rss,command` MiB sums across 1 session, 5 concurrent sessions, and Sahasra post-hibernation reclamation (`hand_hibernate`). |

## Fairness & Methodology Rules

1. **No `npx` in timed loops**: `discoverBinaries()` resolves direct executables (`PATH`, `target/release/`, `~/.npm/_npx/*/node_modules/.bin/`) before any timer starts so Node/npm tools are never penalized by package-manager startup.
2. **Same local Chrome & viewport (`1280×720`)**: Every Chromium contender launches the exact same local Chrome binary with `--viewport` / `--viewport-size 1280x720` against the same offline `127.0.0.1` fixture server.
3. **Zero desktop hijacking**: `cua-driver` is never asked to take over the live host display; its MCP schema tax is measured directly while vision payload/capture timings use real headless Chrome 1280×720 PNG screenshots plus deterministic Claude/GPT-4o vision-tile formulas.
4. **Full process cleanup**: Every spawned daemon, MCP server, browser descendant tree, and `agent-browser` session is terminated in `finally` blocks.

## Running Locally

```bash
# Build optimized Sahasra release binaries first (recommended)
cargo build --release -p sahasra-cli -p sahasrad

# Run all 5 suites (1 warmup + 3 measured rounds) and write JSON + Markdown reports
bun run benchmarks/head-to-head/runner.ts \
  --warmup 1 \
  --rounds 3 \
  --output benchmarks/results/v1.3.2/head-to-head

# Run a single suite and print Markdown to stdout
bun run benchmarks/head-to-head/runner.ts --suites B1,B3 --warmup 0 --rounds 1
```

Optional environment overrides for contender binary paths:
`SAHASRA_BIN`, `SAHASRAD_BIN`, `SAHASRA_CHROMIUM_BIN`, `PLAYWRIGHT_MCP_BIN`, `CHROME_DEVTOOLS_MCP_BIN`, `AGENT_BROWSER_BIN`, `CUA_DRIVER_BIN`.

## Published Reference Runs

- [`wave-k` Post-Optimization Apple Silicon Reference Report](../results/wave-k/head-to-head.md) ([raw JSON](../results/wave-k/head-to-head.json)) — lean MCP schemas (`--profile core`), compact MCP wire payloads, parallel CDP + pipelined input, and omnibox/BFCache-trimmed Chromium pooling.
- [`v1.3.2` Baseline Apple Silicon Reference Report](../results/v1.3.2/head-to-head.md) ([raw JSON](../results/v1.3.2/head-to-head.json)) — pre-Wave-K baseline on the exact same machine and Chrome version.
