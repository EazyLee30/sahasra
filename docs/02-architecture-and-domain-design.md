# Sahasra System Architecture and Domain Design

> **SAHASRA — The Agent Runtime for the Web. One mind. A thousand hands. Local-first. Multi-engine. Agent-agnostic.**

| Document Attribute | Details |
| :--- | :--- |
| **Document ID** | `DOC-02` |
| **Parent Document** | [01-project-charter-and-positioning.md](./01-project-charter-and-positioning.md) |
| **Core Daemon** | `sahasrad` (Runtime Supervisor / Control Plane) |
| **Workspace Layout** | 8 Rust Crates (Rust 2024 Edition) + 1 Tauri v2 Desktop App (`apps/sahasra-desk`, Sahasra Desk) |
| **Core Design Principles** | Local-first, strict separation of contracts and I/O, pluggable engines and protocols, honest isolation boundaries, Human-in-the-Loop first |
| **Document Status** | Canonical Architecture v1.0 |

---

## 1. Core Domain Model

Sahasra unifies browser execution, terminal subprocesses, network isolation, concurrent orchestration, and human takeover into a single local control plane through five orthogonal, cleanly bounded domain entities.

```mermaid
flowchart TD
    DAEMON["sahasrad: Runtime Supervisor & Control Plane"]
    ENCLAVE["Enclave: Persistent Isolated Workspace"]
    HAND_B["BrowserHand: Web Execution Unit"]
    HAND_C["CliHand: Process & Shell Execution Unit"]
    HAND_X["Future Hands: ApiHand / McpHand / DesktopHand"]
    EYE["The Eye: Lightweight Telemetry & Screencast Bus"]
    SWARM["Swarm & Sync: Concurrency Pool, DAG & Multi-Cursor"]
    VAULT["Vault: SQLite WAL, Keychain & Encrypted Checkpoints"]
    NET["Net Enclave: L1 / L2 / L3 Proxy & Policy Engine"]

    DAEMON -->|"supervises 1..N"| ENCLAVE
    DAEMON -->|"orchestrates"| SWARM
    DAEMON -->|"persists state"| VAULT
    ENCLAVE -->|"binds network policy"| NET
    ENCLAVE -->|"hosts 0..M"| HAND_B
    ENCLAVE -->|"hosts 0..M"| HAND_C
    ENCLAVE -.->|"reserved extension"| HAND_X
    HAND_B -->|"emits stream"| EYE
    HAND_C -->|"emits logs & status"| EYE
    SWARM -->|"schedules & coordinates"| HAND_B
    SWARM -->|"schedules & coordinates"| HAND_C
    SWARM -->|"subscribes"| EYE
```

### 1.1 Definitions and Invariants of the Five Domain Entities

| Domain Entity | Canonical Role | Core Responsibilities & Components | Key Architectural Invariants |
| :--- | :--- | :--- | :--- |
| **`sahasrad`** | **Runtime Supervisor / Control Plane** (strictly never referred to as a Hypervisor) | Single asynchronous Rust daemon per host; manages the Enclave registry, Hand process supervision, global RAM budget scheduling, proxy multiplexing, checkpoint persistence, and multi-protocol entrypoints (UDS, Axum HTTP/WS, `rmcp` MCP Server). | **Single Writer** for all state mutations; clients (CLI / Desktop / MCP) must never bypass the daemon to write directly to the database or spawn browser processes. |
| **`Enclave`** | **Persistent Isolated Workspace** | Minimal container carrying an independent identity and boundary: on-disk Profile directory (Cookies / Storage / Preferences), immutable workspace configuration (Locale / Timezone), bound network policy (Proxy Profile + L1/L2/L3 isolation level + domain audit rules), Vault secret slots, permission policy (`autonomous` / `supervised` / `human_only`), and safety locks (`allow_multi_cursor`, `strict_isolation`). | `BrowserHand` and `CliHand` instances within the same `Enclave` share a consistent network egress policy, environment variables, and working directory; `human_only` Enclaves are completely invisible to MCP and external Agents. |
| **`Hand`** | **Polymorphic Execution Unit** | Actual worker process/session executing within an `Enclave` context. Implements a unified lifecycle state machine: `Created -> Starting -> Active -> Paused/Takeover -> Sleeping -> Migrating -> Stopped/Failed`. | **Polymorphic extension design**: `BrowserHand` and `CliHand` are first-class citizens; domain traits reserve extension slots for `ApiHand` (structured HTTP/GraphQL), `McpHand` (external MCP proxy), and `DesktopHand` (controlled desktop UI). |
| **`The Eye`** | **Lightweight Real-Time Telemetry Plane** | Observation and event-streaming interface attached to every active Hand: emits compact AXTree/DOM Delta Diffs, normalized virtual cursor coordinates with active Intent Badges, network audit and proxy health events, and on-demand visual viewport streams (CDP Screencast). | **On-demand overhead principle**: zero video frame encoding overhead in `headless` mode; visual frame streams are dynamically subscribed to only upon entering `observe` or `takeover` mode. |
| **`Swarm & Sync`** | **Concurrency Orchestration & Multi-Cursor Coordination Layer** | Provides three high-level coordination primitives: `/swarm` (scatter-gather concurrency constrained by RAM budgets and Semaphores), `/orchestrate` (hybrid Browser + CLI + human approval DAG built on `petgraph`), and `/sync` (Agent Multi-Cursor visualization and Human Multi-Cursor semantic multi-window broadcasting). | The orchestration layer never manipulates low-level processes or protocol details directly; it schedules Hands exclusively through the `Runtime` and `Policy` boundaries. Any policy hit (such as a `supervised` rule or `allow_multi_cursor = false`) can forcibly halt execution. |

### 1.2 Three-Tier Enclave Permission Policy Model

To ensure that humans always remain the ultimate arbiter, every `Enclave` must explicitly declare its automation boundary in `policy.mode`:

1. **`autonomous`**: Permits authorized Agents to freely create and operate Hands within the Enclave, while still remaining bound by RAM budgets, network allow/deny lists, and timeout limits.
2. **`supervised` (Recommended Default)**: Agents may perform normal browsing, reading, and routine form actions; once an operation matches `pause_on_urls` (e.g., billing/payment pages, production consoles, permission settings) or `pause_on_actions` (e.g., sensitive form submissions, deletion confirmations), `sahasrad` immediately suspends the command and surfaces an approval or `takeover` prompt in Sahasra Desk / Control Deck or `sahasra top`.
3. **`human_only`**: Explicitly restricted to human operators via the desktop app or direct local invocation; **completely invisible by default to the `rmcp` MCP Server, external Agent APIs, and multi-cursor broadcasting**, preventing accidental invocation against high-sensitivity personal or production accounts.

---

## 2. Orthogonal Two-Dimensional Execution Model (Engine Mode × Interaction Mode)

Earlier designs coupled "lightweight engine / headless" and "heavy engine / headed" into a single "Dual-Gear" model, failing to cover critical real-world engineering combinations (such as headless background batch processing requiring full Chromium compatibility, or live monitoring of lightweight engine scanning status). Sahasra refactors the execution model into a strictly orthogonal **two-dimensional model**:

- **Dimension 1: Engine Mode** — determines the execution kernel's compatibility, memory footprint, and capability set.
  - `eco`: Lightweight headless engine family (pluggable: `obscura` / `moli` / `lightpanda`), targeting high-concurrency collection, structured extraction, and lightweight interaction.
  - `full`: Full browser engine (mandatory: `chromium`; optional in later phases: `camoufox`), targeting complex SPAs, Canvas/WebGL, authentication flows, complex forms, and visual human takeover.
- **Dimension 2: Interaction Mode** — determines the observation/control relationship between human operators and the Hand.
  - `headless`: Autonomous execution with no visual stream, monitored solely via `The Eye` structured snapshots, Delta Diffs, and logs.
  - `observe`: Read-only live monitoring; the Control Deck subscribes to viewport streams and virtual cursor trajectories so humans can watch without preempting Agent write authority.
  - `takeover`: Human takeover mode; freezes the associated Agent's write queue (returning `PausedForTakeover`), forwards human keyboard and mouse input directly to the target browser, and upon the human clicking `resume`, releases the write lock and pushes the latest post-takeover incremental snapshot to the Agent.

