<p align="center"><img src="assets/banner.svg" alt="Sahasra（千手）——一颗沉静的中央大脑，一千只彼此隔离的执行之手。" width="100%"></p>

<p align="center"><a href="README.md">English</a> · <strong>简体中文</strong> · <a href="README.zh-TW.md">繁體中文</a></p>
<p align="center">
  <img src="https://img.shields.io/badge/status-%E8%A7%84%E5%88%92%E4%B8%8E%E6%9E%B6%E6%9E%84%E9%98%B6%E6%AE%B5-c9923d?style=flat-square" alt="状态：规划与架构阶段">
  <img src="https://img.shields.io/badge/runtime-%E6%9C%AC%E5%9C%B0%E4%BC%98%E5%85%88_%C2%B7_%E6%99%BA%E8%83%BD%E4%BD%93%E6%97%A0%E5%85%B3-3d998f?style=flat-square" alt="运行时：本地优先，智能体无关">
  <img src="https://img.shields.io/badge/Rust_2024-Tauri_2-4d5b6e?style=flat-square&logo=rust&logoColor=white" alt="Rust 2024 与 Tauri 2">
  <img src="https://img.shields.io/badge/protocol-MCP_%C2%B7_UDS_%C2%B7_CDP-384454?style=flat-square" alt="协议：MCP、UDS、CDP">
  <img src="https://img.shields.io/badge/docs-EN_%2F_%E7%AE%80%E4%B8%AD_%2F_%E7%B9%81%E4%B8%AD-2b3542?style=flat-square" alt="文档：英文、简体中文、繁體中文">
  <img src="https://img.shields.io/badge/license-Apache--2.0_(%E6%8B%9F%E5%AE%9A)-697586?style=flat-square" alt="拟定协议：Apache-2.0">
</p>

# Sahasra · 千手

**一颗沉静的中央大脑，一千只彼此隔离的执行之手。**

**Sahasra（千手）** 是一个使用 Rust 构建的**本地优先智能体浏览器运行时与智能体控制平面（Local-first Agent Browser Runtime & Agent Control Plane）**。它不做又一款内置聊天机器人的 AI 浏览器，也不与 **Claude Code、Codex、OpenClaw** 等外部智能体争夺入口，而是为所有 Agent 提供统一的本地执行底座——在同一套内存预算、隔离工作空间与可视化控制中心下，协同调度浏览器、终端 CLI、并发集群与人工接管。

就像 Docker 不负责编写业务应用，而是管理应用的运行环境一样：**Sahasra 不必成为最聪明的 Agent，而是让所有 Agent 获得更多的手。**

> **仓库当前状态**：私有规划与架构阶段。产品定位、系统架构、技术选型与 ADR、12 周项目计划及 MVP 工程规范已在 `docs/` 完整落盘，下一步进入 Day-1 Cargo Workspace 骨架初始化。

---

### 核心领域模型

| 概念 | 隐喻角色 | 技术定义 |
| --- | --- | --- |
| **`sahasrad`** | 中央大脑（Central Mind） | 本地 Rust 异步**运行时监督器 / 控制平面（Runtime Supervisor / Control Plane，非硬件虚拟化 Hypervisor）**，经由 Unix Domain Socket（`0600`）、Axum HTTP/WS 与 `rmcp` MCP 对外服务。 |
| **Enclave** | 隔离工作空间 | 持久化身份与安全边界：独立 Profile 存储、区域/时区配置、分层网络策略（`L1` / `L2` / `L3`）以及权限护栏（`autonomous` / `supervised` / `human_only`）。 |
| **Hand** | 执行单元 | 在 Enclave 内运行的活体执行器。首发支持 **Browser Hand** 与 **CLI Hand**，架构预留 API、MCP 与 Desktop Hand 扩展接口。 |
| **The Eye** | 实时遥测 | 每个 Hand 的低开销观察层：紧凑无障碍树快照（短句柄 `@h3:e14`）与增量差异（`--diff`）、虚拟光标坐标、内存遥测与按需 CDP Screencast 画面流。 |
| **Swarm & Sync** | 千手协同 | 基于信号量背压的 `/swarm` 并行散射、混合浏览器与 CLI 的 `petgraph` DAG `/orchestrate` 编排，以及语义级多光标 `/sync` 同步。 |

### 正交二维执行模型

Sahasra 将**底层引擎选择**与**人机交互方式**解耦为两个正交维度，取代旧版耦合的单一 Dual-Gear 概念：

| 维度 | 模式 | 诚实的状态转换契约 |
| --- | --- | --- |
| **Engine Mode（引擎维度）** | **`full`**（Chromium 必选；Camoufox 后期可选）· **`eco`**（可插拔 `BrowserDriver`：Obscura / Moli / 进程外 BYOB Lightpanda） | **Engine Migration（跨引擎迁移）** 尽力迁移 URL、Cookies 与 `localStorage`，并显式声明 `IndexedDB`、`SessionStorage` 与内存 JS 运行时状态的局限。 |
| **Interaction Mode（交互维度）** | **`headless`**（自主执行）· **`observe`**（实时观察）· **`takeover`**（人类接管） | **Zero-restart Takeover（零重启接管）** 在同一 Chromium 会话内通过 CDP Screencast 与输入转发即时接管，不重启进程；**Session Resume** 负责空闲休眠退出后的检查点恢复。 |

