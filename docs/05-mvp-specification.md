# 05 — Sahasra MVP Specification (Weeks 1–6)

> **SAHASRA — The Agent Runtime for the Web. One mind. A thousand hands. Local-first. Multi-engine. Agent-agnostic.**
>
> This document defines the exact engineering contract for Sahasra's first 6 weeks (Phase 1 Runtime → Phase 2 Swarm → Phase 3 Control Deck), covering MVP scope boundaries, CLI command interfaces, the MCP tool protocol, the local control plane UDS/HTTP/WS protocol, core state machines and the Zero-restart Takeover sequence, Control Deck / TUI interaction specifications, and the Day-1 engineering bootstrap and first vertical slice acceptance checklist.

| Document Attribute | Description |
| :--- | :--- |
| **Applicable Phase** | Weeks 1–6 (Core MVP Loop: Phase 1 Runtime + Phase 2 Swarm + Phase 3 Control Deck) |
| **Target Audience** | Core engineering (Rust / Tauri), external Agent integrators (Claude Code / Codex / OpenClaw) |
| **Daemon Positioning** | `sahasrad` = **Runtime Supervisor / Control Plane** (not a Hypervisor) |
| **Related Documents** | [01 Project Charter and Positioning](./01-project-charter-and-positioning.md) · [02 Architecture and Domain Design](./02-architecture-and-domain-design.md) · [03 Tech Stack and ADRs](./03-tech-stack-and-adrs.md) · [04 Project Plan and Roadmap](./04-project-plan-and-roadmap.md) |

---

## 1. MVP Scope Definition (Weeks 1–6 Core Loop)

Sahasra adopts a **roadmap-inversion strategy**: rather than getting bogged down in heavy proxy lockdown or building a custom browser engine during the first 6 weeks, it prioritizes delivering the most distinctive end-to-end loop first — **Swarm Runtime + Agent-Agnostic MCP + Visual Swarm Grid with Zero-restart Takeover**.

### 1.1 In-Scope (P0 Must-Have, Weeks 1–6)

| Capability Domain | Phase | Core Crates / Apps | MVP Deliverables & Acceptance Criteria |
| :--- | :---: | :--- | :--- |
| **Control Plane & Supervision (`sahasrad`)** | W1–2 | `sahasrad`, `sahasra-core`, `sahasra-vault` | Single-machine asynchronous Rust daemon (Runtime Supervisor / Control Plane) listening on `~/.sahasra/sahasrad.sock` (mode `0600`), providing an Axum HTTP/WS API, SQLite WAL state persistence, and clean zero-orphan process teardown on exit. |
| **Hand Lifecycle & Basic Enclave Isolation** | W1–2 | `sahasra-runtime`, `sahasra-core` | Isolated User Data Dir / Profile per Enclave; supports Hand creation, launch, navigation, snapshots, actions, pause/resume, hibernation (Session Resume), and closure; supports foundational permission policies `autonomous` / `supervised` / `human_only`. |
| **Chromium Full Engine Driver** | W1–2 | `sahasra-proto` | First `full` engine driver (Chromium CDP) implemented against the pluggable `BrowserDriver` trait; supports compact AXTree snapshots, Short Handles (`@h3:e14`), Delta Diff (`--diff`), and `hand_batch` macro execution. |
| **Swarm Concurrent Scheduling** | W3–4 | `sahasra-swarm` | `sahasra swarm` Scatter-Gather concurrent executor; supports `--concurrency`, TOML task manifests, timeouts and retries, and structured aggregated result output. |
| **Agent-Agnostic MCP Server** | W3–4 | `sahasrad`, `sahasra-cli` | `sahasra mcp` (built on `rmcp`, bridging stdio to the `sahasrad` UDS), exposing 10 core tools to Claude Code / Codex / OpenClaw while enforcing Enclave policy boundaries. |
| **Global RAM Governor & Budget Scheduling** | W3–4 | `sahasra-runtime` | Powered by `sysinfo` and OS process RSS sampling; supports global RAM budget caps, soft/hard watermark alerts (70% / 85%), new-Hand admission control, and automatic hibernation of idle Hands. |
| **Terminal Dashboard (`sahasra top`)** | W4–5 | `sahasra-cli` | Real-time Ratatui terminal monitoring UI displaying active Hands, RAM budget, Swarm progress, and live event streams, with `g` / `p` / `h` / `q` hotkeys. |
| **Control Deck (Swarm Grid + Takeover)** | W5–6 | `apps/sahasra-desk` | `Sahasra Desk` built with Tauri v2 + React; supports 2×2 / 3×3 / 4×4 live thumbnail grids (CDP Screencast), color-coded virtual cursors and click ripples, **Zero-restart Takeover**, and seamless handback via `Esc` / `sahasra resume`. |

### 1.2 Out-of-Scope (Explicitly Deferred to Phases 4–6, Weeks 7–12+)

The following capabilities are **not implemented** in the MVP. Only extension points are reserved in the CLI subcommands, TOML schemas, and the `BrowserDriver` trait to avoid rework:

| Deferred Capability | Target Phase | Rationale & Architectural Constraints | MVP Forward-Compatibility Reservation |
| :--- | :---: | :--- | :--- |
| **DAG Orchestration (`sahasra orchestrate`) & CLI Hand (`sahasra exec` / `env`)** | Phase 4 (W7–8) | Extend to `petgraph` DAGs, unified terminal process injection, and complex human approval gates only after single-type Browser Hands and Swarm concurrency are stable. | `HandKind` enum reserves `Browser \| Cli`; CLI retains subcommand placeholders. |
| **Multi-Engine Eco Mode (Obscura / Moli / Lightpanda) & Engine Migration** | Phase 5 (W9–10) | Lightweight engines vary widely in real-world web compatibility, and **Lightpanda defaults to AGPL-3.0-only**, so it must be isolated as an out-of-process standalone binary rather than statically linked into the main binary. | `BrowserDriver` trait and `--engine <full\|eco>` flag reserved; `deny.toml` blocks transitive AGPL dependencies. |
| **L1–L3 Proxy Enclave (Loopback Proxy Multiplexing, OS Network Isolation, Shared CDN Cache)** | Phase 6 (W11–12+) | Environment variables and loopback proxies alone cannot guarantee 100% non-bypass for child processes; Linux requires Network Namespaces / nftables, while macOS is constrained by Network Extension entitlements and distribution rules. Its honest positioning is enterprise/workspace network policy and traffic auditing, not "anti-ban / device spoofing." | `enclave.toml` reserves the `[network]` section and `strict_isolation` field (MVP validates schema only; no proxy interception enabled). |
| **Human Multi-Cursor Semantic Multi-Window Sync (`sahasra sync`)** | Phase 6 (W11–12+) | Cross-page DOM semantic alignment, template variables (`{{email}}`/`{{totp}}`), and action jitter (`--jitter`) depend on a mature event bus and risk-control isolation policies. | `enclave.toml` reserves the `allow_multi_cursor = false` safe default flag; CLI reserves the `sahasra sync` placeholder. |
| **Camoufox Engine Extension, Commercial Cloud Sync & Team Billing** | Post-W12 | Later-stage ecosystem and Open-Core commercialization capabilities that do not block single-machine local loop validation. | — |

### 1.3 Two-Dimensional Orthogonal Execution Model & Three State Transition Mechanisms

Sahasra rejects ambiguous "dual-gear" descriptions in favor of a strict **Engine Mode × Interaction Mode** two-dimensional orthogonal model:

| Engine Mode \ Interaction Mode | `headless` (Autonomous Headless Execution) | `observe` (Live Read-Only Visual Monitoring) | `takeover` (Human Interactive Takeover, Agent Frozen) |
| :--- | :--- | :--- | :--- |
| **`full` (Chromium via CDP)** | **MVP P0 Supported** (default) | **MVP P0 Supported** (low-FPS CDP Screencast) | **MVP P0 Supported** (Zero-restart Takeover, high-FPS + input passthrough) |
| **`eco` (Obscura / Moli / Out-of-Process Lightpanda)** | Supported in Phase 5 | Optional in Phase 5 per driver capability | In-place takeover unsupported; requires Engine Migration to `full` |

Three state transition mechanisms must be strictly distinguished and must never be conflated in documentation, logs, or UI:

1. **Zero-restart Takeover (Same-Engine Zero-Restart Takeover — Core MVP)**: Occurs exclusively within the `full` engine (`Running[Headless/Observe] <-> Paused[Takeover]`). It never closes the Chromium process, reloads the page, or loses JS heap state, DOM state, form drafts, or WebSocket connections; handoff is accomplished by freezing the Agent command queue and enabling CDP Screencast plus `Input.dispatch*` event passthrough.
2. **Engine Migration (Cross-Engine Best-Effort Migration — Phase 5)**: When switching between `eco` and `full`, `sahasra-vault` exports the URL, Cookies, and `localStorage` and reloads them in the target engine. **Explicit boundary**: this migration is best-effort and is **not equivalent** to seamlessly cloning full JS runtime heap state, `sessionStorage`, complex `IndexedDB` state, or in-memory WebSocket sessions.
3. **Session Resume (Hibernation Checkpoint Recovery — MVP Supported)**: When a Hand enters `Hibernated` due to an idle timeout, RAM Governor eviction, or manual hibernation, its current URL, on-disk Enclave Profile state, and encrypted session checkpoint are persisted to SQLite WAL, and the browser process is terminated to reclaim memory; on resume, the engine process is relaunched and restored from the checkpoint.

