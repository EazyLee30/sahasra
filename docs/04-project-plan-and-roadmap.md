# Sahasra — Complete Project Plan, Roadmap, Benchmarks, and Risk Register

> **SAHASRA — The Agent Runtime for the Web. One mind. A thousand hands. Local-first. Multi-engine. Agent-agnostic.**
>
> **Project Positioning**: Local-first Agent Browser Runtime & Agent Control Plane
> **Core Daemon**: `sahasrad` — Runtime Supervisor / Control Plane (explicitly distinct from a hardware/virtualization-layer Hypervisor)
> **Target Repository**: `EazyLee30/sahasra` (Rust 2024 Cargo Workspace + Tauri v2 Desktop App)
> **Baseline Development Environment**: macOS 27.0.1 (Apple Silicon `arm64`), `rustc 1.94.1` / `cargo 1.94.1` (Rust 2024 Edition), `node v24.15.0`, `bun 1.3.11`
> **Document Status**: v1.0 Baseline Plan (2026-12-01)

> [!IMPORTANT]
> **Honest Scope & Realism Disclaimer Regarding the 12-Week Timeline**
> The **12-week roadmap (Phases 1–6)** in this plan is an estimated schedule for a solo full-time, high-intensity developer to build a **demonstrable, self-usable, open-source-verifiable technical prototype (Prototype / Public Beta)**; it does **not** constitute a production-grade / GA commercial delivery guarantee.
> Cross-platform packaging and notarization, enterprise-grade network isolation hardening, long-tail website compatibility, 24×7 reliability, and commercial billing systems are scheduled for Phase 7 (Post-MVP) or after bringing on a small team. See [1.4 Team Size and Delivery Cadence](#14-team-size-and-delivery-cadence).

---

## 1. Roadmap Strategy & Phase Overview

### 1.1 Key Strategic Decision: Why We Reversed the Roadmap Order (Proxy-first → Swarm-Runtime-first)

The initial architectural concept started with **Proxy Enclave (isolated proxying and environment isolation) in Weeks 1–2**, followed by building multi-engine support and the control plane. After completing a feasibility and differentiation review across 10 core competitors (`agent-browser`, `ego(lite)`, `PinchTab`, `BrowserOS`, `Browserbase`, `Steel Browser`, `AdsPower`, `Lightpanda`, `Obscura`, and `Moli`), this project made a decisive strategic pivot: **completely reverse the original roadmap sequence, making "Swarm Runtime + Control Deck" the absolute focus of the first 6 weeks, while deferring the multi-engine Eco Matrix and Proxy Enclave to Weeks 9–12+**.

#### Decision Comparison of the Two Paths

| Evaluation Dimension | Original Path (Proxy-first) | Revised Path (Swarm-Runtime-first) | Strategic Conclusion |
| :--- | :--- | :--- | :--- |
| **Visible Output in First 6 Weeks** | Proxy forwarder + config parser, lacking an Agent execution UI and concurrent scheduling showcase | Complete `sahasrad` + 6-way concurrent Swarm + MCP integration + Tauri Swarm Grid multi-cursor monitoring + Zero-restart Takeover | The revised path delivers a complete, viral-ready loop by **Week 6 (`v0.2.0-mvp`)** suitable for GitHub / Product Hunt / X |
| **Alignment with Highest-Differentiation Opportunities** | Enters a low/medium-differentiation, high-compliance-friction area; easily misclassified as a proxy utility or anti-detect fingerprint browser (the AdsPower category) | Directly targets the 4 highest-scoring blue-ocean capabilities: Cross-Agent Orchestration & Swarm (93/100), Visual Multi-Cursor & Human Takeover (92/100), Global Resource Budget Scheduling (86/100), and Unified Browser + CLI Execution (95/100, landing in Phase 4) | Claim the "Control Plane + Swarm Scheduling" niche in user mindshare before `agent-browser` or `ego(lite)` owns it |
| **OS Permissions & Low-Level Blocking Risks** | Hits macOS Network Extension signing/Entitlements, Linux NetNS privileges, and child-process proxy escape head-on in Week 1 | First 8 weeks rely strictly on standard Chromium CDP + Unix Domain Socket + Tokio + Tauri v2, with **zero privileged kernel dependencies** and minimal engineering friction | Defer the highest-uncertainty OS-level network isolation so the project never stalls in low-level quicksand during cold start |
| **Multi-Engine Ecosystem Maturity Risks** | Early lock-in to Lightpanda (`AGPL-3.0-only`) or early-stage Rust engines risks derailing product validation via web compatibility issues | Abstract a pluggable `BrowserDriver` trait on Day 1; use Chromium (`Full` mode) for 100% web compatibility during Weeks 1–8, then integrate Obscura / Moli / Lightpanda in Phase 5 | Validate core demand for multi-Hand scheduling and human-agent collaboration first, then optimize cost and footprint with Eco engines |
| **Cold Start with External Agent Communities** | With only proxy isolation, Claude Code / Codex / OpenClaw users lack an immediate reason to integrate | Deliver a standard MCP Server (`rmcp`) and `sahasra swarm` by Week 4, giving external Agents a concurrent browser cluster in under 1 minute | Stay strictly faithful to the positioning: "not another chatbot — shared execution infrastructure for all Agents (analogous to Docker)" |

> [!TIP]
> **Core Evolution Principles**:
> 1. **Close the loop first, reduce cost second**: First prove the end-to-end loop of "Concurrent Swarm + Control Deck + Zero-restart Takeover + Unified DAG/CLI Execution" on Chromium, then introduce lightweight `Eco` mode engines to compress RAM and cold-start latency.
> 2. **Policy first, kernel second**: Implement declarative network configuration and Enclave policy boundaries at the application layer first, then deliver layered Loopback proxy multiplexing, traffic auditing, and OS-level enforcement in Phase 6.
> 3. **Keep the two dimensions orthogonal**: Lock the orthogonal separation between `Engine Mode` (`Eco` / `Full`) and `Interaction Mode` (`Headless` / `Observe` / `Takeover`) into the domain model from Phase 1 to eliminate future refactors.

---

### 1.2 12-Week Prototype & Evolution Overview

```mermaid
flowchart LR
    P1["Phase 1 (W1-W2): Runtime Core - Daemon, Chromium Driver, Enclave Vault"]
    P2["Phase 2 (W3-W4): Swarm & MCP - Parallel Hands, RAM Governor, TUI"]
    R1(["v0.1.0-alpha (W4): CLI + Swarm + MCP"])
    P3["Phase 3 (W5-W6): Control Deck - Tauri Grid, Multi-Cursor, Takeover"]
    R2(["v0.2.0-mvp (W6): Public Demo & PH Pre-launch"])
    P4["Phase 4 (W7-W8): Orchestration - petgraph DAG, CLI Hand, Checkpoints"]
    R3(["v0.3.0-beta (W8): Unified Browser + CLI Flow"])
    P5["Phase 5 (W9-W10): Multi-Engine - Obscura/Moli/Lightpanda, Hibernate, Bench"]
    R4(["v0.4.0-rc (W10): Eco Matrix & Bench Report"])
    P6["Phase 6 (W11-W12+): Enclave & Sync - Layered Proxy, Semantic Sync, Hardening"]
    R5(["v0.5.0 (W12+): Complete Local Runtime"])
    P7["Phase 7 (M4-M9): Post-MVP - Pro/Team/Cloud, API/Desktop Hands"]

    P1 --> P2
    P2 --> R1
    R1 --> P3
    P3 --> R2
    R2 --> P4
    P4 --> R3
    R3 --> P5
    P5 --> R4
    R4 --> P6
    P6 --> R5
    R5 --> P7
```

---

### 1.3 7-Phase Milestone Summary

| Phase | Timeline (Solo Prototype Est.) | Phase Name | Core Goals & User Value | Key Crates / App | Target Release |
| :--- | :--- | :--- | :--- | :--- | :--- |
| **Phase 1** | Weeks 1–2 | **Runtime** | Stand up the `sahasrad` daemon, Chromium `BrowserDriver`, Enclave persistence with CoW cloning, and single-Hand lifecycle | `sahasra-core`, `sahasra-proto`, `sahasra-runtime`, `sahasra-vault`, `sahasrad`, `sahasra-cli` | Internal Milestone `M1` |
| **Phase 2** | Weeks 3–4 | **Swarm** | Deliver multi-Hand concurrent scheduling, compact snapshots & Delta Diff, RAM Governor, `rmcp` MCP integration, and `sahasra top` TUI | `sahasra-proto`, `sahasra-runtime`, `sahasra-swarm`, `sahasrad`, `sahasra-cli` | **`v0.1.0-alpha`** |
| **Phase 3** | Weeks 5–6 | **Control Deck** | Deliver the Tauri v2 menu-bar shell (`Sahasra Desk`) and Swarm Grid, The Eye live multi-cursor telemetry, same-engine Zero-restart Takeover, and `supervised` approval pausing | `sahasra-core`, `sahasra-proto`, `sahasra-swarm`, `sahasrad`, `apps/sahasra-desk` | **`v0.2.0-mvp`** |
| **Phase 4** | Weeks 7–8 | **Orchestration** | Deliver `petgraph` hybrid DAG orchestration, unified CLI Hand execution (`sahasra exec` / `env`), node-level checkpoint resume, and human Approval Gates | `sahasra-core`, `sahasra-runtime`, `sahasra-swarm`, `sahasra-vault`, `sahasrad`, `sahasra-cli`, `apps/sahasra-desk` | **`v0.3.0-beta`** |
| **Phase 5** | Weeks 9–10 | **Multi-Engine** | Integrate the `Eco` lightweight engine matrix (Obscura / Moli / out-of-process Lightpanda), cross-engine Engine Migration, hibernation Session Resume, and full empirical benchmark report | `sahasra-proto`, `sahasra-runtime`, `sahasra-vault`, `sahasrad`, `sahasra-cli` | **`v0.4.0-rc`** |
| **Phase 6** | Weeks 11–12+ | **Enclave & Sync** | Deliver layered Proxy Enclave (Loopback multiplexing, GeoIP pre-flight, auditing, Fail-Closed, and Linux NetNS prototype), Human Multi-Cursor semantic sync, and security hardening | `sahasra-net`, `sahasra-core`, `sahasra-swarm`, `sahasra-vault`, `sahasrad`, `apps/sahasra-desk` | **`v0.5.0`** |
| **Phase 7** | Months 4–9 | **Commercial & Ecosystem** | Pro local licensing, Team self-hosted control plane & auditing, Cloud hosted cluster exploration, Camoufox driver, API/Desktop/MCP Hand extensions, and multi-platform notarization | All Crates + new commercial/cloud orchestration modules | **`v1.0.0`+** |

---

### 1.4 Team Size and Delivery Cadence

Given hands-on Rust + Tauri proficiency (with an Apple Silicon local environment ready), realistic delivery cadences across different staffing models are projected below:

| Staffing Mode | Team Composition | Phases 1–3 (`v0.2.0-mvp`) | Phases 1–6 (`v0.5.0`) | Commercial GA (`v1.0.0`) | Recommended Scope-Control Strategy |
| :--- | :--- | :--- | :--- | :--- | :--- |
| **Mode A: Solo Full-Time High-Intensity (Plan Baseline)** | 1 developer (45–55 hrs/week) | **6 weeks** | **12–14 weeks** | 6–9 months (requires adding QA, signing, support) | Strictly enforce "macOS-first + Linux CI verification"; deliver cross-platform L1+L2 Proxy and Linux L3-Linux prototype in Phase 6, deferring macOS Network Extension to Phase 7 |
| **Mode B: Solo Part-Time** | 1 developer (15–20 hrs/week) | **12–14 weeks** | **24–28 weeks** | 12+ months | Ship a minimalist React Grid in Phase 3 (cut polished animations and complex charts); integrate only 1 Eco engine in Phase 5 (select the better of Obscura or Lightpanda) |
| **Mode C: 2–3 Person Core Team** | 1 Rust Runtime/Net + 1 Protocol/Swarm + 1 Tauri/UI | **4–5 weeks** (parallel tracks) | **8–10 weeks** (with full test coverage) | **4–5 months** | Start frontend Swarm Grid in Week 3 against a mock WebSocket stream; advance Linux/Windows packaging and automated benchmarking in parallel starting Week 7 |

> [!WARNING]
> **Non-Negotiable Architectural Red Lines (Never Skip, Even Under Scope Cuts)**:
> 1. The `BrowserDriver` trait abstraction boundary (prevents business logic from coupling to CDP or any single engine).
> 2. Enclave permission tiers (`autonomous` / `supervised` / `human_only`) and `allow_multi_cursor = false` by default on high-sensitivity Enclaves.
> 3. Every performance metric must be reproducible via automated benchmark scripts — never publish unverified hardware claims in the README.

---

## 2. Detailed Phase-by-Phase Work Breakdown Structure (WBS)

> **Issue Numbering Convention**: `W<week>-<seq>` maps directly to GitHub Issues; `P0` denotes a phase-blocking item, and `P1` denotes a high-value enhancement.

### Phase 1: Runtime Core (Weeks 1–2) — Daemon, Single-Hand Lifecycle & Enclave Persistence

#### Goals & Core Deliverables
- Scaffold a clean Rust 2024 Cargo Workspace with unified error handling, structured logging, and configuration loading.
- Implement `sahasrad` (Runtime Supervisor / Control Plane), exposing control-plane APIs over Unix Domain Socket (UDS) and an optional local loopback Axum HTTP/WS server.
- Define the 2D orthogonal state machine separating Engine Mode (`Eco` / `Full`) from Interaction Mode (`Headless` / `Observe` / `Takeover`).
- Deliver the first production-grade driver (Chromium CDP) behind the pluggable `BrowserDriver` trait, paired with SQLite WAL + CoW Profile cloning for isolated Enclave sessions and compact Short Handles snapshots.

#### Affected Workspace Crates / App
- `sahasra-core`, `sahasra-proto`, `sahasra-runtime`, `sahasra-vault`, `sahasrad`, `sahasra-cli`

#### Detailed Engineering Task List (Weekly Granularity)

| Issue ID | Week | Target Crate | Task Description | Priority |
| :--- | :--- | :--- | :--- | :--- |
| `W1-01` | Week 1 | Workspace / `sahasra-core` | Initialize Cargo Workspace (Rust 2024), shared dependencies, unified error enum `SahasraError`, structured logging (`tracing`), and core domain models (`Enclave`, `Hand`, `EngineMode`, `InteractionMode`, `PolicyMode`) | P0 |
| `W1-02` | Week 1 | `sahasra-core` | Implement `~/.sahasra/enclaves/<name>/enclave.toml` and global `config.toml` parsing/validation (`serde` + `toml`), supporting `autonomous` / `supervised` / `human_only` policy fields and secure defaults | P0 |
| `W1-03` | Week 1 | `sahasra-vault` | Build the persistent state database on `sqlx` + SQLite WAL (Enclaves, Hands, Session metadata, event audit tables), and integrate macOS Keychain / Linux Secret Service credential abstractions | P0 |
| `W1-04` | Week 1 | `sahasra-runtime` | Implement the Chromium discovery/launch manager (supporting system Chrome/Chromium paths and controlled launch flags), `tokio::process` lifecycle supervision, health heartbeats, and zombie-process cleanup (Drop/Signal handling) | P0 |
| `W1-05` | Week 1 | `sahasra-runtime` | Implement Enclave Profile directory isolation and Copy-on-Write fast cloning (macOS APFS `clonefile` / Linux `FICLONE` ioctl, with graceful fallback to hard links/directory copy on unsupported filesystems) | P1 |
| `W2-01` | Week 2 | `sahasra-proto` | Design and freeze the async `BrowserDriver` trait (navigation, click, type, wait, Cookie/Storage I/O, AXTree/DOM extraction, reserved Screencast hooks); implement the first `ChromiumCdpDriver` | P0 |
| `W2-02` | Week 2 | `sahasra-proto` | Implement basic interactive element extraction and stable Short Handles allocation (`@h1:e14` format), supporting atomic `open` / `click` / `type` / `wait` / `snapshot` actions | P0 |
| `W2-03` | Week 2 | `sahasrad` | Implement the `sahasrad` daemon main loop: UDS listener (`~/.sahasra/run/sahasrad.sock`) + optional loopback Axum REST/WS endpoints, PID lockfile, graceful shutdown (SIGTERM/SIGINT), and orphan-process recovery scan on restart | P0 |
| `W2-04` | Week 2 | `sahasra-cli` | Implement core subcommands `sahasra start`, `sahasra stop`, `sahasra status`, `sahasra enclave create/list`, `sahasra hand create/list/kill`, `sahasra open`, `sahasra snapshot`, `sahasra act`, and `--json` output | P0 |
| `W2-05` | Week 2 | Integration Tests | Write end-to-end integration tests: start `sahasrad` → create two Enclaves → verify strict Cookie isolation → restart Daemon and confirm persistent Profiles remount cleanly | P0 |

#### Phase Exit Criteria (DoD)
1. Full `cargo workspace` build and `cargo clippy --all-targets` pass with zero warnings.
2. Launching and destroying a Chromium Hand 20 consecutive times leaves zero zombie processes (`ps` verifies 0).
3. Two distinct Enclaves visiting the same local test site and writing Cookies/localStorage have complete mutual isolation; restarting a Hand in the same Enclave preserves its login state intact.
4. Cloning a 100 MB baseline Profile directory on macOS APFS completes in < 50 ms (CoW verified).

#### Phase 1 Demo Script (Week 2 Demo Script, ~2 Minutes)
```bash
# 1. Start the Runtime Supervisor
sahasra start
sahasra status

# 2. Create two strictly isolated Enclaves and a Browser Hand
sahasra enclave create work --policy autonomous
sahasra enclave create personal --policy human_only
sahasra hand create --name h1 --enclave work --engine full

# 3. Navigate, capture a Short Handles snapshot, and execute click/type actions
sahasra open h1 https://example.com
sahasra snapshot h1 --interactive
sahasra act h1 click @h1:e1

# 4. Demonstrate state persistence and clean shutdown
sahasra hand list --json
sahasra stop
```
- **Expected Result**: CLI responds over UDS in milliseconds, snapshot prints a compact Short Handles list, and zero Chromium child processes remain after shutdown.

---

### Phase 2: Swarm & MCP (Weeks 3–4) — Concurrent Swarms, Token Compression, RAM Budgeting & Cross-Agent Protocol

#### Goals & Core Deliverables
- Deliver one of the core differentiator engines: the **Swarm concurrent scatter-gather scheduler** (`sahasra swarm --concurrency 6 --task tasks.toml`).
- Ship the **Token Compression & Delta Diff engine** (compact AXTree, Delta Diff `--diff`, and batch macros to cut LLM round trips).
- Implement the **Global RAM Budget Governor** (dynamic throttling, queuing, and idle reclamation via `sysinfo` and OS memory statistics).
- Embed a standard MCP Server (`rmcp`) inside `sahasrad` so Claude Code, Codex, and OpenClaw can simultaneously share one local browser cluster, accompanied by the `ratatui` terminal dashboard `sahasra top`.

#### Affected Workspace Crates / App
- `sahasra-proto`, `sahasra-runtime`, `sahasra-swarm`, `sahasrad`, `sahasra-cli`

#### Detailed Engineering Task List (Weekly Granularity)

| Issue ID | Week | Target Crate | Task Description | Priority |
| :--- | :--- | :--- | :--- | :--- |
| `W3-01` | Week 3 | `sahasra-proto` | Upgrade the snapshot engine: prune invisible/decorative nodes, emit a compact structured AXTree, and implement snapshot-versioned **Delta Diff (`--diff`)** returning only added, removed, and modified nodes | P0 |
| `W3-02` | Week 3 | `sahasra-proto` | Implement the **Batch Macro** execution protocol: run `[fill, fill, click, wait_for]` sequentially in a single call, halting automatically on error and returning the partial diff to sharply reduce Agent turns | P0 |
| `W3-03` | Week 3 | `sahasra-swarm` | Design the `~/.sahasra/swarms/<name>.toml` task manifest schema; implement the concurrency pool and Scatter-Gather scheduler supporting `--concurrency N`, per-task timeouts, exponential-backoff retries, and structured JSON/Markdown aggregation | P0 |
| `W3-04` | Week 3 | `sahasra-runtime` | Build the **RAM Budget Governor**: periodically sample system available memory and full process-tree RSS per Hand (`sysinfo` + macOS/Linux OS APIs), enforce a configurable global hard memory cap (e.g., `max_memory_mb = 4096`), and automatically queue new Hands or reclaim the longest-idle Hand when thresholds are reached | P0 |
| `W3-05` | Week 3 | `sahasra-swarm` | Establish an internal event broadcast bus (Tokio `broadcast` channels): uniformly publish Hand state transitions, action events, virtual cursor target coordinates, memory telemetry, and error alerts (reused by both the TUI and the Phase 3 GUI) | P0 |
| `W4-01` | Week 4 | `sahasrad` | Implement the MCP Server using `rmcp` (supporting both stdio bridging via `sahasra mcp` and Streamable HTTP/SSE mounting), exposing tools: `hand_create`, `hand_navigate`, `hand_snapshot`, `hand_act`, `hand_macro`, `swarm_run`, `hand_close` | P0 |
| `W4-02` | Week 4 | `sahasrad` / `sahasra-core` | Implement cross-Agent concurrency locking and ownership tracking (recording `owner_agent` per Hand such as `claude-code` / `codex` / `openclaw`), and strictly filter `human_only` Enclaves so they are invisible to all MCP tools | P0 |
| `W4-03` | Week 4 | `sahasra-cli` | Build the `sahasra top` live terminal dashboard with `ratatui`: display all active Hands, owning Agent, current URL, RSS memory bars, global RAM Governor budget watermark, live action stream, and hotkeys to kill or pause Hands | P0 |
| `W4-04` | Week 4 | `sahasra-cli` | Complete `sahasra swarm`, `sahasra mcp`, `sahasra logs`, and MCP config generator helper commands for Claude Code / Codex (`sahasra mcp print-config`) | P1 |
| `W4-05` | Week 4 | Verification & Release | Pass a smoke test with Claude Code + Codex concurrently attached to `sahasrad` operating 6 Hands in parallel; tag and release **`v0.1.0-alpha`** | P0 |

#### Phase Exit Criteria (DoD)
1. `sahasra swarm --concurrency 6 --task tasks.toml` reliably completes parallel scraping/structured extraction across 12 target pages with ≥ 95% success rate (excluding target-site network failures), while memory stays bounded by the RAM Governor with zero OOMs.
2. Two external MCP clients (e.g., local Claude Code and a simulated Codex client) concurrently drive independent Hands through `sahasra mcp` with zero cross-talk; attempting to access a `human_only` Enclave via MCP returns an explicit `E_POLICY_DENIED` (or renders it completely invisible).
3. `sahasra top` sustains ≥ 10 FPS refresh at < 3% CPU while 6–12 Hands run concurrently.
4. Delta Diff produces a markedly smaller payload than a full snapshot under localized page updates (unit-tested for correctness ahead of the full Phase 5 benchmark).

#### Phase 2 Demo Script (Week 4 Demo Script — `v0.1.0-alpha`, ~3 Minutes)
```bash
# Terminal 1: Open the real-time cluster dashboard
sahasra top

# Terminal 2: Launch a 6-way concurrent Swarm for competitive research
sahasra swarm --concurrency 6 --task examples/competitor-research.toml --output out/report.json

# Terminal 3: In Claude Code, invoke an independent Hand over MCP and inspect snapshot diffs
# (Demonstrates Claude Code calling hand_navigate -> hand_macro -> hand_snapshot(diff=true))
```
- **Expected Result**: `sahasra top` displays 6 Swarm Hands + 1 Claude Code Hand running concurrently in real time, memory stays within the Governor budget watermark, idle instances are automatically released upon completion, and a consolidated JSON report is written.

---

### Phase 3: Control Deck (Weeks 5–6) — Tauri Swarm Grid, Live Multi-Cursor & Zero-restart Takeover

#### Goals & Core Deliverables
- Deliver the visually iconic, high-virality desktop control center: **`Sahasra Desk`** (`apps/sahasra-desk`, Tauri v2 + React + TypeScript menu-bar resident shell + Swarm Grid multi-tile view).
- Implement **The Eye lightweight real-time telemetry and visual streaming** (on-demand CDP Screencast with adaptive frame-rate and resolution scaling).
- Implement **Agent Multi-Cursor visual concurrency**: overlay Agent-badged virtual cursors, click ripples, and live action labels onto each Hand viewport.
- Deliver **same-engine Zero-restart Takeover** and `supervised` policy interception (automatically pausing on payment/login/CAPTCHA or `pause_on_urls` matches, notifying the human to step in, and handing back seamlessly via `resume`).

#### Affected Workspace Crates / App
- `sahasra-core`, `sahasra-proto`, `sahasra-swarm`, `sahasrad`, `sahasra-cli`, `apps/sahasra-desk`

#### Detailed Engineering Task List (Weekly Granularity)

| Issue ID | Week | Target Crate / App | Task Description | Priority |
| :--- | :--- | :--- | :--- | :--- |
| `W5-01` | Week 5 | `apps/sahasra-desk` | Initialize the Tauri v2 + React + Vite + Tailwind app (`Sahasra Desk`): system tray / menu-bar icon (showing live Hand count, RAM watermark, pending approval badge), main window, and auto-reconnecting `sahasrad` WebSocket client | P0 |
| `W5-02` | Week 5 | `sahasra-proto` / `sahasrad` | Implement on-demand **CDP Screencast** (`Page.startScreencast` / `screencastFrameAck`) in `ChromiumCdpDriver`, supporting tiered bitrates and frame rates (2–5 FPS low-res in Grid thumbnails vs. 20–30 FPS crisp HD in Focus Takeover mode) | P0 |
| `W5-03` | Week 5 | `sahasra-proto` / `sahasrad` | Implement `Takeover` reverse input injection (CDP `Input.dispatchMouseEvent` / `Input.dispatchKeyEvent` / wheel / paste) and enforce the `Headless ↔ Observe ↔ Takeover` state-transition lock (suspending Agent write actions during Takeover) | P0 |
| `W5-04` | Week 5 | `apps/sahasra-desk` | Build the **Swarm Grid multi-tile view** (supporting 2×2, 3×2, and 4×3 layouts): Canvas/`ImageBitmap` frame rendering, Hand status LEDs, current URL, RSS usage, and one-click expansion into Focus mode | P0 |
| `W5-05` | Week 5 | `sahasra-core` / `sahasra-swarm` | Build the `supervised` policy interception engine: upon matching `pause_on_urls` (e.g., `*/checkout*`, `*/login*`) or high-risk actions (`submit` / `delete` / detected CAPTCHA nodes), automatically transition the Hand to `PendingTakeover` and fire a desktop notification | P0 |
| `W6-01` | Week 6 | `apps/sahasra-desk` | Implement the **Agent Multi-Cursor overlay**: smoothly interpolate and render virtual cursors, Agent badges (Claude / Codex / Swarm), target-element bounding highlights, and a right-hand real-time Action Timeline driven by The Eye event stream | P0 |
| `W6-02` | Week 6 | `apps/sahasra-desk` / `sahasra-cli` | Wire up the end-to-end **Zero-restart Takeover** flow: clicking "Take Over" in the GUI or running `sahasra takeover hand-03` in the terminal immediately focuses and unlocks interactive control of that Hand; clicking "Hand Back" or running `sahasra resume hand-03` resumes Agent execution and refreshes snapshot context automatically | P0 |
| `W6-03` | Week 6 | `apps/sahasra-desk` | Add the global emergency stop (Kill Switch / Pause All), quick Enclave policy switcher panel, and basic reconnect/error banners | P1 |
| `W6-04` | Week 6 | Repo-wide | Polish end-to-end UX, record the 60-second Swarm Grid demo video, author the public README and Quickstart guide, and release **`v0.2.0-mvp`** | P0 |

#### Phase Exit Criteria (DoD)
1. Swarm Grid renders 6 active Hand thumbnail streams plus Agent virtual cursors smoothly on Apple Silicon macOS with zero frontend memory leaks (flat memory curve over 30 minutes of continuous observation).
2. Running `sahasra takeover hand-03` (or clicking in the GUI) transitions into interactive control with **zero process restart**; after the human logs in, clicks, or fills forms and triggers `resume`, the Agent immediately continues on the live DOM without reloading or re-authenticating.
3. `supervised` mode intercepts 100% of subsequent Agent actions when matching configured `pause_on_urls`, immediately alerting via menu bar and desktop notification until explicitly approved or handed back.

#### Phase 3 Demo Script (Week 6 Demo Script — `v0.2.0-mvp` Flagship Launch Demo, ~60–90 Seconds)
1. Launch `Sahasra Desk` (`sahasra-desk`), displaying a crisp 3×2 **Swarm Grid** with the live RAM Governor meter in the menu bar.
2. Run `sahasra swarm --concurrency 6 --task demo-launch.toml` in the terminal (simultaneously mixing in a Claude Code MCP task).
3. All 6 tiles light up simultaneously as color-coded **Agent Multi-Cursors** glide across pages, clicking and filling forms in parallel.
4. `hand-03` navigates to a login/sensitive submission page, hits the `supervised` policy, highlights amber automatically, and triggers a native desktop notification.
5. The developer runs `sahasra takeover hand-03` (or double-clicks the `hand-03` tile), completes the confirmation directly with keyboard and mouse at **zero restart**, and clicks "Hand Back" (`sahasra resume hand-03`).
6. The Agent seamlessly picks up the remaining steps until all 6 tiles turn green.

---

### Phase 4: Orchestration & Unified CLI Hand (Weeks 7–8) — DAG Orchestration & Unified Browser + CLI Execution

#### Goals & Core Deliverables
- Deliver the highest-scoring differentiating capability (95/100): **Unified Browser + CLI Execution (CLI Hand)**, allowing shell scripts, Playwright/curl/Python tools, and Browser Hands to share the exact same Enclave context, credential references, and future network policies.
- Build the **declarative DAG workflow orchestration engine (`/orchestrate`)** on `petgraph`, supporting sequential chains, parallel fan-out, conditional branching, and mixed Browser Steps + CLI Steps.
- Deliver **task Checkpointing and human Approval Gates**, allowing long-running pipelines to resume cleanly from the failed node after interruption.

#### Affected Workspace Crates / App
- `sahasra-core`, `sahasra-runtime`, `sahasra-swarm`, `sahasra-vault`, `sahasrad`, `sahasra-cli`, `apps/sahasra-desk`

#### Detailed Engineering Task List (Weekly Granularity)

| Issue ID | Week | Target Crate / App | Task Description | Priority |
| :--- | :--- | :--- | :--- | :--- |
| `W7-01` | Week 7 | `sahasra-core` | Define the DAG Workflow TOML schema (`nodes`, `depends_on`, `kind = browser|cli|approval`, `inputs`/`outputs` variable interpolation, `retry`, `timeout`) with static cycle detection | P0 |
| `W7-02` | Week 7 | `sahasra-swarm` | Build the DAG scheduler on `petgraph`: topological sorting, dynamic ready-queue execution, upstream artifact passing (JSON/file paths), and shared concurrency quotas integrated with the RAM Governor | P0 |
| `W7-03` | Week 7 | `sahasra-runtime` | Implement the **CLI Hand executor**: run arbitrary shell commands in supervised subprocesses with automatic Enclave metadata environment injection, working-directory isolation, live stdout/stderr streaming, and timeout/signal termination | P0 |
| `W7-04` | Week 7 | `sahasra-cli` | Implement `sahasra exec --enclave <name> -- <cmd>` and `eval "$(sahasra env <name>)"` (laying the unified interface for Phase 6 proxy environment variables and active Enclave context) | P0 |
| `W8-01` | Week 8 | `sahasra-vault` / `sahasra-swarm` | Implement DAG **node-level Checkpointing**: atomically persist each completed node's outputs and state to SQLite, supporting `sahasra orchestrate resume <run-id>` from the last checkpoint | P0 |
| `W8-02` | Week 8 | `sahasra-swarm` / `apps/sahasra-desk` | Implement **Approval Gate (human approval node)**: automatically suspend the DAG at sensitive nodes, display upstream output diffs/screenshots in `Sahasra Desk` and CLI, and resume only after approval or parameter edits | P0 |
| `W8-03` | Week 8 | `apps/sahasra-desk` | Add a **Workflow DAG Topology View** and **CLI Hand Live Log Terminal Panel** to Control Deck, viewable side-by-side with live Browser Hand tiles | P1 |
| `W8-04` | Week 8 | `sahasrad` / Verification | Expose `orchestrate_run`, `orchestrate_status`, and `cli_exec` over MCP; pass an end-to-end mixed Browser + CLI pipeline test; release **`v0.3.0-beta`** | P0 |

#### Phase Exit Criteria (DoD)
1. A 6-node hybrid DAG — "3 parallel Browser Hands collecting data → 1 CLI Hand (Python/Bun cleaning) → 1 Approval Gate → 1 Browser Hand submitting results" — executes end-to-end without error.
2. Force-killing `sahasrad` at node 4, restarting, and executing `resume` hits checkpoints for nodes 1–3 (skipping re-execution) and reruns only node 4 onward.
3. `eval "$(sahasra env work)"` and `sahasra exec --enclave work -- env` inject the Enclave ID, isolated data path, and unified runtime handles correctly, while rejecting unauthorized Agent CLI execution against `human_only` Enclaves.

#### Phase 4 Demo Script (Week 8 Demo Script — `v0.3.0-beta`, ~3 Minutes)
```bash
# 1. Run a hybrid Browser + CLI release-audit DAG
sahasra orchestrate run workflows/release-audit.toml
# DAG topology:
#   [Browser x3: check docs/status page/tickets] -> [CLI: run bun aggregator] -> [Approval Gate: human preview] -> [Browser: submit summary]

# 2. Show a terminal command sharing the exact same Enclave context
sahasra exec --enclave work -- curl -s https://httpbin.org/get | head -n 10

# 3. Simulate an interruption and demonstrate checkpoint resume
sahasra orchestrate resume <run-id>
```
- **Expected Result**: Control Deck illuminates DAG node states live, CLI Hand log streams appear alongside Browser Hand tiles, and clicking Approve automatically drives the final step to completion.

---

### Phase 5: Multi-Engine Eco Matrix & Benchmarks (Weeks 9–10) — Lightweight Engine Matrix, Migration, Hibernation & Empirical Benchmarks

#### Goals & Core Deliverables
- Collect the architectural dividend of the pluggable `BrowserDriver` trait: benchmark and integrate the **`Eco` mode lightweight engine matrix** (prioritizing Rust-native **Obscura** and **Moli**, supporting **Lightpanda** strictly as an out-of-process BYOB binary, while retaining **Chromium** as the `Full` mode baseline).
- Implement **Engine Migration (best-effort cross-engine state migration)** with transparent fidelity boundaries and zero inflated claims.
- Implement **Session Resume (idle hibernation and checkpoint wake-up)** integrated with the RAM Budget Governor to reclaim physical memory automatically.
- Build the automated benchmark suite and publish the inaugural *Sahasra v0.4 Empirical Performance Benchmark Report*.

#### Affected Workspace Crates / App
- `sahasra-proto`, `sahasra-runtime`, `sahasra-vault`, `sahasrad`, `sahasra-cli`

#### Detailed Engineering Task List (Weekly Granularity)

| Issue ID | Week | Target Crate | Task Description | Priority |
| :--- | :--- | :--- | :--- | :--- |
| `W9-01` | Week 9 | `sahasra-proto` / `sahasra-runtime` | Conduct local availability and protocol-compatibility evaluation of Obscura (Rust), Moli (Rust), and Lightpanda (Zig); author the engine capability matrix struct (`DriverCapabilities`: JS/SPA support, Screencast support, IndexedDB support, license classification) | P0 |
| `W9-02` | Week 9 | `sahasra-proto` | Implement the primary Rust `Eco` mode driver (`ObscuraDriver` or `MoliDriver`, selected based on empirical smoke testing), integrating cleanly with `BrowserDriver` and the snapshot pipeline | P0 |
| `W9-03` | Week 9 | `sahasra-proto` / `sahasra-runtime` | Implement `LightpandaExternalDriver` via **strict out-of-process isolation (BYOB: Bring Your Own Binary, communicating solely over external CDP WebSocket with zero static/dynamic linking and no bundled binaries)** to completely eliminate `AGPL-3.0-only` license contagion | P0 |
| `W9-04` | Week 9 | `sahasra-runtime` | Implement automatic engine routing and fallback (`--engine auto|eco|full`): route read-only scraping/doc lookup to `Eco` mode by default; automatically escalate to Chromium (`Full` mode) on render failure, Takeover visual requests, or complex authenticated flows | P0 |
| `W10-01` | Week 10 | `sahasra-vault` / `sahasra-runtime` | Implement **Engine Migration (cross-engine transfer)**: serialize current URL, Cookies, localStorage, and exportable form snapshots to rebuild context in the target engine; emit a `MigrationReport` explicitly flagging non-migrated state (JS memory heap / IndexedDB / ServiceWorker / ephemeral sessionStorage) | P0 |
| `W10-02` | Week 10 | `sahasra-runtime` / `sahasra-vault` | Implement **Session Resume (hibernation & wake-up)**: when a Hand idles past `idle_hibernate_secs` or RAM pressure hits threshold, persist an encrypted session checkpoint to `sahasra-vault` and fully terminate the child process (driving residual child RSS to 0); cold-restore automatically from checkpoint on next access | P0 |
| `W10-03` | Week 10 | Benchmark Suite | Build the reproducible benchmark harness covering the first 6 of the 7 tests in Section 4 (cold start, 6/12/24 concurrent RAM, hibernation resume, 10-category Token compression, Screencast latency, and Engine Migration matrix) | P0 |
| `W10-04` | Week 10 | Docs & Release | Execute 3 full benchmark rounds on fixed reference hardware, publish the empirical benchmark report, align all documentation claims with measured figures, and release **`v0.4.0-rc`** | P0 |

#### Phase Exit Criteria (DoD)
1. At least **2 engine classes** run seamlessly (Chromium `Full` + at least 1 `Eco` lightweight engine, ideally Obscura/Moli + optional BYOB Lightpanda), and identical MCP/CLI scripts switch engines solely via `--engine`.
2. Hibernated Hand child processes terminate completely (absent from `ps`), and `sahasra resume` restores URL and login Cookies within gate latency bounds.
3. Cross-engine migration emits an objective fidelity matrix across all 4 application categories with zero silent state loss (`warnings` always explicitly reported).
4. Repository dependency graph passes `cargo deny` / license audit verifying zero AGPL code enters Sahasra build artifacts.

#### Phase 5 Demo Script (Week 10 Demo Script — `v0.4.0-rc`, ~3 Minutes)
```bash
# 1. Launch a 12-way mixed-engine Swarm (10 Eco scraping + 2 Full interactive) and compare per-Hand RAM in sahasra top
sahasra swarm --concurrency 12 --engine auto --task examples/eco-mixed-crawl.toml

# 2. Demonstrate automatic hibernation and wake-up (observe process exit / 0 child RSS -> on-demand restore)
sahasra hand hibernate h-eco-01
sahasra top --once
sahasra resume h-eco-01

# 3. Demonstrate Eco -> Full cross-engine escalation with MigrationReport
sahasra hand migrate h-eco-02 --to full --verbose

# 4. Reproduce a subset of the benchmark report with a single command
sahasra bench --suite startup,token --output bench/v0.4-report.md
```
- **Expected Result**: Directly contrasts measured startup latency and memory between `Eco` and `Full` modes; hibernated processes exit cleanly with zero residue; migration prints migrated state and unsupported-state warnings transparently.

---

### Phase 6: Proxy Enclave & Semantic Multi-Cursor Sync (Weeks 11–12+) — Network Policy Isolation, Semantic Sync & Security Hardening

#### Goals & Core Deliverables
- Honestly deliver the **layered Proxy Enclave architecture (`sahasra-net`)** with explicit L1 / L2 / L3 capability tiers (aligned with documents `02` and `03`), positioned for **workspace network policy, traffic auditing, accidental direct-egress prevention, and unified Browser/CLI proxy configuration** (explicitly never promising "anti-ban" or risk-control evasion):
  - **L1 (Application-Layer Loopback Proxy Multiplexer + Unified Env Injection, cross-platform zero-privilege default)**: Local Loopback proxy multiplexer (HTTP/HTTPS CONNECT + SOCKS5 upstream), application-layer **Fail-Closed** blocking on upstream drop, and automatic injection into both Browser Hands and CLI Hands (`sahasra exec` / `env`).
  - **L2 (Protocol Leak Protection, Pre-flight Auditing & Auth-Safe Cache, cross-platform default overlay)**: Remote DNS resolution (SOCKS5h / HTTP CONNECT), WebRTC non-proxied UDP policy restriction, pre-launch proxy pre-flight check (GeoIP / ASN / egress IP consistency verification), request-level domain audit logging, and controlled public static asset caching (shared only across non-strict Enclaves for `Cache-Control: public, immutable`, bypassed whenever `strict_isolation = true`).
  - **L3 (OS-Level Kernel/Container Hard Isolation Fail-Closed, with explicit platform boundaries)**: Deliver the **L3-Linux (Network Namespace + `nftables`) anti-direct-egress prototype** on Linux; provide an optional **L3-Container (lightweight container `--network=none` + UDS bridge)** path on macOS alongside a macOS Network Extension feasibility report and signing/entitlement constraints document — never claiming 100% native macOS kernel blocking without Apple Entitlements.
- Deliver **Human Multi-Cursor semantic multi-window synchronization (`/sync`)**: as a human operates the leader window, actions synchronize across follower Enclave windows using semantic locators (AX Role/Label/Name first, CSS/coordinates fallback), supporting `--jitter` timing randomization and per-Enclave vault template variables such as `{{email}}` and `{{totp}}`; high-sensitivity Enclaves enforce `allow_multi_cursor = false` by default.
- Complete end-to-end security hardening, cross-platform macOS + Linux regression testing, and release **`v0.5.0`**.

#### Affected Workspace Crates / App
- `sahasra-net`, `sahasra-core`, `sahasra-swarm`, `sahasra-vault`, `sahasrad`, `sahasra-cli`, `apps/sahasra-desk`

#### Detailed Engineering Task List (Weekly Granularity)

| Issue ID | Week | Target Crate / App | Task Description | Priority |
| :--- | :--- | :--- | :--- | :--- |
| `W11-01` | Week 11 | `sahasra-net` | Implement the Enclave-bound **Loopback Proxy Multiplexer** (HTTP CONNECT / SOCKS5 upstream forwarding, isolated connection pools, domain allowlist/denylist policy engine, and SQLite/JSONL traffic audit logs) | P0 |
| `W11-02` | Week 11 | `sahasra-net` | Implement **proxy pre-flight checks and Fail-Closed protection**: verify upstream egress IP, GeoIP region, and ASN prior to launching a Hand; immediately block all subsequent traffic with an explicit error if the upstream proxy drops or fails health checks — never silently falling back to direct host egress | P0 |
| `W11-03` | Week 11 | `sahasra-net` | Implement controlled public static asset caching (enabled only when `strict_isolation = false` and response headers strictly declare `Cache-Control: public, immutable`; never caching Cookie/Auth headers); automatically inject the proxy endpoint into Browser Hand launch flags and `sahasra exec`/`env` | P0 |
| `W11-04` | Week 11 | `sahasra-net` | Implement the **Linux L3-Linux OS hard-isolation prototype** (Linux Network Namespace + veth + `nftables` rules allowing egress solely through the Enclave Loopback Proxy) and publish the macOS Network Extension technical evaluation & L3-Container alternative guide | P1 |
| `W12-01` | Week 12 | `sahasra-swarm` / `sahasra-proto` | Implement the **Human Multi-Cursor semantic sync engine (`/sync`)**: capture semantic interaction features from the leader window (Role + Accessible Name + relative context), dynamically re-resolve targets in follower Hands over the broadcast bus, and execute with configurable `--jitter <min-ms..max-ms>` | P0 |
| `W12-02` | Week 12 | `sahasra-vault` / `sahasra-swarm` | Implement secure template variable injection (`{{email}}`, `{{username}}`, `{{totp}}`, resolved per target Enclave from Vault/Keychain without plaintext ever hitting logs); enforce `allow_multi_cursor = false` defaults and secondary confirmation on sync allowlists | P0 |
| `W12-03` | Week 12 | `apps/sahasra-desk` | Add the **Network Audit Panel** (egress IP, domain allow/block log, proxy health LED, explicit `L1 / L2 / L3` isolation badge) and **Sync Group Management UI** to Control Deck | P0 |
| `W12-04` | Week 12+ | Repo-wide Security & QA | Run the full Proxy Enclave leak test suite (DNS / WebRTC / Fail-Closed), security audit (cross-Enclave Prompt Injection boundaries, `0600` UDS permissions), and macOS arm64 + Linux regression suite; release **`v0.5.0`** | P0 |

#### Phase Exit Criteria (DoD)
1. Under L1 + L2, both Browser Hands and `sahasra exec` route through their Enclave's Loopback proxy; killing the upstream proxy causes all new requests to fail closed within 1 second, with blocking events accurately logged.
2. Under the Linux L3-Linux prototype, even a child process that explicitly bypasses `HTTP_PROXY` (`curl --noproxy '*'`) is blocked by `nftables` (0 bytes leaked to the host default route).
3. Human Multi-Cursor sync completes semantic form filling and independent `{{email}}`/`{{totp}}` injection across 4 follower windows with differing viewport dimensions; attempting to enroll a high-sensitivity Enclave with `allow_multi_cursor = false` is hard-rejected.
4. UDS socket permissions are strictly `0600`, and all Vault secrets reside in the OS Keychain rather than plaintext config files.

#### Phase 6 Demo Script (Week 12+ Demo Script — `v0.5.0`, ~3 Minutes)
```bash
# 1. Demonstrate Enclave network pre-flight + unified Browser/CLI proxy + Fail-Closed on drop
sahasra enclave inspect corp-eu --net-check
sahasra exec --enclave corp-eu -- curl -s https://api.ipify.org
# (Kill the test upstream proxy and retry -> observe immediate Fail-Closed block and Desk audit alert)

# 2. Demonstrate Human Multi-Cursor semantic sync (mixed resolutions + per-Enclave template vars)
sahasra sync start --leader hand-01 --followers hand-02,hand-03,hand-04 --jitter 120ms..450ms
# (Type "{{email}}" and "{{totp}}" in the leader window -> observe all 4 windows securely inject distinct credentials)
```
- **Expected Result**: Network panel clearly displays isolation tier and live traffic audit; upstream outage yields zero direct-egress leaks; multi-window sync works reliably across varying resolutions via semantic targeting while sensitive Enclaves remain locked out.

---

### Phase 7: Post-MVP Commercial, Ecosystem & Platform Scaling (Months 4–9)

Once Phases 1–6 validate the local prototype and open-source community adoption, Phase 7 expands commercialization and platform reach based on real market feedback:

| Track | Target Window | Core Deliverables | Pre-Validation Gate |
| :--- | :--- | :--- | :--- |
| **Track A: Cross-Platform & Distribution Maturity** | Months 4–5 | macOS Developer ID code signing & notarization, Homebrew Formula / Cask, Windows 11 support (Named Pipe + Tauri MSI), Linux AppImage/deb/rpm packages, formal macOS Network Extension evaluation & application | GitHub community telemetry confirms OS demand distribution |
| **Track B: Pro Commercial Edition & Advanced Engines** | Months 4–6 | Offline cryptographic License verification, uncapped high-concurrency Swarm tuning, advanced DAG template library, observability replay recording (Action Video/Trace Export), optional **Camoufox** engine driver integration | Interviews with first 100 seed users validate Pro willingness-to-pay |
| **Track C: Multimodal Hand Ecosystem** | Months 5–7 | Expand beyond Browser + CLI Hands to **API Hand** (controlled native HTTP/GraphQL execution), **Desktop Hand** (via OS Accessibility APIs), and **MCP Hand** (governing arbitrary external MCP Servers under Enclave policies & DAG orchestration) | Community submits concrete cross-tool orchestration workflows |
| **Track D: Team Self-Hosted & Hosted Cloud** | Months 7–9 | Team Control Plane (shared Enclave templates, RBAC, centralized SIEM audit log export, SSO); Cloud usage-billed cluster (seamlessly proxying the local `sahasrad` protocol to elastic remote container/microVM pools, rivaling Browserbase while preserving an identical local dev experience) | At least 3–5 Design Partners confirm explicit commercial purchase intent |

---

## 3. Key Milestones & Release Cadence (Release Plan)

### 3.1 Release Pipeline & Quality Gate Flow

```mermaid
flowchart LR
    DEV["Feature & Crate Implementation"]
    CI["CI Gate: cargo test + clippy + cargo deny"]
    BENCH["Benchmark & Leak Verification Gate"]
    DOGFOOD["48h Dogfooding (Claude Code + Codex)"]
    REL["Tagged Release + Honest Known-Limits Note"]

    DEV --> CI
    CI --> BENCH
    BENCH --> DOGFOOD
    DOGFOOD --> REL
```

### 3.2 Five Core Release Milestones

| Version | Target Timing | Positioning & Audience | Core Delivered Loop | Mandatory Release Blockers | Explicitly Excluded (Honest Disclosure) |
| :--- | :--- | :--- | :--- | :--- | :--- |
| **`v0.1.0-alpha`** | **Week 4** | Internal dogfooding / core developers (CLI + Daemon only) | `sahasrad` + Chromium Hand + `sahasra swarm` concurrency + RAM Governor + `rmcp` MCP Server + `sahasra top` | 20 start/stop cycles with zero zombie processes; Claude Code + Codex dual-client concurrency with zero cross-talk; `human_only` invisible to MCP | No desktop GUI, Chromium only, no Proxy Enclave |
| **`v0.2.0-mvp`** | **Week 6** | **First Public Milestone** (GitHub Open Source / early beta / Product Hunt pre-launch) | `Sahasra Desk` (`apps/sahasra-desk`) Swarm Grid + Agent Multi-Cursor + **Zero-restart Takeover** + `supervised` auto-pause notifications | 6-way live streaming stable for 30 minutes with zero memory leaks; 100% Zero-restart Takeover and Hand Back reliability; 60-second demo video reproducible in one take | Prebuilt binary for macOS arm64 only (source build on Linux); no DAG, no multi-engine, no proxy isolation |
| **`v0.3.0-beta`** | **Week 8** | Heavy early automation users (Vibe Coding / QA / researchers) | `petgraph` hybrid DAG orchestration + **CLI Hand** (`sahasra exec` / `env`) + Checkpoint resume + Approval Gate | 6-node hybrid DAG passes end-to-end; force-kill & restart checkpoint resume accurately skips completed nodes | Multi-engine and network policy isolation not yet active |
| **`v0.4.0-rc`** | **Week 10** | Performance-sensitive & high-concurrency users | `Eco` multi-engine matrix (Obscura / Moli / external BYOB Lightpanda) + Engine Migration + Session Resume hibernation + **Inaugural Public Benchmark Report** | Benchmark gates `BG-01` through `BG-06` publish measured results; `cargo deny` confirms zero AGPL code linked; hibernated child process RSS = 0 | Explicitly publish per-Eco-engine web compatibility boundaries and cross-engine migration limits |
| **`v0.5.0`** | **Week 12+** | Complete local runtime (ready for commercialization & 1.0 stabilization) | Layered Proxy Enclave (cross-platform L1+L2 + Linux L3-Linux prototype) + traffic auditing + Fail-Closed + **Human Multi-Cursor semantic sync** | Leak gate `BG-07` passes (L1+L2 Fail-Closed & zero escape on Linux L3); sensitive Enclaves block sync by default; UDS permission & Keychain security checks pass | Native macOS kernel Network Extension and Windows installer deferred to Phase 7 |

### 3.3 Release Engineering Standards (Release Hygiene)
- **SemVer + Transparent Disclosures**: Every `0.x` Release Notes header includes standardized *Measured Metrics for This Release* and *Known Boundaries & Unsupported Cases* sections to earn engineering trust.
- **Single-Command Reproducibility**: Every release ships runnable TOML manifests and demo scripts under `examples/` so users can reproduce that phase's demo within 5 minutes of download.
- **Configuration Compatibility Contract**: Both `enclave.toml` and `workflow.toml` enforce `schema_version = 1` starting in `v0.2.0-mvp` to avoid breaking upgrades for early adopters.

---

## 4. Benchmark & Verification Gates

### 4.1 Benchmark Principles & Standardized Environment

> [!CAUTION]
> **Iron Rule: All historical concept numbers are downgraded to "hypotheses awaiting validation" and MUST NEVER be published as external promises before empirical verification passes.**
> Competitive analysis already demonstrated that figures like "100 ms Lightpanda startup", "fixed 30 MB RAM", "80%–90% Token reduction", or "0 MB hibernation" depend heavily on page complexity, V8/Zig heap behavior, and OS memory accounting definitions (RSS vs. Private Dirty vs. Compressed Memory). Every public Sahasra metric must come directly from the reproducible benchmark suite defined below.

- **Standard Reference Hardware (Reference Machines)**:
  - **Bench-Mac**: Apple Silicon Mac (macOS 27.0.1 `arm64`, 16 GB+ Unified Memory, APFS), with idle background load recorded.
  - **Bench-Linux**: Dedicated Linux x86_64/arm64 host (Ubuntu 24.04 LTS, kernel ≥ 6.8, supporting `FICLONE` and `nftables`).
- **Testing Discipline**:
  - Every benchmark executes **1 warmup round + 5 measured rounds**, consistently reporting `P50`, `P95`, `P99`, and standard deviation.
  - Page benchmarks run dual-track: against a local static/replay mirror server (deterministically eliminating WAN jitter) plus a reference set of live public websites.
  - Raw benchmark JSON outputs and generation scripts are archived per release under `benchmarks/results/<version>/`.

---

### 4.2 Seven Benchmark Plans & Verification Gates

#### BG-01: Engine Cold Start Latency Benchmark
- **Comparison Matrix**: `Chromium (Full)` vs. `Obscura (Rust)` vs. `Moli (Rust)` vs. `Lightpanda (Zig, External Binary)`
- **Measured Metrics**:
  1. `T_cdp_ready`: Elapsed time (ms) from child-process `spawn` to the first successful CDP/Driver control-port handshake.
  2. `T_first_snapshot`: Total elapsed time (ms) from cold start through navigating to a local static benchmark page and a local SPA benchmark page until the first valid Short Handles snapshot is produced.
- **Reproduction Method**: Clear OS page-cache effects (or explicitly separate cold-disk start from warm-binary-cache start) and execute 20 serial runs to compute P50/P95.
- **Quality Gates**:
  - `Chromium (Full)`: `T_cdp_ready` P95 ≤ 1,500 ms.
  - At least 1 integrated `Eco Engine`: `T_cdp_ready` P50 substantially faster than Chromium (target speedup ≥ 3×; publish actual measured numbers directly without chasing the "100 ms" myth).
  - Bound Milestone: `v0.4.0-rc`.

#### BG-02: Concurrent Hand Memory Footprint & RAM Governor Stress Test
- **Concurrency Ladder**: `6 Hands` / `12 Hands` / `24 Hands` concurrently (measuring both "Pure Full Chromium" and "Eco/Full Hybrid Policy").
- **Measured Metrics**:
  1. `Peak_RSS_MB` and `Steady_RSS_MB` (aggregated across the full process tree, including browser main + Renderer/GPU/Network subprocesses, never cherry-picking the main process alone).
  2. Marginal memory per Hand (ΔMB / Hand).
  3. **RAM Governor Intervention Test**: Configure a tight memory cap (e.g., `max_memory_mb = 2048`) and submit 24 concurrent tasks; verify queuing engages, peak usage converges within cap + 15% tolerance, and zero OOM kills occur.
- **Quality Gates**:
  - `v0.2.0-mvp` (6-way Chromium): Zero OOMs; RAM Governor blocks new spawns or triggers idle reclamation within 5 seconds of crossing threshold.
  - `v0.4.0-rc` (12/24-way hybrid): Steady-state marginal RSS per `Eco` Hand is substantially lower than Chromium (target ≤ 35% of Chromium; publish measured figures transparently).
  - Bound Milestones: `v0.1.0-alpha` (baseline), `v0.4.0-rc` (full matrix).

#### BG-03: Hibernation & Session Resume Fidelity Test
- **Test Scenario**: Create 6 authenticated Hands mid-way through a multi-step form → trigger hibernation (`sahasra hand hibernate` or idle timeout) → wait 10 seconds → run `sahasra resume`.
- **Measured Metrics**:
  1. Hibernated child process count and residual process-tree RSS (verifying **0 MB child-process footprint**, recording only KB-scale metadata overhead inside `sahasrad`).
  2. `T_resume`: Elapsed time from receiving `resume` until an interactive snapshot is ready (P50/P95).
  3. State fidelity scores: URL match rate, HttpOnly & standard Cookie restore rate, localStorage key-value restore rate, and unsubmitted form-draft restore rate.
- **Quality Gates**:
  - Zero residual browser child processes (**0**) after hibernation; reasonable per-Hand Vault checkpoint disk size (record measured value).
  - **100%** Cookie and URL restore rate; **100%** localStorage restore rate; `T_resume` P95 ≤ 2,500 ms (`Full` mode) / ≤ 800 ms (`Eco` mode).
  - Bound Milestone: `v0.4.0-rc`.

#### BG-04: Token Compression Ratio & Lossless Recall Benchmark (10 Real-World Page Categories)
- **Benchmark Corpus (10 representative page categories, pinned as offline replay snapshots to prevent live-site drift)**:
  1. Long-form technical documentation (e.g., MDN / Rust Docs)
  2. Code hosting PR/Issue lists (e.g., GitHub)
  3. Multi-column news & portal homepages
  4. E-commerce product detail pages (with SKU pickers and reviews)
  5. Heavy SPA analytics dashboards (multi-chart with filter bars)
  6. Enterprise SaaS CRM / dense multi-column data tables
  7. Login and multi-step OAuth / signup forms
  8. Search engine results pages (SERP)
  9. Community forums & nested comment threads (e.g., Hacker News / Discourse)
  10. Infinite-scroll social media feeds
- **4 Compared Representations**:
  - `Baseline A`: Raw uncompressed HTML
  - `Baseline B`: Full unpruned browser AXTree JSON
  - `Sahasra C`: Sahasra Compact Snapshot (Short Handles `@hN:eM`)
  - `Sahasra D`: Delta Diff (`--diff`) after a single UI interaction (e.g., opening a menu or typing a filter)
- **Measured Metrics**: Count tokens with a standardized open tokenizer (`tiktoken` `o200k_base`), compute reduction percentage versus Baselines A and B, and measure **task-completion recall** (verifying via a fixed test suite that an Agent reading only the Compact Snapshot reliably locates target interactive elements — preventing over-compression from dropping critical controls).
- **Quality Gates**:
  - Across all 10 categories, average reduction ≥ 60% vs. full AXTree and ≥ 85% vs. raw HTML (publish the exact empirical range without pre-committing to "80%–90%").
  - Key interactive element recall ≥ 98%; Delta Diff achieves ≥ 70% further token reduction vs. full Compact Snapshot on localized DOM updates.
  - Bound Milestones: `v0.1.0-alpha` (initial unit validation), `v0.4.0-rc` (full 10-category report).

#### BG-05: Zero-restart Takeover Frame Rate & Input Latency Benchmark
- **Test Scenarios**:
  - Scenario A: Swarm Grid 6-way concurrent thumbnail monitoring (target 3–5 FPS).
  - Scenario B: Single-Hand Focus mode executing `Zero-restart Takeover` (target 20–30 FPS) under rapid mouse movement, clicking, continuous typing, and wheel scrolling.
- **Measured Metrics**:
  1. `TTFF` (Time To First Frame): Elapsed time from invoking `takeover` to rendering the first frame in `Sahasra Desk`.
  2. Measured rendering FPS and frame-drop rate.
  3. `Input_RTT`: End-to-end latency (ms) from key/click event in the `Sahasra Desk` window to receipt by an in-page test script and reflected pixel change.
  4. Hand-back consistency: Immediately run `snapshot --diff` after Takeover ends, verifying zero handle corruption or protocol deadlocks.
- **Quality Gates**:
  - `TTFF` P95 ≤ 400 ms; Focus Takeover measured FPS ≥ 20 FPS; `Input_RTT` P95 ≤ 120 ms (local loopback).
  - Total `sahasra-desk` CPU usage ≤ 25% in 6-way thumbnail monitoring mode (with single-core percentage normalization clearly disclosed).
  - Bound Milestone: `v0.2.0-mvp`.

#### BG-06: Engine Migration Success Rate & Fidelity Matrix (Eco ↔ Full)
- **Test Matrix (4 Application Categories × Bidirectional Migration)**:

| Page Category | Expected Migratable State | Known Non-Migratable Items (Must Be Disclosed Honestly) | Acceptance Criteria |
| :--- | :--- | :--- | :--- |
| **1. Static Content / Documentation** | URL, scroll offset, standard Cookies | None | Migration success rate ≥ 98%; core page content identical |
| **2. Modern SPA (React/Vue)** | URL (incl. Hash/Query), Cookies, localStorage | In-memory Redux/Zustand stores, unpersisted ephemeral component state | Reload succeeds with route parity ≥ 90%; explicitly emits `js_heap_not_migrated` warning |
| **3. Authenticated Web Apps** | Session Cookies (incl. HttpOnly), localStorage Tokens | Ephemeral in-memory challenges tightly bound to TLS/UA fingerprints | Authenticated session preserved ≥ 85% (document characteristics of failing sites) |
| **4. Heavy IndexedDB / ServiceWorker Apps** | Basic identity Cookies | Full IndexedDB databases, CacheStorage, active ServiceWorkers | Explicitly flagged as "hot migration unsupported — launch directly in Full mode" with automatic policy warning instead of silent data corruption |

- **Bound Milestone**: `v0.4.0-rc`.

#### BG-07: Proxy Enclave Leak Detection & Fail-Closed Verification
- **Test Environment**: Local controlled testbed (dual-interface / controllable upstream SOCKS5 & HTTP proxies + local `tcpdump` packet capture / independent external echo endpoint).
- **Test Cases**:
  1. **DNS Leak Test**: Verify hostname resolution executes remotely through the upstream proxy (SOCKS5h / HTTP CONNECT) with zero plaintext target-domain queries captured on the host default DNS resolver (L2 verifies browser traffic; L3-Linux verifies the entire process tree).
  2. **WebRTC Leak Test**: Enumerate ICE Candidates on a test page and confirm non-proxied UDP candidates are disabled/restricted, exposing neither LAN nor direct host WAN IPs.
  3. **Upstream Drop Fail-Closed Test**: Send `kill -9` to the upstream proxy mid-session, then immediately dispatch 50 requests via Browser Hand and CLI Hand; verify **100% return a block error and 0 bytes escape via the host default route**.
  4. **CLI Child-Process Escape Comparison**: Run an env-ignoring client (`curl --noproxy '*'`) under both L1+L2 (env + Loopback mode) and L3-Linux (Network Namespace + `nftables` mode); transparently document the known boundary of L1+L2 alongside 100% interception under L3-Linux.
  5. **Asset Cache Isolation Test**: With `strict_isolation = true`, verify 0% shared disk-cache hit rate and confirm zero credentialed/validated resources are shared across Enclaves.
- **Quality Gates**:
  - L1 + L2: Browser Hand passes 100% of DNS, WebRTC, and Fail-Closed tests; compliant CLI clients traverse the proxy and fail closed on drop.
  - L3-Linux (Linux prototype): Including adversarial scripts that strip proxy environment variables, direct host-egress packet capture records **0 leaked bytes**.
  - Bound Milestone: `v0.5.0`.

### 4.3 Benchmark Gate-to-Release Binding Matrix

| Gate ID | Benchmark Item | `v0.1.0-alpha` | `v0.2.0-mvp` | `v0.3.0-beta` | `v0.4.0-rc` | `v0.5.0` |
| :--- | :--- | :---: | :---: | :---: | :---: | :---: |
| `BG-01` | Engine Cold Start Latency | Chromium baseline | Regression | Regression | **Full Multi-Engine Gate** | Regression |
| `BG-02` | Concurrent RAM & RAM Governor | 6-Hand smoke | **6-Hand Steady Gate** | Regression | **6/12/24 Full Stress** | Regression |
| `BG-03` | Hibernation & Resume Fidelity | — | — | — | **Mandatory Gate** | Regression |
| `BG-04` | 10-Category Token Compression | Single-page unit check | Regression | Regression | **Full 10-Category Report** | Regression |
| `BG-05` | Takeover FPS & Input Latency | — | **Mandatory Gate** | Regression | Regression | Regression |
| `BG-06` | Cross-Engine Migration Matrix | — | — | — | **Mandatory Gate** | Regression |
| `BG-07` | Proxy Enclave Leak & Fail-Closed | — | — | — | — | **Mandatory Gate** |

---

## 5. Project Risk Register

### 5.1 Comprehensive Risk Matrix

> Severity levels: `High (Critical/High)` / `Medium` / `Low`. Likelihood and Impact are each rated `High / Medium / Low`.

| ID | Risk Category | Risk Description | Likelihood | Impact | Severity | Leading Indicators | Mitigation Strategy | Contingency / Fallback Plan |
| :--- | :--- | :--- | :---: | :---: | :---: | :--- | :--- | :--- |
| **`R-01`** | Market & Competition | **Rapid Competitor Catch-Up**: `agent-browser` (Vercel), `ego(lite)`, or `PinchTab` adds a Swarm concurrency dashboard or human takeover within 3–6 months | High | High | **High** | Competitor repos open PRs for GUI takeover, multi-client MCP scheduling, or DAG orchestration roadmaps | Leverage the reversed roadmap to ship `v0.2.0-mvp` in 6 weeks and claim the "Swarm Grid + Unified Browser/CLI Control Plane" mindshare; anchor the moat in **shared multi-Agent infrastructure + DAG + semantic sync** rather than thin CDP wrappers | Turn rival into ecosystem ally: support `agent-browser`'s CLI/protocol as an optional `BrowserDriver` backend and elevate Sahasra to the higher-level orchestration & control plane |
| **`R-02`** | Legal & Licensing | **Lightpanda `AGPL-3.0-only` License Contagion**: Directly linking or bundling Lightpanda binaries could trigger AGPL network-disclosure obligations, obstructing future Pro/Team/Cloud commercialization | Medium | High | **High** | Transitive AGPL crate enters workspace, or packaging scripts bundle a Lightpanda binary | Enforce `cargo deny` in CI to ban all GPL/AGPL crates from the Rust workspace; connect to user-installed Lightpanda strictly as a **BYOB out-of-process CDP client**; prioritize permissively licensed Rust engines (Obscura / Moli) for core `Eco` mode | If commercial legal review flags even out-of-process integration, extract the Lightpanda driver into an independent open-source community plugin repo with zero adapter code in core |
| **`R-03`** | OS & Distribution | **macOS Network Extension Signing & Entitlement Barrier**: Kernel-level direct-egress blocking on macOS requires a paid Apple Developer account, manual special-Entitlement approval, and System Extension notarization — slow and incompatible with standard open-source builds | High | Medium | **High** | Apple Entitlement request stalls > 4 weeks or is denied; contributors cannot compile/test locally | Adopt the **honest layered architecture** in Phase 6: ship zero-privilege L1+L2 across all platforms (Loopback Proxy + protocol leak protection + Fail-Closed + auditing) and L3-Linux (NetNS + `nftables`) on Linux; never block `v0.5.0` on macOS Network Extension | Offer compliance-strict macOS enterprise users an L3-Container / Linux VM deployment path (e.g., OrbStack / Colima / Lima) running `sahasrad` with full L3 kernel isolation |
| **`R-04`** | Architecture | **Cross-Engine Migration Expectation Mismatch**: Users mistakenly assume `Eco ↔ Full` migration behaves like same-process hot switching, hitting frustration when JS memory state, IndexedDB, or ServiceWorkers are lost | High | Medium | **High** | Beta testers repeatedly report "forms cleared / blank screen after engine switch" | Clearly separate **Zero-restart Takeover (same-engine, zero restart)** from **Engine Migration (cross-engine best-effort transfer)** across CLI, GUI, and docs; always return a `MigrationReport` warning list; route known heavy SPAs directly to `Full` mode | Offer one-click rollback or a "dual-active switchover" mode that retains the original `Eco` Hand until the target `Full` Hand verifies ready |
| **`R-05`** | Frontend & Performance | **Tauri v2 + CDP Screencast High-Concurrency Bottleneck**: Rendering 6–12 live streams in Swarm Grid saturates IPC bandwidth, stalls React re-renders, or spikes WebView RAM | Medium | High | **High** | `Sahasra Desk` CPU > 40%, frame latency > 500 ms, or monotonically rising WebView RAM at 6-way concurrency | Bypass Base64 Tauri Command JSON entirely — stream binary frames directly from `sahasrad` over local WebSocket into Canvas + `createImageBitmap`; enforce strict tiers (2–4 FPS low-res in Grid, 25–30 FPS only in Focus Takeover); auto-pause off-screen tiles | Automatically paginate Grid (6 tiles per page) or degrade unfocused Hands to 0.5 FPS static thumbnails + live vector-only virtual cursor overlays |
| **`R-06`** | UX & Compatibility | **Semantic Multi-Cursor Sync (`/sync`) Degradation on Complex Pages**: Shadow DOM, nested cross-origin iframes, Canvas UIs, or randomized class names prevent follower windows from resolving targets | High | Medium | **Medium** | Sync failure rate exceeds 20% on common SaaS sites | Use a cascading locator chain (AX Role+Name → ARIA/TestID → text anchor → relative layout coordinate fallback); on desync in one follower, highlight it red and pause only that follower without polluting others, allowing manual recovery | Prompt switching to "bounded relative-coordinate sync" or falling back to single-window manual Takeover on incompatible pages |
| **`R-07`** | Project Management | **Solo Developer Bandwidth & Scope Creep**: Simultaneously maintaining 8 Rust crates, 1 Tauri React app, and a benchmark suite threatens convergence within the first 6 weeks | High | High | **High** | Any Phase slips by > 4 days, or non-P0 features displace P0 exit criteria | Drive strictly by bi-weekly fixed Demo Scripts; lock Weeks 1–6 to P0 items only (macOS-first, Chromium-only, no proxy); run weekly scope-pruning reviews | Trigger a "Hard Freeze": immediately cut all P1 items (e.g., advanced UI polish, reduce Eco engines to 1) to protect on-time `v0.2.0-mvp` launch |
| **`R-08`** | Upstream Dependencies | **Breaking Changes in Upstream Browser Engines & Protocols**: New Chromium releases alter CDP Screencast/AXTree fields, or rapidly evolving Obscura/Moli APIs break builds | Medium | Medium | **Medium** | Nightly CI fails on CDP deserialization or lightweight engine compilation | Encapsulate all protocol details inside `sahasra-proto` decoupled from core scheduling; pin tested engine compatibility lists and run Capability Negotiation probes at connect time | Automatically fall back to the verified Chromium stable channel and surface a clear upgrade prompt for incompatible engines |
| **`R-09`** | Network & Security | **CLI Subprocess Proxy Escape Under L1/L2**: Certain Go/Rust/Python binaries or custom DNS utilities ignore `HTTP_PROXY`/`ALL_PROXY` environment variables and connect directly | Medium | High | **Medium** | Leak tests detect specific CLI tools bypassing the Loopback Proxy | Display unmistakable badges in docs and UI distinguishing `L1/L2 (App & Protocol Policy)` from `L3 (OS Kernel/Container Enforcement)`, clearly stating L1/L2 cannot confine arbitrary env-ignoring binaries | Instruct security-sensitive CLI workloads to enable Linux L3-Linux (NetNS) or execute inside the L3-Container runner |
| **`R-10`** | Security & Privacy | **Prompt Injection & Cross-Enclave Privilege Escalation**: Malicious web content tricks an external Agent into accessing a `human_only` Enclave via MCP, reading secrets, or exfiltrating data via bulk sync | Medium | High | **High** | Red-team tests show an Agent attempting unauthorized Enclave calls or sensitive form submissions | Enforce least privilege by default: `human_only` is completely hidden from MCP; sensitive Enclaves default to `allow_multi_cursor = false`; `supervised` mode blocks `pause_on_urls` and critical submits; credential templates are injected by `sahasrad` and never returned to LLM context | Add a local hardware/password confirmation lock unmodifiable via MCP plus a global emergency Kill Switch |
| **`R-11`** | Ecosystem Maturity | **Emerging Rust Engines (Obscura / Moli) Fall Short on Web Compatibility**: Frequent JS errors or blank pages on modern web apps prevent them from serving as viable `Eco` engines | Medium | Medium | **Medium** | Phase 5 evaluation shows > 40% failure rate across the 10-category benchmark corpus | Honestly scope `Eco` engines to static docs, news, SERPs, and light interactive pages, with automatic render-failure detection falling back to `Full` Chromium | Use a stripped-down Headless Chromium (`Lite Profile`, blocking images/fonts/media) as a near-term `Eco` fallback tier while tracking Obscura/Moli maturity |
| **`R-12`** | Compliance & Reputation | **Misclassification as an "Anti-Detect / Gray Scraper / Account-Farming Tool"**: Sparks GitHub backlash, deters enterprise buyers, or triggers payment/distribution platform review flags | Low | High | **Medium** | Community discussions center on "bypassing anti-bot / avoiding bans" rather than Agent runtime infrastructure | Maintain strict, unified external positioning: emphasize enterprise network policy auditing, accidental data-leak prevention, dev/QA automation, and multi-Agent coordination; explicitly reject "device spoofing / risk-control evasion" claims and mandate human confirmation on sensitive actions | Publish a clear Acceptable Use Policy (AUP) and compliance whitepaper alongside the README and Code of Conduct |

### 5.2 Playbooks for the Top 4 Critical Risks
1. **Schedule Slippage Prevention (`R-07`)**: Run a 15-minute progress audit every Friday; if weekly P0 completion drops below 80%, freeze all new features the following week to pay down debt or trim P1 scope.
2. **License Minefield Prevention (`R-02`)**: Commit `deny.toml` during Week 1 repository initialization and enforce `cargo deny check licenses` in CI so any transitive AGPL dependency fails the PR immediately.
3. **Frontend Performance Failure Prevention (`R-05`)**: On Day 2 of Week 5, build a minimal stress prototype streaming "6 synthetic JPEG feeds into Canvas" and verify FPS and memory targets before implementing full UI components.
4. **Expectation Backlash Prevention (`R-04` + `R-09`)**: Practice radical engineering transparency — surface "Active Engine Mode + Active Network Isolation Tier (L1 / L2 / L3) + Measured Latency" directly in the UI status bar so developers always see exact capability boundaries at a glance.

---

## 6. Open-Source Operations & Commercialization Path

### 6.1 Open-Source Strategy & Licensing Boundaries
- **Core Open-Source License**: Adopt developer- and enterprise-friendly **Apache-2.0** (with explicit patent grant, or `Apache-2.0 OR MIT` dual license; see Appendix open decisions), covering `sahasra-core`, `sahasra-proto`, `sahasra-runtime`, `sahasra-swarm`, `sahasra-vault`, `sahasra-net`, `sahasrad`, `sahasra-cli`, and the Community edition of `Sahasra Desk` (`apps/sahasra-desk`).
- **Open-Core Commercial Boundary**: Ensure the free Community edition is genuinely complete and delightful for solo developers (never artificially crippling core MCP, everyday concurrency, or Zero-restart Takeover) to preserve community goodwill; monetize **high-scale power-user productivity (Pro)**, **team governance & compliance (Team)**, and **zero-ops elastic compute (Cloud)**.

### 6.2 Commercialization Roadmap (Proposed Pricing Hypotheses)

> [!NOTE]
> The price bands below are preliminary commercial hypotheses and **do not represent validated willingness-to-pay**. Every paid tier will be validated through seed-user interviews and pre-order surveys between `v0.2.0-mvp` and `v0.4.0-rc` before finalization.

| Tier | Target Launch | Pricing Hypothesis | Target Audience | Core Value & Differentiating Capabilities | Stage Validation Metrics |
| :--- | :--- | :--- | :--- | :--- | :--- |
| **Community (Free Open Source)** | Week 6 (`v0.2.0-mvp`) | **$0 (Open Source)** | Solo developers, vibe coders, open-source community | Complete CLI + `sahasrad` + MCP Server + Swarm Grid (covering daily solo concurrency) + Zero-restart Takeover + baseline DAG orchestration + L1/L2 network policies | GitHub Stars ≥ 1,000; Weekly Active Devices ≥ 200 |
| **Pro (Personal Perpetual)** | Months 4–5 (Phase 7) | **$49–$99 one-time purchase** (includes 1 year of updates) | Power Agent users, indie developers, QA engineers, researchers | Uncapped high-concurrency tuning, full action recording & replay export (Action Replay/HAR/Trace), advanced DAG & sync template marketplace, encrypted multi-device Enclave sync backup, priority compatibility support | Paid conversion ≥ 3%–5%; first 100 paying customers validate personal willingness-to-pay |
| **Team (Team Subscription)** | Months 6–7 (Phase 7) | **$19–$39 / seat / month** | Engineering teams, QA automation teams, research squads | Self-hosted Team Control Plane, shared read-only/template Enclaves, RBAC & collaborative `supervised` approval workflows, centralized network audit log export (SIEM), SSO login | Sign ≥ 5 paying Design Partner teams |
| **Cloud (Usage-Based Hosted)** | Months 8–9 (Phase 7) | **Metered by Hand-minutes / bandwidth** | Teams requiring 100+ concurrent Hands or CI/CD cloud execution | Uses the exact same `sahasra` CLI/MCP/DAG protocol to overflow local jobs seamlessly into elastic cloud browser clusters (Local-first → Hybrid Cloud), retaining remote Takeover inside local `Sahasra Desk` | Achieve repeat usage from the first flagship Local → Cloud hybrid customer |

### 6.3 Distribution Lever: 60-Second Swarm Grid Demo Video Storyboard

**Core Messaging Hook**: *"Watch 6 AI Agents browse in parallel with live cursors — and take over one with zero restart."* (Visually embodies **One mind. A thousand hands.**)

| Timeline | Visual Shot | Caption / Voiceover Hook | User Pain Point Targeted |
| :--- | :--- | :--- | :--- |
| **00:00–00:08** | Split screen: minimalist terminal on the left runs `sahasra swarm --concurrency 6 --task research.toml`; dark high-craft `Sahasra Desk` 3×2 Swarm Grid lights up 6 live tiles on the right | "Your AI agents deserve a real runtime — not blind headless tabs." | Traditional headless browsers are opaque black boxes where failures are invisible |
| **00:08–00:22** | Distinct color-coded **Agent Multi-Cursors** (`Swarm-1..5` + `Claude Code`) glide, click, and type concurrently across all 6 tiles; top RAM Governor meter stays steady within budget | "Local-first. Multi-agent. One control plane for Claude Code, Codex, and OpenClaw." | Multiple Agents spawning uncoordinated browsers fight over RAM and collide |
| **00:22–00:36** | Tile 3 hits a protected page matching `supervised` policy — its border pulses amber and triggers a native desktop alert: *"Action paused: confirmation required"* | "Hit a login or sensitive action? Sahasra pauses automatically." | Autonomous Agents misclick high-risk buttons or stall on verification screens |
| **00:36–00:48** | Double-click Tile 3 (or run `sahasra takeover hand-03`); it zooms smoothly with zero restart, a human completes login & confirmation natively, and clicks "Hand Back" | "Zero-restart Takeover. Step in, fix it, hand it right back." | Legacy workflows force killing processes, relaunching headed, and re-running from scratch |
| **00:48–00:56** | Tile 3 seamlessly resumes automation, all 6 tiles turn green, terminal prints the aggregated report; brief 2-second flash of `sahasra top` terminal view | "Built in Rust. Open-source. Ready for any Agent via MCP." | Developer-grade aesthetics, lightweight efficiency, open-source immediacy |
| **00:56–01:00** | End card: `SAHASRA — One mind. A thousand hands.` + GitHub repository URL and one-line install command | "Star & try v0.2.0-mvp today." | Clear, frictionless call-to-action (CTA) |

### 6.4 Acquisition Path for the First 100 Seed Users

Rather than chasing broad vanity traffic, cold-start growth focuses strictly on **early adopters already running terminal Agents daily who feel acute pain from browser automation**:

1. **Wave 1 (Users 1–20, Weeks 4–6, `v0.1.0-alpha` → `v0.2.0-mvp`): Plug-and-Play Integration Templates + 1-on-1 Co-Creation**
   - Ship 3 "30-second plug-and-play" guides directly in the repository: a *Claude Code MCP Quickstart*, a *Codex MCP Setup Example*, and an *OpenClaw Skill Bridge Template*.
   - Personally invite 20 active vibe-coding developers, QA engineers, and independent researchers (via GitHub Discussions, Discord, and developer chat communities) with direct 1-on-1 feedback loops focused on crash logs and real-world site friction.
2. **Wave 2 (Users 21–60, Weeks 6–8, `v0.2.0-mvp` Public Launch): High-Visual-Leverage Technical Community Launch**
   - Launch simultaneously across **X (Twitter)**, **Hacker News (`Show HN`)**, **Reddit (`r/LocalLLaMA`, `r/ClaudeAI`, `r/rust`)**, and developer forums (such as V2EX, Juejin, and Jike) with the 60-second Swarm Grid video plus a deep-dive architecture post (*"Why we didn't build another AI browser — we built an Agent Runtime"*).
   - Emphasize "open-source, free, local-first, vendor-neutral, plugs directly into the Claude Code / Codex setup you already use."
3. **Wave 3 (Users 61–100, Weeks 9–12, `v0.3.0-beta` → `v0.4.0-rc`): Hard Empirical Data & Real-World Workflows**
   - Publish the *Sahasra v0.4 Empirical Benchmark Report* (transparently comparing Chromium vs. `Eco` engines on startup, RAM, and 10-category Token compression) to attract performance-minded engineers and technical leads.
   - Ship 3 high-utility open-source Workflow templates (multi-source competitive research DAG, automated UI regression audit + human approval, and cross-site knowledge ingestion) to drive habit-forming retention (key metric: **active users re-running workflows ≥ 3 times over 7 days**).
   - Execute the **official Product Hunt launch** around `v0.5.0`, opening Early Supporter Pro passes to active community contributors to validate initial paid conversion.

---

## Appendix: Open Planning Assumptions

Before starting Week 1 implementation, the project lead should confirm the following 6 open planning assumptions:

1. **Chromium Binary Provisioning Strategy**: Should Sahasra default to auto-detecting host-installed Chrome / Chromium / Playwright cached browsers, or also bundle `sahasra engine install chromium` to fetch Chrome for Testing automatically? *(Recommendation: Support auto-detection + explicit path configuration in Week 1, and add the one-command installer in Week 2.)*
2. **Final Open-Source License Selection**: Single `Apache-2.0` vs. dual `Apache-2.0 OR MIT`? *(Recommendation: `Apache-2.0` single license or dual license — aligned with Rust ecosystem conventions while simplifying enterprise legal review.)*
3. **Phase 5 Primary Eco Engine Cutoff**: Obscura (Rust) and Moli (Rust) undergo a 2-day empirical smoke test in Week 9; if neither reliably covers ≥ 60% of the benchmark corpus at that time, should `v0.4.0-rc` trigger the `R-11` fallback ("Lite Profile Chromium + external BYOB Lightpanda")? *(Recommendation: Yes — lock an objective pass threshold upfront so no single emerging engine stalls the release train.)*
4. **Initial Platform Scope**: For Weeks 1–12, should **macOS Apple Silicon** be formally designated as the Tier-1 development and desktop platform and **Linux** as the CI and L3-Linux network-isolation verification platform, placing full Windows support (Named Pipe + Tauri MSI) in Phase 7? *(Recommendation: Yes — attempting 3-platform desktop packaging as a solo developer will blow past the 12-week budget.)*
5. **CDP Client Layering in `sahasra-proto`**: Should `sahasra-proto` implement a lean custom CDP client (on `tokio-tungstenite` + curated CDP JSON schemas) or adopt an existing Rust CDP crate (such as `chromiumoxide_cdp`)? *(Recommendation: Evaluate dependency weight and compile times in Week 1; prefer reusing type-definition crates while writing a lean transport & session state machine to retain fine-grained control over Screencast and AXTree.)*
6. **Telemetry & Privacy Posture**: Local execution enforces **Zero Telemetry by Default** — all audit logs, snapshots, and benchmark reports remain strictly local under `~/.sahasra/`, and any future anonymous crash reporting must be strictly opt-in.
