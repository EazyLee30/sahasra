# Sahasra（千手）系统架构与领域设计

> **SAHASRA — The Agent Runtime for the Web. One mind. A thousand hands. Local-first. Multi-engine. Agent-agnostic.**

| 文档属性 | 内容 |
| :--- | :--- |
| **文档编号** | `DOC-02` |
| **上位文档** | [01-project-charter-and-positioning.md](./01-project-charter-and-positioning.md) |
| **核心守护进程** | `sahasrad`（Runtime Supervisor / Control Plane） |
| **Workspace 布局** | 8 个 Rust Crates（Rust 2024 Edition）+ 1 个 Tauri v2 桌面应用（`apps/sahasra-desk`） |
| **核心设计原则** | Local-first、契约与 IO 彻底分离、引擎与协议可插拔、诚实隔离边界、Human-in-the-Loop 优先 |
| **文档状态** | Canonical Architecture v1.0 |

---

## 1. 核心领域模型（Domain Model）

Sahasra 通过五个正交且边界清晰的领域实体，将浏览器执行、终端子进程、网络隔离、并发编排与人机接管统一到同一个本地控制平面中。

```mermaid
flowchart TD
    DAEMON["sahasrad: Runtime Supervisor & Control Plane"]
    ENCLAVE["Enclave: Persistent Isolated Workspace"]
    HAND_B["BrowserHand: Web Execution Unit"]
    HAND_C["CliHand: Process & Shell Execution Unit"]
    HAND_X["Future Hands: ApiHand / McpHand / DesktopHand"]
    EYE["The Eye: Lightweight Telemetry & Screencast Bus"]
    SWARM["Swarm & Sync: Concurrency Pool, DAG & Multi-Cursor"]
    VAULT["Vault: SQLite WAL, Keychain & Encrypted Checkpoints"]
    NET["Net Enclave: L1 / L2 / L3 Proxy & Policy Engine"]

    DAEMON -->|"supervises 1..N"| ENCLAVE
    DAEMON -->|"orchestrates"| SWARM
    DAEMON -->|"persists state"| VAULT
    ENCLAVE -->|"binds network policy"| NET
    ENCLAVE -->|"hosts 0..M"| HAND_B
    ENCLAVE -->|"hosts 0..M"| HAND_C
    ENCLAVE -.->|"reserved extension"| HAND_X
    HAND_B -->|"emits stream"| EYE
    HAND_C -->|"emits logs & status"| EYE
    SWARM -->|"schedules & coordinates"| HAND_B
    SWARM -->|"schedules & coordinates"| HAND_C
    SWARM -->|"subscribes"| EYE
```

### 1.1 五大领域实体定义与不变量

| 领域实体 | 规范角色 | 核心职责与构成要素 | 关键架构不变量 |
| :--- | :--- | :--- | :--- |
| **`sahasrad`** | **Runtime Supervisor / Control Plane**（严禁称为 Hypervisor） | 单机唯一 Rust 异步守护进程；管理 Enclave 注册表、Hand 进程监督、全局 RAM 预算调度、代理复用、检查点落盘与多协议入口（UDS、Axum HTTP/WS、`rmcp` MCP Server）。 | 所有状态变更的唯一写者（Single Writer）；客户端（CLI / Desktop / MCP）不得绕过守护进程直接写库或拉起浏览器进程。 |
| **`Enclave`** | **持久化隔离工作空间** | 承载独立身份与边界的最小容器：磁盘 Profile 目录（Cookies / Storage / Preferences）、不可变工作空间配置（Locale / Timezone）、绑定网络策略（Proxy Profile + 隔离等级 L1/L2/L3 + 域名审计规则）、Vault 密钥槽位、权限策略（`autonomous` / `supervised` / `human_only`）及安全锁（`allow_multi_cursor`、`strict_isolation`）。 | 同一个 `Enclave` 下的 `BrowserHand` 与 `CliHand` 共享一致的网络出口策略、环境变量与工作目录；`human_only` 的 Enclave 对 MCP 与外部 Agent 完全不可见。 |
| **`Hand`** | **多态执行单元** | 在某个 `Enclave` 上下文中运行的实际工作进程/会话。统一实现生命周期状态机：`Created -> Starting -> Active -> Paused/Takeover -> Sleeping -> Migrating -> Stopped/Failed`。 | **多态扩展设计**：`BrowserHand` 与 `CliHand` 为一等公民；领域 Trait 预留 `ApiHand`（结构化 HTTP/GraphQL）、`McpHand`（外部 MCP 代理）与 `DesktopHand`（受控桌面 UI）扩展位。 |
| **`The Eye`** | **轻量化实时遥测面** | 挂载于每个活跃 Hand 的观测与事件流接口：输出紧凑 AXTree/DOM Delta Diff、虚拟光标归一化坐标与当前意图标签（Intent Badge）、网络审计与代理健康事件、以及按需启停的视觉视口流（CDP Screencast）。 | **按需开销原则**：`headless` 模式下零视频帧编码开销；仅在进入 `observe` 或 `takeover` 模式时动态订阅视觉帧流。 |
| **`Swarm & Sync`** | **并发编排与多光标协同层** | 提供三种高层协同原语：`/swarm`（受内存预算与 Semaphore 约束的散射-聚合并发）、`/orchestrate`（基于 `petgraph` 的 Browser + CLI + 人工审批混合 DAG）、`/sync`（Agent Multi-Cursor 可视化与 Human Multi-Cursor 语义级多窗口广播）。 | 编排层不直接操作底层进程或协议细节，只通过 `Runtime` 与 `Policy` 边界调度 Hand，任何策略命中（如 `supervised` 规则或 `allow_multi_cursor = false`）均可强制中断执行。 |

### 1.2 Enclave 权限策略三级模型

为了保证“人类始终处于最高仲裁位”，每个 `Enclave` 必须在 `policy.mode` 中显式声明其自动化边界：

1. **`autonomous`（自主执行）**：允许授权 Agent 自由创建与操作该 Enclave 下的 Hand，但仍受 RAM 预算、网络白黑名单与超时约束。
2. **`supervised`（受监督执行，推荐默认）**：Agent 可正常执行浏览、读取与常规表单动作，一旦命中 `pause_on_urls`（如支付页、生产控制台、权限设置页）或 `pause_on_actions`（如敏感表单提交、删除确认），`sahasrad` 立即挂起该指令并在 Control Deck / `sahasra top` 弹出审批或 `takeover` 提示。
3. **`human_only`（纯人类隔离）**：仅允许人类在桌面端或本地显式调用；**对 `rmcp` MCP Server、外部 Agent API 与多光标广播默认完全不可见**，杜绝高敏个人/生产账号被误调用。

---

## 2. 正交二维执行模型（Engine Mode × Interaction Mode）

早期设计将“轻引擎/无头”与“重引擎/有头”绑死为单一“Dual-Gear（双档位）”模型，无法覆盖真实研发中的关键组合（例如：需要 Chromium 完整兼容性的后台无头批处理，或需要实时监控轻量引擎扫描状态）。Sahasra 将执行模型重构为严格正交的 **二维模型**：

- **维度一：Engine Mode（引擎维度）** — 决定执行内核的兼容性、内存足迹与能力集。
  - `eco`：轻量无头引擎家族（可插拔：`obscura` / `moli` / `lightpanda`），定位高并发采集、结构化提取与轻交互。
  - `full`：完整浏览器引擎（必选：`chromium`；后期可选：`camoufox`），定位复杂 SPA、Canvas/WebGL、登录鉴权、复杂表单与可视化人工接管。
- **维度二：Interaction Mode（交互维度）** — 决定人类操作者与该 Hand 的观测/控制关系。
  - `headless`：无视觉流自主执行，仅通过 `The Eye` 结构化快照、Diff 与日志监控。
  - `observe`：只读实时监控，Control Deck 订阅画面流与虚拟光标轨迹，人类可观测但不会抢占 Agent 写入权。
  - `takeover`：人类接管模式，冻结关联 Agent 的写入队列（返回 `PausedForTakeover`），将人类键鼠输入直接转发给目标浏览器，人工点击 `resume` 后释放写锁并向 Agent 推送接管后的最新增量快照。

