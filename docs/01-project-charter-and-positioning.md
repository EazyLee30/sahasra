# Sahasra Project Charter and Strategic Positioning

> **SAHASRA — The Agent Runtime for the Web. One mind. A thousand hands. Local-first. Multi-engine. Agent-agnostic.**
>
> **Sahasra (*Sahasrabhuja*, "a thousand hands") · Local-First Execution Infrastructure for AI Agents**

| Document Property | Details |
| :--- | :--- |
| **Document ID** | `DOC-01` |
| **Project Name** | Sahasra (Sanskrit *Sahasrabhuja*, "a thousand hands") |
| **Core Positioning** | **Local-first Agent Browser Runtime & Agent Control Plane** |
| **Core Daemon** | `sahasrad` (Runtime Supervisor / Control Plane) |
| **Technology Baseline** | Rust 2024 Edition (`rustc 1.94.1`), Tokio, Axum, `rmcp`, `petgraph`, SQLite WAL, Tauri v2 + React, Ratatui |
| **Development Environment Baseline** | Primary validation on Apple Silicon macOS (`arm64`), with parallel architectural evolution for Linux server and desktop targets |
| **Document Status** | Canonical Charter v1.0 (incorporating strategic course corrections, competitive review, and engineering boundary audits) |

---

## 1. Project Vision and Core Positioning

### 1.1 Why Not Build "Yet Another AI Browser"

Product competition at the intersection of browsers and AI is rapidly bifurcating into two fundamentally distinct tracks:

1. **Consumer AI Browsers (Red Ocean and Entry-Point Lock-In)**: Products that embed a chat sidebar, webpage summarizer, or single-model agent directly inside a browser shell. These products rely heavily on frontend UI wrapping, face direct compression from native AI features in mainstream browsers and operating systems, and compete for the primary interaction entry point against users' existing flagship development and workflow agents (such as Claude Code, Codex, and OpenClaw).
2. **Agent Execution Infrastructure (Genuine Gap and High Compounding Value)**: As coding agents and general-purpose autonomous agents expand from reading and writing code to operating real web applications, debugging local services end-to-end, running concurrent scraping and verification, and collaborating across accounts, the bottleneck is no longer whether the model is smart enough—it is the **absence of a reliable, controllable, observable, resource-conscious local multi-task execution substrate**.

Sahasra explicitly rejects the "AI browser" category and positions itself as a **Local-first Agent Browser Runtime & Agent Control Plane**:

- **No Built-In Chatbot**: Sahasra does not build another conversational wrapper and does not compete with Claude Code, Codex, OpenClaw, or custom in-house agents to be the "brain."
- **Agent-Agnostic**: Capabilities are exposed through a unified CLI, local HTTP/WebSocket APIs, and standard MCP (Model Context Protocol), allowing any external agent to plug in seamlessly.
- **Local-First**: Persistent authentication state, high-concurrency scheduling, network policy auditing, live multi-cursor observability, and Zero-restart Takeover all run directly on the user's machine (delivering low latency, full data sovereignty, and zero mandatory cloud subscription lock-in), while preserving clean architectural interfaces for team-level collaboration and elastic cloud scale-out.

### 1.2 Core Metaphor: Why Sahasra Is Docker for the Agent Era

| Dimension | Docker (Container-Era Infrastructure) | Sahasra (Agent-Era Execution Infrastructure) |
| :--- | :--- | :--- |
| **Role & Positioning** | Does not write business application code; focuses solely on running and isolating applications | Does not build foundation models or chat interfaces; focuses solely on providing reliable execution "hands" for any agent |
| **Isolation Unit** | Container / Volume / Network | **Enclave** (isolated Profile, policy boundary, network routing, and secret slots) |
| **Execution Entity** | Container process | **Hand** (`BrowserHand`, `CliHand`, with reserved extensions for `ApiHand` / `McpHand` / `DesktopHand`) |
| **Control Plane** | `dockerd` + CLI + API | **`sahasrad`** (Runtime Supervisor / Control Plane) + `sahasra-cli` + Sahasra Desk (`sahasra-desk`) |
| **Resource Governance** | CPU / Memory Limits | **RAM Governor** (global memory budget, CoW cloning, idle hibernation, and engine promotion/demotion) |
| **Orchestration & Observability** | `docker stats` / Compose | **The Eye** + `sahasra top` + **Swarm Grid** + `petgraph` hybrid DAG orchestration |

