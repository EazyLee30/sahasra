<p align="center">
  <img src="assets/banner.svg" alt="Sahasra 千手。一心，千手。">
</p>

<h1 align="center">面向智能体的 Web 运行时</h1>

<p align="center">本地优先 · 多引擎 · 兼容不同智能体</p>

<p align="center">
  <a href="#快速开始">快速开始</a> ·
  <a href="https://github.com/EazyLee30/sahasra/releases/latest">下载</a> ·
  <a href="#架构">架构</a> ·
  <a href="#open-core">Open Core</a>
</p>

<p align="center">
  <a href="https://github.com/EazyLee30/sahasra/actions/workflows/ci.yml"><img src="https://github.com/EazyLee30/sahasra/actions/workflows/ci.yml/badge.svg?branch=main" alt="main 分支 CI"></a>
  <a href="https://github.com/EazyLee30/sahasra/releases/latest"><img src="https://img.shields.io/github/v/release/EazyLee30/sahasra?style=flat-square&amp;label=Release" alt="最新版本"></a>
  <a href="LICENSE"><img src="https://img.shields.io/badge/License-Apache--2.0-2d7564?style=flat-square" alt="Apache-2.0 许可证"></a>
  <a href="https://m8ven.ai/mcp/eazylee30-sahasra-zvfptu?s=readme"><img src="https://m8ven.ai/badge/mcp/eazylee30-sahasra-zvfptu?v=966583597d501950f3970de3045b25f2" alt="M8ven Score"></a>
  <a href="https://mcprush.com/to/sahasra-thousand-hands-mcp?ref=badge"><img src="https://mcprush.com/badge/sahasra-thousand-hands-mcp/score.svg?theme=light" alt="Sahasra (Thousand Hands) MCP on mcprush"></a>
</p>

<p align="center"><a href="README.md">English</a> · <strong>简体中文</strong> · <a href="README.zh-TW.md">繁體中文</a></p>

Sahasra（千手）为 Claude Code、Codex、OpenClaw 及其他 MCP 或 SDK 客户端提供本地执行环境。你可以并行运行浏览器和脚本任务，为工作区设置策略，并在需要人工操作时接管正在运行的 Chromium 会话。

## 快速开始

