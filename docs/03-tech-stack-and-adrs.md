# Sahasra Technology Stack and Architecture Decision Records (ADRs)

> **Document ID**: `docs/03-tech-stack-and-adrs.md`  
> **Audience**: Sahasra core developers, architecture reviewers, and external contributors  
> **Status**: Baseline v1.0 (2026-12-01)  
> **Positioning Reference**: `SAHASRA — The Agent Runtime for the Web. One mind. A thousand hands. Local-first. Multi-engine. Agent-agnostic.`  
> **Fact-Tagging Convention**: Facts verified via local benchmarking or public ecosystem checks as of 2026-12-01 are tagged `[Verified]`; assumptions and metrics requiring validation through hardware Benchmark Gates in the corresponding Phase are tagged `[Pending POC]`; engineering preconditions based on the current product stage are tagged `[Assumption]`.

---

## 1. Selection Principles and Environment Baseline

### 1.1 Five Core Selection Principles

Sahasra is not positioned as "yet another Chromium-wrapped AI browser," but rather as **local-first execution infrastructure (Local-first Agent Runtime & Control Plane)** serving all external Agents (Claude Code, Codex, OpenClaw, and custom orchestrators). Every technical choice adheres to the following five hard constraints:

1. **Solo / Small-Team High Leverage (Solo-Feasible Leverage)**  
   During the MVP stage, a solo developer with hands-on Rust + Tauri production experience (such as XFXCode) must be able to complete an end-to-end closed loop within 6–12 weeks. Any option that introduces heavy build toolchains or brittle low-level maintenance burdens (such as forking Chromium, building a custom browser layout engine, or writing a desktop renderer from scratch) is rejected outright.
2. **Zero GC and Predictable High-Concurrency Memory Control (Predictable Resource Control)**  
   As a persistent Runtime Supervisor / Control Plane, `sahasrad` must supervise dozens of Browser Hands and CLI Hands concurrently, multiplex proxy connections, and relay high-frequency DOM/AXTree Delta Diffs alongside live viewport streams. The core control plane must exhibit zero GC pauses, allow precise memory budgeting via the RAM Governor, and support graceful backpressure and hibernation reclamation.
3. **License Hygiene and Commercial Readiness (License Hygiene for Open-Core)**  
   The core workspace strictly adopts permissive open-source licenses (`MIT` / `Apache-2.0` / `BSD` family) and firmly blocks strong copyleft licenses (`AGPL`, `GPL`, `SSPL`) from entering the compile-time dependency tree, preserving complete legal freedom for the future **Open-Core** progression: **Community (Open Source) → Pro (One-Time Purchase) → Team (Subscription) → Cloud (Usage-Based)**.
4. **Pragmatic Cross-Platform Portability and Honest OS Boundaries (Pragmatic Portability)**  
   macOS Apple Silicon is the primary desktop development and personal-use environment, while Linux is a first-class server, CI, and container target. For OS kernel-level differences (such as filesystem CoW, network isolation, and Keychain), the architecture must model capabilities in explicit tiers and **never fabricate cross-platform security promises that cannot be enforced in practice**.
5. **Reuse Mature Protocols and Components; Spend R&D Budget Strictly on Differentiators**  
   Based on competitive and differentiation analysis, Sahasra's core moats lie in its **unified Browser + CLI execution environment, cross-Agent Swarm orchestration, visual multi-cursor supervision and human takeover (Swarm Grid), global RAM Governor resource scheduling, and semantic multi-window synchronization**—not in reinventing standard networking stacks, MCP frame parsers, or custom browser engines.

---

### 1.2 Verified Local Development Toolchain Baseline (2026-12-01) `[Verified]`

| Dimension | Verified Version / Spec | Notes and Baseline Constraints |
| :--- | :--- | :--- |
| **Host Operating System** | `macOS 27.0.1` (`Build 26A434`), Apple Silicon (`arm64`) | Primary development and desktop Control Deck (`Sahasra Desk`) verification environment |
| **Rust Toolchain** | `rustc 1.94.1 (e408947bf 2026-03-25)` / `cargo 1.94.1` | Full support for **Rust 2024 Edition**; locked as the Workspace MSRV baseline |
| **JavaScript / Frontend Runtime** | `node v24.15.0`, `bun 1.3.11` | Used for building and package management of `apps/sahasra-desk` (Tauri v2 frontend) |
| **Repository** | `EazyLee30/sahasra` (private, `main` branch) | Monorepo Cargo Workspace + `apps/sahasra-desk` |
| **Developer Background** | Rust + Tauri (hands-on experience from the XFXCode project) | Tauri v2 + React + TypeScript provides a zero cold-start learning curve advantage |

---

### 1.3 Target Platform Support and System Capabilities Matrix

| Platform | Support Tier | Target Scenarios | Local IPC | Filesystem CoW | OS Credential Store | Network Isolation Ceiling | Desktop WebView |
| :--- | :--- | :--- | :--- | :--- | :--- | :--- | :--- |
| **macOS (`arm64`)** | **Tier 1 (Primary MVP Development Platform)** | Developer desktop, human-in-the-loop collaboration, Swarm Grid, Takeover | Unix Domain Socket (`0600`) | APFS `clonefile(2)` (atomic directory-level CoW) | macOS Keychain | L1 application proxy + L2 protocol audit (native kernel L3 requires Apple Network Extension approval; replaceable with L3-Container, see ADR-007) | WKWebView (OS built-in) |
| **Linux (`x86_64` / `arm64`)** | **Tier 1 (First-Class Server / CI Target)** | Headless Swarm servers, CI, self-hosting, strong Enclave isolation | Unix Domain Socket (`0600`) | Btrfs / XFS / bcachefs `FICLONE` (per-file CoW; falls back to regular copy on ext4) | Secret Service (`libsecret`) / Kernel Keyutils | L1 + L2 + **L3 native kernel isolation** (Network Namespace + `nftables`) and L3-Container | WebKitGTK (optional on desktop; servers run only `sahasrad` + `sahasra-cli`) |
| **Windows (`x86_64` / `arm64`)** | **Tier 2 (Post-MVP Evaluation)** | Commercial expansion for desktop users | Named Pipe / Loopback TCP + Token | ReFS (falls back to regular copy on NTFS) | Windows Credential Manager | L1 + L2 (native kernel L3 requires a WFP driver with high operational overhead) | WebView2 |

---

## 2. Full-Stack Technology Selection Matrix

### 2.1 Cargo Workspace Layering and Dependency Topology

To avoid a "big ball of mud" daemon, Sahasra adopts a monorepo multi-crate layered architecture with strictly unidirectional, acyclic dependencies:

```mermaid
flowchart TD
    Core["sahasra-core\nDomain Models / TOML Schema / Policy Engine / Error Types"]
    Proto["sahasra-proto\nBrowserDriver trait / Lightweight CDP & BiDi / AXTree Delta Diff / Macros"]
    Vault["sahasra-vault\nSQLite WAL (sqlx) / Keyring / Encrypted Migration Snapshots"]
    Net["sahasra-net\nLoopback Proxy Multiplexer / GeoIP Pre-flight / Asset Cache / OS Isolation Adapters"]
    Runtime["sahasra-runtime\nMulti-Engine Process Supervision / CoW Cloning / Hibernation / RAM Governor"]
    Swarm["sahasra-swarm\nSwarm Concurrency Scheduler / petgraph DAG / Multi-Cursor Broadcast Bus"]
    Daemon["sahasrad\nRuntime Supervisor (UDS + Axum HTTP/WS + rmcp MCP)"]
    Cli["sahasra-cli\nSingle-Binary CLI + Ratatui TUI (sahasra top)"]
    Desk["apps/sahasra-desk\nTauri v2 + React + TS Sahasra Desk & Swarm Grid"]

    Proto --> Core
    Vault --> Core
    Net --> Core
    Runtime --> Core
    Runtime --> Proto
    Runtime --> Vault
    Runtime --> Net
    Swarm --> Core
    Swarm --> Runtime
    Daemon --> Core
    Daemon --> Runtime
    Daemon --> Swarm
    Daemon --> Vault
    Daemon --> Net
    Cli --> Core
    Desk -. "UDS / Local WS / ts-rs Types" .-> Daemon
```

---

### 2.2 Technology Selection Matrix Across 16 Core Subsystems

> Note: All licenses in the table below have been verified against `crates.io` / official upstream repositories `[Verified]`. Any runtime performance or compatibility ceilings are tracked in the Benchmark Gate checklist in Section 5.6 `[Pending POC]`.