**Core Value Proposition**: The browser is only the first kind of `Hand` through which Sahasra empowers agents. In real-world engineering and research workflows, agents routinely need to "authenticate in a browser and trigger a build or scrape → run scripts in a terminal to analyze data or commit changes → return to the browser to verify results." Accordingly, from day one Sahasra unifies **`BrowserHand` and `CliHand` within the same `Enclave` identity and network context**, while reserving polymorphic extension slots in the domain model for `ApiHand`, `McpHand`, and `DesktopHand`.

### 1.3 Canonical Glossary

To eliminate ambiguity across engineering implementation, external communication, and security boundaries, the project strictly adheres to the following canonical terminology throughout its lifecycle:

| Term | Canonical Definition | Prohibited Misuse |
| :--- | :--- | :--- |
| **`sahasrad`** | **Runtime Supervisor / Control Plane** (asynchronous runtime supervisor and control plane) | Never call it a Hypervisor (it is not a hardware virtualization layer) |
| **`Enclave`** | Strictly isolated persistent workspace (Profile, policy mode, network routing, and secret slots) | Not equivalent to a VM or an anti-ban fingerprint spoofer |
| **`Hand`** | An execution task unit operating within an `Enclave` context (`BrowserHand`, `CliHand`, etc.) | Not equivalent to a single browser tab |
| **`The Eye`** | Lightweight telemetry plane attached to a Hand (structured snapshot diffs, virtual cursor, network events, on-demand viewport stream) | Not continuous, high-overhead full-frame screen recording |
| **Engine Mode** | The engine axis of the orthogonal execution model: `eco` (pluggable lightweight engines) vs. `full` (Chromium mandatory; Camoufox optional in later phases) | Do not use the deprecated, coupled "Dual-Gear" phrasing |
| **Interaction Mode** | The interaction axis of the orthogonal execution model: `headless` / `observe` / `takeover` | Not hard-coupled to any specific engine type |

---

## 2. Capability Convergence Map Across Six Product Categories

Rather than bolting together features from six popular tools, Sahasra distills the core primitives of six mature product categories and converges them under a unified **`Enclave` + `Hand` + `sahasrad` Control Plane** abstraction:

