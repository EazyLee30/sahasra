# Sahasra（千手）项目章程与战略定位

> **SAHASRA — The Agent Runtime for the Web. One mind. A thousand hands. Local-first. Multi-engine. Agent-agnostic.**
>
> **千手 · 面向智能体的本地执行基础设施**

| 文档属性 | 内容 |
| :--- | :--- |
| **文档编号** | `DOC-01` |
| **项目名称** | Sahasra（千手） |
| **核心定位** | **Local-first Agent Browser Runtime & Agent Control Plane**（本地优先的智能体浏览器运行时与智能体控制平面） |
| **核心守护进程** | `sahasrad`（Runtime Supervisor / Control Plane） |
| **技术基线** | Rust 2024 Edition (`rustc 1.94.1`), Tokio, Axum, `rmcp`, `petgraph`, SQLite WAL, Tauri v2 + React, Ratatui |
| **研发环境基线** | Apple Silicon macOS (`arm64`) 首发验证，同步设计 Linux 服务器/桌面双平台演进路径 |
| **文档状态** | Canonical Charter v1.0（已纳入战略纠偏、竞品复核与工程边界审查） |

---

## 1. 项目愿景与核心定位

### 1.1 为什么不做“又一款 AI 浏览器”

当前围绕浏览器与 AI 的产品竞争正在迅速分化为两个截然不同的赛道：

1. **消费级 AI 浏览器赛道（红海与入口绑定）**：在浏览器侧边栏内嵌聊天框、网页总结或单一模型 Agent。这类产品高度依赖前端 UI 包装，既面临主流浏览器与操作系统原生 AI 的直接挤压，又与用户现有的主力开发/工作流 Agent（如 Claude Code、Codex、OpenClaw）争夺交互入口。
2. **智能体执行基础设施赛道（真缺口与高复利）**：随着 Coding Agent 与通用自主 Agent 从“读写代码”走向“操作真实 Web 系统、联调本地服务、并发采集验证、跨账号协作”，瓶颈不再是“模型够不够聪明”，而是**本地缺少一个可靠、可控、可观测、资源受限友好的多任务执行底座**。

Sahasra 明确放弃“AI 浏览器”定位，确立为 **Local-first Agent Browser Runtime & Agent Control Plane**：

- **不内置聊天机器人**：不造新的对话外壳，不与 Claude Code、Codex、OpenClaw 或用户自研 Agent 竞争大脑地位。
- **Agent-agnostic（智能体无关）**：通过统一的 CLI、本地 HTTP/WebSocket API 与标准 MCP（Model Context Protocol）对外暴露能力，让任意外部 Agent 都能即插即用。
- **Local-first（本地优先）**：把登录态持久化、高并发调度、网络策略审计、实时多光标观测与零重启人工接管全部留在用户本机（低延迟、数据主权可控、无强制云端订阅锁死），同时保留向团队与云端弹性扩展的架构接口。

### 1.2 核心隐喻：为什么 Sahasra 是 Agent 时代的 Docker

| 维度 | Docker（容器时代基础设施） | Sahasra（智能体时代执行基础设施） |
| :--- | :--- | :--- |
| **角色定位** | 不写业务应用代码，只负责运行与隔离应用 | 不造大模型和聊天入口，只负责为任意 Agent 提供可靠执行“手部” |
| **隔离单元** | Container / Volume / Network | **Enclave**（独立 Profile、策略边界、网络路由与密钥槽位） |
| **运行实体** | 容器进程 | **Hand**（`BrowserHand`、`CliHand`，预留 `ApiHand` / `McpHand` / `DesktopHand`） |
| **控制平面** | `dockerd` + CLI + API | **`sahasrad`**（Runtime Supervisor / Control Plane）+ `sahasra-cli` + `sahasra-desk` |
| **资源治理** | CPU / Memory Limits | **RAM Governor**（全局内存预算、CoW 克隆、空闲休眠与引擎升降级） |
| **协同与可观测** | `docker stats` / Compose | **The Eye** + `sahasra top` + **Swarm Grid** + `petgraph` DAG 混合编排 |

**核心价值主张**：浏览器只是 Sahasra 赋能 Agent 的第一种 `Hand`（手）。在真实研发与研究任务中，Agent 往往需要“在浏览器登录并触发构建/抓取 → 在终端执行脚本分析或提交 → 再回浏览器验收”，因此 Sahasra 从第一天起就将 **`BrowserHand` 与 `CliHand` 统一在同一 `Enclave` 身份与网络上下文中**，并在领域模型上预留 `ApiHand`、`McpHand`、`DesktopHand` 的多态扩展位。

