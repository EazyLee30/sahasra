<p align="center"><img src="assets/banner.svg" alt="Sahasra（千手）——一颗沉静的中央大脑，一千只彼此隔离的执行之手。" width="100%"></p>

<p align="center"><a href="README.md">English</a> · <strong>简体中文</strong> · <a href="README.zh-TW.md">繁體中文</a></p>
<p align="center">
  <img src="https://img.shields.io/badge/release-v1.0.0_GA-2e8b57?style=flat-square" alt="版本：v1.0.0 GA">
  <img src="https://img.shields.io/badge/runtime-%E6%9C%AC%E5%9C%B0%E4%BC%98%E5%85%88_%C2%B7_%E6%99%BA%E8%83%BD%E4%BD%93%E6%97%A0%E5%85%B3-3d998f?style=flat-square" alt="运行时：本地优先，智能体无关">
  <img src="https://img.shields.io/badge/Rust_2024-Tauri_2-4d5b6e?style=flat-square&logo=rust&logoColor=white" alt="Rust 2024 与 Tauri 2">
  <img src="https://img.shields.io/badge/SDKs-TypeScript_%C2%B7_Python-384454?style=flat-square" alt="官方 SDK：TypeScript 与 Python">
  <img src="https://img.shields.io/badge/protocol-MCP_%C2%B7_UDS_%C2%B7_CDP-384454?style=flat-square" alt="协议：MCP、UDS、CDP">
  <img src="https://img.shields.io/badge/docs-EN_%2F_%E7%AE%80%E4%B8%AD_%2F_%E7%B9%81%E4%B8%AD-2b3542?style=flat-square" alt="文档：英文、简体中文、繁體中文">
  <img src="https://img.shields.io/badge/license-Apache--2.0-3d7a5a?style=flat-square" alt="许可证：Apache-2.0">
</p>

# Sahasra · 千手

**一颗沉静的中央大脑，一千只彼此隔离的执行之手。**

**Sahasra（千手）** 是一个使用 Rust 构建的**本地优先智能体浏览器运行时与控制平面（Local-first Agent Browser Runtime & Agent Control Plane）**。它不做又一款内置聊天机器人的 AI 浏览器，也不与 **Claude Code、Codex、OpenClaw** 或自定义 MCP/SDK 客户端争夺入口，而是为所有外部智能体提供统一的本地执行底座——在同一套内存预算、防篡改审计链、分层隔离策略与可视化控制中心下，协同调度多态执行之手（Browser、CLI、API、MCP、Desktop）、并发 Swarm、混合 DAG 与零重启人工接管。

就像 Docker 不负责编写业务应用，而是管理应用的运行环境一样：**Sahasra 不必成为最聪明的 Agent，而是让所有 Agent 获得更多的手。**

> **发布状态（`v1.0.0` GA）：** Phase 1–7 全部里程碑（`v0.1.0-alpha` → `v1.0.0` GA）均已完成交付，涵盖 8-Crate Rust 2024 Workspace、Tauri v2 `Sahasra Desk` 控制中心、零依赖 TypeScript（`@sahasra/sdk`）与 Python（`sahasra_sdk`）官方 SDK、多态 Hand、诚实 L1/L2/L3 隔离与 SHA-256 哈希链审计、Windows/公证 macOS/Linux 跨平台分发，以及四层 Open-Core 商业控制平面。详见 [`CHANGELOG.md`](CHANGELOG.md) 与 [`docs/09-phase7-ecosystem-and-ga.md`](docs/09-phase7-ecosystem-and-ga.md)。

---

### 核心领域模型