| Source Category & Representative Products | Core Pain Point Solved | Domain Abstraction in Sahasra | Corresponding Modules | Key Convergence Decisions & Deliberate Restraint |
| :--- | :--- | :--- | :--- | :--- |
| **Lightweight Headless Engines**<br>Lightpanda / Obscura / Moli | Chromium consumes heavy memory and suffers slow cold starts, making high-concurrency information gathering prohibitively expensive | Pluggable **`Eco Engine`** drivers integrated via a unified `BrowserDriver` for high-concurrency lightweight execution | `sahasra-proto`<br>`sahasra-runtime` | Avoid lock-in to any single engine; mitigate Lightpanda's AGPL-3.0 copyleft contagion risk and prioritize validating Rust-native engines (Obscura / Moli) |
| **Local Human-Agent Shared Browsers**<br>ego(lite) | Isolated agent sandboxes lack authenticated sessions and cannot smoothly hand control to humans upon encountering CAPTCHAs or complex decisions | **`Enclave` persistent authentication state** + **`observe` / `takeover`** interaction modes with Zero-restart Takeover | `sahasra-runtime`<br>`apps/sahasra-desk` | Do not build a heavy consumer browser shell; focus on the control plane and embedded takeover stream |
| **Agent-Native Control Protocols**<br>PinchTab / `agent-browser` | Raw DOM trees cause LLM token explosions, high per-step round-trip latency, and brittle element selectors | Stable Short Handles (`@h3:e14`), **AXTree compression**, **Delta Diff (`--diff`)**, and **batch macros** | `sahasra-proto`<br>`sahasrad` | Treat token optimization as table-stakes infrastructure rather than the sole competitive moat |
| **Isolated Environments & Multi-Window Sync**<br>AdsPower | Cross-contamination of cookies and sessions across identities; tedious repetitive manual actions across multiple windows | **`Enclave` isolated workspaces** + **semantic Human Multi-Cursor sync** (ARIA/CSS anchors + templated secrets) | `sahasra-vault`<br>`sahasra-swarm` | Completely strip away "gray-market account farming / anti-fraud spoofing" positioning; refocus on compliant QA, multi-tenant operations, and R&D verification, with sync locked by default for high-sensitivity Enclaves |
| **Per-Workspace Network Routing & Proxy Management**<br>Clash / Proxifier | Fragmented proxy configurations between browsers and CLI tools; subprocesses easily leak direct connections or exfiltrate data | **`sahasra-net` three-layer network isolation** (L1 Loopback+Env / L2 pre-flight checks & auditing / L3 OS-enforced isolation) | `sahasra-net`<br>`sahasra-cli` | Honestly distinguish Linux NetNS capabilities from macOS permission boundaries; position around workspace network policy and traffic auditing |
| **Cloud Cluster Concurrency & Observability**<br>Browserbase / Steel Browser | Black-box concurrent runs are hard to debug, prone to runaway memory usage, and lack unified live visibility or approval gates | Local-first **Swarm Grid control panel**, **RAM Governor** memory scheduling, task checkpoints, and human approval gates | `sahasra-swarm`<br>`sahasra-runtime`<br>`apps/sahasra-desk` | Bring full cloud-grade control-plane capabilities down to a zero-latency local machine first, then extend seamlessly into Hybrid Cloud Overflow later |

---

## 3. Competitive Landscape Matrix (10 Competitors) and Differentiation Analysis

### 3.1 Comprehensive Comparison Matrix of 10 Competitors

