# Sahasra Commercialization, Open-Core Licensing & Hybrid Cloud Specification

> **SAHASRA — The Agent Runtime for the Web. One mind. A thousand hands. Local-first. Multi-engine. Agent-agnostic.**
>
> **Sahasra · Clean Open-Core Boundaries, Offline Ed25519 Licensing & Local-First Hybrid Cloud Overflow Architecture**

| Document Property | Value |
| :--- | :--- |
| **Document ID** | `DOC-06` |
| **Upstream & Related Docs** | [01 Project Charter & Positioning](./01-project-charter-and-positioning.md) · [02 Architecture & Domain Design](./02-architecture-and-domain-design.md) · [03 Tech Stack & ADRs (incl. ADR-008)](./03-tech-stack-and-adrs.md) · [04 Project Plan & Roadmap](./04-project-plan-and-roadmap.md) · [05 MVP Engineering Specification](./05-mvp-specification.md) |
| **Core Contract Locations** | `sahasra-core::commercial` (Edition / Feature Gate / Offline Signature Verification) and `sahasra-core::ext` (Commercial Extension Traits) |
| **Cryptography & Protocol Baseline** | Rust 2024 Edition, `ed25519-dalek v2`, `base64 v0.22` (`URL_SAFE_NO_PAD`), `Apache-2.0` public repository + `sahasra-ee` private repository composed compilation |
| **Applicable Phases** | Phase 1 locks zero-IO licensing and extension trait contracts; Phase 3–4 launches pre-sale validation; Phase 7 delivers full Pro / Team / Cloud (Hybrid) |
| **Document Status** | Canonical Commercialization & Entitlements Spec v1.0 (2026-12-01) |

> [!NOTE]
> **Commercial Hypotheses vs. Engineering Contract Boundary Statement**
> Within this specification, **open-source license boundaries, Rust Trait/Enum contracts, the Ed25519 offline license format, dual-repository isolated compilation, and the transparent Cloud overflow protocol** are executable engineering specifications. All **pricing bands, conversion rates, cloud unit-rate multipliers, and phased revenue projections** are explicitly labeled as **Commercial Hypotheses**; they will be calibrated using seed-user interviews and small-scale pre-sale data collected in Phases 3–6 and do not represent unvalidated market commitments.

---

## 1. Commercialization Design Principles (Open-Core Red Lines)

Sahasra is positioned as the local execution substrate for the Agent era (analogous to Docker). Whether an open-source infrastructure product earns long-term trust from the developer community depends on commercialization boundaries that are **honest, predictable, and irreversibly protective of community interests**. Across its entire lifecycle, the project strictly enforces three non-negotiable Open-Core red lines:

### 1.1 Zero-Crippled Community

1. **The core execution pipeline remains permanently and completely open-source (`Apache-2.0`)**:
   - The `sahasrad` control plane, `sahasra-cli`, `sahasra top` (Ratatui TUI), standard `rmcp` MCP Server, single-host Enclave isolation, single-host `/swarm` concurrent scheduling, foundational `petgraph` DAG orchestration, unified Browser + CLI execution (`sahasra exec` / `env`), pluggable `BrowserDriver` (Chromium + open-source Eco drivers), and same-engine `Zero-restart Takeover` belong permanently to the **Community** open-source edition.
2. **Strictly no artificial single-host concurrency walls or time bombs**:
   - Community edition **never imposes artificial paid soft caps on single-host `--concurrency` or active `max_hands`**. How many Hands run concurrently on a single machine is governed solely by the user's host physical RAM/CPU and their self-configured `RAM Governor` budget.
   - No dark patterns that disrupt developer workflows—such as "free edition bricks after 14 days" or "mandatory modal wait every 50 runs"—are permitted.
3. **Community edition builds and runs standalone end-to-end**:
   - The public repository `EazyLee30/sahasra` has zero dependency on any private repository, private token, or closed-source prebuilt library. Any external developer can clone the public repository and run `cargo build --workspace` to produce a complete, runnable Community binary automatically wired with pure open-source default extension implementations (`LocalUidAuthProvider`, `LocalSqliteAuditSink`, `LocalEnclavePolicyHook`, `LocalOnlyOverflowScheduler`).
   - Commercial monetization focuses strictly on three distinct categories of incremental value: **advanced personal desktop productivity and replay/backup (Pro)**, **team policy governance and security/compliance auditing (Team)**, and **zero-ops elastic managed compute (Cloud Hybrid)**.

### 1.2 Offline-First Perpetual Licensing for Pro

1. **Local offline Ed25519 verification with zero mandatory online checks (No Phone-Home DRM)**:
   - Pro licenses use standard **Ed25519 asymmetric digital signatures**, with verifying public keys statically embedded directly into distributed binaries.
   - Whether offline on a flight, inside an air-gapped enterprise intranet, or even in the extreme event that Sahasra's licensing website goes offline permanently in the future, a legitimately activated Pro license remains **permanently valid offline** within its covered major-version range (`major_version_cap`), starting and running with zero network requests.