下载适合平台的压缩包，解压后把 `sahasra` 和 `sahasrad` 放在 `PATH` 上的同一目录。[v1.3.3 发布](https://github.com/EazyLee30/sahasra/releases/tag/v1.3.3)提供 macOS（Apple Silicon / Intel）、Linux（x86-64 / ARM64）和 Windows（x86-64）的 CLI 压缩包，以及各平台的 Sahasra Desk 桌面端安装包。如果只下载单个平台压缩包，请加 `--ignore-missing` 校验（Linux：`sha256sum --ignore-missing -c checksums-sha256.txt`；macOS：`shasum -a 256 --ignore-missing -c checksums-sha256.txt`）。

<details>
<summary>从源码构建 CLI 和守护进程</summary>

通过 rustup 安装 Rust 后，使用仓库锁定的工具链构建这两个二进制。

```sh
git clone https://github.com/EazyLee30/sahasra.git
cd sahasra
cargo build --release --locked -p sahasra-cli -p sahasrad
export PATH="$(pwd)/target/release:$PATH"
```

桌面端构建、容器部署和系统服务配置见[打包指南](packaging/README.md)。

</details>

`sahasra start` 默认运行真实的 Chromium CDP 驱动（`--driver chromium`）。`full` 模式需要安装 Chrome 或 Chromium；若未找到浏览器二进制文件，创建 `full` Hand 会直接失败并返回 `BROWSER_NOT_FOUND`（不会静默回退到模拟模式）。`--driver simulated` 仅在显式指定时用于离线测试。

```sh
sahasra start
sahasra hand create --name demo --engine full --interaction observe \
  --url https://example.com
```

使用 CLI 打印的 Hand ID，例如 `h1`。在 Hand 关闭前，可用 `sahasra top` 或 Sahasra Desk 观察它的运行状态。

```sh
sahasra snapshot h1
sahasra hand close h1
```

默认情况下，`sahasra snapshot` 仅保留可交互控件与语义地标（标题、状态/告警区、表格）并裁剪纯 `<p>` 段落正文以节省约 90% Token；如需把可见段落也纳入快照和 Diff 变更检测，请传入 `--include-text`（MCP 传 `include_text: true`），使用 `--selector "#main"` 将快照限定在指定 CSS 子树，或传入 `--include-iframes`（MCP 传 `include_iframes: true`）穿透采集子 `iframe` 元素。

无需 Chromium 进行轻量页面抓取时，可传入 `--engine eco`，使用内置的纯 Rust HTTP/HTML-to-AXTree 引擎（约 2 MiB，无 JS 虚拟机）或可选的外部 Eco CDP 二进制（Moli / Obscura / Lightpanda）。所有出站 HTTP 客户端（`sahasra api`、Eco HTTP、脚本与 OTA）均遵循 `HTTP_PROXY`、`HTTPS_PROXY`、`ALL_PROXY`、`NO_PROXY` 以及系统 / `SSL_CERT_FILE` CA 证书。

接入智能体时，参考 [Claude Code 和 Codex 配置示例](examples/mcp/)，将 `sahasra mcp`（完整工具集）、`sahasra mcp --profile core`（精简 11 工具核心浏览器配置）或零依赖的 `npx -y sahasra-mcp --profile core` 启动器（[`packages/sahasra-mcp/`](packages/sahasra-mcp/)，配套官方清单 [`server.json`](server.json)）注册为 stdio 服务。代码集成见 [TypeScript SDK](sdk/typescript/) 和 [Python SDK](sdk/python/)。

```sh
# 精简 11 工具 MCP 核心配置
sahasra mcp --profile core

# CSS 选择器限定快照、可见正文与子 iframe 穿透
sahasra snapshot h1 --selector "#main" --include-text --include-iframes

# DevTools 可观测性检查与 PDF 导出（MCP 中可通过 `hand_inspect` 调用：console | network | screenshot | pdf）
sahasra hand console h1
sahasra hand network h1
sahasra hand screenshot h1 --out page.png
sahasra hand pdf h1 --out page.pdf --landscape

# 丰富交互动作、文件上传与等待：hover | select | scroll | upload | wait-text | wait-url | wait-selector
sahasra act h1 hover @h1:e2
sahasra act h1 select @h1:e3 pro
sahasra act h1 scroll
sahasra act h1 upload @h1:e4 ./invoice.pdf
sahasra act h1 wait-text "Saved"
sahasra act h1 wait-url "/dashboard"
sahasra act h1 wait-selector "#main"
```

## 能做什么

| 能力 | Sahasra 提供的功能 |
| --- | --- |
| 浏览器自动化 | Full 模式默认使用真实 Chromium（`--driver chromium`，缺失浏览器时返回 `BROWSER_NOT_FOUND` 故障关闭），支持交互网页和人工接管。`eco` 模式使用内置纯 Rust HTTP/HTML-to-AXTree 引擎（约 2 MiB，无 JS 虚拟机）或可选外部 Eco CDP 二进制（Moli / Obscura / Lightpanda）。用 `sahasra engines` 查看可用引擎。 |
| 无浏览器流水线 | 用 TOML 编排多步 HTTP 请求，在步骤间传递 Cookie 和提取结果，也可在 Enclave 中执行外部脚本。CDP 录制器能将浏览器流程转成可复用的流水线。[脚本指南](docs/11-script-engine-and-hot-upgrade.md) |
| 并行与混合工作流 | 用 Swarm 控制并发，或在有检查点和审批门的 DAG 中串联浏览器和 CLI 步骤。[工作流示例](examples/) |
| API、MCP 和桌面 Hand | 在 Enclave 策略下调用 API 和外部 MCP 工具；出站 HTTP 客户端（`sahasra api`、Eco HTTP、脚本、OTA）均遵循 `HTTP_PROXY`、`HTTPS_PROXY`、`ALL_PROXY` 和 `NO_PROXY`。原生桌面输入支持 macOS，需显式开启。 |
| 人工控制与本地策略 | 在 Sahasra Desk（内置 Live DevTools 实时控制台、网络、截图与 PDF 导出面板）或终端观察 Hand，接管受支持的 Chromium 会话时可保留原进程。Enclave 管理工作区配置、网络规则和权限。内存调度与哈希链审计帮助管理本地任务。 |

## 架构

`sahasrad` 是用 Rust 编写的运行时和控制平面。**Hand** 是执行任务的单元，**Enclave** 为其定义工作区配置、权限和网络策略。守护进程默认使用仅所有者可访问的 Unix Socket。系统级隔离取决于主机能力和配置。

```mermaid
flowchart LR
    Clients["智能体 · CLI · SDK · Desk"] --> Runtime["sahasrad"]
    Runtime --> Enclave["Enclave 策略"]
    Enclave --> Hands["Hand 执行单元"]
```

引擎模式、会话切换和网络隔离层级见[架构与领域设计](docs/02-architecture-and-domain-design.md)。

## Open Core

| 仓库 | 提供的能力 |
| --- | --- |
| **`sahasra`** · 公开 · Apache-2.0 | 可独立运行的社区版，包含运行时、Sahasra Desk、CLI、MCP 服务、SDK，以及本地编排、策略和审计。 |
| **`sahasra-ee`** · 私有 · 专有许可 | 商业扩展包含离线许可证签发、OIDC 到 RBAC 的映射、组织策略与 SIEM 审计输出，以及带区域和预算控制的混合云溢出调度。 |

商业扩展固定依赖公开核心的一个提交。社区版可独立运行，通过可配置的并发上限和内存预算管理本地任务。[Open Core 设计](docs/06-commercialization-and-entitlements.md)

公开主仓使用 GitHub 托管的 Linux 和 macOS Runner，验证 Rust 工作区、Sahasra Desk、SDK、打包和依赖审计。公开后的首轮矩阵共 6 项，全部通过。[CI 运行记录](https://github.com/EazyLee30/sahasra/actions/runs/47479224306)

## 实测基准

### 横向对比基准摘要（Head-to-Head）

在 **Apple M5**（10 逻辑核、24 GiB 内存）、`darwin arm64`（`27.0.0`）、`Google Chrome 158.0.8127.108`、`1280×720` 视口下，基于本地确定性离线 `127.0.0.1` 测试站点与本地直连二进制实测（零 `npx` 启动开销；1 轮预热 + 3 轮实测；`sahasra 1.3.2` @ `f71e1ab503f1`，`2026-12-07T14:52:05.070Z`）。对比版本：Playwright MCP `0.0.86`、Chrome DevTools MCP `1.15.0`、Vercel `agent-browser 0.45.0`、`cua-driver 0.70.0`。完整数据与复现步骤见 [Wave K 横向对比报告](benchmarks/results/wave-k/head-to-head.md) 与 [测试方法说明](benchmarks/head-to-head/README.md)。

| 评测维度 | Sahasra `1.3.2` | Playwright MCP（`0.0.86`） | Chrome DevTools MCP（`1.15.0`） | Vercel `agent-browser`（`0.45.0`） | CUA / 视觉（`cua-driver 0.70.0`） |
| --- | --- | --- | --- | --- | --- |
| **B1 · MCP Schema 上下文税**（`tools/list`） | `--profile core`：`10` 工具 · `4,545 B` · `1,677` tok（`5.0 ms`）<br>默认完整：`24` 工具 · `12,897 B` · `4,802` tok（`4.9 ms`） | `25` 工具 · `21,199 B` · `7,059` tok（`150.6 ms`） | `33` 工具 · `33,210 B` · `10,985` tok（`121.4 ms`） | `0` 工具 · `0 B` · `0` tok（CLI 优先） | `63` 工具 · `205,858 B` · `69,619` tok（`27.4 ms`） |
| **B2 · 冷启动首帧快照 P50**（`/docs`） | `eco`：`1.4 ms`<br>`full` 温守护进程：`385.0 ms`<br>`full` 冷守护进程 + MCP：`439.9 ms` | `477.2 ms` | `647.9 ms` | `3473.8 ms` | `648.9 ms`（仅 PNG 截图） |
| **B3 · 快照与动作后 Diff Token**（`/docs` · 动作后 `/spa`） | 紧凑文本：`414` · `255` tok<br>`include_text=true`：`2,452` · `345` tok<br>MCP 线缆 JSON：`505` · `421` tok<br>`eco`：`428` tok（`/docs`） | `3,203` · `1,283` tok | `2,789` · `909` tok | `-c --delta`：`2,826` · `1,193` tok<br>`-i -c`：`895` tok（`/docs`） | `1,229` tok/帧（`/docs` PNG `205,236 B`） |
| **B4 · 多步 `/spa` 交互 P50**（`fill` → `click` → `Live events: 1`） | `6.3 ms`（1-RTT `hand_batch`）<br>`6.0 ms`（2-RTT）· `7.0 ms`（3-RTT） | `556.8 ms`（2-RTT） | `491.9 ms`（2-RTT） | `32.2 ms`（3-RTT CLI） | N/A |
| **B5 · 1 vs 5 并发会话 RSS + 休眠回收** | `full`：`535.9 MiB` → `1052.0 MiB` → `27.5 MiB`（回收 `97.4%`）<br>`eco`：`19.3 MiB` → `20.7 MiB` | `836.6 MiB` → `1841.4 MiB`（无休眠） | `886.3 MiB` → `1421.1 MiB`（无休眠） | `1214.8 MiB` → `5461.6 MiB`（无休眠） | N/A（单前台桌面） |

> **能力边界说明**：不同工具各有擅长场景——**Playwright MCP** 最适合 Firefox / WebKit 跨浏览器测试；**Chrome DevTools MCP** 擅长深度性能/LCP 追踪、Lighthouse 审计与堆快照分析；**`agent-browser`** 通过纯 CLI 模式实现零常驻 MCP Schema 开销；**CUA（`cua-driver`）** 则擅长操控非浏览器原生桌面应用。

此前 `v1.3.0` 在 Apple Silicon 主机上实测（10 核、24 GiB 内存，提交 `ada256ccadeb`），**7 项通过，1 项警告**，详见 [v1.3.0 实测报告](benchmarks/results/v1.3.0-loop2/bg01-08.md)。复现方法见[基准测试套件](benchmarks/)。

## 文档与参与

- [快速开始与接管演示](docs/07-quickstart-and-demo-playbook.md) · [Sahasra Desk 源码](apps/sahasra-desk/) · [打包指南](packaging/README.md)
- [架构设计](docs/02-architecture-and-domain-design.md) · [路线图](docs/04-project-plan-and-roadmap.md) · [更新日志](CHANGELOG.md)
- [贡献指南](CONTRIBUTING.md) · [安全政策](SECURITY.md) · [Apache-2.0 许可证](LICENSE)