| Competitor | Tech Stack & Form Factor | Deployment Model | Core Capabilities & Protocols | Core Strengths | Key Limitations / Gaps | Positioning Relative to Sahasra |
| :--- | :--- | :--- | :--- | :--- | :--- | :--- |
| **`agent-browser`** (Vercel) | Rust CLI + Daemon (open source) | Local-first | CDP, lightweight page snapshots, multi-session, Lightpanda / Obscura switching, idle reclamation | **#1 direct competitor**: high engineering polish; already validates the Rust daemon + multi-engine + token compression path | Oriented around a single-machine CLI driver; lacks a unified Browser+CLI Enclave, hybrid DAG orchestration, Swarm Grid multi-cursor takeover console, and global memory-budget scheduling | **Primary direct competitor** (also serves as a protocol UX benchmark; Sahasra must build system-level moats above this baseline) |
| **`ego(lite)`** | Local human-agent collaborative browser | Local-first | Built for Codex / Claude Code, shared login state, isolated Spaces | Outstanding local desktop human-agent collaboration UX; makes sharing real browser state between humans and agents frictionless | Centered on a single-user interactive desktop browser form factor rather than a general-purpose control plane for 10–50+ concurrent Swarm/DAG workloads with unified CLI orchestration | **UX benchmark & adjacent competitor** (draw inspiration from seamless human-agent takeover while expanding horizontally into a high-concurrency control plane) |
| **`PinchTab`** | Go browser control plane (open source) | Local / Self-host | Multi-instance, isolated Profiles, Headless/Headed, token optimization, live Dashboard, HTTP API | Clear control-plane mental model; lightweight Dashboard and HTTP API are easy to integrate | Lacks unified Browser+CLI execution within the same Enclave, deep hybrid DAG orchestration, multi-engine policy migration, and semantic multi-window sync | **Direct control-plane peer** (competes head-on for control-plane mindshare; Sahasra pulls ahead via unified Hands, DAG orchestration, and Swarm Grid) |
| **`BrowserOS`** | Open-source local browser + MCP | Local-first | MCP integration; supports multiple external agents operating tabs concurrently | Strong focus on open-source local privacy and external-agent MCP ecosystem interoperability | Tightly coupled to a heavy browser form factor; lacks multi-engine low-memory scheduling, unified CLI workspaces, and enterprise-grade three-layer network policy auditing | **Ecosystem-adjacent competitor** (shares the Local-first + MCP camp; Sahasra emphasizes a lightweight runtime substrate and multi-Hand orchestration) |
| **`Browserbase`** | Commercial cloud infrastructure | Cloud SaaS | High-concurrency cloud Browser Pool, Session Replay, Live View takeover, stealth/proxy integration | Highest commercial maturity; gold standard for cloud elasticity and developer experience | Usage-based cloud billing; hard to coordinate at zero latency with local private networks and local CLI toolchains; data and login sessions must be hosted in the cloud | **Cloud reference benchmark** (Sahasra aims to be "the local-first Browserbase + local CLI collaborative control plane") |
| **`Steel Browser`** | Open-source self-hosted Browser Sandbox | Self-host / Cloud | Browser Sandbox, Session API, persistent Profiles, live view | Open source and self-hostable; well suited for backend automation and sandboxed deployments | Geared toward stateless server-side container sandboxes; weaker on local desktop real-time multi-cursor Grid, semantic sync, and unified local CLI experience | **Self-hosted runtime competitor** (partial overlap in server scenarios; Sahasra wins on local desktop control and cross-agent orchestration) |
| **`AdsPower`** | Commercial multi-account antidetect browser | Local Desktop + Cloud Sync | Isolated environment Profiles, proxy binding, multi-window sync, RPA automation | Extremely mature multi-environment isolation, bulk window synchronization, and proxy management in commercial operations | Heavily tied to anti-fraud / anti-association gray-market mindshare; not Agent/MCP-native; high token cost with no code-level CLI/DAG integration | **Capability reference (non-overlapping audience)** (extract isolation and multi-window sync primitives, elevating them into compliant semantic sync and engineered Enclaves) |
| **`Lightpanda`** | Zig lightweight headless browser (AGPL-3.0-only) | Embedded / Daemon | CDP-compatible, ultra-low memory footprint and fast startup (v1.0 released) | Built from scratch for headless automation; far more resource-efficient than full Chromium | Weaker compatibility with complex web apps than Chromium; no visual takeover; **AGPL-3.0-only license carries strict copyleft contagion boundaries** | **Upstream/downstream pluggable engine** (one of the `Eco Engine` candidates, strictly integrated via out-of-process isolation) |
| **`Obscura`** | Rust + V8 lightweight browser engine | Embedded / Local | Native Rust architecture, embedded V8, CDP-compatible, built for agent workloads | Natural fit with Sahasra's Rust stack; balances JavaScript execution capability with a lightweight footprint | Still in early evolution; real-world compatibility on complex sites and ecosystem maturity require ongoing benchmark verification | **Priority `Eco Engine` candidate for evaluation** (integrated via the decoupled `BrowserDriver` abstraction) |
| **`Moli`** | Emerging Rust lightweight browser engine | Embedded / Local | Focuses on web compatibility and structured content extraction | Also within the Rust ecosystem; targets lightweight engines' core pain points of extraction accuracy and compatibility stability | Early-stage engine; protocol stability, long-running memory behavior, and edge cases require empirical testing | **Parallel `Eco Engine` candidate for evaluation** (included in benchmark evaluation via pluggable driver interface) |

### 3.2 Critical Reality Check: Why "Rust Rewrite + Dual-Engine" Is No Longer a Moat

During project charter review, we must confront a stark but decisive market reality:

> **Vercel's open-source `agent-browser` has already shipped a native Rust CLI + Daemon + CDP + page snapshot compression + multi-session + Lightpanda/Obscura switching + idle reclamation.**