| # | Subsystem | Primary Choice | Alternatives | Core Crates / Packages | License | Workspace Crate | Rationale & Phased Rollout |
| :-: | :--- | :--- | :--- | :--- | :--- | :--- | :--- |
| 1 | **Language & Edition** | **Rust 2024 Edition** (MSRV `1.94.1`) | Go / Zig / TypeScript | `rustc 1.94.1`, `serde`, `thiserror`, `toml` | `MIT OR Apache-2.0` | Entire Workspace | Zero GC with predictable memory, shared domain models with Tauri v2, and Rust 2024 native async closures plus stricter borrowing rules improve engineering expressiveness. |
| 2 | **Async Runtime & Process Supervision** | **Tokio multi-threaded runtime + custom Supervisor state machine** | `async-std` / `smol` / external `supervisord` | `tokio`, `tokio-util` (`CancellationToken`, `TaskTracker`) | `MIT` | `sahasra-runtime`, `sahasrad` | De facto ecosystem standard; `tokio::process::Command` + `kill_on_drop` + process-group reaping provide exact lifecycle control over browser and CLI child processes (Phase 1). |
| 3 | **Local IPC & Control Plane Server** | **Unix Domain Socket + Axum 0.8 (HTTP/1.1 + WebSocket)** | gRPC (`tonic`) / custom raw binary RPC | `axum` (`0.8+`), `hyper` (`1.x`), `tower`, `tower-http` | `MIT` | `sahasrad`, `sahasra-cli` | Axum 0.8 natively supports `axum::serve(UnixListener, app)` and `UCred` same-user authentication `[Verified]`, cleanly carrying both REST control APIs and high-frequency WS telemetry streams (Phase 1). |
| 4 | **Browser Control Protocol & Driver Abstraction** | **Unified `BrowserDriver` trait + `sahasra-proto` lightweight native CDP client** (optional `agent-browser` benchmark adapter in Phase 1) | `chromey` (formerly `chromiumoxide` v3) / Playwright Node Driver | `tokio-tungstenite`, `serde_json`, `url` | `MIT` / `MIT OR Apache-2.0` | `sahasra-proto` | Strongly types only ~20 core CDP methods plus `Page.startScreencast` and AXTree compression, avoiding `chromey`'s heavy recompilation and enum deserialization drift on Chrome updates `[Verified]` while retaining long-term control (see ADR-002). |
| 5 | **Browser Engine Matrix** | **Full: Chromium (discovered/fetched on demand); Eco (selected via Phase 5 benchmarks): Obscura / Moli / external Lightpanda** | Single Chromium / Lightpanda-only lock-in | Out-of-process binaries (`chromium`, `obscura`, `moli`, `lightpanda`; post-MVP `camoufox`) | Chromium source `BSD-3-Clause` (CfT governed by Google ToS); Obscura `Apache-2.0`; Moli `MIT OR Apache-2.0`; Lightpanda `AGPL-3.0-only`; Camoufox `MPL-2.0` | `sahasra-runtime`, `sahasra-proto` | Phase 1 locks onto Chromium alone for fast delivery; Phase 5 integrates lightweight Eco engines through the unified `BrowserDriver` and isolates AGPL and Google ToS risks via strict out-of-process boundaries (see Section 3). |
| 6 | **MCP Protocol Integration** | **Official Rust MCP SDK (`rmcp`)** (exposing both Stdio and Streamable HTTP transports) | Custom JSON-RPC 2.0 wrapper / Node MCP bridge | `rmcp` (`server`, `transport-io`, `transport-streamable-http-server`), `schemars` | `Apache-2.0` (`rmcp`) / `MIT` (`schemars`) | `sahasrad`, `sahasra-cli` | Officially maintained under `modelcontextprotocol/rust-sdk` `[Verified]`; `sahasra mcp` uses Stdio for Claude Code / Codex while `sahasrad` supports Streamable HTTP for concurrent multi-client connections (Phase 2). |
| 7 | **Swarm Concurrency & DAG Orchestration** | **`petgraph` DAG + Tokio `Semaphore` budget control + `broadcast` event bus** | Hand-rolled topological sort / Temporal / external workflow engine | `petgraph`, `tokio::sync` (`Semaphore`, `broadcast`, `watch`), `dashmap` | `MIT OR Apache-2.0` / `MIT` | `sahasra-swarm` | `petgraph` provides proven cycle detection (`is_cyclic_directed`) and topological execution `[Verified]`; embeds lightly inside `sahasrad` with zero external service dependencies, seamlessly mixing Browser Hand and CLI Hand nodes (Phase 2 & 4). |
| 8 | **State Persistence & Session Snapshots** | **SQLite WAL mode + `sqlx` (compile-time / offline verification)** | `rusqlite` / Redb / RocksDB / PostgreSQL | `sqlx` (`sqlite`, `runtime-tokio`, `migrate`) | `MIT OR Apache-2.0` | `sahasra-vault` | Single-file zero-ops storage; WAL mode supports high-concurrency reads with serialized writes, guaranteeing transactional integrity across Task Checkpoints, Enclave metadata, audit logs, and migration snapshots (Phase 1). |
| 9 | **Credential Storage & Encryption at Rest** | **OS-native Keychain (`keyring`) + local snapshot AEAD encryption (`chacha20poly1305`)** | Plaintext TOML/SQLite / HashiCorp Vault / `ring` | `keyring`, `chacha20poly1305`, `argon2`, `zeroize` | `MIT OR Apache-2.0` | `sahasra-vault` | Proxy passwords, TOTP secrets, and the master Key Encryption Key (KEK) never hit disk in plaintext; session migration bundles (Cookies/Storage) are persisted under ChaCha20-Poly1305 encryption (Phase 1/6). |
| 10 | **Network Proxy Multiplexer & DNS** | **`hyper` 1.x local HTTP/CONNECT proxy + SOCKS5 client + `hickory-resolver` async DNS** | Embedding Clash/Mihomo (GPLv3 risk!) / relying on OS global proxy | `hyper` (`1.x`), `rustls`, `tokio-socks`, `hickory-resolver`, `reqwest` | `MIT` / `MIT OR Apache-2.0` / `Apache-2.0 OR MIT OR ISC` | `sahasra-net` | Avoids GPL license contamination common in proxy cores; binds an isolated loopback port or auth credential per Enclave to unify traffic routing, auditing, and pre-flight checks across browsers and `sahasra exec` terminals (Phase 6; base config schema reserved in Phase 1). |
| 11 | **System Resource Monitoring & RAM Governor** | **`sysinfo` cross-platform process-tree sampling + OS-native supplements (macOS `rusage`/footprint, Linux `/proc`)** | Polling `ps` subprocesses / rough heuristics | `sysinfo` | `MIT` | `sahasra-runtime` | Samples host memory pressure and true per-Hand process-tree RSS/CPU to drive the global RAM Governor budget pool, idle hibernation reclamation, and backpressure queuing (Phase 2). |
| 12 | **Filesystem CoW Cloning** | **macOS APFS `clonefile` / Linux `FICLONE` (`reflink-copy` + `clonetree`) + regular copy fallback** | Deep-copying hundreds of MB of Profiles every time / OverlayFS (requires root) | `reflink-copy`, `clonetree`, `tempfile` | `MIT OR Apache-2.0` (`reflink-copy`) / `MIT` (`clonetree`) | `sahasra-runtime` | Forks ephemeral Enclave Profiles instantaneously with zero initial extra disk blocks; uses atomic directory clones on macOS APFS, per-file `FICLONE` on Linux Btrfs/XFS, and falls back gracefully on ext4 (Phase 1/2). |
| 13 | **CLI & Terminal Dashboard (TUI)** | **`clap` v4 + `ratatui` + `crossterm`** | `argh` / plain-text tabular output | `clap` (`derive`), `ratatui`, `crossterm` | `MIT OR Apache-2.0` (`clap`) / `MIT` (`ratatui`, `crossterm`) | `sahasra-cli` | Single static binary covering `start` / `hand` / `swarm` / `top` / `takeover` / `resume` / `mcp` / `exec`; `sahasra top` immediately delivers an `htop`-style Swarm monitor over SSH and terminal-only workflows (Phase 1/2). |
| 14 | **Desktop Control Center & Live Viewport Stream** | **Tauri v2 (`tray-icon`) + React 19 + TypeScript + Tailwind + CDP Screencast (binary WS JPEG/WebP + Canvas overlay)** | GPUI / Electron / full WebRTC encoding | `tauri` (`2.x`, `tray-icon`), `react`, `tailwindcss`, `zustand` | `MIT OR Apache-2.0` (`tauri`) / `MIT` (frontend stack) | `apps/sahasra-desk` | Leverages the developer's existing Rust + Tauri expertise; tiny installer and far lower RAM than Electron; activates low-FPS Screencast on demand only in `Observe` / `Takeover` modes to avoid wasted CPU/GPU cycles (Phase 3; see ADR-005). |
| 15 | **Structured Logging & Observability** | **`tracing` + `tracing-subscriber` + rolling log files + Redaction Layer** | `log` + `env_logger` / heavyweight OTel Collector | `tracing`, `tracing-subscriber`, `tracing-appender` | `MIT` | Entire Workspace | Async Spans flow seamlessly across Tokio tasks, Swarm nodes, CDP calls, and proxy connections; supports `--json` output and future seamless OpenTelemetry bridging (Phase 1). |
| 16 | **Testing, Shared Schemas & Compliance Tooling** | **`cargo-nextest` + `cargo-deny` + `ts-rs` + `schemars` + `utoipa` (optional)** | Default `cargo test` / manual TS type syncing | `ts-rs`, `schemars`, `utoipa`, `insta`, `wiremock` | `MIT` / `MIT OR Apache-2.0` | CI & Dev Toolchain | Rust domain models serve as the single source of truth generating TS bindings and JSON Schemas; `cargo-deny` blocks disallowed licenses and CVEs on every PR (enabled at Phase 1 repo bootstrap). |

---

## 3. Browser Engine Evaluation Matrix and License Compliance Analysis

### 3.1 In-Depth Comparison of Candidate Browser Engines

Sahasra deliberately refuses to bet the engine layer on a single project. Instead, it abstracts engine differences behind the pluggable `BrowserDriver` trait in `sahasra-proto`, separating engines into **Full Engines (complete rendering and interactive compatibility)** and **Eco Engines (lightweight, high-concurrency structured execution)**.

