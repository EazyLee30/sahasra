# Contributing to Sahasra

Thank you for your interest in contributing to **Sahasra** (*千手*), a local-first agent browser runtime and control plane written in Rust.

This guide covers the workspace architecture, local toolchain setup, stacked-PR and licensing workflow, mandatory verification gates, and code-quality standards.

---

## 1. Workspace Layout & Crate Map

Sahasra is organized as an 8-crate Rust Cargo workspace plus a Tauri v2 desktop application. Internal crate dependencies form a strict directed acyclic graph rooted at the zero-IO `sahasra-core` crate.

| Path | Kind | Responsibility & Boundaries |
| :--- | :--- | :--- |
| `crates/sahasra-core` | Library (Workspace) | Pure zero-IO domain models (Enclave/Hand lifecycle, orthogonal `EngineMode` × `InteractionMode`), TOML schemas, control-plane DTOs, policy evaluation, Open-Core extension traits (`sahasra-core::ext`), and offline Ed25519 entitlement contracts (`sahasra-core::commercial`). **Must never introduce disk, network, DB, or async-IO dependencies.** |
| `crates/sahasra-proto` | Library (Workspace) | Pluggable `BrowserDriver` trait, thin native CDP WebSocket client, AXTree compactor, stable short handles (`@hN:eM`), Delta Diff (`--diff`), and batch macro executor. Depends only on `sahasra-core`. |
| `crates/sahasra-vault` | Library (Workspace) | SQLite WAL (`sqlx`) persistence, session/task checkpoints, `AuditSink` storage, and secret store / OS Keychain abstraction. Depends only on `sahasra-core`. |
| `crates/sahasra-net` | Library (Workspace) | Layered L1/L2/L3 network enclave policy evaluator, Fail-Closed loopback proxy multiplexer, pre-flight audit, and metadata telemetry. Depends only on `sahasra-core`. |
| `crates/sahasra-runtime` | Library (Workspace) | Hand lifecycle supervisor, browser process discovery/management, `sysinfo` global RAM budget governor, CoW profile cloning, hibernation, and engine migration pipelines. |
| `crates/sahasra-swarm` | Library (Workspace) | Semaphore-bounded parallel Swarm fan-out scheduler, `petgraph` mixed Browser + CLI DAG runner, and Multi-Cursor broadcast bus. |
| `crates/sahasrad` | Binary + Library (Workspace) | Unified local Runtime Supervisor / Control Plane daemon (UDS `0600` + Axum HTTP/WS + `rmcp` MCP Server). Sole state writer; composes all 6 library crates. |
| `crates/sahasra-cli` | Binary (Workspace) | Single-binary CLI (`sahasra`), UDS control-plane client, Ratatui terminal control deck (`sahasra top`), offline license verifier, and MCP stdio bridge (`sahasra mcp`). Never reads SQLite or spawns managed browsers directly. |
| `apps/sahasra-desk` | Tauri v2 + React 19 App | Local Swarm Grid, virtual multi-cursor telemetry, and zero-restart human takeover UI. **Note:** `apps/sahasra-desk/src-tauri` is explicitly excluded from the root Cargo workspace (`exclude = ["apps/sahasra-desk/src-tauri"]` in root `Cargo.toml`). |

For full subsystem contracts and architecture decisions, see [`docs/02-architecture-and-domain-design.md`](docs/02-architecture-and-domain-design.md), [`docs/03-tech-stack-and-adrs.md`](docs/03-tech-stack-and-adrs.md), [`docs/05-mvp-specification.md`](docs/05-mvp-specification.md), and [`docs/06-commercialization-and-entitlements.md`](docs/06-commercialization-and-entitlements.md).

---

## 2. Local Development Setup

### Prerequisites