Consequently, if Sahasra anchors its core value proposition merely on "we wrote a faster browser tool in Rust with dual lightweight/heavy engines and lower token usage," it will immediately fall into commoditized competition:

1. **The Language Dividend Is Already Claimed**: Rewriting the control layer in Rust alone (differentiation potential assessed at only **40/100**) cannot build a defensible moat.
2. **Token Compression Is Table Stakes**: AXTree pruning, Short Handles, and Delta Diffs (differentiation potential **48/100**) are now entry tickets for every modern agent browser tool, not winning differentiators.
3. **Dual-Engine Switching Is Easily Replicated**: As long as upstream engines expose CDP (differentiation potential **62/100**), any CLI can quickly add an engine-selection flag.

### 3.3 The Five-Pillar Compounding Moat That Is Hard to Replicate

Building on system-level compounding effects, Sahasra concentrates R&D investment on the **five highest-potential differentiating capabilities** that reinforce one another as force multipliers (contrasted against the strategic value gradient of standalone point features):

| Rank | Capability Dimension | Differentiation Potential | Why It Forms a System-Level Barrier |
| :---: | :--- | :---: | :--- |
| **1** | **Unified Browser + CLI Execution Environment** | **95 / 100** | Binds `BrowserHand` and `CliHand` inside the same `Enclave`, sharing proxy egress, environment variables, temporary artifact directories, and secret slots. Solves the highest-frequency real-world engineering pain point: the disconnect between web interactions and terminal toolchains. |
| **2** | **Cross-Agent Orchestration & Swarm / DAG** | **93 / 100** | Acts simultaneously as a shared execution control plane across external agents (Claude Code / Codex / OpenClaw) and as a built-in concurrency engine with `Semaphore` pools and `petgraph` hybrid DAGs (supporting Browser + CLI + human approval nodes and resumable checkpoints). |
| **3** | **Swarm Grid Visual Multi-Cursor & Zero-Restart Takeover** | **92 / 100** | For 10–50+ concurrent tasks, delivers a Tauri desktop multi-pane grid (`Sahasra Desk`) plus `sahasra top` TUI for live observation: every agent's virtual cursor and current intent remain visible; when any Hand stalls, one click triggers in-place `takeover`, and one click hands control back via `resume`. |
| **4** | **Global Memory & Resource Budget Scheduling (RAM Governor)** | **86 / 100** | Under the physical RAM limits of a single personal computer, combines `sysinfo` process-tree aggregation, zero-copy CoW Profile cloning, automatic idle hibernation, and engine promotion/demotion policies so high-concurrency Swarms run steadily without starving the host. |
| **5** | **Semantic Multi-Window Sync (Human Multi-Cursor)** | **83 / 100** | Eliminates the fragility of blind pixel-coordinate mirroring by broadcasting human actions semantically via ARIA role + accessible name + CSS anchors, paired with `--jitter` cadence control, per-Enclave `{{secret}}` dynamic injection, and mandatory safety locks on high-sensitivity Enclaves. |
| 6 | Multi-Engine Browser Support (`eco` / `full`) | 62 / 100 | Serves as an underlying efficiency multiplier and cost-optimization lever via pluggable drivers, rather than an isolated selling point. |
| 7 | AXTree Compression & Delta Diff Token Optimization | 48 / 100 | Mandatory engineering baseline (table stakes) that makes high-concurrency agent workflows economically viable. |
| 8 | Rust Rewrite of the Browser Control Layer | 40 / 100 | An engineering implementation choice (single binary, low overhead, memory safety, native alignment with Tauri), not an external competitive moat. |

**Compounding Logic**: Replicating any single item in isolation is tractable, but converging a **unified Enclave (Browser + CLI + network policy) + global RAM Governor + hybrid DAG checkpoints + Swarm Grid real-time multi-cursor Zero-restart Takeover + semantic multi-window sync** into one low-latency, locally controllable architecture creates an exceptionally high product-definition threshold and system-level engineering moat.

---

## 4. Explicit Non-Goals and Boundary Declarations

To prevent scope creep, runaway technical debt, and compliance exposure, Sahasra establishes six inviolable charter boundaries:

