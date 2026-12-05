<p align="center"><img src="assets/banner.svg" alt="Sahasra — One calm central mind. A thousand isolated hands." width="100%"></p>

<p align="center"><strong>English</strong> · <a href="README.zh-CN.md">简体中文</a> · <a href="README.zh-TW.md">繁體中文</a></p>
<p align="center">
  <img src="https://img.shields.io/badge/release-v1.3.0-2e8b57?style=flat-square" alt="Release: v1.3.0">
  <img src="https://img.shields.io/badge/runtime-Local--first_%C2%B7_Agent--agnostic-3d998f?style=flat-square" alt="Runtime: Local-first, Agent-agnostic">
  <img src="https://img.shields.io/badge/Rust_2024-Tauri_2-4d5b6e?style=flat-square&logo=rust&logoColor=white" alt="Rust 2024 and Tauri 2">
  <img src="https://img.shields.io/badge/SDKs-TypeScript_%C2%B7_Python-384454?style=flat-square" alt="SDKs: TypeScript and Python">
  <img src="https://img.shields.io/badge/protocol-MCP_%C2%B7_UDS_%C2%B7_CDP-384454?style=flat-square" alt="Protocols: MCP, UDS, CDP">
  <img src="https://img.shields.io/badge/docs-EN_%2F_%E7%AE%80%E4%B8%AD_%2F_%E7%B9%81%E4%B8%AD-2b3542?style=flat-square" alt="Docs: EN, Simplified Chinese, Traditional Chinese">
  <img src="https://img.shields.io/badge/license-Apache--2.0-3d7a5a?style=flat-square" alt="License: Apache-2.0">
</p>

# Sahasra

**One calm central mind. A thousand isolated hands.**

Sahasra (*千手*, inspired by *Sahasrabhuja*) is a **local-first agent browser runtime and control plane** written in Rust. Instead of shipping yet another AI browser with a built-in chatbot, Sahasra gives every external agent you already use — **Claude Code, Codex, OpenClaw**, or custom MCP/SDK clients — a unified local execution layer for multi-kind Hands (Browser, Script, CLI, API, MCP, Desktop), parallel swarms, hybrid DAGs, zero-browser pipelines, and zero-restart human takeover.

Like Docker manages containers rather than writing your application, Sahasra does not try to be the smartest agent. It gives every agent more hands, under one memory budget, one audit chain, and one visual control deck.

> **Release status (`v1.3.0`):** All seven initial phases (`v0.1.0-alpha` → `v1.0.0` GA) plus `v1.0.1`–`v1.3.0` releases are shipped across the 8-crate Rust 2024 workspace, Tauri v2 `Sahasra Desk` Control Deck, Zero-Browser `ScriptHand` + pure-Rust multi-step `ProtocolPipeline` + CDP Network Recorder, `HybridProtocol` timed watch-and-order `ScheduleManager`, **24-tool** `rmcp` MCP stdio bridge, zero-dependency TypeScript (`@sahasra/sdk`) and Python (`sahasra_sdk`) SDKs, Multi-Kind Hands (including opt-in native macOS CoreGraphics/Accessibility `DesktopHand`), honest L1/L2/L3 isolation + SHA-256 audit chain, official Ed25519 signed OTA with startup `HotUpgradeCheckpoint` recovery, and `$0` Self-Hosted macOS ARM64 CI + multi-platform local/Docker release tooling. See [`CHANGELOG.md`](CHANGELOG.md), [`docs/09-phase7-ecosystem-and-ga.md`](docs/09-phase7-ecosystem-and-ga.md), [`docs/10-turbo-scheduler-and-ota.md`](docs/10-turbo-scheduler-and-ota.md), and [`docs/11-script-engine-and-hot-upgrade.md`](docs/11-script-engine-and-hot-upgrade.md).

---

### Core domain model

| Concept | Role | Technical definition |
| --- | --- | --- |
| **`sahasrad`** | Central Mind | Local Rust **Runtime Supervisor / Control Plane** (not a hardware hypervisor) over owner-only Unix Domain Sockets (`0600`), Axum `/v1` HTTP/WS, and `rmcp`/stdio MCP. |
| **Enclave** | Isolated workspace | Persistent identity and policy boundary: isolated profile storage, locale/timezone config, layered network isolation (`L1` / `L2` / `L3`), secret templates, and permission guardrails (`autonomous` / `supervised` / `human_only`). |
| **Hand** | Multi-kind execution unit | Live isolated workers inside an Enclave spanning **Browser** (Full Chromium + 6-engine Eco matrix), **Script** (`ScriptHand` + zero-browser `ProtocolPipeline`), **CLI** (`sahasra exec`/`env`), **API** (`ApiHand`), **MCP** (`McpHand`), and **Desktop** (`DesktopHand`). |
| **The Eye** | Live telemetry | Compact pruned AXTree snapshots (`@h3:e14`) with incremental Delta Diff (`--diff`), virtual cursor coordinates, memory telemetry, and live WebSocket CDP Screencast streaming. |
| **Swarm, DAG & Sync** | Coordinated parallelism | Semaphore-bounded `/swarm` fan-out, `petgraph` hybrid `/dags` pipelines with checkpoints and human Approval Gates, and semantic multi-cursor `/sync` broadcast. |
| **Scheduler, Recorder & OTA** | Precision automation & upgrades | `ScheduleManager` (`StandardBrowser` / `TurboBrowser` / `HybridProtocol` / `ScriptPipeline` timed watch-and-order), Zero-Browser CDP Network Recorder (`sahasra script record`), and official Ed25519 signed OTA (`OtaManager`) with startup `HotUpgradeCheckpoint` recovery. |