| 概念 | 隐喻角色 | 技术定义 |
| --- | --- | --- |
| **`sahasrad`** | 中央大脑（Central Mind） | 本地 Rust **运行时监督器 / 控制平面（Runtime Supervisor / Control Plane，非硬件虚拟化 Hypervisor）**，经由仅属主可读写的 Unix Domain Socket（`0600`）、Axum `/v1` HTTP/WS 与 `rmcp`/stdio MCP 对外服务。 |
| **Enclave** | 隔离工作空间 | 持久化身份与策略边界：独立 Profile 存储、区域/时区配置、分层网络隔离（`L1` / `L2` / `L3`）、密钥模板与权限护栏（`autonomous` / `supervised` / `human_only`）。 |
| **Hand** | 多态执行单元 | 在 Enclave 内隔离运行的活体执行器，全面覆盖 **Browser**（Chromium Full + 6 引擎 Eco 矩阵）、**CLI**（`sahasra exec`/`env`）、**API**（`ApiHand`）、**MCP**（`McpHand`）与 **Desktop**（`DesktopHand`）。 |
| **The Eye** | 实时遥测 | 低开销观察层：紧凑裁剪的无障碍树快照（短句柄 `@h3:e14`）与增量差异（`--diff`）、虚拟光标坐标、内存遥测与实时 WebSocket CDP Screencast 画面流。 |
| **Swarm、DAG 与 Sync** | 千手协同 | 基于信号量背压的 `/swarm` 并行散射、支持检查点与人工审批门禁的 `petgraph` 混合 `/dags` 编排，以及语义级多光标 `/sync` 同步广播。 |

### 正交二维浏览器执行模型

Sahasra 将**底层引擎选择**与**人机交互方式**解耦为两个正交维度，而非耦合进单一开关：

| 维度 | 模式 | 诚实的状态转换契约 |
| --- | --- | --- |
| **Engine Mode（引擎维度）** | **`full`**（Chromium CDP；可选 Camoufox）· **`eco`**（6 引擎能力矩阵：内置纯 Rust `native_http_eco`、`R-11` Lite Chromium 回退、Obscura、Moli，以及严格进程外 BYOB `AGPL-3.0-only` Lightpanda） | **双向 `Eco <-> Full` 跨引擎迁移**（`/v1/hands/{id}/migrate`）尽力迁移 URL、Cookies 与 `localStorage`，并通过 `MigrationReport` 显式告警无法迁移的 `IndexedDB` 与 `ServiceWorker` 状态。 |
| **Interaction Mode（交互维度）** | **`headless`**（自主执行）· **`observe`**（实时观察）· **`takeover`**（人工接管） | **Zero-restart Takeover（零重启接管）** 通过 `/v1/hands/{id}/stream` 与 `/input` 在同一 Chromium 会话内即时接管而不重启进程；**Session Resume**（`/hibernate` + `/resume`）终止空闲子浏览器进程（`0` 残留子进程 / `0 MiB` 残留 RSS）并从 SQLite WAL 检查点唤醒。 |

### 多态执行之手（Multi-Kind Hands）与核心能力

- **统一策略平面下的五类多态 Hand**：
  - **Browser Hand**：完整无头 Chromium CDP + 6 引擎 Eco 矩阵（`GET /v1/engines`），内置零 Chromium 进程的纯 Rust `native_http_eco` 驱动，并对 `AGPL-3.0-only` Lightpanda 保持严格进程外 BYOB 隔离（绝不静态链接或打包分发）。
  - **CLI Hand**：在同一 Enclave 网络策略与代理环境下执行终端 Agent 或脚本（`sahasra exec --enclave work -- claude`、`sahasra env`），并与网页步骤、人工审批门禁串联进单条 `petgraph` DAG（参见 [`examples/dags/release-audit.toml`](examples/dags/release-audit.toml)）。
  - **API Hand（`ApiHand`）**：结构化 REST/GraphQL 调用（`POST /v1/hands/api/invoke`），强制执行 Enclave `DomainFilter`、超时控制与响应体上限。
  - **MCP Hand（`McpHand`）**：外部 stdio JSON-RPC 2.0（`2024-11-05`）工具桥接（`POST /v1/hands/mcp/call`），支持 Fail-Closed 的 `allowed_tools` 白名单与 `human_only` 拒绝护栏。
  - **Desktop Hand（`DesktopHand`）**：受监督的操作系统 GUI 观测与输入（`POST /v1/hands/desktop/action`），默认 Fail-Closed（`allow_live_os_mutations = false`），强制 `Supervised` 审批门禁与 `HumanOnly` 拒绝，并提供 macOS JXA 只读探测。