| Evaluation Dimension | **Chromium** (Full Default) | **Obscura** (Primary Eco Candidate) | **Moli** (Parallel Eco Candidate) | **Lightpanda** (Optional Eco Compat) | **Camoufox** (Post-MVP Optional) |
| :--- | :--- | :--- | :--- | :--- | :--- |
| **Upstream Repo & Language** | Chromium Project (C++ / Blink / V8) `[Verified]` | `h4ckf0r0day/obscura` (Rust + embedded V8 / `deno_core`) `[Verified]` | `lexmount/moli` (Rust: `html5ever` + V8 + Servo `Stylo` + `Taffy`/`Parley` + `Vello CPU`) `[Verified]` | `lightpanda-io/browser` (Zig, custom DOM + JS execution) `[Verified]` | `daijro/camoufox` (Firefox C++ fork + Juggler patches) `[Verified]` |
| **Open-Source License** | Primary source license **`BSD-3-Clause`** (with third-party OSS components); **Note**: Google's prebuilt **Chrome for Testing (CfT)** binaries are governed by Google ToS and not freely redistributable `[Verified]` | **`Apache-2.0`** (commercially friendly) `[Verified]` | **`MIT OR Apache-2.0`** (commercially friendly) `[Verified]` | **`AGPL-3.0-only`** (strong network copyleft; paid Self-Hosted Commercial License available separately) `[Verified]` | Browser core **`MPL-2.0`** (weak file-level copyleft); launcher wrapper `MIT` `[Verified]` |
| **Control Protocol** | Full native **CDP** (+ WebDriver BiDi) `[Verified]` | **CDP** (`obscura serve`) + built-in MCP `[Verified]` | **CDP** + WebDriver Classic + **WebDriver BiDi** `[Verified]` | **CDP** subset (server mode) `[Verified]` | **WebDriver BiDi** / Playwright Firefox Juggler channel `[Verified]` |
| **Visual Rendering & Human Takeover** | Full pixel rendering, headed windows, CDP `Page.startScreencast`, native human takeover | Supports on-demand rasterized screenshots / PDF, but not designed for full human GUI interaction `[Verified]` | Structure-First: skips painting by default; on-demand software rendering for screenshots / PDF `[Verified]` | Deliberately strips CSS layout/paint, GPU compositing, and image decoding; **no visual rendering or direct takeover** `[Verified]` | Full Firefox rendering engine; supports headed interaction |
| **Resource Footprint & Startup Speed** | Heavy (typically 150–400MB+ RAM per instance; startup hundreds of ms to 1s+) `[Pending POC]` | Claims ~30–40MB RAM and near-instant startup (**must pass Benchmark Gate**) `[Pending POC]` | Claims ~1/7–1/10 the RAM of Headless Chrome (**must pass Benchmark Gate**) `[Pending POC]` | Claims ultra-low memory and millisecond cold starts (**must pass Benchmark Gate**) `[Pending POC]` | Comparable to standard Firefox (medium-heavy, hundreds of MB RAM) `[Pending POC]` |
| **Modern SPA Compatibility** | **Industry benchmark (~100%)**, full Web API / OAuth / Canvas / WebGL | Emerging independent engine; compatibility with complex React/Next.js, WebCrypto, Shadow DOM, and multi-step OAuth is **unverified** `[Pending POC]` | Emphasizes broad compatibility (IndexedDB / Wasm / iframe / Web Workers), but engineering maturity and edge-case bugs are **unverified** `[Pending POC]` | Reached 1.0; well-suited for docs, search, and standard JS sites, with Web API gaps on complex interactive SPAs `[Pending POC]` | High (Firefox Gecko-based); geared toward fingerprinting and anti-automation testing scenarios |
| **Sahasra Integration Role** | **Sole mandatory primary engine in Phase 1** (Full Engine foundation) | **Priority #1 Eco Engine POC in Phase 5** (Apache-2.0 + Rust ecosystem alignment) | **Priority #2 Eco Engine POC in Phase 5** (MIT/Apache-2.0 + dual CDP/BiDi protocols) | **Optional out-of-process adapter in Phase 5** (BYOB only; never bundled or distributed) | **Optional Post-MVP (Phase 6+) driver** (not promised as a core selling point) |

> **Engineering Pragmatism Statement (Benchmark Gate Constraint)**: Claims found online or in upstream marketing about Eco engines—such as "100ms startup," "flat 30MB RAM," "80%–90% token savings over full DOM," or "0MB when hibernated"—are treated **strictly as unverified metrics (`[Pending POC]`)** throughout Sahasra documentation and must never be stated as product SLAs. Phase 5 admission requires passing compatibility, RSS, and P95 startup latency regression benchmarks across at least 20 real-world high-frequency sites (documentation sites, GitHub, Linear/Jira-style SPAs, e-commerce search, and login flows).

---

### 3.2 Lightpanda `AGPL-3.0-only` License Contagion Risk and Isolation Architecture

Lightpanda is currently one of the most visible lightweight headless engines, but its **`AGPL-3.0-only`** license (with no permissive `OR` alternative) poses tangible legal risks to Sahasra's long-term Open-Core and commercial roadmap. Any contagion pathway must be severed completely at the architectural design stage.

#### 3.2.1 Risk Surface Breakdown (by Commercialization Model)

| Scenario | Consequence of Improper Integration | Compliance Red Line |
| :--- | :--- | :--- |
| **Direct static linking / FFI bindings / merging source code** | `sahasrad` becomes an AGPL derivative work, forcing the entire closed-source commercial edition to be released under AGPL-3.0 | **Strictly prohibited**: no source inclusion, static/dynamic library linking, or Zig–Rust FFI bindings of any kind |
| **Bundling the Lightpanda binary inside commercial installers** | Triggers GPL/AGPL distribution obligations (corresponding source and installation information) and introduces "Combined Work" legal ambiguity when shipped alongside closed-source Pro/Team clients | **Strictly prohibited**: never bundle Lightpanda binaries in Sahasra installers, commercial Docker images, or release archives |
| **Hosting a modified or tightly coupled Lightpanda in Sahasra Cloud (SaaS)** | Directly triggers **AGPL Section 13 (Remote Network Interaction)**: any user interacting over a network with a modified AGPL service gains the right to request the full corresponding source code | Managed Cloud **exclusively defaults to Apache-2.0 / MIT engines (Chromium / Obscura / Moli)**; if a customer explicitly requires hosted Lightpanda, **an official Lightpanda Self-Hosted Commercial License must be purchased** |

#### 3.2.2 Sahasra's Four-Layer Isolation Architecture (BYOB + Protocol Boundary)

To allow community users who have already installed Lightpanda locally to use it seamlessly without exposing Sahasra to AGPL contagion, Sahasra enforces a strict **four-layer isolation architecture**:

1. **Standard Protocol Boundary (Arms-Length IPC)**: `sahasra-proto` communicates with external engine processes exclusively via the public, standard **Chrome DevTools Protocol (WebSocket + JSON-RPC)**—the exact same protocol used to drive Chromium, Obscura, and Moli—without depending on any Lightpanda-private data structures or source headers.
2. **Out-of-Process Execution (Process Isolation)**: Lightpanda runs solely as an independent OS child process on the user's machine (or as a user-launched process attached via `--cdp-url`), with zero shared memory and zero dynamic linking with `sahasrad`.
3. **BYOB (Bring Your Own Binary) Discovery Mode**: Sahasra **neither embeds nor redistributes** Lightpanda binaries. `sahasra-runtime` only discovers a user-installed binary via `$PATH` probing or explicit configuration (`engine_binary = "/path/to/lightpanda"`), and displays a clear notice in the CLI/UI upon first activation stating that the external engine is governed by `AGPL-3.0-only`.
4. **Independent Feature / Plugin Boundary**: Lightpanda-specific launch argument adaptation is quarantined in a dedicated module (such as an optional feature `driver-lightpanda-external` in `sahasra-runtime`) consisting of only a few dozen lines of CLI flag assembly, allowing commercial builds to compile out the adapter completely at zero cost.

#### 3.2.3 Distribution Compliance Addendum for Chromium / Chrome for Testing (CfT)

Although Chromium's core source code is licensed under `BSD-3-Clause`, verification `[Verified]` confirms that Google's official prebuilt **Chrome for Testing (CfT)** binaries are governed by Google Software Terms of Service and may not be directly repackaged inside commercial software installers for redistribution. Consequently, Sahasra applies the same **zero-bundling policy** to Chromium:
- **Discovery first**: Automatically detect locally installed Chrome, Chromium, Edge, or system Chrome for Testing binaries.
- **On-demand direct client fetch**: Provide the helper command `sahasra engine install chromium`, which downloads CfT or open-source Chromium builds directly from official upstream release manifests onto the user's machine under `~/.sahasra/engines/`, without mirroring or repackaging through Sahasra servers.

---

### 3.3 Automated License Gate Policy with `cargo-deny`

Configure `deny.toml` at the repository root and enforce it as a mandatory CI gate on every PR so the Rust dependency tree (including transitive dependencies) stays 100% free of copyleft contamination:

```toml
# deny.toml (Workspace root; enforced immediately at Phase 1 repo bootstrap)
[graph]
all-features = true

[advisories]
version = 2
yanked = "deny"
# Block merges on known CVE security vulnerabilities
vulnerability = "deny"
unmaintained = "workspace"

[licenses]
version = 2
confidence-threshold = 0.85
# Strict allowlist: permit only commercially friendly permissive open-source licenses
allow = [
    "MIT",
    "Apache-2.0",
    "Apache-2.0 WITH LLVM-exception",
    "BSD-2-Clause",
    "BSD-3-Clause",
    "ISC",
    "Zlib",
    "Unicode-3.0",
    "CC0-1.0",
    "BSL-1.0", # Boost Software License 1.0 (permissive; distinct from Business Source License BUSL-1.1)
]
# Explicitly reject any copyleft or restrictive source-available licenses in the dependency tree.
# Note: Any license absent from `allow` (including AGPL-3.0-only, GPL-*, LGPL-*, SSPL-1.0, BUSL-1.1, MPL-2.0) is denied by default;
# if a single transitive MPL-2.0 dependency is genuinely required, it must be manually reviewed and justified via [[licenses.exceptions]].

[bans]
multiple-versions = "warn"
wildcards = "deny"
deny = [
    # Prevent accidental OpenSSL C bindings (standardize on pure-Rust rustls to simplify cross-platform builds and license hygiene)
    { name = "openssl-sys", reason = "Standardize on rustls for portable static builds and a single TLS stack" },
]

[sources]
unknown-registry = "deny"
unknown-git = "deny"
allow-registry = ["https://github.com/rust-lang/crates.io-index"]
```

---

## 4. Core Architecture Decision Records (ADR-001 through ADR-008)

### ADR-001: System Positioning as a Local Runtime Supervisor / Control Plane (Not a Browser Fork or Hypervisor)

- **Status**: Accepted  
- **Phase**: Phase 1 (Global Architecture Charter)  
- **Scope**: `sahasrad`, overall product and codebase boundaries

#### Context
Early architecture drafts described `sahasrad` as a "Browser Hypervisor," while also risking external misinterpretation as "yet another wrapped AI browser (like Arc / Dia / BrowserOS desktop browsing apps)." Pursuing a "browser fork" path would trap a solo developer or small team in an endless sinkhole of C++/Blink builds, security patch rebases, and rendering crash maintenance. Meanwhile, overusing the term "Hypervisor" creates false expectations among infrastructure engineers of hardware virtualization and kernel-level strong isolation, derailing architecture reviews.

#### Decision
1. **Product and Engineering Boundary**: Sahasra is explicitly defined as a **Local-first Agent Runtime**; `sahasrad` is accurately named a **Runtime Supervisor / Control Plane**.
2. **Zero Browser Engine Forks**: Never maintain a self-compiled Chromium or Firefox fork; supervise and orchestrate external browser processes and local CLI processes exclusively through standard protocols (CDP / WebDriver BiDi).
3. **Extensible Hand Abstraction**: Browser Hand is Sahasra's first execution hand (`Hand`), while the domain model reserves `HandKind` (`Browser` / `Cli` / future `Api` / `Desktop` / `Mcp`) from Day 1—providing neutral shared infrastructure for all external Agents (Claude Code, Codex, OpenClaw, etc.) without building an embedded chatbot.

#### Alternatives Considered