### Two-dimensional browser execution

Sahasra separates **which engine runs** from **how you interact with it** instead of coupling both into one switch:

| Dimension | Modes | Honest transition contract |
| --- | --- | --- |
| **Engine Mode** | **`full`** (Chromium CDP; optional Camoufox) · **`eco`** (6-engine capability matrix: built-in pure-Rust `native_http_eco`, `R-11` Lite Chromium fallback, Obscura, Moli, and out-of-process BYOB `AGPL-3.0-only` Lightpanda) | **Bidirectional `Eco <-> Full` Migration** (`/v1/hands/{id}/migrate`) transfers URL, cookies, and `localStorage` on a best-effort basis and explicitly emits `MigrationReport` warnings for non-migratable `IndexedDB` and `ServiceWorker` state. |
| **Interaction Mode** | **`headless`** (autonomous) · **`observe`** (live grid) · **`takeover`** (human control) | **Zero-restart Takeover** (`/v1/hands/{id}/stream` + `/input`) switches inside the same Chromium session without restarting the process; **Session Resume** (`/hibernate` + `/resume`) terminates idle child browsers (`0` residual child processes / `0 MiB` RSS) and wakes from SQLite WAL checkpoints. |

### Multi-Kind Hands & key capabilities

- **Multi-Kind Hands under one policy plane:**
  - **Browser Hand**: Full headless Chromium CDP with shared-browser multi-`BrowserContext` pooling (`v1.0.1+`) + 6-engine Eco matrix (`GET /v1/engines`), led by built-in pure-Rust HTTPS/TLS 1.3 + HTTP/2 `native_http_eco` (`hyper-rustls` + `rustls`, zero OpenSSL C dep, zero Chromium process) and strictly out-of-process BYOB `AGPL-3.0-only` Lightpanda (zero AGPL linkage or bundling).
  - **Script Hand & Multi-Step `ProtocolPipeline` (Zero-Browser First)**: Pure-Rust multi-step `ProtocolPipeline` ([`examples/scripts/multi-step-order-pipeline.toml`](examples/scripts/multi-step-order-pipeline.toml), measured **`1 ms`** 3-step live latency, **`0`** Chromium processes) with automatic cross-step cookie chaining, JSONPath/Header/Cookie extraction, RFC 2104 `{{hmac_sha256:...}}` signing with automatic secret redaction, and Enclave `NetPolicyGuard`; plus Enclave-governed external `ScriptHand` (`python`/`bun`/`node`/`shell`) with `0o600` ephemeral Vault Cookie Bridge (`SAHASRA_SESSION_COOKIES_FILE`) and on-demand Full Chromium materialization only when human payment or verification handoff is required.
  - **CLI Hand**: Run terminal agents and scripts (`sahasra exec --enclave work -- claude`, `sahasra env`) inside the same Enclave network policy and chain them with Browser steps and Approval Gates in one `petgraph` DAG (`examples/dags/release-audit.toml`).
  - **API Hand (`ApiHand`)**: Structured REST/GraphQL (`POST /v1/hands/api/invoke`) enforcing Enclave `DomainFilter`, timeouts, and response caps.
  - **MCP Hand (`McpHand`)**: External stdio JSON-RPC 2.0 (`2024-11-05`) tool bridge (`POST /v1/hands/mcp/call`) with fail-closed `allowed_tools` allowlists and `human_only` denial.
  - **Desktop Hand (`DesktopHand`)**: Supervised OS GUI inspection and input (`POST /v1/hands/desktop/action`) featuring **native macOS CoreGraphics (`CGEvent*`) & Accessibility (`AXIsProcessTrusted`) live mutations** (`focus_window`, `click`, `type_text`, `press_key`) alongside macOS JXA read-only probes — strictly **opt-in fail-closed by default via `allow_live_desktop_mutations = false`** (plus request-level `allow_live_os_mutations = false`, `Supervised` approval gating, and `HumanOnly` denial).
- **Zero-Browser CDP Network Recorder & `HybridProtocol` Timed Scheduler**:
  - **CDP Network Recorder**: `sahasra script record <start|status|stop>` and Control Deck **"Record from Browser Hand"** (`ScriptStudioDrawer`) synthesize live CDP network traffic into reusable zero-browser TOML pipelines with auto-wired cross-step dynamic variables (`{{step1_token}}`), payment handoff detection, and Vault Cookie Bridge export.
  - **`HybridProtocol` Timed Watch-and-Order (`ScheduleManager`)**: `StandardBrowser` / `TurboBrowser` / `HybridProtocol` / `ScriptPipeline` profiles ([`examples/workflows/scheduled-order-watch.toml`](examples/workflows/scheduled-order-watch.toml)) combining HTTP server-clock calibration, persistent keep-alive TLS/HTTP2 pooling, fail-closed CAPTCHA/403/429 halt, and mandatory `waiting_human_payment` zero-restart Takeover handoff.