- **Swarm Grid、多光标与零重启人工接管**：在 `apps/sahasra-desk`（Tauri v2 `Sahasra Desk`）或 `sahasra top`（Ratatui TUI）中实时监控并发 Hand；按 `1`–`9` 通过实时 CDP Screencast 与键鼠输入转发接管任意受阻 Hand，按 `Esc` 无缝交还 Agent 且不重启会话。
- **全局内存预算调度（RAM Governor）**：基于 `sysinfo` 采集真实进程树内存（`/v1/governor/status`、`/v1/governor/enforce`），按 `max_ram_mb` 水位线执行 LRU 回收与空闲休眠，防止 OOM。
- **诚实的 L1/L2/L3 分层隔离与防篡改 SHA-256 审计链**：
  - 无特权能力探测与启动前预检（`GET /v1/enclaves/{name}/isolation`）：**L1** 按 Enclave 隔离的 Fail-Closed Loopback HTTP/CONNECT 代理与环境变量注入；**L2** 域名策略与纯元数据审计（不做 HTTPS MITM）；**L3** 按操作系统如实提供隔离方案——Linux `unshare --net` + `nftables`（`linux_net_ns_nftables`）、诚实的 macOS `NEFilterDataProvider` / `pf` 锚点建议（明确说明内核阻断需经 Apple 授权并公证的 Network Extension）、Windows WFP 建议以及跨平台 `l3_container`。
  - 纯 Rust FIPS 180-4 SHA-256 哈希链防篡改审计导出（`GET /v1/audit/export?format=jsonl|csv`），内置敏感信息自动脱敏与离线链校验；同步提供仅暴露键名、零明文泄漏的 Enclave 密钥模板（`vault://`）。
- **官方零依赖 SDK（`@sahasra/sdk` 与 `sahasra_sdk`）**：
  - **TypeScript（`sdk/typescript`）**：零第三方运行时 npm 依赖，支持 UDS（`unix`）与 HTTP/Bearer 双传输、WebSocket 事件流与 CDP Screencast 异步迭代器，覆盖包含全部 15 个 Phase 4–7 新增端点在内的完整 `/v1` API。
  - **Python（`sdk/python`）**：零外部运行时依赖（仅依赖 Python 3.10+ 标准库），提供同步（`SahasraClient`）与异步（`AsyncSahasraClient`）双客户端、UDS（`AF_UNIX`）+ HTTP/Bearer + WebSocket 流，完整覆盖 Phase 4–7 `/v1` API，并内置 OpenAI / Anthropic / MCP Agent 工具适配器。

---

### 系统架构全景

```mermaid
flowchart TD
    subgraph Clients["外部智能体、操作者与官方 SDK"]
        A1["Claude Code / Codex / OpenClaw (MCP stdio)"]
        A2["sahasra-cli 与 Ratatui top"]
        A3["apps/sahasra-desk (Tauri v2 Sahasra Desk)"]
        A4["@sahasra/sdk (TS) 与 sahasra_sdk (Python)"]
    end

    subgraph ControlPlane["sahasrad — Runtime Supervisor / Control Plane"]
        IPC["0600 UDS + Axum /v1 HTTP/WS + rmcp MCP"]
        COMM["sahasra-core: Schema、Ed25519 LicenseKeyRing、Team RBAC、Fleet 调度"]
        SWARM["sahasra-swarm: 并发调度、petgraph DAG + 审批门禁、多光标总线"]
        RT["sahasra-runtime: Hand 生命周期、6 引擎矩阵、RAM 预算与休眠"]
        PROTO["sahasra-proto: BrowserDriver、CDP、NativeHttpEco、AXTree Delta Diff"]
        VAULT["sahasra-vault: SQLite WAL、密钥模板、SHA-256 防篡改审计链"]
        NET["sahasra-net: L1/L2 Fail-Closed 代理、L3 预检与 OS 建议"]
    end

    subgraph Hands["隔离 Enclave 与多态执行之手"]
        H1["Browser Hand — Full (Chromium / Camoufox)"]
        H2["Browser Hand — Eco (native_http_eco / Obscura / Moli / BYOB Lightpanda)"]
        H3["CLI Hand (sahasra exec / env)"]
        H4["API / MCP / Desktop Hand (ApiHand, McpHand, DesktopHand)"]
    end

    A1 -->|"MCP / CLI"| IPC
    A2 -->|"UDS"| IPC
    A3 -->|"UDS / WS Screencast"| IPC
    A4 -->|"UDS / HTTP / WS"| IPC
    IPC --> COMM
    IPC --> SWARM
    IPC --> RT
    SWARM --> RT
    RT --> PROTO
    RT --> VAULT
    RT --> NET
    PROTO --> H1
    PROTO --> H2
    NET --> H1
    NET --> H2
    NET --> H3
    RT --> H4
```

