<p align="center">
  <img src="assets/banner.svg" alt="Sahasra. One mind. A thousand hands.">
</p>

<h1 align="center">The Agent Runtime for the Web</h1>

<p align="center">Local-first. Multi-engine. Agent-agnostic.</p>

<p align="center">
  <a href="#quickstart">Quickstart</a> ·
  <a href="https://github.com/EazyLee30/sahasra/releases/latest">Downloads</a> ·
  <a href="#architecture">Architecture</a> ·
  <a href="#open-core">Open Core</a>
</p>

<p align="center">
  <a href="https://github.com/EazyLee30/sahasra/actions/workflows/ci.yml"><img src="https://github.com/EazyLee30/sahasra/actions/workflows/ci.yml/badge.svg?branch=main" alt="CI on main"></a>
  <a href="https://github.com/EazyLee30/sahasra/releases/latest"><img src="https://img.shields.io/github/v/release/EazyLee30/sahasra?style=flat-square&amp;label=Release" alt="Latest release"></a>
  <a href="LICENSE"><img src="https://img.shields.io/badge/License-Apache--2.0-2d7564?style=flat-square" alt="Apache-2.0 license"></a>
  <a href="https://m8ven.ai/mcp/eazylee30-sahasra-zvfptu?s=readme"><img src="https://m8ven.ai/badge/mcp/eazylee30-sahasra-zvfptu?v=966583597d501950f3970de3045b25f2" alt="M8ven Score"></a>
  <a href="https://mcprush.com/to/sahasra-thousand-hands-mcp?ref=badge"><img src="https://mcprush.com/badge/sahasra-thousand-hands-mcp/score.svg?theme=light" alt="Sahasra (Thousand Hands) MCP on mcprush"></a>
</p>

<p align="center"><strong>English</strong> · <a href="README.zh-CN.md">简体中文</a> · <a href="README.zh-TW.md">繁體中文</a></p>

Sahasra (千手) gives Claude Code, Codex, OpenClaw, and other MCP or SDK clients a local execution layer. Run browser and script tasks in parallel, apply workspace policies, and take over a live Chromium session when a step needs human input.

## Quickstart