- **Official Ed25519 Signed OTA & Zero-Downtime Hot-Upgrade**: Embedded `OFFICIAL_OTA_PUBLIC_KEY_B64` verifies canonical `sahasra-ota-v1:{version}:{sha256_hex}` signatures (overridable via `SAHASRA_OTA_PUBLIC_KEY_B64`), alongside startup `HotUpgradeCheckpoint` recovery (`hot_upgrade_checkpoint.json`), background Auto-OTA policy with defer-while-busy protection (`pending_idle_swap` during active Takeover/payment/verification sessions), `.prev` binary rollback, and zero-downtime `POST /v1/system/reload` for config + scripts.
- **Swarm Grid, Multi-Cursor & Zero-Restart Takeover**: Watch concurrent Hands in `apps/sahasra-desk` (Tauri v2 `Sahasra Desk`) or `sahasra top` (Ratatui TUI), press `1`–`9` to take over any blocked Hand via live CDP Screencast + pointer/key forwarding, and press `Esc` to hand control back without restarting the session.
- **Global RAM Budget Governor**: Tracks real process-tree memory via `sysinfo` and shared-page-adjusted physical footprint (`/v1/governor/status`, `/v1/governor/enforce`), enforces `max_ram_mb` watermarks with LRU eviction, and hibernates idle Hands cleanly.
- **Honest L1/L2/L3 Isolation & Tamper-Evident SHA-256 Audit Chain**:
  - Unprivileged capability probing and preflight verification (`GET /v1/enclaves/{name}/isolation`): **L1** Fail-Closed per-Enclave loopback HTTP/CONNECT proxy + env injection, **L2** domain policy + metadata-only audit (no HTTPS MITM), and **L3** OS-scoped plans (`linux_net_ns_nftables` via `unshare --net` + `nftables`, honest macOS `NEFilterDataProvider` / `pf` anchor advisory noting Apple-entitled notarized Network Extension requirements, Windows WFP advisory, and `l3_container`).
  - Pure-Rust FIPS 180-4 SHA-256 hash-chained audit export (`GET /v1/audit/export?format=jsonl|csv`) with automatic secret redaction and offline verification, plus Enclave secret templates (`vault://`) with key-name-only listing.
- **24-Tool `rmcp` MCP Bridge & Official Zero-Dependency SDKs (`@sahasra/sdk` & `sahasra_sdk`)**:
  - **24-tool `rmcp` MCP stdio bridge (`sahasra mcp`)**: Exposes Hands, Swarms, DAGs, Enclaves, Audit, Schedules, Scripts, CDP Recorder, System OTA/Reload, and Commercial/Fleet tools to Claude Code, Codex, and OpenClaw.
  - **TypeScript (`sdk/typescript`)**: Zero runtime npm dependencies, dual UDS (`unix`) + HTTP/Bearer transport, WebSocket events & CDP Screencast iterators, covering the full `v1.3.0` `/v1` API (including Phase 1–7, Schedules, Scripts, Recorder, and System OTA/Reload).
  - **Python (`sdk/python`)**: Zero external runtime dependencies (Python 3.10+ stdlib only), sync (`SahasraClient`) + async (`AsyncSahasraClient`), UDS (`AF_UNIX`) + HTTP/Bearer + WebSocket streaming, full `v1.3.0` `/v1` parity, and built-in OpenAI / Anthropic / MCP agent tool adapters (`run_script_tool`, `record_script_tool`, etc.).

---

### Architecture

```mermaid
flowchart TD
    subgraph Clients["External Agents, Operators & Official SDKs"]
        A1["Claude Code / Codex / OpenClaw (MCP stdio)"]
        A2["sahasra-cli & Ratatui top"]
        A3["apps/sahasra-desk (Tauri v2 Sahasra Desk)"]
        A4["@sahasra/sdk (TS) & sahasra_sdk (Python)"]
    end

    subgraph ControlPlane["sahasrad — Runtime Supervisor / Control Plane"]
        IPC["0600 UDS + Axum /v1 HTTP/WS + 24-tool rmcp MCP"]
        COMM["sahasra-core: Schemas, Ed25519 LicenseKeyRing, Team RBAC, Fleet Scheduler"]
        SWARM["sahasra-swarm: Fan-out, petgraph DAG + Approval Gates, Multi-Cursor Bus"]
        RT["sahasra-runtime / sahasrad: Hands, 6-Engine Matrix, RAM Governor, Scheduler, Script/Recorder, Signed OTA"]
        PROTO["sahasra-proto: BrowserDriver, CDP, NativeHttpEco, AXTree Delta Diff"]
        VAULT["sahasra-vault: SQLite WAL, Secret Templates, SHA-256 Audit Chain"]
        NET["sahasra-net: L1/L2 Fail-Closed Proxy, L3 Preflight & OS Advisories"]
    end

    subgraph Hands["Isolated Enclaves & Multi-Kind Hands"]
        H1["Browser Hand — Full (Chromium / Camoufox)"]
        H2["Browser Hand — Eco (native_http_eco / Obscura / Moli / BYOB Lightpanda)"]
        H3["CLI Hand (sahasra exec / env)"]
        H4["Script / API / MCP / Desktop Hands (ScriptHand, ProtocolPipeline, ApiHand, McpHand, DesktopHand)"]
    end

    A1 -->|"MCP / CLI"| IPC
    A2 -->|"UDS"| IPC
    A3 -->|"UDS / WS Screencast"| IPC
    A4 -->|"UDS / HTTP / WS"| IPC
    IPC --> COMM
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
    RT --> H4
```