### 2.1 Orthogonal Execution Matrix

| Engine Mode \ Interaction Mode | `headless` (Autonomous Headless) | `observe` (Live Read-Only Observation) | `takeover` (Human Takeover) |
| :--- | :--- | :--- | :--- |
| **`eco`**<br>(`obscura` / `moli` / `lightpanda`) | **Primary Arena for High-Density Batch Work**: Low-memory, high-concurrency scanning, information extraction, and structured retrieval; zero rendering overhead. | **Structured Observation State**: Zero video-stream overhead; displays current URL, AXTree summary, virtual intent cursor, and network event stream in the Swarm Grid. | **No Native Pixel Takeover**: Triggering `takeover` executes **Engine Migration (`eco -> full`)** automatically or upon confirmation according to `migration_policy`, escalating to Chromium before entering visual takeover. |
| **`full`**<br>(`chromium` mandatory, `camoufox` optional later) | **High-Compatibility Background Batch Processing**: Complex SPAs / login flows / E2E regression testing; full engine capabilities with zero Screencast overhead. | **Live Visual Monitoring State**: Dynamically enables CDP Screencast to view the rendered viewport and colored Agent virtual cursors in real time within the Control Deck. | **Primary Arena for In-Place Zero-Restart Takeover**: Attaches input passthrough (CDP Input Dispatch) within the same process; humans directly resolve CAPTCHAs, MFA, or complex approvals, then `resume` in place. |

### 2.2 Three State Transition Mechanisms and Lifecycle Flows

Sahasra strictly distinguishes three state transitions that differ fundamentally in engineering complexity and data fidelity, never conflating them:

```mermaid
flowchart LR
    FULL_HL["full + headless (Chromium)"]
    FULL_OB["full + observe (CDP Screencast)"]
    FULL_TK["full + takeover (Input Dispatch)"]
    ECO_HL["eco + headless (Obscura / Moli / Lightpanda)"]
    SLEEP["Sleeping (Disk Profile + Encrypted Checkpoint)"]

    FULL_HL <-->|"1. Zero-restart Takeover"| FULL_OB
    FULL_OB <-->|"1. Zero-restart Takeover"| FULL_TK
    FULL_HL <-->|"1. Zero-restart Takeover"| FULL_TK
    ECO_HL <-->|"2. Engine Migration (Best-effort)"| FULL_HL
    ECO_HL -->|"2. Escalate & Takeover"| FULL_TK
    FULL_HL <-->|"3. Session Resume (Hibernate / Wake)"| SLEEP
    ECO_HL <-->|"3. Session Resume (Hibernate / Wake)"| SLEEP
```

1. **Zero-restart Takeover (In-Engine Zero-Restart Takeover)**
   - **Applicable paths**: `full × headless` ↔ `full × observe` ↔ `full × takeover`.
   - **Execution mechanism**: Keeps the existing Chromium process and tab alive; entering `observe` invokes CDP `Page.startScreencast` to stream binary frames to `sahasra-desk`; entering `takeover` acquires an exclusive interaction lock for that Hand within `sahasrad` (blocking Agent write operations while permitting read-only state queries) and maps desktop mouse/keyboard/wheel events to CDP `Input.dispatchMouseEvent` / `Input.dispatchKeyEvent`. Once the human runs `sahasra resume <hand>`, the lock is released, Screencast is stopped (if returning to `headless`), and waiting Agents receive a `resumed` event along with the latest page Delta Diff.
   - **State fidelity**: **100% lossless in-process** (in-memory JS heap, React/Vue state, uncommitted inputs, and WebSocket connections are all preserved).

2. **Engine Migration (Best-Effort Cross-Engine Migration)**
   - **Applicable paths**: `eco` → `full` (when hitting complex frontend compatibility issues, Canvas/WebGL, or triggering human visual takeover) or `full` → `eco` (downgrading after authentication for low-memory batch processing).
   - **Migration pipeline**: `Quiesce (pause write commands) -> Export Snapshot (URL + Cookies + localStorage) -> Spawn Target Engine -> Hydrate State -> Navigate & Ready Check -> Retire Source Engine`.
   - **Policy controllability**: Configurable via Enclave/task settings with `migration_policy = "allow_best_effort" | "require_full_from_start" | "forbid"`; every migration returns a structured `MigrationReport` to the caller transparently detailing migrated items alongside known degradation or loss risks.

3. **Session Resume (Hibernate Checkpoint Recovery)**
   - **Applicable paths**: `Active / Paused` ↔ `Sleeping` (triggered by idle timeout, RAM Governor pressure eviction, or daemon restart).
   - **Recovery pipeline**: Before hibernation, flushes the Enclave's on-disk Profile and writes an encrypted `CheckpointRecord` to `sahasra-vault` (containing the current URL stack, engine type, task/DAG node cursor, and state summary), then gracefully terminates the browser process to reclaim its primary memory footprint. Upon wakeup, mounts the original on-disk Enclave Profile directly, restarts the matching engine, and navigates back to the checkpoint context to continue execution.
   - **Honest resource disclosure**: Hibernation reclaims the bulk of the target browser process tree's RSS memory, while `sahasrad` control-plane metadata and SQLite WAL indices retain a minimal resident footprint; exact reclamation metrics are governed by empirical Phase 5 Benchmark Gate results rather than absolute `0MB` claims.

### 2.3 Data Fidelity Boundaries Across the Three Transitions

| State Data Type | Zero-restart Takeover (Same-Process `full`) | Engine Migration (Cross-Engine `eco <-> full`) | Session Resume (Same-Engine `full` After Hibernation) | Limitations & Engineering Mitigations |
| :--- | :--- | :--- | :--- | :--- |
| **Current URL / Query / Hash** | ✅ 100% preserved | ✅ Fully migrated | ✅ Fully restored | If a site redirects based on one-time state after navigation, revalidate via checkpoint callbacks. |
| **HTTP Cookies (incl. HttpOnly / SameSite)** | ✅ 100% preserved | ✅ Fully exported and injected via driver protocol | ✅ Persisted in on-disk Profile | Transferred via encrypted in-memory/temporary snapshots during cross-engine migration; never written to plaintext logs. |
| **`localStorage`** | ✅ 100% preserved | ✅ Best-effort migration for primary and accessible origins | ✅ Persisted in on-disk Profile | `localStorage` inside cross-origin isolated `iframe`s may be unenumerable due to Same-Origin Policy restrictions. |
| **`sessionStorage`** | ✅ 100% preserved | ⚠️ Best-effort for main frame only (optional by default) | ❌ Cleared on process exit per specification | Multi-step forms heavily reliant on `sessionStorage` should pin the `full` engine via `require_full_from_start`. |
| **`IndexedDB` / `Cache API` / `OPFS`** | ✅ 100% preserved | ❌ **No lossless cross-engine migration** | ✅ Preserved in same-engine persistent Profile | Underlying storage formats are heterogeneous across engines and can be very large; cross-engine runs rely on site cache reconstruction or starting directly in `full`. |
| **JS Runtime In-Memory State (component state / closures / timers)** | ✅ 100% preserved | ❌ **Cannot be migrated** (target engine rebuilds page) | ❌ Rehydrated by frontend after process recreation | `MigrationReport` explicitly sets `runtime_rehydrated = true`; calling Agents proceed using the latest snapshot. |
| **Active WebSocket / SSE Connections & Service Workers** | ✅ 100% preserved | ❌ **Disconnected and reconnected on target** | ❌ Re-established upon wakeup | Tasks sensitive to persistent connections can set `pin = true` to prevent RAM Governor hibernation or migration. |

---

## 3. Overall Layered System Architecture and Cargo Workspace Dependency Topology

### 3.1 Overall Layered Architecture