Download the archive for your platform, extract `sahasra` and `sahasrad`, and place both binaries in the same directory on your `PATH`. The [v1.4.0 release](https://github.com/EazyLee30/sahasra/releases/tag/v1.4.0) includes CLI archives for macOS (Apple Silicon and Intel), Linux (x86-64 and ARM64), and Windows (x86-64), plus Sahasra Desk desktop packages. To verify a single downloaded archive against `checksums-sha256.txt` (`SHA256SUMS`), pass `--ignore-missing` (e.g. `sha256sum --ignore-missing -c checksums-sha256.txt` on Linux, or `shasum -a 256 --ignore-missing -c checksums-sha256.txt` on macOS).

<details>
<summary>Build the CLI and daemon from source</summary>

With Rust installed via rustup, build both binaries using the repository's pinned toolchain.

```sh
git clone https://github.com/EazyLee30/sahasra.git
cd sahasra
cargo build --release --locked -p sahasra-cli -p sahasrad
export PATH="$(pwd)/target/release:$PATH"
```

See the [packaging guide](packaging/README.md) for desktop builds, containers, and service setup.

</details>

`sahasra start` runs the real Chromium CDP driver by default (`--driver chromium`). Install Chrome or Chromium for `full` mode; if no browser binary is found, `full` Hand creation fails closed with `BROWSER_NOT_FOUND` (no silent simulation). Pass `--driver simulated` explicitly for offline testing only.

```sh
sahasra start
sahasra hand create --name demo --engine full --interaction observe \
  --url https://example.com
```

Use the Hand ID printed by the CLI, such as `h1`. While the Hand is open, use `sahasra top` or Sahasra Desk to watch it run.

```sh
sahasra snapshot h1
sahasra hand close h1
```

By default, `sahasra snapshot` keeps interactive controls and semantic landmarks (headings, status/alert regions, tables) while pruning plain `<p>` body prose for ~90% token savings; pass `--include-text` (or `include_text: true` in MCP) to include visible paragraphs in snapshots and diffs, `--selector "#main"` to scope a snapshot to a CSS subtree, or `--include-iframes` (or `include_iframes: true` in MCP) to pierce child iframes.

For lightweight page reads without Chromium, pass `--engine eco` to use the built-in pure-Rust HTTP/HTML-to-AXTree engine (~2 MiB, no JS VM) or optional external Eco CDP binaries (Moli, Obscura, Lightpanda). Outbound HTTP clients (`sahasra api`, Eco HTTP, scripts, and OTA) honor `HTTP_PROXY`, `HTTPS_PROXY`, `ALL_PROXY`, `NO_PROXY`, and system / `SSL_CERT_FILE` CA certificates.

To connect an agent, register `sahasra mcp` (full toolset), `sahasra mcp --profile core` (lean 11-tool browser profile), or the zero-dependency `npx -y sahasra-mcp --profile core` launcher ([`packages/sahasra-mcp/`](packages/sahasra-mcp/), described by [`server.json`](server.json)) as a stdio server using the [Claude Code and Codex examples](examples/mcp/). For programmatic use, see the [TypeScript SDK](sdk/typescript/) and [Python SDK](sdk/python/).

```sh
# Lean 11-tool MCP profile
sahasra mcp --profile core

# CSS-scoped snapshots, visible text & child iframes
sahasra snapshot h1 --selector "#main" --include-text --include-iframes

# DevTools inspection & PDF export (also exposed in MCP via `hand_inspect`: console | network | screenshot | pdf)
sahasra hand console h1
sahasra hand network h1
sahasra hand screenshot h1 --out page.png
sahasra hand pdf h1 --out page.pdf --landscape

# Rich actions, file upload & waits: hover | select | scroll | upload | wait-text | wait-url | wait-selector
sahasra act h1 hover @h1:e2
sahasra act h1 select @h1:e3 pro
sahasra act h1 scroll
sahasra act h1 upload @h1:e4 ./invoice.pdf
sahasra act h1 wait-text "Saved"
sahasra act h1 wait-url "/dashboard"
sahasra act h1 wait-selector "#main"
```

## What you can run

| Capability | What Sahasra provides |
| --- | --- |
| Browser automation | Full Chromium for interactive pages and live takeover (`--driver chromium` default; fails closed with `BROWSER_NOT_FOUND` if missing). `eco` mode uses the built-in pure-Rust HTTP/HTML-to-AXTree engine (~2 MiB, no JS VM) or optional external Eco CDP binaries (Moli / Obscura / Lightpanda). Inspect available engines with `sahasra engines`. |
| Browser-free pipelines | Chain HTTP requests in TOML, pass cookies and extracted values between steps, or run external scripts inside an Enclave. The CDP recorder can turn a browser flow into a reusable pipeline. [Script guide](docs/11-script-engine-and-hot-upgrade.md) |
| Parallel and mixed workflows | Run a bounded Swarm or combine browser and CLI steps in a DAG with checkpoints and approval gates. [Workflow examples](examples/) |
| API, MCP, and desktop Hands | Call APIs and external MCP tools under Enclave policy. Outbound HTTP clients (`sahasra api`, Eco HTTP, scripts, OTA) honor `HTTP_PROXY`, `HTTPS_PROXY`, `ALL_PROXY`, and `NO_PROXY`. Native desktop input is available on macOS with explicit opt-in. |
| Human control and local policy | Watch Hands in Sahasra Desk (with its Live DevTools panel for console, network, screenshots, and PDF export) or the terminal. Take over a supported Chromium session without restarting it. Enclaves scope profiles, network rules, and permissions. A RAM governor and hash-chained audit logs help manage local runs. |

## Architecture

`sahasrad` is the Rust runtime and control plane. A **Hand** runs a task inside an **Enclave**, the workspace that defines its profile, permissions, and network policy. The local daemon uses an owner-only Unix socket by default. OS-level isolation depends on the host and configuration.

```mermaid
flowchart LR
    Clients["Agents · CLI · SDKs · Desk"] --> Runtime["sahasrad"]
    Runtime --> Enclave["Enclave policies"]
    Enclave --> Hands["Hands"]
```

See the [architecture and domain design](docs/02-architecture-and-domain-design.md) for engine modes, session transitions, and isolation levels.

## Open Core

| Repository | Scope |
| --- | --- |
| **`sahasra`** · public · Apache-2.0 | The standalone Community runtime, Sahasra Desk, CLI, MCP server, SDKs, and local orchestration, policies, and audit. |
| **`sahasra-ee`** · private · proprietary | Commercial extensions for offline license issuance, OIDC-to-RBAC mapping, organization policy and SIEM audit output, and hybrid-cloud overflow with region and budget controls. |

The private extensions pin a revision of the public core. Community runs on its own and manages local concurrency with configurable limits and a memory budget. See the [Open Core design](docs/06-commercialization-and-entitlements.md).

GitHub-hosted Linux and macOS CI covers the Rust workspace, Sahasra Desk, SDKs, packaging checks, and dependency auditing. The first public matrix passed all six jobs. [CI run](https://github.com/EazyLee30/sahasra/actions/runs/47479224306)

## Benchmarks

We ran all four tools against the same loopback pages in Chrome 159 on an Apple M5 (24 GiB, 1280 × 713 CSS pixels). Each time is the median of 12 measured runs across four blocks. Other work on the host affected timings, particularly cold starts.

| Tool | MCP tools · tokens | Cold start (ms) | Warm interaction (ms) | Docs text (tokens) | RSS, 1 → 5 sessions (MiB) |
| --- | ---: | ---: | ---: | ---: | ---: |
| Sahasra Full `1.3.4` | 25 · 3,475 | 1,014.4 | 19.5 | 1,954 | 503.7 → 791.8 |
| Playwright MCP `0.0.87` | 25 · 4,717 | 997.3 | 602.0 | 2,694 | 700.8 → 1,394.1 |
| Chrome DevTools MCP `1.16.0` | 37 · 8,089 | 1,402.8 | 497.6 | 2,318 | 740.2 → 1,148.7 |
| agent-browser `0.45.0` | — (CLI) | 3,021.8 | 70.5 | 2,342 | 994.2 → 4,066.3 |

Cold start ends at the first readable snapshot. The warm task fills an empty filter and clicks once. We checked that eight rows became four and the counter rose from zero to one. Sahasra used one batch, both other MCP servers used two calls, and agent-browser ran three CLI commands. Each tool kept its default waits.

Text counts use `o200k_base` and include visible text for the docs page. Snapshot formats and session isolation vary. RSS is one process-tree sample per session count and can count shared pages multiple times. [Local results and raw data](benchmarks/results/v1.3.4/README.md) · [Reproduce the comparison](benchmarks/head-to-head/README.md)

## Documentation and community

- [Test browser actions from source](docs/browser-verification.md) · [Nine page effects on the installed release and a development build](benchmarks/results/v1.3.4/action-outcomes.md)
- [Guard writes, verify a saved result and schedule concurrent Hands](docs/browser-execution.md)
- [Quickstart and takeover demo](docs/07-quickstart-and-demo-playbook.md) · [Sahasra Desk source](apps/sahasra-desk/) · [Packaging](packaging/README.md)
- [Architecture](docs/02-architecture-and-domain-design.md) · [Roadmap](docs/04-project-plan-and-roadmap.md) · [Changelog](CHANGELOG.md)
- [Contributing](CONTRIBUTING.md) · [Security policy](SECURITY.md) · [Apache-2.0 license](LICENSE)