---

### 快速开始：CLI、TypeScript 与 Python SDK

```bash
# 启动本地 0600 UDS 控制平面并运行 Swarm 与混合 DAG
sahasra start
sahasra hand create --name research
sahasra swarm --concurrency 6 --task examples/swarms/competitor-research.toml
sahasra dag run examples/dags/release-audit.toml
sahasra top

# 零重启人工接管、Enclave CLI Hand 与 14 工具 MCP Server
sahasra takeover hand-03 && sahasra resume hand-03
sahasra exec --enclave work -- claude
sahasra mcp
```

```ts
// TypeScript (@sahasra/sdk —— 零第三方运行时 npm 依赖)
import { SahasraClient } from '@sahasra/sdk';

const client = new SahasraClient({ socketPath: `${process.env.HOME}/.sahasra/sahasrad.sock` });
const engines = await client.getEngineMatrix();
const isolation = await client.getEnclaveIsolation('work');
const audit = await client.exportAudit({ format: 'jsonl', enclave: 'work', limit: 100 });
```

```python
# Python (sahasra_sdk —— 仅依赖 Python 3.10+ 标准库，同步与异步双栈)
from sahasra_sdk import SahasraClient

with SahasraClient() as client:
    matrix = client.get_engine_matrix()
    fleet = client.get_fleet_snapshot()
    decision = client.plan_fleet_placement(estimated_ram_mb=512, enclave="work")
```

---

### 四层 Open-Core 商业控制平面

Sahasra 坚持本地开发者核心 **100% Apache-2.0 且绝不阉割**（无单机并发付费墙、无时间炸弹、无强制联网 DRM）。商业层级通过 `sahasra-core::{commercial,rbac,fleet}` 清晰叠加：

| 层级 | 授权与激活方式 | 核心能力 |
| --- | --- | --- |
| **Community（社区版）** | `Apache-2.0`（永久免费） | 完整 8-Crate 本地运行时、无人工限制的单机并发与 Swarm（仅受宿主机内存与 RAM Governor 约束）、CLI/TUI/MCP、Tauri 控制中心、`@sahasra/sdk` 与 `sahasra_sdk`、五类多态 Hand、L1/L2/L3 预检。 |
| **Pro（专业版）** | 一次性买断离线 Ed25519（`SAHASRA-LIC-V1`） | 基于 `LicenseKeyRing` 的本地离线激活与验签（`/v1/license/{activate,verify}`）、密钥轮换、零联网 DRM，以及高级桌面回放与备份权益。 |
| **Team（团队版）** | 席位离线 Ed25519 + Team RBAC | 四级角色阶梯（`Viewer < Operator < Admin < Owner`）、15 项细粒度权限、纯 Rust FIPS 180-4 SHA-256 哈希 Bearer Token 与恒定时间校验（`/v1/rbac/{status,tokens}`，`local_uid` vs `bearer_rbac`）、Enclave 白名单及防篡改合规审计导出（`/v1/audit/export`）。 |
| **Cloud Hybrid（混合云）** | 确定性算力溢出调度 | `CloudOverflowScheduler`（`local_only` / `cloud_on_pressure` / `cloud_only`）、集群节点注册管理（`/v1/fleet/nodes`）以及基于健康度/地域/利用率的确定性放置决策（`/v1/fleet/plan`）。 |