### 2.1 二维正交执行矩阵

| Engine Mode \ Interaction Mode | `headless`（无头自主） | `observe`（实时只读观测） | `takeover`（人类接管） |
| :--- | :--- | :--- | :--- |
| **`eco`**<br>(`obscura` / `moli` / `lightpanda`) | **高密度批量主战场**：低内存高并发扫描、信息提取、结构化检索；零渲染开销。 | **结构化观测态**：无视频流开销，在 Swarm Grid 中展示当前 URL、AXTree 摘要、虚拟意图光标与网络事件流。 | **不支持原生像素接管**：触发 `takeover` 时按 `migration_policy` 自动或经确认执行 **Engine Migration (`eco -> full`)**，升档至 Chromium 后再切入视觉接管。 |
| **`full`**<br>(`chromium` 必选，`camoufox` 后期可选) | **高兼容后台批处理**：复杂 SPA / 登录流 / E2E 回归验证；完整引擎能力但零 Screencast 开销。 | **实时画面监控态**：动态开启 CDP Screencast，在 Control Deck 中实时观看渲染画面与 Agent 彩色虚拟光标。 | **零重启原地接管主战场**：同一进程内挂载输入透传（CDP Input Dispatch），人类直接处理验证码、MFA 或复杂审批，处理完原地 `resume`。 |

### 2.2 三种状态转换机制与生命周期流转

Sahasra 严格区分三种在工程复杂度和数据保真度上截然不同的状态转换，绝不将其混为一谈：

```mermaid
flowchart LR
    FULL_HL["full + headless (Chromium)"]
    FULL_OB["full + observe (CDP Screencast)"]
    FULL_TK["full + takeover (Input Dispatch)"]
    ECO_HL["eco + headless (Obscura / Moli / Lightpanda)"]
    SLEEP["Sleeping (Disk Profile + Encrypted Checkpoint)"]

    FULL_HL <-->|"1. Zero-restart Takeover"| FULL_OB
    FULL_OB <-->|"1. Zero-restart Takeover"| FULL_TK
    FULL_HL <-->|"1. Zero-restart Takeover"| FULL_TK
    ECO_HL <-->|"2. Engine Migration (Best-effort)"| FULL_HL
    ECO_HL -->|"2. Escalate & Takeover"| FULL_TK
    FULL_HL <-->|"3. Session Resume (Hibernate / Wake)"| SLEEP
    ECO_HL <-->|"3. Session Resume (Hibernate / Wake)"| SLEEP
```

1. **Zero-restart Takeover（同引擎零重启接管）**
   - **适用路径**：`full × headless` ↔ `full × observe` ↔ `full × takeover`。
   - **执行机制**：保持现有 Chromium 进程与 Tab 存活；进入 `observe` 时调用 CDP `Page.startScreencast` 推送二进制帧至 `sahasra-desk`；进入 `takeover` 时在 `sahasrad` 内获取该 Hand 的排他交互锁（阻塞 Agent 写操作，只允许只读状态查询），将桌面端鼠标/键盘/滚轮事件映射为 CDP `Input.dispatchMouseEvent` / `Input.dispatchKeyEvent`。人类执行 `sahasra resume <hand>` 后释放锁、关闭 Screencast（若回到 `headless`），并向等待中的 Agent 返回 `resumed` 事件及最新页面 Delta Diff。
   - **状态保真**：**100% 进程内零丢失**（内存 JS 堆、React/Vue 状态、未提交输入、WebSocket 连接全部保持）。

2. **Engine Migration（跨引擎尽力迁移）**
   - **适用路径**：`eco` → `full`（遇到复杂前端兼容性问题、Canvas/WebGL 或触发人工视觉接管）或 `full` → `eco`（登录后降档执行低内存批处理）。
   - **迁移流水线**：`Quiesce（暂停写指令） -> Export Snapshot（URL + Cookies + localStorage） -> Spawn Target Engine -> Hydrate State -> Navigate & Ready Check -> Retire Source Engine`。
   - **策略可控性**：支持通过 Enclave/任务配置声明 `migration_policy = "allow_best_effort" | "require_full_from_start" | "forbid"`；每次迁移都会向调用方返回结构化 `MigrationReport`，透明列出成功迁移项与已知降级/丢失风险。

3. **Session Resume（休眠检查点恢复）**
   - **适用路径**：`Active / Paused` ↔ `Sleeping`（由空闲超时、RAM Governor 压力驱逐或守护进程重启触发）。
   - **恢复流水线**：休眠前将 Enclave 磁盘 Profile 刷盘，并向 `sahasra-vault` 写入加密 `CheckpointRecord`（包含当前 URL 栈、引擎类型、任务/DAG 节点游标、状态摘要），随后优雅终止浏览器进程释放主体内存；唤醒时直接挂载原 Enclave 磁盘 Profile 重启对应引擎并导航回检查点上下文继续任务。
   - **诚实资源声明**：休眠可释放目标浏览器进程树的主体 RSS 内存，但 `sahasrad` 控制面元数据与 SQLite WAL 索引仍保留极少量常驻内存；具体回收效果以 Phase 5 Benchmark Gate 实测为准，不作绝对 `0MB` 宣称。

### 2.3 三类转换的数据保真边界表

| 状态数据类型 | Zero-restart Takeover (`full` 同进程) | Engine Migration (`eco <-> full` 跨引擎) | Session Resume (`full` 休眠后同引擎恢复) | 限制说明与工程缓解策略 |
| :--- | :--- | :--- | :--- | :--- |
| **当前 URL / Query / Hash** | ✅ 100% 保留 | ✅ 完整迁移 | ✅ 完整恢复 | 导航后若站点基于一次性状态跳转，通过检查点回调重新校验。 |
| **HTTP Cookies（含 HttpOnly / SameSite）** | ✅ 100% 保留 | ✅ 通过驱动协议完整导出与注入 | ✅ 磁盘 Profile 持久化保留 | 跨引擎迁移时经由加密内存/临时快照传递，不落明文日志。 |
| **`localStorage`** | ✅ 100% 保留 | ✅ 主 Origin 及可访问 Origin 尽力迁移 | ✅ 磁盘 Profile 持久化保留 | 跨域隔离 `iframe` 内的 `localStorage` 可能受同源策略限制无法枚举。 |
| **`sessionStorage`** | ✅ 100% 保留 | ⚠️ 仅主 Frame 尽力迁移（默认可选） | ❌ 进程退出后按规范清空 | 依赖强 `sessionStorage` 的多步表单应通过 `require_full_from_start` 固定使用 `full` 引擎。 |
| **`IndexedDB` / `Cache API` / `OPFS`** | ✅ 100% 保留 | ❌ **不跨引擎无损迁移** | ✅ 同引擎持久化 Profile 保留 | 不同引擎底层存储格式异构且体积可能极大；跨引擎后依赖站点重建缓存或直接选用 `full`。 |
| **JS 运行时内存态（组件状态 / 闭包 / 定时器）** | ✅ 100% 保留 | ❌ **无法迁移**（目标引擎重建页面） | ❌ 进程重建后由前端重新水合 | `MigrationReport` 显式标记 `runtime_rehydrated = true`，调用方 Agent 依据最新快照继续动作。 |
| **WebSocket / SSE 长连接与 Service Worker 活跃态** | ✅ 100% 保留 | ❌ **断开并在目标端重连** | ❌ 唤醒后重新建立连接 | 对长连接敏感任务可设置 `pin = true` 防止被 RAM Governor 休眠或迁移。 |

---

## 3. 总体系统分层架构图与 Cargo Workspace 依赖拓扑

### 3.1 总体分层架构图

