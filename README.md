<p align="center"><img src="assets/banner.svg" alt="Sahasra — One calm central mind. A thousand isolated hands." width="100%"></p>

<p align="center"><strong>English</strong> · <a href="README.zh-CN.md">简体中文</a> · <a href="README.zh-TW.md">繁體中文</a></p>
<p align="center">
  <img src="https://img.shields.io/badge/status-Planning_%26_Architecture-c9923d?style=flat-square" alt="Status: Planning & Architecture">
  <img src="https://img.shields.io/badge/runtime-Local--first_%C2%B7_Agent--agnostic-3d998f?style=flat-square" alt="Runtime: Local-first, Agent-agnostic">
  <img src="https://img.shields.io/badge/Rust_2024-Tauri_2-4d5b6e?style=flat-square&logo=rust&logoColor=white" alt="Rust 2024 and Tauri 2">
  <img src="https://img.shields.io/badge/protocol-MCP_%C2%B7_UDS_%C2%B7_CDP-384454?style=flat-square" alt="Protocols: MCP, UDS, CDP">
  <img src="https://img.shields.io/badge/docs-EN_%2F_%E7%AE%80%E4%B8%AD_%2F_%E7%B9%81%E4%B8%AD-2b3542?style=flat-square" alt="Docs: EN, Simplified Chinese, Traditional Chinese">
  <img src="https://img.shields.io/badge/license-Apache--2.0_(Planned)-697586?style=flat-square" alt="Planned License: Apache-2.0">
</p>

# Sahasra

**One calm central mind. A thousand isolated hands.**

Sahasra (*千手*, inspired by *Sahasrabhuja*) is a **local-first agent browser runtime and control plane** written in Rust. Instead of shipping yet another AI browser with a built-in chatbot, Sahasra gives every external agent you already use — **Claude Code, Codex, OpenClaw**, or custom MCP clients — a shared local execution layer for browsers, terminals, parallel swarms, and live human takeover.

Like Docker manages containers rather than writing your application, Sahasra does not try to be the smartest agent. It gives every agent more hands, under one memory budget and one visual control deck.

> **Repository status:** Private planning and architecture stage. The charter, system architecture, crate-level tech selection (ADRs), 12-week roadmap, and MVP contracts are complete in `docs/`; Day-1 Cargo workspace bootstrap is next.

---

### Core domain model

| Concept | Role | Technical definition |
| --- | --- | --- |
| **`sahasrad`** | Central Mind | Local Rust **Runtime Supervisor / Control Plane** (not a hardware hypervisor) over Unix Domain Sockets (`0600`), Axum HTTP/WS, and `rmcp` MCP. |
| **Enclave** | Isolated workspace | Persistent identity boundary: isolated profile storage, locale/timezone config, network policy (`L1` / `L2` / `L3`), and permission guardrails (`autonomous` / `supervised` / `human_only`). |
| **Hand** | Execution unit | A live worker spawned inside an Enclave. Starts with **Browser Hand** and **CLI Hand**, with clean extension hooks for API, MCP, and Desktop Hands. |
| **The Eye** | Live telemetry | Compact accessibility snapshots (`@h3:e14`) with delta diffs (`--diff`), virtual cursor coordinates, memory telemetry, and on-demand CDP Screencast streaming. |
| **Swarm & Sync** | Coordinated parallelism | Semaphore-bounded `/swarm` fan-out, `petgraph` DAG `/orchestrate` pipelines mixing browser and CLI steps, and semantic multi-cursor `/sync`. |

### Two-dimensional execution

Sahasra separates **which engine runs** from **how you interact with it**, instead of coupling both into one switch:

| Dimension | Modes | Honest transition contract |
| --- | --- | --- |
| **Engine Mode** | **`full`** (Chromium required; Camoufox optional later) · **`eco`** (pluggable `BrowserDriver`: Obscura / Moli / external BYOB Lightpanda) | **Engine Migration** transfers URL, cookies, and `localStorage` on a best-effort basis — explicitly documenting boundaries for `IndexedDB`, `SessionStorage`, and live JS heap state. |
| **Interaction Mode** | **`headless`** (autonomous) · **`observe`** (live grid) · **`takeover`** (human control) | **Zero-restart Takeover** switches inside the same Chromium session via CDP Screencast and input forwarding without restarting the browser; **Session Resume** restores checkpoints after idle process hibernation. |

### What sets Sahasra apart