---

### 跨平台分发与服务托管

所有打包与分发目标均严格保持 `0700` `SAHASRA_HOME`、`0600` UDS 控制套接字、`umask 0077` 且默认零公网 TCP 监听（详见 [`packaging/README.md`](packaging/README.md)）：

| 平台 | 分发产物与服务托管 |
| --- | --- |
| **Windows** | Winget `1.6.0` 多文件清单（[`packaging/winget/`](packaging/winget/)）、Scoop 清单（[`packaging/scoop/sahasra.json`](packaging/scoop/sahasra.json)）、PowerShell 安装器（[`scripts/install.ps1`](scripts/install.ps1)，内置 `Get-FileHash` SHA-256 校验）、Tauri `.msi` 与 NSIS `-setup.exe`。 |
| **macOS（公证分发）** | 最小化 Hardened Runtime 权限配置（[`packaging/macos/entitlements.plist`](packaging/macos/entitlements.plist)）、`codesign` + `xcrun notarytool` + `xcrun stapler` 自动化脚本（[`scripts/notarize-macos.sh`](scripts/notarize-macos.sh)，支持 `--dry-run` 与 `--ad-hoc-verify` 降级校验）、`.dmg`（`Sahasra Desk.app`）、Homebrew（[`packaging/homebrew/sahasra.rb`](packaging/homebrew/sahasra.rb)）、`launchd`（[`packaging/launchd/com.sahasra.daemon.plist`](packaging/launchd/com.sahasra.daemon.plist)）与 [`scripts/install.sh`](scripts/install.sh)。 |
| **Linux 与 Docker** | `systemd --user` 强化单元（[`packaging/systemd/sahasrad.service`](packaging/systemd/sahasrad.service)）、非 root UID `10001` 只读根文件系统 Docker Compose 栈（[`packaging/docker/`](packaging/docker/README.md)）、`.deb` / `.AppImage` 及 [`scripts/install.sh`](scripts/install.sh)。 |
| **多平台 Release CI** | [`.github/workflows/release.yml`](.github/workflows/release.yml)：5 目标 CLI/守护进程矩阵（`linux-x86_64`、`linux-aarch64`、`darwin-x86_64`、`darwin-arm64`、`windows-x86_64`）、Tauri v2 桌面端构建、`checksums-sha256.txt` + `SHA256SUMS`，以及 CycloneDX 1.5 SBOM。 |

---

### 诚实的硬件限定实测基准摘要（§4.1 铁律）

> [!IMPORTANT]
> **§4.1 基准测试铁律（[DOC-04](docs/04-project-plan-and-roadmap.md)）：** 以下全部数据均逐字引自 [`benchmarks/results/v0.2.0-mvp/bg01-07.md`](benchmarks/results/v0.2.0-mvp/bg01-07.md)，在 **`darwin 27.0.0 arm64`（Apple Silicon，10 CPUs，24 GiB RAM）**、Bun `1.3.11`、提交 **`7935e99e074a`**（`2026-12-02T13:38:33.149Z`）的 `live-daemon` 模式下实测采集。总评：**5 PASS / 1 WARN / 1 FAIL**（总体状态：**FAIL**）。数据仅适用于该已记录的软硬件环境，绝不跨硬件外推，也绝不隐藏失败项。