```mermaid
flowchart TD
    subgraph L1["Layer 1: External Agents & Human Operators"]
        CLAUDE["Claude Code / Codex / OpenClaw"]
        SCRIPTS["User Scripts & CI Pipelines"]
        HUMAN["Human Operator"]
    end

    subgraph L2["Layer 2: Interfaces & Control Deck"]
        CLI["sahasra-cli: CLI & ratatui TUI (sahasra top)"]
        DESK["apps/sahasra-desk: Tauri v2 + React Swarm Grid"]
        MCP["rmcp MCP Server (stdio / HTTP SSE)"]
        API["Axum Local API (UDS + HTTP / WebSocket)"]
    end

    subgraph L3["Layer 3: Control Plane & Orchestration"]
        DAEMON["sahasrad: Runtime Supervisor & Control Plane"]
        SWARM["sahasra-swarm: Semaphore Pool, petgraph DAG & Multi-Cursor"]
        RUNTIME["sahasra-runtime: Hand Lifecycle, CoW Clone & RAM Governor"]
    end

    subgraph L4["Layer 4: Protocol, Network & Persistence"]
        PROTO["sahasra-proto: BrowserDriver, AXTree Diff & Macros"]
        NET["sahasra-net: L1 Loopback, L2 Preflight/Audit & L3 OS Adapter"]
        VAULT["sahasra-vault: SQLite WAL (sqlx) & OS Keychain"]
    end

    subgraph L5["Layer 5: Pure Domain Core & Execution Targets"]
        CORE["sahasra-core: Domain Models, TOML Schemas & Policy (Zero IO)"]
        ENGINES["External Processes: Chromium / Obscura / Moli / Lightpanda / CLI"]
        OS["Host OS Primitives: APFS clonefile / Linux FICLONE / NetNS / Keychain"]
    end

    CLAUDE -->|"MCP / CLI"| MCP
    CLAUDE -->|"CLI"| CLI
    SCRIPTS -->|"CLI / HTTP"| API
    HUMAN -->|"TUI / Shell"| CLI
    HUMAN -->|"Swarm Grid / Takeover"| DESK

    CLI -->|"UDS / WS"| API
    DESK -->|"Tauri IPC over UDS / WS"| API
    MCP --> DAEMON
    API --> DAEMON

    DAEMON --> SWARM
    DAEMON --> RUNTIME
    DAEMON --> VAULT
    DAEMON --> NET

    SWARM --> RUNTIME
    SWARM --> PROTO
    SWARM --> VAULT
    RUNTIME --> PROTO
    RUNTIME --> NET
    RUNTIME --> VAULT

    PROTO --> CORE
    NET --> CORE
    VAULT --> CORE
    RUNTIME --> CORE
    SWARM --> CORE
    CLI --> CORE
    DESK --> CORE

    PROTO -->|"CDP / BiDi / Adapter"| ENGINES
    RUNTIME -->|"spawn & supervise"| ENGINES
    RUNTIME -->|"CoW & RSS metrics"| OS
    NET -->|"proxy & OS net rules"| OS
    VAULT -->|"secrets & WAL"| OS
```

### 3.2 Cargo Workspace 依赖拓扑（严格有向无环图）

```text
sahasra/
├── Cargo.toml
├── crates/
│   ├── sahasra-core/      # 纯领域模型、TOML schema、策略引擎、统一错误类型（Zero IO）
│   ├── sahasra-proto/     # BrowserDriver trait（CDP / BiDi / 外置适配）、AXTree 压缩、Delta Diff、批处理宏
│   ├── sahasra-net/       # Loopback 代理复用、远程 DNS / WebRTC 策略、预检审计、Auth-Safe 缓存、OS 隔离适配
│   ├── sahasra-vault/     # SQLite WAL + sqlx、OS Keychain、AEAD 加密会话快照与检查点存储
│   ├── sahasra-runtime/   # 多引擎进程监督、RAM Governor (sysinfo)、CoW Profile 克隆、自动休眠与迁移
│   ├── sahasra-swarm/     # Semaphore 并发池、petgraph 混合 DAG 编排、Agent/Human Multi-Cursor 总线
│   ├── sahasrad/          # 统一控制平面守护进程（UDS + Axum HTTP/WS + rmcp MCP Server）
│   └── sahasra-cli/       # 单文件 CLI + ratatui 终端仪表盘 (sahasra top) + exec/env 环境注入
└── apps/
    └── sahasra-desk/      # Tauri v2 + React 菜单栏与桌面控制面板（Swarm Grid / Takeover / 网络审计）
```

```mermaid
flowchart TD
    CORE["sahasra-core (Zero IO)"]
    PROTO["sahasra-proto"]
    NET["sahasra-net"]
    VAULT["sahasra-vault"]
    RUNTIME["sahasra-runtime"]
    SWARM["sahasra-swarm"]
    DAEMON["sahasrad"]
    CLI["sahasra-cli"]
    DESK["apps/sahasra-desk"]

    PROTO --> CORE
    NET --> CORE
    VAULT --> CORE

    RUNTIME --> CORE
    RUNTIME --> PROTO
    RUNTIME --> NET
    RUNTIME --> VAULT

    SWARM --> CORE
    SWARM --> RUNTIME
    SWARM --> PROTO
    SWARM --> VAULT

    DAEMON --> CORE
    DAEMON --> PROTO
    DAEMON --> NET
    DAEMON --> VAULT
    DAEMON --> RUNTIME
    DAEMON --> SWARM

    CLI --> CORE
    DESK --> CORE
```

### 3.3 8 Crates + 1 App 职责边界与架构禁令表

| 组件 | 核心职责 | 允许依赖的内部 Crate | 严禁行为与架构红线 |
| :--- | :--- | :--- | :--- |
| **`sahasra-core`** | 定义所有领域结构体（`Enclave`、`Hand`、`EngineMode`、`InteractionMode`、状态机、事件 DTO）、`enclave.toml` / `swarm-dag.toml` 强类型 Schema、纯函数策略判定（`PolicyDecision`）与错误体系。 | 无 | **严禁引入任何 IO、网络、文件、数据库或异步运行时依赖**（禁止 `tokio` IO、`sqlx`、`reqwest`、`std::fs`）；保持纯计算以便毫秒级单测和跨端共享。 |
| **`sahasra-proto`** | 定义统一 `BrowserDriver` trait；实现 CDP 驱动、BiDi 驱动与外置引擎适配器；维护稳定短句柄表（`@h3:e14`）、AXTree 压缩、Delta Diff（`--diff`）与批处理宏执行器。 | `sahasra-core` | **严禁管理子进程启动/杀死、文件克隆或代理路由**；只面向已经就绪的协议端点通信；严禁静态链接任何 AGPL 引擎库。 |
| **`sahasra-net`** | 本地 Loopback 代理复用器、上游代理转发（HTTP/HTTPS/SOCKS5）、远程 DNS 与 WebRTC 策略生成、启动前 Pre-flight 出口校验、域名白黑名单审计、Auth-Safe 公共资产缓存与 Linux NetNS / macOS 探测适配。 | `sahasra-core` | **严禁直接访问 SQLite 或读取 Keychain**（凭据由调用方经内存接口注入，审计事件经异步 Channel 上报）；严禁感知 LLM、Swarm 或浏览器 DOM 语义。 |
| **`sahasra-vault`** | 管理 SQLite WAL（`sqlx`）元数据与审计表、OS Keychain 密钥访问（macOS Keychain / Linux Secret Service）、AEAD 加密会话快照与检查点持久化。 | `sahasra-core` | **严禁落盘明文凭据或未经加密的导出 Cookie 快照**；严禁向上依赖 Runtime 或 Swarm。 |
| **`sahasra-runtime`** | 管理 `BrowserHand` 与 `CliHand` 生命周期监督、多引擎启动器（支持进程外 BYOB 二进制发现与健康检查）、`sysinfo` 全局 RAM Governor、CoW Profile 克隆（APFS `clonefile` / Linux `FICLONE`）、休眠检查点与跨引擎迁移管线。 | `sahasra-core`, `sahasra-proto`, `sahasra-net`, `sahasra-vault` | **严禁内置 HTTP/MCP 服务器或 UI 逻辑**；严禁对 `pin = true` 或处于 `takeover` 状态的 Hand 执行自动休眠驱逐。 |
| **`sahasra-swarm`** | `/swarm` 并发池与 Tokio `Semaphore` 背压调度、`/orchestrate` 基于 `petgraph` 的混合 DAG 编排器、节点检查点续跑、Agent Multi-Cursor 聚合总线与 Human Multi-Cursor 语义广播引擎。 | `sahasra-core`, `sahasra-runtime`, `sahasra-proto`, `sahasra-vault` | **严禁绕过 `allow_multi_cursor` 安全锁向高敏或 `human_only` Enclave 投递同步事件**；严禁在日志中输出展开后的 `{{secret}}` 明文值。 |
| **`sahasrad`** | 组合所有后端 Crate 为单一后台服务；监听本机 Unix Domain Socket（默认主通道）与本地回环 Axum HTTP/WebSocket；托管 `rmcp` MCP Server；维护全局单一写者锁与优雅停机钩子。 | 全部 6 个核心库 Crate | **严禁默认绑定公网 `0.0.0.0`**（默认严格仅限 UDS 与 `127.0.0.1` + Token 鉴权）；严禁在未授权模式下暴露 `human_only` Enclave。 |
| **`sahasra-cli`** | 面向开发者与外部 Agent 的单文件 CLI 工具；实现 `sahasra top`（`ratatui` TUI）、`sahasra exec` / `sahasra env` 终端环境注入及 `sahasra mcp` stdio 桥接。 | `sahasra-core` | **严禁直接读写 SQLite 文件或自行拉起受管浏览器进程**；一切受管操作必须通过 UDS/HTTP/WS 与 `sahasrad` 通信。 |
| **`apps/sahasra-desk`** | Tauri v2 + React 桌面应用与系统菜单栏常驻外壳；渲染 Swarm Grid 缩略图流、实时多光标叠加层、Zero-restart Takeover 交互面板、人工审批弹窗与网络审计视图。 | `sahasra-core` | **严禁在桌面进程内直连数据库或内嵌浏览器管理逻辑**；桌面端关闭不得导致后台 `sahasrad` 与运行中 Swarm 异常退出。 |

