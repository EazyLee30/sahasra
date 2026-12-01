# Security Policy

Sahasra (*千手*) supervises local browser sessions, CLI processes, network proxy policies, and offline entitlements on developer workstations and servers. We take security boundaries, transparent threat modeling, and responsible disclosure seriously.

---

## 1. Supported Versions

Sahasra is currently in active pre-release development (`0.1.x`). Security fixes are applied to the active development branches until the first stable release.

| Version / Branch | Status | Security Fixes |
| :--- | :--- | :--- |
| `0.1.x` (`feat/phase1-foundation`, `main`) | Pre-release (active development) | Supported |
| `< 0.1.0` | Superseded | Not supported |

---

## 2. Threat Model & Core Security Invariants

### 2.1 Local Control Plane & UDS `0600` Boundary

- **Local-only IPC by default**: `sahasrad` acts as a local **Runtime Supervisor / Control Plane** over a Unix Domain Socket (`~/.sahasra/sahasrad.sock`) placed inside `~/.sahasra/` (`0700`) with strict owner-only **`0600`** permissions.
- **Same-UID peer authentication**: Community Edition authenticates local callers using `LocalUidAuthProvider` and OS Unix socket peer credentials (`UCred`), restricting control-plane access to the owning OS user.
- **Zero unauthenticated TCP listeners by default**: `sahasrad` does **not** bind `0.0.0.0` or expose unauthenticated `127.0.0.1` HTTP ports by default. This eliminates browser-originated localhost CSRF and DNS Rebinding attacks against active browser sessions. (Any optional local debug HTTP listener requires explicit opt-in bound to loopback with a high-entropy Bearer token.)

### 2.2 Enclave Isolation & Fail-Closed Network Proxy

- **Per-Enclave isolation**: Each Enclave isolates its browser user-data profile directory, locale/timezone settings, network policy, and credential vault references (`vault://...` — plaintext secrets are prohibited in declarative TOML configs).
- **Three-tier automation guardrails (`policy.mode`)**:
  - `autonomous`: Authorized agents may create and operate Hands within configured RAM, timeout, and network rules.
  - `supervised`: Suspends agent actions matching `pause_on_urls` or `pause_on_actions` and requires human approval or zero-restart `takeover`.
  - `human_only`: Strictly hidden from `rmcp` MCP servers, external agent APIs, and multi-cursor broadcast.
- **High-sensitivity multi-cursor safety lock**: High-sensitivity and production enclaves enforce `allow_multi_cursor = false` by default (and enabling multi-cursor is unconditionally forbidden in `human_only` enclaves). The broadcast bus enforces this gate before dispatching any `/sync` event so bulk interactions in test windows cannot trigger unintended actions in sensitive sessions.
- **Layered L1 / L2 / L3 network isolation & Fail-Closed proxy**:
  - **L1 (Application Loopback Proxy & Env Injection)**: Per-Enclave loopback proxy multiplexer (`127.0.0.1`) with unified `--proxy-server` and `HTTP_PROXY` / `HTTPS_PROXY` / `ALL_PROXY` injection across Browser and CLI Hands; fails closed at the proxy when upstream is unreachable or policy denies a request.
  - **L2 (Protocol Leak Reduction & Metadata Audit)**: Remote DNS resolution over proxy tunnels, WebRTC non-proxied UDP restriction (`disable_non_proxied_udp`), pre-flight egress IP/ASN checks, `allow_domains` / `deny_domains` enforcement (`deny_domains` always takes precedence), metadata-only audit logging (`audit_log = "metadata"`, with **no default HTTPS MITM decryption**), and bypass of shared public static asset caches when `strict_isolation = true`.
  - **L3 (OS / Container Enforcement)**: Kernel-level containment via Linux Network Namespaces + `nftables` (or container `--network=none` bridge for macOS / high-sensitivity workloads). Requests for `l3` isolation never silently downgrade to `l1`/`l2`.
- **Honest security scope**: Sahasra is a **local workspace policy enforcement, process supervision, and leak-reduction runtime — not a hardware hypervisor or VM sandbox**, and makes no "anti-ban" or "platform-evasion" claims. L1 and L2 govern proxy-aware browser and CLI processes; untrusted binaries that ignore proxy configuration or open raw sockets require L3 OS/container containment.

### 2.3 Offline Ed25519 License Verification (No Phone-Home Telemetry)