- **Browser + CLI under one roof.** Run web Hands and terminal CLIs (`sahasra exec --enclave work -- claude`) inside the same Enclave network policy and chain them together in one `petgraph` DAG.
- **Swarm Grid & visual multi-cursor.** Watch 6–12 concurrent Hands in `apps/sahasra-desk` (Tauri v2) or `sahasra top` (Ratatui TUI), each with color-coded virtual cursors and live click ripples. Press `1`–`9` to take over any blocked Hand for 2FA or approval; press `Esc` to hand it back while every other Hand keeps running.
- **Global RAM budget governor.** Track real process-tree memory via `sysinfo`, enforce a user RAM ceiling (`max_ram_mb`), apply backpressure, and hibernate idle Hands cleanly.
- **Pluggable multi-engine, clean licensing.** Abstracted behind `BrowserDriver` from Day 1. Core crates target **Apache-2.0**; `AGPL-3.0-only` engines such as Lightpanda are strictly isolated as optional out-of-process BYOB binaries — never linked or bundled.
- **Honest layered network isolation.** Positioned for workspace network policy, traffic audit, and leak reduction rather than anti-ban claims — explicitly separated into **L1** (Loopback proxy + env injection), **L2** (remote DNS, WebRTC policy, pre-flight IP/ASN audit, auth-safe cache), and **L3** (OS-level Linux NetNS + `nftables` or cross-platform container bridge).

---

### Architecture

```mermaid
flowchart TD
    subgraph Agents["External Agents and Operators"]
        A1["Claude Code / Codex / OpenClaw"]
        A2["sahasra-cli and Ratatui top"]
        A3["apps/sahasra-desk (Tauri v2 Swarm Grid)"]
    end

    subgraph ControlPlane["sahasrad — Runtime Supervisor / Control Plane"]
        IPC["UDS Socket 0600 + Axum HTTP/WS + rmcp MCP"]
        SWARM["sahasra-swarm: Fan-out, petgraph DAG, Multi-Cursor Bus"]
        RT["sahasra-runtime: Hand Lifecycle, RAM Governor, CoW, Hibernation"]
        PROTO["sahasra-proto: BrowserDriver Trait, AXTree Snapshot, Delta Diff"]
        VAULT["sahasra-vault: SQLite WAL + OS Keychain"]
        NET["sahasra-net: L1 Loopback / L2 Audit / L3 OS Adapter"]
    end

    subgraph Hands["Isolated Enclaves and Hands"]
        H1["Browser Hand — Full (Chromium)"]
        H2["Browser Hand — Eco (Obscura / Moli / BYOB Lightpanda)"]
        H3["CLI Hand (sahasra exec / env)"]
    end

    A1 -->|"MCP / CLI"| IPC
    A2 -->|"UDS"| IPC
    A3 -->|"HTTP / WS Screencast"| IPC
    IPC --> SWARM
    IPC --> RT
    SWARM --> RT
    RT --> PROTO
    RT --> VAULT
    RT --> NET
    PROTO --> H1
    PROTO --> H2
    NET --> H1
    NET --> H2
    NET --> H3
```

---

### Planned MVP CLI

The Weeks 1–6 MVP focuses on one complete loop: concurrent swarm execution, MCP access, real-time Swarm Grid observation, and zero-restart human takeover.

```bash
# Start the local runtime supervisor
sahasra start

# Create an isolated Hand (Chromium Full Engine in MVP)
sahasra hand create --name research

# Run 6 concurrent Hands under a RAM budget
sahasra swarm --concurrency 6 --task tasks.toml

# Monitor active Hands, memory, and status in the terminal
sahasra top

# Take over a single blocked Hand without restarting the session, then hand back
sahasra takeover hand-03
sahasra resume hand-03

# Expose Sahasra as an MCP server for Claude Code, Codex, or OpenClaw
sahasra mcp
```

> Phase 4–6 commands (`sahasra orchestrate`, `sahasra exec`, `sahasra env`, `sahasra sync`) have reserved schemas in the CLI contract from Day 1.

---

### Cargo workspace layout

```text
sahasra/
├── assets/
│   └── banner.svg                # Repository visual banner
├── docs/                         # Charter, architecture, ADRs, roadmap, MVP spec
├── Cargo.toml                    # Rust 2024 workspace root (Day-1 bootstrap)
├── crates/
│   ├── sahasra-core/             # Pure zero-IO domain models, TOML schemas, policies
│   ├── sahasra-proto/            # BrowserDriver trait, CDP/BiDi, @hN:eM handles, Delta Diff
│   ├── sahasra-runtime/          # Process supervisor, RAM governor, CoW clone, hibernation
│   ├── sahasra-swarm/            # Parallel swarm scheduler, petgraph DAG, Multi-Cursor bus
│   ├── sahasra-vault/            # SQLite WAL (sqlx), OS Keychain, encrypted handoffs
│   ├── sahasra-net/              # L1/L2/L3 proxy multiplexer, pre-flight audit, asset cache
│   ├── sahasrad/                 # Unified daemon (UDS + Axum HTTP/WS + rmcp MCP server)
│   └── sahasra-cli/              # Single binary CLI + Ratatui terminal control deck
└── apps/
    └── sahasra-desk/             # Tauri v2 + React Swarm Grid & zero-restart takeover UI
```