---

### Quickstart: CLI, TypeScript & Python SDKs

```bash
# Start the local 0600 UDS control plane & inspect engine matrix
sahasra start
sahasra hand create --name research
sahasra swarm --concurrency 6 --task examples/swarms/competitor-research.toml
sahasra dag run examples/dags/release-audit.toml
sahasra top

# Zero-restart Takeover, Enclave CLI Hand, and 24-tool MCP server
sahasra takeover hand-03 && sahasra resume hand-03
sahasra exec --enclave work -- claude
sahasra mcp

# Zero-browser multi-step ProtocolPipeline, CDP Recorder & signed OTA status
sahasra script run examples/scripts/multi-step-order-pipeline.toml
sahasra script record start <hand-id> && sahasra script record stop <hand-id> --out recorded.toml
sahasra update status
```

```ts
// TypeScript (@sahasra/sdk — zero runtime npm dependencies)
import { SahasraClient } from '@sahasra/sdk';

const client = new SahasraClient({ socketPath: `${process.env.HOME}/.sahasra/sahasrad.sock` });
const engines = await client.getEngineMatrix();
const isolation = await client.getEnclaveIsolation('work');
const audit = await client.exportAudit({ format: 'jsonl', enclave: 'work', limit: 100 });
```

```python
# Python (sahasra_sdk — Python 3.10+ stdlib only, sync & async)
from sahasra_sdk import SahasraClient

with SahasraClient() as client:
    matrix = client.get_engine_matrix()
    fleet = client.get_fleet_snapshot()
    decision = client.plan_fleet_placement(estimated_ram_mb=512, enclave="work")
```

---

### 4-Tier Open-Core Commercial Plane

Sahasra keeps the local developer core **100% Apache-2.0 and zero-crippled** (no artificial local concurrency caps, time bombs, or phone-home DRM). Commercial tiers build cleanly on top via `sahasra-core::{commercial,rbac,fleet}`:

| Tier | Licensing & Activation | Core Capabilities |
| --- | --- | --- |
| **Community** | `Apache-2.0` (free forever) | Full 8-crate local runtime, unlimited local Hands/Swarms (bounded only by host RAM & RAM Governor), CLI/TUI/MCP, Tauri Control Deck, `@sahasra/sdk` & `sahasra_sdk`, Browser/CLI/API/MCP/Desktop Hands, L1/L2/L3 preflight. |
| **Pro** | Buy-once offline Ed25519 (`SAHASRA-LIC-V1`) | Offline cryptographic activation & verification via `LicenseKeyRing` (`/v1/license/{activate,verify}`), key rotation, zero phone-home DRM, advanced desktop replay & backup entitlements. |
| **Team** | Per-seat offline Ed25519 + Team RBAC | 4-role ladder (`Viewer < Operator < Admin < Owner`), 15 permissions, FIPS 180-4 SHA-256 hashed bearer tokens with constant-time verification (`/v1/rbac/{status,tokens}`, `local_uid` vs `bearer_rbac`), enclave allowlists, and hash-chained compliance audit export (`/v1/audit/export`). |
| **Cloud Hybrid** | Deterministic Fleet Overflow | `CloudOverflowScheduler` (`local_only` / `cloud_on_pressure` / `cloud_only`), fleet node registry (`/v1/fleet/nodes`), and deterministic health/region/utilization placement (`/v1/fleet/plan`). |

---

### Cross-Platform Distribution

All packaging targets enforce `0700` `SAHASRA_HOME`, `0600` UDS control socket, `umask 0077`, and zero public TCP ports by default (see [`packaging/README.md`](packaging/README.md)):