---

## 4. 核心子系统详细设计

### 4.1 可插拔协议与 Token 引擎（`sahasra-proto`）

#### 1. `BrowserDriver` Trait 与能力协商

为了在 Day 1 避免锁定任何单一浏览器或轻量引擎（并从架构上隔离 Lightpanda 的 **AGPL-3.0-only** 许可证风险），`sahasra-proto` 定义了引擎无关的 `BrowserDriver` 异步抽象：

```rust
#[derive(Debug, Clone)]
pub struct DriverCapabilities {
    pub engine_name: String,            // "chromium" | "obscura" | "moli" | "lightpanda" | "camoufox"
    pub engine_mode: EngineMode,        // Eco | Full
    pub supports_screencast: bool,      // 是否支持 Zero-restart Takeover 视口流
    pub supports_axtree: bool,          // 是否支持原生 CDP Accessibility Tree
    pub supports_cookie_export: bool,   // 是否支持导出 HttpOnly Cookies 用于迁移
    pub supports_bidi: bool,            // 是否支持 WebDriver BiDi 事件通道
}

#[async_trait::async_trait]
pub trait BrowserDriver: Send + Sync {
    fn capabilities(&self) -> &DriverCapabilities;
    async fn navigate(&self, url: &str, timeout_ms: u64) -> Result<NavResult, ProtoError>;
    async fn snapshot(&self, opts: SnapshotOptions) -> Result<CompactSnapshot, ProtoError>;
    async fn act(&self, action: HandAction) -> Result<ActionOutcome, ProtoError>;
    async fn run_macro(&self, steps: Vec<HandAction>) -> Result<MacroOutcome, ProtoError>;
    async fn export_portable_state(&self) -> Result<PortableSessionState, ProtoError>;
    async fn import_portable_state(&self, state: PortableSessionState) -> Result<MigrationReport, ProtoError>;
    async fn start_screencast(&self, cfg: ScreencastConfig) -> Result<FrameStream, ProtoError>;
    async fn dispatch_input(&self, input: HumanInputEvent) -> Result<(), ProtoError>;
    async fn close(&self) -> Result<(), ProtoError>;
}
```

- **驱动路线矩阵**：
  - **`CdpDriver`（Phase 1 核心）**：基于标准 Chrome DevTools Protocol，首选服务 `chromium`，同时可直接复用对接暴露标准 CDP 的 `obscura` 与进程外 `lightpanda`。
  - **`BiDiDriver`（Phase 5 预留）**：基于 W3C WebDriver BiDi，用于后续接入 `camoufox` 及其他现代无头驱动。
  - **`ExternalAdapterDriver`（Phase 5 扩展）**：通过本地 JSON-RPC/Stdio/HTTP 适配器桥接非标准协议引擎（如 `moli` 的结构化提取扩展接口，或按需兼容外部引擎封装）。

#### 2. 稳定短句柄体系（`@h3:e14`）

为消除 LLM 频繁构造脆弱 XPath/CSS 选择器带来的 Token 浪费与错误率，`sahasra-proto` 为每个活跃 Hand 维护短句柄表：

- **编码格式**：`@<hand_short_id>:<element_ref>`，例如 `@h3:e14` 代表 3 号 Hand 当前快照中的第 14 号可交互元素。
- **防陈旧保护（Epoch Guard）**：每次全量或增量快照附带单调递增的 `snapshot_epoch`；底层将 `e14` 映射至 `(backend_dom_node_id, semantic_fingerprint)`。当页面发生剧烈重排或整页跳转导致原始节点消失时，先尝试按强语义指纹二次核对；若仍无法唯一确认，返回显式错误 `StaleElementRef { handle: "@h3:e14", current_epoch }`，拒绝静默误点。

#### 3. AXTree 压缩、Delta Diff（`--diff`）与批处理宏

- **AXTree 裁剪管线**：
  1. 优先通过 CDP `Accessibility.getFullAXTree` 获取无障碍语义树；
  2. 过滤不可见节点（`ignored` / `hidden`）、纯装饰包装节点（无语义 `generic` / `none` 容器折叠）与重复空白文本；
  3. 仅对可交互元素（`button`, `link`, `textbox`, `combobox`, `checkbox`, `menuitem` 等）分配短句柄 `@hN:eM`，输出高密度缩进文本或紧凑 JSON。
- **增量快照（`--diff`）**：在 `sahasra-proto` 会话态缓存上一次发给 Agent 的规范化树摘要，下次请求带 `--diff` 时仅返回变化子树（`+` 新增、`-` 删除、`~` 属性/值变更），大幅减少长对话上下文膨胀。（注：关于“Token 减少 80%–90%”的量化表现列为 Phase 2/Phase 5 Benchmark Gate 实测目标，不作无测试前置承诺。）
- **批处理宏（Action Batch / Macro）**：允许 Agent 在单次 MCP/CLI 调用中下发原子顺序步骤（如 `[fill @h3:e10, fill @h3:e12, click @h3:e15, wait_network_idle]`）。宏在本地 `sahasrad` 侧连续执行，**每步执行前自动经过 Policy Hook 校验**：一旦命中 `supervised` 暂停规则（如点击高敏提交按钮）或某步报错，立即熔断剩余步骤，返回截至当前步的执行明细与页面 Diff。
- **安全降级策略**：若某个 `eco` 引擎上报 `supports_axtree = false`，驱动自动降级至只读 DOM 交互节点提取器（基于轻量注入脚本收集可见可交互元素的标签、`role`、`aria-label`、占位符与文本），对上层保持一致的 `@hN:eM` 句柄契约。

---

### 4.2 资源调度与持久化存储（`sahasra-runtime` & `sahasra-vault`）

#### 1. 全局内存预算调度器（RAM Governor）

单台开发机（典型 16GB–32GB RAM）并发运行多浏览器实例时极易触发系统卡顿与 OOM Kill。`sahasra-runtime` 内置基于 `sysinfo` 的周期采样调度器：

- **度量口径**：不仅统计单个浏览器主进程，而是按进程父子关系聚合每个受管 `Hand` 的**完整进程树 RSS（包含 Chromium Browser / Renderer / GPU / Utility 及 `CliHand` 子进程）**，并与全局配置 `max_ram_budget_mb` 及主机可用内存做双重比对。
- **四段式水位状态机**：