---

### Design documents

Detailed specifications are currently authored in Chinese with English technical identifiers and schemas:

| Document | Scope |
| --- | --- |
| [01 — Project Charter & Positioning](docs/01-project-charter-and-positioning.md) | Runtime positioning, 6-category fusion map, 10-competitor analysis, 5 moats, explicit non-goals, commercialization |
| [02 — Architecture & Domain Design](docs/02-architecture-and-domain-design.md) | Domain model, 2D Engine × Interaction matrix, workspace topology, core subsystems, validated `enclave.toml` & `swarm-dag.toml` |
| [03 — Tech Stack & ADRs](docs/03-tech-stack-and-adrs.md) | 16-subsystem crate matrix, 5-engine license audit & AGPL isolation, `ADR-001`–`ADR-008`, `POC-01`–`POC-06`, `cargo-deny` |
| [04 — Project Plan & Roadmap](docs/04-project-plan-and-roadmap.md) | Reversed Swarm-first 12-week + Phase 7 roadmap, weekly WBS, `v0.1`–`v0.5` milestones, `BG-01`–`BG-07` benchmark gates, risk register |
| [05 — MVP Specification](docs/05-mvp-specification.md) | Weeks 1–6 MVP scope, CLI/MCP/UDS contracts, Takeover state machines, Swarm Grid UX, Day-1 bootstrap checklist |

---

### Roadmap

The roadmap intentionally prioritizes the **Swarm Runtime + Control Deck** over proxy plumbing so the core differentiation is usable by Week 6:

| Phase | Timeline | Milestone | Core deliverable |
| --- | --- | --- | --- |
| **Phase 1 — Runtime** | Weeks 1–2 | Foundation | `sahasrad` UDS daemon, Hand lifecycle, Chromium CDP driver, isolated sessions |
| **Phase 2 — Swarm** | Weeks 3–4 | `v0.1.0-alpha` | Parallel `/swarm`, `rmcp` MCP server, RAM governor, `sahasra top` TUI |
| **Phase 3 — Control Deck** | Weeks 5–6 | **`v0.2.0-mvp`** | Tauri v2 Swarm Grid, live virtual cursors, zero-restart Takeover & Resume |
| **Phase 4 — Orchestration** | Weeks 7–8 | `v0.3.0-beta` | `petgraph` DAG mixing Browser + CLI Hands (`sahasra exec`), checkpoints, approvals |
| **Phase 5 — Multi-Engine** | Weeks 9–10 | `v0.4.0-rc` | Eco engine matrix (Obscura / Moli / BYOB Lightpanda), migration, hibernation, public benchmarks |
| **Phase 6 — Enclave & Sync** | Weeks 11–12+ | `v0.5.0` | Layered L1/L2/L3 network isolation, audit panel, semantic Human Multi-Cursor (`sahasra sync`) |
| **Phase 7 — Ecosystem** | Post-MVP | GA / Scale | Windows & notarized macOS distribution, API/MCP/Desktop Hands, Pro / Team / Cloud |

> The 12-week schedule is a solo-developer prototype estimate, not a commercial GA guarantee. Every startup, RAM, and token-reduction claim is gated behind reproducible benchmark harnesses (`BG-01`–`BG-07`).

---

### Prerequisites (upcoming Day-1 workspace)

- **Rust**: `rustc 1.94+` (Rust 2024 edition)
- **Frontend (Phase 3+)**: Node.js `24+` or Bun `1.3+`, Tauri v2 CLI
- **Target OS**: macOS Apple Silicon (`arm64`, Tier 1 desktop) and Linux (`x86_64` / `arm64`, Tier 1 server/CI & L3 NetNS); Windows evaluated in Phase 7
- **Browser**: Local Chromium / Chrome auto-discovery (with optional managed fetch)

### License

Core runtime crates are planned under **Apache-2.0** (see [ADR-008](docs/03-tech-stack-and-adrs.md)). External `AGPL-3.0-only` browser engines are strictly isolated out-of-process and are never bundled into this repository.