| Option | Description | Pros & Cons | Verdict |
| :--- | :--- | :--- | :--- |
| **A. Runtime Supervisor / Control Plane (Primary)** | Persistent Rust daemon supervising external browser and CLI processes over standard protocols | Highest engineering leverage, pluggable multi-engine support, zero browser-core maintenance debt, seamless integration with any Agent | **Adopted** |
| **B. Fork Chromium to build a custom AI browser** | Maintain a custom Chromium build similar to Electron/Brave/ego | Enables deep UI and fingerprint modifications, but multi-hour C++ builds and security patch tracking far exceed a small team's capacity | Rejected |
| **C. Build a true microVM Hypervisor (Firecracker / Virtualization.framework)** | Run each Hand inside an isolated guest OS VM | Strongest isolation, but memory overhead, macOS GPU/GUI human takeover complexity, and cold-start latency conflict with high-frequency local desktop interactivity | Rejected (reserved as an optional Phase 6+ L3 strong-isolation extension) |

#### Consequences & Trade-offs
- **Positive**: Delivers a working Daemon + Chromium Supervisor within two weeks in Phase 1; completely insulates Sahasra from upstream browser engine churn; complements rather than competes with all Coding Agents.
- **Trade-offs & Mitigations**: Cannot directly mutate internal rendering pipeline state the way a custom engine could (e.g., cannot losslessly freeze a V8 heap and live-migrate it across engines). Mitigated via **ADR-003's orthogonal model with honest migration semantics** and **CDP Screencast + input event proxying** for human takeover.

#### Revisit Trigger
- If Chromium and mainstream browser engines completely deprecate remote CDP control and WebDriver BiDi cannot cover human takeover or live viewport streaming;
- Or if the team grows beyond 10 dedicated browser-engine engineers and customers explicitly pay for deeply customized browser internals.

---

### ADR-002: MVP Browser Control Layer Decision — `BrowserDriver` Abstraction and Lightweight Native CDP Client

- **Status**: Accepted  
- **Phase**: Phase 1 (Initial implementation), Phase 5 (Multi-engine expansion)  
- **Scope**: `sahasra-proto`, `sahasra-runtime`

#### Context
`vercel-labs/agent-browser` (Rust + Apache-2.0 `[Verified]`) already implements a high-performance CLI + background daemon + CDP + compact AXTree refs (`@e1`) + Lightpanda engine switching. In Phase 1, Sahasra faces two critical choices:
1. Wrapping `agent-browser` directly as the underlying worker would allow an ultra-fast Phase 1 launch, but it introduces **dual-daemon management conflicts** (`sahasrad` managing the `agent-browser` daemon, which in turn manages Chromium). Worse, in Phase 3 (live CDP `Page.startScreencast` streams, sub-100ms virtual cursor coordinate telemetry, seamless human mouse/keyboard takeover), Phase 4 (Enclave-level proxy routing and lifecycle hibernation), and Phase 6 (semantic multi-window synchronization), Sahasra would hit `agent-browser`'s CLI command boundary and require a full rewrite anyway.
2. Pulling in heavy Rust CDP bindings such as `chromiumoxide` / `chromey` (v3)—which `[Verified]` generate code from the full `.pdl` protocol specification—brings **long compile times** and a well-known history of **CDP enum deserialization failures (schema drift)** whenever Chrome updates.

#### Decision
Adopt a **"Unified `BrowserDriver` Trait + Lightweight Native CDP Core + Optional Benchmark Adapter"** strategy:

1. **Define an engine-agnostic `BrowserDriver` Trait on Day 1** (in `sahasra-proto`):
   ```rust
   #[async_trait]
   pub trait BrowserDriver: Send + Sync {
       async fn navigate(&self, url: &str) -> Result<NavResult>;
       async fn snapshot(&self, opts: SnapshotOpts) -> Result<AxSnapshot>; // Produces @h3:e14 Short Handles and Delta Diff
       async fn execute(&self, action: HandAction) -> Result<ActionReceipt>;
       async fn execute_batch(&self, actions: Vec<HandAction>) -> Result<Vec<ActionReceipt>>;
       async fn start_screencast(&self, opts: ScreencastOpts) -> Result<FrameStream>; // Eco engines return Unsupported
       async fn dispatch_human_input(&self, input: HumanInputEvent) -> Result<()>;
       async fn export_state(&self) -> Result<PortableSessionState>; // Cookies + localStorage
       async fn import_state(&self, state: &PortableSessionState) -> Result<()>;
       fn capabilities(&self) -> DriverCapabilities;
   }
   ```
2. **Phase 1 Primary Path: Custom Thin `CdpDriver` (thin protocol layer, ~600–1,000 lines of core Rust)**:
   - Built on `tokio-tungstenite` + `serde_json::Value` and handwritten compact strongly-typed DTOs, **binding only the ~20 stable CDP domain methods Sahasra actually needs** (`Target.*`, `Page.navigate` / `Page.startScreencast` / `Page.captureScreenshot`, `Accessibility.getFullAXTree`, `DOM.*`, `Runtime.evaluate`, `Input.dispatchMouseEvent` / `dispatchKeyEvent`, `Network.getCookies` / `setCookies` / `setExtraHTTPHeaders`, `Emulation.*`).
   - Applies lenient deserialization (`#[serde(default)]`) for unknown event fields, making the client immune to schema-drift crashes across Chrome releases.
   - Draws inspiration from `agent-browser`'s compact AXTree pruning and `@h<id>:e<idx>` Short Handles design, extended with Sahasra's native `--diff` incremental Delta Diff snapshots and batched macro execution.
3. **Optional Escape Hatch and Benchmark Baseline (Non-Production Dependency)**:
   - During Phase 1 benchmarking, a locally installed `agent-browser` may serve as an external comparison baseline (measuring AXTree compression ratio, single-step latency, and token consumption) and, if needed, be accessed through an optional feature-gated thin CLI Adapter for cross-validation—but **`agent-browser` will never be a production runtime dependency of `sahasrad`**.
4. **Natural Multi-Engine Reuse in Phase 5**: Obscura, Moli, and Lightpanda all natively expose standard CDP endpoints `[Verified]`, enabling direct reuse of the `CdpDriver` core while overriding only the `DriverCapabilities` capability probe matrix (e.g., whether `Page.startScreencast`, the full `Accessibility` domain, or WebDriver BiDi extensions are supported).

#### Alternatives Considered

| Option | Phase 1 Velocity | Phase 3–6 Control (Takeover / Screencast / Multi-Cursor) | Build & Maintenance Cost | Verdict |
| :--- | :--- | :--- | :--- | :--- |
| **A. Custom thin CDP client + `BrowserDriver` trait (Primary)** | Fast (3–5 days for the core ~20 CDP methods) | **Complete control** (zero dual-daemon conflict, native Screencast & cursor telemetry) | Low (no massive `.pdl` codegen, immune to schema drift) | **Adopted** |
| **B. Wrap `vercel-labs/agent-browser` as primary worker** | Very fast (1–2 days) | **Low** (boxed in by CLI boundaries; cannot stream high-frequency Screencast frames or fine-grained human input; tightly coupled to the closest direct competitor) | Medium (dual-daemon process leaks and upstream breaking changes) | Benchmark reference only, not primary driver |
| **C. Adopt `chromey` (formerly `chromiumoxide` v3)** | Fairly fast | High | **High** (full PDL codegen slows compilation and upstream updates carry deserialization breakage risk `[Verified]`) | Rejected |
| **D. Bridge Playwright Node.js Driver** | Fairly fast | Medium-high | **High** (requires bundling a Node runtime, violating the single-binary pure-Rust daemon principle and RAM budget goals) | Rejected |

#### Consequences & Trade-offs
- **Positive**: Full ownership of raw CDP event streams makes Phase 3's Swarm Grid live viewports and Zero-restart Takeover straightforward; protocol-layer reuse is maximized when adding Obscura/Moli/Lightpanda in Phase 5; compile times and binary size stay lean.
- **Trade-offs & Mitigations**: Must handle browser automation edge cases directly, including cross-iframe node resolution, Shadow DOM traversal, and Network Idle detection. Mitigated by building an automated `sahasra-proto` integration test suite against real SPAs (with iframes, Shadow DOM, and redirects) in Phase 1, referencing proven locator heuristics from `agent-browser` (Apache-2.0) and Playwright.

#### Revisit Trigger
- If by the end of Phase 1 Week 1 the core `CdpDriver` fails to hit stability targets on mainstream sites (< 95% click/type/snapshot success rate), temporarily activate `AgentBrowserCompatDriver` so the Phase 2 Swarm demo stays on schedule while finishing edge cases in `CdpDriver`;
- Once W3C **WebDriver BiDi** reaches broad maturity across Chromium, Firefox/Camoufox, and Moli, add a `BiDiDriver` in `sahasra-proto` implementing the same `BrowserDriver` trait.

---

### ADR-003: Orthogonal 2D Execution Model (Engine Mode × Interaction Mode) Replacing Single-Axis Dual-Gear

- **Status**: Accepted  
- **Phase**: Phase 1 (Data model established), Phase 3 (Observe/Takeover shipped), Phase 5 (Eco engine shipped)  
- **Scope**: `sahasra-core`, `sahasra-runtime`, `sahasra-vault`

#### Context
Early architecture designs used a single-axis "Dual-Gear (Light gear: Lightpanda / Heavy gear: Chromium)" model that conflated two orthogonal concerns: **the resource footprint of the underlying browser engine** and **whether a human is currently observing or taking over control**. In real workflows, users frequently want to run the Full Engine (Chromium) in Headless mode for maximum compatibility, and also want **Zero-restart Takeover** inside that same Chromium session when encountering payment confirmation or human verification. Furthermore, marketing cross-engine switching as "lossless hot state migration" is technically dishonest—Cookies and `localStorage` do not capture live V8 JS heap memory, unflushed `IndexedDB`, in-memory `sessionStorage`, active WebSockets, or transient SPA form state.

#### Decision
Retire the single-axis Dual-Gear concept entirely and adopt an **orthogonal 2D state machine** in `sahasra-core`:

1. **Axis 1: `EngineMode` (Engine Dimension)**
   - `Full`: Complete browser engine (Phase 1 default `Chromium`; Post-MVP optional `Camoufox`)—100% modern web compatibility with full visual streaming and direct human interaction.
   - `Eco`: Lightweight headless engine (Phase 5 integration of `Obscura` / `Moli` / external `Lightpanda`)—high-concurrency, low-memory execution for documentation reading, search listing, and standard data extraction.