| Platform | Artifacts & Supervision |
| --- | --- |
| **Windows** | Winget `1.6.0` manifests ([`packaging/winget/`](packaging/winget/)), Scoop ([`packaging/scoop/sahasra.json`](packaging/scoop/sahasra.json)), PowerShell installer ([`scripts/install.ps1`](scripts/install.ps1) with SHA-256 `Get-FileHash`), Tauri `.msi` & NSIS `-setup.exe`. |
| **macOS** | Hardened Runtime entitlements ([`packaging/macos/entitlements.plist`](packaging/macos/entitlements.plist)), `codesign` + `xcrun notarytool` + `xcrun stapler` driver ([`scripts/notarize-macos.sh`](scripts/notarize-macos.sh) with `--dry-run` & `--ad-hoc-verify`), `.dmg` (`Sahasra Desk.app`, currently **ad-hoc signed** via [`scripts/local-release.sh`](scripts/local-release.sh) without paid Apple Developer ID notarization), Homebrew ([`packaging/homebrew/sahasra.rb`](packaging/homebrew/sahasra.rb)), `launchd` ([`packaging/launchd/com.sahasra.daemon.plist`](packaging/launchd/com.sahasra.daemon.plist)), and [`scripts/install.sh`](scripts/install.sh). |
| **Linux & Docker** | `systemd --user` unit ([`packaging/systemd/sahasrad.service`](packaging/systemd/sahasrad.service)), hardened non-root UID `10001` read-only Docker Compose stack ([`packaging/docker/`](packaging/docker/README.md)), zero-cost local Docker cross-build script ([`scripts/build-linux-docker.sh`](scripts/build-linux-docker.sh) for `linux-x86_64` & `linux-aarch64` merged via `scripts/local-release.sh --extra-artifact`), `.deb` / `.AppImage`, and [`scripts/install.sh`](scripts/install.sh). |
| **CI/CD (`$0` Self-Hosted & Multi-OS Release)** | [`.github/workflows/ci.yml`](.github/workflows/ci.yml): Zero-cost **`$0` Self-Hosted macOS ARM64 CI** (`[self-hosted, macOS, ARM64]`) running formatting, Clippy, workspace tests, rustdoc, `cargo-deny`, Tauri Desk, TS/Python SDKs, `BG-01`–`BG-08` harness, and packaging tests (with opt-in `workflow_dispatch` cloud fallback); [`scripts/local-release.sh`](scripts/local-release.sh) for zero-cost local/Docker multi-platform builds & canonical Ed25519 signed `ota-manifest.json`; and [`.github/workflows/release.yml`](.github/workflows/release.yml) for 5-target release builds, `SHA256SUMS`, and CycloneDX 1.5 SBOM. |

---

### Honest Hardware-Scoped Live Benchmark Summary (§4.1 Iron Rule)

> [!IMPORTANT]
> **§4.1 Iron Rule ([DOC-04](docs/04-project-plan-and-roadmap.md)):** Every figure below comes verbatim from [`benchmarks/results/v1.2.0/bg01-08.md`](benchmarks/results/v1.2.0/bg01-08.md) collected in `live-daemon` mode on **`darwin 27.0.0 arm64` (10 CPUs, 24 GiB RAM)**, Bun `1.3.11`, git commit **`07753294a375`** (`2026-12-03T01:57:18.777Z`). Overall verdict: **7 PASS / 1 WARN / 0 FAIL** (overall status: **WARN**), progressing from the historical `v0.2.0-mvp` baseline ([`benchmarks/results/v0.2.0-mvp/bg01-07.md`](benchmarks/results/v0.2.0-mvp/bg01-07.md), 5 PASS / 1 WARN / 1 FAIL). Results apply strictly to that recorded machine/commit and are never extrapolated across hardware or edited to hide warnings or skips.

| Gate | Status | Recorded Live Measurements (`darwin 27.0.0 arm64`, `07753294a375`) | Honest Disclosure / Boundary |
| :--- | :---: | :--- | :--- |
| **`BG-01` Cold Start** | **PASS** | Chromium CDP ready P95 **`425.05 ms`** (`<= 1500`); first snapshot P95 **`457.01 ms`** (`<= 2500`); Eco speedup **`1722.06x`** (Full P50 `414.23 ms` vs Eco P50 `0.24 ms`). | Measured against local fixture server over live `sahasrad`. |
| **`BG-02` Memory & Governor** | **WARN** | Single Full Hand **`280 MiB`** (`<= 350` hard target, crosses `<= 250` warn threshold — down from `673 MiB` in `v0.2.0-mvp` via multi-`BrowserContext` pooling + `phys_footprint`); Eco **`2 MiB`** (`0.71%` of Full); Governor overshoot **`0%`**, response **`192.59 ms`**, OOM kills **`0`**. | **Honest WARN:** Single Full Hand delta RSS (`280 MiB`) meets `<= 350 MiB` hard limit while exceeding `<= 250 MiB` warning threshold. |
| **`BG-03` Hibernation & Wake** | **PASS** | **`0`** residual child processes, **`0 MiB`** residual child RSS; wake P95 **`446.12 ms`** (Full) / **`0.54 ms`** (Eco); **`100%`** cookie/URL & **`100%`** `localStorage` recovery. | Measured across 6 hibernated checkpoints / 3 wake rounds. |
| **`BG-04` AXTree & Delta Diff** | **PASS** | **`98.09%`** AXTree reduction, **`90.83%`** raw HTML reduction, **`75.72%`** Delta Diff reduction, **`100%`** (`90/90`) interactive control recall. | Offline `approx-bpe-4char-offline` tokenizer across 4 live Chrome fixtures. |
| **`BG-05` Zero-Restart Takeover** | **PASS** | Takeover TTFF P95 **`0.59 ms`** (`<= 400`); live WS screencast **`41.57 fps`** (`>= 20` target, `>= 24` warn); human input RTT P95 **`0.8 ms`** (`<= 120`). | **1 sub-check `SKIP`:** `grid6_desk_cpu_pct` requires live 6-tile Tauri Desk GUI profiler (never fabricated). |
| **`BG-06` `Eco <-> Full` Migration** | **PASS** | **`100%`** static URL, **`100%`** SPA route/`localStorage`, **`100%`** auth session retention; **`100%`** explicit `IndexedDB`/`ServiceWorker` warnings emitted. | Bidirectional across 3 rounds (6 `Eco -> Full`, 6 `Full -> Eco`). |
| **`BG-07` Fail-Closed & Audit** | **PASS** | **`100%`** fail-closed block rate (`6/6` refused), **`0`** escaped bytes, **`0.36 ms`** SQLite WAL audit P95 (`<= 5`). | **3 sub-checks `SKIP`:** `dns_leak_queries`, `webrtc_non_proxied_candidates`, and `strict_isolation_shared_cache_hit_pct` require external Linux NetNS kernel packet-capture / browser harness. |
| **`BG-08` Turbo Scheduler & Pipeline** | **PASS** | `HybridProtocol` P95 dispatch **`0 ms`** rounded (`< 1 ms`, target `<= 25 ms`); **`2300x`** vs `TurboBrowser` (`115 ms`); **`100%`** `waiting_human_payment` handoff; 2-step zero-browser `ProtocolPipeline` **`0 ms`** rounded (`0` Chromium). | Also measured **`1 ms`** (`0` Chromium) on the 3-step [`examples/scripts/multi-step-order-pipeline.toml`](examples/scripts/multi-step-order-pipeline.toml) example (`v1.2.0`). |

