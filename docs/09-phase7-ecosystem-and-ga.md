# 09 — Phase 7 Ecosystem, Multi-Kind Hands & `v1.0.0` GA Operations Guide

> **SAHASRA — The Agent Runtime for the Web. One mind. A thousand hands. Local-first. Multi-engine. Agent-agnostic.**
>
> **Phase 7 Ecosystem & `v1.0.0` GA Specification and Operations Guide (`DOC-09`)** — Authoritative technical reference for the complete Phase 4–7 expansion into `v1.0.0` GA: 15 new `/v1` control-plane endpoints, zero-dependency TypeScript (`@sahasra/sdk`) and Python (`sahasra_sdk`) SDKs, Windows & notarized macOS multi-target distribution, Phase 5 6-engine capability matrix, Phase 7 Multi-Kind Hands (`ApiHand`, `McpHand`, `DesktopHand`), Phase 6 honest L1/L2/L3 isolation & tamper-evident FIPS 180-4 SHA-256 audit chains, 4-tier Open-Core commercialization with offline Ed25519 licensing, Team RBAC, Cloud Hybrid fleet placement, and hardware-scoped `BG-01`..`BG-07` live measurements.

| Document Attribute | Value |
| :--- | :--- |
| **Document ID** | `DOC-09` |
| **Release Scope** | Phase 4–7 Consolidation -> `v1.0.0` GA (building on `v0.1.0-alpha` through `v0.5.0`) |
| **Daemon Role** | `sahasrad` = **Runtime Supervisor / Control Plane** (`0600` UDS HTTP/1.1 + WebSocket, zero default public TCP ports; not a hardware hypervisor) |
| **License & Governance** | `Apache-2.0` · Permissive-only `cargo-deny` v2 supply chain (zero AGPL/GPL/LGPL crates linked into any binary) · `schema_version = 1` |
| **Toolchain & SDK Baseline** | Rust `1.94.1` ([`rust-toolchain.toml`](../rust-toolchain.toml), Edition `2024`, Cargo resolver `3`) · Bun `1.3.11+` / Node.js `24+` (`@sahasra/sdk`, zero runtime npm deps) · Python `3.10+` (`sahasra_sdk`, zero external runtime deps) · Tauri v2 + React 19 |
| **Related Specs** | [01 Charter](./01-project-charter-and-positioning.md) · [02 Architecture](./02-architecture-and-domain-design.md) · [03 Tech Stack & ADRs](./03-tech-stack-and-adrs.md) · [04 Roadmap & Benchmark Gates](./04-project-plan-and-roadmap.md) · [05 MVP Spec](./05-mvp-specification.md) · [06 Commercialization](./06-commercialization-and-entitlements.md) · [07 Quickstart Playbook](./07-quickstart-and-demo-playbook.md) · [08 `v0.2.0-mvp` Release Notes](./08-v0.2.0-mvp-release-notes.md) |