### 4.1 No Built-In AI Chatbot; No Single-Model Lock-In
- Sahasra does **not** include an autonomous reasoning LLM, a built-in chat panel, or a closed prompt marketplace.
- The decision-making brain always belongs to the user's chosen external agent (Claude Code, Codex, OpenClaw, LangGraph, custom scripts, etc.) or to the human operator directly; Sahasra's sole responsibility is translating instructions into reliable, secure, observable real-world execution.

### 4.2 No Source-Level Chromium Fork
- Maintaining a custom Chromium fork imposes an ongoing burden of merging, compiling, code-signing, and security-patching millions of lines of C++—diametrically opposed to a lean, solo-startable, high-velocity open-source trajectory.
- Sahasra strictly drives locally installed or officially distributed Chromium and pluggable engine binaries over standard protocols (CDP / WebDriver BiDi).

### 4.3 No Promises of "Anti-Ban / Risk-Control Evasion / Anti-Bot Bypass"
- Sahasra's `Proxy Enclave` architecture is explicitly positioned for: **enterprise and workspace network policy enforcement, traffic auditability, prevention of accidental direct connections and unauthorized data exfiltration, workspace environment isolation, and unified proxy routing across browser and terminal agents**.
- Sahasra **does not** market or engineer around "bypassing anti-scraping protections, spoofing device fingerprints, or guaranteeing ban-free accounts."
- The project strictly distinguishes the real-world OS boundaries of its three isolation layers:
  - **L1 (Loopback Proxy + Environment Variables)**: Cannot on its own intercept binaries that hardcode direct connections or ignore environment variables;
  - **L2 (Remote DNS / WebRTC Restrictions / Pre-Flight Checks & Domain Auditing)**: Substantially reduces protocol-level leaks and misrouted connections, while still operating at the application and proxy policy layer;
  - **L3 (OS-Enforced Interception)**: Achieves strong isolation on Linux via kernel Network Namespaces (`netns`) + `nftables`; on macOS, given Network Extension code-signing/notarization, entitlement approvals, and distribution hurdles, Sahasra explicitly does not claim that an unprivileged local CLI achieves 100% kernel-level, bypass-proof isolation.

### 4.4 Never Claim to Be a "Virtualization Hypervisor"
- `sahasrad` is accurately defined as a **Runtime Supervisor / Control Plane** (process supervision, protocol routing, resource budgeting, and workspace isolation control plane), not a Type-1/Type-2 hardware virtualization Hypervisor.
- When users genuinely require kernel- or hardware-level strong sandboxing to execute completely untrusted or malicious code, Sahasra should be run inside an external VM boundary (such as macOS `Virtualization.framework`, Firecracker, or Docker MicroVM) rather than conflating process supervision with hardware virtualization.

### 4.5 Never Exaggerate Unverified Performance Claims
- Any order-of-magnitude figures cited in early ideation or third-party engine documentation—such as "100ms Eco engine cold start," "fixed 30MB RAM," "80%–90% token reduction," or "0MB memory when hibernated"—are treated strictly as **engineering hypotheses and Benchmark Gate targets** until validated by Sahasra's own reproducible benchmark suite, and are prohibited from formal product commitments or marketing claims.
- Every published performance metric must specify the test hardware, target webpage corpus, engine version, and measurement methodology (RSS / PSS / end-to-end latency).

### 4.6 Strictly Respect Open-Source License Boundaries of Third-Party Engines
- `Lightpanda` is distributed by default under the **AGPL-3.0-only** license. To preserve full legal freedom for Sahasra's core codebase to adopt MIT / Apache-2.0 licensing and an Open-Core commercial model:
  - No AGPL-licensed code may ever be statically or dynamically linked into any Sahasra crate;
  - All external engines such as Lightpanda are integrated strictly via **out-of-process standalone subprocess drivers + Bring Your Own Binary (BYOB)** installation, communicating solely over public, standard network protocols (such as CDP).

---

## 5. Target User Personas, Roadmap Alignment, and Commercialization Path

