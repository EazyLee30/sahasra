# 07 — Sahasra Quickstart & 60-Second MVP Demo Playbook

> **SAHASRA — The Agent Runtime for the Web. One mind. A thousand hands. Local-first. Multi-engine. Agent-agnostic.**
>
> **快速上手与 60 秒 MVP 演示剧本（Quickstart & Demo Playbook）** — From building the Rust workspace and Control Deck to running validated `examples/`, a 6-Hand parallel Swarm, Zero-restart Takeover, MCP integration (Claude Code & Codex), and offline Ed25519 license inspection.

| Document Attribute | Value |
| :--- | :--- |
| **Document ID** | `DOC-07` |
| **Related Specs** | [04 Project Plan & Roadmap](./04-project-plan-and-roadmap.md) · [05 MVP Specification](./05-mvp-specification.md) · [06 Commercialization & Entitlements](./06-commercialization-and-entitlements.md) |
| **Validated Examples** | [`examples/`](../examples/) — schema-checked by [`crates/sahasra-core/tests/examples_validation.rs`](../crates/sahasra-core/tests/examples_validation.rs) |
| **Daemon Role** | `sahasrad` = **Runtime Supervisor / Control Plane** (not a hardware hypervisor) |
| **Toolchain Baseline** | Rust `1.94.1+` (Rust 2024 Edition) · Bun `1.3+` / Node.js `24+` · Local Chromium / Chrome |

> [!NOTE]
> **Honest Scope & Status / 诚实边界说明**
> - **Validated today on `feat/wave1-core-layers`**: All TOML & JSON templates under `examples/` are strictly parsed and tested against `sahasra-core` (`deny_unknown_fields`) and `DefaultPolicyHook`; core protocol (`sahasra-proto`), persistence (`sahasra-vault`), network policy (`sahasra-net`), and the Control Deck UI (`apps/sahasra-desk`, interactive Demo + Live bridge modes) build and pass tests locally.
> - **Stacked MVP CLI/Daemon flow**: The end-to-end `sahasrad` / `sahasra` CLI commands below follow the frozen [05 MVP Specification](./05-mvp-specification.md) and [06 Commercialization Spec](./06-commercialization-and-entitlements.md) contracts wired by the stacked runtime, swarm, daemon, and CLI branches.
> - **No unmeasured hardware promises**: This guide intentionally makes **zero** unmeasured claims about fixed RAM footprints, fixed cold-start milliseconds, fixed token-reduction percentages, or "0 MB" hibernation. All performance claims are gated behind reproducible Benchmark Gates (`BG-01`–`BG-07` in [DOC-04](./04-project-plan-and-roadmap.md)).

---

## 1. Prerequisites & Build / 环境准备与构建

### Prerequisites

- **Rust**: `rustc 1.94.1+` / `cargo 1.94.1+` (pinned in [`rust-toolchain.toml`](../rust-toolchain.toml))
- **Frontend (Control Deck)**: `bun 1.3+` (recommended) or `node 24+`
- **Browser (`full` engine)**: Local Chromium or Google Chrome (auto-discovered at launch, or overridden via `chromium_bin` in `config.toml` / `SAHASRA_CHROMIUM_BIN`)

### Build the Rust Workspace & Validate Examples

```bash
# 1. Build all Rust workspace crates (sahasra-core, proto, vault, net, runtime, swarm, sahasrad, sahasra-cli)
cargo build --workspace

# 2. Run the full test suite — including automated validation of every file in examples/
cargo test --workspace

# 3. Run only the example schema & policy invariant test suite
cargo test -p sahasra-core --test examples_validation
```

### Build the Control Deck (`apps/sahasra-desk`)

```bash
cd apps/sahasra-desk
bun install
bun run build

# Optional: launch the interactive Control Deck UI in development mode
# (runs in Demo mode by default; point VITE_SAHASRA_DAEMON_URL when attaching to a live debug bridge)
bun run dev
```

---

## 2. Seed `~/.sahasra/` from Validated `examples/` / 使用验证示例初始化本地目录

Every file under [`examples/`](../examples/) is validated in CI against `sahasra_core::config` (`#[serde(deny_unknown_fields)]`) and `DefaultPolicyHook`:

| Example File | Destination Path | Purpose & Enforced Invariants |
| :--- | :--- | :--- |
| [`examples/config.toml`](../examples/config.toml) | `~/.sahasra/config.toml` | Global daemon config (`schema_version = 1`, `max_ram_mb = 4096`, `max_concurrent_hands = 8`, `default_enclave = "work"`, `overflow_mode = "local_only"`). |
| [`examples/enclaves/work.toml`](../examples/enclaves/work.toml) | `~/.sahasra/enclaves/work/enclave.toml` | `autonomous` mode, `full`/`chromium`, `l2` network with `allow_domains`/`deny_domains`, `audit_log = "metadata"`, shared public static asset cache enabled (`strict_isolation = false`). |
| [`examples/enclaves/supervised-ops.toml`](../examples/enclaves/supervised-ops.toml) | `~/.sahasra/enclaves/supervised-ops/enclave.toml` | `supervised` mode pausing external agents on `*checkout*`, `*billing*`, `*login*`, `*2fa*` and `["submit", "delete"]`; `require_full_from_start`, `strict_isolation = true`, `allow_multi_cursor = false`, `vault://` secret slot. |
| [`examples/enclaves/personal-human-only.toml`](../examples/enclaves/personal-human-only.toml) | `~/.sahasra/enclaves/personal-human-only/enclave.toml` | `human_only` mode (completely invisible to `McpAgent` and `ExternalApi`), `strict_isolation = true` (unconditionally disables shared asset caching), `allow_multi_cursor = false`. |
| [`examples/swarms/competitor-research.toml`](../examples/swarms/competitor-research.toml) | `~/.sahasra/swarms/competitor-research.toml` | 6-task parallel `SwarmTaskFile` exercising all `ActKind` variants (`navigate`, `click`, `type`, `key`, `wait_ms`, `eval`). |
| [`examples/mcp/claude-code.json`](../examples/mcp/claude-code.json) | Claude Code MCP config | Ready-to-paste `mcpServers.sahasra` entry (`sahasra mcp --client-name claude-code`). |
| [`examples/mcp/codex.json`](../examples/mcp/codex.json) | Codex MCP config | Ready-to-paste `mcpServers.sahasra` entry (`sahasra mcp --client-name codex`). |

### Copy Examples into `~/.sahasra/`

```bash
# Optional: set SAHASRA_HOME=/tmp/sahasra-demo to run in a clean sandbox directory
SAHASRA_DIR="${SAHASRA_HOME:-$HOME/.sahasra}"

mkdir -p "$SAHASRA_DIR" \
  "$SAHASRA_DIR/enclaves/work" \
  "$SAHASRA_DIR/enclaves/supervised-ops" \
  "$SAHASRA_DIR/enclaves/personal-human-only" \
  "$SAHASRA_DIR/swarms"
chmod 700 "$SAHASRA_DIR"

cp examples/config.toml "$SAHASRA_DIR/config.toml"
cp examples/enclaves/work.toml "$SAHASRA_DIR/enclaves/work/enclave.toml"
cp examples/enclaves/supervised-ops.toml "$SAHASRA_DIR/enclaves/supervised-ops/enclave.toml"
cp examples/enclaves/personal-human-only.toml "$SAHASRA_DIR/enclaves/personal-human-only/enclave.toml"
cp examples/swarms/competitor-research.toml "$SAHASRA_DIR/swarms/competitor-research.toml"
```

> [!TIP]
> **Plaintext Secrets Are Rejected / 禁止在 TOML 中写入明文密钥**
> Both `network.upstream_proxy_ref` and `policy.vault_slots.*` enforce `vault://...` URI syntax in `EnclaveConfig::validate()`. Plaintext passwords or proxy URLs with embedded credentials fail fast with `InvalidConfig`.

---

## 3. Start `sahasrad` & Create Your First Hand / 启动控制平面与首个 Hand

