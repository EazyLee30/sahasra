# Sahasra（千手）完整项目计划、路线图、基准测试与风险登记册

> **SAHASRA — The Agent Runtime for the Web. One mind. A thousand hands. Local-first. Multi-engine. Agent-agnostic.**
>
> **项目定位**：Local-first Agent Browser Runtime（本地优先的智能体浏览器运行时） & Agent Control Plane（智能体控制平面）
> **核心守护进程**：`sahasrad` — Runtime Supervisor / Control Plane（明确区别于硬件/虚拟化层面的 Hypervisor）
> **目标代码库**：`EazyLee30/sahasra`（Rust 2024 Cargo Workspace + Tauri v2 Desktop App）
> **基线开发环境**：macOS 27.0.1（Apple Silicon `arm64`）、`rustc 1.94.1` / `cargo 1.94.1`（Rust 2024 Edition）、`node v24.15.0`、`bun 1.3.11`
> **文档状态**：v1.0 基线规划（2026-12-01）

> [!IMPORTANT]
> **关于 12 周工期的诚实声明（Scope & Realism Disclaimer）**
> 本计划中的 **12 周路线图（Phase 1–6）为单人开发者全职高投入构建「可演示、可自用、可开源验证」的技术原型（Prototype / Public Beta）估算周期，不构成商用品质（Production-grade / GA）交付保证**。
> 跨平台打包公证、企业级网络隔离加固、长尾网站兼容性、7×24 稳定性与商业计费体系均安排在 Phase 7（Post-MVP）或引入小团队后推进。详见 [1.4 团队规模与交付节奏对照](#14-团队规模与交付节奏对照)。

---

## 1. 路线图策略与阶段总览

### 1.1 关键战略决策：为什么反转路线图顺序（Proxy-first → Swarm-Runtime-first）

最初的架构设想从 **Weeks 1–2 的 Proxy Enclave（独立代理与环境隔离）** 起步，再逐步构建多引擎与控制层。在结合 10 个核心竞品（`agent-browser`、`ego(lite)`、`PinchTab`、`BrowserOS`、`Browserbase`、`Steel Browser`、`AdsPower`、`Lightpanda`、`Obscura`、`Moli`）做完可行性与差异化复盘后，本项目做出一项决定性的战略修正：**全面反转原始路线图顺序，改为以「Swarm Runtime + Control Deck」作为前 6 周的绝对核心，将多引擎（Eco Matrix）与 Proxy Enclave 延后至 Weeks 9–12+**。

#### 两种路线的决策对比

| 评估维度 | 原路线（Proxy-first） | 修订路线（Swarm-Runtime-first） | 战略结论 |
| :--- | :--- | :--- | :--- |
| **前 6 周可见产出** | 代理转发器 + 配置文件解析，缺乏 Agent 执行界面与并发调度展示 | 完整的 `sahasrad` + 6 路并发 Swarm + MCP 接入 + Tauri Swarm Grid 多光标监控 + Zero-restart Takeover 人工接管 | 修订路线在 **Week 6 (`v0.2.0-mvp`)** 即可产出可在 GitHub / Product Hunt / X 引发传播的完整闭环 |
| **与最高差异化机会的对齐** | 切入低/中差异化且高合规摩擦区域；极易被误判为代理工具或指纹浏览器（AdsPower 赛道） | 直击评分最高的 4 大蓝海能力：跨 Agent 编排与 Swarm（93/100）、可视化多光标与人工接管（92/100）、全局资源预算调度（86/100）、浏览器+CLI 统一执行（95/100，Phase 4 落地） | 先占领用户心智中尚未被 `agent-browser` 或 `ego(lite)` 统治的「控制平面 + 群体调度」生态位 |
| **OS 权限与底层阻塞风险** | Week 1 即正面遭遇 macOS Network Extension 签名/Entitlements、Linux NetNS 权限与子进程代理逃逸问题 | 前 8 周基于标准 Chromium CDP + Unix Domain Socket + Tokio + Tauri v2，**零特权内核依赖**，开发阻力最低 | 将最高不确定性的系统级网络隔离后置，避免项目在冷启动阶段陷入底层泥潭 |
| **多引擎生态成熟度风险** | 若早期绑定 Lightpanda（AGPL-3.0-only）或早期 Rust 引擎，极易因网页兼容性拖垮产品验证 | Day 1 抽象可插拔 `BrowserDriver` trait，前 8 周以 Chromium（Full Engine）保证 100% 网站兼容，Phase 5 再接入 Obscura / Moli / Lightpanda | 先验证「多手调度 + 人机协作」刚需，再通过多引擎降本增效 |
| **与外部 Agent 社区冷启动** | 只有代理隔离时，Claude Code / Codex / OpenClaw 用户缺乏立即接入的理由 | Week 4 即交付标准 MCP Server（`rmcp`）与 `sahasra swarm`，外部 Agent 1 分钟内即可获得并发浏览器集群能力 | 严格坚守「不做聊天机器人，成为所有 Agent 的公共执行基础设施（类比 Docker）」定位 |

> [!TIP]
> **核心演进原则**：
> 1. **先闭环，再降本**：先用 Chromium 跑通「并发 Swarm + Control Deck + 人工接管 + DAG/CLI 统一执行」，再引入 Eco 轻量引擎压缩内存与启动耗时。
> 2. **先策略，再内核**：网络隔离先在应用层实现声明式配置与 Enclave 策略边界，Phase 6 再分层交付 Loopback 代理复用、流量审计与 OS 级强制隔离。
> 3. **二维正交不混谈**：从 Phase 1 起就在领域模型中固定 `Engine Mode`（`Eco` / `Full`）与 `Interaction Mode`（`Headless` / `Observe` / `Takeover`）的正交拆分，杜绝后续重构。

---

### 1.2 12 周原型与演进总览图

```mermaid
flowchart LR
    P1["Phase 1 (W1-W2): Runtime Core - Daemon, Chromium Driver, Enclave Vault"]
    P2["Phase 2 (W3-W4): Swarm & MCP - Parallel Hands, RAM Governor, TUI"]
    R1(["v0.1.0-alpha (W4): CLI + Swarm + MCP"])
    P3["Phase 3 (W5-W6): Control Deck - Tauri Grid, Multi-Cursor, Takeover"]
    R2(["v0.2.0-mvp (W6): Public Demo & PH Pre-launch"])
    P4["Phase 4 (W7-W8): Orchestration - petgraph DAG, CLI Hand, Checkpoints"]
    R3(["v0.3.0-beta (W8): Unified Browser + CLI Flow"])
    P5["Phase 5 (W9-W10): Multi-Engine - Obscura/Moli/Lightpanda, Hibernate, Bench"]
    R4(["v0.4.0-rc (W10): Eco Matrix & Bench Report"])
    P6["Phase 6 (W11-W12+): Enclave & Sync - Layered Proxy, Semantic Sync, Hardening"]
    R5(["v0.5.0 (W12+): Complete Local Runtime"])
    P7["Phase 7 (M4-M9): Post-MVP - Pro/Team/Cloud, API/Desktop Hands"]

    P1 --> P2
    P2 --> R1
    R1 --> P3
    P3 --> R2
    R2 --> P4
    P4 --> R3
    R3 --> P5
    P5 --> R4
    R4 --> P6
    P6 --> R5
    R5 --> P7
```

---

### 1.3 7 阶段里程碑汇总表

| 阶段 | 周期（Solo 原型估算） | 阶段名称 | 核心目标与用户价值 | 关键涉及 Crates / App | 对应版本节点 |
| :--- | :--- | :--- | :--- | :--- | :--- |
| **Phase 1** | Weeks 1–2 | **Runtime** | 跑通 `sahasrad` 守护进程、Chromium `BrowserDriver`、Enclave 持久化与 CoW 克隆、单 Hand 生命周期 | `sahasra-core`, `sahasra-proto`, `sahasra-runtime`, `sahasra-vault`, `sahasrad`, `sahasra-cli` | 内部里程碑 `M1` |
| **Phase 2** | Weeks 3–4 | **Swarm** | 实现多 Hand 并发调度、紧凑快照与 Delta Diff、RAM 预算调度器、`rmcp` MCP 接入与 `sahasra top` 终端面板 | `sahasra-proto`, `sahasra-runtime`, `sahasra-swarm`, `sahasrad`, `sahasra-cli` | **`v0.1.0-alpha`** |
| **Phase 3** | Weeks 5–6 | **Control Deck** | 交付 Tauri v2 菜单栏外壳与 Swarm Grid、The Eye 实时多光标监控、同引擎 Zero-restart Takeover 与 `supervised` 审批暂停 | `sahasra-core`, `sahasra-proto`, `sahasra-swarm`, `sahasrad`, `apps/sahasra-desk` | **`v0.2.0-mvp`** |
| **Phase 4** | Weeks 7–8 | **Orchestration** | 落地 `petgraph` DAG 混合编排、CLI Hand 统一执行（`sahasra exec` / `env`）、节点检查点续跑与人工审批门禁 | `sahasra-core`, `sahasra-runtime`, `sahasra-swarm`, `sahasra-vault`, `sahasrad`, `sahasra-cli`, `apps/sahasra-desk` | **`v0.3.0-beta`** |
| **Phase 5** | Weeks 9–10 | **Multi-Engine** | 接入 Eco 轻量引擎矩阵（Obscura / Moli / 进程外 Lightpanda）、跨引擎 Engine Migration、休眠 Session Resume 与全量实测基准报告 | `sahasra-proto`, `sahasra-runtime`, `sahasra-vault`, `sahasrad`, `sahasra-cli` | **`v0.4.0-rc`** |
| **Phase 6** | Weeks 11–12+ | **Enclave & Sync** | 落地分层 Proxy Enclave（Loopback 复用、GeoIP 预检、审计、Fail-Closed 与 Linux NetNS 原型）、Human Multi-Cursor 语义同步与安全加固 | `sahasra-net`, `sahasra-core`, `sahasra-swarm`, `sahasra-vault`, `sahasrad`, `apps/sahasra-desk` | **`v0.5.0`** |
| **Phase 7** | Months 4–9 | **Commercial & Ecosystem** | Pro 本地商业化授权、Team 自托管与审计、Cloud 托管集群探索、Camoufox 驱动、API/Desktop/MCP Hand 扩展与多平台公证 | 全部 Crates + 新增商业化/云端编排模块 | **`v1.0.0`+** |

---

### 1.4 团队规模与交付节奏对照

考虑到开发者具备 Rust + Tauri 实战经验（Apple Silicon 本地环境已就绪），不同投入模式下的真实节奏预测如下：

| 投入模式 | 人员构成 | Phase 1–3 (`v0.2.0-mvp`) | Phase 1–6 (`v0.5.0`) | 商用 GA (`v1.0.0`) | 建议范围管控策略 |
| :--- | :--- | :--- | :--- | :--- | :--- |
| **模式 A：Solo 全职高投入（本计划基线）** | 1 人（每周 45–55h） | **6 周** | **12–14 周** | 6–9 个月（需补齐 QA/签发/客服） | 严格守住「单平台 macOS 优先 + Linux CI 验证」，Phase 6 交付全平台 L1+L2 Proxy 与 Linux L3-Linux 原型，macOS Network Extension 延后至 Phase 7 |
| **模式 B：Solo 兼职推进** | 1 人（每周 15–20h） | **12–14 周** | **24–28 周** | 12+ 个月 | Phase 3 先用极简 React Grid（砍掉精美动效与复杂图表），Phase 5 先只接 1 个 Eco 引擎（优先 Obscura 或 Lightpanda 择优） |
| **模式 C：2–3 人核心小团队** | 1 Rust Runtime/Net + 1 Protocol/Swarm + 1 Tauri/UI | **4–5 周**（并行推进） | **8–10 周**（含完整测试覆盖） | **4–5 个月** | Week 3 起前端即可基于 Mock WS 流并行开发 Swarm Grid；Week 7 同步推进 Linux/Windows 打包与基准测试自动化 |

> [!WARNING]
> **不可妥协的架构红线（即使裁剪范围也不可跳过）**：
> 1. `BrowserDriver` trait 抽象边界（防止业务层耦合 CDP 或单一引擎）。
> 2. Enclave 权限分级（`autonomous` / `supervised` / `human_only`）与高敏 Enclave 默认禁止 `allow_multi_cursor`。
> 3. 所有性能指标均通过自动化基准脚本复现，不在 README 中写入未经实测的硬件承诺。

---

## 2. 分阶段详细工作分解结构（WBS）

> **Issue 编号规范**：`W<周次>-<序号>` 可直接映射为 GitHub Issues；`P0` 为阶段阻塞项，`P1` 为重要增强项。

### Phase 1：Runtime Core（Weeks 1–2）— 守护进程、单 Hand 生命周期与 Enclave 持久化

#### 目标与核心交付物
- 搭建规范的 Rust 2024 Cargo Workspace 骨架与统一错误处理/日志/配置体系。
- 实现 `sahasrad`（Runtime Supervisor / Control Plane），通过 Unix Domain Socket（UDS）与本地 Axum HTTP/WS 提供控制面 API。
- 定义 Engine Mode（`Eco` / `Full`）与 Interaction Mode（`Headless` / `Observe` / `Takeover`）二维正交状态机。
- 基于可插拔 `BrowserDriver` trait 交付首个生产级驱动（Chromium CDP），配合 SQLite WAL + CoW Profile 克隆实现独立 Enclave 会话与基础文本快照。

#### 涉及 Workspace Crates / App
- `sahasra-core`、`sahasra-proto`、`sahasra-runtime`、`sahasra-vault`、`sahasrad`、`sahasra-cli`

#### 细化工程任务清单（每周粒度）

| Issue ID | 周次 | 目标 Crate | 任务描述 | 优先级 |
| :--- | :--- | :--- | :--- | :--- |
| `W1-01` | Week 1 | Workspace / `sahasra-core` | 初始化 Cargo Workspace（Rust 2024）、共享依赖、统一错误枚举 `SahasraError`、结构化日志（`tracing`）与核心领域模型（`Enclave`、`Hand`、`EngineMode`、`InteractionMode`、`PolicyMode`） | P0 |
| `W1-02` | Week 1 | `sahasra-core` | 实现 `~/.sahasra/enclaves/<name>/enclave.toml` 与全局 `config.toml` 解析/校验（`serde` + `toml`），支持 `autonomous` / `supervised` / `human_only` 策略字段与默认安全值 | P0 |
| `W1-03` | Week 1 | `sahasra-vault` | 基于 `sqlx` + SQLite WAL 建立持久化状态库（Enclaves、Hands、Session 元数据、事件审计表），并接入 macOS Keychain / Linux Secret Service 凭据抽象 | P0 |
| `W1-04` | Week 1 | `sahasra-runtime` | 实现 Chromium 探测/启动管理器（支持系统 Chrome/Chromium 路径配置与可控启动参数）、`tokio::process` 生命周期监督、健康心跳与僵尸进程清理（Drop/Signal 处理） | P0 |
| `W1-05` | Week 1 | `sahasra-runtime` | 实现 Enclave Profile 目录隔离与 Copy-on-Write 快速克隆（macOS APFS `clonefile` / Linux `FICLONE` ioctl，不支持文件系统优雅回退为硬链接/目录拷贝） | P1 |
| `W2-01` | Week 2 | `sahasra-proto` | 设计并冻结 `BrowserDriver` 异步 trait（导航、点击、输入、等待、Cookie/Storage 读写、AXTree/DOM 提取、Screencast 预留接口）；实现首个 `ChromiumCdpDriver` | P0 |
| `W2-02` | Week 2 | `sahasra-proto` | 实现基础可交互元素提取与稳定短句柄分配（`@h1:e14` 格式），支持 `open` / `click` / `type` / `wait` / `snapshot` 原子动作 | P0 |
| `W2-03` | Week 2 | `sahasrad` | 实现 `sahasrad` 守护进程主循环：UDS 监听（`~/.sahasra/run/sahasrad.sock`）+ 可选本地 loopback Axum REST/WS 接口、PID 锁、优雅停机（SIGTERM/SIGINT）与重启恢复孤儿进程扫描 | P0 |
| `W2-04` | Week 2 | `sahasra-cli` | 实现 `sahasra start`、`sahasra stop`、`sahasra status`、`sahasra enclave create/list`、`sahasra hand create/list/kill`、`sahasra open`、`sahasra snapshot`、`sahasra act` 基础子命令与 `--json` 输出 | P0 |
| `W2-05` | Week 2 | 集成测试 | 编写端到端集成测试：启动 `sahasrad` → 创建两个 Enclave → 验证 Cookie 强隔离 → 重启 Daemon 后持久化 Profile 可重新挂载 | P0 |

#### 阶段验收标准（Exit Criteria / DoD）
1. `cargo workspace` 全量编译与 `cargo clippy --all-targets` 零警告通过。
2. 连续启动并销毁 20 次 Chromium Hand 无僵尸进程残留（`ps` 核验为 0）。
3. 两个不同 Enclave 访问同一本地测试站点并写入 Cookie/localStorage，互相完全不可见；同一 Enclave 重启 Hand 后登录态完整保留。
4. macOS APFS 上克隆 100MB 基准 Profile 目录耗时 < 50ms（CoW 验证通过）。

#### Phase 1 演示剧本（Week 2 Demo Script，约 2 分钟）
```bash
# 1. 启动 Runtime Supervisor
sahasra start
sahasra status

# 2. 创建两个严格隔离的 Enclave 与对应 Browser Hand
sahasra enclave create work --policy autonomous
sahasra enclave create personal --policy human_only
sahasra hand create --name h1 --enclave work --engine full

# 3. 导航、获取短句柄快照并执行点击/输入
sahasra open h1 https://example.com
sahasra snapshot h1 --interactive
sahasra act h1 click @h1:e1

# 4. 展示持久化与 clean shutdown
sahasra hand list --json
sahasra stop
```
- **预期结果**：CLI 毫秒级响应 UDS 请求，快照输出紧凑短句柄列表，停机后无残留 Chromium 子进程。

---

### Phase 2：Swarm & MCP（Weeks 3–4）— 并发集群、Token 压缩、内存预算与跨 Agent 协议

#### 目标与核心交付物
- 交付核心差异化引擎之一：**Swarm 并发散射-聚合调度器**（`sahasra swarm --concurrency 6 --task tasks.toml`）。
- 落地 **Token 压缩与增量差异引擎**（紧凑 AXTree、Delta Diff `--diff`、批量宏指令减少 LLM 往返）。
- 实现 **全局 RAM Budget Governor**（基于 `sysinfo` 与 OS 内存统计动态限流、排队与空闲回收）。
- 在 `sahasrad` 中内置标准 MCP Server（`rmcp`），让 Claude Code / Codex / OpenClaw 可同时作为客户端共享同一套本地浏览器集群，并交付 `ratatui` 终端监控面板 `sahasra top`。

#### 涉及 Workspace Crates / App
- `sahasra-proto`、`sahasra-runtime`、`sahasra-swarm`、`sahasrad`、`sahasra-cli`

#### 细化工程任务清单（每周粒度）

| Issue ID | 周次 | 目标 Crate | 任务描述 | 优先级 |
| :--- | :--- | :--- | :--- | :--- |
| `W3-01` | Week 3 | `sahasra-proto` | 升级快照引擎：过滤不可见/装饰性节点、生成紧凑结构化 AXTree、实现基于快照版本号的 **Delta Diff（`--diff`）**（仅返回增删改节点） | P0 |
| `W3-02` | Week 3 | `sahasra-proto` | 实现 **Batch Macro（批处理宏）** 执行协议：允许单次调用串行执行 `[fill, fill, click, wait_for]`，自动在报错处中断并返回局部差异，显著降低 Agent 轮次 | P0 |
| `W3-03` | Week 3 | `sahasra-swarm` | 设计 `~/.sahasra/swarms/<name>.toml` 任务清单格式；实现并发池与散射-聚合（Scatter-Gather）调度器，支持 `--concurrency N`、单任务超时、指数退避重试与 JSON/Markdown 结构化结果汇总 | P0 |
| `W3-04` | Week 3 | `sahasra-runtime` | 构建 **RAM Budget Governor**：周期采集系统总可用内存与每个 Hand 进程树 RSS（`sysinfo` + macOS/Linux OS 接口），支持配置全局内存硬上限（如 `max_memory_mb = 4096`），超限时自动将新 Hand 置入等待队列或回收最久空闲 Hand | P0 |
| `W3-05` | Week 3 | `sahasra-swarm` | 建立内部事件广播总线（Tokio `broadcast` channels）：统一发布 Hand 状态变更、动作执行事件、虚拟光标目标坐标、内存遥测与错误告警（供 TUI 与 Phase 3 GUI 复用） | P0 |
| `W4-01` | Week 4 | `sahasrad` | 基于 `rmcp` 实现 MCP Server（支持 stdio 桥接 `sahasra mcp` 与 Streamable HTTP/SSE 挂载），暴露工具集：`hand_create`、`hand_navigate`、`hand_snapshot`、`hand_act`、`hand_macro`、`swarm_run`、`hand_close` | P0 |
| `W4-02` | Week 4 | `sahasrad` / `sahasra-core` | 实现跨 Agent 并发锁与归属追踪（记录每个 Hand 的 `owner_agent` 如 `claude-code` / `codex` / `openclaw`），并强制过滤 `human_only` Enclave 使之对所有 MCP 工具不可见 | P0 |
| `W4-03` | Week 4 | `sahasra-cli` | 基于 `ratatui` 构建 `sahasra top` 实时终端仪表盘：展示所有活跃 Hand 状态、所属 Agent、当前 URL、RSS 内存条、全局 RAM 预算水位、实时动作流与快捷键杀死/暂停 Hand | P0 |
| `W4-04` | Week 4 | `sahasra-cli` | 完成 `sahasra swarm`、`sahasra mcp`、`sahasra logs` 命令及对 Claude Code / Codex MCP 配置生成辅助命令（`sahasra mcp print-config`） | P1 |
| `W4-05` | Week 4 | 验证与发布 | 跑通 Claude Code + Codex 同时连接 `sahasrad` 并发操作 6 个 Hands 的冒烟测试，打标签发布 **`v0.1.0-alpha`** | P0 |

#### 阶段验收标准（Exit Criteria / DoD）
1. `sahasra swarm --concurrency 6 --task tasks.toml` 稳定完成 12 个目标页面的并行抓取/结构化提取任务，成功率 ≥ 95%（排除目标站点网络故障），且 RAM 占用受 Governor 预算约束无 OOM。
2. 两个外部 MCP 客户端（例如本地 Claude Code 与模拟 Codex 客户端）同时通过 `sahasra mcp` 操控独立 Hand，互不串线；尝试通过 MCP 读取 `human_only` Enclave 返回明确的 `E_POLICY_DENIED`（或完全不可见）。
3. `sahasra top` 在 6–12 Hands 并发运行时保持 ≥ 10 FPS 刷新，CPU 占用 < 3%。
4. Delta Diff 在页面局部变化场景下输出体积显著小于全量快照（进入 Phase 5 完整基准前先跑通单元测试验证正确性）。

#### Phase 2 演示剧本（Week 4 Demo Script — `v0.1.0-alpha`，约 3 分钟）
```bash
# 终端 1：打开实时集群仪表盘
sahasra top

# 终端 2：一键并行启动 6 路 Hand 并发执行竞品调研任务
sahasra swarm --concurrency 6 --task examples/competitor-research.toml --output out/report.json

# 终端 3：在 Claude Code 中通过 MCP 同时唤起独立 Hand 并查看快照差异
# （演示 Claude Code 调用 hand_navigate -> hand_macro -> hand_snapshot(diff=true)）
```
- **预期结果**：`sahasra top` 实时展示 6 路 Swarm Hand + 1 路 Claude Code Hand 并发执行、内存水位受预算线管控、任务结束后自动释放空闲实例并输出汇总 JSON。

---

### Phase 3：Control Deck（Weeks 5–6）— Tauri Swarm Grid、实时多光标与零重启人工接管

#### 目标与核心交付物
- 交付最具视觉辨识度与传播力的桌面控制中心：**`apps/sahasra-desk`**（Tauri v2 + React + TypeScript 菜单栏常驻外壳 + Swarm Grid 多宫格视图）。
- 实现 **The Eye 轻量化实时遥测与视觉流**（基于 CDP Screencast 按需拉流、自适应降帧/分辨率）。
- 实现 **Agent Multi-Cursor 可视化并发**：在每个 Hand 画面上叠加带 Agent 身份徽章的虚拟光标、点击涟漪、正在执行的动作标签。
- 落地 **同引擎 Zero-restart Takeover（零重启人工接管）** 与 `supervised` 策略自动拦截（遇到支付/登录/CAPTCHA/命中 `pause_on_urls` 自动暂停，通知人类接管，完成后 `resume` 无缝交还 Agent）。

#### 涉及 Workspace Crates / App
- `sahasra-core`、`sahasra-proto`、`sahasra-swarm`、`sahasrad`、`sahasra-cli`、`apps/sahasra-desk`

#### 细化工程任务清单（每周粒度）

| Issue ID | 周次 | 目标 Crate / App | 任务描述 | 优先级 |
| :--- | :--- | :--- | :--- | :--- |
| `W5-01` | Week 5 | `apps/sahasra-desk` | 初始化 Tauri v2 + React + Vite + Tailwind 工程：系统托盘/菜单栏图标（实时显示活跃 Hand 数、RAM 水位、待审批红点）、主窗口与 `sahasrad` WS 客户端自动重连 | P0 |
| `W5-02` | Week 5 | `sahasra-proto` / `sahasrad` | 在 `ChromiumCdpDriver` 中实现按需 **CDP Screencast**（`Page.startScreencast` / `screencastFrameAck`），支持分档码率与帧率（缩略宫格模式 2–5 FPS 低分辨率 vs 焦点接管模式 20–30 FPS 高清） | P0 |
| `W5-03` | Week 5 | `sahasra-proto` / `sahasrad` | 实现 `Takeover` 交互输入反向注入（CDP `Input.dispatchMouseEvent` / `Input.dispatchKeyEvent` / 滚轮 / 粘贴），并维护 `Headless ↔ Observe ↔ Takeover` 状态切换锁（接管期间挂起 Agent 写入动作） | P0 |
| `W5-04` | Week 5 | `apps/sahasra-desk` | 实现 **Swarm Grid 多宫格视图**（支持 2×2、3×2、4×3 布局）：Canvas/ImageBitmap 渲染帧流、Hand 状态灯、当前 URL、内存占用与一键放大进入 Focus 模式 | P0 |
| `W5-05` | Week 5 | `sahasra-core` / `sahasra-swarm` | 实现 `supervised` 权限策略拦截引擎：匹配 `pause_on_urls`（如 `*/checkout*`、`*/login*`）或高危动作（`submit` / `delete` / 检测到验证码节点）时，自动将 Hand 切入 `PendingTakeover` 状态并推送桌面通知 | P0 |
| `W6-01` | Week 6 | `apps/sahasra-desk` | 实现 **Agent Multi-Cursor 覆盖层**：根据 The Eye 事件流平滑插值渲染每个 Hand 内的虚拟光标、Agent 标签（Claude / Codex / Swarm）、目标元素高亮框与右侧实时 Action Timeline | P0 |
| `W6-02` | Week 6 | `apps/sahasra-desk` / `sahasra-cli` | 贯通 **Zero-restart Takeover 全链路**：支持在 GUI 点击「Take Over」或在终端运行 `sahasra takeover hand-03` 立即弹出/聚焦该 Hand 画面接管操作，完成后点击「Hand Back」或运行 `sahasra resume hand-03` 恢复 Agent 执行并自动刷新快照上下文 | P0 |
| `W6-03` | Week 6 | `apps/sahasra-desk` | 实现全局急停（Kill Switch / Pause All）、Enclave 策略快速切换面板与基础异常重连提示 | P1 |
| `W6-04` | Week 6 | 全仓 | 端到端 UX 打磨、录制 60 秒 Swarm Grid 演示视频、撰写公开 README 与 Quickstart 文档，发布 **`v0.2.0-mvp`** | P0 |

#### 阶段验收标准（Exit Criteria / DoD）
1. Swarm Grid 同时显示 6 路活跃 Hand 的实时缩略流与 Agent 虚拟光标，macOS Apple Silicon 上 UI 保持流畅，前端渲染无内存泄漏（持续观察 30 分钟内存曲线平稳）。
2. 执行 `sahasra takeover hand-03`（或 GUI 点击）在 **同进程零重启** 下进入可交互接管状态；人类在画面中完成登录/点击/表单填写后点击 `resume`，Agent 立即在最新 DOM 状态上继续执行，无需重新打开页面或重登。
3. `supervised` 模式在命中预设 `pause_on_urls` 时 100% 拦截后续 Agent 动作，系统托盘与桌面通知即时提醒，人工批准/接管后方可放行。

#### Phase 3 演示剧本（Week 6 Demo Script — `v0.2.0-mvp` 核心传播演示，约 60–90 秒）
1. 启动 `sahasra-desk`，展示干净的 3×2 **Swarm Grid**，菜单栏实时显示 RAM 预算表。
2. 终端执行 `sahasra swarm --concurrency 6 --task demo-launch.toml`（同时混入一个 Claude Code MCP 任务）。
3. 画面中 6 个窗口同时点亮，不同颜色的 **Agent Multi-Cursor** 在页面间高速移动、点击、填表。
4. `hand-03` 导航到需人工确认的登录/敏感提交页，命中 `supervised` 策略自动变黄高亮并弹出系统通知。
5. 开发者运行 `sahasra takeover hand-03`（或直接双击 `hand-03` 卡片），**零重启**直接用键盘鼠标完成人工确认，点击「Hand Back」（`sahasra resume hand-03`）。
6. Agent 无缝接手后续流程直至全部 6 路任务变绿完成。

---

### Phase 4：Orchestration & Unified CLI Hand（Weeks 7–8）— DAG 编排与浏览器+CLI 统一执行

#### 目标与核心交付物
- 兑现评分第一的差异化能力（95/100）：**浏览器 + CLI 统一执行环境（CLI Hand）**，让终端脚本、Playwright/curl/Python 工具与浏览器 Hand 共享同一 Enclave 的上下文、凭据引用与后续网络策略。
- 基于 `petgraph` 构建 **声明式 DAG 工作流编排引擎（`/orchestrate`）**，支持串行、并行扇出、条件分支、混合 Browser Step + CLI Step。
- 落地 **任务检查点（Checkpointing）与人工审批门禁（Approval Gate）**，长链路任务中断后可从失败节点续跑。

#### 涉及 Workspace Crates / App
- `sahasra-core`、`sahasra-runtime`、`sahasra-swarm`、`sahasra-vault`、`sahasrad`、`sahasra-cli`、`apps/sahasra-desk`

#### 细化工程任务清单（每周粒度）

| Issue ID | 周次 | 目标 Crate / App | 任务描述 | 优先级 |
| :--- | :--- | :--- | :--- | :--- |
| `W7-01` | Week 7 | `sahasra-core` | 定义 DAG Workflow TOML Schema（`nodes`、`depends_on`、`kind = browser|cli|approval`、`inputs`/`outputs` 变量插值、`retry`、`timeout`）与静态循环依赖检测 | P0 |
| `W7-02` | Week 7 | `sahasra-swarm` | 基于 `petgraph` 实现有向无环图调度器：拓扑排序、动态就绪队列执行、上游产物传递（JSON/文件路径）与并行度配额共享（与 RAM Governor 联动） | P0 |
| `W7-03` | Week 7 | `sahasra-runtime` | 实现 **CLI Hand 执行器**：在受控子进程中运行任意终端命令，自动注入 Enclave 元数据环境变量、工作目录隔离、stdout/stderr 实时流式采集与超时/信号终止 | P0 |
| `W7-04` | Week 7 | `sahasra-cli` | 实现 `sahasra exec --enclave <name> -- <cmd>` 与 `eval "$(sahasra env <name>)"`（为 Phase 6 代理环境变量与当前 Enclave 上下文打通统一接口） | P0 |
| `W8-01` | Week 8 | `sahasra-vault` / `sahasra-swarm` | 实现 DAG **节点级 Checkpointing**：每完成一个节点即原子持久化输出与状态至 SQLite，支持 `sahasra orchestrate resume <run-id>` 从断点恢复 | P0 |
| `W8-02` | Week 8 | `sahasra-swarm` / `apps/sahasra-desk` | 实现 **Approval Gate（人工审批节点）**：DAG 执行到高危节点时自动挂起，在 `sahasra-desk` 与 CLI 展示上游产出 Diff/截图预览，审批通过或修改参数后继续推进 | P0 |
| `W8-03` | Week 8 | `apps/sahasra-desk` | 在 Control Deck 中新增 **Workflow DAG 拓扑视图** 与 **CLI Hand 实时日志终端面板**，可与 Browser Hand 画面同屏观测 | P1 |
| `W8-04` | Week 8 | `sahasrad` / 验证 | 通过 MCP 暴露 `orchestrate_run` / `orchestrate_status` / `cli_exec` 工具，跑通混合 Browser + CLI 端到端流水线，发布 **`v0.3.0-beta`** | P0 |

#### 阶段验收标准（Exit Criteria / DoD）
1. 一个包含「3 个并行 Browser Hand 采集 → 1 个 CLI Hand（Python/Bun 数据清洗）→ 1 个 Approval Gate → 1 个 Browser Hand 自动提交」的 6 节点 DAG 完整运行通过。
2. 人工在节点 4 强制终止 `sahasrad` 后重启执行 `resume`，前 3 个已完成节点直接命中检查点跳过，仅重跑节点 4 及之后步骤。
3. `eval "$(sahasra env work)"` 与 `sahasra exec --enclave work -- env` 正确注入 Enclave ID、隔离数据路径与统一运行时句柄，且对 `human_only` Enclave 拒绝非授权 Agent CLI 执行。

#### Phase 4 演示剧本（Week 8 Demo Script — `v0.3.0-beta`，约 3 分钟）
```bash
# 1. 启动一个混合 Browser + CLI 的发布巡检 DAG
sahasra orchestrate run workflows/release-audit.toml
# DAG 拓扑：
#   [Browser x3: 检查文档/状态页/工单] -> [CLI: 运行 bun 聚合生成报告] -> [Approval Gate: 人工预览] -> [Browser: 回填结果]

# 2. 在 CLI 中展示终端共享同一 Enclave 上下文
sahasra exec --enclave work -- curl -s https://httpbin.org/get | head -n 10

# 3. 模拟中断并演示 Checkpoint 断点续跑
sahasra orchestrate resume <run-id>
```
- **预期结果**：Control Deck 实时点亮 DAG 节点状态，CLI Hand 输出流与 Browser Hand 画面同屏可见，人工点击 Approve 后自动完成最终步骤。

---

### Phase 5：Multi-Engine Eco Matrix & Benchmarks（Weeks 9–10）— 轻量引擎矩阵、迁移、休眠与实测基准

#### 目标与核心交付物
- 兑现可插拔 `BrowserDriver` 架构红利：在不绑定单一引擎的前提下，测试并接入 **Eco Engine 矩阵**（优先 Rust 原生的 **Obscura** 与 **Moli**，以进程外独立二进制隔离方式兼容 **Lightpanda**，保留 **Chromium** 为 Full Engine 基准）。
- 实现 **Engine Migration（跨引擎尽力状态迁移）** 并诚实标明保真度边界，避免夸大宣传。
- 实现 **Session Resume（空闲休眠与检查点唤醒）**，与 RAM Budget Governor 联动自动释放物理内存。
- 建成自动化基准测试套件并公开发布首份《Sahasra v0.4 实测性能基准报告》。

#### 涉及 Workspace Crates / App
- `sahasra-proto`、`sahasra-runtime`、`sahasra-vault`、`sahasrad`、`sahasra-cli`

#### 细化工程任务清单（每周粒度）

| Issue ID | 周次 | 目标 Crate | 任务描述 | 优先级 |
| :--- | :--- | :--- | :--- | :--- |
| `W9-01` | Week 9 | `sahasra-proto` / `sahasra-runtime` | 开展 Obscura (Rust)、Moli (Rust)、Lightpanda (Zig) 本地可用性与协议兼容调研，编写引擎能力矩阵声明结构体（`DriverCapabilities`: JS/SPA 支持、Screencast 支持、IndexedDB 支持、许可证类型） | P0 |
| `W9-02` | Week 9 | `sahasra-proto` | 实现首个优先 Rust Eco 引擎驱动（基于实测优先接入 `ObscuraDriver` 或 `MoliDriver`），对接统一 `BrowserDriver` trait 与快照管道 | P0 |
| `W9-03` | Week 9 | `sahasra-proto` / `sahasra-runtime` | 以**严格进程外隔离方式（BYOB: Bring Your Own Binary，仅通过外部 CDP WebSocket 通信，零静态/动态链接、仓库不打包二进制）**实现 `LightpandaExternalDriver`，彻底规避 AGPL-3.0-only 许可传染 | P0 |
| `W9-04` | Week 9 | `sahasra-runtime` | 实现引擎自动路由与回退策略（`--engine auto|eco|full`）：只读抓取/文档检索优先分配 Eco Engine；遇到渲染失败、需要 Takeover 画面或复杂登录态时自动触发向 Chromium Full Engine 升级 | P0 |
| `W10-01` | Week 10 | `sahasra-vault` / `sahasra-runtime` | 实现 **Engine Migration（跨引擎迁移）**：序列化当前 URL、Cookies、localStorage、可导出表单快照并在目标引擎重建上下文；同步产出 `MigrationReport` 明确提示未迁移项（JS 内存堆 / IndexedDB / ServiceWorker / 瞬态 sessionStorage） | P0 |
| `W10-02` | Week 10 | `sahasra-runtime` / `sahasra-vault` | 实现 **Session Resume（休眠与唤醒）**：Hand 空闲超过 `idle_hibernate_secs` 或触发 RAM 压力时，持久化加密会话检查点到 `sahasra-vault` 并彻底终止子进程（目标残留 RSS 趋近于 0）；再次访问时按检查点自动冷启恢复 | P0 |
| `W10-03` | Week 10 | 基准套件 | 构建可复现基准测试工具（覆盖第 4 章全部 7 项测试的前 6 项：冷启动、6/12/24 并发 RAM、休眠恢复、10 类页面 Token 压缩、Screencast 延迟、Engine Migration 矩阵） | P0 |
| `W10-04` | Week 10 | 文档与发布 | 在固定硬件上跑完 3 轮全量基准测试，生成实测数据报告并更新文档口径，发布 **`v0.4.0-rc`** | P0 |

#### 阶段验收标准（Exit Criteria / DoD）
1. 至少成功运行 **2 类引擎**（Chromium Full + 至少 1 个 Eco 轻量引擎，理想为 Obscura/Moli + 可选外部 Lightpanda），同一套 MCP / CLI 脚本无需改动即可通过 `--engine` 切换。
2. 触发休眠的 Hand 子进程完全退出（`ps` 不可见），调用 `sahasra resume` 后在规定门禁时间内恢复 URL 与登录 Cookie。
3. 跨引擎迁移测试在 4 类典型页面上输出客观保真度矩阵，未出现静默丢状态（必须明确返回 `warnings`）。
4. 仓库依赖树经 `cargo deny` / 许可证扫描，确认零 AGPL 代码进入 Sahasra 编译产物。

#### Phase 5 演示剧本（Week 10 Demo Script — `v0.4.0-rc`，约 3 分钟）
```bash
# 1. 启动 12 路混合引擎 Swarm（10 路 Eco 采集 + 2 路 Full 交互），通过 sahasra top 对比单实例 RAM
sahasra swarm --concurrency 12 --engine auto --task examples/eco-mixed-crawl.toml

# 2. 展示自动休眠与唤醒（观察进程退出后 RSS 归零 -> 按需恢复）
sahasra hand hibernate h-eco-01
sahasra top --once
sahasra resume h-eco-01

# 3. 展示 Eco -> Full 跨引擎升级与 MigrationReport
sahasra hand migrate h-eco-02 --to full --verbose

# 4. 一键复现部分基准报告
sahasra bench --suite startup,token --output bench/v0.4-report.md
```
- **预期结果**：直观对比 Eco vs Full 的真实启动时间与内存差异；休眠进程退出无残留；迁移时清晰打印已迁移状态与不支持迁移项警告。

---

### Phase 6：Proxy Enclave & Semantic Multi-Cursor Sync（Weeks 11–12+）— 网络策略隔离、语义同步与安全加固

#### 目标与核心交付物
- 诚实落地 **分层 Proxy Enclave 架构（`sahasra-net`）**，明确区分 L1 / L2 / L3 网络能力等级（与 `02` / `03` 文档保持一致），定位为**工作空间网络策略、流量审计、防意外直连与浏览器/终端统一代理配置**（不承诺“防封号/规避风控”）：
  - **L1（应用层 Loopback 代理复用 + 统一环境注入，全平台零特权默认）**：本地 Loopback 代理复用器（HTTP/HTTPS CONNECT + SOCKS5 上游）、上游断流应用层 **Fail-Closed** 阻断、统一注入 Browser Hand 与 CLI Hand（`sahasra exec` / `env`）。
  - **L2（协议防泄漏、Pre-flight 审计与 Auth-Safe 缓存，全平台默认叠加）**：远程 DNS 解析（SOCKS5h / HTTP CONNECT）、WebRTC 非代理 UDP 策略限制、启动前代理预检（GeoIP / ASN / 出口 IP 一致性校验）、请求级域名审计日志、受控公共静态资产缓存（仅非严格隔离 Enclave 共享 `Cache-Control: public, immutable`，`strict_isolation = true` 绕过）。
  - **L3（OS 级内核/容器强隔离 Fail-Closed，边界显式化）**：Linux 下交付 **L3-Linux（Network Namespace + `nftables`）防直连原型**；macOS 下提供 **L3-Container（轻量容器 `--network=none` + UDS 桥）** 可选路径，并交付 macOS Network Extension 可行性验证报告与权限/签名约束文档，不在未获苹果 Entitlement 前虚假宣称本机 100% 内核阻断。
- 落地 **Human Multi-Cursor 语义级多窗口同步（`/sync`）**：人类在主窗口操作时，以语义定位器（AX Role/Label/Name 优先，CSS/坐标兜底）同步至多个目标 Enclave 窗口，支持 `--jitter` 时序抖动与 `{{email}}` / `{{totp}}` 等每 Enclave 独立凭据模板变量；高敏 Enclave 默认强制 `allow_multi_cursor = false`。
- 完成全链条安全加固、macOS + Linux 跨平台兼容性测试并发布 **`v0.5.0`**。

#### 涉及 Workspace Crates / App
- `sahasra-net`、`sahasra-core`、`sahasra-swarm`、`sahasra-vault`、`sahasrad`、`sahasra-cli`、`apps/sahasra-desk`

#### 细化工程任务清单（每周粒度）

| Issue ID | 周次 | 目标 Crate / App | 任务描述 | 优先级 |
| :--- | :--- | :--- | :--- | :--- |
| `W11-01` | Week 11 | `sahasra-net` | 实现按 Enclave 绑定的 **Loopback Proxy Multiplexer**（HTTP CONNECT / SOCKS5 上游转发、连接池隔离、域名白/黑名单策略引擎与 SQLite/JSONL 流量审计日志） | P0 |
| `W11-02` | Week 11 | `sahasra-net` | 实现 **代理预检与 Fail-Closed 保护**：启动 Hand 前验证上游出口 IP、GeoIP 区域与 ASN；上游代理断连或健康检查失败时立即阻断后续流量并返回明确错误，绝不静默回退到本机直连 | P0 |
| `W11-03` | Week 11 | `sahasra-net` | 实现受控公共资产缓存（仅当 `strict_isolation = false` 且响应头严格满足 `Cache-Control: public, immutable` 时启用共享磁盘缓存，禁用 Cookie/Auth 头缓存）；将代理端点自动注入 Browser Hand 启动参数与 `sahasra exec`/`env` | P0 |
| `W11-04` | Week 11 | `sahasra-net` | 实现 **Linux L3-Linux OS 强制隔离原型**（基于 Linux Network Namespace + veth + `nftables` 规则仅放行 Enclave Loopback Proxy 出口），并输出 macOS Network Extension 技术评估与 L3-Container 替代说明文档 | P1 |
| `W12-01` | Week 12 | `sahasra-swarm` / `sahasra-proto` | 实现 **Human Multi-Cursor 语义同步引擎（`/sync`）**：捕获主控窗口操作语义特征（Role + Accessible Name + 相对上下文），通过广播总线在从属 Hand 中动态重新解析目标元素并执行；支持 `--jitter <min-ms..max-ms>` | P0 |
| `W12-02` | Week 12 | `sahasra-vault` / `sahasra-swarm` | 实现模板变量安全注入（`{{email}}`、`{{username}}`、`{{totp}}` 等按目标 Enclave 从 Vault/Keychain 独立解析，明文不落盘日志）；强制执行 `allow_multi_cursor = false` 默认保护与同步白名单二次确认 | P0 |
| `W12-03` | Week 12 | `apps/sahasra-desk` | 在 Control Deck 中新增 **网络审计面板**（出口 IP、域名放行/阻断日志、代理健康灯、Enclave 隔离等级标识 `L1 / L2 / L3`）与 **Sync Group 管理界面** | P0 |
| `W12-04` | Week 12+ | 全仓安全与测试 | 运行全量 Proxy Enclave 泄漏测试套件（DNS / WebRTC / Fail-Closed）、安全审计（Prompt Injection 跨 Enclave 边界检查、UDS 权限 `0600`）、macOS arm64 + Linux 回归测试，发布 **`v0.5.0`** | P0 |

#### 阶段验收标准（Exit Criteria / DoD）
1. L1 + L2 模式下，Browser Hand 与 `sahasra exec` 均通过对应 Enclave 绑定的 Loopback 代理出网；人为切断上游代理 1 秒内所有新请求返回 Fail-Closed 阻断，审计日志准确记录阻断事件。
2. Linux L3-Linux 原型环境下，子进程即便强制忽略 `HTTP_PROXY` 环境变量发起直连 `curl --noproxy '*'` 仍被 `nftables` 拦截（0 字节泄漏至默认路由）。
3. Human Multi-Cursor 同步在 4 个不同视口尺寸的目标窗口中正确完成语义表单填写与独立 `{{email}}`/`{{totp}}` 注入；尝试将 `allow_multi_cursor = false` 的高敏 Enclave 加入同步组被系统硬拒绝。
4. UDS Socket 文件权限严格为 `0600`，Vault 密钥全部存储于 OS Keychain 而非明文配置文件。

#### Phase 6 演示剧本（Week 12+ Demo Script — `v0.5.0`，约 3 分钟）
```bash
# 1. 演示 Enclave 网络策略预检 + Browser/CLI 统一代理 + 断流 Fail-Closed
sahasra enclave inspect corp-eu --net-check
sahasra exec --enclave corp-eu -- curl -s https://api.ipify.org
# （人为关闭测试上游代理后再次请求 -> 展示即时 Fail-Closed 阻断与 Desk 审计面板告警）

# 2. 演示 Human Multi-Cursor 语义同步（不同分辨率窗口 + 独立模板变量）
sahasra sync start --leader hand-01 --followers hand-02,hand-03,hand-04 --jitter 120ms..450ms
# （在主窗口输入 "{{email}}" 与 "{{totp}}"，观察 4 个窗口各自安全填入独立凭据）
```
- **预期结果**：网络面板清晰标明隔离层级与实时流量审计；上游断连零直连泄漏；多窗口在不同分辨率下依靠语义定位同步完成操作且高敏 Enclave 受保护。

---

### Phase 7：Post-MVP Commercial, Ecosystem & Platform Scaling（Months 4–9）

Phase 1–6 完成本地原型与开源社区验证后，Phase 7 按市场反馈分阶段推进商用化与平台扩展：

| 轨道 | 目标周期 | 核心交付内容 | 前置验证条件 |
| :--- | :--- | :--- | :--- |
| **Track A：跨平台与分发成熟化** | Months 4–5 | macOS Developer ID 签名与公证、Homebrew Formula / Cask、Windows 11（Named Pipe + Tauri MSI）适配、Linux AppImage/deb/rpm、macOS Network Extension 正式评估与申请 | GitHub 社区确认高频操作系统分布 |
| **Track B：Pro 商用版与高级引擎** | Months 4–6 | 离线加密 License 验证、无限并发 Swarm（无软限制）、高级 DAG 模板库、可观测性回放录制（Action Video/Trace Export）、可选 **Camoufox** 引擎驱动集成 | 首批 100 名种子用户调研验证 Pro 付费点 |
| **Track C：多模态 Hand 生态扩展** | Months 5–7 | 从 Browser + CLI Hand 扩展至 **API Hand**（原生 HTTP/GraphQL 受控执行）、**Desktop Hand**（结合 OS Accessibility API）、**MCP Hand**（将任意外部 MCP Server 纳入 Enclave 策略与 DAG 编排） | 社区提交真实的跨工具编排需求场景 |
| **Track D：Team 自托管与 Cloud 托管** | Months 7–9 | Team 控制平面（共享 Enclave 模板、团队 RBAC、集中审计日志导出 SIEM、SSO）；Cloud 按量计费集群（将本地 `sahasrad` 协议平滑代理至远端弹性容器/微虚机池，对标 Browserbase 但保持本地开发体验一致） | 至少 3–5 家设计伙伴（Design Partners）明确付费意向 |

---

## 3. 关键里程碑与发布节奏（Release Plan）

### 3.1 发布管道与质量门禁流

```mermaid
flowchart LR
    DEV["Feature & Crate Implementation"]
    CI["CI Gate: cargo test + clippy + cargo deny"]
    BENCH["Benchmark & Leak Verification Gate"]
    DOGFOOD["48h Dogfooding (Claude Code + Codex)"]
    REL["Tagged Release + Honest Known-Limits Note"]

    DEV --> CI
    CI --> BENCH
    BENCH --> DOGFOOD
    DOGFOOD --> REL
```

### 3.2 五大核心版本发布计划

| 版本 | 目标时点 | 定位与受众 | 核心交付闭环 | 强制发布门禁（Release Blockers） | 明确排除项（诚实声明） |
| :--- | :--- | :--- | :--- | :--- | :--- |
| **`v0.1.0-alpha`** | **Week 4** | 内部自用 / 核心开发者（仅 CLI + Daemon） | `sahasrad` + Chromium Hand + `sahasra swarm` 并发 + RAM Governor + `rmcp` MCP Server + `sahasra top` | 20 次启停零僵尸进程；Claude Code + Codex 双客户端并发无串线；`human_only` 对 MCP 不可见 | 无 GUI 桌面端、仅 Chromium、无 Proxy Enclave |
| **`v0.2.0-mvp`** | **Week 6** | **首个公开里程碑**（GitHub Open Source / 首批内测 / Product Hunt 预热） | `apps/sahasra-desk` Swarm Grid + Agent Multi-Cursor + **Zero-restart Takeover** + `supervised` 自动拦截通知 | 6 路并发实时流稳定 30 分钟无泄漏；Takeover 零重启切换与交还 100% 成功；60 秒演示视频可一镜复现 | 仅 macOS arm64 预编译包（Linux 源码构建）；无 DAG、无多引擎、无代理隔离 |
| **`v0.3.0-beta`** | **Week 8** | 早期重度自动化用户（Vibe Coding / QA / 研究员） | `petgraph` DAG 混合编排 + **CLI Hand**（`sahasra exec` / `env`）+ Checkpoint 断点续跑 + Approval Gate | 6 节点混合 DAG 全链路通过；强杀重启后 Checkpoint 续跑准确跳过已完成节点 | 多引擎与网络策略隔离尚未启用 |
| **`v0.4.0-rc`** | **Week 10** | 性能敏感与大规模并发用户 | Eco 多引擎矩阵（Obscura / Moli / 外部 Lightpanda）+ Engine Migration + Session Resume 休眠回收 + **首份公开基准报告** | 基准门禁 `BG-01` 至 `BG-06` 全部跑出实测数据；`cargo deny` 确认零 AGPL 代码合入；休眠后子进程 RSS 为 0 | 明确公布各 Eco 引擎网页兼容边界与跨引擎迁移限制 |
| **`v0.5.0`** | **Week 12+** | 完整本地运行时（准备进入商业化与 1.0 稳定期） | 分层 Proxy Enclave（L1+L2 全平台 + Linux L3-Linux 原型）+ 流量审计 + Fail-Closed + **Human Multi-Cursor 语义同步** | 泄漏检测 `BG-07` 通过（L1+L2 Fail-Closed 与 Linux L3 零逃逸）；高敏 Enclave 默认禁止同步；UDS 权限与 Keychain 安全检查通过 | macOS 原生内核级 Network Extension 与 Windows 安装包延后至 Phase 7 |

### 3.3 发布工程规范（Release Hygiene）
- **SemVer + 透明标签**：`0.x` 阶段每次发布在 Release Notes 顶部固定附带《本版本实测指标》与《已知边界与不支持项》，建立技术社区信任。
- **单命令复现**：每个版本均附带 `examples/` 下的可运行 TOML 任务与演示脚本，保证用户下载后 5 分钟内可复现对应阶段 Demo。
- **兼容性契约**：`enclave.toml` 与 `workflow.toml` 从 `v0.2.0-mvp` 起引入 `schema_version = 1`，避免早期用户升级破坏配置。

---

## 4. 实测基准与质量门禁（Benchmark & Verification Gates）

### 4.1 基准测试原则与标准化环境

> [!CAUTION]
> **铁律：所有历史构想数字均降级为「待验证假设」，严禁在实测通过前作为对外承诺。**
> 竞品分析阶段已明确指出：“Lightpanda 100ms 启动”、“固定 30MB RAM”、“Token 减少 80%–90%”、“休眠 0MB” 等数据高度依赖站点复杂度、V8/Zig 堆行为与操作系统统计口径（RSS vs Private Dirty vs Compressed Memory）。Sahasra 的所有对外宣称必须来自本节定义的可复现基准套件输出结果。

- **标准基准硬件（Reference Machines）**：
  - **Bench-Mac**：Apple Silicon Mac（macOS 27.0.1 `arm64`，16GB+ Unified Memory，APFS），记录空闲背景负载。
  - **Bench-Linux**：独立 Linux x86_64/arm64 宿主机（Ubuntu 24.04 LTS，内核 ≥ 6.8，支持 `FICLONE` 与 `nftables`）。
- **测试纪律**：
  - 每次基准测试均包含 **预热（Warmup）1 轮 + 正式采样 5 轮**，统一输出 `P50`、`P95`、`P99` 与标准差。
  - 所有页面基准优先针对本地静态/回放镜像服务器（确定性消除公网抖动）+ 一组真实公网参考站点双轨运行。
  - 基准原始 JSON 与生成脚本随仓库版本归档至 `benchmarks/results/<version>/`。

---

### 4.2 七大基准测试计划与验收门禁

#### BG-01：引擎冷启动延迟基准（Cold Start Latency）
- **对比矩阵**：`Chromium (Full)` vs `Obscura (Rust)` vs `Moli (Rust)` vs `Lightpanda (Zig, External Binary)`
- **测量指标**：
  1. `T_cdp_ready`：从 `spawn` 子进程到 CDP/Driver 控制端口首次握手成功的耗时（ms）。
  2. `T_first_snapshot`：冷启动后导航至本地基准静态页与 SPA 页并产出首个可用短句柄快照的总耗时（ms）。
- **复现方法**：清空 OS 页缓存影响（或明确区分冷盘启动与热二进制缓存启动），串行执行 20 次取 P50/P95。
- **质量门禁**：
  - `Chromium (Full)`：`T_cdp_ready` P95 ≤ 1,500 ms。
  - 至少 1 款接入的 `Eco Engine`：`T_cdp_ready` P50 显著优于 Chromium（目标加速比 ≥ 3×，实测数据直接公示，不硬套“100ms”神话）。
  - 绑定里程碑：`v0.4.0-rc`。

#### BG-02：并发 Hand 内存占用与 RAM Governor 压测
- **测试阶梯**：`6 Hands` / `12 Hands` / `24 Hands` 并发（分别测「纯 Full Chromium」与「Eco/Full 混合策略」）。
- **测量指标**：
  1. `Peak_RSS_MB` 与 `Steady_RSS_MB`（聚合进程树全量物理内存，含浏览器主进程 + Renderer/GPU/Network 子进程，避免只算主进程造成虚低）。
  2. 单 Hand 边际内存增量（ΔMB / Hand）。
  3. **RAM Governor 干预测试**：人为设定紧缩预算（如 `max_memory_mb = 2048`）并同时提交 24 个任务，观测并发排队是否生效、峰值是否严格收敛于预算阈值 + 15% 容差内、全程零 OOM Kill。
- **质量门禁**：
  - `v0.2.0-mvp`（6 路 Chromium）：全程无 OOM，RAM Governor 在触发阈值 5 秒内阻止新进程派生或触发空闲回收。
  - `v0.4.0-rc`（12/24 路混合）：Eco 引擎单 Hand 稳态边际内存显著低于 Chromium（目标 ≤ Chromium 的 35%，具体数值如实发布）。
  - 绑定里程碑：`v0.1.0-alpha`（基础）、`v0.4.0-rc`（全量）。

#### BG-03：休眠与恢复保真度测试（Session Resume）
- **测试场景**：创建 6 个已完成登录并处于多步表单中间态的 Hand → 触发休眠（`sahasra hand hibernate` 或空闲超时自动休眠）→ 静置 10 秒 → 执行 `sahasra resume`。
- **测量指标**：
  1. 休眠态子进程数与进程树残留 RSS（核验是否达到 **0 MB 子进程占用**，仅记录 `sahasrad` 内存元数据增量 KB 级）。
  2. `T_resume`：从收到 `resume` 指令到页面可交互快照就绪耗时（P50/P95）。
  3. 状态保真度得分：URL 一致性、HttpOnly/常规 Cookie 恢复率、localStorage 键值恢复率、已填写但未提交表单草稿恢复率。
- **质量门禁**：
  - 休眠后对应浏览器子进程残留为 **0**，Vault 检查点单 Hand 磁盘占用合理（记录实测值）。
  - Cookie 与 URL 恢复率 **100%**，localStorage 恢复率 **100%**；`T_resume` P95 ≤ 2,500 ms（Full Engine）/ ≤ 800 ms（Eco Engine）。
  - 绑定里程碑：`v0.4.0-rc`。

#### BG-04：Token 压缩率与信息无损基准（10 类真实页面）
- **基准语料集（10 类代表性页面，含离线快照固定版本以防网页改版）**：
  1. 技术文档长页（如 MDN / Rust Docs）
  2. 代码托管 PR/Issue 列表（如 GitHub）
  3. 新闻资讯与多栏门户首页
  4. 电商商品详情页（含 SKU 选择器与评价区）
  5. 重度 SPA 数据仪表盘（多图表与筛选栏）
  6. 企业 SaaS CRM / 复杂多列数据表格
  7. 登录与多步 OAuth / 注册表单页
  8. 搜索引擎结果页（SERP）
  9. 社区论坛与嵌套评论流（如 Hacker News / Discourse）
  10. 无限滚动社交媒体信息流
- **对比 4 种表示方式**：
  - `Baseline A`：原始压缩前 HTML
  - `Baseline B`：浏览器完整未裁剪 AXTree JSON
  - `Sahasra C`：Sahasra Compact Snapshot（短句柄 `@hN:eM`）
  - `Sahasra D`：执行一次交互（如点击展开菜单/输入筛选）后的 Delta Diff（`--diff`）
- **测量指标**：使用统一开源 Tokenizer（`tiktoken` `o200k_base`）计算 Token 数、相对 Baseline A/B 的缩减百分比，以及 **任务完成召回率**（用固定测试集检验 Agent 仅看 Compact Snapshot 是否能准确找到目标交互元素，避免“过度压缩导致元素丢失”）。
- **质量门禁**：
  - 10 类页面平均相对完整 AXTree 缩减率 ≥ 60%，相对原始 HTML 缩减率 ≥ 85%（具体区间按实测公示，不提前锁定“80%–90%”）。
  - 关键交互元素召回率 ≥ 98%；Delta Diff 在局部 DOM 变更场景较全量 Compact Snapshot 再缩减 ≥ 70%。
  - 绑定里程碑：`v0.1.0-alpha`（初版验证）、`v0.4.0-rc`（全量 10 类页面报告）。

#### BG-05：Zero-restart Takeover 帧率与输入延迟基准
- **测试场景**：
  - 场景 A：Swarm Grid 6 路并发缩略监控（目标 3–5 FPS）。
  - 场景 B：单路 Focus 模式执行 `Zero-restart Takeover`（目标 20–30 FPS），注入高频鼠标移动、点击、连续打字与滚轮滚动。
- **测量指标**：
  1. `TTFF`（Time To First Frame）：发起 `takeover` 到 Desk 画面渲染出首帧的耗时。
  2. 实际渲染帧率（Measured FPS）与丢帧率。
  3. `Input_RTT`：在 Desk 窗口按下按键/点击到页面内测试脚本收到事件并回传像素变化的端到端延迟（ms）。
  4. 交还一致性：Takeover 结束后立即执行 `snapshot --diff`，验证无句柄错乱或协议死锁。
- **质量门禁**：
  - `TTFF` P95 ≤ 400 ms；Focus Takeover 实测帧率 ≥ 20 FPS；`Input_RTT` P95 ≤ 120 ms（本地回环）。
  - 6 路缩略监控模式下 `sahasra-desk` 总 CPU 占用 ≤ 25%（单核占比换算明确标示）。
  - 绑定里程碑：`v0.2.0-mvp`。

#### BG-06：Engine Migration 成功率与保真度矩阵（Eco ↔ Full）
- **测试矩阵（4 类应用 × 双向迁移）**：

| 页面类型 | 预期可迁移状态 | 已知不可完全迁移项（需诚实告知用户） | 验收判定标准 |
| :--- | :--- | :--- | :--- |
| **1. 静态内容/文档页** | URL、滚动位置、基础 Cookie | 无 | 迁移成功率 ≥ 98%，页面核心内容一致 |
| **2. 现代 SPA（React/Vue）** | URL（含 Hash/Query）、Cookies、localStorage | 内存态 Redux/Zustand Store、未持久化组件临时态 | 迁移后自动重载成功且路由一致率 ≥ 90%，明确返回 `js_heap_not_migrated` 提示 |
| **3. 鉴权登录态站点** | Session Cookie（含 HttpOnly）、localStorage Token | 与 TLS/UA 强绑定的一次性内存态 Challenge | 迁移后保持已登录态成功率 ≥ 85%（记录失败站点特征） |
| **4. IndexedDB / ServiceWorker 重度应用** | 基础身份 Cookie | 完整 IndexedDB 数据库、CacheStorage、运行中 Worker | 明确标注「不支持热迁移，建议直接以 Full Engine 启动」，并自动触发策略提醒而非静默损坏数据 |

- **绑定里程碑**：`v0.4.0-rc`。

#### BG-07：Proxy Enclave 泄漏检测与 Fail-Closed 验证
- **测试环境**：本地可控靶场（双网卡/可控上游 SOCKS5 & HTTP 代理 + 本地抓包 `tcpdump` / 独立公网探测服务）。
- **测试项目**：
  1. **DNS 泄漏测试**：验证域名解析是否通过上游代理（SOCKS5h / HTTP CONNECT 远端解析），本机默认 DNS 解析器抓取零目标域名明文查询（L2 核验浏览器侧；L3-Linux 核验全进程树）。
  2. **WebRTC 泄漏测试**：在测试页枚举 ICE Candidates，确认关闭或限制非代理 UDP 候选，不暴露宿主机局域网/公网直连 IP。
  3. **断流 Fail-Closed 验证**：在活跃会话中突然 `kill -9` 上游代理服务器，立即通过 Browser Hand 与 CLI Hand 发起 50 次请求，核验 **100% 返回阻断错误、0 字节逃逸至默认公网出口**。
  4. **CLI 子进程逃逸对比测试**：分别在 L1+L2（环境变量 + Loopback 模式）与 L3-Linux（Network Namespace + `nftables` 模式）中运行强制忽略环境变量的工具（如 `curl --noproxy '*'`），如实记录 L1+L2 的已知边界与 L3-Linux 的 100% 拦截结果。
  5. **资产缓存隔离验证**：`strict_isolation = true` 时确认磁盘共享缓存命中率为 0%，且不同 Enclave 间不共享任何携带校验信息的资源。
- **质量门禁**：
  - L1 + L2：Browser Hand DNS/WebRTC/Fail-Closed 测试 100% 通过；CLI 规范客户端走代理且断流 Fail-Closed。
  - L3-Linux（Linux 原型）：包含绕过环境变量的对抗脚本在内，宿主机默认出口抓包直连逃逸字节数 = **0**。
  - 绑定里程碑：`v0.5.0`。

### 4.3 基准门禁与版本发布绑定总表

| 门禁编号 | 测试项 | `v0.1.0-alpha` | `v0.2.0-mvp` | `v0.3.0-beta` | `v0.4.0-rc` | `v0.5.0` |
| :--- | :--- | :---: | :---: | :---: | :---: | :---: |
| `BG-01` | 引擎冷启动延迟 | Chromium 基线 | 回归 | 回归 | **全量多引擎门禁** | 回归 |
| `BG-02` | 并发内存与 RAM Governor | 6 Hands 冒烟 | **6 Hands 稳态门禁** | 回归 | **6/12/24 全量压测** | 回归 |
| `BG-03` | 休眠与恢复保真度 | — | — | — | **强制门禁** | 回归 |
| `BG-04` | 10 类页面 Token 压缩率 | 单页单元验证 | 回归 | 回归 | **10 类全量报告** | 回归 |
| `BG-05` | Takeover 帧率与输入延迟 | — | **强制门禁** | 回归 | 回归 | 回归 |
| `BG-06` | 跨引擎 Migration 矩阵 | — | — | — | **强制门禁** | 回归 |
| `BG-07` | Proxy Enclave 泄漏与 Fail-Closed | — | — | — | — | **强制门禁** |

---

## 5. 项目风险登记册（Risk Register）

### 5.1 综合风险矩阵

> 风险等级：`高（Critical/High）` / `中（Medium）` / `低（Low）`。概率与影响均按 `高 / 中 / 低` 评估。

| ID | 风险类别 | 风险描述 | 概率 | 影响 | 等级 | 早期预警信号（Leading Indicators） | 缓解策略（Mitigation） | 兜底预案（Contingency / Fallback） |
| :--- | :--- | :--- | :---: | :---: | :---: | :--- | :--- | :--- |
| **`R-01`** | 市场与竞品 | **竞品快速迭代追赶**：`agent-browser`（Vercel）或 `ego(lite)`、`PinchTab` 在未来 3–6 个月内补齐 Swarm 并发面板或人机接管功能 | 高 | 高 | **高** | 竞品仓库新增 GUI 接管 PR、MCP 多客户端调度或 DAG 编排路线图 | 依托反转后的路线图在 6 周内率先发出 `v0.2.0-mvp` 占领「Swarm Grid + 浏览器/CLI 统一控制平面」心智；将壁垒聚焦在 **多 Agent 公共基础设施 + DAG + 语义同步** 而非单点 CDP 封装 | 与 `agent-browser` 化敌为友：在 `BrowserDriver` 层兼容其 CLI/协议作为可选驱动，将 Sahasra 上移为更高层的编排与控制平面 |
| **`R-02`** | 法律与许可 | **Lightpanda AGPL-3.0-only 许可传染**：直接集成或捆绑 Lightpanda 二进制可能触发 AGPL 网络交互源码披露义务，阻碍未来 Pro/Team/Cloud 商业化 | 中 | 高 | **高** | 引入含 AGPL 传递依赖的 Crate，或打包脚本直接嵌入 Lightpanda 二进制 | CI 集成 `cargo deny` 禁止任何 GPL/AGPL 依赖进入 Rust 工作区；仅以 **BYOB 进程外 CDP 客户端**方式对接用户自行安装的 Lightpanda；核心 Eco 引擎优先评估宽松协议的 Rust 引擎（Obscura / Moli） | 若商业法律评审认为进程外调用仍存争议，将 Lightpanda 驱动剥离至独立开源社区插件仓库，主程序完全不内置相关适配代码 |
| **`R-03`** | 操作系统与分发 | **macOS Network Extension 签名与权限门槛**：实现 macOS 内核级防直连需要付费 Apple Developer 账号、特殊 Entitlement 人工审批、System Extension 公证，审批周期长且不兼容普通开源构建 | 高 | 中 | **高** | 苹果 Entitlement 申请延期 > 4 周或被拒；普通开发者无法本地编译测试 | Phase 6 采取**诚实分层架构**：默认全平台交付零特权 L1+L2（Loopback Proxy + 协议防泄漏 + Fail-Closed + 审计），Linux 交付 L3-Linux（NetNS + `nftables`），不将 macOS Network Extension 作为 `v0.5.0` 阻塞项 | macOS 强合规企业用户提供基于轻量容器/Linux VM（L3-Container，如 OrbStack / Colima / Lima）运行 `sahasrad` + L3 隔离的部署方案 |
| **`R-04`** | 技术架构 | **跨引擎状态迁移（Engine Migration）期望偏差**：用户误以为 Eco ↔ Full 切换如同同进程热切换，实际丢失 JS 内存态 / IndexedDB / ServiceWorker 引发故障与差评 | 高 | 中 | **高** | 内测用户频繁反馈“切换引擎后表单清空 / 网页白屏” | 在 CLI、GUI 与文档中明确区分 **Zero-restart Takeover（同引擎零重启）** 与 **Engine Migration（跨引擎尽力恢复）**；迁移结果强制返回 `MigrationReport` 警告列表；对已知重度 SPA 默认直接调度至 Full Engine | 为迁移失败提供一键回滚或保留原 Eco Hand 直至 Full Engine 验证就绪的“双活切换”模式 |
| **`R-05`** | 前端与性能 | **Tauri v2 + CDP Screencast 高并发渲染瓶颈**：Swarm Grid 同时渲染 6–12 路实时画面导致 IPC 带宽打满、React 重绘卡顿或内存飙升 | 中 | 高 | **高** | 6 路并发时 Desk CPU > 40%、帧延迟 > 500ms 或 WebView 内存持续增长 | 不走 Tauri Command JSON 传 Base64，改由 `sahasrad` 本地 WebSocket 二进制帧直传前端 Canvas + `createImageBitmap`；严格分级：缩略宫格限 2–4 FPS 低分辨率，仅 Focus 接管窗口切 25–30 FPS；不可见宫格自动暂停拉流 | 若单页面渲染 12 路仍吃力，自动启用分页宫格（每页 6 路）或对非焦点 Hand 降级为 0.5 FPS 静态快照 + 实时纯矢量虚拟光标覆盖 |
| **`R-06`** | 交互与兼容 | **复杂页面下语义多窗口同步（`/sync`）退化**：Shadow DOM、多层跨源 iframe、Canvas 渲染或动态随机 Class 导致从属窗口找不到对应元素 | 高 | 中 | **中** | 常见 SaaS 网站同步测试失败率 > 20% | 多策略级联定位（AX Role+Name → ARIA/TestID → 文本锚点 → 相对布局坐标兜底）；单窗口失步时高亮标红暂停该从属窗口而不污染其余窗口，允许人工单独修正 | 在不适合语义同步的页面自动提示切换为“受控相对坐标同步”或退化为人工单窗 Takeover |
| **`R-07`** | 项目管理 | **个人开发者带宽不足与范围蔓延（Scope Creep）**：同时维护 8 个 Rust Crates + 1 个 Tauri React App + 基准套件导致前 6 周无法收敛 | 高 | 高 | **高** | 任一 Phase 延期超过 4 天，或非 P0 需求挤占 P0 验收任务 | 严格执行每 2 周固定 Demo 剧本驱动；前 6 周仅聚焦 P0 清单（先单平台 macOS、单引擎 Chromium、无代理）；采用周度范围裁剪审查 | 触发“硬冻结（Hard Freeze）”：立即砍掉所有 P1 项（如高级 UI 动效、多引擎数量缩减至 1 个），确保 `v0.2.0-mvp` 按时发布 |
| **`R-08`** | 上游依赖 | **上游浏览器引擎协议与版本破坏性变更**：Chromium 新版调整 CDP Screencast/AXTree 字段，或 Obscura/Moli 处于早期快速重构期接口频繁变动 | 中 | 中 | **中** | 夜间 CI 测试中 CDP 反序列化报错或轻量引擎编译失败 | 所有协议细节封装在 `sahasra-proto` 适配层，与核心调度解耦；锁定经验证的引擎兼容版本清单与兼容探针（Capability Negotiation） | 自动回退至已验证的 Chromium 稳定通道，并对不兼容引擎给出明确升级提示 |
| **`R-09`** | 网络与安全 | **L1/L2 模式下 CLI 子进程代理逃逸**：部分 Go/Rust/Python 脚本或自定义 DNS 工具忽略 `HTTP_PROXY`/`ALL_PROXY` 环境变量导致意外直连 | 中 | 高 | **中** | 泄漏测试发现特定 CLI 工具绕过 Loopback Proxy | 在文档和 UI 中用清晰徽章区分 `L1/L2（应用与协议层策略）` 与 `L3（OS 内核/容器强制隔离）`，明确说明 L1/L2 无法约束无视代理环境变量的任意二进制 | 对安全敏感的 CLI 任务提示开启 Linux L3-Linux（NetNS）或使用 L3-Container 执行器 |
| **`R-10`** | 安全与隐私 | **Prompt Injection 与跨 Enclave 越权风险**：恶意网页内容诱导外部 Agent 试图通过 MCP 操作高敏 `human_only` Enclave、读取凭据或触发批量同步外传数据 | 中 | 高 | **高** | 红队测试中 Agent 尝试调用未授权 Enclave 或执行敏感表单提交 | 默认最小权限：`human_only` 对 MCP 彻底隐藏；高敏 Enclave 默认 `allow_multi_cursor = false`；`supervised` 模式强制拦截 `pause_on_urls` 与关键提交动作；凭据模板由 `sahasrad` 注入而不回传给 LLM 上下文 | 引入不可由 MCP 修改的本地硬件/密码确认锁与全局紧急熔断按钮（Kill Switch） |
| **`R-11`** | 生态成熟度 | **新兴 Rust 引擎（Obscura / Moli）兼容性低于预期**：在真实现代 Web 应用中出现大量 JS 报错或空白页，无法承担 Eco 角色 | 中 | 中 | **中** | Phase 5 调研发现 10 类基准页面中失败率 > 40% | 将 Eco 引擎适用范围诚实限定为静态文档、新闻、搜索结果与轻交互页，并实现自动检测渲染失败向 Full Chromium 回退 | 短期内先用「精简启动参数 + 拦截图片/字体/媒体的 Headless Chromium（Lite Profile）」作为 Eco 兜底档位，持续跟踪 Obscura/Moli 成熟度 |
| **`R-12`** | 合规与声誉 | **产品被误归类为“反风控/灰色爬虫/批量养号工具”**：引发 GitHub 社区争议、企业客户却步或支付/分发平台审核风险 | 低 | 高 | **中** | 社区讨论聚焦“如何绕过反爬/防封号”而非 Agent 执行基础设施 | 严格统一对外叙事：强调企业网络策略审计、防数据意外外传、开发测试与多 Agent 协作；明确拒绝承诺“设备伪装/规避风控”，所有高敏操作强制人类确认 | 在 README 与行为准则中设立明确的使用声明（Acceptable Use Policy）与合规白皮书 |

### 5.2 Top 4 致命风险的专项应对剧本
1. **防延期（`R-07`）**：每周五做 15 分钟进度体检；若当周 P0 完成度 < 80%，下周禁止新增任何特性，优先还债或缩减 P1 范围。
2. **防许可雷区（`R-02`）**：在 Week 1 初始化仓库时即写入 `deny.toml` 并将 `cargo deny check licenses` 加入 CI，任何 AGPL 传递依赖在 PR 阶段直接红灯拦截。
3. **防前端性能翻车（`R-05`）**：在 Week 5 第 2 天先做“6 路模拟 JPEG 流 + Canvas 渲染”的最小压测原型，验证 FPS 与内存达标后再开发复杂 UI 组件。
4. **防预期反噬（`R-04` + `R-09`）**：坚持透明工程文化，在 UI 状态栏明确展示「当前引擎模式 + 当前网络隔离等级（L1 / L2 / L3）+ 实测延迟」，让开发者一眼看懂真实能力边界。

---

## 6. 开源运营与商业化落地路径

### 6.1 开源策略与许可边界
- **核心代码开源协议**：采用对开发者与企业最友好的 **Apache-2.0**（含明确专利授权条款，或 Apache-2.0 / MIT 双许可，见附录待决策项），覆盖 `sahasra-core`、`sahasra-proto`、`sahasra-runtime`、`sahasra-swarm`、`sahasra-vault`、`sahasra-net`、`sahasrad`、`sahasra-cli` 与基础版 `apps/sahasra-desk`。
- **Open-Core 商业边界**：确保免费 Community 版对单人开发者已“完整好用”（不人为阉割核心 MCP、基础并发与人工接管），避免社区反感；收费能力聚焦在**规模化生产力增强（Pro）**、**团队协作与治理合规（Team）**及**免运维弹性算力（Cloud）**。

### 6.2 商业化演进路线（建议定价假设）

> [!NOTE]
> 以下价格区间为商业化初步假设，**并非已验证付费意愿**。所有付费档位须在 `v0.2.0-mvp` 至 `v0.4.0-rc` 期间通过种子用户访谈与预售意向问卷验证后再最终敲定。

| 档位 | 目标上线时点 | 定价假设 | 目标客群 | 核心价值与差异化能力 | 阶段成功验证指标 |
| :--- | :--- | :--- | :--- | :--- | :--- |
| **Community（免费开源）** | Week 6 (`v0.2.0-mvp`) | **$0（开源）** | 个人开发者、Vibe Coder、开源社区 | 完整 CLI + `sahasrad` + MCP Server + Swarm Grid（满足个人日常并发）+ Zero-restart Takeover + DAG 基础编排 + L1/L2 网络策略 | GitHub Stars ≥ 1,000、周活活跃设备 ≥ 200 |
| **Pro（个人买断）** | Months 4–5（Phase 7） | **$49–$99 一次性买断**（含 1 年更新） | 重度 Agent 用户、独立开发者、QA 工程师、研究员 | 无软上限高并发调优、完整操作录制与回放导出（Action Replay/HAR/Trace）、高级 DAG 与同步模板市场、多设备加密 Enclave 同步备份、优先兼容支持 | 付费转化率 ≥ 3%–5%，首批 100 名付费用户验证个人支付意愿 |
| **Team（团队订阅）** | Months 6–7（Phase 7） | **$19–$39 / 人 / 月** | 工程团队、QA 自动化团队、数据研究小组 | 自托管 Team Control Plane、共享只读/模板 Enclave、RBAC 权限与 `supervised` 审批流协同、集中式网络流量审计日志导出（SIEM）、SSO 登录 | 签约 ≥ 5 个付费设计伙伴团队（Design Partners） |
| **Cloud（按量托管）** | Months 8–9（Phase 7） | **按 Hand 分钟数 / 流量计费** | 需要百级并发或 CI/CD 云端执行的团队 | 沿用完全一致的 `sahasra` CLI/MCP/DAG 协议，一键将本地任务无缝溢出至云端弹性浏览器集群（Local-first → Hybrid Cloud），保留本地 Control Deck 远程接管能力 | 实现首个本地→云端混合集群标杆客户复购 |

### 6.3 传播杠杆：60 秒 Swarm Grid 演示视频分镜剧本

**核心传播主题**：*“Watch 6 AI Agents browse in parallel with live cursors — and take over one with zero restart.”*（直观传递 **One mind. A thousand hands.**）

| 时间轴 | 镜头画面 | 字幕 / 旁白要点 | 击中的用户痛点 |
| :--- | :--- | :--- | :--- |
| **00:00–00:08** | 分屏：左侧极简终端敲入 `sahasra swarm --concurrency 6 --task research.toml`；右侧黑色科技感 `sahasra-desk` 3×2 Swarm Grid 瞬间点亮 6 个窗口 | "Your AI agents deserve a real runtime — not blind headless tabs." | 传统无头浏览器黑盒执行、出错不可见 |
| **00:08–00:22** | 6 个窗口中同时出现不同颜色的 **Agent Multi-Cursor**（标注 `Swarm-1..5` + `Claude Code`）流畅移动、点击、填表；顶部 RAM Governor 进度条平稳受控 | "Local-first. Multi-agent. One control plane for Claude Code, Codex, and OpenClaw." | 多 Agent 各自拉起浏览器抢内存、互不协同 |
| **00:22–00:36** | 3 号窗口访问受保护页面命中 `supervised` 策略，边框瞬间亮起琥珀色呼吸灯并弹出通知："Action paused: confirmation required" | "Hit a login or sensitive action? Sahasra pauses automatically." | 自主 Agent 误点高危按钮或卡死在验证环节 |
| **00:36–00:48** | 鼠标双击 3 号窗口（或敲 `sahasra takeover hand-03`），零重启瞬间放大，真人流畅完成登录与确认，点击「Hand Back」 | "Zero-restart Takeover. Step in, fix it, hand it right back." | 传统方案必须杀进程、换 headed 模式重跑全流程 |
| **00:48–00:56** | 3 号窗口无缝恢复自动执行，6 路全部变绿完成，终端输出汇总报告；切入 2 秒 `sahasra top` 终端视图 | "Built in Rust. Open-source. Ready for any Agent via MCP." | 开发者极客美学、轻量高效、开源即用 |
| **00:56–01:00** | 品牌定格页：`SAHASRA — One mind. A thousand hands.` + GitHub 仓库地址与一行安装命令 | "Star & try v0.2.0-mvp today." | 清晰行动号召（CTA） |

### 6.4 首 100 名种子用户获取路径（First 100 Seed Users）

不追求泛流量曝光，而是围绕 **「已经在高频使用终端 Agent 且被浏览器自动化折磨的早期采用者」** 精准冷启动：

1. **第一批（Users 1–20，Weeks 4–6，`v0.1.0-alpha` → `v0.2.0-mvp`）：深度集成模板 + 点对点共创**
   - 在仓库提供 3 份「30 秒即插即用」配置：`Claude Code MCP 一键接入指南`、`Codex MCP 接入示例`、`OpenClaw 技能桥接模板`。
   - 主动邀请 20 位活跃的 Vibe Coding 开发者、QA 工程师与独立研究者（通过 GitHub Discussions / Discord / 微信开发者群）试用，建立一对一反馈通道，重点收集崩溃日志与真实网页卡点。
2. **第二批（Users 21–60，Weeks 6–8，`v0.2.0-mvp` 公开发布）：高视觉杠杆技术社区首发**
   - 在 **X (Twitter)**、**Hacker News (`Show HN`)**、**Reddit (`r/LocalLLaMA`, `r/ClaudeAI`, `r/rust`)** 与中文技术社区（V2EX / 掘金 / 即刻）同步首发 60 秒 Swarm Grid 演示视频 + 架构复盘长文（重点剖析“为什么不做又一款 AI 浏览器，而是做 Agent Runtime”）。
   - 强调「开源免费、本地运行、不锁厂商、可直接接入你手头的 Claude Code / Codex」。
3. **第三批（Users 61–100，Weeks 9–12，`v0.3.0-beta` → `v0.4.0-rc`）：硬核数据与场景破圈**
   - 发布《Sahasra v0.4 实测基准报告》（透明对比 Chromium vs Eco 引擎启动/内存与 10 类页面 Token 压缩数据），吸引性能敏感开发者与企业技术负责人。
   - 发布 3 个高实用度开源 Workflow 模板（如：多源竞品调研 DAG、自动化 UI 回归巡检 + 人工审批、跨站资料整理入库），推动用户基于真实工作流留存（衡量指标：**7 日复跑 ≥ 3 次的活跃留存用户数**）。
   - 在 `v0.5.0` 前后发起 **Product Hunt 正式发布**，并向高活社区贡献者开放 Pro 早期赞助席位（Early Supporter Pass）以验证首次付费转化。

---

## 附录：规划假设与待决策事项（Open Planning Assumptions）

在正式启动 Week 1 编码前，建议项目负责人确认以下 6 项开放假设：

1. **Chromium 二进制供给策略**：默认优先探测宿主机已安装的 Chrome / Chromium / Playwright 缓存浏览器，还是内置 `sahasra engine install chromium` 自动拉取 Chrome for Testing？*（推荐：Week 1 先支持自动探测 + 手动路径配置，Week 2 补充一键拉取命令。）*
2. **开源许可证最终选型**：`Apache-2.0` 单许可 vs `Apache-2.0 OR MIT` 双许可？*（推荐：`Apache-2.0` 单许可或双许可，保持与 Rust 生态主流一致，同时便于未来企业法务审计。）*
3. **Phase 5 首个 Eco 引擎优先级**：Obscura (Rust) 与 Moli (Rust) 在 Week 9 需进行为期 2 天的实测冒烟，若两者彼时仍无法稳定覆盖 ≥ 60% 基准页，是否按 `R-11` 预案先以「Lite Profile Chromium + 外部 Lightpanda BYOB」交付 `v0.4.0-rc`？*（推荐：提前确立客观通过线，不被单一新兴引擎卡死发布节奏。）*
4. **首阶段目标平台范围**：Weeks 1–12 是否明确以 **macOS Apple Silicon 作为一级开发与桌面体验平台**、**Linux 作为 CI 与 L3-Linux 网络隔离验证平台**，将 Windows 完整支持（Named Pipe + Tauri MSI）正式排入 Phase 7？*（推荐：是，Solo 阶段强行覆盖三端桌面打包会直接击穿 12 周工期。）*
5. **CLI 底层协议复用度**：`sahasra-proto` 是完全自研精简 CDP 客户端（基于 `tokio-tungstenite` + 精选 CDP JSON schema）还是引入现成 Rust CDP crate（如 `chromiumoxide_cdp`）？*（推荐：Week 1 评估依赖体积与编译速度，优先复用类型定义 crate + 自研轻量化传输与会话状态机，避免引入厚重封装失去对 Screencast/AXTree 的细粒度控制。）*
6. **遥测与隐私原则**：本地运行默认 **零远程遥测（Zero Telemetry by Default）**，所有审计日志、快照与基准报告仅落本地 `~/.sahasra/`，后续如增设匿名崩溃上报须采用严格 Opt-in。