### 5.1 Early Core User Personas (Seed Adopters)

| User Persona | Typical Pain-Point Scenario | Core Sahasra Capabilities Triggered | Conversion & Retention Trigger |
| :--- | :--- | :--- | :--- |
| **Vibe Coding Developers** | Building full-stack web apps with Claude Code / Codex where agents can edit code but cannot inspect live pages, or spinning up multiple browsers exhausts 16GB/32GB of host RAM | Co-located `BrowserHand + CliHand` debugging in one Enclave, plug-and-play MCP, `sahasra top` monitoring, Zero-restart `takeover` for live inspection | A single command lets an agent run the local dev server, perform end-to-end browser verification, capture error screenshots, and apply fixes |
| **Power Agent Users & Indie Builders** | Running multiple autonomous research, operations, and monitoring agents in parallel, where black-box execution routinely breaks at login, 2FA, or sensitive submissions | `supervised` auto-pause approval gates, `Swarm Grid` multi-cursor global overview, Enclave persistent login state | Transforms anxiety-inducing terminal log watching into a 16-tile live grid that automatically pauses before high-stakes clicks for human confirmation |
| **QA & Test Automation Engineers** | Configuring concurrent multi-role regression tests (admin / standard user / anonymous guest) is tedious; multi-window verification breaks across differing screen resolutions | Declarative `swarm-dag.toml`, instant CoW-cloned test Profiles, semantic Human Multi-Cursor sync | One declarative local config replaces fragile script fleets; failures automatically save checkpoints for immediate `takeover` reproduction |
| **Researchers & Data Analysts** | Parallel multi-source web scraping is disconnected from downstream data-cleaning scripts; concurrent Chromium instances devour RAM while cloud pay-per-use costs spiral | Orthogonal `eco` / `full` engine scheduling, `RAM Governor` memory-ceiling protection, Browser→CLI hybrid DAG pipelines | A single laptop reliably runs a high-concurrency collection + cleaning pipeline and resumes seamlessly from checkpoints after interruptions |

### 5.2 Strategic Roadmap Reversal and 6+1 Phase Alignment

Conventional approaches easily get bogged down too early in complex proxy gateways and fingerprinting minutiae, going months without demonstrating tangible differentiation. Sahasra explicitly adopts an **MVP Roadmap Reversal Strategy**: **deliver the most distinctive Runtime → Swarm → Control Deck experience loop within the first 6 weeks, then layer in hybrid DAG orchestration, multi-engine migration, and Enclave network hardening in sequence.**

| Phase | Timeline | Theme | Core Delivery Milestones |
| :--- | :--- | :--- | :--- |
| **Phase 1** | Weeks 1–2 | **Runtime** | `sahasrad` daemon, isolated Enclave sessions, Chromium `CdpDriver`, Hand lifecycle, and core CLI |
| **Phase 2** | Weeks 3–4 | **Swarm** | `/swarm` concurrent scheduling with Semaphore backpressure, `rmcp` MCP Server, initial RAM Governor, and cross-agent invocation verification |
| **Phase 3** | Weeks 5–6 | **Control Deck** | Sahasra Desk (`apps/sahasra-desk`, Tauri v2 + React), Swarm Grid live virtual cursors, Zero-restart Takeover, and `sahasra top` TUI |
| **Phase 4** | Weeks 7–8 | **Orchestration** | `petgraph` hybrid DAG (`BrowserHand` + `CliHand` + human approval nodes), node-level checkpoints, and resumable execution |
| **Phase 5** | Weeks 9–10 | **Multi-Engine** | Pluggable `eco` engine integration (prioritizing Obscura / Moli evaluation, out-of-process Lightpanda compatibility), Engine Migration, automatic idle hibernation/reclamation, and Benchmark Gate measurements |
| **Phase 6** | Weeks 11–12+ | **Enclave & Sync** | `sahasra-net` L1/L2 and Linux L3 isolation, Pre-flight auditing and Auth-Safe caching, semantic Human Multi-Cursor sync, and security hardening |
| **Phase 7** | Post-MVP | **Commercial & Ecosystem** | Team policy and audit collaboration, Hybrid Cloud Overflow, third-party Hand plugin ecosystem (`ApiHand` / `McpHand` / `DesktopHand`), and signed macOS desktop hardening assessment |