| 基准门禁 | 状态 | 实测数据（`darwin 27.0.0 arm64`，`7935e99e074a`） | 诚实披露与边界说明 |
| :--- | :---: | :--- | :--- |
| **`BG-01` 冷启动延迟** | **PASS** | Chromium CDP 就绪 P95 **`271.29 ms`**（目标 `<= 1500`）；首次快照 P95 **`304.82 ms`**（目标 `<= 2500`）；Eco 加速比 **`485.31x`**（Full P50 `256.34 ms` vs Eco P50 `0.53 ms`）。 | 对本地测试夹具服务器与实时 `sahasrad` 实测。 |
| **`BG-02` 内存与 Governor** | **FAIL** | Eco **`2 MiB`**（占 Full **`0.3%`**）；RAM Governor 过冲 **`0%`**、响应 **`102.04 ms`**、OOM 击杀 **`0`** 次。 | **诚实 FAIL：** 真实 Chromium 单 Hand 进程树累计 RSS 为 **`673 MiB`**，未达 `<= 350 MiB` 目标（未调整的 BSD `ps` 全子进程树合计 RSS）。 |
| **`BG-03` 休眠与唤醒** | **PASS** | 休眠残留子进程 **`0`** 个、残留子进程 RSS **`0 MiB`**；唤醒 P95 **`300.08 ms`**（Full）/ **`0.64 ms`**（Eco）；Cookie/URL 与 `localStorage` 恢复率均为 **`100%`**。 | 经 10 次休眠检查点与 5 轮唤醒实测。 |
| **`BG-04` AXTree 与增量 Diff** | **PASS** | AXTree 压缩 **`98.09%`**、原始 HTML 压缩 **`90.83%`**、Delta Diff 缩减 **`75.72%`**、交互控件召回率 **`100%`**（`90/90`）。 | 使用离线 `approx-bpe-4char-offline` 分词器在 4 个真实 Chrome 夹具页面测得。 |
| **`BG-05` 零重启接管** | **WARN** | 接管 TTFF P95 **`0.64 ms`**（`<= 400`）；人工输入 RTT P95 **`5.85 ms`**（`<= 120`）。 | **诚实 WARN 与 SKIP：** 实时 WS 画面流实测 **`21.73 fps`**（满足 `>= 20` 硬目标，低于 `24` 预警线）；`grid6_desk_cpu_pct` 保持 **`SKIP`**（需 6 格 Tauri 桌面端实时剖析器）。 |
| **`BG-06` `Eco <-> Full` 迁移** | **PASS** | 静态 URL、SPA 路由/`localStorage`、认证 Cookie/会话保留率均为 **`100%`**；**`100%`** 显式输出 `IndexedDB`/`ServiceWorker` 不可迁移告警。 | 5 轮双向实测（10 次 `Eco -> Full`，10 次 `Full -> Eco`）。 |
| **`BG-07` Fail-Closed 与审计** | **PASS** | 断流阻断率 **`100%`**（`10/10` 拒绝）、泄漏字节 **`0`**、SQLite WAL 审计查询 P95 **`0.51 ms`**（`<= 5`）。 | **3 项外部子检查 `SKIP`：** `dns_leak_queries`、`webrtc_non_proxied_candidates` 与 `strict_isolation_shared_cache_hit_pct` 需内核抓包与浏览器专项测试夹具（绝不编造）。 |

---

### 仓库与 Workspace 结构