### 核心差异化能力

- **浏览器与 CLI 统一执行环境**：在同一 Enclave 与网络策略下并行调度网页 Hand 与终端 CLI（`sahasra exec --enclave work -- claude`），并在同一条 `petgraph` DAG 中串联数据采集、推理与执行。
- **Swarm Grid 可视化多光标与零重启接管**：`apps/sahasra-desk`（Tauri v2）与 `sahasra top`（Ratatui TUI）实时呈现 6–12 路并发 Hand、彩色虚拟光标与点击涟漪；遇登录、2FA 或审批拦截时按 `1`–`9` 接管单个卡片，处理完毕按 `Esc` 交还 Agent，其余 Hand 全程不中断。
- **全局内存预算调度（RAM Governor）**：基于 `sysinfo` 实时采集真实进程树内存，执行 `max_ram_mb` 上限背压与空闲自动休眠回收，防止多并发 OOM。
- **可插拔多引擎与洁净许可证治理**：Day 1 通过 `BrowserDriver` trait 解耦引擎。核心 Crate 拟采用 **Apache-2.0**；对 `AGPL-3.0-only` 的 Lightpanda 实施严格进程外 BYOB 隔离，绝不静态链接或随仓库打包分发。
- **诚实的分层网络隔离与审计**：聚焦工作空间网络策略、流量审计与防意外直连，不以“防封号/规避风控”作承诺；清晰划分为 **L1**（Loopback 代理复用 + 环境变量注入）、**L2**（远端 DNS、WebRTC 限制、启动前 IP/ASN 预检、非严格模式公共资产缓存）与 **L3**（Linux NetNS + `nftables` 内核隔离或跨平台容器隔离桥）。

---

### 系统架构全景

```mermaid
flowchart TD
    subgraph Agents["外部智能体与人类操作者"]
        A1["Claude Code / Codex / OpenClaw"]
        A2["sahasra-cli 与 Ratatui top"]
        A3["apps/sahasra-desk (Tauri v2 Swarm Grid)"]
    end

    subgraph ControlPlane["sahasrad — Runtime Supervisor / Control Plane"]
        IPC["UDS Socket 0600 + Axum HTTP/WS + rmcp MCP"]
        SWARM["sahasra-swarm: 并发调度、petgraph DAG、多光标总线"]
        RT["sahasra-runtime: Hand 生命周期、RAM 预算、CoW 与休眠"]
        PROTO["sahasra-proto: BrowserDriver Trait、AXTree 快照与 Delta Diff"]
        VAULT["sahasra-vault: SQLite WAL + OS Keychain"]
        NET["sahasra-net: L1 Loopback / L2 审计 / L3 OS 隔离适配"]
    end

    subgraph Hands["隔离 Enclave 与多态执行单元"]
        H1["Browser Hand — Full (Chromium)"]
        H2["Browser Hand — Eco (Obscura / Moli / BYOB Lightpanda)"]
        H3["CLI Hand (sahasra exec / env)"]
    end

    A1 -->|"MCP / CLI"| IPC
    A2 -->|"UDS"| IPC
    A3 -->|"HTTP / WS Screencast"| IPC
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
```

---

### MVP 核心命令体验（Weeks 1–6 目标闭环）

```bash
# 启动本地运行时控制平面
sahasra start

# 创建独立会话 Hand（MVP 默认使用 Chromium Full Engine）
sahasra hand create --name research

# 启动 6 路并发 Swarm 并受全局内存预算约束
sahasra swarm --concurrency 6 --task tasks.toml

# 在终端实时监控所有 Hand 状态与内存占用
sahasra top

# 零重启接管单个被阻塞的 Hand，完成后无缝交还 Agent
sahasra takeover hand-03
sahasra resume hand-03

# 启动 MCP Server 供 Claude Code / Codex / OpenClaw 调用
sahasra mcp
```

> Phase 4–6 扩展命令（`sahasra orchestrate`、`sahasra exec`、`sahasra env`、`sahasra sync`）已在 CLI 契约中预留向前兼容语法。

---

### Cargo Workspace 规划结构