### 1.3 核心术语规范（Canonical Glossary）

为避免工程实现、对外沟通与安全边界产生歧义，项目全周期严格遵守以下术语口径：

| 术语 | 规范定义 | 严禁误用 |
| :--- | :--- | :--- |
| **`sahasrad`** | **Runtime Supervisor / Control Plane**（异步运行时监督器与控制平面） | 严禁称为 Hypervisor（非硬件虚拟化层） |
| **`Enclave`** | 严格隔离的持久化工作空间（Profile、策略模式、网络路由、密钥槽位） | 不等同于 VM 或防封号指纹伪装器 |
| **`Hand`** | 在 `Enclave` 上下文中执行的任务单元（`BrowserHand`、`CliHand` 等） | 不等同于单一浏览器标签页 |
| **`The Eye`** | 挂载于 Hand 的轻量化遥测面（结构化快照 Diff、虚拟光标、网络事件、按需视口流） | 非持续高开销全量录屏 |
| **Engine Mode** | 正交执行维度的引擎轴：`eco`（可插拔轻量引擎） vs `full`（Chromium 必选，Camoufox 后期可选） | 不再使用旧版单一耦合“Dual-Gear”表述 |
| **Interaction Mode** | 正交执行维度的交互轴：`headless` / `observe` / `takeover` | 不与引擎类型硬绑定 |

---

## 2. 六类产品能力融合图谱

Sahasra 并非把六个热门工具的功能机械堆砌在一起，而是提取六类成熟品类的核心原语，在统一的 **`Enclave` + `Hand` + `sahasrad` 控制平面**下完成抽象收敛：

| 来源品类与代表产品 | 原品类解决的核心痛点 | 融合至 Sahasra 的领域抽象 | 对应模块 | 关键收敛与克制取舍 |
| :--- | :--- | :--- | :--- | :--- |
| **轻量无头引擎**<br>Lightpanda / Obscura / Moli | Chromium 内存占用高、冷启动重，高并发信息采集成本过高 | 可插拔 **`Eco Engine`** 驱动，通过统一 `BrowserDriver` 接入高并发轻量执行 | `sahasra-proto`<br>`sahasra-runtime` | 不绑定单一引擎；规避 Lightpanda AGPL-3.0 传染风险，优先验证 Rust 原生引擎（Obscura / Moli） |
| **本地人机共享浏览器**<br>ego(lite) | Agent 独立沙箱缺少登录态，遇验证码或复杂决策时无法让人类平滑介入 | **`Enclave` 持久化登录态** + **`observe` / `takeover`** 交互模式与零重启接管 | `sahasra-runtime`<br>`apps/sahasra-desk` | 不打造重型消费级浏览器外壳，聚焦控制平面与嵌入式接管流 |
| **Agent 原生控制协议**<br>PinchTab / `agent-browser` | 原始 DOM 过长导致 LLM Token 爆炸，单步往返延迟高、元素定位脆弱 | 稳定短句柄（`@h3:e14`）、**AXTree 压缩**、**Delta Diff (`--diff`)**、**批处理宏** | `sahasra-proto`<br>`sahasrad` | 将 Token 优化视为必备基础设施（Table Stakes），不作为唯一壁垒 |
| **独立环境与多窗口同步**<br>AdsPower | 多身份环境串号、Cookie 互相污染，多窗口重复人工操作效率低 | **`Enclave` 隔离环境** + **语义级 Human Multi-Cursor 同步**（ARIA/CSS 锚点 + 模板密钥） | `sahasra-vault`<br>`sahasra-swarm` | 彻底剥离“灰产养号/反风控伪装”定位，转向合规 QA、多租户运维与研发验证，高敏环境默认锁死同步 |
| **独立网络路由与代理管理**<br>Clash / Proxifier | 浏览器与 CLI 代理配置割裂，子进程易意外直连或发生未授权外传 | **`sahasra-net` 三层网络隔离**（L1 Loopback+Env / L2 预检与审计 / L3 OS 强隔离） | `sahasra-net`<br>`sahasra-cli` | 诚实区分 Linux NetNS 与 macOS 权限边界，定位为工作空间网络策略与流量审计 |
| **云端集群并发与可观测**<br>Browserbase / Steel Browser | 多任务并发黑盒运行难排查、内存失控、缺乏统一实时画面与审批机制 | 本地优先的 **Swarm Grid 控制面板**、**RAM Governor** 内存调度、任务检查点与人工审批 | `sahasra-swarm`<br>`sahasra-runtime`<br>`apps/sahasra-desk` | 先把云端控制平面能力完整下沉到本地零延迟单机，未来再平滑延伸至 Hybrid Cloud |