```mermaid
flowchart TD
    subgraph L1["Layer 1: External Agents & Human Operators"]
        CLAUDE["Claude Code / Codex / OpenClaw"]
        SCRIPTS["User Scripts & CI Pipelines"]
        HUMAN["Human Operator"]
    end

    subgraph L2["Layer 2: Interfaces & Control Deck"]
        CLI["sahasra-cli: CLI & ratatui TUI (sahasra top)"]
        DESK["apps/sahasra-desk: Tauri v2 + React Swarm Grid"]
        MCP["rmcp MCP Server (stdio / HTTP SSE)"]
        API["Axum Local API (UDS + HTTP / WebSocket)"]
    end

    subgraph L3["Layer 3: Control Plane & Orchestration"]
        DAEMON["sahasrad: Runtime Supervisor & Control Plane"]
        SWARM["sahasra-swarm: Semaphore Pool, petgraph DAG & Multi-Cursor"]
        RUNTIME["sahasra-runtime: Hand Lifecycle, CoW Clone & RAM Governor"]
    end

    subgraph L4["Layer 4: Protocol, Network & Persistence"]
        PROTO["sahasra-proto: BrowserDriver, AXTree Diff & Macros"]
        NET["sahasra-net: L1 Loopback, L2 Preflight/Audit & L3 OS Adapter"]
        VAULT["sahasra-vault: SQLite WAL (sqlx) & OS Keychain"]
    end

    subgraph L5["Layer 5: Pure Domain Core & Execution Targets"]
        CORE["sahasra-core: Domain Models, TOML Schemas & Policy (Zero IO)"]
        ENGINES["External Processes: Chromium / Obscura / Moli / Lightpanda / CLI"]
        OS["Host OS Primitives: APFS clonefile / Linux FICLONE / NetNS / Keychain"]
    end

    CLAUDE -->|"MCP / CLI"| MCP
    CLAUDE -->|"CLI"| CLI
    SCRIPTS -->|"CLI / HTTP"| API
    HUMAN -->|"TUI / Shell"| CLI
    HUMAN -->|"Swarm Grid / Takeover"| DESK

    CLI -->|"UDS / WS"| API
    DESK -->|"Tauri IPC over UDS / WS"| API
    MCP --> DAEMON
    API --> DAEMON

    DAEMON --> SWARM
    DAEMON --> RUNTIME
    DAEMON --> VAULT
    DAEMON --> NET

    SWARM --> RUNTIME
    SWARM --> PROTO
    SWARM --> VAULT
    RUNTIME --> PROTO
    RUNTIME --> NET
    RUNTIME --> VAULT

    PROTO --> CORE
    NET --> CORE
    VAULT --> CORE
    RUNTIME --> CORE
    SWARM --> CORE
    CLI --> CORE
    DESK --> CORE

    PROTO -->|"CDP / BiDi / Adapter"| ENGINES
    RUNTIME -->|"spawn & supervise"| ENGINES
    RUNTIME -->|"CoW & RSS metrics"| OS
    NET -->|"proxy & OS net rules"| OS
    VAULT -->|"secrets & WAL"| OS
```

### 3.2 Cargo Workspace Dependency Topology (Strict Directed Acyclic Graph)

```text
sahasra/
├── Cargo.toml
├── crates/
│   ├── sahasra-core/      # Pure domain models, TOML schemas, policy engine, unified error types (Zero IO)
│   ├── sahasra-proto/     # BrowserDriver trait (CDP / BiDi / external adapters), AXTree compression, Delta Diff, batch macros
│   ├── sahasra-net/       # Loopback proxy multiplexer, remote DNS / WebRTC policy, pre-flight audit, Auth-Safe cache, OS isolation adapters
│   ├── sahasra-vault/     # SQLite WAL + sqlx, OS Keychain, AEAD-encrypted session snapshots and checkpoint storage
│   ├── sahasra-runtime/   # Multi-engine process supervision, RAM Governor (sysinfo), CoW Profile cloning, auto-hibernation & migration
│   ├── sahasra-swarm/     # Semaphore concurrency pool, petgraph hybrid DAG orchestration, Agent/Human Multi-Cursor bus
│   ├── sahasrad/          # Unified control plane daemon (UDS + Axum HTTP/WS + rmcp MCP Server)
│   └── sahasra-cli/       # Single-binary CLI + ratatui terminal dashboard (sahasra top) + exec/env environment injection
└── apps/
    └── sahasra-desk/      # Tauri v2 + React menu bar & desktop control panel (Swarm Grid / Takeover / Network Audit)
```

```mermaid
flowchart TD
    CORE["sahasra-core (Zero IO)"]
    PROTO["sahasra-proto"]
    NET["sahasra-net"]
    VAULT["sahasra-vault"]
    RUNTIME["sahasra-runtime"]
    SWARM["sahasra-swarm"]
    DAEMON["sahasrad"]
    CLI["sahasra-cli"]
    DESK["apps/sahasra-desk"]

    PROTO --> CORE
    NET --> CORE
    VAULT --> CORE

    RUNTIME --> CORE
    RUNTIME --> PROTO
    RUNTIME --> NET
    RUNTIME --> VAULT

    SWARM --> CORE
    SWARM --> RUNTIME
    SWARM --> PROTO
    SWARM --> VAULT

    DAEMON --> CORE
    DAEMON --> PROTO
    DAEMON --> NET
    DAEMON --> VAULT
    DAEMON --> RUNTIME
    DAEMON --> SWARM

    CLI --> CORE
    DESK --> CORE
```

### 3.3 Responsibilities and Architectural Red Lines (8 Crates + 1 App)

| Component | Core Responsibilities | Allowed Internal Crate Dependencies | Prohibited Actions & Architectural Red Lines |
| :--- | :--- | :--- | :--- |
| **`sahasra-core`** | Defines all domain structs (`Enclave`, `Hand`, `EngineMode`, `InteractionMode`, state machines, event DTOs), strongly typed schemas for `enclave.toml` / `swarm-dag.toml`, pure-function policy evaluation (`PolicyDecision`), and the error hierarchy. | None | **Strictly prohibited from introducing any I/O, networking, filesystem, database, or async runtime dependencies** (no `tokio` I/O, `sqlx`, `reqwest`, `std::fs`); must remain pure computation for millisecond unit tests and cross-target sharing. |
| **`sahasra-proto`** | Defines the unified `BrowserDriver` trait; implements the CDP driver, BiDi driver, and external engine adapters; maintains the stable Short Handles table (`@h3:e14`), AXTree compression, Delta Diff (`--diff`), and batch macro executor. | `sahasra-core` | **Strictly prohibited from managing subprocess spawn/kill, file cloning, or proxy routing**; communicates only with ready protocol endpoints; strictly prohibited from statically linking any AGPL engine libraries. |
| **`sahasra-net`** | Local loopback proxy multiplexer, upstream proxy forwarding (HTTP/HTTPS/SOCKS5), remote DNS and WebRTC policy generation, pre-launch pre-flight egress checks, domain allow/deny auditing, Auth-Safe public asset caching, and Linux NetNS / macOS probing adapters. | `sahasra-core` | **Strictly prohibited from directly accessing SQLite or reading the Keychain** (credentials are injected by callers via in-memory interfaces; audit events are reported over async channels); must remain unaware of LLM, Swarm, or browser DOM semantics. |
| **`sahasra-vault`** | Manages SQLite WAL (`sqlx`) metadata and audit tables, OS Keychain secret access (macOS Keychain / Linux Secret Service), and AEAD-encrypted session snapshots and checkpoint persistence. | `sahasra-core` | **Strictly prohibited from persisting plaintext credentials or unencrypted exported cookie snapshots to disk**; must never depend upward on Runtime or Swarm. |
| **`sahasra-runtime`** | Manages `BrowserHand` and `CliHand` lifecycle supervision, multi-engine launchers (supporting out-of-process BYOB binary discovery and health checks), `sysinfo` global RAM Governor, CoW Profile cloning (APFS `clonefile` / Linux `FICLONE`), hibernation checkpoints, and cross-engine migration pipelines. | `sahasra-core`, `sahasra-proto`, `sahasra-net`, `sahasra-vault` | **Strictly prohibited from embedding HTTP/MCP servers or UI logic**; must never perform automatic hibernation eviction on Hands with `pin = true` or in `takeover` state. |
| **`sahasra-swarm`** | `/swarm` concurrency pool with Tokio `Semaphore` backpressure scheduling, `/orchestrate` `petgraph`-based hybrid DAG orchestrator, node checkpoint resume, Agent Multi-Cursor aggregation bus, and Human Multi-Cursor semantic broadcast engine. | `sahasra-core`, `sahasra-runtime`, `sahasra-proto`, `sahasra-vault` | **Strictly prohibited from bypassing the `allow_multi_cursor` safety lock to deliver sync events to high-sensitivity or `human_only` Enclaves**; must never emit expanded plaintext values of `{{secret}}` in logs. |
| **`sahasrad`** | Composes all backend crates into a single background service; listens on a local Unix Domain Socket (default primary channel) and local loopback Axum HTTP/WebSocket; hosts the `rmcp` MCP Server; maintains the global Single Writer lock and graceful shutdown hooks. | All 6 core library crates | **Strictly prohibited from binding to public `0.0.0.0` by default** (strictly confined to UDS and `127.0.0.1` + token authentication by default); must never expose `human_only` Enclaves in unauthorized modes. |
| **`sahasra-cli`** | Single-binary CLI tool for developers and external Agents; implements `sahasra top` (`ratatui` TUI), `sahasra exec` / `sahasra env` terminal environment injection, and `sahasra mcp` stdio bridging. | `sahasra-core` | **Strictly prohibited from directly reading/writing SQLite files or spawning managed browser processes itself**; all managed operations must communicate with `sahasrad` over UDS/HTTP/WS. |
| **`apps/sahasra-desk`** | Tauri v2 + React desktop application (`Sahasra Desk`) and resident system menu bar shell; renders Swarm Grid thumbnail streams, live multi-cursor overlays, Zero-restart Takeover interaction panels, human approval modals, and network audit views. | `sahasra-core` | **Strictly prohibited from connecting directly to the database or embedding browser management logic within the desktop process**; closing the desktop app must never cause background `sahasrad` or running Swarms to exit abnormally. |