**MVP Core Experience Loop (Phase 1–3 Verification Command Chain)**:

```sh
sahasra start                                     # Start the local sahasrad control plane
sahasra hand create --name research               # Create a BrowserHand inside an isolated Enclave
sahasra swarm --concurrency 6 --task tasks.toml   # Launch a memory-budgeted concurrent Swarm
sahasra top                                       # Monitor Hands and memory pressure in real time via TUI
sahasra takeover hand-03                          # Trigger Zero-restart Takeover on stalled Hand #3
sahasra resume hand-03                            # Return control after intervention and inject the latest Diff
sahasra mcp                                       # Expose a standard MCP endpoint for Claude Code / Codex / OpenClaw
```

### 5.3 Four-Tier Open-Core Product Packaging and Initial Commercialization Path

> [!NOTE]
> The commercial tiers and price bands below are strictly **early business-model hypotheses (Pricing Hypotheses)** intended to guide the architectural boundary between the open-source core and commercial value-add layers; they do **not** represent market-validated willingness to pay. All pricing will be recalibrated after Phase 3–6 seed-user interviews and empirical retention data come in.

| Tier | Target Audience | Proposed Commercial Model (Hypothesis) | Core Capability Boundary |
| :--- | :--- | :--- | :--- |
| **Community** | Open-source developers, individual experimenters | Free & open source (Core Runtime + CLI + MCP) | `sahasrad`, `sahasra-cli`, `sahasra top`, single-machine Enclaves and Swarms, standard MCP integration, foundational open-source drivers |
| **Pro** | Heavy vibe coders, indie builders, individual QA engineers | One-time purchase (hypothesized `$49–$99` one-time + optional major-version upgrades) | Sahasra Desk (`sahasra-desk`) advanced Swarm Grid multi-cursor controls, enhanced semantic multi-window sync, advanced network audit replay, locally encrypted Vault backups and template libraries |
| **Team** | Engineering teams, QA teams, automated operations squads | Subscription (hypothesized `$19–$39 / seat / month`) | Team-wide Enclave policy templates and approval workflows, centralized network compliance audit logs, RBAC permission isolation, mandatory security policy enforcement for high-sensitivity environments |
| **Cloud (Hybrid)** | Teams requiring massive concurrency or unattended execution | Usage-based billing | Preserves the exact same `enclave.toml` / `swarm-dag.toml` contracts as local execution; transparently activates Hybrid Cloud Overflow to managed cloud Hand pools when local capacity is saturated, with remote Live Takeover support |

### 5.4 Charter Exit Criteria

Before committing to broad go-to-market expansion or heavy commercialization investment, Sahasra must pass the following four engineering and user-validation gates:

1. **Real Cross-Agent Loop**: Both Claude Code and Codex connect to `sahasrad` over MCP with zero modifications and complete a combined "Browser + CLI" task inside an isolated Enclave.
2. **Steady-State Concurrency & Observability Validation**: On a standard 16GB–32GB developer laptop with RAM Governor budgets enabled, run a high-concurrency Swarm with zero host freezes or uncontrolled OOMs, while locating and triggering in-place takeover on a stalled Hand inside the Control Deck within 1 second.
3. **Reproducible Benchmark Gate**: Publish an openly reproducible benchmark report quantifying startup latency, RSS memory curves, page compatibility pass rates, and AXTree Delta Diff token compression ratios across `full` (Chromium) and `eco` (Obscura / Moli / Lightpanda) modes.
4. **Honest Security Baseline Acceptance**: Pass L1/L2 auditing tests, high-sensitivity Enclave multi-cursor safety-lock tests, and `strict_isolation` cache-bypass tests, with zero discrepancy between documented claims and actual security boundaries.