---

## 3. 10 大竞品深度矩阵与差异化分析

### 3.1 10 大竞品全景对比矩阵

| 竞品名称 | 技术栈与形态 | 部署模式 | 核心能力与协议 | 核心优势 | 主要局限 / 空白 | 与 Sahasra 的定位关系 |
| :--- | :--- | :--- | :--- | :--- | :--- | :--- |
| **`agent-browser`** (Vercel) | Rust CLI + Daemon（开源） | Local-first | CDP、轻量化页面快照、多 Session、Lightpanda / Obscura 切换、空闲回收 | **头号直接竞品**：工程完成度高，已验证 Rust 守护进程 + 多引擎 + Token 压缩路线 | 偏重单机 CLI 驱动工具；缺少 Browser+CLI 统一 Enclave、混合 DAG 编排、Swarm Grid 多光标接管台与全局内存预算调度 | **核心直接竞品**（亦可研究其协议体验以确立基线，必须在其之上建立系统级壁垒） |
| **`ego(lite)`** | 本地人机协作浏览器 | Local-first | 面向 Codex / Claude Code、共享登录态、独立 Spaces | 极佳的本地桌面人机协作体验，把“Agent 与人共用真实浏览器状态”做顺滑 | 偏单用户交互式桌面浏览器形态，并非面向 10–50+ 并发 Swarm/DAG 的通用控制平面与 CLI 统一编排运行时 | **体验标杆 & 邻近竞品**（借鉴人机无缝接管体验，横向拓展至高并发控制平面） |
| **`PinchTab`** | Go 浏览器控制平面（开源） | Local / Self-host | 多实例、独立 Profile、Headless/Headed、Token 优化、实时 Dashboard、HTTP API | 控制平面概念清晰，轻量化 Dashboard 与 HTTP API 易于集成 | 缺少 Browser+CLI 同 Enclave 统一执行、深度 DAG 混合编排、多引擎策略迁移与语义级多窗口同步 | **同类控制平面竞品**（正面竞争控制平面心智，以统一 Hand + 编排 + Swarm Grid 拉开代差） |
| **`BrowserOS`** | 开源本地浏览器 + MCP | Local-first | MCP 接入、支持多外部 Agent 并行操作标签页 | 强调开源本地隐私与外部 Agent MCP 生态协同 | 绑定浏览器自身形态较重，缺少多引擎低内存调度、CLI 统一工作空间与企业级三层网络策略审计 | **生态邻近竞品**（同属 Local-first + MCP 阵营，Sahasra 更强调 Runtime 轻底座与多 Hand 编排） |
| **`Browserbase`** | 商业云端基础设施 | Cloud SaaS | 云端大并发 Browser Pool、Session Replay、Live View 接管、隐身/代理集成 | 商业成熟度最高，云端弹性与开发者体验标杆 | 云端按量计费、本地私网与本机 CLI 工具链难以零延迟联动、数据与登录态需托管云端 | **云端对标对象**（Sahasra 致力于成为“本地优先的 Browserbase + 本地 CLI 协同控制平面”） |
| **`Steel Browser`** | 开源自托管 Browser Sandbox | Self-host / Cloud | Browser Sandbox、Session API、持久化 Profile、实时画面 | 开源可自托管，适合后端自动化与沙箱化部署 | 偏向无状态服务端容器沙箱，面向本地桌面开发者的实时多光标 Grid、语义同步与本地 CLI 统一体验较弱 | **自托管底座竞品**（在服务器场景部分重叠，Sahasra 强在本地桌面控制与跨 Agent 编排） |
| **`AdsPower`** | 商业多账号指纹浏览器 | Local Desktop + Cloud Sync | 独立环境 Profile、代理绑定、多窗口同步、RPA 自动化 | 多环境隔离、批量窗口同步与代理管理在商业运营中极其成熟 | 强耦合反风控/防关联黑灰产心智，非 Agent/MCP 原生协议，Token 成本高且无代码级 CLI/DAG 集成 | **能力参考对象（非直接同客群）**（提取隔离与多窗口同步原语，升级为合规的语义同步与工程化 Enclave） |
| **`Lightpanda`** | Zig 轻量无头浏览器（AGPL-3.0-only） | Embedded / Daemon | CDP 兼容、极低内存与快速启动（已发布 1.0） | 针对无头自动化从零构建，资源效率远优于完整 Chromium | 复杂 Web 兼容度弱于 Chromium，无可视化接管；**AGPL-3.0-only 许可证存在严格传染边界** | **上下游可插拔引擎**（作为 `Eco Engine` 候选项之一，强制进程外隔离接入） |
| **`Obscura`** | Rust + V8 轻量浏览器引擎 | Embedded / Local | 原生 Rust 架构、内置 V8、CDP 兼容，面向 Agent 场景 | 与 Sahasra Rust 技术栈天然契合，兼顾 JS 执行能力与轻量化 | 仍处早期演进阶段，真实复杂站点兼容性与生态成熟度需持续基准验证 | **优先验证的 `Eco Engine` 候选**（经由 `BrowserDriver` 抽象解耦接入） |
| **`Moli`** | Rust 新兴轻量浏览器引擎 | Embedded / Local | 强调网页兼容性与结构化内容提取 | 同为 Rust 生态，侧重解决轻量引擎“提取准、兼容稳”的痛点 | 早期引擎，协议稳定性、长生命周期内存表现与边缘场景待实测 | **并列验证的 `Eco Engine` 候选**（通过可插拔驱动接口纳入基准评测） |