2. **Axis 2: `InteractionMode` (Interaction Dimension)**
   - `Headless`: Autonomous Agent execution with no visual frame streaming and minimal resource overhead.
   - `Observe`: Live telemetry monitoring mode—enables on-demand low-FPS CDP `Page.startScreencast` thumbnails and Agent virtual cursor coordinate streams for read-only human observation.
   - `Takeover`: Human takeover mode—pauses the Hand's Agent write-command queue (MCP/Swarm receives the `HAND_PAUSED_FOR_HUMAN` status code) and forwards mouse, keyboard, and scroll events from `Sahasra Desk` directly to the page via CDP `Input.*` until the user clicks resume or runs `sahasra resume <hand-id>`.
3. **Explicitly Distinguish Three State Transition Primitives (Honest Semantic Contract)**:

| Transition Primitive | Trigger Scenario | Technical Mechanism | State Fidelity Guarantee |
| :--- | :--- | :--- | :--- |
| **`ZeroRestartTakeover`** (Same-Engine Zero-Restart Takeover) | `Full × Headless/Observe` ↔ `Full × Takeover` | **Same Chromium process without restart**: enable high-FPS Screencast + input focus capture (or attach a headed window on demand) while pausing the Agent write channel | **100% Fidelity** (full DOM, JS memory, form drafts, WebSockets, and login session preserved intact) |
| **`EngineMigration`** (Best-Effort Cross-Engine Migration) | `Eco` → `Full` (e.g., an Eco engine hits a complex SPA or requires visual human intervention) | Export current URL + Cookies + `localStorage` (plus serializable `sessionStorage`) into an encrypted transfer snapshot → launch target Full Engine → inject state and navigate/reload | **Best-Effort (explicitly disclosed as non-lossless)**: API returns a `MigrationReport` detailing migrated vs. non-migrated state (V8 heap, transient IndexedDB, active streams), with configurable auto-escalation rules in Enclave policies |
| **`SessionResume`** (Hibernation Checkpoint Recovery) | Process evicted to `Hibernated` due to idle timeout or RAM Governor pressure, then reawakened | Terminate browser process to reclaim RAM while preserving the on-disk Enclave Profile and SQLite Checkpoint; on wake, launch a new process mounted to the same Profile and restore the checkpoint URL | **Persistent-Layer Fidelity** (preserves on-disk Profile Cookies, IndexedDB, cache, and task context; makes no claim of preserving volatile memory) |

#### Alternatives Considered

| Option | Assessment | Verdict |
| :--- | :--- | :--- |
| **A. Orthogonal 2D model + three explicit transition primitives (Primary)** | Conceptually clean and unambiguous; Phases 1–3 can deliver the complete Headless/Observe/Takeover loop on the Full engine without waiting for Eco engine maturity | **Adopted** |
| **B. Single-axis Dual-Gear (Eco=Headless, Full=Headed)** | Cannot represent "Headless Chromium for high compatibility" or "Zero-restart Takeover in Chromium," and misleads users into treating cross-engine switches as lossless | Rejected |

#### Consequences & Trade-offs
- **Positive**: Cleanly unlocks MVP roadmap inversion (Phases 1–3 ship the signature "live observation + Zero-restart Takeover" workflow before introducing lightweight engines); honest state boundaries prevent unexpected form data loss.
- **Trade-offs & Mitigations**: Expands the state matrix to `2 × 3` (where `Eco × Takeover` is an invalid state that must explicitly prompt or follow policy to escalate via `EngineMigration` into `Full × Takeover`). Enforced at compile/validation time using Rust's type system and state-machine guards in `sahasra-core`.

#### Revisit Trigger
- If a future Eco engine (such as Moli or Obscura) gains native interactive rendering and low-latency Screencast, relax its `DriverCapabilities::supports_takeover` flag without changing the 2D state machine model itself.

---

### ADR-004: Local Communication and Protocol Selection (Unix Domain Socket + Axum HTTP/WS + `rmcp` MCP Server)

- **Status**: Accepted  
- **Phase**: Phase 1 (UDS + Axum HTTP/WS), Phase 2 (`rmcp` MCP)  
- **Scope**: `sahasrad`, `sahasra-cli`, `apps/sahasra-desk`

#### Context
`sahasrad` must simultaneously serve three distinct classes of local consumers:
1. **Human terminal tooling**: `sahasra-cli` (fast one-shot commands and the live `sahasra top` TUI stream);
2. **Desktop graphical control center**: `apps/sahasra-desk` (`Sahasra Desk`, Tauri v2 frontend requiring request-response control APIs plus high-frequency bidirectional WebSockets for multi-cursor coordinates, telemetry metrics, and Screencast frames);
3. **External AI Agents**: Claude Code, Codex, Cursor, OpenClaw, and others (integrating predominantly via **MCP**, either as on-demand Stdio subprocesses or as Streamable HTTP clients connecting to the persistent daemon).

At the same time, exposing a local daemon that controls multiple authenticated browser Enclaves introduces serious **local privilege escalation and cross-site request forgery risks (DNS Rebinding / malicious web pages calling `localhost`)**.

#### Decision
1. **Primary Control Bus: Unix Domain Socket (`~/.sahasra/run/sahasrad.sock`, permissions `0600`)**:
   - On macOS and Linux, `sahasrad` **listens exclusively on a Unix Domain Socket by default**, never exposing control APIs on TCP `0.0.0.0` or unauthenticated `127.0.0.1`—inherently blocking local CSRF attacks via browser `fetch("http://127.0.0.1:...")` or DNS Rebinding.
   - Built on **Axum 0.8**'s native `axum::serve(UnixListener, router)` `[Verified]` to serve a unified REST + WebSocket control plane, extracting peer `UCred` via `Connected<UnixListener>` to verify same-UID access.
2. **Desktop Bridge (Tauri v2 → UDS)**:
   - The Rust backend of `apps/sahasra-desk` connects directly to `sahasrad` over UDS (alternatively, `sahasrad` may optionally bind an ephemeral high port on `127.0.0.1` enforcing a high-entropy Bearer Token + strict `Origin` allowlist so the WebView WS can stream high-bandwidth video frames directly without Base64 serialization overhead across Tauri IPC).
3. **Agent Integration Layer: `rmcp` (Official Rust MCP SDK, Apache-2.0 `[Verified]`) Dual-Transport Mode**:
   - **Stdio Mode (`sahasra mcp`)**: The CLI acts as an ultra-thin proxy using `rmcp`'s `transport-io`, forwarding requests over UDS to the persistent `sahasrad` (auto-starting it on demand if not running) for zero-config compatibility with all local MCP clients (Claude Code / Codex / Cursor).
   - **Streamable HTTP Mode (opt-in)**: `sahasrad` embeds `rmcp`'s `transport-streamable-http-server` `[Verified]` on a Bearer-Token-protected local endpoint so remote or multiple Agents can share the same Swarm Runtime concurrently.
   - **Enclave Security Hard Constraint**: Any Enclave marked `human_only` is completely filtered out at `sahasrad`'s policy layer and remains invisible to MCP `list_tools` / `list_resources` and all Agent routes.

#### Alternatives Considered

| Option | Security (Local Web CSRF Protection) | Debugging & Frontend Integration Ergonomics | High-Frequency Binary Streams (Screencast) | Verdict |
| :--- | :--- | :--- | :--- | :--- |
| **A. UDS (`0600`) + Axum 0.8 HTTP/WS + `rmcp` (Primary)** | **High** (web pages cannot dial UDS; optional local WS enforces Token + Origin) | Excellent (standard HTTP/WS + `curl --unix-socket` debugging) | Native WS Binary Frames with low copy and low latency | **Adopted** |
| **B. Plain TCP `127.0.0.1` port** | Low (vulnerable to browser DNS Rebinding and scanning by arbitrary local processes) | Excellent | Good | Rejected (permitted only as an auxiliary channel with mandatory Token auth) |
| **C. gRPC (`tonic`) + Protobuf over UDS** | High | Medium (frontend requires gRPC-Web bridging and Protobuf codegen maintenance) | Good | Rejected (JSON + binary WS frames are fast enough for MVP without codegen overhead) |
| **D. Stdio MCP only, no persistent daemon** | High | Cannot share a Swarm across multiple Agents, keep sessions alive, or coordinate with `sahasra desk` | Poor | Rejected |

#### Consequences & Trade-offs
- **Positive**: A single `sahasrad` protocol stack powers CLI, TUI, Desktop GUI, and MCP simultaneously; drastically shrinks the local attack surface; trivially inspectable with `curl --unix-socket`.
- **Trade-offs & Mitigations**: An unexpected crash can leave a stale `.sock` file behind; on startup, validate liveness of any previous daemon via PID file + `flock` exclusive lock before cleaning up stale sockets. For Post-MVP Windows support, abstract the transport behind a `LocalTransport` trait mapped to Named Pipes (`\\.\pipe\sahasrad`).

#### Revisit Trigger
- Once cross-host remote control (Team / Cloud mode) becomes a core requirement, wrap `sahasrad` with an mTLS / Noise encrypted tunnel gateway while keeping the internal control protocol backward-compatible.

---

### ADR-005: Desktop Control Center Selection (Tauri v2 + React + TS) and Dual-Client Synergy with Ratatui TUI

- **Status**: Accepted  
- **Phase**: Phase 2 (Ratatui TUI), Phase 3 (Tauri v2 `Sahasra Desk`)  
- **Scope**: `apps/sahasra-desk`, `sahasra-cli`

#### Context
One of Sahasra's signature differentiators is the **Swarm Grid (live multi-Hand gallery, multi-cursor overlay, single-click zoom with Zero-restart Takeover, and proxy/memory visualization)**. Three desktop shell paths were evaluated:
1. **Tauri v2 + React + TypeScript**: The developer has direct production experience from the XFXCode project; installers are tiny (a few MB), reusing system WKWebView / WebKitGTK, and the Rust side natively supports `tray-icon` menu-bar residency and fine-grained Capabilities security `[Verified]`.
2. **GPUI (Zed framework)**: Pure Rust GPU rendering (Metal/Vulkan), Apache-2.0 `[Verified]`, with outstanding raw performance—yet ecosystem verification `[Verified]` shows it remains in a **rapidly shifting pre-1.0 phase** with sparse documentation and far less mature custom text/IME and complex data-panel component ecosystems than the web.
3. **Electron**: Most mature ecosystem, but ships a full bundled Chromium instance that commonly consumes > 150–300MB idle RAM—an obvious positioning contradiction for a runtime marketed around conserving local memory budgets for dozens of concurrent Agents.