```bash
# 1. Start the local Runtime Supervisor (creates 0600 UDS socket at ~/.sahasra/sahasrad.sock)
sahasra start --ram-budget 4096MiB --max-hands 8
# Or run in the foreground with structured stderr logs:
# sahasra start --foreground --ram-budget 4096MiB

# 2. Verify daemon health and UDS socket permissions (expect srw------- / 0600)
ls -la "${SAHASRA_HOME:-$HOME/.sahasra}/sahasrad.sock"
sahasra status --json

# 3. Create an isolated Chromium Full Hand inside the `work` Enclave
sahasra hand create \
  --name research \
  --enclave work \
  --engine full \
  --interaction observe \
  --url https://example.com

# 4. Inspect compact AXTree snapshot (@h1:eN handles) and Delta Diff via UDS
curl -s --unix-socket "${SAHASRA_HOME:-$HOME/.sahasra}/sahasrad.sock" \
  -X POST http://localhost/v1/hands/h1/snapshot \
  -H 'content-type: application/json' \
  -d '{"mode":"full"}'

curl -s --unix-socket "${SAHASRA_HOME:-$HOME/.sahasra}/sahasrad.sock" \
  -X POST http://localhost/v1/hands/h1/snapshot \
  -H 'content-type: application/json' \
  -d '{"mode":"diff","since_rev":1}'
```

---

## 4. The 60-Second MVP Demo Playbook / 60 秒 MVP 端到端演示剧本

This playbook mirrors the Week 6 `v0.2.0-mvp` showcase defined in [DOC-04](./04-project-plan-and-roadmap.md) and [DOC-05](./05-mvp-specification.md): **6-way parallel Swarm + live TUI / Control Deck observation + `supervised` policy pause + Zero-restart Takeover & Resume**.

```mermaid
flowchart LR
    S1["0:00 Start sahasrad + Desk / top"] --> S2["0:10 Launch 6-Hand Swarm"]
    S2 --> S3["0:25 Supervised Gate Pauses 1 Hand"]
    S3 --> S4["0:35 Zero-restart Takeover (same Chromium PID)"]
    S4 --> S5["0:50 Resume + Fresh snapshot_rev"]
    S5 --> S6["0:55 Swarm Finishes + Clean Stop"]
```

### Step-by-Step Timeline

| Window | Operator Action | What to Point Out |
| :---: | :--- | :--- |
| **`0:00–0:10`** | Start `sahasrad`, open **Control Deck** (`apps/sahasra-desk`) in `3×2` Swarm Grid layout, and open `sahasra top` in Terminal 1. | UDS socket is `0600` local-only; global RAM Budget bar (`Used / 4096 MiB`) and edition badge (`Community`) are visible at the top. |
| **`0:10–0:25`** | In Terminal 2, launch the 6-task parallel sweep:<br>`sahasra swarm --concurrency 6 --task examples/swarms/competitor-research.toml` | All 6 Hands (`t1`–`t6`) light up concurrently across `work` and `supervised-ops`. Color-coded Agent Multi-Cursor pills and live RSS telemetry stream into Control Deck and `sahasra top`. |
| **`0:25–0:35`** | Have a supervised Hand (or MCP agent in `supervised-ops`) navigate to a URL matching `*checkout*` or `*billing*`, or attempt `submit`/`delete`. | `DefaultPolicyHook` returns `PolicyDecision::RequireApproval`. Only that Hand transitions `Running -> Paused` while the other 5 Hands continue uninterrupted. |
| **`0:35–0:50`** | Trigger **Zero-restart Takeover**: press **`1`–`9`** in Control Deck, press **`g`** in `sahasra top`, or run:<br>`sahasra takeover h6 --reason "verify checkout gate"` | The Hand enters `Paused(Takeover)` **without restarting Chromium** — DOM, JS heap, form drafts, and WebSocket sessions stay intact while the agent command queue is frozen. Complete the human step directly in the focused viewport. |
| **`0:50–0:55`** | Hand control back: press **`Esc`** in Control Deck, press **`p`** in `sahasra top`, or run:<br>`sahasra resume h6 --snapshot --note "approved, continue"` | `sahasrad` captures a fresh AXTree snapshot, increments `snapshot_rev` (preventing stale `@hN:eM` handles), unfreezes the agent queue, and delivers your handoff note. |
| **`0:55–1:00`** | Confirm all 6 Swarm tasks complete, then stop cleanly:<br>`sahasra stop` | Verify zero orphan browser processes remain (`pgrep -fl "sahasra/enclaves"` returns empty) and stale socket cleanup completes. |