- **Domain-separated strict Ed25519 verification**: Commercial entitlements (`Pro`, `Team`, `CloudHybrid`) use the portable format `SAHASRA-LIC-V1.<key_id>.<payload_b64>.<sig_b64>` (RFC 4648 base64url unpadded, bounded to `<= 24 KiB` encoded payload to mitigate DoS). Verification is implemented as a zero-IO pure function in `sahasra-core::commercial` using `ed25519_dalek::VerifyingKey::verify_strict` over the domain-separated signing input `"SAHASRA-LIC-V1." || key_id || "." || payload_b64` against an embedded trusted public key ring (`key_id` rotation with `Active`, `VerifyOnly`, and `Revoked` states).
- **Local file protection**: Local license files at `~/.sahasra/license.lic` are stored with strict **`0600`** owner-only permissions (CI and container environments may also use `SAHASRA_LICENSE_KEY` or `SAHASRA_LICENSE_FILE`).
- **Zero default telemetry & zero hardware fingerprinting**: License verification requires zero outbound network requests, performs no phone-home heartbeats, and collects no hardware identifiers (MAC addresses, serial numbers), visited URLs, DOM snapshots, or Enclave names.
- **Fail-open optional CRL**: Optional signed offline Certificate Revocation Lists (for fraud or compromised key remediation) are strictly **fail-open** — offline or air-gapped environments are never locked out due to missing or unreachable revocation endpoints.

### 2.4 Memory Safety & Supply-Chain Controls

- **Memory and panic safety**: Root `Cargo.toml` enforces `unsafe_code = "deny"`, `clippy::unwrap_used = "deny"`, `clippy::expect_used = "deny"`, and `clippy::dbg_macro = "deny"` across all workspace crates.
- **Automated supply-chain auditing**: CI enforces `cargo deny check advisories licenses bans sources --all-features` via [`deny.toml`](deny.toml), auditing RustSec security advisories, restricting dependencies to a permissive-only license allowlist (zero copyleft), warning on wildcard version specifiers and duplicate crate versions (`wildcards = "warn"` alongside `allow-wildcard-paths = true` until internal workspace path dependencies are versioned or marked `publish = false`), and denying unknown registries or git sources.
- **Reproducible lockfiles**: `Cargo.lock` and `apps/sahasra-desk/bun.lock` are committed and verified in CI.

---

## 3. Reporting a Vulnerability

**Please do NOT open public GitHub issues, pull requests, or discussions for suspected security vulnerabilities.**

### How to Report

Report security issues confidentially using **GitHub Private Vulnerability Reporting**:

- **Advisory submission URL**: <https://github.com/EazyLee30/sahasra/security/advisories/new>

### What to Include

To help us triage and remediate quickly, please provide:

1. **Summary & affected component**: Crate or app name (e.g., `sahasrad`, `sahasra-net`, `sahasra-core`, `sahasra-vault`, `apps/sahasra-desk`), version, and commit SHA.
2. **Reproduction steps**: Minimal proof-of-concept, configuration (`enclave.toml` / CLI flags), and exact steps to reproduce locally.
3. **Security impact**: Which invariant is broken (e.g., UDS authorization bypass, Enclave or `human_only` boundary escape, proxy fail-open / domain-policy bypass, Ed25519 signature verification bypass, or secret leakage to disk/logs).
4. **Environment details**: Operating system and architecture, Rust toolchain version, and browser engine version (if relevant).
5. **Suggested fix or mitigation** (optional).

### Response & Triage Timeline

| Stage | Target SLA |
| :--- | :--- |
| **Initial acknowledgement** | Within **72 hours** |
| **Triage, severity classification, and remediation plan** | Within **7 days** |
| **Progress updates** | At least every **14 days** until resolved |
| **Fix target (Critical / High)** | Within **30 days** |
| **Fix target (Medium / Low)** | Within **90 days** |

### Coordinated Disclosure Policy

- We follow a **90-day coordinated disclosure window** from initial report receipt (or earlier by mutual agreement once a fix and advisory are published).
- Reporters will be credited in the published GitHub Security Advisory and [`CHANGELOG.md`](CHANGELOG.md) unless they request anonymity.
- **Out-of-scope**: Reports that require already-compromised host root or arbitrary code execution as the same OS user outside Sahasra's documented threat model, or bypass of L1/L2 application proxies by raw-socket/proxy-ignoring binaries when L3 containment is not enabled.