Moreover, many power-user developers operate inside tmux, SSH, or headless Linux servers where requiring a GUI is unacceptable.

#### Decision
Adopt a **"Thin-Client Dual-Frontend Synergy"** architecture: all state truth lives in `sahasrad`, while both GUI and TUI hold zero core business logic and subscribe to state streams on demand.

1. **Desktop Control Center (`apps/sahasra-desk` / `Sahasra Desk`, Phase 3)**: Built with **Tauri v2 (`MIT OR Apache-2.0`) + React + TypeScript + Tailwind CSS**.
   - **Resident Form Factor**: Enables Tauri's `tray-icon` menu-bar shell so closing the main window collapses cleanly into the tray at minimal RAM; global hotkey summons the Swarm Grid instantly.
   - **Live Viewport and Multi-Cursor Rendering**: Activates CDP `Page.startScreencast` strictly for Hands currently visible in the viewport and in `Observe` / `Takeover` mode (grid thumbnails default to 2–5 FPS low-res JPEG/WebP; focused Takeover automatically ramps up to 15–30 FPS). Binary WebSocket frames stream directly into a frontend `<canvas>`, while an independent transparent overlay draws smoothly interpolated Agent virtual cursors and intent badges (e.g., `@claude: click #submit`) without injecting intrusive DOM nodes into target pages.
2. **Terminal Dashboard (`sahasra top`, Phase 2)**: Built with **`ratatui` (MIT) + `crossterm` (MIT)** directly inside the single `sahasra-cli` binary.
   - Displays live Hand lists, Engine/Interaction states, RAM Governor budget watermarks, Swarm DAG progress, and hotkeys to pause, hibernate, or trigger takeover—delivering full control-plane visibility on headless Linux servers.

#### Alternatives Considered