### Terminal Shortcuts Cheat Sheet (`sahasra top` & Control Deck)

- **`sahasra top` (Ratatui TUI)**: `g` Takeover · `p` Pause / Resume · `h` Hibernate (Session Resume checkpoint) · `Enter` Inspect · `/` Filter · `q` Quit (leaves `sahasrad` running)
- **Control Deck (`apps/sahasra-desk`)**: `1`–`9` Zero-restart Takeover on card · `Esc` Resume Agent & return to grid · `Space` Pause / Resume · `[` / `]` Cycle grid density (`2×2` / `3×2` / `3×3`) · `f` Filter Takeover/Paused cards

---

## 5. Honest Execution, Transition & Isolation Boundaries / 诚实能力与边界对照

Sahasra explicitly separates **Engine Mode** (`full` vs `eco`) from **Interaction Mode** (`headless` / `observe` / `takeover`) and never conflates its three state-transition mechanisms:

| Mechanism | Phase | Engine Scope | Process Restart? | Exact State Contract |
| :--- | :---: | :--- | :---: | :--- |
| **Zero-restart Takeover** (`sahasra takeover` / `resume`) | **MVP** | `full` (`chromium`) only | **No** | Switches `Running[Headless/Observe] <-> Paused[Takeover]` inside the **same Chromium process** via CDP Screencast + `Input.dispatch*`. Preserves live DOM, JS heap, form drafts, and WebSockets. Refreshes `snapshot_rev` on resume. |
| **Session Resume** (`sahasra hand hibernate` / `resume --from-hibernate`) | **MVP** | `full` (and `eco` in Phase 5) | **Yes** (intentional) | Saves current URL, Enclave profile state, and encrypted checkpoint to SQLite WAL (`state.db`), then **terminates the browser process** to reclaim RAM. Relaunches on demand from the checkpoint. |
| **Engine Migration** (`eco <-> full`) | **Phase 5** | Cross-engine (`obscura`/`moli`/BYOB `lightpanda` ↔ `chromium`) | **Yes** | **Best-effort** transfer of URL, cookies, and `localStorage` accompanied by an explicit `MigrationReport` warning about non-migrated state (JS memory heap, `sessionStorage`, complex `IndexedDB`, live WebSockets). |

### Honest Layered Network Isolation (`sahasra-net`)

Sahasra positions network isolation for **workspace network policy, domain allow/deny gates, metadata audit, and leak reduction** — never as an "anti-ban" or fingerprint-evasion promise:

- **L1 (Application Layer, cross-platform default)**: Per-Enclave `127.0.0.1` loopback proxy multiplexer + Chromium `--proxy-server` + unified CLI proxy env injection; Fail-Closed when `routing_mode = "proxy"` and upstream is missing/unhealthy. Cannot stop uncooperative native binaries that bypass proxy env vars.
- **L2 (Protocol Mitigation + Audit, cross-platform default)**: Adds remote DNS resolution rules, `disable_non_proxied_udp` WebRTC policy, upstream preflight checks, case-insensitive `deny_domains` / `allow_domains` evaluation, metadata-only audit logging (no HTTPS MITM decryption), and unconditional shared-cache bypass when `strict_isolation = true`.
- **L3 (`l3_linux` / `l3_container`, OS-level)**: Kernel-enforced Fail-Closed egress via Linux Network Namespace + `nftables` (Linux only) or container `--network=none` + UDS bridge. Never silently downgraded on unsupported hosts.

---

## 6. Connect External Agents via MCP / 接入 Claude Code 与 Codex

`sahasra mcp` is a thin, stateless JSON-RPC 2.0 `stdio` bridge to `sahasrad` over UDS: `stdout` is strictly reserved for MCP protocol frames and all diagnostic logs go to `stderr`.

### Claude Code (`examples/mcp/claude-code.json`)

Copy [`examples/mcp/claude-code.json`](../examples/mcp/claude-code.json) into your project `.mcp.json` or Claude Code user MCP config:

