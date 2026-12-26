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

下载适合平台的压缩包，解压后把 `sahasra` 和 `sahasrad` 放在 `PATH` 上的同一目录。[v1.3.4 发布](https://github.com/EazyLee30/sahasra/releases/tag/v1.3.4)提供 macOS（Apple Silicon / Intel）、Linux（x86-64 / ARM64）和 Windows（x86-64）的 CLI 压缩包，以及各平台的 Sahasra Desk 桌面端安装包。如果只下载单个平台压缩包，请加 `--ignore-missing` 校验（Linux：`sha256sum --ignore-missing -c checksums-sha256.txt`；macOS：`shasum -a 256 --ignore-missing -c checksums-sha256.txt`）。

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

本机为 Apple M5（24 GiB），四款工具都用 Chrome 159 打开同一组本地页面，实际视口为 1280 × 713 CSS 像素。表中时间为 4 组共 12 次实测的中位数。测试时有其他任务在运行，冷启动耗时受负载影响较大。

| 工具 | MCP 工具数 · token 数 | 冷启动 (ms) | 页面已加载时交互 (ms) | 文档快照 (token) | RSS，1 → 5 会话 (MiB) |
| --- | ---: | ---: | ---: | ---: | ---: |
| Sahasra Full `1.3.4` | 25 · 3,475 | 1,014.4 | 19.5 | 1,954 | 503.7 → 791.8 |
| Playwright MCP `0.0.87` | 25 · 4,717 | 997.3 | 602.0 | 2,694 | 700.8 → 1,394.1 |
| Chrome DevTools MCP `1.16.0` | 37 · 8,089 | 1,402.8 | 497.6 | 2,318 | 740.2 → 1,148.7 |
| agent-browser `0.45.0` | — (CLI) | 3,021.8 | 70.5 | 2,342 | 994.2 → 4,066.3 |

冷启动计时到首次取得可读快照。页面加载后的任务是在空筛选框中输入内容再单击，验证可见行数从 8 减到 4、计数器从 0 变为 1。Sahasra 使用 1 次批处理，另两个 MCP 服务各调用 2 次，agent-browser 执行 3 条 CLI 命令。各工具保留默认等待策略。

文档快照保留页面正文，文本用 `o200k_base` 计数。各工具的快照格式和会话隔离方式不同。RSS 是每个规模下的单次进程树采样，可能重复计入共享内存。 [本机结果和原始数据](benchmarks/results/v1.3.4/README.md) · [复现横评](benchmarks/head-to-head/README.md)

## 文档与参与

- [从源码验证浏览器操作](docs/browser-verification.md) · [已安装版与开发版的九项页面实测](benchmarks/results/v1.3.4/action-outcomes.md)
- [快速开始与接管演示](docs/07-quickstart-and-demo-playbook.md) · [Sahasra Desk 源码](apps/sahasra-desk/) · [打包指南](packaging/README.md)
- [架构设计](docs/02-architecture-and-domain-design.md) · [路线图](docs/04-project-plan-and-roadmap.md) · [更新日志](CHANGELOG.md)
- [贡献指南](CONTRIBUTING.md) · [安全政策](SECURITY.md) · [Apache-2.0 许可证](LICENSE)