### 3.2 关键现实判断：为什么“Rust 重写 + 双引擎”已不足以构成壁垒

在项目立项复盘阶段，必须直面一个残酷但至关重要的市场事实：

> **Vercel 开源的 `agent-browser` 已经率先交付了“原生 Rust CLI + Daemon + CDP + 页面快照压缩 + 多 Session + Lightpanda/Obscura 切换 + 空闲回收”。**

这意味着，如果 Sahasra 仍把核心卖点停留在“我们用 Rust 写了一个更快的浏览器工具，支持轻重双引擎和省 Token”，将会立即陷入同质化竞争：

1. **语言红利已被兑现**：单靠 Rust 重写控制层（差异化潜力评估仅 **40/100**）无法建立护城河。
2. **Token 压缩已是标配**：AXTree 精简、短引用 ID 与增量 Diff（差异化潜力 **48/100**）已成为所有现代 Agent 浏览器工具的入场券，而非制胜点。
3. **双引擎本身易被跟进**：只要上游引擎暴露 CDP（差异化潜力 **62/100**），任何 CLI 都可以快速接入引擎切换参数。

### 3.3 真正难以复制的五大护城河组合

基于系统级组合效应，Sahasra 将研发重心聚焦于潜力最高、且彼此互为乘数的 **5 大差异化能力**（对比常规单点能力的战略价值梯度）：

| 排序 | 能力维度 | 差异化潜力 | 为什么构成系统级壁垒 |
| :---: | :--- | :---: | :--- |
| **1** | **浏览器 + CLI 统一执行环境** | **95 / 100** | 将 `BrowserHand` 与 `CliHand` 绑定在同一 `Enclave` 内，共享代理出口、环境变量、临时产物目录与密钥槽位。解决真实工程中“Web 操作与终端工具链割裂”的最高频痛点。 |
| **2** | **跨 Agent 编排与 Swarm / DAG** | **93 / 100** | 既是跨外部 Agent（Claude Code / Codex / OpenClaw）的公共执行控制面，又内置 `Semaphore` 并发池与 `petgraph` 混合 DAG（支持 Browser + CLI + 人工审批节点与断点检查点）。 |
| **3** | **Swarm Grid 可视化多光标与零重启人工接管** | **92 / 100** | 面对 10–50+ 并发任务时，提供 Tauri 桌面多宫格 + `sahasra top` TUI 实时观测：每个 Agent 的虚拟光标与当前意图清晰可见，遇到卡点一键原地接管（`takeover`），处理完一键交还（`resume`）。 |
| **4** | **全局内存与资源预算调度（RAM Governor）** | **86 / 100** | 在单台个人电脑内存有限的物理约束下，结合 `sysinfo` 进程树聚合统计、CoW Profile 零拷贝克隆、自动空闲休眠与引擎升降级策略，让高并发 Swarm 稳态运行不拖垮宿主机。 |
| **5** | **语义级多窗口同步（Human Multi-Cursor）** | **83 / 100** | 摆脱按像素坐标盲点同步的脆弱性，基于 ARIA role + accessible name + CSS anchor 精准广播人工操作，结合 `--jitter` 节拍控制、`{{secret}}` 按环境动态注入与高敏 Enclave 强制安全锁。 |
| 6 | 多引擎浏览器支持（`eco` / `full`） | 62 / 100 | 作为底座效率放大器与成本优化手段，通过可插拔驱动接入，而非孤立卖点。 |
| 7 | AXTree 压缩与 Delta Diff Token 优化 | 48 / 100 | 必选工程基线（Table Stakes），支撑高并发任务的经济可行性。 |
| 8 | Rust 重写浏览器控制层 | 40 / 100 | 工程实现选择（单二进制、低开销、内存安全、匹配 Tauri），非对外差异化壁垒。 |