```json
{
  "mcpServers": {
    "sahasra": {
      "command": "sahasra",
      "args": ["mcp", "--client-name", "claude-code"]
    }
  }
}
```

### Codex (`examples/mcp/codex.json`)

Copy [`examples/mcp/codex.json`](../examples/mcp/codex.json) into your Codex MCP JSON configuration (or map the same `command` / `args` into `~/.codex/config.toml`):

```json
{
  "mcpServers": {
    "sahasra": {
      "command": "sahasra",
      "args": ["mcp", "--client-name", "codex"]
    }
  }
}
```

### Scoped / Read-Only MCP Hardening & `human_only` Guarantee

- Restrict visible Enclaves per agent session: `sahasra mcp --client-name claude-code --enclave-allow work,supervised-ops`
- Attach an observer-only agent: `sahasra mcp --client-name auditor --read-only`
- **`human_only` boundary**: Enclaves such as `personal-human-only` (`policy.mode = "human_only"`) are **completely invisible** to `McpAgent` callers (`hand_list` omits them, and direct targeting is rejected with `PolicyDenied` / `POLICY_FORBIDDEN` without leaking URLs or DOM).

---

## 7. Open-Core Editions & Offline Ed25519 License Verification / 开源版与离线授权校验

Sahasra follows a **Zero-crippled Community** model ([DOC-06](./06-commercialization-and-entitlements.md), implemented in [`crates/sahasra-core/src/commercial.rs`](../crates/sahasra-core/src/commercial.rs)):

| Edition | Model (Pricing = Hypothesis) | Unlocked `CommercialFeature` Scope | Offline Verification |
| :--- | :--- | :--- | :--- |
| **`community`** | Free, Apache-2.0 open source | `core_runtime`, `cli_and_tui`, `local_enclave_and_swarm`, `standard_mcp`, `open_source_drivers` — **no artificial local concurrency wall** | No license required (default) |
| **`pro`** | Buy-once ($49–$99 hypothesis, `major_version_cap`) | `desk_advanced_swarm_grid`, `semantic_multi_window_sync_pro`, `network_audit_replay`, `vault_encrypted_backup_and_templates` | Offline Ed25519 (`SAHASRA-LIC-V1`) |
| **`team`** | Subscription ($19–$39/seat/mo hypothesis) | `team_policy_templates_and_approvals`, `central_compliance_audit_sink`, `rbac_isolation`, `strict_policy_enforcement` | Offline Ed25519 + 14-day grace period |
| **`cloud_hybrid`** | Usage-based | `cloud_hand_pool_overflow`, `remote_live_takeover` | Offline Ed25519 + Cloud pool lease |

### Checking & Activating an Offline Ed25519 License

Sahasra licenses use the compact, air-gap-friendly single-line token format:

```text
SAHASRA-LIC-V1.<key_id>.<payload_b64>.<sig_b64>
```

Verification runs 100% locally via `ed25519-dalek` (`verify_strict`) with **zero network phone-home** and **zero default telemetry**. License lookup checks `SAHASRA_LICENSE_KEY`, `SAHASRA_LICENSE_FILE`, and `~/.sahasra/license.key` (`SahasraPaths::license_path`, `0600`), defaulting cleanly to `Edition::Community` when absent.

```bash
# 1. Inspect current edition and granted capabilities (Community works out of the box)
sahasra license status --json
# Equivalent local control-plane endpoint:
curl -s --unix-socket "${SAHASRA_HOME:-$HOME/.sahasra}/sahasrad.sock" \
  http://localhost/v1/license

# 2. Verify a Pro or Team Ed25519 license offline before activating
sahasra license verify ./sahasra-pro.lic

# 3. Activate offline (writes 0600 license file and hot-reloads running sahasrad without restarting Hands)
sahasra license activate ./sahasra-pro.lic

# 4. Run the Rust Ed25519 tamper, expiry, and 4-tier entitlement unit tests directly
cargo test -p sahasra-core commercial::tests
```

When a Community installation invokes a Pro/Team/Cloud feature, `sahasrad` returns a structured `LicenseRequired` error (HTTP `402 Payment Required` / CLI exit code `8` / non-retryable MCP error) with an upgrade hint — never crashing active Hands or locking local `~/.sahasra/` data.