---

## 4. Detailed Design of Core Subsystems

### 4.1 Pluggable Protocol and Token Engine (`sahasra-proto`)

#### 1. `BrowserDriver` Trait and Capability Negotiation

To avoid Day 1 lock-in to any single browser or lightweight engine (and to architecturally isolate Lightpanda's **AGPL-3.0-only** licensing risk), `sahasra-proto` defines an engine-agnostic asynchronous `BrowserDriver` abstraction:

```rust
#[derive(Debug, Clone)]
pub struct DriverCapabilities {
    pub engine_name: String,            // "chromium" | "obscura" | "moli" | "lightpanda" | "camoufox"
    pub engine_mode: EngineMode,        // Eco | Full
    pub supports_screencast: bool,      // Whether Zero-restart Takeover viewport streaming is supported
    pub supports_axtree: bool,          // Whether native CDP Accessibility Tree is supported
    pub supports_cookie_export: bool,   // Whether exporting HttpOnly cookies for migration is supported
    pub supports_bidi: bool,            // Whether WebDriver BiDi event channel is supported
}

#[async_trait::async_trait]
pub trait BrowserDriver: Send + Sync {
    fn capabilities(&self) -> &DriverCapabilities;
    async fn navigate(&self, url: &str, timeout_ms: u64) -> Result<NavResult, ProtoError>;
    async fn snapshot(&self, opts: SnapshotOptions) -> Result<CompactSnapshot, ProtoError>;
    async fn act(&self, action: HandAction) -> Result<ActionOutcome, ProtoError>;
    async fn run_macro(&self, steps: Vec<HandAction>) -> Result<MacroOutcome, ProtoError>;
    async fn export_portable_state(&self) -> Result<PortableSessionState, ProtoError>;
    async fn import_portable_state(&self, state: PortableSessionState) -> Result<MigrationReport, ProtoError>;
    async fn start_screencast(&self, cfg: ScreencastConfig) -> Result<FrameStream, ProtoError>;
    async fn dispatch_input(&self, input: HumanInputEvent) -> Result<(), ProtoError>;
    async fn close(&self) -> Result<(), ProtoError>;
}
```

- **Driver Roadmap Matrix**:
  - **`CdpDriver` (Phase 1 Core)**: Built on the standard Chrome DevTools Protocol; primarily serves `chromium`, while directly reusable for connecting to `obscura` and out-of-process `lightpanda` instances that expose standard CDP.
  - **`BiDiDriver` (Reserved for Phase 5)**: Built on W3C WebDriver BiDi for future integration with `camoufox` and other modern headless drivers.
  - **`ExternalAdapterDriver` (Phase 5 Extension)**: Bridges non-standard protocol engines over local JSON-RPC/Stdio/HTTP adapters (such as `moli`'s structured extraction extension API, or external engine wrappers as needed).

#### 2. Stable Short Handles System (`@h3:e14`)

To eliminate the token waste and error rates caused by LLMs repeatedly constructing brittle XPath/CSS selectors, `sahasra-proto` maintains a Short Handles table for each active Hand:

- **Encoding format**: `@<hand_short_id>:<element_ref>`, e.g., `@h3:e14` denotes interactive element #14 in the current snapshot of Hand #3.
- **Staleness protection (Epoch Guard)**: Every full or incremental snapshot carries a monotonically increasing `snapshot_epoch`; internally, `e14` maps to `(backend_dom_node_id, semantic_fingerprint)`. When dramatic page reflow or full-page navigation causes the original node to disappear, the driver first attempts secondary verification using its strong semantic fingerprint; if uniqueness still cannot be confirmed, it returns an explicit `StaleElementRef { handle: "@h3:e14", current_epoch }` error, refusing to silently misclick.

#### 3. AXTree Compression, Delta Diff (`--diff`), and Batch Macros

- **AXTree pruning pipeline**:
  1. Prefer retrieving the accessibility semantic tree via CDP `Accessibility.getFullAXTree`;
  2. Filter out invisible nodes (`ignored` / `hidden`), purely decorative wrappers (collapsing semantically empty `generic` / `none` containers), and redundant whitespace text;
  3. Assign Short Handles `@hN:eM` strictly to interactive elements (`button`, `link`, `textbox`, `combobox`, `checkbox`, `menuitem`, etc.), emitting high-density indented text or compact JSON.
- **Incremental snapshots (`--diff`)**: Caches the normalized tree summary last delivered to the Agent in `sahasra-proto` session state; subsequent requests passing `--diff` return only mutated subtrees (`+` added, `-` removed, `~` attribute/value changed), substantially curbing context bloat in long sessions. (Note: Quantitative figures such as "80%–90% token reduction" are tracked as empirical Phase 2/Phase 5 Benchmark Gate targets rather than untested upfront guarantees.)
- **Batch Macros (Action Batch / Macro)**: Allows Agents to dispatch an atomic sequence of steps in a single MCP/CLI call (e.g., `[fill @h3:e10, fill @h3:e12, click @h3:e15, wait_network_idle]`). Macros execute consecutively inside local `sahasrad`, **automatically passing through Policy Hook verification prior to each step**: if a `supervised` pause rule triggers (such as clicking a high-sensitivity submit button) or any step errors, remaining steps short-circuit immediately, returning execution details up to the halting step along with a page Delta Diff.
- **Safe fallback strategy**: If an `eco` engine reports `supports_axtree = false`, the driver automatically falls back to a read-only DOM interactive-node extractor (a lightweight injected script collecting tag, `role`, `aria-label`, placeholder, and text for visible interactive elements), preserving an identical `@hN:eM` handle contract for upper layers.

---

### 4.2 Resource Scheduling and Persistent Storage (`sahasra-runtime` & `sahasra-vault`)

#### 1. Global Memory Budget Scheduler (RAM Governor)

Running multiple concurrent browser instances on a single developer machine (typically 16GB–32GB RAM) easily induces system stutter and OOM kills. `sahasra-runtime` embeds a periodic sampling scheduler powered by `sysinfo`:

- **Measurement scope**: Rather than tracking only a single main browser process, aggregates the **complete process-tree RSS (including Chromium Browser / Renderer / GPU / Utility processes and `CliHand` subprocesses)** per managed `Hand` via parent-child process relationships, evaluating both global `max_ram_budget_mb` and host available memory.
- **Four-stage watermark state machine**:

| Watermark Band (% of Budget) | State | Scheduler Action |
| :---: | :--- | :--- |
| `< 70%` | **Normal** | Admits new `full` / `eco` Hands normally; permits standard idle-timeout reclamation. |
| `70% – 85%` | **Pressure** | Triggers LRU hibernation of idle Hands (ordered descending by `idle_secs`); preferentially routes new non-mandatory tasks to `eco` engines (if permitted by the task). |
| `85% – 95%` | **Critical** | Applies backpressure queueing to new `full` Hand launches (narrowing effective concurrency permits); proactively hibernates lower-priority active tasks at safe checkpoint boundaries. |
| `> 95%` or host free memory below redline | **Emergency** | Rejects all non-critical new process launches; preserves only `takeover` and `pin = true` Hands while rapidly hibernating other recoverable sessions to protect the host. |

#### 2. Copy-on-Write (CoW) Zero-Copy Profile Cloning

High-concurrency Swarms frequently need to derive N non-interfering ephemeral workspaces from the same authenticated baseline Enclave (e.g., testing 8 parallel paths simultaneously). To avoid disk I/O storms from copying hundreds of MBs of Profile directories:

- **macOS (APFS)**: Invokes native `clonefile(2)` (via libc FFI) to perform copy-on-write directory tree cloning in milliseconds, consuming zero additional physical blocks until writes occur.
- **Linux (Btrfs / XFS)**: Executes `ioctl(fd, FICLONE, src_fd)` per file across the directory for reflink cloning.
- **Non-CoW filesystem fallback (e.g., ext4 / cross-volume)**: Automatically detects error codes (`EXDEV` / `EOPNOTSUPP`) and degrades seamlessly to a **selective shallow copy** — copying only core identity and state files (`Cookies`, `Local Storage`, `Preferences`, `IndexedDB`) while skipping large rebuildable cache directories (`Cache/`, `Code Cache/`, `GPUCache/`, `Service Worker/CacheStorage`), balancing speed with isolation correctness.

#### 3. Auto-Hibernation Checkpoints and `sahasra-vault` Persistence

- **SQLite WAL + `sqlx`**: Single database file at `~/.sahasra/state.db`, configured with `journal_mode = WAL` and `synchronous = NORMAL` (flushing critical transactions), storing Enclave metadata, Hand lifecycle traces, Swarm/DAG execution states, checkpoint indices, and network audit logs. Because `sahasrad` is the Single Writer, multi-process SQLite lock contention is completely eliminated while allowing future diagnostic tools safe read-only access.
- **OS Keychain integration**: Uniformly leverages the host's native keychain (macOS Keychain / Linux `libsecret` / Secret Service) to store:
  1. The Sahasra local master key (KEK), used to derive DEKs for encrypted snapshots;
  2. User-registered sensitive credentials (upstream proxy passwords, Enclave-specific `{{email}}` / `{{password}}` / `{{totp}}` / API Keys).
  - Configuration files (`enclave.toml` / `swarm-dag.toml`) may **only contain Vault key references** (such as `vault://proxy/corp-us` or `{{totp}}`); writing plaintext secrets is strictly forbidden.
- **Encrypted session migration snapshots**: During Engine Migration or hibernation export, `PortableSessionState` containing Cookies/Tokens is encrypted with AEAD (XChaCha20-Poly1305) and written to a controlled temporary/checkpoint directory with permissions restricted to `0600`, then securely purged upon migration completion or TTL expiration.

---

### 4.3 Concurrency Orchestration, Hybrid DAG, and Multi-Cursor Coordination (`sahasra-swarm`)

#### 1. `/swarm` Concurrency Pool and Backpressure Control

- Uses Tokio `Semaphore` to enforce explicit concurrency limits (`--concurrency N`), coupled with `RAM Governor` through dynamic permit leasing: when memory enters the `Critical` band, issuance of new permits is automatically deferred until older tasks complete or hibernate.
- Supports Scatter-Gather: dispatches work from task lists or TOML shards across multiple Hands, with built-in exponential backoff retries, per-task timeout isolation (a single Hand crash never affects sibling Hands), and unified structured output (JSONL + SQLite indexing).

#### 2. `/orchestrate` Hybrid DAG Orchestration (`petgraph`)

Builds and validates workflow topologies using `petgraph::DiGraph<NodeSpec, EdgeSpec>`:

- **Pre-execution static validation**: Enforces topological sorting and Cycle Detection, Enclave existence and policy validation (blocking references to `human_only` Enclaves), and upstream/downstream output-input template variable validation.
- **Three core hybrid node types**:
  1. **`browser` node**: Executes navigation, macro actions, snapshot extraction, or scripts inside a `BrowserHand` for the specified `Enclave`, producing structured JSON / file artifacts in the node's artifact directory.
  2. **`cli` node**: Runs local command-line tools (such as `python3`, `bun`, `curl`, `pytest`, `git`) inside a `CliHand` bound to the same `Enclave`, **automatically inheriting that Enclave's proxy environment variables and upstream artifact paths**, closing the "web operations ↔ terminal processing/verification" loop.
  3. **`approval` (Human Approval node)**: Suspends downstream dependent nodes and pushes an approval summary plus preview/takeover entrypoints for associated Hands to `sahasra-desk` and `sahasra top`; releases downstream DAG nodes only after explicit human approval (`approve`) or takeover completion (`resume`).
- **Node-level checkpointing (Node Checkpoint)**: Upon completing each node, atomically commits its output artifact checksums and status to SQLite, enabling `sahasra orchestrate resume <run_id>` to skip finished nodes and resume directly from a failure or approval point.

#### 3. Agent Multi-Cursor Visualization and Human Multi-Cursor Semantic Sync (`/sync`)

- **Agent Multi-Cursor (Multi-Agent Visual Concurrency)**:
  - Prior to each action, every managed `BrowserHand` emits a lightweight event via `The Eye` onto the broadcast bus: `{ hand_id, agent_id, color_token, norm_x, norm_y, target_ref, intent_label, phase }`.
  - `apps/sahasra-desk` renders colored virtual cursors and intent badges (e.g., `Claude Code · clicking @h3:e14`) as a lightweight Canvas/SVG overlay in the Swarm Grid; clicking any card switches in place into `observe` or `takeover`.
- **Human Multi-Cursor (Semantic Multi-Window Synchronization)**:
  - Completely abandons the brittle pattern of traditional fingerprint browsers blindly broadcasting absolute pixel coordinates. When a human clicks or types in the Master Hand, Sahasra extracts a **Three-Tier Semantic Target Signature**:
    1. **L1 Primary Match (Accessibility Semantics)**: `ARIA role + normalized accessible name` (e.g., `role="button" && name="Deploy"`);
    2. **L2 Secondary Match (Structural Anchor)**: Stable attribute selectors (`data-testid` / `name` / `aria-label`) paired with concise relative CSS anchors;
    3. **L3 Explicit Fallback (Relative Coordinates)**: Only when both L1 and L2 fail to match uniquely in a follower window AND the user explicitly sets `allow_coord_fallback = true` does it degrade to normalized viewport coordinates `(rx, ry)`, surfacing a prominent `degraded-coord-fallback` warning in the UI.
  - **Concurrency Pacing and Differentiated Credential Injection**:
    - **`--jitter <min_ms..max_ms>`**: Applies bounded randomized jitter delays across follower windows to avoid millisecond-aligned traffic bursts overwhelming target test services or triggering timing race conditions (explicitly positioned to smooth test load and operational pacing, not as a claim to evade platform risk controls).
    - **`{{secret}}` / `{{email}}` / `{{totp}}` Template Variables**: When the master window inputs a template token or triggers a credential fill command, the bus broadcasts only the template key name; each follower Hand resolves the corresponding account value locally in real time from `sahasra-vault` based on its own bound Enclave and fills it in place. Plaintext secrets are never shared across Enclaves or persisted in sync replay logs.
  - **Mandatory Safety Lock for High-Sensitivity Enclaves**:
    - Any `policy.mode = "human_only"` or high-sensitivity/production Enclave strictly defaults to **`allow_multi_cursor = false`** (and enabling it under `human_only` is forbidden).
    - Before dispatching any sync event, the broadcast bus enforces a hard gate check: if a target Enclave has `allow_multi_cursor != true`, delivery is immediately rejected and a high-priority audit event is recorded, preventing bulk sync clicks in test panes from accidentally triggering catastrophic operations in production environments.

---

### 4.4 Three-Layer Network Isolation and Proxy Architecture (`sahasra-net`)

> [!IMPORTANT]
> **Honest Positioning of Network Architecture**: `sahasra-net` is designed to provide enterprise and engineering workspaces with **auditable network policy controls, prevention of accidental direct connections and unauthorized data exfiltration, workspace environment isolation, and unified network routing across browsers and CLIs**. Sahasra **does not promise "anti-ban" or "platform risk-control evasion"**, and transparently discloses the real boundaries of each isolation layer based on OS capabilities.

```mermaid
flowchart TD
    B_HAND["BrowserHand (Chromium / Eco Engine)"]
    C_HAND["CliHand (sahasra exec / sahasra env)"]

    subgraph NET_LAYERS["sahasra-net: Three-Layer Isolation Architecture"]
        L1["L1: Loopback Proxy Multiplexer + Unified Env Injection"]
        L2["L2: Remote DNS, WebRTC Policy, Preflight Audit & Auth-Safe Cache"]
        L3["L3: OS-Level Enforcement (Linux NetNS/nftables vs macOS Boundary)"]
    end

    UPSTREAM["Configured Upstream Proxy (HTTP / HTTPS / SOCKS5) or Policy Direct"]
    AUDIT["sahasra-vault: Network Metadata Audit Log"]

    B_HAND -->|"--proxy-server=127.0.0.1:port"| L1
    C_HAND -->|"HTTP_PROXY / HTTPS_PROXY / ALL_PROXY"| L1
    L1 --> L2
    L2 -->|"domain policy & metadata"| AUDIT
    L2 --> UPSTREAM
    B_HAND -.->|"Linux L3 mandatory containment"| L3
    C_HAND -.->|"Linux L3 mandatory containment"| L3
    L3 -.->|"blocks bypass traffic"| L1
```

#### Three-Layer Isolation Specifications and OS Realities

| Isolation Layer | Scope & Implementation Mechanism | Core Problems Solved | Real-World Limitations & Cross-Platform Boundaries | Delivery Phase |
| :--- | :--- | :--- | :--- | :--- |
| **L1: Application-Layer Loopback Multiplexing & Unified Env Injection** | `sahasrad` allocates an isolated local proxy entrypoint on `127.0.0.1` for each active Enclave (differentiating Enclave routing contexts via port or internal auth). Browsers connect via `--proxy-server`; terminals inject `HTTP_PROXY` / `HTTPS_PROXY` / `ALL_PROXY` / `NO_PROXY` / `SAHASRA_ENCLAVE` through `sahasra exec --enclave <name> -- <cmd>` or `eval "$(sahasra env <name>)"`. | Resolves proxy fragmentation between browsers and CLIs, eliminates tedious multi-Enclave proxy switching, and provides baseline traffic attribution. | **Effective only for processes that respect proxy settings and environment variables**; cannot stop hardcoded direct IP connections, native binaries ignoring env vars, or low-level raw UDP bypasses. | Phase 1 Foundation<br>Phase 4 CLI Integration<br>Phase 6 Completion |
| **L2: Protocol Leak Prevention, Pre-flight Auditing & Auth-Safe Cache** | 1. **Remote DNS**: Enforces upstream resolution through SOCKS5h / HTTP CONNECT tunnels and disables local DNS prefetch in browsers.<br>2. **WebRTC Policy Restriction**: Enforces `disable_non_proxied_udp` on proxy-bound Enclaves so ICE candidates do not expose host real/LAN IPs.<br>3. **Pre-flight Egress Verification & Domain Auditing**: Verifies proxy reachability before launch and logs egress IP / GeoIP / ASN metadata; enforces `allow_domains` / `deny_domains` at runtime to block unauthorized exfiltration and logs metadata (**performs no HTTPS MITM decryption by default**, respecting end-to-end TLS security).<br>4. **Auth-Safe Public Static Asset Cache**: Permits non-strictly isolated Enclaves to share a read-only public CDN cache only when responses carry `Cache-Control: public, immutable` and requests omit `Cookie` / `Authorization` / sensitive auth headers; **whenever `strict_isolation = true`, shared caching is completely bypassed**. | Eliminates common protocol-level direct/DNS/WebRTC leaks, provides an auditable domain policy gate, and reduces bandwidth overhead from high-concurrency Swarms repeatedly fetching shared public frontend assets. | Still operates at the application and proxy layers; malicious or hardcoded subprocesses bypassing proxies still require L3 enforcement as a backstop. | Phase 6 Core Delivery |
| **L3: OS-Kernel-Enforced Mandatory Network Isolation** | **Linux**: Creates an isolated **Network Namespace (`netns`)** + `veth` + `nftables` / cgroup v2 policy per Enclave, compelling all processes and descendants in that Enclave to egress exclusively via Sahasra's local proxy while dropping all unauthorized direct connections (including raw UDP and direct port-53 DNS) at the kernel layer.<br>**macOS**: Lacks an unprivileged user-space equivalent to `netns`; kernel-level mandatory interception relies on a **Network Extension (`NETransparentProxyProvider` / System Extension)**. | Provides a non-bypassable kernel-level boundary for strict compliance, high-sensitivity data exfiltration prevention, and untrusted script execution. | **Honest macOS boundary disclosure**: Network Extensions require dedicated Apple Entitlement approval, Developer ID signing and Notarization, a full `.app` bundle distribution vehicle, and manual system-level user authorization; **consequently Linux L3 ships first, while macOS in the Community Edition and MVP delivers an auditable L1 + L2 baseline with connection-drift alerts by default, deferring macOS Network Extension evaluation to Phase 7 signed Desktop/Enterprise editions**. | Phase 6 (Linux)<br>Phase 7 (macOS Evaluation) |

---

## 5. Declarative Configuration Specifications (TOML Schemas)

All declarative configurations are parsed and validated by strongly typed Serde structs in `sahasra-core` (rejecting unknown critical fields rather than silently ignoring them) and strictly adhere to the security baseline of "references in configuration, secrets in Keychain".

### 5.1 `enclave.toml` Specification

Default path: `~/.sahasra/enclaves/<name>/enclave.toml`

```toml
schema_version = 1

[enclave]
name = "staging-qa-01"
description = "Staging environment QA enclave shared by BrowserHand and CliHand"
tags = ["qa", "staging"]

[runtime]
# Orthogonal dimension 1: Engine mode ("eco" | "full")
engine_mode = "full"
# Pluggable driver ("auto" | "chromium" | "obscura" | "moli" | "lightpanda" | "camoufox")
# "auto" selects the default ready driver based on engine_mode
driver = "chromium"
# Orthogonal dimension 2: Default interaction mode ("headless" | "observe" | "takeover")
interaction_mode = "headless"
# Cross-engine migration policy ("allow_best_effort" | "require_full_from_start" | "forbid")
migration_policy = "allow_best_effort"
# Per-Enclave soft RAM limit (MB), also subject to global sahasrad RAM Governor constraints
ram_limit_mb = 1024
# Trigger auto-hibernation checkpoint after this many idle seconds (0 disables auto-hibernation)
idle_hibernate_secs = 600
# When true, RAM Governor must not auto-hibernate or evict active Hands under this Enclave
pin = false

[profile]
# Optional: perform a CoW (APFS clonefile / Linux FICLONE) clone from a template Enclave on initial creation
cow_clone_from = "staging-base"
# Workspace locale and timezone consistency settings
locale = "en-US"
timezone = "UTC"

[network]
# Network isolation level ("l1" | "l2" | "l3"); requesting "l3" on macOS without the Enterprise extension fails fast or degrades explicitly per policy
isolation_level = "l2"
# Routing mode ("direct" | "proxy")
routing_mode = "proxy"
# Reference a proxy credential URI in sahasra-vault / OS Keychain only; plaintext passwords are strictly forbidden
upstream_proxy_ref = "vault://proxies/corp-staging-socks5"
# When true, forcefully bypasses all shared public static asset caches to prevent any cross-Enclave side channels
strict_isolation = false
# Auth-Safe public static asset cache toggle (applies only to Cache-Control: public, immutable resources without auth headers)
shared_asset_cache = true
# Disable non-proxied WebRTC UDP to prevent real/LAN IP leaks via ICE
disable_non_proxied_udp = true
# Run egress connectivity and GeoIP/ASN pre-flight audit before activation
preflight_check = true
# Outbound domain audit policy (empty allow_domains means no allowlist restriction; deny_domains always takes precedence over allow_domains)
allow_domains = ["*.staging.internal", "cdn.jsdelivr.net", "github.com"]
deny_domains = ["*.prod.internal", "payments.example.com"]
# Audit log level ("off" | "metadata") — no payload bodies logged and no HTTPS MITM performed by default
audit_log = "metadata"

[policy]
# Permission policy mode ("autonomous" | "supervised" | "human_only")
mode = "supervised"
# In supervised mode, matching any URL pattern below automatically pauses for human approval or takeover
pause_on_urls = ["*/settings/billing*", "*/admin/delete*"]
# In supervised mode, matching any sensitive action category below automatically pauses
pause_on_actions = ["submit_payment", "delete_resource", "oauth_consent"]
# Multi-cursor sync safety lock: false by default; explicitly enabled only for non-sensitive QA/sync workspaces; forbidden under human_only
allow_multi_cursor = true
# Optional: declare available Vault credential slot mappings for Human Multi-Cursor / automation (no plaintext)
[policy.vault_slots]
email = "vault://enclaves/staging-qa-01/email"
totp = "vault://enclaves/staging-qa-01/totp"
```

#### `enclave.toml` Core Field Reference

| Field Path | Type | Default | Allowed Values / Validation Rules | Security & Runtime Constraints |
| :--- | :--- | :--- | :--- | :--- |
| `schema_version` | `u32` | Required (`1`) | `1` only | Used for future backward-compatible migration checks. |
| `enclave.name` | `String` | Required | `^[a-z0-9][a-z0-9-_]{1,62}$` | Unique per host; must match the directory name. |
| `runtime.engine_mode` | `Enum` | `"full"` | `"eco"` \| `"full"` | Orthogonal to `interaction_mode`; defaults to `"full"` in Phases 1–4, unlocking `"eco"` in Phase 5. |
| `runtime.driver` | `Enum` | `"auto"` | `"auto"` \| `"chromium"` \| `"obscura"` \| `"moli"` \| `"lightpanda"` \| `"camoufox"` | Static validation immediately errors if an explicit driver conflicts with `engine_mode` (e.g., `eco` + `chromium`). |
| `runtime.interaction_mode` | `Enum` | `"headless"` | `"headless"` \| `"observe"` \| `"takeover"` | `eco` + `takeover` triggers an `eco -> full` escalation only when migration is permitted; otherwise rejected. |
| `runtime.migration_policy` | `Enum` | `"allow_best_effort"` | `"allow_best_effort"` \| `"require_full_from_start"` \| `"forbid"` | Explicitly controls whether lossy cross-engine state migration is permitted. |
| `runtime.ram_limit_mb` | `u64` | `1024` | `>= 128` | Coordinates with the global RAM Governor as a per-Enclave budget warning/eviction threshold. |
| `runtime.idle_hibernate_secs` | `u64` | `600` | `>= 0` | `0` disables auto-hibernation; ignored when `pin = true`. |
| `network.isolation_level` | `Enum` | `"l1"` | `"l1"` \| `"l2"` \| `"l3"` | Explicitly requesting `"l3"` on platforms lacking native L3 support (such as macOS without the Enterprise extension) must **fail fast with an error**, never silently downgrading to mislead users. |
| `network.upstream_proxy_ref` | `Option<String>` | `None` | `vault://...` URI | Required when `routing_mode = "proxy"`; inline plaintext credentials are forbidden. |
| `network.strict_isolation` | `bool` | `false` | `true` \| `false` | When `true`, unconditionally overrides and disables `shared_asset_cache`. |
| `network.allow_domains` / `deny_domains` | `Vec<String>` | `[]` | Domain wildcard lists | `deny_domains` always takes precedence over `allow_domains`. |
| `policy.mode` | `Enum` | `"supervised"` | `"autonomous"` \| `"supervised"` \| `"human_only"` | `human_only` hides the Enclave from MCP and external Agents and locks `allow_multi_cursor = false`. |
| `policy.allow_multi_cursor` | `bool` | `false` (off by default for safety) | `true` \| `false` | Static validation rejects loading if `policy.mode == "human_only"` and this field is set to `true`. |

---

### 5.2 `swarm-dag.toml` Specification

Default path: `~/.sahasra/swarms/<name>.toml`

```toml
schema_version = 1

[swarm]
name = "release-smoke-and-collect"
description = "Hybrid DAG: eco scan -> local CLI parse -> human approval -> full verification"
# Maximum concurrent execution slots (also constrained by dynamic backpressure from sahasrad's global RAM Governor)
concurrency = 6
# Additional RAM budget ceiling (MB) permitted for this orchestration run
max_ram_budget_mb = 4096
# Node failure policy ("fail_fast" | "continue_independent")
on_failure = "fail_fast"
# Enable node-level checkpointing to support resuming by run_id after failure
checkpoint_enabled = true

[defaults]
enclave = "staging-qa-01"
engine_mode = "full"
interaction_mode = "headless"
timeout_secs = 180
retry_max = 1

# Node 1: Perform low-memory web scraping / scanning using an eco engine
[[nodes]]
id = "scan_release_notes"
kind = "browser"
enclave = "staging-qa-01"
engine_mode = "eco"
driver = "auto"
interaction_mode = "headless"
url = "https://staging.internal/releases/latest"
# Supports batch macros or external Agent/script task directives
actions = [
  { op = "wait_idle", timeout_ms = 5000 },
  { op = "snapshot", diff = false, save_as = "release_snapshot.txt" },
]
outputs = ["release_snapshot.txt"]

# Node 2: CliHand cleans data and runs local validation within the same Enclave network and workspace context
[[nodes]]
id = "analyze_and_diff"
kind = "cli"
depends_on = ["scan_release_notes"]
enclave = "staging-qa-01"
# Automatically inherits staging-qa-01 proxy env vars (HTTP_PROXY/HTTPS_PROXY/ALL_PROXY) and upstream artifact paths
command = ["python3", "scripts/verify_release_diff.py", "--input", "{{nodes.scan_release_notes.outputs.release_snapshot.txt}}"]
workdir = "."
outputs = ["verification_plan.json"]

# Node 3: Explicit human approval gate (pauses downstream nodes and prompts human confirmation in Control Deck / sahasra top)
[[nodes]]
id = "human_release_gate"
kind = "approval"
depends_on = ["analyze_and_diff"]
prompt = "Please review verification_plan.json. Once approved, staging UI regression verification will execute using the full engine."
attach_artifacts = ["{{nodes.analyze_and_diff.outputs.verification_plan.json}}"]
timeout_secs = 3600

# Node 4: Execute high-compatibility verification in observe mode on full (Chromium), ready for Zero-restart Takeover at any moment
[[nodes]]
id = "verify_staging_ui"
kind = "browser"
depends_on = ["human_release_gate"]
enclave = "staging-qa-01"
engine_mode = "full"
driver = "chromium"
interaction_mode = "observe"
migration_policy = "require_full_from_start"
url = "https://staging.internal/admin/smoke-check"
# Note: Live Agent sessions use snapshot Short Handles (e.g., @h3:e14); declarative reusable DAG macros prefer stable semantic selectors
actions = [
  { op = "fill_semantic", target = "role=textbox[name='Release Tag']", value = "{{env.RELEASE_TAG}}" },
  { op = "click_semantic", target = "role=button[name='Run Smoke Test']" },
  { op = "wait_idle", timeout_ms = 10000 },
]
outputs = ["smoke_report.json"]

# Optional block: Human Multi-Cursor semantic multi-window synchronization session config
[sync]
enabled = false
master_enclave = "staging-qa-01"
follower_enclaves = ["staging-qa-02", "staging-qa-03"]
# Bounded randomized jitter range [min_ms, max_ms] to smooth concurrent action pacing
jitter_ms = [150, 450]
# Never silently degrade to pixel coordinates by default; must be explicitly set to true to allow L3 coordinate fallback with a UI warning
allow_coord_fallback = false
# Allowlist of template keys permitted to be substituted per follower Enclave's Vault slots during sync
allowed_template_vars = ["email", "totp"]
```

#### `swarm-dag.toml` Core Field Reference

| Field Path | Type | Required | Validation Rules & Runtime Behavior |
| :--- | :--- | :---: | :--- |
| `schema_version` | `u32` | Yes | Currently `1`. |
| `swarm.concurrency` | `usize` | Yes | `>= 1`; sets initial Tokio `Semaphore` permits, dynamically throttled at runtime by `RAM Governor`. |
| `swarm.max_ram_budget_mb` | `u64` | No | Inherits global daemon budget if omitted; triggers queueing or hibernation eviction when exceeded. |
| `swarm.checkpoint_enabled` | `bool` | No | Defaults to `true`; records output digests to `sahasra-vault` after each node succeeds, enabling resume from failure points. |
| `nodes[].id` | `String` | Yes | Unique node ID within the graph; used to construct `petgraph::DiGraph` and downstream `{{nodes.<id>.outputs.<file>}}` references. |
| `nodes[].kind` | `Enum` | Yes | `"browser"` \| `"cli"` \| `"approval"` (`"api"` / `"mcp"` architecturally reserved). |
| `nodes[].depends_on` | `Vec<String>` | No | List of upstream node IDs; subjected to strict Cycle Detection and dangling-reference checks before execution. |
| `nodes[].enclave` | `String` | No | Inherits `[defaults].enclave` if omitted; referencing any Enclave with `policy.mode = "human_only"` is forbidden. |
| `nodes[].command` | `Vec<String>` | Required for `cli` nodes | Argument array format (prohibits concatenating untrusted shell strings by default to prevent command injection); automatically injects the target Enclave's network environment variables. |
| `sync.follower_enclaves` | `Vec<String>` | No | Validates `policy.allow_multi_cursor == true` across all target Enclaves prior to launch; rejects starting sync if any Enclave fails the check. |
| `sync.jitter_ms` | `[u64; 2]` | No | Must satisfy `min <= max`; applies only to follower windows. |
| `sync.allow_coord_fallback` | `bool` | No | Defaults to `false`; only when explicitly enabled may semantic resolution fall back to normalized relative coordinates with a yellow UI warning. |

---

## 6. Key Architectural Decisions Summary and Phased Mapping

### 6.1 Core Architectural Principles and Formal ADR Mapping

> Complete Architecture Decision Records (covering context, alternatives compared, trade-offs, and review triggers) are consolidated in `ADR-001` through `ADR-008` in [03 — Tech Stack and Architecture Decision Records (ADRs)](03-tech-stack-and-adrs.md); the table below summarizes the core architectural decisions implemented by this document.

| Corresponding Formal ADR | Architectural Decision | Rejected Alternative | Rationale |
| :--- | :--- | :--- | :--- |
| **`ADR-001`** | Position `sahasrad` as **Runtime Supervisor / Control Plane** | Calling it a "local Hypervisor" | Accurately reflects process supervision and control-plane semantics without creating misleading security-boundary expectations. |
| **`ADR-003`** | Adopt the **Engine Mode × Interaction Mode orthogonal 2D model** and separate three state transition types | Single coupled Dual-Gear concept | Supports frequent real-world combinations such as `full × headless` and `eco × observe`, while honestly bounding data fidelity for cross-engine migration. |
| **`ADR-002` / `ADR-008`** | Introduce pluggable `BrowserDriver` and out-of-process BYOB engine drivers on Day 1 | Tight coupling to Lightpanda as the sole lightweight engine | Avoids Lightpanda's **AGPL-3.0-only** copyleft contagion risk, prioritizes evaluating Rust-native Obscura / Moli, and anchors reliability on the Chromium baseline. |
| **`ADR-007`** | Honest three-layer network isolation (L1/L2/L3) with transparent platform boundary disclosure | Claiming pure loopback + env vars provide 100% absolute isolation and anti-ban guarantees | Prevents security theater and grey-market positioning; clarifies real privilege and distribution gaps between Linux NetNS and macOS Network Extensions. |
| **`ADR-004` / `ADR-006`** | Zero-IO pure domain layer (`sahasra-core`) + `sahasrad` Single Writer pattern | CLI and Desktop independently opening the database and spawning browsers | Eliminates SQLite multi-writer lock contention and state drift, enabling core models, policies, and schemas to be shared effortlessly across CLI, Daemon, and Tauri. |
| **Roadmap Decision (see Doc `04`)** | Invert the MVP roadmap: ship **Runtime → Swarm → Control Deck** first, then add Multi-Engine and Enclave | Spending months upfront building a complex proxy gateway and multi-engine base | Validates the highest-signal differentiating experiences (Browser+CLI collaboration, Swarm concurrency, and multi-cursor takeover) within 6 weeks before converging lower-level complexity. |

### 6.2 Workspace Module Mapping Across the 6+1 Delivery Phases

| Phase (Timeline) | Primary Modules Delivered | Core Architecture & Benchmark Gate |
| :--- | :--- | :--- |
| **Phase 1: Runtime (W1–W2)** | `sahasra-core`, `sahasra-proto` (CDP), `sahasra-vault` (core tables), `sahasra-runtime` (Chromium), `sahasrad`, `sahasra-cli` | End-to-end UDS control plane operational; single-Enclave isolated Profile persistence; Short Handles `@hN:eM` and AXTree snapshots functional. |
| **Phase 2: Swarm (W3–W4)** | `sahasra-swarm` (`/swarm`), `sahasra-runtime` (RAM Governor v1), `sahasrad` (`rmcp` MCP) | Claude Code / Codex concurrently schedules multiple Hands via MCP; RAM Governor pressure thresholds trigger backpressure and queueing. |
| **Phase 3: Control Deck (W5–W6)** | `apps/sahasra-desk` (Tauri v2 + React), `sahasra-cli` (`sahasra top`), `sahasra-proto` (Screencast/Input) | Live virtual cursors in Swarm Grid; lossless Zero-restart Takeover on the `full` engine verified. |
| **Phase 4: Orchestration (W7–W8)** | `sahasra-swarm` (`petgraph` DAG), `sahasra-runtime` (`CliHand`), `sahasra-net` (L1 `exec`/`env`) | Hybrid Browser → CLI → Approval → Browser DAG operational; node-level checkpoint resume after interruption verified. |
| **Phase 5: Multi-Engine (W9–W10)** | `sahasra-proto` (Obscura / Moli / out-of-process Lightpanda), `sahasra-runtime` (Engine Migration / CoW / Hibernation) | **Empirical Benchmark Gate report produced** (startup latency, RSS curves, token compression ratios, and measured migration fidelity boundaries). |
| **Phase 6: Enclave & Sync (W11–W12+)** | `sahasra-net` (L2 pre-flight/audit/Auth-Safe cache + Linux L3 NetNS), `sahasra-swarm` (Human Multi-Cursor) | Full acceptance of semantic multi-window sync, hard enforcement of `allow_multi_cursor = false` on high-sensitivity Enclaves, `strict_isolation` cache bypass, and network auditing. |
| **Phase 7: Commercial & Ecosystem (Post-MVP)** | `ApiHand` / `McpHand` / `DesktopHand` extensions, Team policy collaboration, Hybrid Cloud Overflow scheduling, macOS signed desktop L3 evaluation | Evolves forward while preserving full compatibility with local `enclave.toml` / `swarm-dag.toml` contracts. |