**复利逻辑**：单独复制其中任意一点都不难，但要把“**统一 Enclave（Browser + CLI + 网络策略）+ 全局内存预算调度 + 混合 DAG 检查点 + Swarm Grid 实时多光标零重启接管 + 语义级多窗口同步**”收敛在一套低延迟、单机可控的架构中，形成了极高的产品定义门槛与工程系统壁垒。

---

## 4. 核心非目标（Explicit Non-Goals）与边界声明

为了防止范围蔓延、技术债失控与合规风险，Sahasra 在章程层面立下以下六条不可逾越的边界：

### 4.1 不做内置 AI 聊天机器人，不绑定单一模型
- Sahasra **不包含**自主推理大模型、内置聊天框或闭环 Prompt 市场。
- 决策大脑永远归属于用户选择的外部 Agent（Claude Code、Codex、OpenClaw、LangGraph、自研脚本等）或人类操作者本身；Sahasra 只负责把指令稳定、安全、可观测地变成真实执行结果。

### 4.2 不做 Chromium 源码级 Fork
- 维护自定义 Chromium Fork 意味着持续承担数百万行 C++ 代码的合并、编译、平台签名与安全补丁债务，与单人起步/高迭代效率的开源路线完全背道而驰。
- Sahasra 坚持使用标准协议（CDP / WebDriver BiDi）驱动用户本地或官方分发的 Chromium / 可插拔引擎二进制。

### 4.3 不承诺“防封号 / 规避平台风控 / 反反爬对抗”
- Sahasra 的 `Proxy Enclave` 架构明确定位于：**企业与工作空间网络策略执行、流量可审计、防止意外直连与未授权数据外传、工作空间环境隔离，以及浏览器与终端 Agent 的统一代理路由**。
- **不将“绕过网站反爬、伪装设备指纹、保证账号不封禁”作为产品核心卖点或工程承诺**。
- 严格区分三层隔离的 OS 现实边界：
  - **L1（Loopback 代理 + 环境变量）**：无法独自拦截硬编码直连或无视环境变量的二进制；
  - **L2（远程 DNS / WebRTC 限制 / 启动前预检与域名审计）**：显著减少协议级泄漏与误连，但仍属应用与代理层策略；
  - **L3（OS 级强制拦截）**：Linux 可通过内核 Network Namespace (`netns`) + `nftables` 达成强隔离；macOS 受限于 Network Extension 签名公证、Entitlements 审批与分发门槛，不宣称普通本地 CLI 在 macOS 下可零权限实现 100% 内核级无旁路隔离。

### 4.4 严禁宣称“虚拟化 Hypervisor”
- `sahasrad` 准确定义为 **Runtime Supervisor / Control Plane**（进程监督、协议路由、资源预算、工作空间隔离控制面），而非 Type-1/Type-2 硬件虚拟化 Hypervisor。
- 当用户确实需要内核/硬件级强沙箱以运行完全不可信恶意代码时，应在外部配合虚拟机（如 macOS Virtualization.framework / Firecracker / Docker MicroVM）运行 Sahasra，而非误将 Sahasra 进程监督等同于硬件虚拟化。