- **Rust toolchain (`1.94.1`)**: Pinned in [`rust-toolchain.toml`](rust-toolchain.toml) (`channel = "1.94.1"`, components `rustfmt` and `clippy`). The workspace targets **Rust Edition `2024`** with **Cargo resolver `3`** (`rust-version = "1.94.1"`). If you use `rustup`, the pinned toolchain is installed and selected automatically when running `cargo` inside this repository.
- **JavaScript runtime (`apps/sahasra-desk`)**: **Bun `1.3+`** (recommended; matches CI and `apps/sahasra-desk/bun.lock`) or **Node.js `24+`**.
- **Supply-chain auditor (optional locally, enforced in CI)**: Install [`cargo-deny`](https://embarkstudios.github.io/cargo-deny/) to run license, advisory, ban, and source audits locally:
  ```bash
  cargo install --locked cargo-deny
  ```
- **Target platforms**: macOS Apple Silicon (`arm64`, Tier 1 desktop) and Linux (`x86_64` / `arm64`, Tier 1 server/CI).

`Cargo.lock` and `apps/sahasra-desk/bun.lock` are committed so local and CI builds remain reproducible.

---

## 3. Stacked-PR Workflow, Commit Hygiene & Licensing

### Branching & Stacked PRs

- Branch off **`feat/phase1-foundation`** or the active integration branch (e.g., `feat/wave1-core-layers`) when contributing stacked feature work, and target that base branch in your PR.
- Keep PRs **small, focused, and scoped to disjoint files or crates** so stacked branches rebase cleanly and reviewers can audit each architectural layer independently.
- Avoid mixing unrelated refactors, formatting churn, or cross-crate rewrites into a feature PR.

### Commit Messages & DCO Sign-Off

- Follow **[Conventional Commits](https://www.conventionalcommits.org/)** (e.g., `feat(sahasra-net): add L2 domain policy evaluator`, `fix(sahasrad): handle stale UDS socket cleanup`, `docs: add CONTRIBUTING and SECURITY guides`, `ci: enforce rustdoc warnings`).
- **Developer Certificate of Origin (DCO) sign-off is required** on every commit (per [`docs/06-commercialization-and-entitlements.md`](docs/06-commercialization-and-entitlements.md) §1.3 and `ADR-008`). Sign off commits with `-s`:
  ```bash
  git commit -s -m "feat(sahasra-proto): add AXTree delta diff compactor"
  ```
  This appends a `Signed-off-by: Your Name <you@example.com>` trailer certifying that you have the right to submit the contribution under the project's **Apache-2.0** license. Sahasra uses lightweight DCO sign-off rather than a heavyweight CLA.

### Apache-2.0 Open-Core & Zero-Copyleft Boundary

Sahasra strictly enforces a clean **Apache-2.0 Open-Core** boundary (`ADR-008` and [`docs/06-commercialization-and-entitlements.md`](docs/06-commercialization-and-entitlements.md) §1.3):

- **Zero copyleft / source-available dependencies**: Never add crates licensed under `AGPL-*`, `GPL-*`, `LGPL-*`, `SSPL-*`, or `BUSL-*` anywhere in the direct or transitive Rust dependency tree. All dependencies must pass the permissive allowlist in [`deny.toml`](deny.toml).
- **Out-of-process BYOB browser engines only**: External browser engines with copyleft licenses (such as Lightpanda under `AGPL-3.0-only`) or upstream redistribution terms (such as Chrome for Testing) must **never** be statically linked, FFI-bound, vendored, or bundled in this repository. They may only be integrated as out-of-process BYOB (Bring Your Own Binary) engines over standard protocols (CDP / WebDriver BiDi).
- **Clean Open-Core separation**: The public repository must build and run as a complete, uncrippled Community Edition with zero dependencies on private crates, proprietary binaries, or commercial signing keys. Commercial extensions compose externally via the traits in `sahasra-core::ext`.

---

## 4. Mandatory Local Verification Gates

Run the merge checks from a clean commit before opening or updating a pull request.

```bash
scripts/verify-workspace.sh --ci
scripts/verify-workspace.sh --ci --verify <printed-evidence-directory>
```

The runner uses the pinned Rust toolchain through rustup, cargo-deny, Bun, Node,
Python 3.9+, Ruby, OpenSSL with Ed25519 support, the native Tauri build
prerequisites and a local Chrome or Chromium.
Set `SAHASRA_CHROMIUM_BIN` for a custom browser path. Linux also needs OpenSSL and
NSS `certutil` for the temporary HTTPS fixture. macOS reports that check as
inapplicable. Run both platforms for cross-platform coverage.

The first step compares the commands with [CI](.github/workflows/ci.yml).
Frozen dependencies, real browser tests, the dedicated ignored suites and
three P0 trials are required. The eight synthetic gates must all pass. The
loopback harness leaves native Desk CPU usage unmeasured. Only macOS-specific
packaging checks can skip on Linux. On macOS the prebuilt Desk bundle is
optional. To include it, run `bun install --frozen-lockfile` and then
`bun run tauri build --ci --no-sign --bundles app -- --locked` from
`apps/sahasra-desk` before starting the checks. The shorter verification modes
remain available for development.

Each run writes `report.json`, logs and browser reports to a new directory
under `target/local-ci/`. Use `--ci --out <new-directory>` to keep them elsewhere
outside the checkout. Keep raw logs private. `--verify` checks the plan, hashes
and results against the current Git tree, so it also works after a squash
with identical contents. It does not rerun the checks.

Individual commands for diagnosing a failure include

```bash
# 1. Formatting
cargo fmt --all -- --check

# 2. Compilation across all targets (libs, bins, tests, examples)
cargo check --workspace --all-targets

# 3. Clippy with warnings denied
cargo clippy --workspace --all-targets -- -D warnings

# 4. Unit and integration tests
cargo test --workspace

# 5. Rustdoc build with warnings denied
RUSTDOCFLAGS="-D warnings" cargo doc --workspace --no-deps

# 6. Supply-chain, advisory, license, ban, and source audit
cargo deny --all-features --locked check advisories licenses bans sources

# 7. Control Deck frontend typecheck and production build
cd apps/sahasra-desk && bun install --frozen-lockfile && bun run build
```

---

## 5. Workspace Lint & Code-Quality Policy

All workspace crates inherit `[workspace.lints]` from the root [`Cargo.toml`](Cargo.toml). New crates must include `[lints] workspace = true`.

| Lint | Level | Policy & Rationale |
| :--- | :--- | :--- |
| `unsafe_code` | **`deny`** | Safe Rust only across the workspace. Any strictly necessary OS FFI primitive requires localized justification, minimal scope, and a `// SAFETY:` invariant comment. |
| `clippy::unwrap_used` | **`deny`** | Production code must propagate errors via `Result` / `SahasraError`. Test modules may scope `#[allow(clippy::unwrap_used)]` under `#[cfg(test)]` only. |
| `clippy::expect_used` | **`deny`** | Same zero-panic rule as `unwrap_used`; prefer explicit error context. |
| `clippy::dbg_macro` | **`deny`** | Never commit `dbg!()` calls; use structured `tracing` spans and events. |
| `clippy::pedantic` | **`warn`** | Enforced as errors in CI via `-D warnings` (with minor noise lints `module_name_repetitions`, `missing_errors_doc`, `missing_panics_doc`, `must_use_candidate`, `return_self_not_must_use`, and `doc_markdown` explicitly allowed in `Cargo.toml`). |
| `missing_debug_implementations` | **`warn`** | Public types must implement `Debug` (redact any secret fields). |
| `unreachable_pub` | **`warn`** | Keep visibility tight; avoid `pub` items inside private modules unless intentionally re-exported. |
| `clippy::todo` | **`warn`** | Do not leave unresolved `todo!()` macros in merged code. |

### Additional Engineering Hygiene

- **Keep `sahasra-core` pure**: Add zero I/O, filesystem, socket, or async-runtime-driver calls to `crates/sahasra-core`.
- **Redact secrets**: Never log proxy credentials, cookies, tokens, TOTP secrets, or expanded `{{secret}}` values in `tracing` logs, error messages, or audit records.
- **Test new behavior**: Add unit tests for domain/policy invariants and regression tests for bug fixes before requesting review.

---

## 6. Security Issues

Do **not** open public issues or pull requests for security vulnerabilities. Follow the responsible disclosure process in [`SECURITY.md`](SECURITY.md).