| Option | Dev Velocity (with Team Experience) | Idle RAM & Installer Size | Complex Grid / Charts / Takeover Canvas | Ecosystem Stability | Verdict |
| :--- | :--- | :--- | :--- | :--- | :--- |
| **A. Tauri v2 + React/TS + Ratatui TUI (Primary)** | **Highest** (reuses XFXCode Rust + Tauri expertise) | Low (system WebView, installer < 15MB) | **Very strong** (mature Canvas / CSS Grid / virtualized lists) | **Mature (Tauri v2 stable)** | **Adopted** |
| **B. GPUI (Zed)** | Low (frequent pre-1.0 API churn; components largely hand-rolled `[Verified]`) | Ultra-low (pure native GPU) | Medium (high cost for frame streaming, complex forms, and CJK IME support) | Lower (tightly coupled to Zed's release cadence) | Rejected (long-term Post-MVP watch) |
| **C. Electron** | High | **Poor** (bundles Chromium, installer > 100MB, heavy resident RAM) | Very strong | Mature | Rejected (contradicts lightweight control plane positioning) |

#### Consequences & Trade-offs
- **Positive**: Validates observability and interactive workflows early in Phase 2 via `sahasra top`; delivers a polished Swarm Grid and multi-cursor takeover UI in ~2 weeks in Phase 3 via the React ecosystem; keeps tray-mode memory footprint minimal.
- **Trade-offs & Mitigations**: Subtle CSS/WebGL discrepancies occasionally arise between macOS WKWebView and Linux WebKitGTK. Mitigated by standardizing viewport rendering on Canvas 2D and standard Flexbox/Grid without experimental browser APIs, verified continuously in Linux CI.

#### Revisit Trigger
- If decoding 16+ simultaneous high-FPS viewport streams causes noticeable frame drops in WKWebView Canvas that WebCodecs or tiered frame throttling cannot solve, evaluate moving the high-frequency video grid layer to a native Metal/WGPU child surface inside Tauri or re-evaluating a mature GPUI.

---

### ADR-006: Persistence, Credentials, and Disk Efficiency (SQLite WAL + `sqlx` + `keyring` + AEAD + CoW)

- **Status**: Accepted  
- **Phase**: Phase 1 (SQLite WAL + Keychain + base CoW), Phase 4 (Task Checkpoints), Phase 6 (Encrypted migration snapshots)  
- **Scope**: `sahasra-vault`, `sahasra-runtime`

#### Context
Running locally, Sahasra confronts three concurrent storage challenges:
1. **Concurrent State Management**: During parallel Swarm execution, Hand state transitions, DAG node checkpoints, network audit logs, and UI queries interleave heavily. Flat JSON files risk race corruption, while an external database (PostgreSQL) violates the zero-ops local-first principle.
2. **Sensitive Credential Security**: Enclaves hold proxy credentials, auth Cookies, `localStorage` snapshots, and future multi-window sync template variables (`{{totp}}`, etc.). Writing these to disk in plaintext creates severe local credential-leak exposure.
3. **Browser Profile Disk Explosion**: A single authenticated Chromium Profile directory easily reaches 200MB–800MB. If a 10-way concurrent Swarm forks ephemeral isolated clones from a base Enclave via naive byte-by-byte copying, it stalls for seconds and burns gigabytes of SSD write endurance.

#### Decision
1. **Metadata, Checkpoints, and Audit Store: SQLite WAL + `sqlx` (`MIT OR Apache-2.0` `[Verified]`)**:
   - Store unified state at `~/.sahasra/state.db`, unconditionally configuring `PRAGMA journal_mode = WAL;`, `PRAGMA synchronous = NORMAL;`, `PRAGMA foreign_keys = ON;`, and `PRAGMA busy_timeout = 5000;` on initialization.
   - Use `sqlx`'s built-in migrations (`sqlx::migrate!`) and separate read/write pools (a single serialized writer channel plus a concurrent reader pool) to eliminate `SQLITE_BUSY` contention.
   - Keep declarative, human-editable configs (`~/.sahasra/enclaves/<name>/enclave.toml`, `~/.sahasra/swarms/<name>.toml`) as **TOML text files** for Git versioning and manual editing; persist dynamic runtime state, checkpoints, and audit events in SQLite.
2. **Credentials and Encryption at Rest: `keyring` + `chacha20poly1305` + `zeroize`**:
   - Delegate the Sahasra Master Key (KEK) and sensitive proxy secrets to **macOS Keychain / Linux Secret Service** via the `keyring` crate (`MIT OR Apache-2.0` `[Verified]`).
   - Encrypt cross-engine migration snapshots (Cookies / `localStorage`) and export backups with **ChaCha20-Poly1305 (AEAD)**, binding `enclave_id` into Associated Authenticated Data (AAD) to prevent cross-Enclave replay. On headless Linux systems without Secret Service, support fallback via the `SAHASRA_MASTER_KEY` environment variable or Argon2id passphrase derivation (with explicit security warnings).
3. **Instantaneous Profile Forking: Tiered Filesystem CoW (Copy-on-Write)**:
   - Wrap `clone_profile_dir(src, dst)` using **`clonetree` (`MIT`) + `reflink-copy` (`MIT OR Apache-2.0`)** `[Verified]`:
     - **macOS (APFS)**: Uses `clonefile(2)` for a single atomic directory-level CoW clone (duplicating metadata pointers in milliseconds with zero initial extra disk blocks), skipping browser lock files (`SingletonLock`, `SingletonCookie`, `SingletonSocket`) and volatile cache directories (`Cache/`, `Code Cache/`).
     - **Linux (Btrfs / XFS / bcachefs)**: Invokes per-file `FICLONE` ioctl for block-level sharing.
     - **Non-CoW Filesystems (e.g., Linux ext4)**: Automatically degrades to a selective shallow copy excluding cache directories, surfacing an informational note in logs and `sahasra doctor`.

#### Alternatives Considered

| Dimension | Alternative | Reason Rejected |
| :--- | :--- | :--- |
| State Store | `rusqlite` (sync) / `redb` (KV) | `rusqlite` requires manual `spawn_blocking` bridging and lacks native async migrations and compile-time SQL verification; `redb` lacks relational querying and aggregation (high friction for audit filtering and DAG status joins) |
| Credential Store | Plaintext `enclave.toml` / custom password vault | Plaintext is an unacceptable security risk; a custom vault detached from OS Keychain adds master-password prompt friction on every launch |
| Profile Cloning | OverlayFS (Linux) | Requires `CAP_SYS_ADMIN` / root privileges or complex FUSE dependencies, unsuitable for out-of-the-box unprivileged desktop users |

#### Consequences & Trade-offs
- **Positive**: Zero external database operations; near-instant ephemeral Profile forking for high-concurrency Swarms on macOS without SSD wear; secrets and snapshots encrypted at rest following security best practices.
- **Trade-offs & Mitigations**: macOS Keychain may trigger system authorization prompts during headless SSH sessions or code-signature changes; `sahasra doctor` checks Keychain reachability, and CI / headless servers use the environment-variable key injection path. Additionally, a live running Chromium Profile cannot be hot-cloned safely (its internal SQLite/LevelDB files may be dirty); template Enclaves must be quiescent/hibernated or cloned via logical state export.

#### Revisit Trigger
- If single-machine audit logs exceed tens of millions of rows and bloat the main SQLite file, split audit records into monthly archived databases (`audit-YYYYMM.db`) to keep primary `state.db` compact and fast.

---

### ADR-007: Tiered Network Isolation and Realistic Fail-Closed Boundaries (L1 / L2 / L3)

- **Status**: Accepted  
- **Phase**: Phase 1 (Enclave network config schema reserved), Phase 6 (Full Enclave Proxy and OS isolation shipped)  
- **Scope**: `sahasra-net`, `sahasra-runtime`, `sahasra-core`

#### Context
An early design assumed that pairing a local `127.0.0.1` loopback proxy with environment variables (`HTTP_PROXY` / `HTTPS_PROXY` / `ALL_PROXY`) and Chromium's `--proxy-server` flag was sufficient to guarantee "100% Fail-Closed no-direct-egress for every Hand—including CLI subprocesses, UDP/QUIC, DNS, and binaries that ignore proxy variables."  
That assumption is a classic security architecture fallacy:
- **Application-layer proxies cannot compel non-compliant child processes**: Custom CLI tools that ignore `HTTP_PROXY`, direct UDP/QUIC streams (WebRTC / HTTP/3), or native DNS lookups calling the system resolver directly can all bypass an application-layer proxy and egress directly.
- **Kernel interception costs differ starkly between macOS and Linux**: Linux supports genuine kernel-level Fail-Closed via unprivileged or lightly privileged **Network Namespaces + `veth` + `nftables`**. On **macOS**, transparent traffic hijacking and hard blocking require building, notarizing, and distributing an Apple-entitlement-approved **System Extension (Network Extension / `NETransparentProxyProvider`)** requiring manual user authorization—an extreme signing and distribution barrier for a solo or early-stage open-source project.
- **Product Positioning Baseline**: Sahasra must not position itself around "evading platform risk controls / anti-ban / deep device spoofing." Instead, it honestly positions itself around **enterprise/workspace network policy and traffic auditing, preventing accidental direct egress and unauthorized data exfiltration, and unifying proxy egress across browser and terminal Agents**.

#### Decision
Implement an **honest, transparent three-tier isolation model (Isolation Levels L1 / L2 / L3)** in `sahasra-net`, explicitly surfacing each Enclave's actual enforcement guarantee in config and UI:

| Isolation Level | Target Platforms | Technical Implementation | Real Guarantee Scope (Honest Contract) | Known Limitations (Explicitly Disclosed) |
| :--- | :--- | :--- | :--- | :--- |
| **L1: Application-Layer Loopback Proxy & Unified Env Injection (Default, out-of-the-box cross-platform)** | macOS / Linux / Windows | `sahasra-net` (`hyper 1.x` + `tokio-socks`) assigns each Enclave a dedicated loopback proxy endpoint; injects `--proxy-server` into Browser Hands and `HTTP(S)_PROXY`, `ALL_PROXY`, `NO_PROXY` into CLI Hands (`sahasra exec` / `sahasra env`); blocks immediately on upstream disconnect (application-layer Fail-Closed) | Covers proxy-aware browser HTTP/HTTPS/WS traffic and mainstream CLI tools (`curl`, `git`, `node`, `python`, `gh`, etc.); unifies browser and terminal proxy egress and prevents routine misconfiguration leaks | **Not kernel-level Fail-Closed**: cannot guarantee interception of hostile or hardcoded direct sockets, raw UDP, or third-party binaries that ignore proxy environment variables |
| **L2: Protocol Leak Prevention, Pre-flight Auditing & Auth-Safe Caching (Layered by default on all platforms)** | macOS / Linux / Windows | Performs remote DNS via `hickory-resolver` and proxy tunneling (SOCKS5h / HTTP CONNECT); disables non-proxied WebRTC UDP via browser policy; runs egress IP/ASN/GeoIP pre-flight checks before launching a Hand; logs domain-level metadata audits and enforces allow/deny lists; enables read-only public CDN caching for non-strict Enclaves (bypassed when `strict_isolation = true`) | Substantially reduces protocol-level DNS / WebRTC leaks and misrouted egress risk; provides traceable workspace traffic auditing and enterprise domain access policies | Still operates at the application and proxy layers; cannot force native child processes that ignore proxy settings to route through the proxy |
| **L3: OS Kernel-Level / Container Hard Fail-Closed Isolation** | **L3-Linux** (first-class on Linux, Phase 6); **L3-Container** (optional for high-sensitivity workloads on macOS via OrbStack/Colima/Docker or Linux) | **L3-Linux**: Creates a dedicated Linux **Network Namespace** for `strict_isolation = true` Enclaves with `nftables` egress rules permitting only traffic to the `sahasra-net` proxy ingress (default `drop` on all direct TCP/UDP/port 53).<br>**L3-Container**: Schedules high-sensitivity Hands inside lightweight containers or microVMs with direct external networking disabled (`--network=none` + mounted UDS proxy bridge only) | **True kernel / boundary-level Fail-Closed**: no browser or CLI child process inside the Enclave (including bypass attempts like `curl --noproxy '*'`) can establish direct external connections, eliminating direct egress and DNS leaks completely | Linux requires kernel `userns`/`slirp4netns` or a scoped `CAP_NET_ADMIN` helper; **native macOS does not ship a Network Extension L3 mode** (high-sensitivity strict enforcement uses `L3-Container`, carrying slightly higher startup overhead and supporting observation/takeover via Screencast only) |

Additional constraints:
- **Public Asset Cache Security Boundary**: `sahasra-net`'s static public CDN cache (restricted strictly to responses with `Cache-Control: public, immutable` and no `Authorization`/`Cookie` request headers) is enabled **only for non-strict Enclaves by default**. Setting `strict_isolation = true` forces full cache bypass to eliminate cross-Enclave side-channel correlation.
- **Zero GPL Proxy Core Contamination**: Never embed GPLv3 proxy cores such as Clash or Mihomo; build the minimal necessary proxy multiplexer strictly with `hyper 1.x` + `rustls` + `tokio-socks` + `hickory-resolver` (supporting upstream HTTP/HTTPS/SOCKS5 forwarding and health pre-flight checks).

#### Alternatives Considered

| Option | Assessment | Verdict |
| :--- | :--- | :--- |
| **A. Honest L1/L2/L3 tiered model (Primary)** | Unblocks zero-friction cross-platform delivery (L1+L2), provides genuine kernel Fail-Closed on Linux (`L3-Linux`), and offers an honest macOS alternative (`L3-Container`) without getting trapped in Network Extension signing | **Adopted** |
| **B. Claim "pure loopback + env vars = 100% Fail-Closed"** | Trivially bypassed; once exposed by security researchers, it would permanently damage product credibility | Rejected |
| **C. Build a macOS Network Extension (`NETransparentProxyProvider`) for MVP** | Requires paid Apple Developer special entitlement approval, cannot be distributed via standard open-source Homebrew/Cargo channels, and carries severe system-level debugging risk | Rejected (re-evaluate only if future Team/Enterprise customers explicitly demand it) |
| **D. Embed a third-party Clash / Sing-box core** | Strong copyleft (GPLv3) license risk and bloated scope mismatched to Sahasra's clean upstream proxy multiplexing and auditing needs | Rejected |

#### Consequences & Trade-offs
- **Positive**: Phases 1–5 stay unblocked by kernel networking complexity so the MVP focuses on core Swarm + MCP + Control Deck value; Phase 6 still delivers audit-grade Fail-Closed isolation on Linux servers and enterprise setups.
- **Trade-offs & Mitigations**: When `strict_isolation = true` and `isolation_level = "l3"` are requested on native macOS, Sahasra must never silently downgrade to L1/L2; it must **fail loudly and direct the user either to `L3-Container` mode or to explicitly confirm `allow_l2_fallback = true`** (upholding the Fail-Closed honesty principle).

#### Revisit Trigger
- If paying enterprise customers establish a concrete procurement requirement for non-containerized native macOS L3 enforcement and the company holds Apple Developer Enterprise / notarized System Extension distribution credentials.

---

### ADR-008: Open-Source and Open-Core License Governance Strategy

- **Status**: Accepted  
- **Phase**: Phase 1 (Lock licensing and structural boundaries at repo bootstrap)  
- **Scope**: Entire repository and future commercial extension boundaries

#### Context
Sahasra's commercialization roadmap follows an **Open-Core** model:
- **Community (Free & Open Source)**: Complete single-machine core runtime (Daemon, Chromium + pluggable Eco engine drivers, Swarm, MCP, CLI + Ratatui TUI, core `Sahasra Desk`, and local Enclaves).
- **Pro (Individual One-Time Purchase, $49–99 range to be validated)**: Advanced desktop productivity features (such as enhanced multi-cursor semantic sync workflows, advanced templates and visual orchestrators, and cross-machine encrypted config sync).
- **Team / Cloud (Subscription / Usage-Based)**: Team Enclave policy governance and RBAC, centralized audit logs and compliance exports, SSO, and managed distributed cloud Swarm clusters.

If licensing, contributor rights, and commercial code boundaries are left vague during initial repository setup, the project risks either core dependency contamination by AGPL/GPL or commingling open-source and proprietary code inside the same crate, blocking lawful commercial packaging later.

#### Decision
1. **License the Core Open-Source Repository under `Apache-2.0` (or Dual `MIT OR Apache-2.0`)**:
   - Adopt **`Apache-2.0`** for the primary repository (including explicit patent grants for maximum enterprise legal comfort, matching `rmcp`, `vercel-labs/agent-browser`, and the Tauri ecosystem). Foundational general-purpose libraries (`sahasra-core`, `sahasra-proto`) published independently to `crates.io` may follow the Rust ecosystem convention `MIT OR Apache-2.0`.
2. **Physical Separation of Code Boundaries (Clean Open-Core Boundary)**:
   - Expose extension points in the open-source repo strictly through **Traits / Hooks / protocol boundaries** (e.g., `AuthProvider`, `AuditSink`, `SyncBackend`, `ClusterScheduler`), never mixing proprietary closed-source files into the public repository.
   - House future Pro / Team / Cloud proprietary features in a **separate private repository (e.g., `sahasra-ee`)** that depends on the open-source core crates as libraries, keeping the Community Edition completely self-contained and buildable (Zero-crippled Community Edition).
3. **External Engine and Dependency Red Lines**:
   - Enforce a permissive license allowlist across the Rust dependency tree via `cargo-deny` (Section 3.3).
   - Restrict Lightpanda (`AGPL-3.0-only`) and Camoufox (`MPL-2.0`) strictly to out-of-process BYOB standard-protocol drivers—never in the dependency tree and never bundled in releases.
   - Managed Cloud deployments offering lightweight engines **default to Apache-2.0 / MIT engines (Obscura / Moli / self-built Chromium)**; hosting Lightpanda requires an explicit upstream commercial license agreement.
4. **Contributor Governance**:
   - Start with lightweight **DCO (Developer Certificate of Origin, `Signed-off-by`)**; if substantial external core contributions later intersect with dual-licensing commercial needs, evaluate introducing a standard Apache-style CLA transparently documented in `CONTRIBUTING.md`.

#### Alternatives Considered

| Option | Community Adoption | Commercial Flexibility | Maintenance Friction | Verdict |
| :--- | :--- | :--- | :--- | :--- |
| **A. Core `Apache-2.0` + private `sahasra-ee` extensions (Primary)** | **High** (zero friction with enterprise and big-tech legal review) | **High** (clean, unambiguous Open-Core separation) | Low | **Adopted** |
| **B. Core `AGPL-3.0` + commercial dual licensing** | Medium-low (enterprise legal teams routinely ban AGPL tools outright) | High (but tightly dependent on a CLA and deters ecosystem integration) | Medium-high | Rejected (as Agent infrastructure, early priority is becoming a developer standard with minimal adoption friction) |
| **C. Core `BUSL-1.1` / `ELv2` (Source-Available)** | Low (not OSI-approved open source; sensitive community perception) | Medium-high | Medium | Rejected |

#### Consequences & Trade-offs
- **Positive**: Maximizes developer and enterprise legal trust, removing friction for community adoption and ecosystem integrations; eliminates patent and copyleft legal landmines upfront.
- **Trade-offs & Mitigations**: Permissive licensing allows cloud providers to self-host the open-source core; defend long-term value through **best-in-class desktop human-agent collaboration UX, enterprise policy governance, team collaboration sync, managed cloud scheduling, and brand ecosystem** rather than crippling the single-machine edition via restrictive licensing.

#### Revisit Trigger
- If external community contributions exceed 30% of commits post-launch and commercial boundaries inside core modules blur, revisit CLA policy and the granularity of `sahasra-ee` extension traits.

---

## 5. Engineering Quality, Dependency Governance, and Developer Toolchain

### 5.1 Workspace `Cargo.toml` Conventions and Unified Lints

From initial repository setup in Phase 1, all workspace crates share a single Edition, MSRV, dependency set, and strict static analysis policy:

```toml
[workspace]
resolver = "3" # Rust 2024 default MSRV-aware resolver
members = [
    "crates/sahasra-core",
    "crates/sahasra-proto",
    "crates/sahasra-vault",
    "crates/sahasra-net",
    "crates/sahasra-runtime",
    "crates/sahasra-swarm",
    "crates/sahasrad",
    "crates/sahasra-cli",
    "apps/sahasra-desk/src-tauri",
]

[workspace.package]
edition = "2024"
rust-version = "1.94.1"
license = "Apache-2.0"
repository = "https://github.com/EazyLee30/sahasra"

[workspace.lints.rust]
unsafe_code = "deny" # Only permitted in rare OS low-level wrappers (e.g., platform FFI/CoW fallbacks) with scoped #[allow] and mandatory // SAFETY: comments
missing_debug_implementations = "warn"
unreachable_pub = "warn"

[workspace.lints.clippy]
all = { level = "warn", priority = -1 }
pedantic = { level = "warn", priority = -1 }
unwrap_used = "deny"      # Disallow bare unwrap() in production code; permitted in test modules via #[cfg(test)]
expect_used = "deny"      # Enforce explicit error handling and context propagation
dbg_macro = "deny"
todo = "warn"
# Silence overly noisy pedantic rules
module_name_repetitions = "allow"
missing_errors_doc = "allow"
missing_panics_doc = "allow"
```

### 5.2 MSRV (Minimum Supported Rust Version) Policy

- **Initial Baseline**: Pinned to **`1.94.1`** (matching the verified local toolchain, natively enabling Rust 2024 Edition and Resolver v3).
- **Upgrade Cadence**: Follow an **"advance only when needed, strictly on minor releases"** policy—never break MSRV in a patch release. GitHub Actions CI runs a dedicated `MSRV` matrix job executing `cargo check --workspace`.
- **Lockfile Policy**: Because the repository produces runnable binaries (`sahasrad`, `sahasra-cli`, `sahasra-desk`), **`Cargo.lock` is committed** to guarantee 100% reproducible builds across developer machines and CI.

### 5.3 Testing, Auditing, and CI Quality Gates

| Tool | License | Role & Configuration Policy |
| :--- | :--- | :--- |
| **`cargo-nextest`** | `MIT OR Apache-2.0` `[Verified]` | Replaces default `cargo test`: isolates every test in its own process (preventing browser subprocess or global environment pollution), speeds up parallel runs, and supports `retries = 2` (scoped strictly to end-to-end browser integration profiles) plus JUnit XML reporting. |
| **`cargo-deny`** | `MIT OR Apache-2.0` `[Verified]` | Mandatory CI gate running `cargo deny check advisories licenses bans sources`, blocking copyleft licenses, known CVEs, unreviewed git dependencies, and duplicate heavy crates. |
| **`cargo clippy --workspace --all-targets -- -D warnings`** | Official Rust | Zero-warning quality gate. |
| **`insta`** | `Apache-2.0` `[Verified]` | Snapshot regression testing for `sahasra-proto`'s compressed AXTree output, Delta Diff payloads, and MCP Tool Schemas, preventing silent regressions in token compression efficiency. |
| **`wiremock`** | `MIT OR Apache-2.0` `[Verified]` | Deterministic offline unit tests (zero internet dependency) for `sahasra-net` proxy routing, failure fallbacks, asset caching policies, and pre-flight retries. |

### 5.4 Structured Logging and Privacy-Safe Observability (`tracing`)

- **Unified Logging Stack**: The entire workspace standardizes on `tracing` + `tracing-subscriber` + `tracing-appender` (daily rolling files under `~/.sahasra/logs/sahasrad.log`; both CLI and Daemon support `--log-format pretty|json`).
- **Core Correlation Fields (Span Context)**: Every async task and critical operation attaches structured fields—`enclave_id`, `hand_id`, `swarm_id`, `step_id`, `engine`, `interaction_mode`, and `request_id`—allowing full end-to-end correlation of concurrent Swarm issues by Hand or task trace.
- **Mandatory Redaction Boundary (Redaction Guard)**:
  - All fields containing proxy auth URIs, Cookie values, `Authorization` headers, TOTP secrets, or `localStorage` payloads must be wrapped in a custom `SecretString` newtype whose `Debug` and `Display` implementations unconditionally emit `"[REDACTED]"`, **eliminating accidental secret leaks into logs or error stacks via the type system**.

### 5.5 Cross-Stack Shared Schema Strategy (Single Source of Truth)

To eliminate manual synchronization drift across the Rust daemon, React desktop UI, TOML configuration files, and MCP tool definitions, **Rust structs and enums in `sahasra-core` serve as the single source of truth**:

```mermaid
flowchart LR
    CoreTypes["sahasra-core\nRust Domain Models & DTOs"]
    CoreTypes -- "ts-rs (MIT)" --> DeskTS["apps/sahasra-desk/src/gen/\nTypeScript Binding Types"]
    CoreTypes -- "schemars (MIT)" --> JsonSchema["schemas/\nenclave.schema.json & tasks.schema.json"]
    CoreTypes -- "schemars + rmcp" --> McpSchema["MCP Tools Input/Output\nRuntime Dynamic JSON Schema"]
    CoreTypes -- "utoipa (on demand, Phase 3+)" --> OpenAPI["REST Control Plane\nOpenAPI 3.1 Specification"]
```

- **Zero Desktop Type Drift**: CI executes `cargo test -p sahasra-core export_bindings && git diff --exit-code apps/sahasra-desk/src/gen`, blocking any PR that modifies Rust DTOs without regenerating TypeScript bindings.
- **Editor IntelliSense for Config Files**: `schemars` automatically generates JSON Schemas for `enclave.toml` and `swarms/*.toml`, enabling live autocompletion and static validation in VS Code and Zed (Even Better TOML).

---

### 5.6 Pending Technical Selection POC Checklist (Pending Tech POC Gates)

To ensure architecture documents never mistake unverified technical assumptions for committed guarantees, the following critical validations are tracked as **Tech POC Gates (`POC-01`–`POC-06`)**, mapped one-to-one against the formal release Benchmark Gates (`BG-01`–`BG-07`) in [04 — Complete Project Plan and Roadmap](04-project-plan-and-roadmap.md):

| POC ID | Target Phase | Linked Release Gate (see Doc `04`) | Item to Validate (`[Pending POC]`) | Quantitative Acceptance Threshold (Illustrative Gate) | Fallback Contingency Plan |
| :--- | :--- | :--- | :--- | :--- | :--- |
| **POC-01** | Phase 1 (Week 1) | `BG-01` | Custom thin `CdpDriver` core ~20 CDP methods + AXTree compression stability | ≥ 95% success rate on core actions across 10 representative static/SPA sites (including Shadow DOM, forms, and redirects), with local round-trip step latency < 80ms | Temporarily enable `AgentBrowserCompatDriver` to protect delivery while closing thin-CDP edge cases |
| **POC-02** | Phase 1–2 / Phase 5 | `BG-02` / `BG-03` | Reliability of macOS APFS `clonetree` (`clonefile`) and Linux `FICLONE` Profile forking | Cloning a ~300MB Chromium template Profile completes in < 200ms (APFS), launching clones with zero lock contention and zero Cookie corruption | Switch to cloning a minimal stripped state directory (copying only critical state files rather than the full Profile) |
| **POC-03** | Phase 2 | `BG-04` | Actual compression ratio of the Token Compression Engine (Short Handles `@h3:e14` + `--diff` Delta Diff snapshots) | Quantify and transparently report actual token reduction across raw HTML vs. full AXTree vs. incremental Delta Diff on the benchmark suite (never blindly claiming 80%–90%) | Iterate pruning heuristics (interactive-node prioritization, repeated list collapsing, viewport clipping) |
| **POC-04** | Phase 3 | `BG-05` | Tauri v2 Swarm Grid concurrent CDP Screencast performance (6–12 thumbnails + 1 focused Takeover) | `sahasra-desk` stays under 150MB RAM and 15% CPU while displaying 6 streams at 3 FPS; focused Takeover end-to-end input feedback latency < 100ms | Drop unfocused cards to periodic static frame grabs (1 FPS) and stream live Screencast only on the focused card |
| **POC-05** | Phase 5 | `BG-01` / `BG-02` / `BG-06` | **Head-to-head Eco Engine benchmark** (`Obscura` vs. `Moli` vs. external `Lightpanda` vs. `Chromium`) | Measure cold-start latency (P50/P95), resident RSS, SPA rendering pass rate, and CDP completeness across 20 real-world sites to pick the default Eco Engine | If Eco engines show high failure rates on complex sites, auto-route those domains to `Full (Chromium)` by default and refine `EngineMigration` escalation rules |
| **POC-06** | Phase 6 | `BG-07` | Non-root / lightly privileged Fail-Closed interception for Linux `L3-Linux` (Network Namespace + `nftables`) | Verify that `curl --noproxy '*'` and raw UDP/DNS queries inside an Enclave are 100% blocked while the proxy path stays operational | Explicitly guide users on restricted Linux hosts or macOS to switch to the `L3-Container` isolation mode |