### 1.4 Pragmatic Metrics & Benchmark Gates

The MVP makes no unconditional commitments to unmeasured hardware or engine metrics (for example, fixed 30 MB memory usage, 100 ms startup, fixed 80%–90% token savings, or absolute 0 MB hibernation are not used as hard external claims). All key performance targets are measured and verified during development via **Benchmark Gates**:

| Gate Milestone | Measured Metrics | Recording & Verification Method |
| :--- | :--- | :--- |
| **W2 Gate** | Single Chromium Hand cold-start latency, idle RSS, raw AXTree size vs. compact snapshot size vs. Delta Diff size on representative pages | Local Apple Silicon benchmark script outputs a JSON report recorded as the version baseline |
| **W4 Gate** | Aggregate RSS curve under `concurrency = 6` Swarm load, RAM Governor auto-hibernation response latency at watermark, MCP round-trip latency | 6-task standard regression suite stress test |
| **W6 Gate** | CPU/GPU utilization under a 3×3 Swarm Grid, end-to-end Screencast frame latency, Zero-restart Takeover input echo latency | Live `Sahasra Desk` (Tauri) recording + telemetry sampling |

---

## 2. MVP CLI Contract Specification (`sahasra`)

The CLI is compiled from `crates/sahasra-cli` into a single binary `sahasra`, communicating with `sahasrad` by default over a Unix Domain Socket (`~/.sahasra/sahasrad.sock`).

### 2.1 Global Options, JSON Envelope & Exit Codes

**Global Options (applicable to all subcommands)**:

| Option | Type / Default | Description |
| :--- | :--- | :--- |
| `--socket <PATH>` | `~/.sahasra/sahasrad.sock` (overridable via `SAHASRA_SOCKET`) | Path to the `sahasrad` Unix Domain Socket |
| `--json` | `bool` (`false`) | Emit stable, machine-readable single-object JSON or NDJSON for scripts and external tools |
| `-q, --quiet` | `bool` (`false`) | Output only essential results or error messages |
| `-v, --verbose` | `count` (`0`) | Increase log verbosity (`-v` debug, `-vv` trace); logs are written to `stderr` |
| `--no-color` | `bool` (`false`) | Disable ANSI color output (also honors the `NO_COLOR` environment variable) |

**Unified JSON Envelope (when `--json` is enabled)**:

```json
{
  "ok": true,
  "data": { "...": "..." },
  "error": null,
  "meta": {
    "request_id": "req_01JEV7M9X2K8P4",
    "daemon_version": "0.1.0-alpha",
    "timestamp": "2026-12-01T14:40:00.123Z"
  }
}
```

On failure, `ok` is `false`, `data` is `null`, and `error` follows a fixed schema:

```json
{
  "ok": false,
  "data": null,
  "error": {
    "code": "BUDGET_EXCEEDED",
    "message": "RAM budget 4096 MiB would be exceeded by launching hand 'research'",
    "hint": "Hibernate an idle hand with `sahasra hand hibernate <id>` or raise `--ram-budget`.",
    "retryable": true
  },
  "meta": {
    "request_id": "req_01JEV7M9X2K8P5",
    "daemon_version": "0.1.0-alpha",
    "timestamp": "2026-12-01T14:40:02.456Z"
  }
}
```

**Unified Exit Codes**:

| Exit Code | Constant Name | Meaning |
| :---: | :--- | :--- |
| `0` | `EXIT_OK` | Command succeeded |
| `1` | `EXIT_RUNTIME_ERR` | General runtime error or unexpected internal exception |
| `2` | `EXIT_USAGE_OR_CONFIG` | Invalid CLI arguments, TOML validation failure, or invocation of a reserved subcommand not enabled in MVP |
| `3` | `EXIT_DAEMON_UNREACHABLE` | `sahasrad` is not running or UDS permission/connection failed |
| `4` | `EXIT_NOT_FOUND` | Specified Hand, Swarm, or Enclave does not exist |
| `5` | `EXIT_BUDGET_REJECTED` | Global RAM budget or maximum concurrency slots exceeded, and automatic reclamation could not free sufficient headroom |
| `6` | `EXIT_POLICY_OR_TAKEOVER` | Triggered `supervised` policy interception, `human_only` denial, or target Hand is currently locked in Takeover |
| `7` | `EXIT_ENGINE_TIMEOUT` | Browser process launch timeout, CDP disconnect, or page navigation/action timeout |
| `130` | `EXIT_SIGINT` | User-initiated interrupt via `SIGINT` / `Ctrl+C` |

---

### 2.2 Specification of the 7 Core MVP Commands

#### Command 1: `sahasra start` — Start the `sahasrad` Control Plane

```sh
sahasra start [--foreground] [--ram-budget <SIZE>] [--max-hands <N>] [--config <PATH>] [--socket <PATH>]
```

| Parameter | Default | Description |
| :--- | :--- | :--- |
| `--foreground` | `false` | Run in the foreground (logs stream directly to `stderr`, suitable for debugging and systemd/launchd supervision); defaults to daemonized background startup and waits until the health check passes |
| `--ram-budget <SIZE>` | 50% of system available RAM (capped at `4GiB` by default) | Global RSS budget across browser processes (accepts units such as `2048MiB`, `4GiB`) |
| `--max-hands <N>` | `12` | Maximum number of concurrently active (non-hibernated) Hands on a single machine |
| `--config <PATH>` | `~/.sahasra/config.toml` | Path to the global configuration file |

- **Companion helper commands (Daemon management group)**: `sahasra status` (prints PID, uptime, RAM budget, and Hand counts), `sahasra stop [--force]` (gracefully shuts down all Hands and the daemon).
- **Standard output example**:
  ```text
  sahasrad started (pid 48210)
    socket     : /Users/alice/.sahasra/sahasrad.sock (0600)
    ram_budget : 4096 MiB (soft 70% / hard 85%)
    max_hands  : 12
    engine     : full (Chromium 131.0.6778.85)
  ```
- **JSON output example (`--json`)**:
  ```json
  {
    "ok": true,
    "data": {
      "pid": 48210,
      "socket": "/Users/alice/.sahasra/sahasrad.sock",
      "ram_budget_mb": 4096,
      "max_hands": 12,
      "available_engines": ["full"]
    },
    "error": null,
    "meta": { "request_id": "req_01", "daemon_version": "0.1.0-alpha", "timestamp": "2026-12-01T14:40:00Z" }
  }
  ```
- **Common exit codes**: `0` (started, or idempotent success if already running and healthy), `2` (invalid configuration), `1` (socket already in use or bind failure).

---

#### Command 2: `sahasra hand create` — Create and Launch a Hand

```sh
sahasra hand create --name <NAME> \
  [--enclave <ENCLAVE>] \
  [--engine <full|eco>] \
  [--interaction <headless|observe>] \
  [--policy <autonomous|supervised|human_only>] \
  [--url <URL>] \
  [--ram-limit <SIZE>] \
  [--idle-timeout <DUR>]
```

| Parameter | Default | Description |
| :--- | :--- | :--- |
| `--name <NAME>` | Auto-generated (e.g., `hand-01`) | Unique human-readable name (alphanumeric and hyphens) |
| `--enclave <ENCLAVE>` | `default` | Bound Enclave Profile (maps to `~/.sahasra/enclaves/<enclave>/`); if absent and `--strict` is not set, initialized from the default template |
| `--engine <full\|eco>` | `full` | Engine mode; **only `full` is enabled in the MVP** — passing `eco` explicitly fails with `ENGINE_NOT_ENABLED_IN_MVP` (exit code `2`) |
| `--interaction <headless\|observe>` | `headless` | Initial interaction mode (`observe` immediately starts a low-FPS Screencast for Control Deck monitoring) |
| `--policy <autonomous\|supervised\|human_only>` | Inherited from Enclave config (default `autonomous`) | Override the permission policy for this session |
| `--url <URL>` | `about:blank` | Initial URL to navigate to immediately after launch |
| `--ram-limit <SIZE>` | `1024MiB` | Per-Hand soft memory warning threshold |
| `--idle-timeout <DUR>` | `15m` | Idle auto-hibernation duration (`0s` disables) |

- **Companion lifecycle commands in the same group**: `sahasra hand list`, `sahasra hand inspect <hand>`, `sahasra hand hibernate <hand>`, `sahasra hand close <hand>`.
- **Standard output example**:
  ```text
  created hand h1 (name: research)
    enclave     : default
    engine      : full (Chromium CDP)
    interaction : headless
    policy      : autonomous
    state       : Running
    url         : https://example.com
  ```
- **JSON output example (`--json`)**:
  ```json
  {
    "ok": true,
    "data": {
      "hand_id": "h1",
      "uuid": "019381a4-7b2c-7e11-9a10-4f88c2100a01",
      "name": "research",
      "enclave": "default",
      "engine_mode": "full",
      "interaction_mode": "headless",
      "policy": "autonomous",
      "state": "Running",
      "url": "https://example.com",
      "rss_mb": 142
    },
    "error": null,
    "meta": { "request_id": "req_02", "daemon_version": "0.1.0-alpha", "timestamp": "2026-12-01T14:40:05Z" }
  }
  ```