### 4.5 严禁对未实测性能指标做夸大宣传
- 任何在早期设想或第三方引擎文档中出现过的量级指标——例如“Eco 引擎 100ms 冷启动”、“固定 30MB 内存”、“Token 减少 80%–90%”、“休眠后 0MB 内存”——在未经 Sahasra 自身可复现基准套件验证之前，**一律视为工程假设与 Benchmark Gate 目标值**，禁止写入正式产品承诺或营销宣称。
- 所有性能数字必须附带测试硬件环境、目标网页集合、引擎版本与测量口径（RSS / PSS / 端到端时延）。

### 4.6 严格守住第三方引擎的开源许可证边界
- `Lightpanda` 默认采用 **AGPL-3.0-only** 许可证。为确保 Sahasra 核心代码在未来具备 MIT / Apache-2.0 开源与 Open-Core 商业化的完整法务自由度：
  - 严禁将任何 AGPL 代码静态或动态链接至 Sahasra 任何 Crate；
  - 对 Lightpanda 等外部引擎统一采用 **进程外独立子进程驱动 + 用户自备/独立安装二进制（BYOB）** 方式，仅通过公开标准网络协议（如 CDP）通信。

---

## 5. 目标用户画像、路线图对齐与商业化路径

### 5.1 早期核心用户画像（Seed Adopters）

| 用户画像 | 典型痛点场景 | Sahasra 核心命中能力 | 转化与留存触发点 |
| :--- | :--- | :--- | :--- |
| **Vibe Coding 开发者** | 使用 Claude Code / Codex 开发全栈 Web 应用时，Agent 只能改代码不会看页面，或开多个浏览器实例把 16GB/32GB 内存吃满 | `BrowserHand + CliHand` 同 Enclave 联调、MCP 即插即用、`sahasra top` 监控、零重启 `takeover` 现场查错 | 一次命令让 Agent 同时跑本地 Dev Server、端到端浏览器验证与报错截图修复 |
| **重度 Agent 用户与独立构建者** | 同时运行多个自主研究、运营、监测 Agent，黑盒执行常在登录/二次验证/高敏提交处翻车 | `supervised` 自动暂停审批、`Swarm Grid` 多光标全局监控、Enclave 持久化登录态 | 从“提心吊胆盯终端日志”变成“16 宫格一眼掌控并在关键按钮前自动停下等人确认” |
| **自动化测试与 QA 工程师** | 多角色（管理员/普通用户/匿名访客）并发回归测试配置繁琐；多窗口同步验证易因分辨率不同失效 | 声明式 `swarm-dag.toml`、CoW 秒级派生测试 Profile、语义级 Human Multi-Cursor 同步 | 一套本地声明式配置替代脆弱的脚本集群，失败自动留检查点可直接 `takeover` 复现 |
| **研究员与数据分析师** | 多源网页数据并行采集与脚本清洗脱节；Chromium 并发太吃内存，云端按量付费成本不可控 | `eco` / `full` 二维引擎调度、`RAM Governor` 预算上限保护、Browser→CLI 混合 DAG 流水线 | 一台笔记本稳定跑通高并发采集+清洗流水线，任务中断可按检查点无缝续跑 |

### 5.2 路线图战略反转与 6+1 阶段对齐

传统思路容易过早陷入复杂的代理网关与指纹细节，导致数月不见差异化。Sahasra 明确采取 **MVP 路线反转策略**：**先在 6 周内打透最具辨识度的 Runtime → Swarm → Control Deck 体验闭环，再依次补齐混合 DAG 编排、多引擎迁移与 Enclave 网络加固**。

| 阶段 | 时间周期 | 阶段主题 | 核心交付里程碑 |
| :--- | :--- | :--- | :--- |
| **Phase 1** | Weeks 1–2 | **Runtime** | `sahasrad` 守护进程、Enclave 独立 Session、Chromium `CdpDriver`、Hand 生命周期与基础 CLI |
| **Phase 2** | Weeks 3–4 | **Swarm** | `/swarm` 并发调度与 Semaphore 背压、`rmcp` MCP Server、RAM Governor 初版、跨 Agent 调用验证 |
| **Phase 3** | Weeks 5–6 | **Control Deck** | `apps/sahasra-desk` (Tauri v2 + React)、Swarm Grid 实时虚拟光标、Zero-restart Takeover 与 `sahasra top` TUI |
| **Phase 4** | Weeks 7–8 | **Orchestration** | `petgraph` 混合 DAG（`BrowserHand` + `CliHand` + 人工审批节点）、节点级检查点与断点续跑 |
| **Phase 5** | Weeks 9–10 | **Multi-Engine** | 可插拔 `eco` 引擎接入（优先评估 Obscura / Moli，进程外兼容 Lightpanda）、Engine Migration 与自动休眠回收 + Benchmark Gate 实测 |
| **Phase 6** | Weeks 11–12+ | **Enclave & Sync** | `sahasra-net` L1/L2 及 Linux L3 隔离、Pre-flight 审计与 Auth-Safe 缓存、语义级 Human Multi-Cursor 同步与安全加固 |
| **Phase 7** | Post-MVP | **Commercial & Ecosystem** | Team 策略与审计协同、Hybrid Cloud 弹性溢出、第三方 Hand 插件生态（`ApiHand` / `McpHand` / `DesktopHand`）、macOS 签名桌面加固评估 |