```text
sahasra/
├── assets/
│   └── banner.svg                        # 仓库视觉 Banner
├── docs/                                 # 完整设计规范、ADR、快速上手、发布说明与 GA 指南（01–09）
├── Cargo.toml                            # Rust 2024 Workspace 根目录（rustc 1.94.1，Apache-2.0）
├── deny.toml                             # cargo-deny v2 宽松许可证供应链门禁
├── crates/
│   ├── sahasra-core/                     # 零 IO 领域模型、Schema、Ed25519 LicenseKeyRing、Team RBAC、Fleet
│   ├── sahasra-proto/                    # BrowserDriver、CDP、NativeHttpEcoDriver、@hN:eM AXTree 与 Delta Diff
│   ├── sahasra-runtime/                  # 监督器、6 引擎矩阵、RAM Governor、休眠、Api/Mcp/Desktop Hand
│   ├── sahasra-swarm/                    # 并行 Swarm 调度、petgraph DAG、审批门禁、多光标广播总线
│   ├── sahasra-vault/                    # SQLite WAL、SecretStore 密钥模板、FIPS 180-4 SHA-256 审计哈希链
│   ├── sahasra-net/                      # L1/L2 Fail-Closed 代理、L3 能力探测、Linux/macOS/Windows 方案
│   ├── sahasrad/                         # 统一 0600 UDS + Axum /v1 HTTP/WS 控制平面守护进程
│   └── sahasra-cli/                      # 单文件 CLI、14 工具 stdio MCP 桥接、Ratatui sahasra top
├── apps/
│   └── sahasra-desk/                     # Tauri v2 + React 19 控制中心（Swarm Grid 与零重启人工接管）
├── sdk/
│   ├── typescript/                       # @sahasra/sdk —— 零依赖 TypeScript SDK（UDS + HTTP + WS）
│   └── python/                           # sahasra_sdk —— 零依赖 Python 3.10+ 同步/异步 SDK 与 Agent 工具
├── examples/
│   ├── config.toml                       # 经 Schema 校验的全局配置示例
│   ├── enclaves/                         # work、supervised-ops、personal-human-only 隔离配置模板
│   ├── swarms/                           # competitor-research.toml 并行 Swarm 示例
│   ├── dags/release-audit.toml           # 混合 Browser + CLI + 人工审批门禁工作流 DAG 示例
│   └── mcp/                              # 开箱即用的 Claude Code 与 Codex MCP 配置
├── packaging/                            # Docker、Homebrew、launchd、systemd、macOS 公证、Winget、Scoop
├── scripts/                              # install.sh、install.ps1、notarize-macos.sh、verify-workspace.sh、release-check.sh
└── benchmarks/                           # BG-01..BG-07 基准套件与实测报告 results/v0.2.0-mvp/bg01-07.md
```

---

### 完整设计与运维文档导航

| 文档 | 核心内容 |
| --- | --- |
| [01 — 项目章程与产品定位](docs/01-project-charter-and-positioning.md) | 定位升级、六类产品融合图谱、10 大竞品矩阵与 5 大护城河、显式 Non-Goals |
| [02 — 系统架构与领域设计](docs/02-architecture-and-domain-design.md) | 核心领域模型、Engine × Interaction 二维模型、Workspace 拓扑与 `enclave.toml` / `swarm-dag.toml` 规范 |
| [03 — 技术选型与架构决策记录 (ADRs)](docs/03-tech-stack-and-adrs.md) | 16 子系统选型矩阵、5 引擎许可证核验与 AGPL 隔离、`ADR-001`–`ADR-008`、`cargo-deny` 门禁 |
| [04 — 完整项目计划与路线图](docs/04-project-plan-and-roadmap.md) | Swarm 优先的 12 周 + Phase 7 路线图、`v0.1`–`v1.0` 里程碑、`BG-01`–`BG-07` 实测基准门禁 |
| [05 — MVP 工程规范](docs/05-mvp-specification.md) | Weeks 1–6 MVP 边界、CLI/MCP/UDS 契约、Takeover 状态机与 Swarm Grid UX |
| [06 — 商业化、Open-Core 授权与混合云规格](docs/06-commercialization-and-entitlements.md) | 洁净 Open-Core 边界、离线 Ed25519 `SAHASRA-LIC-V1` 授权体系、Pro / Team / Cloud Hybrid |
| [07 — 快速上手与 60 秒 MVP 演示剧本](docs/07-quickstart-and-demo-playbook.md) | 构建 Workspace、校验 `examples/`、6 路 Swarm 与零重启接管演示、MCP 接入指南 |
| [08 — `v0.2.0-mvp` 发布说明与验收报告](docs/08-v0.2.0-mvp-release-notes.md) | Control Deck、实时 CDP Screencast、RAM Governor、14 工具 MCP、打包与基线实测报告 |
| [09 — Phase 7 生态与 `v1.0.0` GA 指南](docs/09-phase7-ecosystem-and-ga.md) | `v1.0.0` GA 架构、15 个 Phase 4–7 新增 `/v1` API、多态 Hand、L3 隔离、RBAC/Fleet、分发与 `BG-01`–`BG-07` 总结 |

---

### Phase 1–7 里程碑演进历程

全部七个阶段均已完成交付，详细变更记录见 [`CHANGELOG.md`](CHANGELOG.md)：