> [!CAUTION]
> **§4.1 Iron Rule Compliance ([DOC-04 §4.1](./04-project-plan-and-roadmap.md#41-benchmark-principles--standardized-environment))**
> - Every quantitative benchmark number in Section 6 is transcribed **verbatim** from the recorded live-daemon run in [`benchmarks/results/v0.2.0-mvp/bg01-07.md`](../benchmarks/results/v0.2.0-mvp/bg01-07.md) (git SHA `7935e99e074a`, measured `2026-12-02T13:38:33.149Z`, `darwin 27.0.0 arm64`, 10 CPUs, `24576 MiB` RAM, Bun `1.3.11`).
> - That run's overall verdict is **FAIL** (**5 PASS / 1 WARN / 1 FAIL / 0 SKIP** gates), including the honest **`BG-02` `FAIL`** (`single_hand_delta_rss_mb = 673 MiB` vs `<= 350 MiB` target on live Chromium), **`BG-05` `WARN`** (`focus_measured_fps = 21.73 fps` >= 20 hard target, below 24 warn threshold; `grid6_desk_cpu_pct` `SKIP`), and **`BG-07` `SKIP`** kernel/browser sub-checks (`dns_leak_queries`, `webrtc_non_proxied_candidates`, `strict_isolation_shared_cache_hit_pct`).
> - Sahasra **never** fabricates, rounds away, or extrapolates benchmark figures across hardware or OS targets, and **never** claims kernel-level macOS/Windows network blocking without an Apple-entitled notarized Network Extension or signed WFP driver.

---

## 1. Phase 7 Ecosystem & `v1.0.0` GA Architecture Overview

### 1.1 Milestone Arc (`v0.1.0-alpha` -> `v1.0.0` GA)

| Release | Phase | Delivered Capabilities |
| :--- | :---: | :--- |
| **`v0.1.0-alpha`** | Phase 1–2 | 8-crate Rust 2024 workspace, `sahasrad` `0600` UDS control plane, live headless Chromium CDP driver, `@hN:eM` compact AXTree + Delta Diff, parallel Swarm scheduler, 10-tool stdio MCP server, Ratatui `sahasra top`. |
| **`v0.2.0-mvp`** | Phase 3 | Tauri v2 `Sahasra Desk` Control Deck, live CDP Screencast WS (`/v1/hands/{id}/stream`), Zero-restart Takeover pointer/key forwarding (`/v1/hands/{id}/input`), active RAM Governor (`/v1/governor/{status,enforce}`), 14-tool MCP bridge, `@sahasra/sdk`, Docker/`launchd`/`systemd`/Homebrew packaging ([DOC-08](./08-v0.2.0-mvp-release-notes.md)). |
| **`v0.3.0-beta`** | Phase 4 | `petgraph` hybrid Browser + CLI Workflow DAGs (`sahasra dag` / `orchestrate`), crash-recovery checkpoints, human-in-the-loop Approval Gates, and checkpoint resume (`POST /v1/dags/runs/{id}/resume`), illustrated by [`examples/dags/release-audit.toml`](../examples/dags/release-audit.toml). |
| **`v0.4.0-rc`** | Phase 5 | 6-engine capability matrix (`GET /v1/engines`: built-in `native_http_eco`, Chromium Full + `R-11` Lite fallback, `obscura`, `moli`, BYOB AGPL `lightpanda`, `camoufox`), Session Resume hibernation (`0` residual child processes / `0 MiB` RSS), bidirectional `Eco <-> Full` migration with honest IndexedDB/ServiceWorker warnings. |
| **`v0.5.0`** | Phase 6 | Honest L1/L2/L3 isolation probing, preflight verification, and cross-platform plans (`GET /v1/enclaves/{name}/isolation`), Fail-Closed per-Enclave loopback proxies, tamper-evident FIPS 180-4 SHA-256 hash-chained `JSONL`/`CSV` audit export (`GET /v1/audit/export`) with secret redaction, and semantic Multi-Cursor sync (`sahasra sync`). |
| **`v1.0.0` GA** | Phase 7 | Multi-Kind Hands (`ApiHand`, `McpHand`, `DesktopHand`), zero-dependency Python SDK (`sahasra_sdk`, sync/async + agent tools) and expanded TypeScript SDK (`@sahasra/sdk`), Windows Winget/Scoop/PS1 & notarized macOS Hardened Runtime distribution + 5-target multi-OS Release CI + CycloneDX 1.5 SBOM, Commercial Control Plane (`SAHASRA-LIC-V1` offline Ed25519 + `LicenseKeyRing`, Team RBAC with SHA-256 bearer tokens, Cloud Hybrid `CloudOverflowScheduler` fleet management). |

### 1.2 End-to-End Phase 7 Ecosystem Architecture

```mermaid
flowchart TD
    subgraph Clients["Clients, SDKs and External Agent Ecosystems"]
        CLI["sahasra CLI / TUI / 14-Tool stdio MCP"]
        DESK["Sahasra Desk (Tauri v2 .dmg / .msi / .exe / .deb / .AppImage)"]
        TSSDK["@sahasra/sdk (Zero-Dep TypeScript: UDS + HTTP/Bearer + WS)"]
        PYSDK["sahasra_sdk (Zero-Dep Python 3.10+: Sync/Async + 23 Agent Tools)"]
    end

    subgraph ControlPlane["sahasrad Control Plane (0600 UDS / Loopback HTTP + WS)"]
        API["Axum /v1 Router (38 v0.2.0 Ops + 15 Phase 4-7 Ops)"]
        AUTH["Auth & Governance (local_uid / Team Bearer RBAC + Ed25519 Entitlements)"]
    end

    subgraph Hands["Multi-Kind Execution Hands Layer"]
        BROWSER["BrowserHand (6-Engine Matrix: native_http_eco, Chromium, Obscura, Moli, BYOB Lightpanda, Camoufox)"]
        CLIHAND["CliHand (Enclave Subprocess Execution & Env Injection)"]
        APIHAND["ApiHand (Structured REST & GraphQL with Enclave DomainFilter)"]
        MCPHAND["McpHand (Stdio JSON-RPC 2.0 2024-11-05 External MCP Bridge)"]
        DESKHAND["DesktopHand (Supervised OS GUI / Fail-Closed Live Mutations)"]
    end

    subgraph Engines["Orchestration, Isolation, Audit & Fleet Services"]
        DAG["petgraph Workflow DAG Runner (Checkpoints, Approval Gates, Resume)"]
        ISO["L1 / L2 / L3 Isolation Probe, Preflight & Plans (NetNS+nftables / macOS NE Advisory / WFP / l3_container)"]
        AUDIT["FIPS 180-4 SHA-256 Hash-Chained Audit Export (JSONL / RFC 4180 CSV + Secret Redaction)"]
        FLEET["CloudOverflowScheduler (local_only / cloud_on_pressure / cloud_only)"]
    end

    subgraph Substrates["Local & Hybrid Substrates"]
        LOCAL["Local State (~/.sahasra 0700: state.db WAL, Enclaves, Vault)"]
        CLOUD["Remote Cloud Hybrid Worker Fleet (Health / Region / Utilization Ranked)"]
    end

    CLI -->|"UDS HTTP/1.1"| API
    DESK -->|"Pure-std UDS / Loopback WS"| API
    TSSDK -->|"Bun UDS / HTTP + WS"| API
    PYSDK -->|"AF_UNIX / HTTP + RFC 6455 WS"| API

    API --> AUTH
    AUTH --> BROWSER
    AUTH --> CLIHAND
    AUTH --> APIHAND
    AUTH --> MCPHAND
    AUTH --> DESKHAND

    AUTH --> DAG
    AUTH --> ISO
    AUTH --> AUDIT
    AUTH --> FLEET

    DAG --> BROWSER
    DAG --> CLIHAND
    ISO --> LOCAL
    AUDIT --> LOCAL
    FLEET --> LOCAL
    FLEET -->|"Overflow"| CLOUD
```

### 1.3 Complete Phase 4–7 `/v1` API Additions Table (15 Locked Endpoints)

Building on the 32 route paths / 38 operations documented in [DOC-08 §3](./08-v0.2.0-mvp-release-notes.md#3-complete-control-plane-api-matrix-v1), Phases 4–7 lock **15 additional `/v1` operations across 14 route paths** (46 total route paths / 53 HTTP & WS operations). Every JSON endpoint returns the canonical `ApiEnvelope<T>` (`{ "ok": true, "data": T, "error": null }` or `{ "ok": false, "data": null, "error": { "code", "message", "hint", "retryable" } }`).

| # | Method | Path | Request / Query Contract | Response `data` DTO | TypeScript (`@sahasra/sdk`) | Python (`sahasra_sdk`) |
| :-: | :--- | :--- | :--- | :--- | :--- | :--- |
| 1 | `POST` | `/v1/dags/runs/{id}/resume` | `{ concurrency?: number }` (empty `{}` retains prior concurrency) | `DagRunSummary` (`run_id`, `workflow_name`, `state`, `pending_gates`, `failed_nodes`, `rejected_gate`, `rejection_reason`, `total_nodes`, `completed_nodes`, `executed_waves`, `nodes: DagNodeStatusDto[]`, `checkpoint`, `created_at`, `updated_at`) | `resumeDagRun(runId, req?)` | `resume_dag_run(run_id, *, concurrency=None)` |
| 2 | `GET` | `/v1/engines` | *(none)* | `EngineMatrixReport` (`host_os`, `host_arch`, `default_full_engine`, `default_eco_engine`, `entries: EngineMatrixEntry[]`) | `getEngineMatrix()` | `get_engine_matrix()` |
| 3 | `GET` | `/v1/enclaves/{name}/isolation` | Path param `name` | `EnclaveIsolationReport` (`enclave`, `isolation_level`, `host_capabilities: L3CapabilityProbe`, `preflight: PreflightCheckReport`, `l3_plan: L3IsolationPlan`) | `getEnclaveIsolation(enclave)` | `get_enclave_isolation(enclave)` |
| 4 | `GET` | `/v1/audit/export` | Query `?format=jsonl\|csv&enclave=<name>&limit=<N>` | `AuditExportResponse` (`format`, `count`, `chain_valid`, `head_hash`, `content`) | `exportAudit(query?)` | `export_audit(*, format="jsonl", enclave=None, limit=None)` |
| 5 | `POST` | `/v1/hands/api/invoke` | `InvokeApiHandRequest` (`{ enclave?, hand_id?, request: ApiRequestSpec }`) | `ApiResponseResult` (`hand_id`, `enclave`, `method`, `url`, `status_code`, `headers`, `body_text`, `body_json`, `truncated`, `latency_ms`) | `invokeApiHand(req)` | `invoke_api_hand(request, *, enclave=None, hand_id=None)` |
| 6 | `POST` | `/v1/hands/mcp/call` | `CallMcpHandRequest` (`{ enclave?, hand_id?, server_command?, server_args?, allowed_tools?, mock?, tool_name, arguments? }`) | `McpToolCallResult` (`hand_id`, `tool_name`, `is_error`, `content`, `latency_ms`) | `callMcpHand(req)` | `call_mcp_hand(tool_name, arguments=None, *, ...)` |
| 7 | `POST` | `/v1/hands/desktop/action` | `RunDesktopActionRequest` (`{ enclave?, hand_id?, approved?, use_mock?, action: DesktopAction }`) | `DesktopActionResult` (`hand_id`, `action_kind`, `ok`, `summary`, `windows: DesktopWindowInfo[]`, `data`, `latency_ms`) | `runDesktopAction(req)` | `run_desktop_action(action, *, enclave=None, hand_id=None, approved=None, use_mock=None)` |
| 8 | `POST` | `/v1/license/activate` | `{ license_key: string }` | `LicenseStatusResponse` (`edition`, `valid`, `license_id`, `holder`, `seats`, `issued_at`, `expires_at`, `major_version_cap`, `enabled_features`, `license_path`) | `activateLicense(req)` | `activate_license(license_key)` |
| 9 | `POST` | `/v1/license/verify` | `{ license_key: string }` | `LicenseVerifyResponse` (`valid`, `edition`, `license_id`, `holder`, `seats`, `expires_at`, `enabled_features`, `error`) | `verifyLicense(req)` | `verify_license(license_key)` |
| 10 | `GET` | `/v1/rbac/status` | *(none)* | `RbacStatusResponse` (`enabled`, `mode: "local_uid" \| "bearer_rbac"`, `token_count`, `current_principal`, `current_roles`) | `getRbacStatus()` | `get_rbac_status()` |
| 11 | `POST` | `/v1/rbac/tokens` | `MintRbacTokenRequest` (`{ principal, role, allowed_enclaves?, ttl_secs? }`) | `MintTokenResponse` (`token_id`, `principal`, `role`, `token`, `created_at`, `expires_at`) | `mintRbacToken(req)` | `mint_rbac_token(principal, role="operator", *, allowed_enclaves=None, ttl_secs=None)` |
| 12 | `GET` | `/v1/fleet/nodes` | *(none)* | `FleetSnapshot` (`overflow_mode`, `total_nodes`, `healthy_nodes`, `total_ram_mb`, `used_ram_mb`, `total_active_hands`, `nodes: CloudNodeSpec[]`) | `getFleetSnapshot()` | `get_fleet_snapshot()` |
| 13 | `POST` | `/v1/fleet/nodes` | `RegisterFleetNodeRequest` (`{ node_id, region, endpoint_url, total_ram_mb, used_ram_mb?, active_hands?, max_hands, supported_engines?, health?, labels? }`) | `CloudNodeSpec` (`node_id`, `region`, `endpoint_url`, `total_ram_mb`, `used_ram_mb`, `active_hands`, `max_hands`, `supported_engines`, `health`, `labels`, `last_heartbeat_at`) | `registerFleetNode(req)` | `register_fleet_node(node, ...)` |
| 14 | `DELETE` | `/v1/fleet/nodes/{id}` | Path param `id` | `RemoveFleetNodeResponse` (`removed`, `node_id`) | `removeFleetNode(nodeId)` | `remove_fleet_node(node_id)` |
| 15 | `POST` | `/v1/fleet/plan` | `PlanFleetPlacementRequest` (`{ enclave?, estimated_ram_mb, mode?, preferred_region? }`) | `FleetPlacementDecision` (`target: "local" \| "cloud"`, `selected_node_id`, `selected_endpoint`, `reason`) | `planFleetPlacement(req)` | `plan_fleet_placement(estimated_ram_mb, *, enclave=None, mode=None, preferred_region=None)` |

### 1.4 Official Zero-Dependency SDK Quick Usage

Both official SDKs have **zero third-party runtime dependencies**, support local Unix Domain Sockets (`AF_UNIX` / Bun UDS `fetch`) as well as HTTP + Bearer auth, and enforce 1:1 wire parity with `sahasrad`.

#### TypeScript (`@sahasra/sdk`, `sdk/typescript/`)

```typescript
import { SahasraClient } from '@sahasra/sdk';

const client = new SahasraClient({
  socketPath: `${process.env.HOME}/.sahasra/sahasrad.sock`,
  // Or remote/loopback Team RBAC:
  // baseUrl: 'http://127.0.0.1:8787',
  // bearerToken: process.env.SAHASRA_TOKEN,
});

// 1. Inspect Phase 5 engine capabilities & Phase 6 enclave isolation preflight
const engines = await client.getEngineMatrix();
const isolation = await client.getEnclaveIsolation('supervised-ops');

// 2. Execute an Enclave-governed ApiHand request and export hash-chained audit logs
const apiResp = await client.invokeApiHand({
  enclave: 'work',
  request: { method: 'GET', url: 'http://127.0.0.1:8080/health' },
});
const audit = await client.exportAudit({ format: 'jsonl', enclave: 'work', limit: 50 });

// 3. Resume a checkpointed DAG and plan Cloud Hybrid placement
const resumed = await client.resumeDagRun('dag_01J...', { concurrency: 3 });
const placement = await client.planFleetPlacement({
  enclave: 'work',
  estimated_ram_mb: 512,
  mode: 'cloud_on_pressure',
  preferred_region: 'us-east-1',
});
```

#### Python (`sahasra_sdk`, `sdk/python/`, Python 3.10+ stdlib only)

```python
import asyncio
from sahasra_sdk import AsyncSahasraClient, SahasraClient

# Synchronous client over local 0600 UDS (or base_url + bearer_token)
with SahasraClient(socket_path="~/.sahasra/sahasrad.sock") as client:
    matrix = client.get_engine_matrix()
    isolation = client.get_enclave_isolation("supervised-ops")
    export = client.export_audit(format="csv", enclave="supervised-ops", limit=100)
    assert export.chain_valid

    api_res = client.invoke_api_hand(
        {"method": "GET", "url": "http://127.0.0.1:8080/health"},
        enclave="work",
    )
    decision = client.plan_fleet_placement(
        512,
        enclave="work",
        mode="cloud_on_pressure",
        preferred_region="us-east-1",
    )


# Async client parity + zero-dep AI Agent tool adapters (MCP / OpenAI / Anthropic)
async def main() -> None:
    async with AsyncSahasraClient(base_url="http://127.0.0.1:8787", bearer_token="...") as client:
        rbac = await client.get_rbac_status()
        fleet = await client.get_fleet_snapshot()
        print(rbac.mode, fleet.healthy_nodes)


asyncio.run(main())
```

> [!NOTE]
> `sahasra_sdk.tools` preserves full backward compatibility for the 14 canonical MCP tools (`CANONICAL_TOOL_NAMES`) and expands `EXTENDED_TOOL_NAMES` to 9 optional extended tools (23 total; 8 read-only) by adding 4 Phase 7 tool descriptors: `sahasra_engines_matrix` (read-only), `sahasra_audit_export` (read-only), `sahasra_api_invoke` (network write), and `sahasra_fleet_status` (read-only), exportable to MCP, OpenAI function calling, and Anthropic tool-use schemas.

---

## 2. Windows & macOS Notarized Distribution Guide (Plus Linux & Release CI)

All distribution channels enforce Sahasra's local-first security posture ([`packaging/README.md`](../packaging/README.md)): owner-only state directory (`~/.sahasra` `0700` on Unix; `%USERPROFILE%\.sahasra` user-ACL-restricted on Windows), `0600` control socket (`sahasrad.sock`), strict `umask 0077`, and **zero public TCP listeners by default**.

### 2.1 Windows Distribution (Winget, Scoop, PowerShell Installer, MSI & NSIS)

| Channel | Manifest / Script | Target Architectures & Artifacts | Verification / Usage |
| :--- | :--- | :--- | :--- |
| **Winget (`1.6.0`)** | [`packaging/winget/EazyLee30.Sahasra.yaml`](../packaging/winget/EazyLee30.Sahasra.yaml), [`EazyLee30.Sahasra.installer.yaml`](../packaging/winget/EazyLee30.Sahasra.installer.yaml), [`EazyLee30.Sahasra.locale.en-US.yaml`](../packaging/winget/EazyLee30.Sahasra.locale.en-US.yaml) | `x64` & `arm64`: portable `.zip` (`sahasra.exe`, `sahasrad.exe`), Tauri v2 `.msi`, and NSIS `-setup.exe` (`Scope: user`, `MinimumOSVersion: 10.0.17763.0`) | Replace 64-hex `InstallerSha256` placeholders from `checksums-sha256.txt` before `winget-pkgs` PR; validate with `winget validate --manifest packaging/winget`. |
| **Scoop** | [`packaging/scoop/sahasra.json`](../packaging/scoop/sahasra.json) | `64bit` & `arm64` portable `.zip` exposing `sahasra.exe` & `sahasrad.exe`; `checkver` (GitHub) + `autoupdate` digest extraction from `checksums-sha256.txt` | `scoop install ./packaging/scoop/sahasra.json` |
| **PowerShell Installer** | [`scripts/install.ps1`](../scripts/install.ps1) | Windows PowerShell `5.1` & PowerShell `7+`; auto-detects `windows-x86_64` / `windows-aarch64`; installs to `$env:LOCALAPPDATA\Sahasra\bin` | `pwsh -File ./scripts/install.ps1 -Version 1.0.0 -DryRun` (SHA-256 verified via `Get-FileHash` against `checksums-sha256.txt` with `SHA256SUMS` fallback; `-VerifyChecksum:$false` or `-NoVerifyChecksum` disables). |
| **Sahasra Desk Desktop** | `.github/workflows/release.yml` (`build-desktop`) | `sahasra-desk-<tag>-windows-x86_64.msi` and `sahasra-desk-<tag>-windows-x86_64-setup.exe` (NSIS) | Built via `bun run tauri build --target x86_64-pc-windows-msvc --bundles msi,nsis`. |

### 2.2 macOS Hardened Runtime, Code Signing, Notarization, `launchd` & Homebrew

#### Minimal Hardened Runtime Entitlements ([`packaging/macos/entitlements.plist`](../packaging/macos/entitlements.plist))

Sahasra Desk (`dev.sahasra.desk`), `sahasrad`, and `sahasra` ship with only the minimal Hardened Runtime entitlements required for Tauri v2 `WKWebView` and local loopback/CDP sockets:

| Entitlement Key | Status | Rationale |
| :--- | :---: | :--- |
| `com.apple.security.cs.allow-jit` | **Included (`true`)** | Required by Tauri v2 `WKWebView` / JavaScriptCore JIT under Hardened Runtime. |
| `com.apple.security.cs.allow-unsigned-executable-memory` | **Included (`true`)** | Required by WebKit / JavaScriptCore executable JIT pages under Hardened Runtime. |
| `com.apple.security.network.client` | **Included (`true`)** | Required for outbound local loopback (`127.0.0.1`) control-plane and CDP client connections. |
| `com.apple.security.cs.disable-library-validation` | **Excluded** | Preserves library validation against unsigned `.dylib` injection. |
| `com.apple.security.cs.allow-dyld-environment-variables` | **Excluded** | Blocks `DYLD_INSERT_LIBRARIES` linker injection. |
| `com.apple.security.get-task-allow` | **Excluded** | Debug-only entitlement; rejected by Apple Notary Service. |
| `com.apple.security.files.all` / `automation.apple-events` | **Excluded** | Unneeded broad grants; browser automation runs over local CDP + `0600` UDS. |

#### Developer ID Signing, `xcrun notarytool` & `xcrun stapler` ([`scripts/notarize-macos.sh`](../scripts/notarize-macos.sh))

`scripts/notarize-macos.sh` (Bash 3.2+ compatible) handles inside-out signing of nested Mach-O binaries/dylibs/frameworks and outer `.app`/`.dmg` artifacts with `--force --options runtime --timestamp`, submits via `xcrun notarytool submit --wait`, staples tickets with `xcrun stapler staple` + `validate`, and checks Gatekeeper via `spctl --assess`:

```bash
# 1. Dry-run plan (validates entitlements.plist, zero filesystem mutations; works on macOS or Linux)
./scripts/notarize-macos.sh --dry-run \
  --app "apps/sahasra-desk/src-tauri/target/release/bundle/macos/Sahasra Desk.app" \
  --dmg "dist/sahasra-desk-v1.0.0-darwin-arm64.dmg" \
  --identity "Developer ID Application: Example Org (TEAMID1234)" \
  --keychain-profile "sahasra-notary"

# 2. Local notarization with a stored xcrun notarytool keychain profile
./scripts/notarize-macos.sh \
  --app "apps/sahasra-desk/src-tauri/target/release/bundle/macos/Sahasra Desk.app" \
  --dmg "dist/sahasra-desk-v1.0.0-darwin-arm64.dmg" \
  --identity "Developer ID Application: Example Org (TEAMID1234)" \
  --keychain-profile "sahasra-notary"

# 3. Ad-hoc / unsigned bundle structure fallback (used automatically in CI when Apple secrets are unset)
./scripts/notarize-macos.sh --ad-hoc-verify \
  --app "apps/sahasra-desk/src-tauri/target/release/bundle/macos/Sahasra Desk.app" \
  --dmg "dist/sahasra-desk-v1.0.0-darwin-arm64.dmg"
```

- **CI Secrets & Graceful Fallback**: When `APPLE_CERTIFICATE` (base64 `.p12`) and `APPLE_ID` are configured (alongside `APPLE_CERTIFICATE_PASSWORD`, `APPLE_SIGNING_IDENTITY`, `APPLE_PASSWORD`, `APPLE_TEAM_ID`), `.github/workflows/release.yml` imports the certificate into a temporary keychain, notarizes and staples both `.app` and rebuilt `.dmg`, and deletes the keychain in an `always()` cleanup step. When secrets are unset (forks or dry-run builds), CI falls back cleanly to ad-hoc builds validated by `scripts/notarize-macos.sh --ad-hoc-verify` (checking `Contents/Info.plist` lint & bundle metadata, `Contents/MacOS/` executable, `Contents/Resources/icon.icns`, and `codesign --verify --deep --strict`).
- **macOS `launchd` & Homebrew**:
  - [`packaging/launchd/com.sahasra.daemon.plist`](../packaging/launchd/com.sahasra.daemon.plist): enforces `<key>Umask</key><integer>63</integer>` (decimal `63` = octal `0077`), `RunAtLoad=true`, `KeepAlive.SuccessfulExit=false`, `ThrottleInterval=5`, `ExitTimeOut=15`. Always expand `~` to `$HOME` before `launchctl bootstrap "gui/$(id -u)" ...` because `launchd` does not perform tilde expansion.
  - [`packaging/homebrew/sahasra.rb`](../packaging/homebrew/sahasra.rb): builds `sahasra` + `sahasrad` from workspace source (`Apache-2.0`) with a `brew services` supervision block.

### 2.3 Linux Supervision, Hardened Docker & Multi-OS Release CI

- **Linux `systemd --user`** ([`packaging/systemd/sahasrad.service`](../packaging/systemd/sahasrad.service)): enforces `UMask=0077`, `ProtectSystem=strict`, `ReadWritePaths=%h/.sahasra`, `NoNewPrivileges=yes`, `PrivateTmp=yes`, `KillMode=mixed`, `Restart=on-failure`. Create `~/.sahasra` with `0700` before `systemctl --user enable --now sahasrad.service`.
- **Docker & Compose** ([`packaging/docker/Dockerfile`](../packaging/docker/Dockerfile), [`packaging/docker/docker-compose.yml`](../packaging/docker/docker-compose.yml)): 4-stage `cargo-chef` Rust `1.94.1` build onto `debian:bookworm-slim`, non-root `USER 10001:10001`, `--read-only` root filesystem, `cap_drop: [ALL]`, `no-new-privileges:true`, `umask 0077`, `/run/sahasra` UDS volume, and `/var/lib/sahasra` persistent state volume.
- **Linux Desktop**: Tauri v2 builds `sahasra-desk-<tag>-linux-x86_64.deb` and `sahasra-desk-<tag>-linux-x86_64.AppImage`.
- **Multi-OS Release Pipeline ([`.github/workflows/release.yml`](../.github/workflows/release.yml))**:
  1. `preflight`: runs `scripts/release-check.sh` and `scripts/tests/test_packaging.sh`, and verifies pushed tag parity with `Cargo.toml` (`contents: read`).
  2. `build-cli` (**5-target matrix**): `x86_64-unknown-linux-gnu` (`.tar.gz`), `aarch64-unknown-linux-gnu` (`.tar.gz`, cross-compiled via `gcc-aarch64-linux-gnu`), `x86_64-apple-darwin` (`.tar.gz`), `aarch64-apple-darwin` (`.tar.gz`), and `x86_64-pc-windows-msvc` (`.zip`).
  3. `build-desktop`: macOS `darwin-arm64` & `darwin-x86_64` `.dmg`, Windows `windows-x86_64` `.msi` & `-setup.exe`, Linux `linux-x86_64` `.deb` & `.AppImage`.
  4. `sbom`: runs `cargo metadata --format-version 1 --locked` and generates a validated **CycloneDX `1.5` JSON SBOM** (`sahasra-<tag>-sbom.cdx.json`) plus resolved graph (`sahasra-<tag>-cargo-metadata.json`).
  5. `publish-release` (only job with `contents: write`): produces identical **`checksums-sha256.txt`** and **`SHA256SUMS`** manifests, verifies every file with `sha256sum -c`, and publishes via `softprops/action-gh-release@v2` (supports `workflow_dispatch` dry-runs with `publish_release=false`).

---

## 3. Phase 5 Multi-Engine Matrix & Phase 7 Multi-Kind Hands Guide

### 3.1 6-Engine Capability Matrix (`GET /v1/engines`)

Implemented in [`crates/sahasra-runtime/src/engine_matrix.rs`](../crates/sahasra-runtime/src/engine_matrix.rs), `probe_engine_matrix` inspects the host environment without spawning browser processes or mutating process env vars and returns all 6 engines in deterministic order:

| Order | `engine_id` | `engine_mode` | `built_in` | `byob_agpl_external` | License | Zero-Restart Takeover | Planning Class (`cold_start_class`)* | Discovery & Honest Notes |
| :-: | :--- | :---: | :---: | :---: | :--- | :---: | :--- | :--- |
| 1 | `native_http_eco` | `eco` | **Yes** | No | `Apache-2.0` | No | `<5ms / ~2 MiB RSS` | Built-in pure-Rust native HTTP/API Eco surface (`engine: null`); always `available: true` with zero external browser binary. |
| 2 | `chromium` | `full` | No | No | `BSD-3-Clause` | **Yes** | `~400-900ms / ~120-250 MiB RSS` | Full CDP engine (`SAHASRA_CHROMIUM_BIN`, config override, standard paths, `PATH`). Also provides the **`R-11` Lite Profile Eco fallback** when no native Eco browser is installed. |
| 3 | `obscura` | `eco` | No | No | `Apache-2.0` | No | `~20-60ms / ~15-35 MiB RSS` | Preferred lightweight Rust headless Eco browser (`SAHASRA_OBSCURA_BIN` or `PATH`). |
| 4 | `moli` | `eco` | No | No | `MIT/Apache-2.0` | No | `~25-80ms / ~20-45 MiB RSS` | Lightweight Rust structure-first headless Eco browser (`SAHASRA_MOLI_BIN` or `PATH`). |
| 5 | `lightpanda` | `eco` | No | **Yes** | `AGPL-3.0-only` | No | `~30-100ms / ~25-60 MiB RSS` | **Out-of-process BYOB external Eco engine** (`SAHASRA_LIGHTPANDA_BIN` or `PATH`); never bundled, vendored, or statically/dynamically linked into Sahasra. |
| 6 | `camoufox` | `full` | No | No | `MPL-2.0` | **Yes** | `~500-1100ms / ~150-300 MiB RSS` | Optional Firefox/Gecko-based Full engine discovered from `PATH` (`camoufox` / `camoufox.exe`). |

\* *Note: `cold_start_class` strings are operator capacity-planning hints emitted by `EngineMatrixEntry`, **not** live benchmark measurements. See Section 6 for real hardware-measured Chromium/Eco numbers (including the `673 MiB` live Chromium process-tree BSD `ps` RSS `FAIL` in `BG-02`).*

**Honest Default Precedence & AGPL Isolation Boundary**:
- **`default_eco_engine`**: selects strictly in order **`obscura` > `moli` > `lightpanda` > `native_http_eco`**. If no external Eco browser binary is installed, `native_http_eco` guarantees an always-available Apache-2.0 Eco path.
- **`default_full_engine`**: `"chromium"` when Chromium/Chrome is discovered; otherwise `"none"` (an installed `camoufox` binary is reported as available for explicit selection without silently replacing Chromium as `default_full_engine`).
- **Strict AGPL Boundary**: `cargo-deny` v2 ([`deny.toml`](../deny.toml)) forbids all AGPL/GPL/LGPL crates across the workspace. `lightpanda` (`byob_agpl_external: true`) is strictly user-supplied out-of-process over CDP WebSocket.

**Native HTTP Eco form validation.** For static HTML forms, button activation and implicit Enter submission check constraints before creating a GET or POST request. A failed check returns a protocol error naming the control and leaves the current page open so the value can be corrected. Field values are omitted from errors.

- Required checks cover text inputs, textareas, selects, checkbox checkedness, radio groups, and file selections. The checks use current values and selections, including HTML defaults and resets. Disabled controls and controls in disabled fieldsets are skipped, with the usual first-legend exception. Readonly inputs and textareas are skipped. An unnamed control can block validation, and a selected disabled option can satisfy a required select while being omitted from the submitted fields.
- Text length checks apply to edits and count UTF-16 code units. Email checks support single and comma-separated addresses. URL field checks support ordinary ASCII HTTP and HTTPS addresses. Number checks cover `min`, `max`, and `step` (including `any`) for plain decimals of magnitude at most 10⁹ with up to six fractional digits.
- Active HTML `pattern` checks, unsupported URL and numeric formats, nonempty date/time values, and named range or color values produce a protocol error when native validation is enabled. Use a full browser for forms that depend on JavaScript or browser-specific controls.
- A form's `novalidate` or the activated submitter's `formnovalidate` skips these checks. GET and POST encoding and the existing outbound URL policy still apply.

**Native HTTP Eco multipart forms.** A static POST form or submitter can select `multipart/form-data`. Upload selects readable regular local files explicitly supplied by the caller. A `multiple` input sends each selected file as a separate part with the same field name. An optional unselected file input sends an empty file part. GET and the other POST encodings retain their filename-only behavior.

- Selection is kept in memory and uses the bytes read at the time of Upload. Snapshots show basenames. Reset, document replacement, and Hand closure discard the affected selections.
- Limits are 4 MiB per file, 8 MiB and 32 selected files per Hand, and 12 MiB per encoded multipart body. One multipart submission per Hand may be in flight. Directory uploads, symlink file entries, and file-bearing multipart from inline frames are unsupported. File parts use `application/octet-stream`.
- A body carrying selected files can go to the active document's HTTPS origin, or its literal-loopback HTTP origin over a direct connection. A redirect that retains the body must meet the same restriction. Each outbound hop still runs through the existing URL policy.

### 3.2 Phase 7 Multi-Kind Hands (`ApiHand`, `McpHand`, `DesktopHand`) & Phase 4 Hybrid DAGs

#### 1. `ApiHand` (`POST /v1/hands/api/invoke`, [`crates/sahasra-runtime/src/api_hand.rs`](../crates/sahasra-runtime/src/api_hand.rs))

Lightweight non-browser Hand (`HandKind::Api`) for structured HTTP/1.1 REST JSON and GraphQL requests (`GET`, `POST`, `PUT`, `PATCH`, `DELETE`, `HEAD`) governed by Enclave network rules:
- **Fail-Closed Evaluation Order**:
  1. Validates URL scheme (`http://` or `https://`) and non-empty host.
  2. Evaluates `DomainFilter::check_host` (wrapping `NetworkPolicyEvaluator` `allow_domains` / `deny_domains`) **before opening any outbound socket**, returning `SahasraError::NetworkBlocked` on denial.
  3. Checks TLS transport boundary (see note below).
  4. Serializes GraphQL (`{"query": ..., "variables": ...}` when `graphql_query` is set) or JSON `body` (auto-attaching `Content-Type: application/json` if absent).
  5. Executes under a single monotonic end-to-end deadline (`DEFAULT_API_TIMEOUT_MS = 30_000 ms`, configurable via `timeout_ms`) and streams bounded response chunks (`DEFAULT_API_MAX_RESPONSE_BYTES = 2 MiB`, hard-clamped to `HARD_CAP_API_MAX_RESPONSE_BYTES = 8 MiB`). Sets `truncated: true` if bytes exceeded the cap and performs best-effort JSON parsing into `body_json` only when `content-type` indicates JSON and `!truncated`.
- **Honest Direct HTTPS Boundary**: Direct `https://` TLS transport is deliberately **not** compiled into the minimal HTTP/1.1 `ApiHand` client; calling `https://...` directly returns a clean `SahasraError::ProtocolError` instructing callers to route HTTPS requests through an Enclave TLS proxy.

#### 2. `McpHand` (`POST /v1/hands/mcp/call`, [`crates/sahasra-runtime/src/mcp_hand.rs`](../crates/sahasra-runtime/src/mcp_hand.rs))

Enclave-governed bridge (`HandKind::Mcp`) allowing Sahasra workflows to call tools exposed by external MCP servers:
- **Transport (`StdioMcpTransport`)**: speaks newline-delimited JSON-RPC 2.0 (`protocolVersion: "2024-11-05"`) for `initialize`, `tools/list`, and `tools/call`. Spawns the server subprocess with `kill_on_drop(true)`, piped `stdin`/`stdout`, suppressed `stderr`, per-request deadlines (`DEFAULT_MCP_REQUEST_TIMEOUT_MS = 15_000 ms`), and a bounded line reader strictly capped at **`MAX_MCP_LINE_BYTES = 1 MiB` (`1_048_576` bytes)** to prevent unbounded memory DoS. Unsolicited notifications and non-matching JSON-RPC IDs are ignored safely.
- **Fail-Closed Policy & Allowlist**:
  - `EnclavePolicyMode::HumanOnly` rejects both subprocess spawning (`from_stdio_config`) and all operations (`initialize`, `list_tools`, `call_tool`) with `SahasraError::PolicyDenied`.
  - Non-empty `allowed_tools` is **strictly fail-closed**: `list_tools` filters advertised tools to the allowlist, and `call_tool` rejects unlisted or empty tool names with `PolicyDenied` / `InvalidConfig` before touching the transport.
- **Deterministic Testing (`MockMcpTransport`)**: setting `mock: true` on `POST /v1/hands/mcp/call` (or injecting `MockMcpTransport` directly) enables repeatable offline CI and tool-contract tests without spawning external processes.

#### 3. `DesktopHand` (`POST /v1/hands/desktop/action`, [`crates/sahasra-runtime/src/desktop_hand.rs`](../crates/sahasra-runtime/src/desktop_hand.rs))

Supervised OS desktop GUI inspection and input Hand supporting six `DesktopAction` variants (tagged on `kind`): `list_windows`, `focus_window`, `click`, `type_text`, `press_key`, and `read_accessibility_tree`.
- **Enclave Policy Gating (Evaluated Before Backend Execution)**:
  1. `EnclavePolicyMode::HumanOnly` denies every caller other than `CallerSource::HumanLocal` (`PolicyDenied`).
  2. `EnclavePolicyMode::HumanOnly` denies mutating actions (`click`, `type_text`, `press_key`) against any live OS backend (`is_live_os_backend() == true`).
  3. `EnclavePolicyMode::Supervised` denies mutating actions whenever `approved == false`, requiring explicit human approval.
- **Fail-Closed Live OS Backend (`OsDesktopBackend`)**:
  - Defaults to **`allow_live_os_mutations = false`**, immediately denying `click`, `type_text`, `press_key`, and `focus_window` with `PolicyDenied` without spawning any OS process.
  - On macOS, read-only inspection (`list_windows` and depth-clamped `0..=16` `read_accessibility_tree`) runs bounded 5-second JavaScript for Automation (JXA) `osascript` probes against `System Events`, classifying TCC Accessibility/Automation denials (`1002`, `-1743`, `-25211`) cleanly into `SahasraError::PolicyDenied`.
  - Even when `allow_live_os_mutations = true` on macOS, `guard_live_mutation_macos` verifies Accessibility permission and returns an honest `ProtocolError` stating that live OS GUI mutations require a dedicated native CoreGraphics/Accessibility input driver rather than uncontrolled `osascript` injection. Non-macOS live OS actions return a clean platform `ProtocolError`.
- **Deterministic Testing (`MockDesktopBackend`)**: passing `use_mock: true` executes against an in-memory stateful desktop model (window list, focus tracking, recorded clicks/keystrokes, depth-truncated accessibility trees) while still enforcing all Enclave policy gates.

#### 4. Phase 4 Hybrid Workflow DAGs ([`examples/dags/release-audit.toml`](../examples/dags/release-audit.toml))

Sahasra's `petgraph` DAG engine combines parallel Browser Hands, CLI Hands, upstream dependency waves, persisted checkpoints, and human `approval_gate` nodes:

```bash
# Run the 4-wave release audit workflow (pauses at Wave 3 `release_signoff`)
sahasra dag run examples/dags/release-audit.toml

# Inspect wave progress and pending approval gates
sahasra dag status <RUN_ID>

# Approve the human gate (or pass --reject) and execute Wave 4
sahasra dag approve <RUN_ID> --node release_signoff \
  --note "Verified release page, release-check JSON, Cargo graph, and SHA-256 sums"

# Or resume a checkpointed DAG directly via the Phase 4-7 resume endpoint
curl --unix-socket ~/.sahasra/sahasrad.sock -X POST \
  http://localhost/v1/dags/runs/<RUN_ID>/resume \
  -H 'Content-Type: application/json' -d '{"concurrency":3}'
```

---

## 4. Phase 6 Honest L1/L2/L3 Isolation & Tamper-Evident SHA-256 Audit Chain

### 4.1 Honest L1/L2/L3 Capability Probing & Platform Boundaries (`GET /v1/enclaves/{name}/isolation`)

Implemented in [`crates/sahasra-net/src/l3_isolation.rs`](../crates/sahasra-net/src/l3_isolation.rs) (ADR-007), Sahasra probes host capabilities without root privileges (`probe_l3_isolation_capabilities`) by inspecting `PATH` (`nft`, `unshare`, container runtimes `orb`, `colima`, `docker`, `podman`) and, on Linux, `/proc/sys/kernel/unprivileged_userns_clone` + `/proc/sys/user/max_user_namespaces`.

| Level / Backend | Platform | `kernel_enforcement_ready` | Mechanism & Honest Guarantees / Limitations |
| :--- | :--- | :---: | :--- |
| **`l1`** (Application Proxy) | macOS, Linux, Windows | No | Cooperative browser proxy flags + Enclave `LoopbackProxyServer` domain allow/deny & metadata audit. Does **not** stop binaries ignoring `HTTP_PROXY`. |
| **`l2`** (Hardened Browser + Proxy) | macOS, Linux, Windows | No | Enforces bound loopback proxy, remote DNS (`--host-resolver-rules=MAP * ~NOTFOUND , EXCLUDE 127.0.0.1`), WebRTC non-proxied UDP blocking, Fail-Closed upstream proxy gates, and `strict_isolation` cache bypass. Still cooperative for non-browser binaries. |
| **`l3_linux`** (`linux_net_ns_nftables`) | **Linux** | **Yes** *(when `unshare`, `nft`, and unprivileged userns are available; else requires scoped `CAP_NET_ADMIN` helper)* | Unprivileged user/network namespace (`unshare --user --map-root-user --net --mount-proc --`) paired with a generated default-drop `table inet sahasra_<enclave>` `nftables` `output` chain (`policy drop`, `ct state established,related accept`, drops TCP/UDP port `53`, allows **only** `oifname "lo"` to the exact loopback proxy IP/port, drops all remaining UDP/QUIC/STUN, drops cross-family IPv4/IPv6 fallback, drops `oifname != "lo"`). |
| **`l3_container`** | macOS, Linux, Windows *(with `orb`, `colima`, `docker`, or `podman`)* | Container/VM boundary | Hard egress containment via `--network=none` container or micro-VM bridged exclusively to Sahasra's UDS/loopback proxy. Recommended hard-containment option on macOS and Windows. |
| **macOS Native Advisory** (`mac_os_network_extension`) | **macOS** | **`false`** *(never falsely claimed active)* | macOS lacks unprivileged Linux network namespaces. Native kernel blocking requires an **Apple-entitled, notarized Network Extension** (`NEFilterDataProvider` / `NETransparentProxyProvider`, `requires_apple_entitlement: true`). Sahasra emits an auditable advisory `pf` anchor (`com.sahasra.enclave.<sanitized>`) and 4 declarative `LeakCheckAssertion`s (`dns_leak`, `webrtc_non_proxied_udp`, `ipv6_fallback`, `direct_egress_bypass`), never auto-applies `pf` rules, and guides operators to `l3_container` or explicit `l2`. |
| **Windows Native Advisory** (`windows_wfp`) | **Windows** | **`false`** | Native kernel egress containment requires a signed Windows Filtering Platform (WFP) callout/sublayer provider at `FWPM_LAYER_ALE_AUTH_CONNECT_V4/V6`. Operators should use `l3_container` (Docker/WSL2 `--network=none`) or explicit `l2`. |

### 4.2 Six Fail-Closed Network Preflight Invariants (`PreflightCheckReport`)

Every `GET /v1/enclaves/{name}/isolation` call (and launch preflight via `verify_enclave_network_preflight`) evaluates 6 deterministic checks (`pass` / `warn` / `fail`, with `into_result()` failing closed on any `fail`):

1. **`host_isolation_level`**: validates requested `isolation_level` against `HostIsolationReport` with **zero silent downgrade** (e.g., requesting `l3_linux` on macOS fails immediately with remediation guidance to switch to `l3_container` or `l2`).
2. **`strict_isolation_cache`**: proves `strict_isolation = true` unconditionally forces `effective_shared_asset_cache() == false` even if `shared_asset_cache = true` was configured.
3. **`loopback_proxy_addr`**: confirms any proxy address is strictly loopback (`127.0.0.0/8` or `::1`) with a non-zero port, and requires one for `RoutingMode::Proxy`, `L2`/`L3*`, or `strict_isolation = true`.
4. **`webrtc_non_proxied_udp`**: confirms `disable_non_proxied_udp = true` emits both `--force-webrtc-ip-handling-policy=disable_non_proxied_udp` and `--enforce-webrtc-ip-permission-check` (hard `fail` in hardened modes; `warn` in `L1` Direct).
5. **`remote_dns_safety`**: confirms Chromium emits `--host-resolver-rules=MAP * ~NOTFOUND , EXCLUDE 127.0.0.1` in hardened modes and validates `upstream_proxy_ref` uses pure `vault://...` indirection (rejecting plaintext proxy URLs, inline credentials, and local-DNS-leaking `socks5://`).
6. **`fail_closed_enforcement`**: in `RoutingMode::Proxy`, confirms valid `vault://` `upstream_proxy_ref`, bound loopback proxy, and verified Fail-Closed blocking in `NetworkPolicyEvaluator` whenever upstream is missing or unhealthy.

### 4.3 Tamper-Evident FIPS 180-4 SHA-256 Audit Chain (`GET /v1/audit/export`)

Implemented in [`crates/sahasra-vault/src/audit_export.rs`](../crates/sahasra-vault/src/audit_export.rs) with pure safe Rust (zero `unsafe`, zero external hash crate):

- **Cryptographic Hash Chain Construction (`build_hash_chain`)**:
  - Anchors `sequence == 0` to `GENESIS_PREV_HASH` (`0000...0000`, 64 hex zeros).
  - Computes each `SignedAuditEntry.entry_hash` via FIPS 180-4 SHA-256 over a domain-separated, big-endian length-prefixed canonical preimage: `b"sahasra-audit-chain-v1\0"` || `sequence` || `prev_hash` || `id` || `timestamp` (UTC RFC 3339 nanoseconds) || `enclave` || `hand_id` (tagged `0x00`/`0x01`) || `actor` || `action` || `outcome` || sorted-key canonical JSON of redacted `metadata`.
- **Idempotent Metadata-Only Secret Redaction (`redact_audit_metadata` -> `[REDACTED]`)**:
  - Redacts any JSON object key whose lowercased, hyphen-normalized name contains any of 19 sensitive indicators: `password`, `passwd`, `secret`, `token`, `cookie`, `authorization`, `api_key`, `apikey`, `private_key`, `privatekey`, `credential`, `totp`, `otp`, `session_id`, `sessionid`, `local_storage`, `localstorage`, `bearer`, `passphrase`.
  - Scrubs inline credentials inside string values: `Bearer <token>`, `Basic <b64>`, and URL userinfo (`://user:pass@` -> `://[REDACTED]@`).
  - Applied before hashing and re-applied idempotently on export so JSONL and CSV exports round-trip cleanly through verification.
- **Export Formats & Tamper Verification**:
  - **`format=jsonl`**: compact newline-delimited `SignedAuditEntry` JSON (`\n` per entry).
  - **`format=csv`**: strict RFC 4180 CSV (`\r\n` endings) with 11 columns: `sequence,id,timestamp,enclave,hand_id,actor,action,outcome,metadata_json,prev_hash,entry_hash`.
  - **Verification (`verify_hash_chain` & `verify_hash_chain_with_summary`)**: detects all 6 `ChainTamperKind` classes—`genesis_mismatch`, `sequence_gap_or_reorder`, `prev_hash_mismatch`, `entry_hash_mismatch`, and (against a detached `AuditChainSummary` checkpoint to defeat tail truncation) `summary_count_mismatch` and `summary_head_hash_mismatch`.

---

## 5. Commercial Control Plane (Pro / Team / Cloud Hybrid), RBAC & Fleet Guide

### 5.1 4-Tier Open-Core Ladder & All 15 `CommercialFeature` Gates

Defined in [`crates/sahasra-core/src/commercial.rs`](../crates/sahasra-core/src/commercial.rs), Sahasra follows a strictly **zero-crippled Community Edition** Open-Core ladder (`community < pro < team < cloud_hybrid`):

| Edition (`snake_case`) | Pricing Model | `CommercialFeature` (`snake_case`) | Capability Description |
| :--- | :--- | :--- | :--- |
| **`community`** | Free (`Apache-2.0`) | `core_runtime` | Local `sahasrad` Runtime Supervisor, RAM Governor, and Hand lifecycle engine |
| **`community`** | Free (`Apache-2.0`) | `cli_and_tui` | Single-binary `sahasra` CLI and Ratatui terminal dashboard (`sahasra top`) |
| **`community`** | Free (`Apache-2.0`) | `local_enclave_and_swarm` | Local isolated Enclaves, CoW profile cloning, and local Swarm concurrency |
| **`community`** | Free (`Apache-2.0`) | `standard_mcp` | Agent-agnostic MCP server (`stdio` & local HTTP) with Enclave safety boundaries |
| **`community`** | Free (`Apache-2.0`) | `open_source_drivers` | Pluggable `BrowserDriver` support for Chromium and BYOB open-source engines |
| **`pro`** | $49–$99 buy-once | `desk_advanced_swarm_grid` | Advanced Control Deck multi-pane Swarm Grid layouts, filters, and presets |
| **`pro`** | $49–$99 buy-once | `semantic_multi_window_sync_pro` | Pro semantic Human Multi-Cursor broadcast workflows with vault templates and jitter |
| **`pro`** | $49–$99 buy-once | `network_audit_replay` | Offline network metadata audit timeline inspection and session replay |
| **`pro`** | $49–$99 buy-once | `vault_encrypted_backup_and_templates` | AEAD-encrypted Enclave backup bundles and reusable workspace templates |
| **`team`** | $19–$39/seat/mo | `team_policy_templates_and_approvals` | Organization-wide Enclave policy templates and multi-reviewer approval workflows |
| **`team`** | $19–$39/seat/mo | `central_compliance_audit_sink` | Centralized compliance audit log export (SIEM / OTLP / immutable archive) |
| **`team`** | $19–$39/seat/mo | `rbac_isolation` | Role-based access control across shared team Enclaves and agent principals |
| **`team`** | $19–$39/seat/mo | `strict_policy_enforcement` | Mandatory non-overridable enterprise policy enforcement across managed nodes |
| **`cloud_hybrid`** | Usage-based | `cloud_hand_pool_overflow` | Elastic overflow of burst Swarm Hands onto usage-billed cloud worker pools |
| **`cloud_hybrid`** | Usage-based | `remote_live_takeover` | Low-latency authenticated remote Zero-restart Takeover for cloud-hosted Hands |

### 5.2 Offline Ed25519 Licensing (`SAHASRA-LIC-V1`) & `LicenseKeyRing` Rotation

- **Zero Phone-Home Verification**: License tokens use the single-line portable format `SAHASRA-LIC-V1.<key_id>.<payload_b64>.<signature_b64>` (URL-safe base64 no-pad). Signatures are verified strictly offline with `ed25519_dalek::VerifyingKey::verify_strict` over canonical signing input `SAHASRA-LIC-V1.<key_id>.<payload_b64>`. Private signing keys are never shipped in the repository or binaries.
- **DoS & File Hygiene Guards**: Rejects encoded payloads exceeding `MAX_LICENSE_PAYLOAD_B64_LEN` (`24_576` bytes) and license files exceeding `MAX_LICENSE_FILE_BYTES` (`65_536` bytes); `save_license_file` enforces `0600` Unix permissions on creation and overwrite.
- **Multi-Key Rotation (`LicenseKeyRing`)**: Maps validated `key_id` values (`1..=64` ASCII alphanumeric / `-` / `_`) to trusted 32-byte Ed25519 verifying keys in deterministic order (`DEFAULT_LICENSE_KEY_ID = "sahasra-prod-2026-v1"` preloaded via `with_default_key()`, plus `register_key`, `register_key_b64`, and `remove_key` for seamless rotation).
- **Entitlement Claims (`LicenseClaims`)**: Encodes `license_id`, `edition`, `holder`, `seats` (`>= 1`), `issued_at`, optional `expires_at`, optional explicit `allowed_features` subset, and optional perpetual `major_version_cap` for buy-once Pro keys.
- **Control Plane & CLI**: Verify offline without mutating state via `POST /v1/license/verify` (or `sahasra license verify <KEY_OR_PATH>`); activate via `POST /v1/license/activate`; inspect active entitlements via `GET /v1/license` (or `sahasra license status`).

### 5.3 Team RBAC & Constant-Time SHA-256 Bearer Tokens

Implemented in [`crates/sahasra-core/src/rbac.rs`](../crates/sahasra-core/src/rbac.rs) and exposed at `GET /v1/rbac/status` and `POST /v1/rbac/tokens`:

- **4-Role Hierarchical Ladder**: **`viewer` (`0`) < `operator` (`1`) < `admin` (`2`) < `owner` (`3`)**. Higher roles inherit all permissions of lower roles (`role.grants(permission)`).
- **All 15 `RbacPermission` Gates**:

| Minimum Role | Permissions (`snake_case`) | Scope |
| :--- | :--- | :--- |
| **`viewer`** | `read_hands`, `read_enclaves`, `read_audit`, `read_fleet`, `read_license` | Read-only inspection of Hands, Enclaves, audit logs, fleet capacity, and license status. |
| **`operator`** | `manage_hands`, `takeover_hand`, `run_dag`, `approve_dag`, `multi_cursor_sync` | Hand execution, Zero-restart Takeover, DAG runs/approvals, and Multi-Cursor sync. |
| **`admin`** | `manage_enclaves`, `export_audit`, `manage_fleet`, `manage_license`, `manage_tokens` | Enclave governance, compliance audit export, fleet node registration, license activation, and bearer token minting/revocation. |
| **`owner`** | *(all 15 permissions — full unrestricted control)* | Organization owner super-role. |

- **Token Security & Auth Modes**:
  - `ApiTokenRecord::from_plaintext_token` hashes every plaintext secret immediately with pure-Rust FIPS 180-4 `sha256_hex` and discards the plaintext secret (the plaintext token is returned **once** at mint time in `MintTokenResponse.token`).
  - `BearerTokenAuthProvider::authenticate_at` scans **every** stored token digest without early exit using constant-time XOR-folding (`ct_eq` guarded with `std::hint::black_box`), enforces revocation (`revoked`) and expiry (`expires_at`), and checks per-token `allowed_enclaves` allowlists (empty or `["*"]` grants all enclaves).
  - **`local_uid` vs `bearer_rbac` modes**: `BearerTokenAuthProvider::community_fallback()` supports zero-friction local single-user UDS operation (`local_uid`) when no tokens are registered; `BearerTokenAuthProvider::team_strict()` enforces mandatory bearer authentication (`bearer_rbac`) with zero unauthenticated fallback.
  - **`RbacPolicyHook<H>`**: decorates `DefaultPolicyHook` to verify `RbacPermission` (`ListEnclave -> read_enclaves`, `CreateHand/Navigate/ExecuteAction -> manage_hands`, `Takeover -> takeover_hand`, `MultiCursorSync -> multi_cursor_sync`) before delegating to Enclave policy rules.

### 5.4 Cloud Hybrid Fleet Scheduler (`CloudOverflowScheduler`)

Implemented in [`crates/sahasra-core/src/fleet.rs`](../crates/sahasra-core/src/fleet.rs) and exposed at `GET /v1/fleet/nodes`, `POST /v1/fleet/nodes`, `DELETE /v1/fleet/nodes/{id}`, and `POST /v1/fleet/plan`:

- **Health & Schedulability (`CloudNodeHealth`)**: Ordered `healthy < degraded < draining < offline`. Only `healthy` and `degraded` nodes are schedulable (`is_schedulable() == true`); `can_accept(estimated_ram_mb)` further requires `total_ram_mb > 0`, `available_hand_slots() > 0`, and `available_ram_mb() >= estimated_ram_mb`.
- **Three Overflow Modes (`OverflowMode`)**:
  - `local_only`: places locally if `current_ram_mb + estimated_ram_mb <= max_ram_mb`; otherwise returns `SahasraError::RamBudgetExceeded`.
  - `cloud_on_pressure`: places locally while within local RAM budget; when projected local RAM exceeds `max_ram_mb`, requires `CommercialFeature::CloudHandPoolOverflow` via `EntitlementGate::require` and overflows to the top-ranked cloud node (or returns `RamBudgetExceeded` if fleet capacity is exhausted).
  - `cloud_only`: unconditionally requires `CommercialFeature::CloudHandPoolOverflow` and places on the top-ranked cloud node (`InvalidConfig` if no fleet nodes are registered; `RamBudgetExceeded` if none can fit the Hand).
- **Deterministic 4-Tuple Placement Ranking (`select_from_nodes`)**: Eligible nodes are ranked ascending by:
  1. **`health`**: `healthy` before `degraded`.
  2. **`region_rank`**: `0` if `node.region == preferred_region`, else `1`.
  3. **`utilization_bps()`**: peak of RAM and Hand-slot utilization in pure integer `u128` basis points (`0..=10_000`, zero floating point, clamped to `10_000` on zero/over-committed capacity): `min(10_000, max(used_ram_mb * 10_000 / total_ram_mb, active_hands * 10_000 / max_hands))`.
  4. **`node_id`**: ascending lexicographical tie-breaker for 100% deterministic placement.

---

## 6. Honest `BG-01`..`BG-07` Live Measurement Summary (§4.1 Iron Rule)

Every figure in this section is reproduced **verbatim** from [`benchmarks/results/v0.2.0-mvp/bg01-07.md`](../benchmarks/results/v0.2.0-mvp/bg01-07.md).

### 6.1 Recorded Run Metadata & Gate Verdict

| Field | Recorded Value |
| :--- | :--- |
| **Mode** | `live-daemon` (connected to live `sahasrad v0.1.0`, `edition=community`, `active_hands=0`) |
| **Overall Status** | **FAIL** (**7 total gates**: **5 PASS** / **1 WARN** / **1 FAIL** / **0 SKIP**) |
| **Schema Version** | `1` |
| **Git SHA** | `7935e99e074a` |
| **Measured At** | `2026-12-02T13:38:33.149Z` |
| **Host OS & Arch** | `darwin 27.0.0` (`arm64`) |
| **Hardware** | `10` CPUs · `24576 MiB` RAM |
| **Bun Version** | `1.3.11` |

| Gate | Name | Primary Milestone | Status | Checks (P/W/F/S) | Duration (ms) |
| :--- | :--- | :---: | :---: | :---: | ---: |
| **`BG-01`** | Cold Start Latency | `v0.4.0-rc` | **PASS** | `3/0/0/0` | `2240.95` |
| **`BG-02`** | Concurrent Hand Memory & RAM Governor | `v0.4.0-rc` | **FAIL** | `4/0/1/0` | `1195.87` |
| **`BG-03`** | Session Resume — Hibernation & Wake Cycle | `v0.4.0-rc` | **PASS** | `6/0/0/0` | `2501.07` |
| **`BG-04`** | AXTree Token Compression & Delta Diff | `v0.4.0-rc` | **PASS** | `4/0/0/0` | `462.39` |
| **`BG-05`** | Zero-restart Takeover Frame Rate & Pause/Resume Latency | `v0.2.0-mvp` | **WARN** | `2/1/0/1` | `930.89` |
| **`BG-06`** | Engine Migration Fidelity Matrix (`Eco <-> Full`) | `v0.4.0-rc` | **PASS** | `4/0/0/0` | `3799.27` |
| **`BG-07`** | Proxy Enclave Leak Detection, Fail-Closed & Audit Overhead | `v0.5.0` | **PASS** | `3/0/0/3` | `9.44` |

### 6.2 Complete Verbatim Per-Metric Table (All 32 Sub-Checks)

| Gate | Metric | Measured | Target | Warn | Unit | Status | Verbatim Recorded Context |
| :--- | :--- | ---: | :---: | :---: | :--- | :---: | :--- |
| `BG-01` | `chromium_cdp_ready_p95_ms` | `271.29` | `<= 1500` | `<= 1200` | ms | **PASS** | Live `POST /v1/hands` cold Chromium spawn + CDP page-target ready latency |
| `BG-01` | `eco_speedup_ratio` | `485.31` | `>= 3` | `>= 3.5` | x | **PASS** | Full P50 `256.34 ms` vs Eco P50 `0.53 ms` across 5 live cold spawns |
| `BG-01` | `first_snapshot_p95_ms` | `304.82` | `<= 2500` | `<= 2000` | ms | **PASS** | Live `createHand` + `navigate(/docs)` + first full AXTree snapshot latency |
| **`BG-02`** | **`single_hand_delta_rss_mb`** | **`673`** | **`<= 350`** | `<= 250` | MiB | **FAIL** | Hand `rss_mb=673` (`pid=75386`); daemon `total_rss_mb 0 -> 672` (`max_ram_mb=2048`) |
| `BG-02` | `governor_overshoot_pct` | `0` | `<= 15` | `<= 10` | % | **PASS** | `used_mb=1346 -> 679`, `limit_mb=2048`, `watermark=normal->normal`, `evicted_hands=[h15]` |
| `BG-02` | `governor_response_ms` | `102.04` | `<= 5000` | `<= 3000` | ms | **PASS** | Live `POST /v1/governor/enforce` across `dry_run` (`0 ms`) and live eviction (`force_target_mb=673`, `107 ms` reported, `evicted_hands=[h15]`; initial `0/2048 MiB`, `1354 -> 679 MiB`) |
| `BG-02` | `eco_to_full_rss_ratio_pct` | `0.3` | `<= 35` | `<= 30` | % | **PASS** | Eco `2 MiB` (`engine=obscura`) vs Full `673 MiB` on `/stress` |
| `BG-02` | `oom_kills` | `0` | `= 0` | — | count | **PASS** | Zero OOM kills observed |
| `BG-03` | `hibernated_child_processes` | `0` | `= 0` | — | count | **PASS** | Max residual child browser processes across 10 hibernated checkpoints |
| `BG-03` | `hibernated_child_rss_mb` | `0` | `= 0` | — | MiB | **PASS** | Max residual child RSS reported by `POST /v1/hands/{id}/hibernate` across 10 checkpoints |
| `BG-03` | `resume_full_p95_ms` | `300.08` | `<= 2500` | `<= 2000` | ms | **PASS** | Live `POST /v1/hands/{id}/resume` (`from_hibernate`) + full snapshot latency |
| `BG-03` | `resume_eco_p95_ms` | `0.64` | `<= 800` | `<= 600` | ms | **PASS** | Live Eco engine `POST /v1/hands/{id}/resume` (`from_hibernate`) + full snapshot latency |
| `BG-03` | `cookie_url_recovery_pct` | `100` | `= 100` | — | % | **PASS** | Measured across 5 hibernate/wake rounds on `/checkout?step=mfa` |
| `BG-03` | `local_storage_recovery_pct` | `100` | `= 100` | — | % | **PASS** | Measured across 5 checkpointed hibernate/wake rounds |
| `BG-04` | `axtree_token_reduction_pct` | `98.09` | `>= 60` | `>= 65` | % | **PASS** | Mean across 4 live fixture pages vs unpruned fixture AXTree baseline (`approx-bpe-4char-offline`) |
| `BG-04` | `raw_html_token_reduction_pct` | `90.83` | `>= 85` | `>= 88` | % | **PASS** | Mean across 4 live fixture pages vs raw HTML (`static-docs` `-91.32%`, `interactive-spa` `-86.9%`, `auth-checkout` `-89.97%`, `high-dom-stress` `-95.14%`) |
| `BG-04` | `delta_diff_reduction_pct` | `75.72` | `>= 70` | `>= 75` | % | **PASS** | Mean post-interaction delta diff reduction across 4/4 mutated pages (`-71.98%`, `-50.49%`, `-86.08%`, `-94.34%`) |
| `BG-04` | `interactive_recall_pct` | `100` | `>= 98` | `>= 99` | % | **PASS** | `90/90` expected interactive controls recalled (`16/16`, `24/24`, `14/14`, `36/36`) |
| `BG-05` | `takeover_ttff_p95_ms` | `0.64` | `<= 400` | `<= 300` | ms | **PASS** | Live `POST /v1/hands/{id}/takeover` control transition latency |
| **`BG-05`** | **`focus_measured_fps`** | **`21.73`** | `>= 20` | **`>= 24`** | fps | **WARN** | Live `WS /v1/hands/h20/stream`: `11` frames in `506.13 ms` (`format=jpeg`, `1280x713`, `fps_target=24`); meets hard target `>= 20 fps` but crosses warning threshold `>= 24 fps` |
| `BG-05` | `input_rtt_p95_ms` | `5.85` | `<= 120` | `<= 80` | ms | **PASS** | Live `POST /v1/hands/{id}/input` human input RTT (server-reported `rtt_ms` p50 `0 ms`, p95 `4.8 ms`) |
| **`BG-05`** | **`grid6_desk_cpu_pct`** | `—` | `<= 25` | `<= 20` | % | **SKIP** | Requires live Tauri Control Deck 6-tile renderer (never fabricated) |
| `BG-06` | `static_migration_success_pct` | `100` | `>= 98` | `>= 99` | % | **PASS** | 5/5 `/docs` migrations preserved URL (5 rounds: Eco->Full `10`, Full->Eco `10`) |
| `BG-06` | `spa_route_fidelity_pct` | `100` | `>= 90` | `>= 95` | % | **PASS** | 5/5 `/spa?state=filtered` migrations preserved route query & `localStorage` |
| `BG-06` | `auth_session_retention_pct` | `100` | `>= 85` | `>= 90` | % | **PASS** | Mean cookie/session retention across 5 `/checkout?step=mfa` migrations |
| `BG-06` | `indexeddb_warning_emitted_pct` | `100` | `= 100` | — | % | **PASS** | 5/5 `/stress` migrations explicitly emitted IndexedDB/ServiceWorker warnings |
| `BG-07` | `fail_closed_block_rate_pct` | `100` | `= 100` | — | % | **PASS** | 10/10 requests refused after stopping enclave `"default"` proxy at `http://127.0.0.1:58677` (active probe: HTTP `502`) |
| `BG-07` | `fail_closed_escaped_bytes` | `0` | `= 0` | — | bytes | **PASS** | Escaped payload bytes across 10 post-stop probes (`stopped.running=false`) |
| **`BG-07`** | **`dns_leak_queries`** | `—` | `= 0` | — | count | **SKIP** | Requires kernel / packet-capture harness (never fabricated) |
| **`BG-07`** | **`webrtc_non_proxied_candidates`** | `—` | `= 0` | — | count | **SKIP** | Requires live browser WebRTC ICE enumeration harness (never fabricated) |
| **`BG-07`** | **`strict_isolation_shared_cache_hit_pct`** | `—` | `= 0` | — | % | **SKIP** | Requires multi-enclave browser cache isolation harness (never fabricated) |
| `BG-07` | `audit_overhead_p95_ms` | `0.51` | `<= 5` | `<= 3` | ms | **PASS** | Live `GET /v1/audit` SQLite WAL query latency (50 records) |

### 6.3 Honest Disclosures & Operational Takeaways

1. **Why `BG-02` Reports `FAIL` (`673 MiB` vs `<= 350 MiB`)**: On macOS (`darwin 27.0.0 arm64`), summing unadjusted BSD `ps` RSS across a live Chromium process tree double-counts shared read-only Mach-O `Google Chrome Framework` pages across browser + renderer + GPU + network helper processes, yielding `673 MiB` for a single Full Chromium Hand (`FAIL` vs `<= 350 MiB`). In the same run, the RAM Governor evicted idle Hands with **`0%` overshoot** (`102.04 ms` response, `0` OOM kills) and the Eco path measured **`2 MiB` (`0.3%` of Full Chromium RSS)**. Operators running memory-constrained workloads should default read-only/headless tasks to Eco mode and reserve Full Chromium for interactive Takeover or heavy SPA rendering.
2. **Why `BG-05` Reports `WARN` (`21.73 fps`) + `SKIP` (`grid6_desk_cpu_pct`)**: Live CDP Screencast JPEG streaming over `WS /v1/hands/{id}/stream` achieved `21.73 fps` (11 frames in `506.13 ms` at `1280x713`), clearing the `>= 20 fps` hard gate while dipping below the `>= 24 fps` warning line; `takeover_ttff_p95_ms` (`0.64 ms`) and `input_rtt_p95_ms` (`5.85 ms`) passed comfortably. `grid6_desk_cpu_pct` remains `SKIP` until instrumented against a live 6-tile Tauri Control Deck window.
3. **Why Three `BG-07` Sub-Checks Remain `SKIP`**: `fail_closed_block_rate_pct` (`100%`), `fail_closed_escaped_bytes` (`0 bytes`), and `audit_overhead_p95_ms` (`0.51 ms`) are verified live; `dns_leak_queries`, `webrtc_non_proxied_candidates`, and `strict_isolation_shared_cache_hit_pct` remain `SKIP` in single-host daemon benchmarks until executed under an external Linux NetNS + `nftables` / `tcpdump` and browser ICE/cache isolation harness.

---

## 7. GA Verification Commands

```bash
# 1. Unified Rust workspace, Control Deck, TypeScript SDK & benchmark verification
./scripts/verify-workspace.sh

# 2. Validate Phase 4 hybrid DAG manifest syntax & structure
python3 -c "import tomllib; data = tomllib.load(open('examples/dags/release-audit.toml','rb')); print(data['workflow'], len(data['nodes']))"

# 3. TypeScript & Python zero-dependency SDK test suites
(cd sdk/typescript && bun test)
python3 -m compileall -q sdk/python
PYTHONPATH=sdk/python python3 -m unittest discover -s sdk/python/tests -v

# 4. Packaging, macOS notarization dry-run, Windows installer dry-run, and release checks
bash scripts/tests/test_packaging.sh
./scripts/notarize-macos.sh --dry-run
./scripts/release-check.sh --allow-dirty
```