2. **Zero telemetry by default and zero intrusive hardware locks**:
   - Following the **Zero Telemetry by Default** principle established in `DOC-04`, license verification and activation never collect or transmit hardware fingerprints (MAC addresses / motherboard serials), visited URLs, DOM snapshots, or Enclave names.
   - No brittle hardware-ID binding (HWID Lock) that permanently invalidates a license when switching dev machines or reinstalling an OS. Pro licensing follows an honest developer agreement (reasonable multi-machine usage across an individual's personal workstations/laptops); multi-seat organizational compliance is handled by Team edition policies and server-side audit governance.
3. **Graceful degradation for gated features; never lock local user data**:
   - When a user invokes a commercial capability not unlocked by their current entitlement, the control plane returns a structured `SahasraError::LicenseRequired` error with a clear, localized upgrade prompt—**never crashing, never interrupting running Swarms, and never failing silently**.
   - If a user downgrades back to Community edition at any time, all `enclave.toml` files, Profiles, SQLite WAL state, and audit logs under `~/.sahasra/` remain **100% open and readable**.

### 1.3 Physical Repository Isolation & Clean Supply Chain (Clean Open-Core Boundary)

1. **Physical dual-repository isolation (Composition over Forking)**:
   - **Public repository `EazyLee30/sahasra` (`Apache-2.0`)**: Houses all open-source core crates, zero-IO licensing and extension trait contracts (`sahasra-core::commercial` / `sahasra-core::ext`), and the open-source base edition of `apps/sahasra-desk` (`Sahasra Desk`).
   - **Private repository `EazyLee30/sahasra-ee` (Proprietary Commercial)**: Imports public-repo crates at pinned versions and contains only proprietary Pro / Team / Cloud trait implementations, advanced Desk plugins, signing/packaging pipelines, and server gateways.
   - **Strictly forbidden in the public repository**: closed-source binaries, proprietary weights, commercial signing private keys, or conditionally compiled closed-source code.
2. **Zero copyleft contamination across the dependency tree**:
   - Both the public and private repositories share a root `deny.toml` hard gate (aligned with `ADR-008` and `DOC-03` §3.3). CI enforces `cargo deny check advisories licenses bans sources` and strictly prohibits `AGPL-3.0-only`, `GPL-*`, `LGPL-*`, `SSPL-1.0`, and `BUSL-1.1` from entering any build dependency tree.
3. **Third-party browser engine distribution compliance red lines**:
   - **Lightpanda (`AGPL-3.0-only`)**: Supported solely as an out-of-process user-local BYOB (Bring Your Own Binary) external engine over standard CDP. It is **strictly prohibited** from being bundled into Pro/Team installers or deployed by default in the Sahasra Cloud managed pool (if a Cloud customer explicitly requires Lightpanda, an official Self-Hosted Commercial License must be procured).
   - **Chromium / Chrome for Testing (CfT)**: Respects Google's software terms of service with zero secondary rebundling, relying instead on local auto-detection or direct client-side on-demand fetching from upstream (`sahasra engine install chromium`).
4. **Symmetric, transparent contributor agreement**:
   - The public repository uses a lightweight **DCO (Developer Certificate of Origin, `Signed-off-by`)**. Physical dual-repository separation ensures `Apache-2.0` contributions can be used directly in the open core without blocking private composed releases, avoiding a heavyweight early CLA that would deter community contributors.

### 1.4 Commercialization Red Lines Checklist

| Dimension | Encouraged & Permitted (Do) | Strictly Prohibited (Don't) |
| :--- | :--- | :--- |
| **Single-Host Core Capabilities** | Use `RAM Governor` physical budgets to protect the host against OOM | Artificially cap Community to `concurrency <= 3` or gate MCP/CLI |
| **Pro License Verification** | Local offline Ed25519 public-key verification + `major_version_cap` | Mandatory startup online heartbeats, covert device fingerprinting, or locking out old versions on expiration |
| **Repositories & Dependencies** | Expose pure traits in `sahasra`; inject externally via composition in `sahasra-ee` | Commit closed `.a`/`.dylib` artifacts to the OSS repo or statically link AGPL/GPL crates |
| **Cloud Managed Engines** | Deploy permissive `Apache-2.0` / `MIT` / `BSD` engines by default (Chromium / Obscura / Moli) | Host modified `AGPL-3.0-only` engines in a multi-tenant cloud without a commercial license |
| **Degradation & Errors** | Return explicit `LicenseRequired` errors, codes, and localized upgrade guidance | Silently ignore commercial config keys, panic/crash, or hold local user data hostage via encryption |

---

## 2. Four-Tier Product Matrix & Exact Feature Gate Mapping

### 2.1 Four-Tier Commercial Matrix (Canonical 4-Tier Commercial Matrix)

> [!IMPORTANT]
> The four-tier capability boundary and business models below follow the canonical definitions in [DOC-01 Project Charter §5.3](./01-project-charter-and-positioning.md). Pricing and billing structures are **Commercial Hypotheses**; final pricing will be finalized based on early seed-user validation in Phases 3–6.

| Tier | Target Audience | Suggested Business Model (Hypothesis) | Core Capability Boundary |
| :--- | :--- | :--- | :--- |
| **Community** | Open-source developers, individual experimenters | Free & open-source (Core Runtime + CLI + MCP, Apache-2.0) | `sahasrad`, `sahasra-cli`, `sahasra top`, single-host Enclave & Swarm, standard MCP integration, foundational open-source drivers |
| **Pro** | Heavy Vibe Coders, indie builders, individual QA engineers | Perpetual one-time purchase (hypothesis: $49–$99 one-time + optional major-version upgrades) | `Sahasra Desk` (`sahasra-desk`) advanced Swarm Grid multi-cursor control, enhanced semantic multi-window sync, advanced network audit replay, encrypted local Vault backups, and template library |
| **Team** | Engineering teams, QA teams, automation operations squads | Subscription (hypothesis: $19–$39 / seat / month) | Team-level Enclave policy templates & approval workflows, centralized network compliance audit logs, RBAC permission isolation, strict security policy enforcement for high-sensitivity environments |
| **Cloud (Hybrid)** | Teams needing massive concurrency or unattended execution | Usage-based | Preserves the exact same local `enclave.toml` / `swarm-dag.toml` contracts, transparently overflowing to a managed cloud Hand pool when local capacity is constrained, with remote Live Takeover |

### 2.2 `sahasra-core::commercial` Domain Contract (Zero-IO)

`sahasra-core` remains strictly zero-IO (depending only on `serde`, `serde_json`, `thiserror`, `chrono`, `uuid`, `ed25519-dalek`, `base64`, and `async-trait`) and defines edition tiers, commercial feature gates, and entitlement context in `crates/sahasra-core/src/commercial.rs`:

```rust
// crates/sahasra-core/src/commercial.rs (canonical contract)
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

/// Sahasra four-tier commercial edition enum with strict ascending inclusion order:
/// Community < Pro < Team < Cloud
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Edition {
    Community,
    Pro,
    Team,
    Cloud,
}

impl Edition {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Community => "community",
            Self::Pro => "pro",
            Self::Team => "team",
            Self::Cloud => "cloud",
        }
    }
}

/// Commercial feature gate enum mapped cleanly to the four-tier matrix.
/// Note: All Community core capabilities (sahasrad / CLI / top / MCP / single-host Swarm / base drivers)
/// are intentionally excluded from this enum and are permanently permitted in code without checks.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CommercialFeature {
    // --- Pro Personal Perpetual Features ---
    /// sahasra-desk advanced Swarm Grid multi-cursor control (grouped galleries, PiP focus, custom view presets)
    DeskAdvancedSwarmGrid,
    /// Enhanced semantic multi-window sync (sync group templates, batch variable orchestration, drift auto-realignment & rollback)
    SemanticMultiCursorSyncPro,
    /// Advanced network audit replay (timeline filtering, HAR/Trace export, offline domain-policy simulation)
    NetworkAuditReplay,
    /// Encrypted local Vault backups and cross-machine offline migration bundles (AEAD encrypted export/restore)
    EncryptedVaultBackup,
    /// Advanced commercial Enclave and Swarm DAG template library
    WorkflowTemplateLibrary,

    // --- Team Subscription Features ---
    /// Centralized distribution and version locking of team-level Enclave policy templates
    TeamEnclavePolicyTemplates,
    /// Multi-approver team workflows (supervised / approval routing, on-call sign-off, audit trails)
    TeamApprovalWorkflows,
    /// Centralized network compliance audit logs (real-time SIEM / OTel / S3 streaming & tamper-evident archiving)
    CentralizedAuditLog,
    /// RBAC role permission isolation and SSO/OIDC identity mapping
    TeamRbacIsolation,
    /// Strict security policy enforcement for high-sensitivity environments (tamper-proof signed policies, mandatory L3, non-overridable allow_multi_cursor=false)
    StrictHighSensitivityGuard,

    // --- Cloud (Hybrid) Usage-Based Elastic Features ---
    /// Transparent overflow to a managed cloud Hand pool when local RAM/concurrency is constrained
    CloudHandOverflow,
    /// Fully cloud-hosted unattended Swarm / DAG scheduling (overflow_mode = "cloud_only")
    CloudOnlyExecution,
    /// End-to-end encrypted (E2EE) remote CDP Screencast Live Takeover
    RemoteLiveTakeover,
    /// Real-time cloud usage metering and Hard Budget Cap circuit breaking
    CloudUsageBudgetControl,
}

impl CommercialFeature {
    /// Minimum standard edition required for each commercial feature
    pub const fn minimum_edition(self) -> Edition {
        match self {
            Self::DeskAdvancedSwarmGrid
            | Self::SemanticMultiCursorSyncPro
            | Self::NetworkAuditReplay
            | Self::EncryptedVaultBackup
            | Self::WorkflowTemplateLibrary => Edition::Pro,

            Self::TeamEnclavePolicyTemplates
            | Self::TeamApprovalWorkflows
            | Self::CentralizedAuditLog
            | Self::TeamRbacIsolation
            | Self::StrictHighSensitivityGuard => Edition::Team,

            Self::CloudHandOverflow
            | Self::CloudOnlyExecution
            | Self::RemoteLiveTakeover
            | Self::CloudUsageBudgetControl => Edition::Cloud,
        }
    }

    /// Stable feature code used in LicenseClaims.allowed_features, audit logs, and API error responses
    pub const fn code(self) -> &'static str {
        match self {
            Self::DeskAdvancedSwarmGrid => "pro.desk.advanced_swarm_grid",
            Self::SemanticMultiCursorSyncPro => "pro.sync.semantic_multi_cursor",
            Self::NetworkAuditReplay => "pro.net.audit_replay",
            Self::EncryptedVaultBackup => "pro.vault.encrypted_backup",
            Self::WorkflowTemplateLibrary => "pro.templates.library",

            Self::TeamEnclavePolicyTemplates => "team.enclave.policy_templates",
            Self::TeamApprovalWorkflows => "team.policy.approval_workflows",
            Self::CentralizedAuditLog => "team.audit.centralized_log",
            Self::TeamRbacIsolation => "team.auth.rbac_isolation",
            Self::StrictHighSensitivityGuard => "team.policy.strict_high_sensitivity",

            Self::CloudHandOverflow => "cloud.overflow.hand_pool",
            Self::CloudOnlyExecution => "cloud.execution.cloud_only",
            Self::RemoteLiveTakeover => "cloud.takeover.remote_e2ee",
            Self::CloudUsageBudgetControl => "cloud.billing.hard_budget_cap",
        }
    }
}
```

> **Feature Gate Evaluation Rules (Deterministic Evaluation)**:
> 1. Any Community core capability not listed in `CommercialFeature` bypasses all entitlement checks and is permanently allowed.
> 2. A `CommercialFeature` is permitted if and only if all of the following hold simultaneously:
>    - Local entitlement status is valid (`Active`, or `GracePeriod` for a Team subscription);
>    - If `major_version_cap` is present, the running binary's major version satisfies `CURRENT_MAJOR <= major_version_cap`;
>    - `claims.allowed_features` explicitly includes `feature.code()` or a matching tier wildcard (e.g., `"pro.*"`, `"team.*"`, `"cloud.*"`), or—when `allowed_features` is empty—falls back to checking `claims.edition >= feature.minimum_edition()` (by default, issuance always explicitly populates `allowed_features` to support precise auditing and custom early-bird bundles).

### 2.3 `sahasra-core::ext` Extension Trait System

To keep zero source coupling between the public `sahasra` repository and the private `sahasra-ee` repository, all cross-tier extension capabilities are abstracted into four core async traits in `crates/sahasra-core/src/ext.rs`, assembled via dependency injection during `sahasrad` startup:

```rust
// crates/sahasra-core/src/ext.rs (canonical contract)
use async_trait::async_trait;
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use std::sync::Arc;

/// 1. Authentication and RBAC authorization extension point
/// - Community default: LocalUidAuthProvider (same-UID trust over UDS UCred)
/// - Team/Cloud injected: OidcRbacAuthProvider / MtlsOrgAuthProvider
#[async_trait]
pub trait AuthProvider: Send + Sync {
    async fn authenticate(&self, credential: &AuthCredential) -> Result<Principal, ExtError>;
    async fn authorize(
        &self,
        principal: &Principal,
        action: &ResourceAction,
    ) -> Result<AuthzDecision, ExtError>;
}

/// 2. Compliance audit log sink extension point
/// - Community default: LocalSqliteAuditSink (writes to ~/.sahasra/state.db)
/// - Pro injected: ReplayIndexedAuditSink (adds timeline and HAR/Trace indexing)
/// - Team/Cloud injected: CentralizedSiemAuditSink (streams to SIEM / S3 / OTel + tamper-evident hash chain)
#[async_trait]
pub trait AuditSink: Send + Sync {
    async fn emit(&self, event: AuditEvent) -> Result<(), ExtError>;
    async fn flush(&self) -> Result<(), ExtError>;
}

/// 3. Policy enforcement and approval-workflow interception hook
/// - Community default: LocalEnclavePolicyHook (enforces local autonomous/supervised/human_only & multi-cursor locks)
/// - Team injected: OrgPolicyEnforcementHook (verifies org-signed policy templates, mandatory L3, multi-approver routing)
#[async_trait]
pub trait PolicyEnforcementHook: Send + Sync {
    async fn before_enclave_load(&self, enclave: &EnclavePolicyContext) -> Result<HookDecision, ExtError>;
    async fn before_hand_action(&self, req: &ActionPolicyContext) -> Result<HookDecision, ExtError>;
    async fn before_sync_broadcast(&self, req: &SyncPolicyContext) -> Result<HookDecision, ExtError>;
}

/// 4. Local and hybrid cloud transparent overflow scheduler
/// - Community/Pro/Team default: LocalOnlyOverflowScheduler (always returns PlacementDecision::Local)
/// - Cloud (Hybrid) injected: HybridCloudOverflowScheduler (routes transparently using RAM Governor metrics & overflow_mode)
#[async_trait]
pub trait OverflowScheduler: Send + Sync {
    async fn decide_placement(
        &self,
        request: &HandPlacementRequest,
        host_pressure: &HostResourceSnapshot,
    ) -> Result<PlacementDecision, ExtError>;
    async fn release_remote_lease(&self, remote_hand_id: &str) -> Result<(), ExtError>;
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OverflowMode {
    LocalOnly,
    CloudOnPressure,
    CloudOnly,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "target", rename_all = "snake_case")]
pub enum PlacementDecision {
    Local,
    Cloud {
        region: String,
        pool_id: String,
        lease_token: String,
        estimated_rate_multiplier: f32, // Eco = 0.3, Full = 1.0
    },
    Reject {
        code: String,
        reason: String,
    },
}

/// Extension registry injected into sahasrad during startup composition
pub struct ExtensionRegistry {
    pub auth: Arc<dyn AuthProvider>,
    pub audit: Arc<dyn AuditSink>,
    pub policy_hook: Arc<dyn PolicyEnforcementHook>,
    pub overflow: Arc<dyn OverflowScheduler>,
}
```

### 2.4 Master Mapping Table: Tier × `Edition` × `CommercialFeature` × Extension Traits

| Tier (`Edition`) | Product Capability | `CommercialFeature` Enum Variant | Stable Feature Code | Associated `sahasra-core::ext` Trait | Delivery Module / Repo | Community OSS Default Behavior (Zero-Crippled Baseline) |
| :--- | :--- | :--- | :--- | :--- | :--- | :--- |
| **`Community`** | `sahasrad`, `sahasra-cli`, `sahasra top`, single-host Enclave/Swarm/DAG, standard MCP, OSS drivers, base Takeover | *(Unrestricted, permanently allowed)* | `oss.core.*` | OSS default implementations of all 4 traits | Public repo `sahasra` | Complete and uncrippled; unlimited single-host concurrency (bounded only by physical RAM budget) |
| **`Pro`** | `Sahasra Desk` (`sahasra-desk`) advanced Swarm Grid multi-cursor control | `DeskAdvancedSwarmGrid` | `pro.desk.advanced_swarm_grid` | — (Desktop extension slot + Entitlement check) | `sahasra-ee` (`desk-pro`) | OSS Desk provides base 2×2 / 3×3 / 4×4 Swarm Grid and single-card Zero-restart Takeover |
| **`Pro`** | Enhanced semantic multi-window sync (templates / batch variables / drift self-healing) | `SemanticMultiCursorSyncPro` | `pro.sync.semantic_multi_cursor` | `PolicyEnforcementHook` (enforces safety locks) | `sahasra-ee` (`ee-pro`) | OSS provides base `sahasra sync` semantic sync, `--jitter`, and basic variable slots |
| **`Pro`** | Advanced network audit replay (timeline / HAR / Trace / policy simulation) | `NetworkAuditReplay` | `pro.net.audit_replay` | `AuditSink` (`ReplayIndexedAuditSink`) | `sahasra-ee` (`ee-pro`) | OSS provides live local domain interception and SQLite metadata audit log queries |
| **`Pro`** | Encrypted local Vault cross-machine backup & restore snapshots | `EncryptedVaultBackup` | `pro.vault.encrypted_backup` | — (Extended over `sahasra-vault` AEAD interface) | `sahasra-ee` (`ee-pro`) | OSS provides complete local Keychain custody and encrypted session checkpoints |
| **`Pro`** | Advanced Enclave & Swarm DAG template library | `WorkflowTemplateLibrary` | `pro.templates.library` | — (Declarative TOML asset pack) | `sahasra-ee` (`ee-pro`) | OSS supports authoring and running arbitrary custom `enclave.toml` / `swarm-dag.toml` files |
| **`Team`** | Centralized team Enclave policy template distribution & version locking | `TeamEnclavePolicyTemplates` | `team.enclave.policy_templates` | `PolicyEnforcementHook` | `sahasra-ee` (`ee-team`) | OSS lets developers manage local `enclave.toml` manually via Git |
| **`Team`** | Multi-approver team workflows (`supervised` / `approval` routing) | `TeamApprovalWorkflows` | `team.policy.approval_workflows` | `PolicyEnforcementHook` + `AuthProvider` | `sahasra-ee` (`ee-team`) | OSS provides local single-user dialogs and CLI `approve` / `takeover` |
| **`Team`** | Centralized network compliance audit logs (SIEM / S3 / OTel) | `CentralizedAuditLog` | `team.audit.centralized_log` | `AuditSink` (`CentralizedSiemAuditSink`) | `sahasra-ee` (`ee-team`) | OSS provides single-host `~/.sahasra/state.db` and local JSONL export |
| **`Team`** | RBAC permission isolation & SSO/OIDC organizational identity mapping | `TeamRbacIsolation` | `team.auth.rbac_isolation` | `AuthProvider` (`OidcRbacAuthProvider`) | `sahasra-ee` (`ee-team`) | OSS uses OS single-user UDS `UCred` (`0600`) same-UID isolation |
| **`Team`** | Strict high-sensitivity security policy enforcement (signed anti-tamper, mandatory L3) | `StrictHighSensitivityGuard` | `team.policy.strict_high_sensitivity` | `PolicyEnforcementHook` | `sahasra-ee` (`ee-team`) | OSS provides local `human_only`, `strict_isolation`, and `allow_multi_cursor = false` |
| **`Cloud`** | Transparent overflow to managed cloud Hand pool under local capacity pressure | `CloudHandOverflow` | `cloud.overflow.hand_pool` | `OverflowScheduler` (`HybridCloudOverflowScheduler`) | `sahasra-ee` (`ee-cloud`) | OSS uses `LocalOnlyOverflowScheduler`, queuing or hibernating via RAM Governor when over budget |
| **`Cloud`** | Fully cloud-hosted unattended Swarm / DAG scheduling | `CloudOnlyExecution` | `cloud.execution.cloud_only` | `OverflowScheduler` + `AuthProvider` | `sahasra-ee` (`ee-cloud`) | OSS supports self-hosting `sahasrad` on users' own Linux servers |
| **`Cloud`** | End-to-end encrypted (E2EE) remote CDP Screencast Live Takeover | `RemoteLiveTakeover` | `cloud.takeover.remote_e2ee` | `OverflowScheduler` + `AuditSink` | `sahasra-ee` (`ee-cloud`) | OSS supports local same-process Zero-restart Takeover |
| **`Cloud`** | Cloud usage metering & Hard Budget Cap overspend protection | `CloudUsageBudgetControl` | `cloud.billing.hard_budget_cap` | `OverflowScheduler` + `AuditSink` | `sahasra-ee` (`ee-cloud`) | Local execution incurs zero cloud billing; `RAM Governor` enforces host memory limits |

---

## 3. Offline Licensing & Ed25519 License Key Engineering Specification

### 3.1 Portable Single-Line License Format & Cryptographic Specification

Sahasra uses a minimal, portable, copy-pasteable single-line encoding that can be passed via environment variables or stored in a `.lic` file:

```text
SAHASRA-LIC-V1.<key_id>.<payload_b64>.<sig_b64>
```

#### Segments & Cryptographic Constraints

| Segment | Encoding & Format Constraint | Description |
| :--- | :--- | :--- |
| **`SAHASRA-LIC-V1`** | Fixed ASCII literal | Protocol version and algorithm suite identifier: `V1` binds strictly to **Ed25519 (RFC 8032) + UTF-8 JSON Payload**. Future upgrades (e.g., post-quantum hybrid signatures) can introduce `SAHASRA-LIC-V2` without breaking backward compatibility. |
| **`<key_id>`** | ASCII regex `^[a-z0-9_-]{4,16}$` (e.g., `k2026a`) | References the corresponding Ed25519 verifying public key in the binary's embedded trusted key ring, enabling zero-downtime key rotation. |
| **`<payload_b64>`** | RFC 4648 **Base64url without padding (`URL_SAFE_NO_PAD`)** | Compact UTF-8 JSON encoding of `LicenseClaims`; decoded size is capped at `<= 16 KiB` to prevent oversized-input DoS. |
| **`<sig_b64>`** | RFC 4648 **Base64url without padding (`URL_SAFE_NO_PAD`)** | Exact 64-byte (86-character encoded) raw Ed25519 signature bytes. |

- **Domain-Separated Signing Input**:
  The Ed25519 signature is computed strictly over the following byte concatenation (the full ASCII substring preceding the final `.`):
  ```text
  signing_input = "SAHASRA-LIC-V1." || key_id || "." || payload_b64
  ```
  Binding the protocol version and `key_id` inside the signed input prevents algorithm downgrade attacks and cross-key-ID confusion attacks.
- **`.lic` File Compatibility Wrapper**:
  The `sahasra-pro.lic` file delivered to users may include `#`-prefixed plain-text header comments (displaying holder details, edition, and activation command). The parser automatically skips blank lines and `#` comments and reads the first valid `SAHASRA-LIC-V1.` single-line record:
  ```text
  # Sahasra License File (Offline Ed25519 Verified)
  # Holder: Eazy Lee <eazy@example.com>
  # Edition: pro (major_version_cap = 1, perpetual)
  # Activate: sahasra license activate ~/.sahasra/license.lic
  SAHASRA-LIC-V1.k2026a.eyJsaWNlbnNlX2lkIjoi...<truncated>...
  ```

### 3.2 `LicenseClaims` JSON Schema & Sample Payloads

#### `LicenseClaims` JSON Schema (Draft 2020-12)

```json
{
  "$schema": "https://json-schema.org/draft/2020-12/schema",
  "$id": "https://sahasra.dev/schemas/license-claims.v1.json",
  "title": "Sahasra LicenseClaims",
  "type": "object",
  "additionalProperties": false,
  "required": [
    "license_id",
    "edition",
    "holder",
    "seats",
    "issued_at",
    "expires_at",
    "allowed_features",
    "major_version_cap"
  ],
  "properties": {
    "license_id": {
      "type": "string",
      "format": "uuid",
      "description": "Globally unique license UUID (UUIDv4/v7 recommended) for ledger tracking and optional CRL revocation indexing"
    },
    "edition": {
      "type": "string",
      "enum": ["pro", "team", "cloud"],
      "description": "Target licensed edition tier (Community requires no license)"
    },
    "holder": {
      "type": "object",
      "additionalProperties": false,
      "required": ["name", "email"],
      "properties": {
        "name": { "type": "string", "minLength": 1, "maxLength": 128 },
        "email": { "type": "string", "format": "email", "maxLength": 254 },
        "org": { "type": ["string", "null"], "maxLength": 128 }
      }
    },
    "seats": {
      "type": "integer",
      "minimum": 1,
      "maximum": 100000,
      "description": "Licensed seat count; fixed to 1 for Pro perpetual (permits personal multi-device use by one individual); active org seats for Team"
    },
    "issued_at": {
      "type": "string",
      "format": "date-time",
      "description": "Issuance timestamp (RFC 3339 UTC)"
    },
    "expires_at": {
      "type": ["string", "null"],
      "format": "date-time",
      "description": "Expiration timestamp (RFC 3339 UTC); must be null for Pro perpetual licenses; current term end for Team/Cloud subscriptions"
    },
    "allowed_features": {
      "type": "array",
      "items": {
        "type": "string",
        "pattern": "^(pro|team|cloud)\\.([a-z0-9_.]+|\\*)$"
      },
      "description": "Explicitly entitled CommercialFeature codes or tier wildcards (e.g., pro.*)"
    },
    "major_version_cap": {
      "type": ["integer", "null"],
      "minimum": 1,
      "description": "Perpetual major-version ceiling for Pro licenses (e.g., 1 covers all v1.x.y releases); may be null for active subscriptions"
    }
  }
}
```

#### Representative Payload Examples

**Example A — Pro One-Time Perpetual License (Permanent, Capped at Major Version `v1.x`)**:

```json
{
  "license_id": "019381c8-4a12-7c90-b411-9c2a8f01d3e4",
  "edition": "pro",
  "holder": {
    "name": "Alice Chen",
    "email": "alice@indie.dev",
    "org": null
  },
  "seats": 1,
  "issued_at": "2026-12-01T08:00:00Z",
  "expires_at": null,
  "allowed_features": [
    "pro.desk.advanced_swarm_grid",
    "pro.sync.semantic_multi_cursor",
    "pro.net.audit_replay",
    "pro.vault.encrypted_backup",
    "pro.templates.library"
  ],
  "major_version_cap": 1
}
```

**Example B — Team Subscription License (15 Seats, Annual Term + 14-Day Grace Period)**:

```json
{
  "license_id": "019381d0-91be-7840-9e32-11a7e5c40209",
  "edition": "team",
  "holder": {
    "name": "QA Platform Engineering",
    "email": "infra@acme.example",
    "org": "Acme Corp"
  },
  "seats": 15,
  "issued_at": "2026-12-01T09:30:00Z",
  "expires_at": "2027-12-01T09:30:00Z",
  "allowed_features": [
    "pro.*",
    "team.*"
  ],
  "major_version_cap": null
}
```

### 3.3 Zero-IO Local Verification Pipeline (`sahasra-core::commercial`)

The entire verification pipeline is implemented as pure functions inside `sahasra-core` (relying only on `ed25519-dalek` and `base64`, with zero file or network IO), completing in microseconds:

1. **Format Parsing & Length Defense**: Extract the active single-line token and split strictly into 4 segments on `.`; verify that the prefix equals `SAHASRA-LIC-V1` and `payload_b64.len() <= 24_576`.
2. **Public Key Ring Lookup**: Look up `key_id` in the statically embedded `TRUSTED_PUBLIC_KEYS` ring; return `LicenseError::UnknownKeyId` if absent, or `LicenseError::KeyRevoked` if the key status is `Revoked`.
3. **Ed25519 Cryptographic Verification**: Decode the 64-byte `<sig_b64>` and verify `signing_input` using `ed25519_dalek::VerifyingKey::verify_strict` (enforcing strict malleability resistance); reject immediately with `LicenseError::InvalidSignature` on failure.
4. **Structured Deserialization & Invariant Checks**: Base64url-decode `<payload_b64>` into `LicenseClaims`, validating `seats >= 1`, non-empty `holder.email`, and—when `edition == Pro`—confirming `expires_at.is_none()` (or conformance with trial/promotional rules).
5. **Optional Offline CRL Check**: Check whether `license_id` matches the embedded or locally supplied signed revocation list; return `LicenseError::Revoked` on match.
6. **Major-Version Window & Subscription Validity Adjudication**:
   - Check `major_version_cap`: if `Some(cap)` and `current_major > cap`, return `LicenseStatus::MajorVersionUpgradeRequired { licensed_major: cap, current_major }` (preserving the user's perpetual right to run the previously licensed major version).
   - Check `expires_at` (relative to `now_utc` and the SQLite monotonic clock watermark `last_seen_utc`):
     - `now <= expires_at` -> `LicenseStatus::Active`
     - `expires_at < now <= expires_at + 14 days` -> `LicenseStatus::GracePeriod { remaining_days }` (Team/Cloud remains fully operational while emitting persistent renewal warnings)
     - `now > expires_at + 14 days` -> `LicenseStatus::Expired` (gracefully degrades to `Community`).

### 3.4 Key Lifecycle, Rotation, Optional CRL & Expiration Governance

| Governance Mechanism | Concrete Engineering Design | Offline Fault Tolerance & UX Guarantee |
| :--- | :--- | :--- |
| **Multi-Key Ring & Annual Rotation** | Commercial builds embed `TRUSTED_PUBLIC_KEYS` containing `key_id`, `ed25519_pubkey: [u8; 32]`, and `status: Active \| VerifyOnly \| Revoked`. A new signing key is rotated annually (e.g., `k2026a -> k2027a`), while older public keys remain indefinitely as `VerifyOnly`. | Existing Pro perpetual keys issued in prior years never require replacement and remain permanently valid; if a private key is ever compromised, only its `key_id` is marked `Revoked` and legitimate buyers automatically receive replacement keys. |
| **Signed Offline Revocation List (Optional CRL)** | Reserved strictly for extreme fraud/chargebacks or key-compromise incidents. Releases may embed a lightweight SHA-256 prefix revocation list; self-hosted Team administrators may optionally import an offline `sahasra-crl.json` signed by an independent `crl-signing-key`. | **Strictly Fail-Open**: Missing network access or an unconfigured external CRL never disrupts offline verification; offline customers are never blocked by unreachable revocation servers. |
| **Pro Perpetual Purchase & `major_version_cap`** | Pro perpetual licenses carry `expires_at = null`; purchasing `v1.x` grants `major_version_cap = 1`. Every patch and minor update from `v1.0.0` through `v1.99.x` is free and permanently valid offline. When `v2.0.0` ships, existing holders may stay on `v1.x` forever or upgrade at a loyalty discount to receive a new `major_version_cap = 2` key. | Genuinely honors the perpetual-license promise, eliminating subscription fatigue and forced-upgrade anxiety. |
| **Team 14-Day Grace Period** | Upon expiration, Team subscriptions automatically enter a **14-day fully functional grace period** with continuous renewal notices across CLI, Desk, logs, and admin alerts; after 14 days, the system smoothly falls back to the Community core capability set. | Prevents finance-approval delays or expired corporate cards from breaking production CI/QA pipelines overnight, with zero loss of historical configs, Enclaves, or audit databases. |
| **Offline Clock-Rollback Protection** | `sahasra-vault` maintains a monotonically advancing `last_monotonic_utc` watermark in `state.db` (advancing forward only). If the host clock falls substantially earlier than `issued_at - 24h` or lags behind the recorded watermark by more than `48h`, a `ClockSkewDetected` warning is logged requesting clock calibration. | Tolerates normal timezone changes, sleep/wake cycles, and NTP drift without falsely penalizing developers traveling across time zones. |

### 3.5 CLI & Control-Plane Licensing Experience Specification

#### 1. License Storage & Load Precedence

License material is loaded in the following precedence order (zero network dependency):
1. Environment variable **`SAHASRA_LICENSE_KEY`** (inline single-line key; ideal for CI/CD and Docker/Kubernetes secret mounts);
2. Environment variable **`SAHASRA_LICENSE_FILE`** (explicit path to a `.lic` file);
3. Default local file **`~/.sahasra/license.lic`** (permissions enforced at `0600`);
4. When none of the above are present, defaults silently to **`Edition::Community`** (zero warnings, zero friction).

#### 2. `sahasra license` CLI Subcommand Specification

```sh
sahasra license status [--json]
sahasra license verify <KEY_OR_FILE> [--json]
sahasra license activate <KEY_OR_FILE | --stdin> [--json]
sahasra license deactivate [--json]
```

**Standard output example for `sahasra license status`**:

```text
Sahasra License Status (offline verified)
  edition           : Pro
  status            : Active (perpetual, major <= v1.x)
  holder            : Alice Chen <alice@indie.dev>
  seats             : 1
  license_id        : 019381c8-4a12-7c90-b411-9c2a8f01d3e4
  signing_key_id    : k2026a
  source            : /Users/alice/.sahasra/license.lic (0600)
  unlocked_features : 5 enabled
    - pro.desk.advanced_swarm_grid
    - pro.sync.semantic_multi_cursor
    - pro.net.audit_replay
    - pro.vault.encrypted_backup
    - pro.templates.library
```

**Behavioral contract for `sahasra license activate`**:
- First invokes `sahasra-core::commercial::verify_license_key` to perform offline cryptographic verification; if verification fails, existing configuration is preserved untouched and the exact failure reason (e.g., `InvalidSignature` / `MajorVersionUpgradeRequired`) is printed.
- On success, atomically writes `~/.sahasra/license.lic` with `0600` permissions (write temp file + `fsync` + `rename`).
- If `sahasrad` is running, sends `POST /v1/license/reload` over UDS to hot-reload the in-memory `EntitlementContext`—**taking effect immediately with zero restarts for active Swarms and Hands**.

#### 3. Restricted Feature Error Contract (`LicenseRequired`)

A unified structured error is exposed across all four layers of the stack so both human developers and external Agents can understand and handle gated features safely:

- **Rust Domain Error (`sahasra-core`)**:
  ```rust
  #[derive(Debug, thiserror::Error)]
  pub enum SahasraError {
      // ... existing error variants ...
      #[error("feature '{feature_code}' requires Sahasra {required_edition} (current: {current_edition})")]
      LicenseRequired {
          feature: CommercialFeature,
          feature_code: &'static str,
          required_edition: Edition,
          current_edition: Edition,
          reason: LicenseDenialReason, // NotLicensed | EditionTooLow | MajorVersionCap | Expired
          upgrade_url: &'static str,
          community_alternative: Option<&'static str>,
      },
  }
  ```
- **CLI Exit Code & Localized Prompt**:
  - Exit code is fixed at **`8` (`EXIT_LICENSE_REQUIRED`)**, extending the `0..=7` exit-code sequence defined in `DOC-05` §2.1 without colliding with any existing code.
  - Terminal output example:
    ```text
    error[LICENSE_REQUIRED]: Advanced Network Audit Replay (pro.net.audit_replay) requires a Sahasra Pro license (current edition: Community).
      Reason               : No valid Pro/Team offline license detected
      Community alternative: You can still query local SQLite network audit logs for free with `sahasra net audit list`
      Upgrade & activate   : https://sahasra.dev/pricing  |  Already licensed? Run: sahasra license activate <file.lic>
    ```
- **REST API (UDS / HTTP `/v1`)**:
  Returns HTTP **`402 Payment Required`** with the standard JSON envelope:
  ```json
  {
    "ok": false,
    "data": null,
    "error": {
      "code": "LICENSE_REQUIRED",
      "message": "Feature 'pro.net.audit_replay' requires Sahasra Pro (current edition: community).",
      "details": {
        "feature_code": "pro.net.audit_replay",
        "required_edition": "pro",
        "current_edition": "community",
        "reason": "not_licensed",
        "upgrade_url": "https://sahasra.dev/pricing"
      },
      "hint": "Run `sahasra license activate <license.lic>` or use local audit query in Community edition.",
      "retryable": false
    },
    "meta": {
      "request_id": "req_01JEV9K2P8",
      "daemon_version": "1.0.0",
      "timestamp": "2026-12-01T15:30:00.000Z"
    }
  }
  ```
- **MCP Server (`rmcp`)**:
  Returns `isError: true`, `code: "LICENSE_REQUIRED"`, `retryable: false`, and explicitly instructs the external Agent via `suggested_action` **not to retry in a loop**, but instead to relay the license requirement to the human operator or fall back to the free Community capability.
- **Desktop Control Deck (`apps/sahasra-desk`)**:
  Pro/Team-exclusive panels and advanced controls carry restrained badges (`Pro` / `Team`). Clicking one opens a lightweight local info drawer (including an offline `.lic` drag-and-drop activation dropzone and feature comparison) without disrupting running background workloads.

---

## 4. Open-Source Core & Private `sahasra-ee` Repository Integration Architecture

### 4.1 Dual-Repository Composed Build & Release Pipeline Overview

Sahasra explicitly rejects the high-friction model of maintaining a private fork with periodic upstream merges, adopting instead a **one-way-dependency trait-injection composed build architecture**:

```mermaid
flowchart TD
    subgraph OSS_REPO["Public Repo: sahasra (Apache-2.0)"]
        CORE["sahasra-core: Domain Models, commercial, ext Traits"]
        LIBS["Core Crates: proto, net, vault, runtime, swarm"]
        DAEMON_LIB["sahasrad-lib: DaemonBuilder & Control Plane"]
        OSS_DEFAULTS["OSS Default Impls: LocalUidAuth, SqliteAudit, LocalPolicy, LocalOnlyOverflow"]
        OSS_CLI["sahasra-cli & ratatui top"]
        OSS_DESK["apps/sahasra-desk: OSS Shell + Extension Slots"]

        LIBS --> CORE
        DAEMON_LIB --> LIBS
        OSS_DEFAULTS --> CORE
        OSS_CLI --> CORE
        OSS_DESK --> CORE
    end

    subgraph EE_REPO["Private Repo: sahasra-ee (Proprietary Commercial)"]
        PIN["Pinned OSS Dependency: Cargo Git Tag / Submodule SHA"]
        EE_PRO["sahasra-ee-pro: Desk Pro UI, Replay AuditSink, Vault Backup, Templates"]
        EE_TEAM["sahasra-ee-team: OidcRbacAuth, SiemAuditSink, OrgPolicyHook, Team Server"]
        EE_CLOUD["sahasra-ee-cloud: HybridCloudOverflowScheduler, E2EE Takeover, Metering"]
        PUBKEYS["Embedded Ed25519 VerifyingKey Table (key_id Ring)"]

        PIN --> DAEMON_LIB
        PIN --> OSS_DESK
        EE_PRO --> PIN
        EE_TEAM --> PIN
        EE_CLOUD --> PIN
    end

    subgraph BUILD_PIPE["CI/CD & Release Assembly Pipelines"]
        GATE["Supply Chain Gate: cargo-deny (Zero AGPL) + clippy + tests"]
        REL_OSS["Community Release: sahasra, sahasrad, OSS Desk (GitHub / Homebrew / Cargo)"]
        REL_PRO["Pro Desktop Release: Signed & Notarized macOS DMG / Windows MSI"]
        REL_TEAM["Team & Cloud Release: Signed OCI Images (amd64/arm64) + Helm Chart"]
    end

    DAEMON_LIB -->|"OSS Binary Composition"| GATE
    OSS_DEFAULTS -->|"Inject Default Traits"| DAEMON_LIB
    OSS_CLI --> GATE
    OSS_DESK --> GATE
    GATE --> REL_OSS

    EE_PRO -->|"Trait & UI Slot Injection"| REL_PRO
    PUBKEYS -->|"Offline Verify Keys"| REL_PRO
    PUBKEYS -->|"Offline Verify Keys"| REL_TEAM
    EE_TEAM -->|"Trait Injection into DaemonBuilder"| REL_TEAM
    EE_CLOUD -->|"OverflowScheduler Injection"| REL_TEAM
    GATE -->|"Verified OSS Baseline"| REL_PRO
    GATE -->|"Verified OSS Baseline"| REL_TEAM
```

### 4.2 Backend Trait Injection & Zero-Fork `DaemonBuilder` Assembly Pattern

So that the open-source and commercial editions share the exact same control-plane core, `crates/sahasrad` is split internally as follows:
- **`sahasrad` library (`src/lib.rs`)**: Exposes `DaemonBuilder`, accepting injected `ExtensionRegistry` and `EntitlementResolver` instances; every internal route (UDS/HTTP/WS/MCP) and scheduler programs strictly against `Arc<dyn AuthProvider>`, `Arc<dyn AuditSink>`, `Arc<dyn PolicyEnforcementHook>`, and `Arc<dyn OverflowScheduler>`.
- **Public-repo `sahasrad` binary (`src/main.rs`)**: A razor-thin ~30-line entry point that wires the 4 open-source default implementations and `Edition::Community` context with zero closed-source references.
- **Private-repo `sahasrad-ee` binary (`sahasra-ee/crates/sahasrad-ee/src/main.rs`)**: Depends on the public `sahasrad` library at a pinned Cargo tag, verifies the offline Ed25519 license, and injects the corresponding Pro / Team / Cloud commercial trait implementations into `DaemonBuilder`.

```rust
// Public repo crates/sahasrad/src/main.rs (illustrative: pure OSS default assembly)
let extensions = ExtensionRegistry::community_defaults(&state_db);
DaemonBuilder::new(config)
    .with_extensions(extensions)
    .with_entitlements(EntitlementContext::community())
    .run()
    .await?;

// Private repo sahasra-ee/crates/sahasrad-ee/src/main.rs (illustrative: composed commercial plugin injection)
let entitlements = load_and_verify_offline_license(&config, TRUSTED_PUBLIC_KEYS)?;
let extensions = build_ee_extensions(&config, &state_db, &entitlements)?;
DaemonBuilder::new(config)
    .with_extensions(extensions)
    .with_entitlements(entitlements)
    .run()
    .await?;
```

### 4.3 `apps/sahasra-desk` Frontend Plugin Slot Isolation Strategy

The open-source and Pro/Team desktop applications follow the same physical isolation discipline, avoiding open-source React code cluttered with `if (isPro)` commercial branches:

- The public repo defines a lightweight, read-only extension contract `DeskExtensionModule` in `apps/sahasra-desk/src/extensions/slots.ts` (containing `gridToolbarWidgets`, `auditReplayPanels`, `syncProControls`, and `licenseSettingsTab`).
- Open-source builds load an empty module `emptyDeskExtensions` by default, so compiled OSS artifacts contain zero commercial UI code or upsell popups.
- The private repo `sahasra-ee/apps/desk-pro` statically mounts advanced Swarm Grid orchestration widgets, audit replay timelines, and team approval drawers via a Vite build alias (`@sahasra/desk-ext`) when packaging Pro/Team desktop builds.

### 4.4 Release Artifact Build, Code Signing & Compliance Gate Matrix

| Release Channel | Source Repository | Artifact Format | Signing & Notarization Strategy | License & Compliance Gate |
| :--- | :--- | :--- | :--- | :--- |
| **Community (Open-Source)** | `EazyLee30/sahasra` (Public CI) | `sahasra` / `sahasrad` static binaries, Homebrew Formula, Crates.io, OSS `Sahasra Desk` | GitHub Release SHA256 checksums + SLSA Provenance | Full-repo `Apache-2.0`; `cargo-deny` hard-blocks AGPL/GPL; zero embedded commercial public-key dependency |
| **Pro (Commercial Desktop)** | `EazyLee30/sahasra-ee` (Private CI) | Signed macOS `.dmg` (`arm64` / later Universal), signed Windows `.msi`, Linux AppImage/deb | macOS Apple Developer ID Application signing + Apple Notarization + Staple; Windows EV/Trusted Signing | Inherits public-repo `cargo-deny` gate; embeds read-only Ed25519 public-key ring; never bundles Lightpanda or CfT |
| **Team / Cloud (Server)** | `EazyLee30/sahasra-ee` (Private CI) | `sahasra-team-server` & `sahasra-cloud-gateway` multi-arch OCI images (`linux/amd64`, `linux/arm64`) + Helm Chart | Sigstore `cosign` keyless/KMS image signing + CycloneDX SBOM published per release | Runs permissive-license engines only (Chromium / Obscura / Moli); supports air-gapped self-hosted deployments and signed CRLs |

---

## 5. Cloud (Hybrid) Transparent Overflow & Remote Live Takeover Architecture

### 5.1 Unified Contract & Three `overflow_mode` Values

Sahasra Cloud's core differentiator is **refusing to force users to rewrite workflows into two separate codebases**: locally validated `enclave.toml` and `swarm-dag.toml` files (`schema_version = 1`) remain 100% forward-compatible—users simply declare an optional `[cloud]` overflow policy to scale seamlessly from a single host to a hybrid cloud.

#### Hybrid Cloud Extension Section for `enclave.toml` & `swarm-dag.toml` (Fully Schema-Compatible)

```toml
# Optional [cloud] section in enclave.toml or swarm-dag.toml
[cloud]
# Overflow routing mode:
# - "local_only"        : Execute strictly on the local host (default in all editions; equivalent to omitting [cloud])
# - "cloud_on_pressure" : Prefer zero-latency local execution; transparently overflow to the cloud when local RAM Governor hits Pressure/Critical or concurrency slots are full
# - "cloud_only"        : Schedule all Hands directly on the managed cloud pool (ideal for CI/CD, unattended jobs, or low-spec endpoints)
overflow_mode = "cloud_on_pressure"

# Target cloud region (for lower RTT or data-residency compliance)
region = "us-west-2"

# Cloud session-state hydration mode:
# - "ephemeral"             : Boot a clean temporary Profile for every overflow Hand (safest, default)
# - "portable_cookies_only" : Synchronize only PortableSessionState (Cookies + localStorage) over an E2EE channel
sync_profile_mode = "ephemeral"

# Hard per-Swarm / per-DAG cloud cost cap (USD); checkpoints gracefully and terminates cloud instances once reached
max_cost_usd = 5.00

# Require end-to-end encryption for remote Live Takeover (default true; cannot be silently downgraded by the remote peer)
require_e2ee_takeover = true
```

> [!WARNING]
> **Local-Only Security Invariant for High-Sensitivity Enclaves**
> Any Enclave configured with `policy.mode = "human_only"` or `network.strict_isolation = true` without an explicit `allow_cloud_overflow = true` opt-in is **architecturally barred from overflowing to any cloud node by both `OverflowScheduler` and `PolicyEnforcementHook`**. This prevents personal banking sessions, internal production consoles, or host Keychain credentials from ever leaving the local machine inadvertently.

### 5.2 RAM Governor & `OverflowScheduler` Transparent Overflow Coordination

When the local `RAM Governor` (see `DOC-02` §4.2) observes that the host has entered the `Pressure (70%–85%)` or `Critical (85%–95%)` watermark, or when local Tokio `Semaphore` concurrency slots are saturated and the workload specifies `overflow_mode = "cloud_on_pressure"`, the transparent overflow pipeline engages:

```mermaid
sequenceDiagram
    autonumber
    participant Agent as External Agent (MCP / CLI)
    participant Daemon as Local sahasrad (Control Plane)
    participant Gov as RAM Governor (sysinfo)
    participant Sched as OverflowScheduler (sahasra-ee)
    participant GW as Sahasra Cloud Gateway (mTLS)
    participant Worker as Cloud MicroVM Hand (Firecracker/Kata)
    participant Desk as Local sahasra-desk (Swarm Grid)

    Agent->>Daemon: hand_create / swarm_run (enclave.toml)
    Daemon->>Gov: Query local RAM watermark and Semaphore slots
    Gov-->>Daemon: Watermark = Pressure (82%) / Slots Full
    Daemon->>Sched: decide_placement(req, host_pressure)
    Sched-->>Daemon: PlacementDecision::Cloud (region, lease_token, rate)
    Daemon->>GW: Allocate Cloud Hand (mTLS + lease_token + engine_mode)
    GW->>Worker: Boot isolated container/MicroVM (Chromium / Obscura / Moli)
    Worker-->>GW: Hand Ready (remote_hand_id)
    GW-->>Daemon: Bind Proxy Tunnel (remote_hand_id mapped to local @h7)
    Daemon-->>Agent: hand_id = h7, location = cloud:us-west-2 (same MCP/UDS contract)
    Agent->>Daemon: hand_snapshot(h7) / hand_act(@h7:e14)
    Daemon->>Worker: Forward compact proto over encrypted tunnel
    Worker-->>Daemon: Compact AXTree Delta (@h7:e14)
    Daemon-->>Agent: Identical response format

    Note over Worker,Desk: Supervised Policy Hit triggers E2EE Remote Live Takeover
    Worker-->>Daemon: Event takeover.requested (h7)
    Daemon-->>Desk: Highlight Card [7] (CLOUD 68ms RTT)
    Desk->>Worker: X25519 Ephemeral Key Exchange (via GW relay)
    loop E2EE Screencast and Input Dispatch
        Worker-->>Desk: XChaCha20-Poly1305 Encrypted Screencast Frame
        Desk->>Worker: Encrypted mouse / keyboard / wheel input
    end
    Desk->>Daemon: Esc triggers POST /v1/hands/h7/resume
    Daemon->>Worker: Release lock and refresh snapshot_rev
    Daemon-->>Agent: Resumed with fresh @h7:* handles
```

#### Protocol Transparency & Handle Consistency Contract

1. **Unified Short-Handle Namespace (Zero-Awareness `@hN:eM`)**:
   - Local `sahasrad` remains the single source of truth for the control plane (Single Control Plane). Remote cloud Hands are mapped to monotonically assigned local logical short IDs (such as `h7`), and their page elements obey the exact same `@h7:e14` syntax and `snapshot_rev` staleness protection.
   - Claude Code, Codex, OpenClaw, `sahasra top`, and `Sahasra Desk` (`sahasra-desk`) **drive mixed local and cloud Hands with zero code changes**; metadata simply adds `placement: { kind: "local" | "cloud", region, rtt_ms }` for clear observability.
2. **Edge AXTree Compression**:
   - AXTree pruning, short-handle assignment, and `--diff` delta computation execute directly on the cloud Worker. What travels back to local `sahasrad` is ultra-compact semantic delta text rather than raw megabyte-scale DOMs, saving bandwidth while preserving low latency.
3. **Cloud Isolation Substrate & Engine Compliance**:
   - Every cloud Hand runs inside a strongly isolated microVM or hardened container (Firecracker / Kata Containers + dedicated Linux Network Namespace L3 policy), whose ephemeral volume is destroyed immediately upon completion to eliminate any risk of cross-tenant cookie or memory residue.
   - The cloud engine pool deploys only permissively licensed engines by default—**Chromium (`Full`)** and **Obscura / Moli (`Eco`)**—strictly honoring `ADR-008`'s compliance boundary for `AGPL-3.0-only`.

### 5.3 End-to-End Encrypted (E2EE) Remote CDP Screencast Live Takeover

When a cloud Hand hits a `supervised` policy rule (such as sign-in, MFA, or high-impact confirmation) or an operator clicks its cloud card in local `Sahasra Desk` and presses `1`–`9` to take over:

1. **Zero-Trust Relay Key Agreement**:
   - Local `sahasra-desk` (using an ephemeral session credential issued by local `sahasrad`) performs a direct **X25519 Ephemeral Elliptic-Curve Diffie-Hellman (Ephemeral ECDH)** key exchange with the target cloud Worker, deriving a session symmetric key to end-to-end encrypt every Screencast image frame and every human keyboard/mouse input event with **XChaCha20-Poly1305 (AEAD)**.
   - The Cloud Relay Gateway sees only the outer routing envelope (`remote_hand_id`, `seq`, `frame_len`); it **cannot decrypt screen pixels and cannot intercept credentials or 2FA codes entered by the operator during Takeover**.
2. **Adaptive Bitrate & Weak-Network Backpressure**:
   - Reuses the `/v1/hands/{id}/stream` framing protocol and backpressure acknowledgements (`screencast.ack`, `max_in_flight = 2`) from `DOC-05` §4.3.
   - Grid thumbnail mode automatically caps frame rate to `2–4 FPS` (low-quality WebP/JPEG at ~40–80 KB/s per stream); focused `Takeover` ramps up to `15–24 FPS`, automatically stepping down visual quality under public-network jitter to keep interaction responsive rather than queuing stale frames.
3. **Honest Latency Disclosure**:
   - Unlike local loopback (`DOC-04` `BG-05` target `Input_RTT P95 <= 120ms`), remote Live Takeover is subject to cross-region public-internet RTT physics (typically adding `40–150ms`). Control Deck cards and the top status bar permanently display `CLOUD · <region> · <rtt>ms` so users always have transparent expectations regarding local vs. cloud responsiveness.

### 5.4 Cloud Metering Units & Hard Budget Cap Protection

#### 1. Transparent Metering Dimensions (Usage-Based Hypothesis)

| Billing Dimension | Metering Unit | Engine Credit Ratio & Billing Rule (Hypothesis) | Transparency & Cost-Optimization Mechanism |
| :--- | :--- | :--- | :--- |
| **Active Execution Compute** | **`Hand-minute`** (rounded up in 10-second increments; no 1-hour minimum charge) | **`Eco` engines (Obscura / Moli) = `0.3×`**; **`Full` engine (Chromium) = `1.0×`**; **`Hibernated` state = `0×`** (compute billing stops) | Incentivizes on-demand hybrid routing: run information scanning on `eco (0.3×)` and promote to `full (1.0×)` only for complex interactions or Takeover, directly lowering cloud bills. |
| **Network Egress Traffic** | **`Egress GB`** | Metered by actual outbound bytes, itemized clearly into "Target Web Scraping Traffic" vs. "Live Takeover Video Stream Traffic"; managed residential/datacenter proxy surcharges, if enabled, are itemized transparently | Thumbnails stream on demand only when the UI is visible; minimizing the window automatically pauses Screencast to eliminate unnecessary video egress charges. |
| **Audit & Replay Retention** | **`Audit Storage GB-month`** | Includes a default free short-term window (hypothesis: 7-day metadata audit); long-term compliance archiving and video/HAR replays are billed monthly by actual encrypted volume | Supports one-click export to a customer-owned S3 bucket with automatic cloud cleanup afterward for zero retention markup. |

#### 2. Four-Level Hard Budget Cap Circuit Breaker

To eliminate developer fear of "an autonomous Agent looping overnight and burning through a credit card," Sahasra Cloud builds budget circuit breaking directly into the front edge of the scheduling gateway:

1. **Task / Swarm Cap**: Configured via `[cloud] max_cost_usd` or `max_hand_minutes` in `swarm-dag.toml` to bound any individual run.
2. **Account Hard Cap**: Newly activated Cloud accounts default to a mandatory customizable monthly ceiling (e.g., `$25` or `$50`, raised only by explicit user action) and support prepaid Credit mode by default (execution halts at zero balance with no surprise overages).
3. **Three-Tier Real-Time Threshold Alerts**: Crossing `50%`, `80%`, and `100%` of the Hard Cap simultaneously dispatches email, Webhook, and local `sahasra-desk` / `sahasra top` warning banners.
4. **Graceful Checkpoint Trip & Zombie Reaper**:
   - Upon reaching `100%` of the Hard Cap, the gateway immediately rejects new cloud overflow requests (returning `CLOUD_BUDGET_CAP_REACHED`) and initiates a **15-second graceful shutdown window** for active cloud Hands, flushing their latest `CheckpointRecord` back before force-destroying containers so completed progress is preserved.
   - Any cloud Worker that goes `5 minutes` (configurable) without a control-plane heartbeat or action command is automatically forced into hibernation (`0×` billing), completely eliminating runaway charges from "zombie Hands" left behind when a laptop lid closes.

---

## 6. Payment, Fulfillment & Commercialization Rollout (Payment & Fulfillment Stack)

### 6.1 Payment & Tax Compliance Stack Comparison and Phased Selection

For an open-source infrastructure project starting with an independent developer and evolving toward global B2B Team subscriptions and Cloud usage-based billing, the central payment-stack trade-off is **minimal global tax-compliance overhead early on** versus **complex multi-dimensional metering flexibility at scale**:

| Dimension | **Polar.sh** (MoR) | **LemonSqueezy** (MoR) | **Paddle** (MoR) | **Stripe Billing + Meters** (Direct PSP) |
| :--- | :--- | :--- | :--- | :--- |
| **Commercial Role & Global Tax** | Merchant-of-Record (automatically collects & remits global VAT/GST/sales tax) | Merchant-of-Record (acquired by Stripe; handles global tax automatically) | Merchant-of-Record (highly mature B2B tax & European VAT handling) | Direct PSP (company entity must handle tax registrations & filings; Stripe Tax assists calculation only) |
| **Fee Range (Public Baseline)** | ~`4% + $0.40` (no monthly fee, OSS-friendly) | ~`5% + $0.50` (small surcharges for international cards/subscriptions) | ~`5% + $0.50` | ~`2.9% + $0.30` (plus Billing / Tax / Meter add-on fees) |
| **OSS Ecosystem & Perpetual Fit** | **Excellent**: Built for OSS and dev tools; native Early Supporter passes, License Key Benefits, and GitHub integration | **Strong**: Mature one-time key issuance, discount codes, and self-serve customer portal | **Good**: Geared more toward B2B subscriptions and enterprise procurement invoicing | **Powerful but heavy**: Requires self-built license fulfillment and tax/invoicing plumbing |
| **Usage-Based Metering** | Basic metering support; complex multi-multiplier aggregation requires external rollup | Poor fit for high-frequency per-second or multi-dimensional usage billing | Basic usage support; less customizable than Stripe | **Industry benchmark**: Native Stripe Billing Meters, high-throughput event streams, tiered pricing, enterprise PO/Wire, and prepaid Credits |
| **Recommended Sahasra Stage** | **Phase 3–4 Primary** (pre-sale / Pro perpetual) | **Phase 3–4 Fallback** (if regional payout rails are needed) | **Phase 7 B2B Fallback** (pure MoR for Team subscriptions) | **Phase 7 Primary** (Team seat subscriptions + Cloud usage-based billing) |

#### Phased Payment Stack Evolution Strategy

1. **Stage 1 (Phase 3–4: `v0.2.0-mvp` → `v0.4.0-rc`, Indie Developer Stage)**:
   - Launch the **Early Supporter Pass / Pro Pre-Sale** and subsequent **Pro One-Time Perpetual License** on **Polar** (primary) or **LemonSqueezy**.
   - **Rationale**: Zero upfront corporate-entity friction, zero global VAT compliance burden, and automated webhook key delivery in under a day—keeping 95% of engineering focus on the core runtime and Control Deck.
2. **Stage 2 (Phase 7 Track B–D: `v1.0.0` GA, Post-Incorporation)**:
   - **Pro individual perpetual purchases** may stay on Polar/LemonSqueezy for minimal ops overhead (or consolidate into a unified billing portal).
   - **Team seat subscriptions** and **Cloud (Hybrid) usage-based billing** (`Hand-minute × Engine ratio` + `Egress GB` + `Audit Storage`) integrate formally with **Stripe Billing + Stripe Meters**, unlocking enterprise formal invoicing (Invoice / PO), wire transfers, and prepaid Credit drawdown.

### 6.2 Fully Automated Offline License Issuance & Post-Sales Pipeline

Regardless of whether checkout originates from Polar, LemonSqueezy, or Stripe, backend fulfillment converges on a single lightweight, stateless, private-key-isolated **Ed25519 Signing & Fulfillment Pipeline**:

```mermaid
flowchart LR
    BUY["User Checkout: Polar / LemonSqueezy / Stripe"]
    WH["Signed Webhook: order.paid / subscription.renewed"]
    SVC["Fulfillment API: Verify HMAC + Idempotency (order_id)"]
    SIGN["Isolated Ed25519 Signing Service (Cloud KMS / HSM Private Key)"]
    DB["Order Ledger: license_id, edition, holder, key_id (No Private Key)"]
    DELIV["Delivery: Email (.lic Attachment) + Self-Serve Customer Portal"]
    ACT["Local Activation: sahasra license activate sahasra-pro.lic"]
    DAEMON["Local sahasrad: Offline Verify via Embedded PubKey + Hot Reload"]

    BUY --> WH
    WH --> SVC
    SVC -->|"Construct LicenseClaims JSON"| SIGN
    SIGN -->|"SAHASRA-LIC-V1.key_id.payload.sig"| SVC
    SVC --> DB
    SVC --> DELIV
    DELIV --> ACT
    ACT -->|"Write 0600 ~/.sahasra/license.lic"| DAEMON
```

#### Core Engineering & Post-Sales Safeguards

1. **Physical Private Key Isolation (Zero Key Exposure)**: Ed25519 signing private keys reside exclusively inside Cloud KMS / HSM (or a tightly locked-down isolated key slot in an offline signing microservice). The Fulfillment API has least-privilege access only to invoke `Sign`, ensuring private keys cannot be exfiltrated even if the web tier is compromised.
2. **Webhook Idempotency & Replay Protection**: Uses `(provider, event_id, order_id)` as a unique idempotency key. Duplicate webhook deliveries for the same order return the existing issued record rather than minting uncontrolled duplicate licenses.
3. **Zero-Ticket Self-Serve Recovery Portal**: Customers authenticate to the Customer Portal via their checkout email at any time to re-download `.lic` files, fetch invoices, inspect `major_version_cap`, purchase Pro major-version upgrade packs, or adjust Team seat counts.
4. **Refunds & Seat-Count Adjustments**:
   - Standard refunds: Marked `refunded` in the ledger; abusive cases may have their `license_id` added to the optional CRL in subsequent releases.
   - Team seat expansions/reductions or renewals: Webhooks trigger issuance of a fresh License Key carrying updated `seats` / `expires_at` (preserving the same `org` attribution), which the team admin applies online with zero downtime via `sahasra license activate`.

### 6.3 Commercialization Validation Funnel, North Star Metric & Go/No-Go Gates

> [!NOTE]
> All conversion ranges and target thresholds below are early **Validation Hypotheses**. Because the client strictly upholds **Zero Telemetry by Default**, upper-funnel OSS metrics are measured exclusively via public package-manager counters (GitHub Releases / Homebrew / Crates.io), opt-in community surveys, and website/docs conversion analytics—never via covert local execution tracking.

#### Five-Stage Commercial Funnel & Core Metrics

| Funnel Stage | Definition | Key Observable Metrics (Hypotheses) | Growth Levers & Validation Instruments |
| :--- | :--- | :--- | :--- |
| **1. OSS Acquisition** | Developers download and install `sahasra` CLI / `sahasrad` / OSS Desk | GitHub Stars `>= 1,000`; cumulative unique installs across Homebrew / Releases | 60-second Swarm Grid multi-cursor & Zero-restart Takeover demo video; 30-second MCP onboarding templates for Claude Code / Codex / OpenClaw |
| **2. Core Activation** | Connect at least 1 external Agent (MCP) or complete a concurrent `sahasra swarm` run | `>= 70%` of the first 100 seed users complete their first end-to-end loop within 15 minutes | `sahasra mcp print-config`, one-command reproducible `examples/` templates, zero-config Chromium auto-detection |
| **3. North Star Retention (WASU)** | **Weekly Active Swarm Users**: consistently running `>= 3` multi-Hand Swarm / DAG or Control Deck Takeover sessions per week | `>= 30%` 4-week retention among initial seed users; `>= 200` weekly active power developers | High-frequency real pain points: unified Browser + CLI Enclave debugging, steady-state RAM Governor without OOM, checkpoint resume |
| **4. Pro Perpetual Conversion** | Weekly active power developers upgrade to a Pro one-time perpetual license (hypothesis: `$49–$99`) | **Weekly active power devs → Pro conversion hypothesis `2% – 5%`**; first milestone: **100 paying customers** | Purpose-built for heavy users: advanced Swarm Grid multi-cursor control, enhanced semantic multi-window sync, network audit replay, encrypted cross-machine Vault backups, template library |
| **5. Team Expansion & Cloud Overflow (Scale)** | Bottom-up adoption from individual Pro advocates into Team (`$19–$39/seat/month`), plus Cloud transparent overflow for high-concurrency workloads | Sign `>= 5` paying Team Design Partners (5–15 seats avg); positive Cloud overflow month-over-month repeat usage and positive gross margin (Eco `0.3×` compute optimization) | Zero-rewrite `cloud_on_pressure` switch in `enclave.toml` / `swarm-dag.toml`, SIEM compliance audit, E2EE remote Takeover, Hard Budget Cap protection |

#### Roadmap-Aligned Commercialization Go/No-Go Gates

1. **Gate C1 (Phase 3 / `v0.2.0-mvp`, Week 6) — Demand & Value Validation**:
   - Ship the open-source MVP and 60-second demo video alongside a non-transactional Pro feature-interest survey; interview at least 20 high-frequency seed users to rank the top 3 features with genuine willingness to pay.
2. **Gate C2 (Phase 4–5 / `v0.3.0-beta` – `v0.4.0-rc`, Weeks 8–10) — Pre-Sale Willingness-to-Pay Validation**:
   - Launch a limited **Early Supporter Pass** on **Polar** (validating actual payment rather than verbal enthusiasm) and verify the end-to-end Webhook → Ed25519 Signing Service → `sahasra license activate` offline verification loop.
   - **Criterion**: If real early conversion and retention fall markedly below hypotheses, prioritize iterating on core product experience or recalibrating the Pro feature bundle—**never invest heavily in cloud cluster infrastructure prematurely**.
3. **Gate C3 (Phase 6 / `v0.5.0`, Week 12+) — Pro GA Launch & Team Design Partner Signing**:
   - Stand up the private `sahasra-ee` repository, complete the notarized macOS `.dmg` signing pipeline, and launch Pro `v1.0` GA; simultaneously sign 3–5 engineering/QA Team Design Partners so real enterprise compliance and audit requirements drive `sahasra-ee-team` delivery.
4. **Gate C4 (Phase 7 Months 7–9 / `v1.x`) — Hybrid Cloud Phased Rollout**:
   - Once at least 3 Design Partners confirm concrete demand for hundred-Hand concurrency or unattended CI/CD overflow, integrate **Stripe Billing + Meters** and launch the Cloud (Hybrid) public beta, strictly enforcing the `Eco 0.3× / Full 1.0×` cost model and `Hard Budget Cap` to safeguard positive gross margins and user trust.

---

## Appendix: Open Commercial & Licensing Decisions Register (Open Commercial Assumptions)

Before entering the Phase 4 pre-sale and Phase 7 full commercial launch, the following five hypotheses must be finalized using seed-user feedback:

1. **Pro Pricing & Major-Version Upgrade Discount Policy**: Should final pricing anchor at `$49`, `$69`, or `$99`? Should major-version upgrades (e.g., `v1 -> v2`) offer a flat 50% loyalty discount, or include free major-version upgrades within 12 months of purchase? *(Recommendation: price the Early Supporter Pass at `$49` locked permanently to `v1.x`, set GA at `$69–$79` depending on feature depth, and guarantee a permanent 50% loyalty upgrade discount for existing holders.)*
2. **Exact UX Boundary Between OSS `apps/sahasra-desk` and Pro Desktop**: Keep the foundational Swarm Grid (2×2/3×3/4×4, color-coded virtual cursors, Zero-restart Takeover, basic pause/emergency-stop) 100% free in Community, while cleanly placing multi-group views, PiP multi-cursor orchestration, enhanced semantic sync templates, audit timeline replay, and encrypted Vault export in Pro—ensuring stellar Community goodwill alongside an intuitive Pro upgrade value proposition.
3. **Team Self-Hosted vs. Managed Control Plane Form Factor**: Prioritize shipping a single-binary / Docker Compose self-hosted `sahasra-team-server` for Team v1 (paired with offline/quarterly-renewed Ed25519 Team licenses) to eliminate enterprise data-egress concerns first, adding an optional hosted Team SaaS tier once customer volume warrants it.
4. **Cloud (Hybrid) Pricing Anchor & Free Trial Allowance**: During the Cloud beta, consider granting each verified developer a small one-time Hard-Cap-protected trial allowance (e.g., `$5` in Credit, gated against abuse via payment-method verification or aged GitHub accounts) so developers can experience `overflow_mode = "cloud_on_pressure"` with zero friction.
5. **Free Pro Program for Non-Profits, Education & Core OSS Contributors**: Automatically issue complimentary personal Pro perpetual licenses via the Signing Service to core community contributors with merged substantive PRs in the public `EazyLee30/sahasra` repository, reinforcing the open-source ecosystem flywheel.