| 阶段 | 里程碑 | 状态 | 核心交付 |
| --- | --- | :---: | --- |
| **Phase 1–2 — 基础底座与并行 Swarm** | [`v0.1.0-alpha`](CHANGELOG.md#010-alpha---2026-12-01) | 已发布 | 8-Crate Rust 2024 Workspace、`0600` UDS `sahasrad`、Chromium CDP、`@hN:eM` AXTree + Delta Diff、`/swarm`、10 工具 MCP、`sahasra top`、`cargo-deny` v2 |
| **Phase 3 — 控制中心与实时接管** | [`v0.2.0-mvp`](CHANGELOG.md#020-mvp---2026-12-02) | 已发布 | Tauri v2 `Sahasra Desk`、实时 CDP Screencast WS、零重启接管 `/input`、主动 RAM Governor、14 工具 MCP、`@sahasra/sdk`、Docker/`launchd`/`systemd`/Homebrew |
| **Phase 4 — 混合编排与工作流 DAG** | [`v0.3.0-beta`](CHANGELOG.md#030-beta---2026-12-02) | 已发布 | `petgraph` 混合 Browser + CLI 工作流 DAG（`sahasra dag` / `exec` / `env`）、崩溃恢复检查点、人工审批门禁、DAG 恢复执行 |
| **Phase 5 — 多引擎矩阵、休眠与迁移** | [`v0.4.0-rc`](CHANGELOG.md#040-rc---2026-12-02) | 已发布 | 6 引擎能力矩阵（`native_http_eco`、Chromium + `R-11` Lite、Obscura、Moli、BYOB Lightpanda、Camoufox）、`Eco <-> Full` 双向迁移、休眠与唤醒、实测 `BG-01`–`BG-07` 报告 |
| **Phase 6 — Enclave 隔离、审计与多光标** | [`v0.5.0`](CHANGELOG.md#050---2026-12-02) | 已发布 | 诚实 L1/L2/L3 能力探测与预检（`linux_net_ns_nftables`、macOS `NEFilterDataProvider`/`pf` 建议、Windows WFP、`l3_container`）、Fail-Closed 代理、SHA-256 哈希链审计导出、密钥模板、语义多光标 `sahasra sync` |
| **Phase 7 — 生态与 GA** | **[`v1.0.0` GA](CHANGELOG.md#100---2026-12-02)** | **已发布** | 零依赖 Python（`sahasra_sdk`）与扩展 TypeScript（`@sahasra/sdk`）SDK（覆盖全部 15 个 Phase 4–7 `/v1` API）、`ApiHand`/`McpHand`/`DesktopHand`、Windows Winget/Scoop/PS1 + 公证 macOS + 5 目标 Release CI + CycloneDX 1.5 SBOM、商业平面（`LicenseKeyRing`、Team RBAC、`CloudOverflowScheduler`）、`examples/dags/release-audit.toml`、`DOC-09` |

---

### 环境与前置条件

- **Rust**：`rustc 1.94.1+`（Rust 2024 Edition，锁定于 [`rust-toolchain.toml`](rust-toolchain.toml)）
- **前端与 TypeScript SDK**：Bun `1.3+` 或 Node.js `24+`、Tauri v2 CLI（用于构建 `Sahasra Desk`）
- **Python SDK**：Python `3.10+`（仅依赖标准库，零第三方依赖）
- **目标平台**：macOS（`arm64` / `x86_64`）、Linux（`x86_64` / `arm64`，含 L3 NetNS）与 Windows（`x64` / `arm64`）
- **浏览器**：`full` 模式自动探测本机 Chromium / Chrome；`eco` HTTP 场景可直接使用开箱即用的零 Chromium 纯 Rust `native_http_eco` 驱动

### 许可证

本项目采用 **Apache-2.0** 许可证（详见 [`LICENSE`](LICENSE)、[`deny.toml`](deny.toml) 与 [ADR-008](docs/03-tech-stack-and-adrs.md)）。通过 `cargo-deny` v2 强制执行宽松许可证供应链治理；外部 `AGPL-3.0-only` 浏览器引擎（如 Lightpanda）严格通过进程外 BYOB 模式隔离，绝不静态链接或打包进本仓库。