**MVP 核心体验闭环（Phase 1–3 验证命令链）**：

```sh
sahasra start                                     # 启动本地 sahasrad 控制平面
sahasra hand create --name research               # 在独立 Enclave 中创建 BrowserHand
sahasra swarm --concurrency 6 --task tasks.toml   # 启动受内存预算约束的并发 Swarm
sahasra top                                       # 在终端 TUI 实时监控 Hand 与内存水位
sahasra takeover hand-03                          # 零重启人工接管卡住的 3 号 Hand
sahasra resume hand-03                            # 处理完成后交还控制权并注入最新 Diff
sahasra mcp                                       # 暴露标准 MCP 端点给 Claude Code / Codex / OpenClaw
```

### 5.3 四层产品形态与初步商业化路径

> [!NOTE]
> 以下商业层级与价格区间仅为**早期商业模式假设（Pricing Hypothesis）**，旨在指导开源核心与增值边界的架构切分，**并非经过市场验证的真实支付意愿**。所有定价将在 Phase 3–6 早期种子用户访谈与实测留存数据回流后重新校准。

| 层级 | 目标客群 | 建议商业模式（假设） | 核心能力边界 |
| :--- | :--- | :--- | :--- |
| **Community** | 开源社区开发者、个人实验者 | 免费开源（Core Runtime + CLI + MCP） | `sahasrad`、`sahasra-cli`、`sahasra top`、单机 Enclave 与 Swarm、标准 MCP 接入、基础开源驱动 |
| **Pro** | 重度 Vibe Coder、独立构建者、QA 个人 | 买断制（假设 `$49–$99` 一次性 + 可选大版本升级） | `sahasra-desk` 高级 Swarm Grid 多光标控制、语义多窗口同步增强、高级网络审计回放、本地加密 Vault 备份与模板库 |
| **Team** | 研发团队、QA 团队、自动化运营小组 | 订阅制（假设 `$19–$39 / 席位 / 月`） | 团队级 Enclave 策略模板与审批流、集中式网络合规审计日志、RBAC 权限隔离、高敏环境安全策略强校验 |
| **Cloud (Hybrid)** | 需要超大并发或无人值守执行的团队 | 按量付费（Usage-based） | 保持与本地完全一致的 `enclave.toml` / `swarm-dag.toml` 契约，本地算力不足时透明溢出至云端托管 Hand 池并支持远程 Live Takeover |

### 5.4 早期验证判据（Charter Exit Criteria）

在进入大规模推广或商业化投入前，Sahasra 必须通过以下四项工程与用户事实检验：

1. **真实跨 Agent 闭环**：Claude Code 与 Codex 均可零改造通过 MCP 接入 `sahasrad`，在独立 Enclave 下完成“Browser + CLI”联合任务。
2. **并发稳态与可观测验证**：在一台常规 16GB–32GB 开发机上，开启 RAM Governor 预算约束并同时运行多并发 Swarm，无宿主机卡死或不可控 OOM，且能在 Control Deck 内 1 秒内定位并原地接管异常 Hand。
3. **可复现 Benchmark Gate**：输出公开可复现的基准测试报告，量化对比 `full`（Chromium）与 `eco`（Obscura / Moli / Lightpanda）的启动时延、RSS 内存曲线、页面兼容性通过率与 AXTree Diff Token 压缩比。
4. **诚实安全基线验收**：明确通过 L1/L2 审计测试、高敏 Enclave 多光标安全锁测试及 `strict_isolation` 缓存绕过测试，且文档与实际安全边界零偏差。