- **Common exit codes**: `0`, `2` (`eco` requested or invalid policy), `3` (daemon not running), `5` (RAM budget or `max_hands` exceeded), `7` (Chromium launch or initial navigation timeout).

---

#### Command 3: `sahasra swarm` — Concurrent Scatter-Gather Task Execution

```sh
sahasra swarm --concurrency <N> --task <FILE.toml> \
  [--ram-budget <SIZE>] \
  [--timeout <DUR>] \
  [--retry <N>] \
  [--out <FILE>] \
  [--watch]
```

| Parameter | Default | Description |
| :--- | :--- | :--- |
| `--concurrency <N>` | `4` | Number of concurrent Hand execution slots (dynamically bounded by `sahasrad`'s global `max_hands` and RAM budget) |
| `--task <FILE.toml>` | **Required** | Path to the Swarm task manifest (may reside under `~/.sahasra/swarms/<name>.toml` or any path) |
| `--ram-budget <SIZE>` | Inherited from daemon budget | Sub-budget cap allocated to this Swarm run |
| `--timeout <DUR>` | `5m` | Default timeout per subtask |
| `--retry <N>` | `1` | Number of automatic retries for subtasks encountering recoverable engine or network errors |
| `--out <FILE>` | `stdout` only | Write aggregated results to the specified JSON or Markdown file |
| `--watch` | `true` (on a TTY) | Stream live progress and exit once all subtasks finish; `--no-watch` submits and immediately returns `swarm_id` |

**Minimal MVP `tasks.toml` Contract Example**:

```toml
[swarm]
name = "competitor-pricing-scan"
default_enclave = "research"
engine = "full"
policy = "autonomous"
interaction = "observe"

[[tasks]]
id = "t1"
name = "vendor-a"
url = "https://vendor-a.example.com/pricing"
steps = [
  { action = "wait", selector = "main", timeout_ms = 5000 },
  { action = "snapshot", mode = "full" }
]

[[tasks]]
id = "t2"
name = "vendor-b"
url = "https://vendor-b.example.com/pricing"
steps = [
  { action = "wait", selector = "main", timeout_ms = 5000 },
  { action = "snapshot", mode = "full" }
]
```

- **Standard output example**:
  ```text
  swarm sw_01JEV7P2 (competitor-pricing-scan)  concurrency=6  budget=4096MiB
  [1/2] t1 (h1:vendor-a)  DONE   2.1s  rss=158MiB
  [2/2] t2 (h2:vendor-b)  DONE   2.4s  rss=164MiB
  summary: 2 succeeded, 0 failed, 0 paused (elapsed 2.5s)
  ```
- **JSON output example (`--json`)**: `--json --no-watch` returns `{ "swarm_id", "status", "total_tasks" }`; `--json --watch` returns the aggregated object upon completion (containing `swarm_id`, `status`, `counts: { succeeded, failed, cancelled, paused }`, and `results: [...]`).
- **Common exit codes**: `0` (all subtasks succeeded), `1` (some or all subtasks failed; details in output), `2` (TOML parse error), `5` (insufficient budget to start even minimum concurrency 1), `6` (one or more subtasks awaiting human Takeover exceeded the wait limit).

---

#### Command 4: `sahasra top` — Ratatui Live Terminal Control Dashboard

```sh
sahasra top [--refresh-ms <MS>] [--filter <STATE|SWARM_ID>] [--no-alt-screen]
```

| Parameter | Default | Description |
| :--- | :--- | :--- |
| `--refresh-ms <MS>` | `500` | Local UI refresh interval (events remain driven in real time over WebSocket) |
| `--filter <EXPR>` | All | Display only Hands matching a state (e.g., `Paused`) or a specific `swarm_id` |
| `--no-alt-screen` | `false` | Disable the terminal alternate screen buffer (useful for testing and screen recording) |

- **Output mode**: Full-screen interactive TTY TUI (see Section 6.2 for detailed layout and `g` / `p` / `h` / `q` keybindings). When `--json` is passed, degrades to a single non-interactive snapshot output for monitoring scripts (equivalent to `GET /v1/hands` + `GET /v1/metrics/budget`).
- **Exit codes**: `0` (clean exit via `q`), `3` (`sahasrad` unreachable), `130` (`Ctrl+C`).

---

#### Command 5: `sahasra takeover` — Trigger Zero-restart Takeover for Human Intervention

```sh
sahasra takeover <HAND_ID_OR_NAME> [--reason <TEXT>] [--open-desk] [--timeout <DUR>] [--wait]
```

| Parameter | Default | Description |
| :--- | :--- | :--- |
| `<HAND_ID_OR_NAME>` | **Required** | Target Hand Short Handle ID (e.g., `h3`), name (e.g., `hand-03`), or UUID |
| `--reason <TEXT>` | `"manual cli takeover"` | Takeover reason recorded in the audit log and displayed in the Control Deck banner |
| `--open-desk` | `false` | Automatically launch or focus `Sahasra Desk` (`apps/sahasra-desk`) and enter the focused viewport for this Hand |
| `--timeout <DUR>` | `0s` (no timeout) | Emit a reminder event if not resumed within this duration (never forcibly hands control back to the Agent) |
| `--wait` | `false` | Block the current terminal until a human completes `sahasra resume` from Desk or another terminal |

- **Standard output example**:
  ```text
  takeover acquired on h3 (hand-03)
    state            : Paused (Takeover)
    agent_queue      : frozen (1 pending command held)
    zero_restart     : true (Chromium pid 48312 preserved)
    next             : interact in Control Deck, then press Esc or run `sahasra resume hand-03`
  ```
- **JSON output example (`--json`)**: Returns `{ "hand_id": "h3", "state": "Paused", "pause_reason": "Takeover", "takeover_token": "tk_01JEV8", "agent_queue_frozen": true, "screencast_ws": "/v1/hands/h3/stream" }`.
- **Common exit codes**: `0`, `4` (Hand not found), `6` (takeover lock already held by another operator, or engine is in a non-takeoverable state).

---

#### Command 6: `sahasra resume` — Hand Back Control or Resume from Hibernation

```sh
sahasra resume <HAND_ID_OR_NAME> [--snapshot] [--note <TEXT>] [--from-hibernate]
```

| Parameter | Default | Description |
| :--- | :--- | :--- |
| `<HAND_ID_OR_NAME>` | **Required** | Target Hand short ID, name, or UUID |
| `--snapshot` | `true` | Capture a fresh page AXTree snapshot and increment `snapshot_rev` before resuming, preventing the Agent from acting on stale pre-takeover handles |
| `--note <TEXT>` | None | Brief human handoff note for the Agent (e.g., `"2FA login completed, now on dashboard"`), returned via MCP to any waiting Agent |
| `--from-hibernate` | Auto-detected | Triggers Session Resume when the target is `Hibernated`, relaunching the engine and restoring the checkpoint |

- **Standard output example**:
  ```text
  resumed hand h3 (hand-03)
    transition   : Paused(Takeover) -> Running(Headless)
    url          : https://app.example.com/dashboard
    snapshot_rev : 14 (refreshed)
    agent_queue  : unfrozen
  ```
- **JSON output example (`--json`)**: Returns `{ "hand_id": "h3", "previous_state": "Paused", "state": "Running", "url": "https://app.example.com/dashboard", "snapshot_rev": 14, "human_note": "2FA login completed" }`.
- **Common exit codes**: `0`, `4` (Hand not found), `7` (failed to relaunch engine during resume from hibernation).

---

#### Command 7: `sahasra mcp` — Launch the Agent-Agnostic MCP Bridge Server

```sh
sahasra mcp [--transport <stdio>] [--socket <PATH>] [--enclave-allow <LIST>] [--read-only] [--client-name <NAME>]
```

| Parameter | Default | Description |
| :--- | :--- | :--- |
| `--transport <stdio>` | `stdio` | MVP uses standard `stdio` transport exclusively (natively compatible with Claude Code / Codex / OpenClaw MCP loading); `sse` / Streamable HTTP is deferred to a later release |
| `--socket <PATH>` | `~/.sahasra/sahasrad.sock` | Upstream `sahasrad` UDS path |
| `--enclave-allow <LIST>` | All non-`human_only` Enclaves | Comma-separated allowlist (e.g., `research,staging`) restricting which Enclaves are visible to this Agent session |
| `--read-only` | `false` | Read-only observation mode (permits only `hand_list`, `hand_snapshot`, and `swarm_status`; blocks write actions and navigation) |
| `--client-name <NAME>` | Auto-extracted from MCP `initialize.clientInfo.name` | Agent label shown on the Control Deck virtual cursor pill (e.g., `claude-code`, `codex`) |

- **Output mode**: `stdout` is strictly reserved for JSON-RPC 2.0 MCP protocol frames; all diagnostic logs are forced to `stderr` and never pollute `stdout`.
- **External Agent integration config example (generic Claude Code / Codex MCP JSON)**:
  ```json
  {
    "mcpServers": {
      "sahasra": {
        "command": "sahasra",
        "args": ["mcp", "--client-name", "claude-code"]
      }
    }
  }
  ```
- **Common exit codes**: `0` (clean exit when client closes stdin), `3` (unable to connect to `sahasrad` during startup handshake).

---

### 2.3 Reserved Command Syntax for Phases 4–6 (Forward Compatibility)

To keep the scripting namespace stable, the MVP CLI parser registers the following 4 reserved subcommands (marked `experimental / planned`). Invoking them during the MVP prints an explicit roadmap message and returns `NOT_IMPLEMENTED_IN_MVP` with exit code `2`:

| Reserved Command | Reserved Syntax | Target Phase | Responsibility |
| :--- | :--- | :---: | :--- |
| **`sahasra orchestrate`** | `sahasra orchestrate --dag <workflow.toml> [--resume <run-id>] [--approve <node-id>]` | Phase 4 (W7–8) | `petgraph` DAG-based hybrid Browser + CLI workflow orchestration, per-node checkpoint resume, and human approval gates. |
| **`sahasra exec`** | `sahasra exec --enclave <name> [--hand <id>] -- <cmd> [args...]` | Phase 4 (W7–8) | Execute a CLI Hand / terminal subcommand within the unified runtime environment of a specified Enclave. |
| **`sahasra env`** | `eval "$(sahasra env <name> [--shell <zsh\|bash\|fish>])"` | Phase 4 (W7–8) | Emit shell export statements for proxy settings, environment variables, and session context bound to a specified Enclave. |
| **`sahasra sync`** | `sahasra sync --hands <h1,h2,...> [--leader <h1>] [--jitter <ms>] [--vars <file.toml>]` | Phase 6 (W11–12+) | Human Multi-Cursor semantic multi-window synchronization (supports `{{email}}`/`{{totp}}` template variables and obeys the `allow_multi_cursor` safety switch). |

---

## 3. MCP Toolset Specification (`sahasra mcp`)

### 3.1 Architectural Boundaries & Security Invariants

- **Stateless thin bridge**: `sahasra mcp` never owns browser child processes directly. Built on `rmcp`, it translates external Agent MCP `tools/call` requests into `sahasrad` UDS calls while forwarding `clientInfo.name` to `sahasrad` for Control Deck virtual cursor attribution and auditing.
- **Hard policy isolation**:
  - Enclaves with `policy = "human_only"` and all Hands inside them are **completely invisible** to MCP (`hand_list` filters them out automatically; direct access by ID returns `POLICY_FORBIDDEN` without leaking URLs, titles, or DOM content).
  - When a Hand with `policy = "supervised"` matches `pause_on_urls` or a high-risk action (such as form submission or a checkout/payment button), `sahasrad` automatically freezes the queue and returns `POLICY_TAKEOVER_REQUIRED`, instructing the Agent to ask a human to take over.

### 3.2 Short Handles (`@h3:e14`), Delta Diff & Batch Conventions

1. **Stable Short Handle format `@h<hand_seq>:e<elem_seq>`**:
   - `h<hand_seq>`: Monotonically increasing logical Hand short ID within the `sahasrad` runtime session (e.g., `h1`, `h2`, `h3`), eliminating the token overhead of repeating 36-character UUIDs in LLM context.
   - `e<elem_seq>`: Incrementing integer index assigned during `sahasra-proto`'s compact AXTree pass for each interactive or semantically significant node (e.g., `e14`), bound to Chromium's underlying `backendDOMNodeId` and tagged with `snapshot_rev`.
   - **Stale Ref Protection**: Clients pass `@h3:e14` (and optionally `expected_rev`) to `hand_act`. If the page navigated or the DOM node was unmounted, the driver returns `STALE_ELEMENT_REF` along with the latest `snapshot_rev`, forbidding silent clicks on wrong coordinates.
2. **Compact AXTree Snapshots & Delta Diff**:
   - `mode = "full"`: Returns compact indented text with invisible elements and pure layout wrappers pruned. Example:
     ```text
     [hand=h3 rev=12 url="https://shop.example.com/checkout" title="Checkout"]
     @h3:e1  heading "Order Summary"
     @h3:e4  textbox "Promo code" value=""
     @h3:e5  button "Apply"
     @h3:e14 button "Place Order" [supervised-guard]
     ```
   - `mode = "diff"`: Compares against the previous successful snapshot cursor (or an explicit `since_rev`), emitting only changed lines (`+` added, `-` removed, `~` attribute modified):
     ```text
     [hand=h3 diff=12->13 url="https://shop.example.com/checkout"]
     ~ @h3:e4 textbox "Promo code" value="SAVE10"
     + @h3:e18 status "Discount -$10.00 applied"
     ```
   - When no structural interactive change has occurred, returns `changed: false` with an empty `diff`, substantially reducing redundant LLM retries and context bloat.
3. **Batch Macro Execution**: Allows an Agent to submit 1–20 atomic steps (e.g., `fill` → `fill` → `click` → `wait`) in a single `hand_batch` call, executed sequentially and locally by `sahasrad` with a single consolidated Delta Diff returned at the end to minimize model round-trips.

### 3.3 Complete Contract for the 10 MVP MCP Tools

| # | Tool Name | Primary Purpose |
| :-: | :--- | :--- |
| 1 | `hand_create` | Create a new Browser Hand (MVP uses `full` engine exclusively) |
| 2 | `hand_list` | List all Hands visible to the current Agent along with status and resource summary |
| 3 | `hand_navigate` | Navigate to a target URL, supporting back/forward/reload and load-state waits |
| 4 | `hand_snapshot` | Capture a full compact AXTree snapshot or incremental Delta Diff (including `@hN:eM` handles) |
| 5 | `hand_act` | Execute an atomic interaction on a Short Handle (click, fill, type, press, select, hover, scroll, wait, etc.) |
| 6 | `hand_batch` | Locally execute a sequential action macro and return the final state / Delta Diff |
| 7 | `swarm_run` | Submit a multi-target concurrent task batch (Scatter-Gather) |
| 8 | `swarm_status` | Query progress, per-Hand status, and aggregated results for a Swarm |
| 9 | `hand_request_takeover` | Proactively suspend the Hand and request human takeover (login / MFA / payment / sensitive approval) |
| 10 | `hand_close` | Close a Hand to release resources, or switch to `hibernate` for Session Resume hibernation |

Exact input/output schemas for each tool follow:

#### 1. `hand_create`
- **Input**:
  ```json
  {
    "name": "research-docs",
    "enclave": "default",
    "engine": "full",
    "interaction": "headless",
    "policy": "autonomous",
    "url": "https://docs.rs",
    "idle_timeout_sec": 900
  }
  ```
  (All fields have defaults where optional: `engine="full"`, `interaction="headless"`, `enclave="default"`)
- **Output**:
  ```json
  {
    "hand_id": "h3",
    "name": "research-docs",
    "enclave": "default",
    "engine_mode": "full",
    "interaction_mode": "headless",
    "policy": "autonomous",
    "state": "Running",
    "url": "https://docs.rs",
    "snapshot_rev": 1
  }
  ```

#### 2. `hand_list`
- **Input**: `{ "state_filter": "Running", "enclave": "default", "include_hibernated": true }` (all fields optional)
- **Output**:
  ```json
  {
    "hands": [
      {
        "hand_id": "h3",
        "name": "research-docs",
        "enclave": "default",
        "engine_mode": "full",
        "interaction_mode": "observe",
        "policy": "supervised",
        "state": "Running",
        "url": "https://docs.rs",
        "rss_mb": 162,
        "snapshot_rev": 12
      }
    ],
    "budget": { "used_mb": 640, "limit_mb": 4096, "watermark": "normal" }
  }
  ```

#### 3. `hand_navigate`
- **Input**:
  ```json
  {
    "hand_id": "h3",
    "action": "goto",
    "url": "https://example.com/login",
    "wait_until": "domcontentloaded",
    "timeout_ms": 15000,
    "return_snapshot": true
  }
  ```
  (`action`: `"goto" | "back" | "forward" | "reload"`; `wait_until`: `"load" | "domcontentloaded" | "networkidle"`)
- **Output**:
  ```json
  {
    "hand_id": "h3",
    "url": "https://example.com/login",
    "title": "Sign In",
    "http_status": 200,
    "snapshot_rev": 13,
    "snapshot": "[hand=h3 rev=13 ...]"
  }
  ```

#### 4. `hand_snapshot`
- **Input**:
  ```json
  {
    "hand_id": "h3",
    "mode": "diff",
    "since_rev": 12,
    "max_nodes": 250,
    "include_viewport_text": false
  }
  ```
  (`mode`: `"full" | "diff"`, default `"full"`)
- **Output**:
  ```json
  {
    "hand_id": "h3",
    "mode": "diff",
    "from_rev": 12,
    "snapshot_rev": 13,
    "changed": true,
    "url": "https://shop.example.com/checkout",
    "title": "Checkout",
    "content": "~ @h3:e4 textbox \"Promo code\" value=\"SAVE10\"\n+ @h3:e18 status \"Discount -$10.00 applied\"",
    "node_count": 48,
    "truncated": false
  }
  ```

#### 5. `hand_act`
- **Input**:
  ```json
  {
    "hand_id": "h3",
    "action": "click",
    "ref": "@h3:e14",
    "value": null,
    "key": null,
    "delta_y": null,
    "expected_rev": 13,
    "return_diff": true,
    "timeout_ms": 8000
  }
  ```
  - `action` enum: `"click" | "dblclick" | "fill" | "type" | "press" | "select" | "hover" | "scroll" | "wait"`
  - Concurrently emits virtual cursor events (`cursor.moved` + `cursor.action`) onto the `sahasrad` event bus for real-time rendering in the Swarm Grid.
- **Output**:
  ```json
  {
    "hand_id": "h3",
    "ok": true,
    "executed_action": "click",
    "ref": "@h3:e14",
    "snapshot_rev": 14,
    "url": "https://shop.example.com/confirmation",
    "diff": "+ @h3:e22 heading \"Order Confirmed\""
  }
  ```

#### 6. `hand_batch`
- **Input**:
  ```json
  {
    "hand_id": "h3",
    "expected_rev": 12,
    "stop_on_error": true,
    "return_diff": true,
    "steps": [
      { "action": "fill", "ref": "@h3:e4", "value": "SAVE10" },
      { "action": "click", "ref": "@h3:e5" },
      { "action": "wait", "ms": 800 }
    ]
  }
  ```
- **Output**:
  ```json
  {
    "hand_id": "h3",
    "completed_steps": 3,
    "total_steps": 3,
    "halted_reason": null,
    "snapshot_rev": 13,
    "diff": "~ @h3:e4 textbox \"Promo code\" value=\"SAVE10\"\n+ @h3:e18 status \"Discount -$10.00 applied\""
  }
  ```
  (If any step triggers a `supervised` policy interception, remaining steps halt immediately, `halted_reason: "POLICY_TAKEOVER_REQUIRED"` is returned, and the Hand automatically transitions into `Paused[Takeover]`.)

#### 7. `swarm_run`
- **Input**:
  ```json
  {
    "name": "docs-audit",
    "concurrency": 4,
    "enclave": "research",
    "interaction": "observe",
    "wait": false,
    "tasks": [
      { "id": "t1", "url": "https://a.example.com", "steps": [{ "action": "snapshot", "mode": "full" }] },
      { "id": "t2", "url": "https://b.example.com", "steps": [{ "action": "snapshot", "mode": "full" }] }
    ]
  }
  ```
- **Output**:
  ```json
  {
    "swarm_id": "sw_01JEV7P2",
    "status": "Running",
    "concurrency": 4,
    "total_tasks": 2,
    "assigned_hands": ["h4", "h5"]
  }
  ```

#### 8. `swarm_status`
- **Input**: `{ "swarm_id": "sw_01JEV7P2", "include_results": true }`
- **Output**:
  ```json
  {
    "swarm_id": "sw_01JEV7P2",
    "status": "Completed",
    "counts": { "queued": 0, "running": 0, "paused": 0, "succeeded": 2, "failed": 0 },
    "tasks": [
      { "id": "t1", "hand_id": "h4", "state": "Succeeded", "elapsed_ms": 1820, "snapshot_rev": 2, "summary": "..." },
      { "id": "t2", "hand_id": "h5", "state": "Succeeded", "elapsed_ms": 2110, "snapshot_rev": 2, "summary": "..." }
    ]
  }
  ```

#### 9. `hand_request_takeover`
- **Input**:
  ```json
  {
    "hand_id": "h3",
    "reason": "MFA verification required on login page",
    "category": "auth",
    "wait_for_resume": true,
    "timeout_sec": 300
  }
  ```
  (`category`: `"auth" | "captcha" | "payment" | "approval" | "other"`)
- **Output**:
  - When `wait_for_resume: false`: immediately returns `{ "hand_id": "h3", "state": "Paused", "pause_reason": "Takeover", "notified_clients": 2 }`.
  - When `wait_for_resume: true`: suspends until a human presses `Esc` or runs `sahasra resume`, then returns:
    ```json
    {
      "hand_id": "h3",
      "state": "Running",
      "resumed": true,
      "human_note": "MFA done, redirected to workspace",
      "url": "https://app.example.com/home",
      "snapshot_rev": 15,
      "snapshot": "[hand=h3 rev=15 ...]"
    }
    ```

#### 10. `hand_close`
- **Input**: `{ "hand_id": "h3", "mode": "close" }` (`mode`: `"close" | "hibernate"`, default `"close"`)
- **Output**:
  ```json
  {
    "hand_id": "h3",
    "state": "Closed",
    "freed_rss_mb": 168,
    "checkpoint_saved": false
  }
  ```

### 3.4 Unified MCP Error Codes

Every MCP tool error returns `isError: true` along with a structured JSON payload (`code`, `message`, `hand_id`, `snapshot_rev`, `suggested_action`):

| Error Code | Trigger Condition | Suggested Agent Recovery Action |
| :--- | :--- | :--- |
| `DAEMON_UNREACHABLE` | UDS connection failed | Prompt the user to run `sahasra start` |
| `HAND_NOT_FOUND` | Short ID or name does not exist | Call `hand_list` to verify available Hands |
| `STALE_ELEMENT_REF` | `@hN:eM` node is no longer valid or `expected_rev` is stale | Call `hand_snapshot(mode="full")` to obtain fresh handles |
| `HAND_IN_TAKEOVER` | A human holds the takeover lock; Agent commands are frozen | Wait for `takeover.released` or retry later |
| `POLICY_TAKEOVER_REQUIRED` | Matched a `supervised` rule requiring human intervention | Notify the user to check Control Deck or run `sahasra takeover` |
| `POLICY_FORBIDDEN` | Attempted to access a `human_only` Enclave or perform a write under `--read-only` | Halt the operation and inform the user of the policy boundary |
| `BUDGET_EXCEEDED` | RAM budget or maximum concurrency slots are full | Call `hand_close(mode="hibernate")` to free an idle Hand |
| `ENGINE_TIMEOUT` | CDP call or page wait timed out | Increase `timeout_ms` or call `hand_snapshot` to inspect page state |

---

## 4. Local Control Plane Protocol (UDS / HTTP / WebSocket)

### 4.1 Transport Layer & Local Security Boundaries

- **Primary transport**: Axum HTTP/1.1 + WebSocket over Unix Domain Socket `~/.sahasra/sahasrad.sock`.
- **Filesystem permissions**: On startup, `sahasrad` enforces mode `0700` on `~/.sahasra/` and mode `0600` on the socket file (accessible only to the current OS user), verifying and removing any stale socket file left from an unclean exit before binding.
- **`Sahasra Desk` (`apps/sahasra-desk`) connectivity**: The Tauri Rust backend connects directly to the UDS and bridges streams to the React UI via Tauri IPC / local bidirectional channels. **The MVP never binds TCP `0.0.0.0` or any externally reachable port by default.**
- **Optional local debug port**: Only enabled when `SAHASRA_DEBUG_HTTP=127.0.0.1:<port>` is explicitly set, and strictly enforces a per-startup cryptographically random 256-bit `Authorization: Bearer <token>` header.

### 4.2 REST API `/v1` Endpoint Specification

All responses conform to the unified JSON Envelope defined in Section 2.1; non-`2xx` errors map to standard HTTP status codes (`400`, `403`, `404`, `409`, `429`, `500`, `504`).

| Category | Method & Path | Description | Key Status Codes |
| :--- | :--- | :--- | :--- |
| **Daemon** | `GET /v1/health` | Health check, daemon version, available engines, and uptime | `200` |
| **Daemon** | `GET /v1/metrics/budget` | Global RAM budget, total RSS, watermark state, and per-Hand memory breakdown | `200` |
| **Daemon** | `POST /v1/daemon/shutdown` | Initiate graceful shutdown (`{ "force": false }`) | `202` |
| **Hands** | `GET /v1/hands` | List Hands (supports `?state=&enclave=&include_hibernated=`) | `200` |
| **Hands** | `POST /v1/hands` | Create and launch a Hand (runs RAM Governor admission control) | `201`, `429`, `504` |
| **Hands** | `GET /v1/hands/{id}` | Retrieve details, latest URL, RSS, and policy state for a single Hand | `200`, `404` |
| **Hands** | `DELETE /v1/hands/{id}` | Close a Hand and terminate its backing browser process | `200`, `404` |
| **Actions** | `POST /v1/hands/{id}/navigate` | Navigation control (`goto` / `back` / `forward` / `reload`) | `200`, `409`, `504` |
| **Actions** | `POST /v1/hands/{id}/snapshot` | Capture a compact AXTree full snapshot or Delta Diff | `200`, `409` |
| **Actions** | `POST /v1/hands/{id}/act` | Execute a single Short Handle action and broadcast virtual cursor events | `200`, `409`, `422` |
| **Actions** | `POST /v1/hands/{id}/batch` | Execute a batch macro action sequence | `200`, `409`, `422` |
| **Lifecycle** | `POST /v1/hands/{id}/takeover` | Trigger Zero-restart Takeover and freeze the Agent queue | `200`, `409` |
| **Lifecycle** | `POST /v1/hands/{id}/resume` | Release the takeover lock or trigger Session Resume from `Hibernated` | `200`, `409` |
| **Lifecycle** | `POST /v1/hands/{id}/pause` | Standard pause/freeze of Agent execution (without acquiring an exclusive focus takeover lock) | `200`, `409` |
| **Lifecycle** | `POST /v1/hands/{id}/hibernate` | Persist checkpoint and hibernate the Hand to terminate its browser process | `200`, `409` |
| **Lifecycle** | `PATCH /v1/hands/{id}/interaction-mode` | Switch between `headless` and `observe` (`{ "interaction_mode": "observe" }`) | `200`, `409` |
| **Swarm** | `POST /v1/swarms` | Submit a concurrent Swarm task batch | `201`, `429` |
| **Swarm** | `GET /v1/swarms` | List active and recent Swarm runs | `200` |
| **Swarm** | `GET /v1/swarms/{id}` | Retrieve detailed status and subtask results for a Swarm | `200`, `404` |
| **Swarm** | `POST /v1/swarms/{id}/cancel` | Cancel unfinished subtasks of a running Swarm | `200`, `404` |
| **Enclave** | `GET /v1/enclaves` | List configured Enclave summaries and policy modes | `200` |

### 4.3 WebSocket Event Stream Protocol

Two dedicated WebSocket channels are exposed so high-throughput Screencast frame traffic never head-of-line blocks control plane state events:

1. **Global Control Event Stream: `GET /v1/events` (WebSocket Upgrade)**
   - Powers `sahasra top`, the `Sahasra Desk` (`apps/sahasra-desk`) global status header, virtual cursor overlay, Takeover alerts, and RAM Governor budget updates.
   - After connecting, clients may send a subscription control frame to filter on demand:
     ```json
     {
       "type": "subscribe",
       "topics": ["hand", "cursor", "takeover", "budget", "swarm"],
       "hand_ids": ["*"]
     }
     ```
2. **Per-Hand Viewport & Input Stream: `GET /v1/hands/{id}/stream` (WebSocket Upgrade)**
   - Carries high-frequency downstream `screencast.frame` image frames and upstream keyboard/mouse passthrough commands (`input.*`) during Takeover. Supports query parameters `?profile=grid|focus&max_fps=8` (Grid thumbnails default to `4–8 FPS` at JPEG quality `60`; entering Takeover focus mode automatically upgrades to `24–30 FPS` at quality `80`).

**Unified Event Envelope (Server → Client)**:

```json
{
  "seq": 1042,
  "ts": "2026-12-01T14:42:10.312Z",
  "type": "<event_type>",
  "hand_id": "h3",
  "payload": {}
}
```

**Core Message Type Specification**:

| Category | `type` | Direction | Core Payload Fields |
| :--- | :--- | :---: | :--- |
| **Hand State Transition** | `hand.state_changed` | S → C | `from_state`, `to_state`, `engine_mode`, `interaction_mode`, `pause_reason`, `url`, `rss_mb`, `reason` |
| **Virtual Cursor Move** | `cursor.moved` | S → C | `actor` (`agent`\|`human`), `agent_label`, `color_token`, `x`, `y`, `viewport_w`, `viewport_h` |
| **Virtual Cursor Action** | `cursor.action` | S → C | `actor`, `agent_label`, `color_token`, `action` (`click`\|`type`\|`hover`\|`scroll`), `x`, `y`, `target_ref`, `label` |
| **Screencast Frame** | `screencast.frame` | S → C | `frame_id`, `format` (`jpeg`\|`webp`), `width`, `height`, `device_scale`, `data_b64` (or binary frame header + image bytes) |
| **Screencast Backpressure ACK** | `screencast.ack` | C → S | `frame_id` (server enforces `max_in_flight = 2`, dropping stale frames if client fails to ACK to prevent queue buildup) |
| **Takeover Requested** | `takeover.requested` | S → C | `requested_by` (`agent`\|`policy`\|`human`), `category`, `reason`, `url`, `urgent` |
| **Takeover Lock Acquired** | `takeover.acquired` | S → C | `owner_client`, `takeover_token`, `agent_queue_depth`, `zero_restart: true` |
| **Takeover Lock Released** | `takeover.released` | S → C | `released_by`, `human_note`, `new_snapshot_rev`, `url` |
| **Human Input Passthrough** | `input.mouse` / `input.keyboard` / `input.wheel` | C → S | `takeover_token`, coordinates/keys/modifiers/scroll deltas (forwarded to CDP `Input.dispatch*` only when Hand is in `Paused[Takeover]` and the token matches) |
| **RAM Budget Alert** | `budget.warning` / `budget.critical` / `budget.action_taken` | S → C | `used_mb`, `limit_mb`, `ratio`, `watermark` (`soft`\|`hard`), `affected_hands`, `action` (`notify`\|`hibernate_idle`) |
| **Swarm Progress** | `swarm.progress` | S → C | `swarm_id`, `status`, `completed`, `running`, `paused`, `failed`, `total`, `active_hand_ids` |

**Representative Event JSON Examples**:

```json
{
  "seq": 1088,
  "ts": "2026-12-01T14:43:01.045Z",
  "type": "cursor.action",
  "hand_id": "h3",
  "payload": {
    "actor": "agent",
    "agent_label": "claude-code",
    "color_token": "cyan-500",
    "action": "click",
    "x": 642,
    "y": 418,
    "target_ref": "@h3:e14",
    "label": "Place Order"
  }
}
```

```json
{
  "seq": 1089,
  "ts": "2026-12-01T14:43:01.112Z",
  "type": "budget.action_taken",
  "hand_id": "h1",
  "payload": {
    "used_mb": 3560,
    "limit_mb": 4096,
    "ratio": 0.869,
    "watermark": "hard",
    "affected_hands": ["h1"],
    "action": "hibernate_idle"
  }
}
```

---

## 5. Core State Machine Design

### 5.1 Hand Lifecycle State Machine

```mermaid
stateDiagram-v2
    [*] --> Created : hand_create
    Created --> Starting : launch Full Engine
    Created --> Failed : budget or config rejected

    Starting --> Running : CDP connected
    Starting --> Failed : launch timeout or crash

    state Running {
        [*] --> Headless
        Headless --> Observe : attach screencast
        Observe --> Headless : detach screencast
    }

    state Paused {
        [*] --> Takeover
        Takeover --> Approval : policy gate pending
        Approval --> Takeover : human opens viewport
    }

    Running --> Paused : takeover request or supervised hit
    Paused --> Running : Esc or sahasra resume

    Running --> Hibernated : hibernate and save checkpoint
    Paused --> Hibernated : budget evict or manual hibernate
    Hibernated --> Starting : Session Resume

    Running --> Closed : hand_close
    Paused --> Closed : hand_close
    Hibernated --> Closed : hand_close
    Running --> Failed : Chromium crash
    Paused --> Failed : Chromium crash

    Failed --> Starting : retry launch
    Failed --> Closed : cleanup
    Closed --> [*]
```

### 5.2 State Invariants & Behavior Matrix

| State | Substate | Browser Process | CDP Connection | Agent Command Queue | RAM Budget Accounting | Key Notes |
| :--- | :--- | :---: | :---: | :---: | :---: | :--- |
| **`Created`** | — | None | None | Not started | Quota reserved | Passed basic validation and registered metadata in SQLite |
| **`Starting`** | — | Launching | Handshaking | Queued pending ready | Monitored | Launching Chromium Full Engine or executing Session Resume from checkpoint |
| **`Running`** | `Headless` | Running | Active | **Executing normally** | Live RSS | Default autonomous execution mode with zero Screencast encoding overhead |
| **`Running`** | `Observe` | Running | Active | **Executing normally** | Live RSS | Low-FPS Screencast active; Control Deck observes multi-cursor activity read-only |
| **`Paused`** | `Takeover` | **Kept running** | **Active (high FPS)** | **Strictly frozen** | Live RSS | Zero-restart Takeover state; human input passthrough enabled; new Agent commands block or return `HAND_IN_TAKEOVER` |
| **`Paused`** | `Approval` | **Kept running** | Active | **Strictly frozen** | Live RSS | Suspended on a `supervised` policy match; awaiting human approval to proceed or transition into `Takeover` |
| **`Hibernated`** | — | **Terminated** | None | Rejected (prompt Resume) | **Released** | On-disk Profile + checkpoint persisted in SQLite WAL; recoverable via Session Resume |
| **`Failed`** | — | Exited / cleaned up | None | Rejected | 0 | Records crash reason and exit code; supports retry or archive-close |
| **`Closed`** | — | Terminated | None | Rejected | 0 | Terminal state; retains audit metadata, optionally preserves or removes ephemeral Profile |

### 5.3 Zero-restart Takeover Sequence Diagram

```mermaid
sequenceDiagram
    autonumber
    participant Agent as External Agent (MCP)
    participant Daemon as sahasrad (Control Plane)
    participant Engine as Chromium Full Engine (CDP)
    participant Deck as Control Deck / sahasra top
    participant Human as Human Operator

    alt Agent-initiated or Supervised Policy Hit
        Agent->>Daemon: hand_request_takeover(h3, reason)
    else Human-initiated from Swarm Grid or CLI
        Human->>Deck: Press 1-9 / Click Card / sahasra takeover h3
        Deck->>Daemon: POST /v1/hands/h3/takeover
    end

    Daemon->>Daemon: Transition Running -> Paused(Takeover)
    Daemon->>Daemon: Freeze Agent command queue & acquire human lock
    Daemon-->>Agent: Hold pending queue / return HAND_IN_TAKEOVER
    Daemon->>Engine: CDP Page.startScreencast (focus FPS profile)
    Daemon-->>Deck: WS takeover.acquired + screencast.frame

    loop Interactive Human Control (Zero-restart)
        Human->>Deck: Mouse click / keyboard typing / wheel scroll
        Deck->>Daemon: WS input.mouse / input.keyboard / input.wheel
        Daemon->>Engine: CDP Input.dispatchMouseEvent / dispatchKeyEvent
        Engine-->>Daemon: CDP Page.screencastFrame
        Daemon-->>Deck: WS screencast.frame (ACK flow control)
    end

    alt Release via Control Deck
        Human->>Deck: Press Esc (optional human_note)
        Deck->>Daemon: POST /v1/hands/h3/resume
    else Release via CLI
        Human->>Daemon: sahasra resume h3 --snapshot --note
    end

    Daemon->>Engine: Downgrade or stop focus screencast
    Daemon->>Engine: Capture fresh AXTree & URL (increment snapshot_rev)
    Engine-->>Daemon: Fresh AXTree + current URL
    Daemon->>Daemon: Release human lock & Transition Paused -> Running
    Daemon-->>Deck: WS takeover.released
    Daemon-->>Agent: Unfreeze queue + deliver fresh snapshot_rev & human_note
```

### 5.4 Takeover Lock Contention & Edge-Case Handling

1. **Exclusive takeover lock**: Only one `takeover_token` may be active per Hand at a time. If multiple clients attempt takeover simultaneously, latecomers receive `409 Conflict` (they may spectate read-only or preempt explicitly with `force: true`, which is recorded in the audit log).
2. **Atomic command boundary**: If takeover is triggered while an Agent is mid-execution on an atomic CDP action, `sahasrad` waits for that single step to complete (up to `1000ms`) before freezing the queue, avoiding half-completed clicks or stuck modifier keys.
3. **Unexpected process crash**: If Chromium exits unexpectedly during Takeover, `sahasrad` immediately releases the takeover lock, transitions the Hand to `Failed`, and surfaces a rebuild prompt in Control Deck so the human operator is never stranded on a frozen canvas.
4. **Mandatory snapshot baseline refresh**: Every `resume` must increment `snapshot_rev` and rebuild the Short Handle mapping table, eliminating the risk of an Agent mis-clicking obsolete handles after human login or navigation.

---

## 6. Control Deck (Swarm Grid + TUI) UX Specification

### 6.1 Tauri v2 Desktop Control Deck (`apps/sahasra-desk`)

Control Deck (`Sahasra Desk`) is Sahasra's visual desktop control plane, built with Tauri v2 + React, resident in the system tray / menu bar with one-click expansion to the main window.

#### UI Information Architecture & Wireframe

```text
+--------------------------------------------------------------------------------------+
| [● sahasrad OK · 0.4ms]  Hands: 6 Run · 1 Takeover · 2 Hib   RAM: [██████░░] 2.8/4GB |
| Swarm: competitor-scan [4/6]                 Grid: [2x2] [3x3*] [4x4]   [Pause All]  |
+--------------------------------------------------------------------------------------+
| +-------------------------+ +-------------------------+ +-------------------------+  |
| | [1] h1 · research 158MB | | [2] h2 · billing  174MB | | [3] h3 · auth     192MB |  |
| | docs.rs          [AUTO] | | stripe.com      [SUPV]  | | [! TAKEOVER NEEDED]     |  |
| |                         | |                         | |                         |  |
| |    (Live Screencast)    | |    (Live Screencast)    | |    (Live Screencast)    |  |
| |      ↗ [Claude · h1]    | |      ◉ [Codex · h2]     | |   Waiting for 2FA...    |  |
| |                         | |                         | |                         |  |
| | act: scroll @h1:e8      | | act: fill @h2:e11       | | [Press 3 to Takeover]   |  |
| +-------------------------+ +-------------------------+ +-------------------------+  |
| +-------------------------+ +-------------------------+ +-------------------------+  |
| | [4] h4 · scan-a   148MB | | [5] h5 · scan-b   151MB | | [6] h6 · scan-c   146MB |  |
| | ...                     | | ...                     | | ...                     |  |
+--------------------------------------------------------------------------------------+
| Keys: [1-9] Takeover   [Esc] Resume Agent   [Space] Pause/Resume   [[] / []] Density |
+--------------------------------------------------------------------------------------+
```

#### Core UX Specifications

1. **Global Status Header**:
   - **Daemon status indicator**: Green (UDS connected + latency in ms), Amber (reconnecting), Red (`sahasrad` stopped, with a one-click `Start Daemon` button).
   - **Active Hands counter**: Color-coded counts for `Running`, `Takeover` (pulsing highlight when intervention is pending), and `Hibernated`.
   - **RAM Governor budget gauge**: Live `Used / Budget` bar — Green (`<70%`, normal), Amber (`70%–85%`, soft watermark warning), Red (`>85%`, hard watermark, annotated with the most recent automatic hibernation action).
   - **Swarm progress indicator**: Active Swarm name and completion ratio (e.g., `4/6`).
2. **Swarm Grid Layout Density**:
   - Supports **`2×2`** (4-way high-clarity monitoring), **`3×3`** (9-way balanced default), and **`4×4`** (16-way panoramic overview), with pagination when active Hands exceed the current page capacity.
   - **Alert pinning**: Any Hand entering `Paused[Takeover]` or `Paused[Approval]` automatically receives a highlighted amber/red border and can be isolated immediately with the filter key `f`.
3. **Color-Coded Virtual Cursors & Click Ripples (Agent Multi-Cursor Overlay)**:
   - Each connected external Agent source receives a deterministic high-contrast color token (e.g., `claude-code` = Cyan, `codex` = Emerald, `openclaw` = Violet, `swarm-worker` = Amber) with a floating pill badge displaying `<Agent> · <hand_id>`.
   - Coordinates are normalized via `viewport_w / viewport_h` onto canvas dimensions and interpolated smoothly over `120ms` linear/eased motion; upon receiving `cursor.action`, the overlay renders a `300ms` expanding ripple (`click`), pulsing typing ring (`type`), or directional indicator (`scroll`).
4. **Single-Card Takeover & Keyboard Shortcuts**:
   - The first 9 cards on the current page carry fixed top-left indices `[1]`–`[9]`.
   - Pressing keys **`1`–`9`** (or clicking the card's `Takeover` button) immediately triggers Zero-restart Takeover and switches into **Single-Card Focus Viewport mode**: the canvas expands to full width, the border shifts to the human-takeover highlight color, and a pinned top banner reads `HUMAN TAKEOVER ACTIVE — Agent queue frozen. Press Esc to hand back control.`, accompanied by an optional handoff-note input.
   - Pressing **`Esc`** (or clicking `Resume Agent`) immediately invokes `resume` (refreshing the snapshot and returning control) and drops back to the Swarm Grid view.
   - Additional shortcuts: `Space` pauses/resumes the selected card; `[` / `]` adjusts grid density; `f` filters to pending-takeover/errored cards only; `Cmd+Shift+P` triggers global `Pause All` emergency stop.
5. **Viewport Frame-Rate & Power Throttling**:
   - When the window is minimized or hidden to the menu bar, the frontend automatically unsubscribes from all Grid `screencast` streams while keeping the lightweight `/v1/events` stream alive; upon `takeover.requested`, it dispatches a native macOS notification and highlights the tray icon.

### 6.2 `sahasra top` Ratatui TUI Specification (`crates/sahasra-cli`)

A zero-dependency monitoring dashboard for terminal-first, SSH, or headless workflows, consuming the `sahasrad` UDS API and `/v1/events` WebSocket directly:

```text
 SAHASRA TOP  |  sahasrad pid:48210 up:01h12m  |  RAM: [████████░░] 2.9 / 4.0 GiB (72%)
 Active: 6 Run  1 Takeover  2 Hib              |  Swarm: competitor-scan [4/6 running]
─────────────────────────────────────────────────────────────────────────────────────────
 ID   NAME        ENCLAVE    ENG   MODE      STATE       RSS     CURRENT URL / LAST ACT
 >h1  research    default    full  headless  Running     158MiB  docs.rs/rmcp (scroll)
  h2  billing     work       full  observe   Running     174MiB  stripe.com (fill @h2:e11)
 *h3  auth-flow   work       full  takeover  TAKEOVER    192MiB  app.example.com/2fa [!]
  h4  scan-a      research   full  headless  Hibernated    0MiB  checkpoint rev=8
─────────────────────────────────────────────────────────────────────────────────────────
 [14:43:01] h3 takeover.requested (auth: MFA verification required)
 [14:43:02] budget.warning 72% (2948/4096 MiB)
 [g] Takeover  [p] Pause/Resume  [h] Hibernate  [Enter] Inspect  [/] Filter  [q] Quit
```

**`sahasra top` Core Keybinding Contract**:

| Key | Action | Control Plane Call |
| :---: | :--- | :--- |
| **`g`** | **Grab / Takeover** the selected Hand (optionally opens the focused viewport if `Sahasra Desk` is installed in a desktop session) | `POST /v1/hands/{id}/takeover` |
| **`p`** | **Pause / Resume** toggle: pauses if running; invokes `resume` to return control to the Agent if paused or in takeover | `POST /v1/hands/{id}/pause` or `/resume` |
| **`h`** | **Hibernate** the selected Hand (saves a Session Resume checkpoint and frees browser memory); press `p` again to wake a hibernated Hand | `POST /v1/hands/{id}/hibernate` |
| **`q`** | **Quit `sahasra top`** (cleanly detaches the TUI while keeping `sahasrad` and all Hands running in the background) | Close WS and exit process |
| `j` / `k` or `↑` / `↓` | Move row selection down / up | Local navigation |
| `Enter` | Expand side/bottom detail drawer (shows latest URL, `snapshot_rev`, policy mode, and last 5 actions) | `GET /v1/hands/{id}` |
| `/` | Live-filter the table by name, Enclave, or state (`Esc` clears the filter) | Local filtering |

---

## 7. Day-1 Engineering Bootstrap Checklist

This checklist is anchored to the verified local development environment (macOS Apple Silicon `arm64`, `rustc 1.94.1` / `cargo 1.94.1` supporting Rust 2024 Edition, `node v24.15.0`, `bun 1.3.11`) and guides initialization from Day 1 through the first end-to-end vertical slice.

### 7.1 Cargo Workspace Skeleton & Dependency Layering

Initialize the 8 Rust crates and 1 Tauri desktop application according to the target workspace layout:

```toml
# Root Cargo.toml
[workspace]
resolver = "2"
members = [
    "crates/sahasra-core",
    "crates/sahasra-proto",
    "crates/sahasra-runtime",
    "crates/sahasra-swarm",
    "crates/sahasra-vault",
    "crates/sahasra-net",
    "crates/sahasrad",
    "crates/sahasra-cli",
]
exclude = ["apps/sahasra-desk/src-tauri"]

[workspace.package]
version = "0.1.0"
edition = "2024"
rust-version = "1.94"
license = "Apache-2.0"

[workspace.dependencies]
tokio = { version = "1", features = ["full"] }
axum = { version = "0.8", features = ["ws"] }
serde = { version = "1", features = ["derive"] }
serde_json = "1"
toml = "0.8"
thiserror = "2"
tracing = "0.1"
tracing-subscriber = { version = "0.3", features = ["env-filter", "json"] }
sqlx = { version = "0.8", features = ["runtime-tokio", "sqlite", "macros", "migrate"] }
sysinfo = "0.33"
clap = { version = "4", features = ["derive", "env"] }
ratatui = "0.29"
rmcp = "0.1"
```

**Strict Unidirectional Crate Dependency Rules (Preventing Circular Dependencies)**:
- `sahasra-core`: Lowest layer with zero business I/O dependencies; defines domain entities (`HandId`, `HandState`, `EngineMode`, `InteractionMode`, `EnclavePolicy`), TOML schemas, protocol message structs, and unified error codes.
- `sahasra-vault` / `sahasra-proto` / `sahasra-net`: Depend solely on `sahasra-core`.
- `sahasra-runtime`: Depends on `sahasra-core` + `sahasra-proto` + `sahasra-vault`.
- `sahasra-swarm`: Depends on `sahasra-core` + `sahasra-runtime`.
- `sahasrad`: Assembles all internal crates above and exposes the UDS HTTP/WS control plane and upstream MCP services.
- `sahasra-cli`: Depends only on `sahasra-core` (plus a lightweight UDS HTTP/WS client, `rmcp` stdio bridge, and `ratatui`), keeping it a fast-compiling thin client.

### 7.2 `rust-toolchain.toml` & `cargo-deny` Compliance Configuration

**1. Toolchain pin (repository root `rust-toolchain.toml`)**:

```toml
[toolchain]
channel = "1.94.1"
profile = "default"
components = ["rustfmt", "clippy"]
```

**2. License & supply-chain guard (repository root `deny.toml`)**:

Specifically guards against accidentally pulling in strong copyleft licenses (in particular, when adding Phase 5 Lightpanda support, `AGPL-3.0-only` code must never be statically linked as a Rust crate and must remain isolated behind an external subprocess protocol).

```toml
[advisories]
version = 2
ignore = []

[licenses]
version = 2
allow = [
    "MIT",
    "Apache-2.0",
    "Apache-2.0 WITH LLVM-exception",
    "BSD-2-Clause",
    "BSD-3-Clause",
    "ISC",
    "Zlib",
    "Unicode-3.0",
    "MPL-2.0",
]
confidence-threshold = 0.8

[bans]
multiple-versions = "warn"
wildcards = "deny"

[sources]
unknown-registry = "deny"
unknown-git = "deny"
```

### 7.3 Local Directory Initialization & Default Enclave Configuration

On first startup, `sahasrad` automatically initializes `~/.sahasra/` (mode `0700`):

```text
~/.sahasra/
├── config.toml                  # Global RAM budget, concurrency cap, Chromium binary path override
├── sahasrad.sock                # 0600 UDS control plane socket (present while running)
├── sahasrad.pid                 # Daemon lock and PID file
├── state.db                     # SQLite WAL (Hands / Swarms / Checkpoints / audit events)
└── enclaves/
    └── default/
        ├── enclave.toml         # Policy mode (autonomous/supervised/human_only) and reserved fields
        └── profile/             # Isolated Chromium User Data Dir
```

Minimal `enclave.toml` template (forward-compatible with Phase 6 reservations):

```toml
[enclave]
name = "default"
policy = "autonomous"           # autonomous | supervised | human_only
allow_multi_cursor = false      # Reserved safe default for Phase 6

[supervised]
pause_on_urls = ["*://*/checkout*", "*://*/login*", "*://*/2fa*"]

[network]
# Reserved section for Phase 6 Proxy Enclave (MVP validates schema only; proxy interception disabled)
strict_isolation = false
```

### 7.4 First Vertical Slice End-to-End Acceptance Checklist (Week 1 DoD)

Target loop: **`sahasra start` → `sahasra hand create` → Chromium Full Engine CDP navigation → compact AXTree Snapshot output → clean shutdown with zero orphan processes**.

- [ ] **Step 1 — Workspace Skeleton & Compliance Gates**: Create root `Cargo.toml`, `rust-toolchain.toml`, `deny.toml`, and initial code for all 8 crates, and verify every command below exits with code `0`:
  ```sh
  cargo check --workspace
  cargo clippy --workspace --all-targets -- -D warnings
  cargo deny check licenses bans advisories
  ```
- [ ] **Step 2 — Control Plane Ready**: Launch `sahasrad` in the foreground and verify UDS permissions and the health endpoint:
  ```sh
  cargo run -p sahasra-cli -- start --foreground --ram-budget 2048MiB
  # In another terminal, verify socket permissions are srw------- (0600) and health check passes
  ls -la ~/.sahasra/sahasrad.sock
  curl --unix-socket ~/.sahasra/sahasrad.sock http://localhost/v1/health
  ```
- [ ] **Step 3 — First Browser Hand Launch & CDP Connection**: Auto-discover local Chromium/Chrome (with `SAHASRA_CHROMIUM_BIN` override), launch a headless instance with an isolated Profile, and complete navigation:
  ```sh
  cargo run -p sahasra-cli -- hand create --name smoke --url https://example.com --json
  ```
  Expected response: `ok: true`, `hand_id: "h1"`, `engine_mode: "full"`, `state: "Running"`, `rss_mb > 0`.
- [ ] **Step 4 — AXTree Snapshot & Delta Diff Loop**: Invoke the snapshot endpoint (or CLI debug subcommand) to confirm stable Short Handles and incremental Delta Diff:
  ```sh
  curl -s --unix-socket ~/.sahasra/sahasrad.sock \
    -X POST http://localhost/v1/hands/h1/snapshot \
    -H 'content-type: application/json' \
    -d '{"mode":"full"}'
  # Immediately request a diff; with no page changes it should return changed: false
  curl -s --unix-socket ~/.sahasra/sahasrad.sock \
    -X POST http://localhost/v1/hands/h1/snapshot \
    -H 'content-type: application/json' \
    -d '{"mode":"diff","since_rev":1}'
  ```
  Expected result: the initial snapshot contains readable Short Handles (e.g., `@h1:e1 heading "Example Domain"`, `@h1:e2 link "More information..."`), and the follow-up `diff` returns `changed: false`.
- [ ] **Step 5 — Zero-Orphan Process Cleanup Verification**: Close the Hand, send `SIGINT` (`Ctrl+C`) to `sahasrad`, and verify that no Chromium child processes remain and the stale socket has been removed:
  ```sh
  cargo run -p sahasra-cli -- hand close smoke
  # After stopping sahasrad with Ctrl+C, verify:
  pgrep -fl "sahasra/enclaves" || echo "Clean: zero orphan browser processes"
  test ! -S ~/.sahasra/sahasrad.sock && echo "Clean: socket removed"
  ```
- [ ] **Step 6 — `Sahasra Desk` Tauri Scaffold Verification**: Verify that `apps/sahasra-desk` installs dependencies and completes a frontend build cleanly under `node v24+` / `bun`, ready for Week 5 Control Deck integration.