```text
sahasra/
├── assets/
│   └── banner.svg                # 仓库视觉 Banner
├── docs/                         # 定位、架构、选型与 ADR、计划、MVP 规范
├── Cargo.toml                    # Rust 2024 Workspace 根目录（Day-1 初始化）
├── crates/
│   ├── sahasra-core/             # 零 IO 纯领域模型、TOML Schema、策略引擎
│   ├── sahasra-proto/            # BrowserDriver trait、CDP/BiDi、@hN:eM 短句柄、Delta Diff
│   ├── sahasra-runtime/          # 进程监督、RAM 预算调度器、CoW 克隆、休眠回收
│   ├── sahasra-swarm/            # 并行 Swarm 调度、petgraph DAG、多光标广播总线
│   ├── sahasra-vault/            # SQLite WAL (sqlx)、OS Keychain、加密迁移快照
│   ├── sahasra-net/              # L1/L2/L3 代理复用器、预检审计、安全资产缓存
│   ├── sahasrad/                 # 统一守护进程（UDS + Axum HTTP/WS + rmcp MCP）
│   └── sahasra-cli/              # 单文件 CLI + Ratatui 终端仪表盘
└── apps/
    └── sahasra-desk/             # Tauri v2 + React Swarm Grid 与零重启人工接管界面
```

---

### 完整设计文档导航

| 文档 | 核心内容 |
| --- | --- |
| [01 — 项目章程与产品定位](docs/01-project-charter-and-positioning.md) | 定位升级、六类产品融合图谱、10 大竞品矩阵与 5 大护城河、显式 Non-Goals 与商业化假设 |
| [02 — 系统架构与领域设计](docs/02-architecture-and-domain-design.md) | 核心领域模型、Engine × Interaction 二维模型、Workspace 拓扑、子系统设计与 `enclave.toml` / `swarm-dag.toml` 规范 |
| [03 — 技术选型与架构决策记录 (ADRs)](docs/03-tech-stack-and-adrs.md) | 16 子系统选型矩阵、5 引擎许可证核验与 AGPL 隔离、`ADR-001`–`ADR-008`、`POC-01`–`POC-06`、`cargo-deny` 门禁 |
| [04 — 完整项目计划与路线图](docs/04-project-plan-and-roadmap.md) | Swarm 优先的 12 周 + Phase 7 路线图、每周 WBS、`v0.1`–`v0.5` 发布节奏、`BG-01`–`BG-07` 实测基准门禁与风险登记册 |
| [05 — MVP 工程规范](docs/05-mvp-specification.md) | Weeks 1–6 MVP 边界、CLI/MCP/UDS 契约、Takeover 状态机与时序图、Swarm Grid UX 与 Day-1 启动清单 |

---

### 12 周分阶段路线图

采用 **Swarm-Runtime-first** 优先顺序，确保前 6 周即可交付最具产品辨识度的完整演示闭环：

| 阶段 | 周期 | 里程碑 | 核心交付 |
| --- | --- | --- | --- |
| **Phase 1 — Runtime** | Weeks 1–2 | 基础底座 | `sahasrad` UDS 守护进程、Hand 生命周期、Chromium CDP 驱动、独立 Session |
| **Phase 2 — Swarm** | Weeks 3–4 | `v0.1.0-alpha` | `/swarm` 并行调度、`rmcp` MCP Server、RAM 预算调度器、`sahasra top` TUI |
| **Phase 3 — Control Deck** | Weeks 5–6 | **`v0.2.0-mvp`** | Tauri v2 Swarm Grid、实时虚拟光标、Zero-restart Takeover 与 Resume |
| **Phase 4 — Orchestration** | Weeks 7–8 | `v0.3.0-beta` | `petgraph` 混合 DAG（Browser + CLI Hand `sahasra exec`）、检查点与审批门禁 |
| **Phase 5 — Multi-Engine** | Weeks 9–10 | `v0.4.0-rc` | Eco 轻量引擎矩阵（Obscura / Moli / 进程外 Lightpanda）、跨引擎迁移、休眠与公开基准报告 |
| **Phase 6 — Enclave & Sync** | Weeks 11–12+ | `v0.5.0` | 分层 L1/L2/L3 网络隔离与审计面板、语义级 Human Multi-Cursor（`sahasra sync`）与安全加固 |
| **Phase 7 — Ecosystem** | Post-MVP | 商用与扩展 | Windows 与公证 macOS 分发、API/MCP/Desktop Hand 扩展、Pro / Team / Cloud |

> 12 周为个人开发者原型周期估算，不构成商用品质交付保证；所有冷启动、内存与 Token 压缩指标均须通过 `BG-01`–`BG-07` 自动化基准实测后公布。

---

### 本地开发前置条件（Day-1）

- **Rust**：`rustc 1.94+`（Rust 2024 Edition）
- **前端（Phase 3+）**：Node.js `24+` 或 Bun `1.3+`、Tauri v2 CLI
- **目标平台**：macOS Apple Silicon（`arm64`，一级桌面平台）与 Linux（`x86_64` / `arm64`，一级服务与 L3 NetNS 验证平台）；Windows 排入 Phase 7
- **浏览器**：本机 Chromium / Chrome 自动探测（可选受控按需拉取）

### 许可证

核心运行时 Crate 拟采用 **Apache-2.0**（详见 [ADR-008](docs/03-tech-stack-and-adrs.md)）。外部 `AGPL-3.0-only` 浏览器引擎严格通过进程外 BYOB 模式隔离，不打包进本仓库。
