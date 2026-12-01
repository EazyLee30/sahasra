# Changelog

All notable changes to **Sahasra** will be documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.1.0/), and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html) (pre-`1.0.0` minor releases may introduce breaking API or schema changes while contracts stabilize).

## [Unreleased]

### Phase 1 Foundation (`feat/phase1-foundation`)

#### Added
- **Cargo Workspace Bootstrap**: Initialized the Rust `1.94.1` (pinned in `rust-toolchain.toml`), Edition `2024`, Cargo resolver `3` workspace covering all 8 core crates (`sahasra-core`, `sahasra-proto`, `sahasra-vault`, `sahasra-net`, `sahasra-runtime`, `sahasra-swarm`, `sahasrad`, `sahasra-cli`) with strict workspace lints (`unsafe_code = "deny"`, `clippy::unwrap_used = "deny"`, `clippy::expect_used = "deny"`, `clippy::dbg_macro = "deny"`, `clippy::pedantic = "warn"`).
- **`sahasra-core` Zero-IO Contracts**: Implemented pure domain models (`EnclaveConfig`, `HandId`, `HandKind`, `HandState`, orthogonal `EngineMode` × `InteractionMode`, `IsolationLevel`, `EnclavePolicyMode`), strongly typed TOML schemas (`enclave.toml`, `config.toml`, `tasks.toml`), control-plane protocol DTOs, policy evaluation, Open-Core extension traits (`sahasra-core::ext`), and offline Ed25519 `SAHASRA-LIC-V1` license/entitlement verification (`sahasra-core::commercial`).
- **`apps/sahasra-desk` Control Deck Scaffold**: Added the React 19 + TypeScript + Vite + Tauri v2 desktop application scaffold (excluded from the root Cargo workspace).
- **Architecture & Commercialization Specifications (`DOC-01`–`DOC-06`)**: Authored project charter, architecture and domain design, tech stack and `ADR-001`–`ADR-008`, 12-week roadmap and benchmark gates, Weeks 1–6 MVP specification, and commercialization/entitlements specification under `docs/`.
- **Project Documentation & Branding**: Added the SVG banner (`assets/banner.svg`), trilingual READMEs (`README.md`, `README.zh-CN.md`, `README.zh-TW.md`), and `Apache-2.0` `LICENSE`.
- **Supply-Chain & Governance Controls**:
  - Configured `cargo-deny` v2 (`deny.toml`) for RustSec advisory checks, permissive-only license enforcement (zero copyleft), dependency ban checks (`wildcards = "warn"` with `allow-wildcard-paths = true`), and strict crates.io-only source enforcement.
  - Added repository governance guides: [`CONTRIBUTING.md`](CONTRIBUTING.md), [`SECURITY.md`](SECURITY.md), and [`CHANGELOG.md`](CHANGELOG.md).

#### Changed
- **CI Workflow Hardening (`.github/workflows/ci.yml`)**: Added top-level `permissions: contents: read` and workflow-level `concurrency` cancellation, expanded `push` and `pull_request` triggers to cover `feat/**` integration branches alongside `main`, added `RUSTDOCFLAGS="-D warnings" cargo doc --workspace --no-deps` to the `ubuntu-latest` / `macos-latest` Rust matrix, and enforced `cargo-deny` and `apps/sahasra-desk` Bun frontend build gates.

---

### Stacked Wave 1/2 Deliverables *(in-flight stacked PRs targeting `feat/phase1-foundation` / `feat/wave1-core-layers`)*

The following vertical layers are being integrated via focused stacked PRs on top of the Phase 1 foundation:

- **`sahasra-vault`**: SQLite WAL `VaultStore`, session/task checkpoint persistence, `SqliteAuditSink`, and `SecretStore` abstraction.
- **`sahasra-net`**: L1/L2 domain and routing policy evaluator, Fail-Closed loopback proxy multiplexer, and metadata audit logging.
- **`sahasra-proto`**: `BrowserDriver` trait implementation, thin native CDP WebSocket client, AXTree compactor (`@hN:eM` handles), and Delta Diff (`--diff`) engine.
- **`sahasra-runtime`**: Hand lifecycle supervisor, browser process discovery/management, and `sysinfo` RAM budget governor.
- **`sahasra-swarm`**: Semaphore-bounded parallel fan-out scheduler, `petgraph` DAG runner, and Multi-Cursor broadcast bus.
- **`sahasrad`**: Local UDS (`0600`) + Axum `/v1` HTTP control plane and WebSocket event stream.
- **`sahasra-cli`**: Single-binary CLI, UDS control-plane client, MCP stdio bridge (`sahasra mcp`), and Ratatui terminal control deck (`sahasra top`).
- **`apps/sahasra-desk`**: Tauri v2 UDS bridge connecting the React Swarm Grid UI to `sahasrad`.
- **`examples/`**: Validated Quickstart playbook and runnable configuration examples.

[Unreleased]: https://github.com/EazyLee30/sahasra/compare/main...HEAD