| 水位区间（占预算比） | 状态 | 调度器动作 |
| :---: | :--- | :--- |
| `< 70%` | **Normal** | 正常准入新建 `full` / `eco` Hand；允许常规空闲超时回收。 |
| `70% – 85%` | **Pressure** | 触发 LRU 空闲 Hand 休眠（按 `idle_secs` 降序）；新建非强制任务优先调度至 `eco` 引擎（若任务允许）。 |
| `85% – 95%` | **Critical** | 对新 `full` Hand 启动施加背压排队（收窄有效并发许可）；主动对低优先级活跃任务在安全边界点执行检查点休眠。 |
| `> 95%` 或主机剩余可用内存低于红线 | **Emergency** | 拒绝一切非关键新进程拉起；仅保留 `takeover` 与 `pin = true` 的 Hand，快速休眠其他可恢复会话以保护宿主机。 |

#### 2. CoW Profile 零拷贝克隆

高并发 Swarm 经常需要基于同一个已登录基线 Enclave 派生出 N 个互不干扰的临时工作环境（例如同时测试 8 条并行路径）。为避免复制数百 MB 的 Profile 目录造成磁盘 IO 风暴：

- **macOS（APFS）**：调用原生 `clonefile(2)`（通过 libc FFI）在毫秒级完成目录树的写时复制克隆，零额外物理块占用直到发生写入。
- **Linux（Btrfs / XFS）**：对目录文件逐一执行 `ioctl(fd, FICLONE, src_fd)` 进行 reflink 克隆。
- **非 CoW 文件系统降级（如 ext4 / 跨卷）**：自动检测错误码（`EXDEV` / `EOPNOTSUPP`）并无缝降级为**选择性浅拷贝**——仅复制核心身份与状态文件（`Cookies`, `Local Storage`, `Preferences`, `IndexedDB`），跳过大体积可重建缓存目录（`Cache/`, `Code Cache/`, `GPUCache/`, `Service Worker/CacheStorage`），兼顾速度与隔离正确性。

#### 3. 自动休眠检查点与 `sahasra-vault` 持久化

- **SQLite WAL + `sqlx`**：单库文件位于 `~/.sahasra/state.db`，启用 `journal_mode = WAL` 与 `synchronous = NORMAL`（关键事务刷盘），存储 Enclave 元数据、Hand 生命周期轨迹、Swarm/DAG 运行状态、检查点索引与网络审计日志。由于 `sahasrad` 是唯一写者，彻底规避多进程 SQLite 锁竞争，同时允许未来诊断工具安全只读查询。
- **OS Keychain 集成**：统一使用宿主机原生密钥链（macOS Keychain / Linux `libsecret` / Secret Service）保存：
  1. Sahasra 本地主密钥（KEK），用于派生加密快照的 DEK；
  2. 用户登记的高敏凭据（上游代理密码、Enclave 专属 `{{email}}` / `{{password}}` / `{{totp}}` / API Key）。
  - 配置文件（`enclave.toml` / `swarm-dag.toml`）中**只允许出现 Vault 键名引用**（如 `vault://proxy/corp-us` 或 `{{totp}}`），严禁明文写入。
- **加密会话迁移快照**：执行 Engine Migration 或休眠导出时，包含 Cookies/Token 的 `PortableSessionState` 经 AEAD（XChaCha20-Poly1305）加密后写入受控临时/检查点目录，权限收紧为 `0600`，并在迁移完成或超过 TTL 后自动安全清除。

---

### 4.3 并发编排、混合 DAG 与多光标协同（`sahasra-swarm`）

#### 1. `/swarm` 并发池与背压控制

- 使用 Tokio `Semaphore` 控制显式并发上限（`--concurrency N`），并通过动态许可租赁机制与 `RAM Governor` 联动：当内存进入 `Critical` 区间时自动暂缓发放新许可，待旧任务释放或休眠后恢复。
- 支持散射-聚合（Scatter-Gather）：从任务列表或 TOML 分片派发至多个 Hand，内置指数退避重试、单任务超时隔离（单 Hand 崩溃不影响其他 Hand）以及统一结构化输出（JSONL + SQLite 索引）。

#### 2. `/orchestrate` 混合 DAG 编排（`petgraph`）

基于 `petgraph::DiGraph<NodeSpec, EdgeSpec>` 构建并校验工作流拓扑：

- **启动前静态校验**：强制执行拓扑排序与环检测（Cycle Detection）、Enclave 存在性与策略校验（阻止引用 `human_only` Enclave）、以及上下游输出/输入模板变量校验。
- **三类核心混合节点**：
  1. **`browser` 节点**：在指定 `Enclave` 的 `BrowserHand` 执行导航、宏动作、快照提取或脚本，产出结构化 JSON / 文件产物至节点 artifact 目录。
  2. **`cli` 节点**：在同一 `Enclave` 的 `CliHand` 中运行本机命令行工具（如 `python3`、`bun`、`curl`、`pytest`、`git`），**自动继承该 Enclave 的代理环境变量与上游节点产物路径**，打通“网页操作 ↔ 终端加工/验证”闭环。
  3. **`approval`（人工审批节点）**：挂起下游依赖节点，向 `sahasra-desk` 和 `sahasra top` 推送审批摘要与关联 Hand 的预览/接管入口；仅在人类显式批准（`approve`）或接管处理完成（`resume`）后放行后续 DAG。
- **节点级检查点（Node Checkpoint）**：每个节点完成后将其输出产物校验和与状态原子提交至 SQLite，支持 `sahasra orchestrate resume <run_id>` 直接跳过已完成节点从失败点或审批点续跑。

#### 3. Agent Multi-Cursor 可视化与 Human Multi-Cursor 语义同步（`/sync`）

- **Agent Multi-Cursor（多智能体可视化并发）**：
  - 每个受管 `BrowserHand` 每次执行动作前，通过 `The Eye` 向广播总线发送轻量事件：`{ hand_id, agent_id, color_token, norm_x, norm_y, target_ref, intent_label, phase }`。
  - `apps/sahasra-desk` 在 Swarm Grid 中以轻量 Canvas/SVG 叠加层绘制彩色虚拟光标与意图标签（如 `Claude Code · clicking @h3:e14`），点击任意卡片即可原地切换 `observe` 或 `takeover`。
- **Human Multi-Cursor（语义级多窗口同步）**：
  - 彻底摒弃传统指纹浏览器按绝对像素坐标盲广播的脆弱模式。当人类在主控窗口（Master Hand）点击或输入时，Sahasra 在主控端提取 **三级语义目标签名（Semantic Target Signature）**：
    1. **L1 优先匹配（无障碍语义）**：`ARIA role + normalized accessible name`（如 `role="button" && name="Deploy"`）；
    2. **L2 辅助匹配（结构锚点）**：稳定属性选择器（`data-testid` / `name` / `aria-label`）与精简相对 CSS 锚点；
    3. **L3 显式降级（相对坐标）**：仅当从属窗口中 L1/L2 均无法唯一命中且用户显式开启 `allow_coord_fallback = true` 时，才降级使用归一化视口坐标 `(rx, ry)`，并在 UI 上醒目标注 `degraded-coord-fallback` 警告。
  - **并发节拍与差异化凭据注入**：
    - **`--jitter <min_ms..max_ms>`**：为各从属窗口叠加有界随机抖动延迟，避免多窗口在毫秒级完全同步触发并发尖峰压垮目标测试服务或引发时序竞争（明确定位为平滑测试负载与操作节拍，而非规避平台风控的承诺）。
    - **`{{secret}}` / `{{email}}` / `{{totp}}` 模板变量**：主控窗口输入模板标记或触发凭据填充命令时，总线只广播模板键名；每个从属 Hand 在本地按各自绑定的 Enclave 从 `sahasra-vault` 实时解出对应账号值并就地填入，敏感明文绝不跨 Enclave 共享或落入同步回放日志。
  - **高敏 Enclave 强制安全锁**：
    - 任何 `policy.mode = "human_only"` 或高敏/生产 Enclave，默认强约束 **`allow_multi_cursor = false`**（且 `human_only` 下禁止开启）。
    - 广播总线在分派任何同步事件前执行强闸门检查：若目标 Enclave 的 `allow_multi_cursor != true`，立即拒绝投递并记录高优先级审计事件，防止人类在测试窗格的批量同步点击误触发生产环境灾难性操作。

