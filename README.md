# SAHASRA (千手) — The Agent Runtime for the Web

> **SAHASRA — The Agent Runtime for the Web. One mind. A thousand hands. Local-first. Multi-engine. Agent-agnostic.**
>
> **千手 · 面向智能体的本地执行基础设施**

![Status](https://img.shields.io/badge/status-Planning%20%26%20Architecture%20Phase-orange)
![Visibility](https://img.shields.io/badge/repository-Private-slate)
![Rust](https://img.shields.io/badge/Rust-2024%20Edition%20%281.94%2B%29-DEA584)
![Frontend](https://img.shields.io/badge/Desk-Tauri%20v2%20%2B%20React%20%28Node%2024%2B%29-24C8DB)

> **当前状态**：`Planning & Architecture Phase — Private Repository`。架构设计、领域模型、ADR 与 MVP 规格已完成定稿，即将进入 Week 1 Vertical Slice 工程实现阶段。

---

## 一句话定位：为什么不是又一个 AI 浏览器？

**Sahasra 不是另一款套壳 AI 浏览器，而是面向任意 AI Agent 的本地优先执行运行时（Local-first Agent Browser Runtime / Agent Control Plane）。**

我们不做聊天机器人，也不与 Claude Code、Codex 或 OpenClaw 争抢用户入口；相反，Sahasra 类比于**面向智能体的 Docker**——通过统一守护进程 `sahasrad`（**Runtime Supervisor / Control Plane**），为外部智能体提供并发、可观测、可接管、受内存预算约束的隔离执行手（Hands）。浏览器只是第一种 Hand，未来将平滑扩展至 CLI Hand 与混合 DAG 工作流。

### 核心差异化亮点

- **Agent-Agnostic 控制平面**：原生暴露 `sahasra mcp`（基于 `rmcp`）、单文件 CLI 与 Unix Domain Socket HTTP/WS 协议，一次部署即可被 Claude Code、Codex、OpenClaw 与自定义 Agent 共享调用；通过短句柄 `@h3:e14`、AXTree Delta Diff 与 Batch 宏指令压缩交互轮次。
- **二维正交执行模型（Engine Mode × Interaction Mode）**：将**引擎维度**（`full` Chromium / `eco` 轻量引擎）与**交互维度**（`headless` / `observe` / `takeover`）解耦，并严格区分 **Zero-restart Takeover**（同引擎零重启接管）、**Engine Migration**（跨引擎尽力状态迁移）与 **Session Resume**（休眠检查点恢复）。
- **Swarm 并发与全局 RAM 预算调度**：由 `sahasrad` 统一管控多 Hand 并发槽位、OS 进程 RSS 水位告警与空闲自动休眠，防止多智能体并行任务把本机内存拖垮。
- **Control Deck 可视化多光标与零重启人工接管**：`apps/sahasra-desk`（Tauri v2 Swarm Grid，2×2 / 3×3 / 4×4）与 `sahasra top`（Ratatui TUI）实时呈现各 Agent 的彩色虚拟光标与点击涟漪；遇登录、2FA、支付或策略拦截时按数字键 `1`–`9` 零重启接管，处理完毕按 `Esc` 无缝交还 Agent。
- **可演进的统一执行环境**：沿 12 周路线图由 Browser Hand 演进至 `petgraph` DAG 混合编排（Browser + CLI Hand）、多引擎 `BrowserDriver` 与工作空间级网络策略/流量审计（Proxy Enclave）。

---

## 系统架构全景

```mermaid
flowchart TD
    subgraph Agents["External Agents (Agent-Agnostic)"]
        A1["Claude Code"]
        A2["Codex"]
        A3["OpenClaw / Custom Agents"]
    end

    subgraph Clients["Protocol & Human Interfaces"]
        I1["sahasra mcp (rmcp stdio bridge)"]
        I2["sahasra-cli & sahasra top (Ratatui TUI)"]
        I3["apps/sahasra-desk (Tauri v2 Swarm Grid)"]
    end

    subgraph ControlPlane["sahasrad — Runtime Supervisor / Control Plane (UDS + Axum HTTP/WS)"]
        C1["sahasra-swarm (Concurrency / DAG / Multi-Cursor Bus)"]
        C2["sahasra-runtime (Process Supervisor / RAM Budget / Hibernate)"]
        C3["sahasra-proto (BrowserDriver / AXTree / Delta Diff / Batch)"]
        C4["sahasra-net (Loopback Proxy / Policy & Audit — Phase 6)"]
        C5["sahasra-vault (SQLite WAL / Keychain / Checkpoints)"]
        C6["sahasra-core (Domain Models / Policy Engine / Schemas)"]
    end

    subgraph Execution["Execution Layer — Isolated Hands & Enclaves"]
        E1["Full Engine: Chromium via CDP (MVP)"]
        E2["Eco Engine: Obscura / Moli / Lightpanda (Phase 5)"]
        E3["CLI Hand & Enclave Shell (Phase 4)"]
    end

    A1 --> I1
    A2 --> I1
    A3 --> I1
    A3 --> I2

    I1 --> ControlPlane
    I2 --> ControlPlane
    I3 --> ControlPlane

    C1 --> C2
    C1 --> C3
    C2 --> C5
    C3 --> E1
    C3 --> E2
    C2 --> E3
    C4 -.-> E1
    C4 -.-> E3
    C6 -.-> C1
    C6 -.-> C2
```

---

## MVP 命令体验预览（Weeks 1–6 核心闭环）

```sh
# 1. 启动本地控制平面 sahasrad（默认监听 ~/.sahasra/sahasrad.sock，设定全局 RAM 预算）
sahasra start --ram-budget 4GiB

# 2. 创建一个独立 Enclave 的 Full Engine Browser Hand
sahasra hand create --name research --enclave default --url https://docs.rs

# 3. 以 6 并发槽位运行 Swarm 散射-聚合任务，自动受全局内存预算约束
sahasra swarm --concurrency 6 --task tasks.toml

# 4. 在终端打开实时监控仪表盘（快捷键: g 接管 / p 暂停恢复 / h 休眠 / q 退出）
sahasra top

# 5. 遇登录、2FA 或风控时，零重启接管指定 Hand（冻结 Agent 指令队列，保留完整页面现场）
sahasra takeover hand-03 --open-desk

# 6. 人类操作完毕，刷新页面快照基准并将控制权归还 Agent（亦可在 Swarm Grid 直接按 Esc）
sahasra resume hand-03 --snapshot --note "2FA login completed"

# 7. 以 stdio MCP Server 挂载至 Claude Code / Codex / OpenClaw
sahasra mcp --client-name claude-code
```

> Phase 4–6 将在此基础上无破坏性地扩展 `sahasra orchestrate`（DAG 混合编排）、`sahasra exec` / `sahasra env`（统一 CLI Hand 与环境注入）以及 `sahasra sync`（语义级多窗口同步）。详见 [MVP 规格说明书](docs/05-mvp-specification.md)。

---

## Cargo Workspace 结构预览

```text
sahasra/
├── Cargo.toml                        # Rust 2024 Workspace 根配置
├── rust-toolchain.toml               # 工具链版本锁定 (rustc 1.94.1)
├── deny.toml                         # cargo-deny 许可证与供应链门禁（隔离强传染许可）
├── docs/                             # 架构、ADR、路线图与 MVP 规格文档
├── crates/
│   ├── sahasra-core/                 # 领域模型、TOML schema、Enclave 策略引擎、统一错误类型
│   ├── sahasra-proto/                # 可插拔 BrowserDriver trait (CDP/BiDi)、AXTree 压缩与 Delta Diff、Batch 宏
│   ├── sahasra-runtime/              # 进程监督、独立 Profile/CoW 克隆、Session Resume 休眠、RAM 预算调度器
│   ├── sahasra-swarm/                # Swarm 并发调度、petgraph DAG 编排、Multi-Cursor 事件总线
│   ├── sahasra-vault/                # SQLite WAL + sqlx、OS Keychain、加密检查点与会话迁移快照
│   ├── sahasra-net/                  # Loopback 代理复用器、预检 GeoIP/ASN、资产缓存、OS 隔离适配 (Phase 6)
│   ├── sahasrad/                     # 统一守护进程（UDS + Axum HTTP/WS + rmcp 上游控制面）
│   └── sahasra-cli/                  # 单文件 CLI + ratatui 终端仪表盘 (`sahasra top`) + `sahasra mcp`
└── apps/
    └── sahasra-desk/                 # Tauri v2 + React 菜单栏外壳 + Swarm Grid 多光标 GUI + Zero-restart Takeover
```

---

## 文档导航

| 文档 | 核心内容 | 适用场景 |
| :--- | :--- | :--- |
| [01 — 项目章程与产品定位](docs/01-project-charter-and-positioning.md) | 愿景定位、10 个核心竞品深度对比、差异化壁垒排序、早期用户画像与商业化方向 | 理解“为什么做 Sahasra”以及产品边界 |
| [02 — 系统架构与领域设计](docs/02-architecture-and-domain-design.md) | 核心隐喻（Central Mind / Enclave / Hand / The Eye）、二维执行模型、分层模块边界与安全模型 | 理解系统整体设计与关键领域不变量 |
| [03 — 技术选型与架构决策记录 (ADRs)](docs/03-tech-stack-and-adrs.md) | Rust 2024 / Tokio / Axum / `rmcp` / Tauri v2 选型依据、多引擎解耦与 AGPL 隔离、Proxy Enclave OS 边界决策 | 查阅核心技术权衡与不可违反的架构红线 |
| [04 — 项目实施计划与 12 周路线图](docs/04-project-plan-and-roadmap.md) | 路线反转策略、6 个阶段里程碑、Benchmark Gate 实测门槛与风险缓解矩阵 | 排期规划、阶段验收与风险管理 |
| [05 — MVP 规格说明书](docs/05-mvp-specification.md) | Weeks 1–6 精确契约：7 条核心 CLI、10 个 MCP 工具、UDS/WS 协议、状态机/时序图、Control Deck UX 与 Day-1 清单 | **Day-1 开工直接参照的工程规格** |

---

## 12 周分阶段路线图

| 阶段 | 周期 | 核心主题 | 关键交付与里程碑 |
| :--- | :---: | :--- | :--- |
| **Phase 1 — Runtime** | Weeks 1–2 | 基础运行时闭环 | `sahasrad` 控制平面、Hand 生命周期、Chromium Full Engine (`BrowserDriver`)、独立 Profile、AXTree 快照与 Delta Diff |
| **Phase 2 — Swarm** | Weeks 3–4 | 并发与智能体接入 | `sahasra swarm` 并发执行器、`sahasra mcp`（10 个工具）、全局 RAM 预算调度与空闲休眠、`sahasra top` 基础版 |
| **Phase 3 — Control Deck** | Weeks 5–6 | **MVP 完整闭环** | Tauri v2 Swarm Grid（2×2 / 3×3 / 4×4）、Agent 彩色虚拟光标、**Zero-restart Takeover** 与 `Esc` / `sahasra resume` |
| **Phase 4 — Orchestration** | Weeks 7–8 | 统一执行与编排 | `petgraph` DAG 混合工作流（`sahasra orchestrate`）、CLI Hand（`sahasra exec` / `env`）、任务检查点与审批流 |
| **Phase 5 — Multi-Engine** | Weeks 9–10 | 多引擎与迁移 | 接入 Eco Engine（优先评估 Obscura / Moli，进程外隔离兼容 Lightpanda）、Best-Effort Engine Migration 与多引擎基准验证 |
| **Phase 6 — Enclave & Sync** | Weeks 11–12+ | 隔离、审计与同步 | L1–L3 Proxy Enclave（工作空间网络策略与流量审计）、Human Multi-Cursor 语义同步（`sahasra sync`）、安全加固 |

---

## 本地开发前置条件

主开发与首期验证环境为 **macOS Apple Silicon (`arm64`)**，架构面向 macOS / Linux 跨平台：

- **Rust 工具链**：Rust 2024 Edition，推荐 `rustc 1.94.1+` / `cargo 1.94.1+`（附 `rustfmt`、`clippy` 与 `cargo-deny`）
- **前端与桌面环境**：`Node.js 24+`（或 `Bun 1.3+`）及 Tauri v2 对应系统构建依赖（macOS Xcode Command Line Tools）
- **浏览器运行时**：本机已安装 Google Chrome 或 Chromium（MVP Full Engine 通过 CDP 驱动；支持通过 `SAHASRA_CHROMIUM_BIN` 指定路径）
- **快速起步**：请按 [docs/05-mvp-specification.md](docs/05-mvp-specification.md) 第 7 节《Day-1 工程启动清单》完成 Workspace 初始化与首个 Vertical Slice 验收。