---

### Honest Remaining Boundaries & Known Limitations

- **BYOB external Eco engines**: External Eco engines (`AGPL-3.0-only` Lightpanda, Obscura, Moli, optional Camoufox) require user-supplied binaries and are never bundled or statically linked into this `Apache-2.0` repository; only pure-Rust `native_http_eco` is built in.
- **External Reference Machine benchmarks (`SKIP`)**: Linux NetNS kernel live packet-capture leak checks (`BG-07`: `dns_leak_queries`, `webrtc_non_proxied_candidates`, `strict_isolation_shared_cache_hit_pct`) and live 6-tile `Sahasra Desk` GUI CPU sampling (`BG-05`: `grid6_desk_cpu_pct`) require external Reference Machines and remain `SKIP`.
- **macOS signing & notarization**: Current macOS `.dmg` builds are **ad-hoc signed** without paid Apple Developer ID notarization ([`packaging/macos/entitlements.plist`](packaging/macos/entitlements.plist) and [`scripts/notarize-macos.sh`](scripts/notarize-macos.sh) are ready once Developer ID credentials are configured).
- **Native `DesktopHand` scope & fail-closed default**: Native OS GUI live mutations use macOS CoreGraphics + Accessibility (`AXIsProcessTrusted`) and are opt-in fail-closed by default (`allow_live_desktop_mutations = false`); non-macOS live desktop input drivers are not yet implemented.
- **Post-`v1.3.0` roadmap**: Signed Windows Installer (`.msi`) release publishing, hosted SaaS cloud billing/control plane, and upstream Homebrew / Winget / Scoop PR submissions remain post-`v1.3.0` roadmap items (local manifests live under `packaging/`, pending upstream PR submission).

---

### Workspace layout

```text
sahasra/
├── assets/
│   └── banner.svg                        # Repository visual banner
├── docs/                                 # Design specs, ADRs, quickstart, release notes, Turbo/OTA & Script guides (01–11)
├── Cargo.toml                            # Rust 2024 workspace root (rustc 1.94.1, Apache-2.0)
├── deny.toml                             # cargo-deny v2 permissive-only supply-chain policy
├── crates/
│   ├── sahasra-core/                     # Zero-IO domain models, schemas, Ed25519 LicenseKeyRing, RBAC, Fleet
│   ├── sahasra-proto/                    # BrowserDriver, CDP, NativeHttpEcoDriver, @hN:eM AXTree & Delta Diff
│   ├── sahasra-runtime/                  # Supervisor, 6-engine matrix, RAM governor, hibernation, Api/Mcp/Desktop Hands
│   ├── sahasra-swarm/                    # Parallel swarm scheduler, petgraph DAGs, Approval Gates, Multi-Cursor bus
│   ├── sahasra-vault/                    # SQLite WAL, SecretStore templates, FIPS 180-4 SHA-256 audit hash chain
│   ├── sahasra-net/                      # L1/L2 Fail-Closed proxy, L3 capability probe, Linux/macOS/Windows plans
│   ├── sahasrad/                         # Unified 0600 UDS + Axum /v1 daemon (ScheduleManager, ScriptManager, Recorder, OtaManager)
│   └── sahasra-cli/                      # Single-binary CLI, 24-tool stdio MCP bridge, Ratatui sahasra top
├── apps/
│   └── sahasra-desk/                     # Tauri v2 + React 19 Control Deck (Swarm Grid, Takeover, Watch/Order & Script Studio)
├── sdk/
│   ├── typescript/                       # @sahasra/sdk — zero-dep TypeScript SDK (UDS + HTTP + WS)
│   └── python/                           # sahasra_sdk — zero-dep Python 3.10+ sync/async SDK & agent tools
├── examples/
│   ├── config.toml                       # Validated global daemon configuration
│   ├── enclaves/                         # work, supervised-ops, personal-human-only enclave templates
│   ├── swarms/                           # competitor-research.toml parallel swarm manifest
│   ├── dags/release-audit.toml           # Hybrid Browser + CLI + Approval Gate workflow DAG
│   ├── scripts/                          # Zero-browser multi-step-order-pipeline.toml, restock-watcher.py, price-drop-alert.ts
│   ├── workflows/                        # scheduled-order-watch.toml timed watch-and-order workflow
│   └── mcp/                              # Ready-to-use Claude Code & Codex MCP client configs
├── packaging/                            # Docker, Homebrew, launchd, systemd, macOS notarization, Winget, Scoop
├── scripts/                              # install.sh, install.ps1, local-release.sh, build-linux-docker.sh, notarize-macos.sh, verify-workspace.sh, release-check.sh
└── benchmarks/                           # BG-01..BG-08 harness & recorded results/v1.2.0/bg01-08.md
```