---

### 4.4 三层网络隔离与代理架构（`sahasra-net`）

> [!IMPORTANT]
> **网络架构诚实定位**：`sahasra-net` 旨在为企业和研发工作空间提供**可审计的网络策略控制、防止意外直连与未授权数据外传、工作空间环境隔离，以及浏览器与 CLI 的统一网络路由**。Sahasra **不承诺“防封号”或“规避平台风控”**，并严格按操作系统能力透明披露各隔离层的真实边界。

```mermaid
flowchart TD
    B_HAND["BrowserHand (Chromium / Eco Engine)"]
    C_HAND["CliHand (sahasra exec / sahasra env)"]

    subgraph NET_LAYERS["sahasra-net: Three-Layer Isolation Architecture"]
        L1["L1: Loopback Proxy Multiplexer + Unified Env Injection"]
        L2["L2: Remote DNS, WebRTC Policy, Preflight Audit & Auth-Safe Cache"]
        L3["L3: OS-Level Enforcement (Linux NetNS/nftables vs macOS Boundary)"]
    end

    UPSTREAM["Configured Upstream Proxy (HTTP / HTTPS / SOCKS5) or Policy Direct"]
    AUDIT["sahasra-vault: Network Metadata Audit Log"]

    B_HAND -->|"--proxy-server=127.0.0.1:port"| L1
    C_HAND -->|"HTTP_PROXY / HTTPS_PROXY / ALL_PROXY"| L1
    L1 --> L2
    L2 -->|"domain policy & metadata"| AUDIT
    L2 --> UPSTREAM
    B_HAND -.->|"Linux L3 mandatory containment"| L3
    C_HAND -.->|"Linux L3 mandatory containment"| L3
    L3 -.->|"blocks bypass traffic"| L1
```

#### 三层隔离详细规范与 OS 现实边界

| 隔离层级 | 覆盖范围与实现机制 | 核心解决的问题 | 真实限制与跨平台边界 | 交付阶段 |
| :--- | :--- | :--- | :--- | :--- |
| **L1：应用层 Loopback 复用与统一环境注入** | `sahasrad` 在 `127.0.0.1` 为每个活跃 Enclave 分配隔离本地代理入口（凭端口或内部鉴权区分 Enclave 路由上下文），浏览器经 `--proxy-server` 接入；终端通过 `sahasra exec --enclave <name> -- <cmd>` 或 `eval "$(sahasra env <name>)"` 注入 `HTTP_PROXY` / `HTTPS_PROXY` / `ALL_PROXY` / `NO_PROXY` / `SAHASRA_ENCLAVE`。 | 解决 Browser 与 CLI 代理割裂、多 Enclave 代理切换繁琐与基本流量归集。 | **仅对遵守代理配置与环境变量的进程有效**；无法阻止硬编码直连 IP、忽略环境变量的原生二进制或底层 Raw UDP 旁路。 | Phase 1 基础<br>Phase 4 CLI 联动<br>Phase 6 完善 |
| **L2：协议防泄漏、Pre-flight 审计与 Auth-Safe 缓存** | 1. **远程 DNS**：强制走 SOCKS5h / HTTP CONNECT 隧道由上游解析，浏览器禁用本地 DNS 预取。<br>2. **WebRTC 策略限制**：对绑定代理的 Enclave 强制注入 `disable_non_proxied_udp`，避免 ICE 候选暴露宿主机真实/内网 IP。<br>3. **Pre-flight 出口校验与域名审计**：启动前验证代理可达性并记录出口 IP / GeoIP / ASN 元数据；运行时按 `allow_domains` / `deny_domains` 拦截未授权外传并记录元数据日志（**默认不执行 HTTPS MITM 解密**，尊重端到端 TLS 安全）。<br>4. **Auth-Safe 公共静态资产缓存**：仅当响应含 `Cache-Control: public, immutable` 且请求不含 `Cookie` / `Authorization` / 敏感认证头时，允许非严格隔离 Enclave 共享只读公共 CDN 缓存；**一旦 `strict_isolation = true`，强制彻底绕过共享缓存**。 | 消除常见协议级直连/DNS/WebRTC 泄漏，提供可审计的域名策略闸门，并降低高并发 Swarm 重复加载公共前端静态资源的带宽开销。 | 仍工作在应用与代理层，遇到恶意或硬编码绕过代理的底层子进程时仍需 L3 兜底。 | Phase 6 核心交付 |
| **L3：OS 级内核强制网络隔离** | **Linux**：为 Enclave 创建独立 **Network Namespace (`netns`)** + `veth` + `nftables` / cgroup v2 策略，强制该 Enclave 下全部进程及其子孙进程仅允许经 Sahasra 本地代理出口通信，内核层直接丢弃一切非授权直连（含 Raw UDP 与 53 端口直连 DNS）。<br>**macOS**：不具备等价无特权用户态 `netns`，内核级强制拦截必须依赖 **Network Extension（`NETransparentProxyProvider` / System Extension）**。 | 为强合规、高敏数据防外传与不可信脚本运行提供不可旁路的内核级边界。 | **macOS 现实边界诚实声明**：Network Extension 需要 Apple 专项 Entitlement 审批、Developer ID 签名与公证（Notarization）、完整 `.app` Bundle 分发载体以及用户系统级手动授权；**因此 Linux L3 先行落地，macOS 在社区版与 MVP 默认交付 L1 + L2 可审计基线与连接漂移告警，macOS Network Extension 留待 Phase 7 签名桌面/企业版评估**。 | Phase 6（Linux）<br>Phase 7（macOS 评估） |

---

## 5. 声明式配置规范（TOML Schemas）

所有声明式配置均由 `sahasra-core` 中的强类型 Serde 结构体解析校验（拒绝未知关键字段静默忽略），且严格遵循“配置存引用、机密存 Keychain”的安全基线。

### 5.1 `enclave.toml` 规范

默认存放路径：`~/.sahasra/enclaves/<name>/enclave.toml`

```toml
schema_version = 1

[enclave]
name = "staging-qa-01"
description = "Staging environment QA enclave shared by BrowserHand and CliHand"
tags = ["qa", "staging"]

[runtime]
# 正交维度 1: 引擎模式 ("eco" | "full")
engine_mode = "full"
# 可插拔驱动 ("auto" | "chromium" | "obscura" | "moli" | "lightpanda" | "camoufox")
# "auto" 将根据 engine_mode 自动选择默认已就绪驱动
driver = "chromium"
# 正交维度 2: 默认交互模式 ("headless" | "observe" | "takeover")
interaction_mode = "headless"
# 跨引擎迁移策略 ("allow_best_effort" | "require_full_from_start" | "forbid")
migration_policy = "allow_best_effort"
# 单 Enclave 软内存上限 (MB)，并受全局 sahasrad RAM Governor 约束
ram_limit_mb = 1024
# 空闲超过该秒数后触发自动休眠检查点 (0 表示禁用自动休眠)
idle_hibernate_secs = 600
# true 时 RAM Governor 不得自动休眠或驱逐该 Enclave 下的活跃 Hand
pin = false

[profile]
# 可选：首次创建时从模板 Enclave 执行 CoW (APFS clonefile / Linux FICLONE) 克隆
cow_clone_from = "staging-base"
# 工作空间区域与时区一致性设定
locale = "en-US"
timezone = "UTC"

[network]
# 网络隔离等级 ("l1" | "l2" | "l3")；macOS 若配置 "l3" 且未启用企业扩展将按策略报错或显式降级
isolation_level = "l2"
# 路由模式 ("direct" | "proxy")
routing_mode = "proxy"
# 仅引用 sahasra-vault / OS Keychain 中的代理凭据标识，严禁写明文密码
upstream_proxy_ref = "vault://proxies/corp-staging-socks5"
# true 时强制绕过所有共享公共静态资产缓存，防止任何跨 Enclave 侧信道
strict_isolation = false
# Auth-Safe 公共静态资产缓存开关（仅对 Cache-Control: public, immutable 且无认证头的资源生效）
shared_asset_cache = true
# 禁用非代理 WebRTC UDP，防止真实/内网 IP 经 ICE 泄漏
disable_non_proxied_udp = true
# 激活前执行出口连通性与 GeoIP/ASN 预检审计
preflight_check = true
# 域名出站审计策略（空数组表示不按白名单限制，deny_domains 始终优先于 allow_domains）
allow_domains = ["*.staging.internal", "cdn.jsdelivr.net", "github.com"]
deny_domains = ["*.prod.internal", "payments.example.com"]
# 审计日志级别 ("off" | "metadata") — 默认不记录正文，不执行 HTTPS MITM
audit_log = "metadata"

[policy]
# 权限策略模式 ("autonomous" | "supervised" | "human_only")
mode = "supervised"
# 在 supervised 模式下，命中以下 URL 模式自动挂起并等待人工审批或 takeover
pause_on_urls = ["*/settings/billing*", "*/admin/delete*"]
# 在 supervised 模式下，命中以下敏感动作类别自动挂起
pause_on_actions = ["submit_payment", "delete_resource", "oauth_consent"]
# 多光标同步安全锁：默认 false；仅非高敏 QA/同步工作空间显式开启；human_only 模式下强制禁止开启
allow_multi_cursor = true
# 可选：为 Human Multi-Cursor / 自动化声明可用的 Vault 凭据槽位映射（不含明文）
[policy.vault_slots]
email = "vault://enclaves/staging-qa-01/email"
totp = "vault://enclaves/staging-qa-01/totp"
```

