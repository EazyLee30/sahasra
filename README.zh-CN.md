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
</p>

<p align="center"><a href="README.md">English</a> · <strong>简体中文</strong> · <a href="README.zh-TW.md">繁體中文</a></p>

Sahasra（千手）为 Claude Code、Codex、OpenClaw 及其他 MCP 或 SDK 客户端提供本地执行环境。你可以并行运行浏览器和脚本任务，为工作区设置策略，并在需要人工操作时接管正在运行的 Chromium 会话。

## 快速开始

下载适合平台的压缩包，解压后把 `sahasra` 和 `sahasrad` 放在 `PATH` 上的同一目录。[v1.3.1 发布](https://github.com/EazyLee30/sahasra/releases/tag/v1.3.1)提供 macOS（Apple Silicon / Intel）、Linux（x86-64 / ARM64）和 Windows（x86-64）的 CLI 压缩包，以及各平台的 Sahasra Desk 桌面端安装包。如果只下载单个平台压缩包，请加 `--ignore-missing` 校验（Linux：`sha256sum --ignore-missing -c checksums-sha256.txt`；macOS：`shasum -a 256 --ignore-missing -c checksums-sha256.txt`）。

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

默认情况下，`sahasra snapshot` 仅保留可交互控件与语义地标（标题、状态/告警区、表格）并裁剪纯 `<p>` 段落正文以节省约 90% Token；如需把可见段落也纳入快照和 Diff 变更检测，请传入 `--include-text`（MCP 传 `include_text: true`）。

无需 Chromium 进行轻量页面抓取时，可传入 `--engine eco`，使用内置的纯 Rust HTTP/HTML-to-AXTree 引擎（约 2 MiB，无 JS 虚拟机）或可选的外部 Eco CDP 二进制（Moli / Obscura / Lightpanda）。所有出站 HTTP 客户端（`sahasra api`、Eco HTTP、脚本与 OTA）均遵循 `HTTP_PROXY`、`HTTPS_PROXY`、`ALL_PROXY`、`NO_PROXY` 以及系统 / `SSL_CERT_FILE` CA 证书。

接入智能体时，参考 [Claude Code 和 Codex 配置示例](examples/mcp/)，将 `sahasra mcp` 注册为 stdio 服务。代码集成见 [TypeScript SDK](sdk/typescript/) 和 [Python SDK](sdk/python/)。

## 能做什么

| 能力 | Sahasra 提供的功能 |
| --- | --- |
| 浏览器自动化 | Full 模式默认使用真实 Chromium（`--driver chromium`，缺失浏览器时返回 `BROWSER_NOT_FOUND` 故障关闭），支持交互网页和人工接管。`eco` 模式使用内置纯 Rust HTTP/HTML-to-AXTree 引擎（约 2 MiB，无 JS 虚拟机）或可选外部 Eco CDP 二进制（Moli / Obscura / Lightpanda）。用 `sahasra engines` 查看可用引擎。 |
| 无浏览器流水线 | 用 TOML 编排多步 HTTP 请求，在步骤间传递 Cookie 和提取结果，也可在 Enclave 中执行外部脚本。CDP 录制器能将浏览器流程转成可复用的流水线。[脚本指南](docs/11-script-engine-and-hot-upgrade.md) |
| 并行与混合工作流 | 用 Swarm 控制并发，或在有检查点和审批门的 DAG 中串联浏览器和 CLI 步骤。[工作流示例](examples/) |
| API、MCP 和桌面 Hand | 在 Enclave 策略下调用 API 和外部 MCP 工具；出站 HTTP 客户端（`sahasra api`、Eco HTTP、脚本、OTA）均遵循 `HTTP_PROXY`、`HTTPS_PROXY`、`ALL_PROXY` 和 `NO_PROXY`。原生桌面输入支持 macOS，需显式开启。 |
| 人工控制与本地策略 | 在 Sahasra Desk 或终端观察 Hand，接管受支持的 Chromium 会话时可保留原进程。Enclave 管理工作区配置、网络规则和权限。内存调度与哈希链审计帮助管理本地任务。 |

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

`v1.3.0` 在一台 Apple Silicon 主机上实测（10 核、24 GiB 内存，提交 `ada256ccadeb`），**7 项通过，1 项警告**。内存警告以及跳过的桌面端 CPU 和网络隔离子项已记录在[实测报告](benchmarks/results/v1.3.0-loop2/bg01-08.md)。复现方法见[基准测试套件](benchmarks/)。

## 文档与参与

- [快速开始与接管演示](docs/07-quickstart-and-demo-playbook.md) · [Sahasra Desk 源码](apps/sahasra-desk/) · [打包指南](packaging/README.md)
- [架构设计](docs/02-architecture-and-domain-design.md) · [路线图](docs/04-project-plan-and-roadmap.md) · [更新日志](CHANGELOG.md)
- [贡献指南](CONTRIBUTING.md) · [安全政策](SECURITY.md) · [Apache-2.0 许可证](LICENSE)