---

### Design documents & operational guides

| Document | Scope |
| --- | --- |
| [01 — Project Charter & Positioning](docs/01-project-charter-and-positioning.md) | Runtime positioning, 6-category fusion map, 10-competitor analysis, 5 moats, explicit non-goals |
| [02 — Architecture & Domain Design](docs/02-architecture-and-domain-design.md) | Domain model, 2D Engine × Interaction matrix, workspace topology, `enclave.toml` & `swarm-dag.toml` |
| [03 — Tech Stack & ADRs](docs/03-tech-stack-and-adrs.md) | 16-subsystem crate matrix, 5-engine license audit & AGPL isolation, `ADR-001`–`ADR-008`, `cargo-deny` |
| [04 — Project Plan & Roadmap](docs/04-project-plan-and-roadmap.md) | Swarm-first 12-week + Phase 7 roadmap, `v0.1`–`v1.0` milestones, `BG-01`–`BG-07` benchmark gates |
| [05 — MVP Specification](docs/05-mvp-specification.md) | Weeks 1–6 MVP scope, CLI/MCP/UDS contracts, Takeover state machines, Swarm Grid UX |
| [06 — Commercialization & Entitlements](docs/06-commercialization-and-entitlements.md) | Clean Open-Core boundaries, offline Ed25519 `SAHASRA-LIC-V1` licensing, Pro / Team / Cloud Hybrid |
| [07 — Quickstart & Demo Playbook](docs/07-quickstart-and-demo-playbook.md) | Building the workspace, validated `examples/`, 60-second Swarm & Takeover demo, MCP setup |
| [08 — `v0.2.0-mvp` Release Notes](docs/08-v0.2.0-mvp-release-notes.md) | Full Control Deck, CDP Screencast, RAM Governor, 14-tool MCP, packaging & baseline verification report |
| [09 — Phase 7 Ecosystem & GA Guide](docs/09-phase7-ecosystem-and-ga.md) | `v1.0.0` GA architecture, 15 new Phase 4–7 `/v1` APIs, Multi-Kind Hands, L3 isolation, RBAC/Fleet, distribution & `BG-01`–`BG-07` summary |
| [10 — Turbo Scheduler & Zero-Disruption OTA](docs/10-turbo-scheduler-and-ota.md) | `HybridProtocol` sub-25 ms trigger architecture, server-clock calibration, `/v1/schedules*`, `/v1/system/*` OTA/reload, `BG-08`, and `local-release.sh` |
| [11 — Zero-Browser Script Engine & Hot-Upgrade Recovery](docs/11-script-engine-and-hot-upgrade.md) | `ProtocolPipeline`, `ScriptHand`, Vault Cookie Bridge, Zero-Browser CDP Network Recorder, startup `HotUpgradeCheckpoint`, native macOS `DesktopHand`, and `$0` CI/CD |

---

### Milestone journey (`v0.1.0-alpha` → `v1.3.0`)

All Phase 1–7 milestones and `v1.0.1`–`v1.3.0` releases are shipped — see [`CHANGELOG.md`](CHANGELOG.md) for detailed release notes:

| Phase / Release | Milestone | Status | Delivered Scope |
| --- | --- | :---: | --- |
| **Phase 1–2 — Foundation & Swarm** | [`v0.1.0-alpha`](CHANGELOG.md#010-alpha---2026-12-01) | Shipped | 8-crate Rust 2024 workspace, `0600` UDS `sahasrad`, Chromium CDP, `@hN:eM` AXTree + Delta Diff, `/swarm`, 10-tool MCP, `sahasra top`, `cargo-deny` v2 |
| **Phase 3 — Control Deck** | [`v0.2.0-mvp`](CHANGELOG.md#020-mvp---2026-12-02) | Shipped | Tauri v2 `Sahasra Desk`, live CDP Screencast WS, Zero-restart Takeover `/input`, active RAM Governor, 14-tool MCP, `@sahasra/sdk`, Docker/`launchd`/`systemd`/Homebrew |
| **Phase 4 — Orchestration** | [`v0.3.0-beta`](CHANGELOG.md#030-beta---2026-12-02) | Shipped | `petgraph` hybrid Browser + CLI Workflow DAGs (`sahasra dag` / `exec` / `env`), crash-recovery checkpoints, human Approval Gates, DAG resume |
| **Phase 5 — Multi-Engine** | [`v0.4.0-rc`](CHANGELOG.md#040-rc---2026-12-02) | Shipped | 6-engine capability matrix (`native_http_eco`, Chromium + `R-11` Lite, Obscura, Moli, BYOB Lightpanda, Camoufox), `Eco <-> Full` migration, hibernation/wake, live `BG-01`–`BG-07` report |
| **Phase 6 — Enclave & Sync** | [`v0.5.0`](CHANGELOG.md#050---2026-12-02) | Shipped | Honest L1/L2/L3 capability probe & preflight (`linux_net_ns_nftables`, macOS `NEFilterDataProvider`/`pf` advisory, Windows WFP, `l3_container`), Fail-Closed proxies, SHA-256 hash-chained audit export, secret templates, Multi-Cursor `sahasra sync` |
| **Phase 7 — Ecosystem & GA** | [`v1.0.0` GA](CHANGELOG.md#100---2026-12-02) | Shipped | Zero-dep Python (`sahasra_sdk`) & expanded TypeScript (`@sahasra/sdk`) SDKs (all 15 Phase 4–7 `/v1` APIs), `ApiHand`/`McpHand`/`DesktopHand`, Windows Winget/Scoop/PS1 + notarized macOS + 5-target Release CI + CycloneDX 1.5 SBOM, Commercial Plane (`LicenseKeyRing`, Team RBAC, `CloudOverflowScheduler`), `examples/dags/release-audit.toml`, `DOC-09` |
| **Pooling & Watch-and-Order** | [`v1.0.1`](CHANGELOG.md#101---2026-12-03) | Shipped | Multi-`BrowserContext` pooling (`-73.0%` dual-hand physical footprint), Windows/Linux ARM64 release fixes, `ScheduleManager` (`/v1/schedules*`), 19-tool MCP, `examples/workflows/scheduled-order-watch.toml` |
| **Turbo Scheduler & OTA** | [`v1.1.0`](CHANGELOG.md#110---2026-12-03) | Shipped | `HybridProtocol` sub-25 ms scheduler + `BG-08` (`< 1 ms` P95), pure-Rust TLS 1.3/HTTP2 (`hyper-rustls`, `2 MiB` HTTPS Eco), `OtaManager` (`/v1/system/*`), 21-tool MCP, `scripts/local-release.sh`, `DOC-10` |
| **Zero-Browser Script Engine** | [`v1.2.0`](CHANGELOG.md#120---2026-12-03) | Shipped | `ScriptHand` + pure-Rust multi-step `ProtocolPipeline` (`1 ms` 3-step example, `0` Chromium), Vault Cookie Bridge, startup `HotUpgradeCheckpoint` recovery, Auto-OTA policy, `ScriptStudioDrawer`, 23-tool MCP, `BG-05` `41.57 fps`, `DOC-11` |
| **Recorder, Native Desktop & `$0` CI** | **[`v1.3.0`](CHANGELOG.md#130---2026-12-03)** | **Shipped** | Zero-Browser CDP Network Recorder (`sahasra script record`, 24-tool MCP, **"Record from Browser Hand"**), opt-in native macOS CoreGraphics/Accessibility `DesktopHand`, embedded `OFFICIAL_OTA_PUBLIC_KEY_B64`, `scripts/build-linux-docker.sh` + `--extra-artifact`, `$0` Self-Hosted macOS ARM64 CI |

---

### Prerequisites

- **Rust**: `rustc 1.94.1+` (Rust 2024 edition, pinned in [`rust-toolchain.toml`](rust-toolchain.toml))
- **Frontend & TS SDK**: Bun `1.3+` or Node.js `24+`, Tauri v2 CLI (for building `Sahasra Desk`)
- **Python SDK**: Python `3.10+` (stdlib only — zero third-party packages required)
- **Target OS**: macOS (`arm64` / `x86_64`), Linux (`x86_64` / `arm64`, including L3 NetNS), and Windows (`x64` / `arm64`)
- **Browser**: Local Chromium / Chrome auto-discovery for `full` mode (zero-Chromium pure-Rust `native_http_eco` works out of the box for `eco` HTTP workflows)

### License

Licensed under **Apache-2.0** (see [`LICENSE`](LICENSE), [`deny.toml`](deny.toml), and [ADR-008](docs/03-tech-stack-and-adrs.md)). Permissive-only supply-chain governance is enforced via `cargo-deny` v2; external `AGPL-3.0-only` browser engines such as Lightpanda are strictly isolated out-of-process (BYOB) and are never linked or bundled into this repository.