#### `enclave.toml` 核心字段说明表

| 字段路径 | 类型 | 默认值 | 允许值 / 校验规则 | 安全与运行时约束 |
| :--- | :--- | :--- | :--- | :--- |
| `schema_version` | `u32` | 必填 (`1`) | 仅 `1` | 用于未来向后兼容迁移校验。 |
| `enclave.name` | `String` | 必填 | `^[a-z0-9][a-z0-9-_]{1,62}$` | 单机唯一标识，与目录名保持一致。 |
| `runtime.engine_mode` | `Enum` | `"full"` | `"eco"` \| `"full"` | 与 `interaction_mode` 正交；Phase 1–4 默认 `"full"`，Phase 5 解锁 `"eco"`。 |
| `runtime.driver` | `Enum` | `"auto"` | `"auto"` \| `"chromium"` \| `"obscura"` \| `"moli"` \| `"lightpanda"` \| `"camoufox"` | 若显式驱动与 `engine_mode` 冲突（如 `eco` + `chromium`），静态校验直接报错。 |
| `runtime.interaction_mode` | `Enum` | `"headless"` | `"headless"` \| `"observe"` \| `"takeover"` | `eco` + `takeover` 仅在允许迁移时触发 `eco -> full` 升档，否则拒绝。 |
| `runtime.migration_policy` | `Enum` | `"allow_best_effort"` | `"allow_best_effort"` \| `"require_full_from_start"` \| `"forbid"` | 明确控制是否允许有损跨引擎状态迁移。 |
| `runtime.ram_limit_mb` | `u64` | `1024` | `>= 128` | 与全局 RAM Governor 联动，作为单 Enclave 预算告警/驱逐参考。 |
| `runtime.idle_hibernate_secs` | `u64` | `600` | `>= 0` | `0` 禁用自动休眠；`pin = true` 时该值被忽略。 |
| `network.isolation_level` | `Enum` | `"l1"` | `"l1"` \| `"l2"` \| `"l3"` | 在不支持原生 L3 的平台（如无企业扩展的 macOS）显式要求 `"l3"` 时必须**快速失败报错**，绝不静默降级欺骗用户。 |
| `network.upstream_proxy_ref` | `Option<String>` | `None` | `vault://...` URI | `routing_mode = "proxy"` 时必填；禁止内联明文账密。 |
| `network.strict_isolation` | `bool` | `false` | `true` \| `false` | 为 `true` 时无条件覆盖并关闭 `shared_asset_cache`。 |
| `network.allow_domains` / `deny_domains` | `Vec<String>` | `[]` | 域名通配符列表 | `deny_domains` 永远优先于 `allow_domains`。 |
| `policy.mode` | `Enum` | `"supervised"` | `"autonomous"` \| `"supervised"` \| `"human_only"` | `human_only` 对 MCP 与外部 Agent 隐藏，且强制锁死 `allow_multi_cursor = false`。 |
| `policy.allow_multi_cursor` | `bool` | `false`（高敏默认关闭） | `true` \| `false` | 若 `policy.mode == "human_only"` 且配置为 `true`，静态校验直接拒绝加载。 |

---

### 5.2 `swarm-dag.toml` 规范

默认存放路径：`~/.sahasra/swarms/<name>.toml`

```toml
schema_version = 1

[swarm]
name = "release-smoke-and-collect"
description = "Hybrid DAG: eco scan -> local CLI parse -> human approval -> full verification"
# 最大并发执行槽位（同时受 sahasrad 全局 RAM Governor 动态背压约束）
concurrency = 6
# 本次编排允许消耗的额外内存上限 (MB)
max_ram_budget_mb = 4096
# 节点失败策略 ("fail_fast" | "continue_independent")
on_failure = "fail_fast"
# 启用节点级检查点，支持失败后按 run_id 断点续跑
checkpoint_enabled = true

[defaults]
enclave = "staging-qa-01"
engine_mode = "full"
interaction_mode = "headless"
timeout_secs = 180
retry_max = 1

# 节点 1: 使用 eco 引擎执行低内存网页抓取 / 扫描
[[nodes]]
id = "scan_release_notes"
kind = "browser"
enclave = "staging-qa-01"
engine_mode = "eco"
driver = "auto"
interaction_mode = "headless"
url = "https://staging.internal/releases/latest"
# 支持批处理宏或外部 Agent/脚本任务指令
actions = [
  { op = "wait_idle", timeout_ms = 5000 },
  { op = "snapshot", diff = false, save_as = "release_snapshot.txt" },
]
outputs = ["release_snapshot.txt"]

# 节点 2: CliHand 在同一 Enclave 网络与工作空间上下文下清洗数据并跑本地校验
[[nodes]]
id = "analyze_and_diff"
kind = "cli"
depends_on = ["scan_release_notes"]
enclave = "staging-qa-01"
# 自动继承 staging-qa-01 的代理环境变量 (HTTP_PROXY/HTTPS_PROXY/ALL_PROXY) 与上游 artifact 路径
command = ["python3", "scripts/verify_release_diff.py", "--input", "{{nodes.scan_release_notes.outputs.release_snapshot.txt}}"]
workdir = "."
outputs = ["verification_plan.json"]

# 节点 3: 显式人工审批关卡（暂停下游，在 Control Deck / sahasra top 提示人类确认）
[[nodes]]
id = "human_release_gate"
kind = "approval"
depends_on = ["analyze_and_diff"]
prompt = "请审核 verification_plan.json，确认后将使用 full 引擎执行预发布页面回归验证。"
attach_artifacts = ["{{nodes.analyze_and_diff.outputs.verification_plan.json}}"]
timeout_secs = 3600

# 节点 4: 使用 full (Chromium) 引擎在 observe 模式下执行高兼容回填验证，随时可零重启 takeover
[[nodes]]
id = "verify_staging_ui"
kind = "browser"
depends_on = ["human_release_gate"]
enclave = "staging-qa-01"
engine_mode = "full"
driver = "chromium"
interaction_mode = "observe"
migration_policy = "require_full_from_start"
url = "https://staging.internal/admin/smoke-check"
# 说明：实时 Agent 会话使用快照短句柄（如 @h3:e14）；声明式可复用 DAG 宏优先使用稳定语义选择器
actions = [
  { op = "fill_semantic", target = "role=textbox[name='Release Tag']", value = "{{env.RELEASE_TAG}}" },
  { op = "click_semantic", target = "role=button[name='Run Smoke Test']" },
  { op = "wait_idle", timeout_ms = 10000 },
]
outputs = ["smoke_report.json"]

# 可选区块: Human Multi-Cursor 语义级多窗口同步会话配置
[sync]
enabled = false
master_enclave = "staging-qa-01"
follower_enclaves = ["staging-qa-02", "staging-qa-03"]
# 有界随机抖动区间 [min_ms, max_ms]，用于平滑并发操作节拍
jitter_ms = [150, 450]
# 严禁默认静默退化到像素坐标；需显式设为 true 才允许 L3 坐标降级并弹警告
allow_coord_fallback = false
# 允许在同步时按从属 Enclave 各自 Vault 槽位替换的模板键白名单
allowed_template_vars = ["email", "totp"]
```

#### `swarm-dag.toml` 核心字段说明表

| 字段路径 | 类型 | 必填 | 校验规则与运行时行为 |
| :--- | :--- | :---: | :--- |
| `schema_version` | `u32` | 是 | 当前为 `1`。 |
| `swarm.concurrency` | `usize` | 是 | `>= 1`；作为 Tokio `Semaphore` 初始许可数，运行期受 `RAM Governor` 动态收缩上限保护。 |
| `swarm.max_ram_budget_mb` | `u64` | 否 | 缺省继承守护进程全局预算；超出时触发排队或休眠驱逐。 |
| `swarm.checkpoint_enabled` | `bool` | 否 | 默认 `true`；每节点成功后记录输出摘要至 `sahasra-vault`，支持断点续跑。 |
| `nodes[].id` | `String` | 是 | 图内唯一节点 ID；用于构建 `petgraph::DiGraph` 与下游 `{{nodes.<id>.outputs.<file>}}` 引用。 |
| `nodes[].kind` | `Enum` | 是 | `"browser"` \| `"cli"` \| `"approval"`（架构预留 `"api"` / `"mcp"`）。 |
| `nodes[].depends_on` | `Vec<String>` | 否 | 上游节点 ID 列表；启动前做强环检测（Cycle Detection）与孤立引用检测。 |
| `nodes[].enclave` | `String` | 否 | 缺省继承 `[defaults].enclave`；禁止引用 `policy.mode = "human_only"` 的 Enclave。 |
| `nodes[].command` | `Vec<String>` | `cli` 节点必填 | 参数数组形式（禁止默认拼接不可信 Shell 字符串以防命令注入）；自动注入目标 Enclave 网络环境变量。 |
| `sync.follower_enclaves` | `Vec<String>` | 否 | 启动前校验所有目标 Enclave 的 `policy.allow_multi_cursor == true`，任一不满足即拒绝启动同步。 |
| `sync.jitter_ms` | `[u64; 2]` | 否 | 满足 `min <= max`；仅对从属窗口生效。 |
| `sync.allow_coord_fallback` | `bool` | 否 | 默认 `false`；仅在显式开启时允许语义定位失败后退化至归一化相对坐标并在 UI 标黄警告。 |

---

## 6. 关键架构决策摘要与分阶段映射

### 6.1 核心架构原则与正式 ADR 映射

> 完整架构决策记录（含背景、备选对比、代价与复审触发条件）统一沉淀于 [03 — 技术选型与架构决策记录 (ADRs)](03-tech-stack-and-adrs.md) 中的 `ADR-001` 至 `ADR-008`；下表汇总本文档落实的核心架构决策。

| 对应正式 ADR | 架构决策 | 放弃的旧方案 | 决定理由 |
| :--- | :--- | :--- | :--- |
| **`ADR-001`** | `sahasrad` 定位为 **Runtime Supervisor / Control Plane** | 称为“本地 Hypervisor” | 准确反映进程监督与控制平面本质，不误导安全边界预期。 |
| **`ADR-003`** | 采用 **Engine Mode × Interaction Mode 正交二维模型**，拆分三类状态转换 | 单一耦合的 Dual-Gear 概念 | 支持 `full × headless` 与 `eco × observe` 真实高频组合，并诚实界定跨引擎迁移的数据保真边界。 |
| **`ADR-002` / `ADR-008`** | Day 1 引入可插拔 `BrowserDriver` 与进程外 BYOB 引擎驱动 | 深度绑定 Lightpanda 单一轻引擎 | 规避 Lightpanda **AGPL-3.0-only** 许可证传染风险，优先评估 Rust 生态的 Obscura / Moli，同时稳保 Chromium 基线。 |
| **`ADR-007`** | 三层网络隔离（L1/L2/L3）诚实分层与平台边界披露 | 宣称纯 Loopback + 环境变量实现 100% 绝对隔离及防封号 | 避免安全幻觉与灰产定位；明确 Linux NetNS 与 macOS Network Extension 的真实权限与分发差距。 |
| **`ADR-004` / `ADR-006`** | `sahasra-core` 零 IO 纯领域层 + `sahasrad` 单一写者模式 | CLI/桌面端各自直连数据库和拉起浏览器 | 消除 SQLite 多写锁冲突与状态分裂，保证核心模型、策略与 Schema 可被 CLI / Daemon / Tauri 无痛共享。 |
| **路线决策（见 `04` 文档）** | MVP 路线反转：先交付 **Runtime → Swarm → Control Deck**，再补 Multi-Engine 与 Enclave | 先花数月构建复杂代理网关与多引擎底座 | 在 6 周内率先验证最具辨识度的差异化体验（Browser+CLI 协同、Swarm 并发与多光标接管），再稳步收敛底座复杂度。 |

### 6.2 Workspace 模块与 6+1 阶段落地映射

| 阶段（周期） | 重点落地模块 | 核心架构验收门禁（Architecture & Benchmark Gate） |
| :--- | :--- | :--- |
| **Phase 1: Runtime (W1–W2)** | `sahasra-core`, `sahasra-proto` (CDP), `sahasra-vault` (基础表), `sahasra-runtime` (Chromium), `sahasrad`, `sahasra-cli` | UDS 控制平面跑通；单 Enclave 独立 Profile 持久化；短句柄 `@hN:eM` 与 AXTree 快照可用。 |
| **Phase 2: Swarm (W3–W4)** | `sahasra-swarm` (`/swarm`), `sahasra-runtime` (RAM Governor v1), `sahasrad` (`rmcp` MCP) | Claude Code / Codex 通过 MCP 并发调度多个 Hand；RAM Governor 压力阈值触发背压与排队。 |
| **Phase 3: Control Deck (W5–W6)** | `apps/sahasra-desk` (Tauri v2 + React), `sahasra-cli` (`sahasra top`), `sahasra-proto` (Screencast/Input) | Swarm Grid 实时虚拟光标；`full` 引擎 Zero-restart Takeover 零状态丢失验证通过。 |
| **Phase 4: Orchestration (W7–W8)** | `sahasra-swarm` (`petgraph` DAG), `sahasra-runtime` (`CliHand`), `sahasra-net` (L1 `exec`/`env`) | Browser → CLI → Approval → Browser 混合 DAG 跑通；节点检查点中断续跑通过。 |
| **Phase 5: Multi-Engine (W9–W10)** | `sahasra-proto` (Obscura / Moli / 进程外 Lightpanda), `sahasra-runtime` (Engine Migration / CoW / 休眠) | **Benchmark Gate 实测报告产出**（启动时延、RSS 曲线、Token 压缩比、迁移保真边界实测）。 |
| **Phase 6: Enclave & Sync (W11–W12+)** | `sahasra-net` (L2 预检/审计/Auth-Safe 缓存 + Linux L3 NetNS), `sahasra-swarm` (Human Multi-Cursor) | 语义级多窗口同步、高敏 `allow_multi_cursor = false` 强拦截、`strict_isolation` 缓存绕过与网络审计全量验收。 |
| **Phase 7: Commercial & Ecosystem (Post-MVP)** | `ApiHand` / `McpHand` / `DesktopHand` 扩展、Team 策略协同、Hybrid Cloud 调度、macOS 签名桌面 L3 评估 | 保持与本地完全一致的 `enclave.toml` / `swarm-dag.toml` 契约向前演进。 |
