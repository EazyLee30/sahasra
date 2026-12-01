# Sahasra（千手）技术选型与架构决策记录（ADRs）

> **文档编号**：`docs/03-tech-stack-and-adrs.md`  
> **适用对象**：Sahasra 核心开发者、架构评审与外部贡献者  
> **状态**：Baseline v1.0（2026-12-01）  
> **关联定位**：`SAHASRA — The Agent Runtime for the Web. One mind. A thousand hands. Local-first. Multi-engine. Agent-agnostic.`  
> **事实标注约定**：文中以 `[Verified]` 标注经本地实测或 2026-12-01 公开生态核验的事实；以 `[Pending POC]` 标注需在对应 Phase 通过实机基准门禁（Benchmark Gate）验证的假设与指标；以 `[Assumption]` 标注基于产品阶段做出的工程前置假设。

---

## 1. 选型原则与环境基线

### 1.1 五大核心选型原则

Sahasra 的定位不是“又一款 Chromium 套壳 AI 浏览器”，而是面向所有外部 Agent（Claude Code、Codex、OpenClaw、自定义编排器）的**本地优先执行基础设施（Local-first Agent Runtime & Control Plane）**。所有技术选型服从以下五条硬性约束：

1. **个人 / 小团队高杠杆（Solo-Feasible Leverage）**  
   MVP 阶段必须能由具备 Rust + Tauri 实战经验（如 XFXCode）的个人开发者在 6–12 周内跑通端到端闭环。任何会引入沉重构建链、脆弱底层维护成本（如 Fork Chromium、自研浏览器排版引擎、从零手写桌面渲染器）的方案一律否决。
2. **零 GC 与高并发内存可控（Predictable Resource Control）**  
   `sahasrad` 作为常驻 Runtime Supervisor / Control Plane，需要同时监督数十个 Browser Hand 与 CLI Hand、复用代理连接、转发高频 DOM/AXTree Diff 与实时视口流。核心控制平面必须无 GC 停顿、内存占用可精确预算、支持优雅退让与休眠回收。
3. **许可证洁净与商业化就绪（License Hygiene for Open-Core）**  
   核心 Workspace 严格采用宽松开源协议（`MIT` / `Apache-2.0` / `BSD` 系列），坚决避免强传染性协议（`AGPL`、`GPL`、`SSPL`）进入编译依赖树，为后续 **Community（开源）→ Pro（买断）→ Team（订阅）→ Cloud（按量）** 的 Open-Core 演进保留完整法务自由度。
4. **跨平台可移植性与诚实的 OS 边界（Pragmatic Portability）**  
   macOS Apple Silicon 为首选开发与个人使用桌面环境，Linux 为一等服务器/CI/容器目标；对于操作系统内核级差异（如文件系统 CoW、网络隔离、Keychain），架构必须显式分层建模，**绝不跨平台虚构无法落地的强安全承诺**。
5. **优先复用成熟协议与组件，只把研发预算花在差异化壁垒上**  
   依据竞品与差异化评估，Sahasra 的核心壁垒在于**浏览器 + CLI 统一执行环境、跨 Agent Swarm 编排、可视化多光标与人工接管（Swarm Grid）、全局资源预算调度、语义级多窗口同步**，而非重造标准网络栈、MCP 协议帧解析或自建浏览器内核。

---

### 1.2 已验证本地开发工具链基线（2026-12-01）`[Verified]`

| 维度 | 已验证版本 / 规格 | 说明与基线约束 |
| :--- | :--- | :--- |
| **宿主操作系统** | `macOS 27.0.1` (`Build 26A434`), Apple Silicon (`arm64`) | 主力开发与桌面 Control Deck 验证环境 |
| **Rust 工具链** | `rustc 1.94.1 (e408947bf 2026-03-25)` / `cargo 1.94.1` | 完整支持 **Rust 2024 Edition**，定为 Workspace MSRV 基线 |
| **JavaScript / 前端运行时** | `node v24.15.0`、`bun 1.3.11` | 用于 `apps/sahasra-desk`（Tauri v2 前端）构建与包管理 |
| **代码仓库** | `EazyLee30/sahasra`（私有，`main` 分支） | Monorepo Cargo Workspace + `apps/sahasra-desk` |
| **开发者背景** | Rust + Tauri（XFXCode 项目实战经验） | Tauri v2 + React + TypeScript 具备零冷启动学习曲线优势 |

---

### 1.3 目标支持平台与系统能力矩阵

| 平台 | 支持等级 | 定位场景 | 本地 IPC | 文件系统 CoW | OS 凭据库 | 网络隔离上限 | 桌面 WebView |
| :--- | :--- | :--- | :--- | :--- | :--- | :--- | :--- |
| **macOS (`arm64`)** | **Tier 1（MVP 主开发平台）** | 开发者桌面、人机协作、Swarm Grid、Takeover | Unix Domain Socket (`0600`) | APFS `clonefile(2)`（目录原子级 CoW） | macOS Keychain | L1 应用代理 + L2 协议审计（原生内核 L3 需 Apple Network Extension 审批，可用 L3 容器替代，见 ADR-007） | WKWebView（系统内置） |
| **Linux (`x86_64` / `arm64`)** | **Tier 1（一等 Server / CI 目标）** | Headless Swarm 服务器、CI、自托管、Enclave 强隔离 | Unix Domain Socket (`0600`) | Btrfs / XFS / bcachefs `FICLONE`（按文件 CoW；ext4 降级常规复制） | Secret Service (`libsecret`) / Kernel Keyutils | L1 + L2 + **L3 原生内核隔离**（Network Namespace + `nftables`）与 L3 容器 | WebKitGTK（桌面端可选；服务端仅运行 `sahasrad` + `sahasra-cli`） |
| **Windows (`x86_64` / `arm64`)** | **Tier 2（Post-MVP 评估）** | 商业化扩展桌面用户 | Named Pipe / Loopback TCP + Token | ReFS（NTFS 降级常规复制） | Windows Credential Manager | L1 + L2（原生内核 L3 需 WFP 驱动，高运维门槛） | WebView2 |

---

## 2. 全栈技术选型总览矩阵

### 2.1 Cargo Workspace 分层与依赖拓扑

为避免“大泥球守护进程”，Sahasra 采用单仓库多 Crate 分层设计，严格保持依赖单向无环：

```mermaid
flowchart TD
    Core["sahasra-core\n领域模型 / TOML Schema / 策略引擎 / 错误类型"]
    Proto["sahasra-proto\nBrowserDriver trait / 轻量 CDP & BiDi / AXTree Delta / 宏"]
    Vault["sahasra-vault\nSQLite WAL (sqlx) / Keyring / 加密迁移快照"]
    Net["sahasra-net\nLoopback 代理复用器 / GeoIP 预检 / 资产缓存 / OS 隔离适配"]
    Runtime["sahasra-runtime\n多引擎进程监督 / CoW 克隆 / 休眠 / RAM 预算调度"]
    Swarm["sahasra-swarm\nSwarm 并发调度 / petgraph DAG / Multi-Cursor 广播总线"]
    Daemon["sahasrad\nRuntime Supervisor (UDS + Axum HTTP/WS + rmcp MCP)"]
    Cli["sahasra-cli\n单文件 CLI + Ratatui TUI (sahasra top)"]
    Desk["apps/sahasra-desk\nTauri v2 + React + TS 控制中心与 Swarm Grid"]

    Proto --> Core
    Vault --> Core
    Net --> Core
    Runtime --> Core
    Runtime --> Proto
    Runtime --> Vault
    Runtime --> Net
    Swarm --> Core
    Swarm --> Runtime
    Daemon --> Core
    Daemon --> Runtime
    Daemon --> Swarm
    Daemon --> Vault
    Daemon --> Net
    Cli --> Core
    Desk -. "UDS / Local WS / ts-rs 类型" .-> Daemon
```

---

### 2.2 16 大核心子系统技术选型矩阵

> 注：表中许可证均经 `crates.io` / 官方仓库核验 `[Verified]`；凡涉及运行时性能与兼容性上限者，归入第 5.6 节基准门禁列表 `[Pending POC]`。

| # | 子系统 | 主选方案 | 备选方案 | 核心 Crate / 包 | 许可证 | 所属 Workspace Crate | 选型理由与分阶段落地 |
| :-: | :--- | :--- | :--- | :--- | :--- | :--- | :--- |
| 1 | **语言与 Edition** | **Rust 2024 Edition**（MSRV `1.94.1`） | Go / Zig / TypeScript | `rustc 1.94.1`, `serde`, `thiserror`, `toml` | `MIT OR Apache-2.0` | 全 Workspace | 零 GC 内存可预测、与 Tauri v2 同栈共享模型、Rust 2024 原生异步闭包与更严谨借用规则提升工程表达力。 |
| 2 | **异步运行时与进程监督** | **Tokio 多线程运行时 + 自研 Supervisor 状态机** | `async-std` / `smol` / 外部 `supervisord` | `tokio`, `tokio-util` (`CancellationToken`, `TaskTracker`) | `MIT` | `sahasra-runtime`, `sahasrad` | 生态事实标准；`tokio::process::Command` + `kill_on_drop` + 进程组回收，精准掌控浏览器与 CLI 子进程生命周期（Phase 1）。 |
| 3 | **本地 IPC 与控制平面服务** | **Unix Domain Socket + Axum 0.8（HTTP/1.1 + WebSocket）** | gRPC (`tonic`) / 自定义裸二进制 RPC | `axum` (`0.8+`), `hyper` (`1.x`), `tower`, `tower-http` | `MIT` | `sahasrad`, `sahasra-cli` | Axum 0.8 原生支持 `axum::serve(UnixListener, app)` 及 `UCred` 同用户鉴权 `[Verified]`；同时天然承载 REST 控制面与高频 WS 遥测流（Phase 1）。 |
| 4 | **浏览器控制协议与驱动抽象** | **统一 `BrowserDriver` trait + `sahasra-proto` 轻量原生 CDP 客户端**（Phase 1 可选 `agent-browser` 对照适配） | `chromey`（原 `chromiumoxide` v3）/ Playwright Node Driver | `tokio-tungstenite`, `serde_json`, `url` | `MIT` / `MIT OR Apache-2.0` | `sahasra-proto` | 仅强类型封装约 20 个核心 CDP 方法 + `Page.startScreencast` + AXTree 压缩，避开 `chromey` 重编译与 Chrome 更新导致的枚举反序列化漂移 `[Verified]`，保留长期控制权（详见 ADR-002）。 |
| 5 | **浏览器引擎矩阵** | **Full：Chromium（按需发现/拉取）；Eco（Phase 5 实测择优）：Obscura / Moli / 外部 Lightpanda** | 单一 Chromium / 仅绑定 Lightpanda | 进程外二进制（`chromium`, `obscura`, `moli`, `lightpanda`, 后置 `camoufox`） | Chromium 源码 `BSD-3-Clause`（CfT 受 Google ToS 约束）；Obscura `Apache-2.0`；Moli `MIT OR Apache-2.0`；Lightpanda `AGPL-3.0-only`；Camoufox `MPL-2.0` | `sahasra-runtime`, `sahasra-proto` | Phase 1 仅锁定 Chromium 快速交付；Phase 5 通过统一 `BrowserDriver` 接入轻量 Eco 引擎，并以进程外边界隔离 AGPL 与 Google ToS 风险（详见第 3 节）。 |
| 6 | **MCP 协议接入** | **官方 Rust MCP SDK (`rmcp`)**（同时提供 Stdio 与 Streamable HTTP 传输） | 自写 JSON-RPC 2.0 封装 / Node MCP 桥接 | `rmcp`（`server`, `transport-io`, `transport-streamable-http-server`）, `schemars` | `Apache-2.0` (`rmcp`) / `MIT` (`schemars`) | `sahasrad`, `sahasra-cli` | `modelcontextprotocol/rust-sdk` 官方维护 `[Verified]`；`sahasra mcp` 用 Stdio 对接 Claude Code/Codex，`sahasrad` 用 Streamable HTTP 支持多客户端并发连接（Phase 2）。 |
| 7 | **Swarm 并发与 DAG 编排** | **`petgraph` 有向无环图 + Tokio `Semaphore` 预算控制 + `broadcast` 事件总线** | 手写拓扑排序 / Temporal / 外部工作流引擎 | `petgraph`, `tokio::sync` (`Semaphore`, `broadcast`, `watch`), `dashmap` | `MIT OR Apache-2.0` / `MIT` | `sahasra-swarm` | `petgraph` 提供成熟环检测（`is_cyclic_directed`）与拓扑执行 `[Verified]`；零外部服务依赖，轻量嵌入 `sahasrad`，无缝混合 Browser Hand 与 CLI Hand 节点（Phase 2 & 4）。 |
| 8 | **状态持久化与会话快照** | **SQLite WAL 模式 + `sqlx`（编译期/离线校验）** | `rusqlite` / Redb / RocksDB / PostgreSQL | `sqlx` (`sqlite`, `runtime-tokio`, `migrate`) | `MIT OR Apache-2.0` | `sahasra-vault` | 单文件零运维、WAL 模式支持高并发读 + 顺序写，完整事务保证 Task Checkpoint、Enclave 元数据、审计日志与迁移快照一致性（Phase 1）。 |
| 9 | **凭据存储与静态加密** | **OS 原生 Keychain (`keyring`) + 本地快照 AEAD 加密 (`chacha20poly1305`)** | 明文 TOML/SQLite / HashiCorp Vault / `ring` | `keyring`, `chacha20poly1305`, `argon2`, `zeroize` | `MIT OR Apache-2.0` | `sahasra-vault` | 代理密码、TOTP 密钥与主加密密钥（KEK）不落明文磁盘；会话迁移包（Cookie/Storage）经 ChaCha20-Poly1305 加密后持久化（Phase 1/6）。 |
| 10 | **网络代理复用器与 DNS** | **`hyper` 1.x 本地 HTTP/CONNECT 代理 + SOCKS5 客户端 + `hickory-resolver` 异步 DNS** | 嵌入 Clash/Mihomo（GPLv3 风险！）/ 依赖系统全局代理 | `hyper` (`1.x`), `rustls`, `tokio-socks`, `hickory-resolver`, `reqwest` | `MIT` / `MIT OR Apache-2.0` / `Apache-2.0 OR MIT OR ISC` | `sahasra-net` | 规避代理内核常见的 GPL 许可证污染；每个 Enclave 绑定独立 loopback 端口或认证凭据，实现浏览器与终端 `sahasra exec` 统一流量路由、审计与预检（Phase 6，基础配置 Phase 1 预留）。 |
| 11 | **系统资源监控与预算调度** | **`sysinfo` 跨平台进程树采集 + OS 原生补充（macOS `rusage`/footprint、Linux `/proc`）** | 定时调用 `ps` 子进程 / 纯估算 | `sysinfo` | `MIT` | `sahasra-runtime` | 采集宿主总内存压力与每个 Hand 进程树真实 RSS/CPU，驱动全局 RAM 预算池、空闲休眠回收与背压排队（Phase 2）。 |
| 12 | **文件系统 CoW 克隆** | **macOS APFS `clonefile` / Linux `FICLONE`（`reflink-copy` + `clonetree`）+ 常规复制降级** | 每次完整深拷贝数百 MB Profile / OverlayFS（需 root） | `reflink-copy`, `clonetree`, `tempfile` | `MIT OR Apache-2.0` (`reflink-copy`) / `MIT` (`clonetree`) | `sahasra-runtime` | 零额外磁盘占用瞬间分叉 Enclave 临时 Profile；在 macOS APFS 走原子目录克隆，在 Linux Btrfs/XFS 走逐文件 `FICLONE`，ext4 自动降级（Phase 1/2）。 |
| 13 | **CLI 与终端仪表盘（TUI）** | **`clap` v4 + `ratatui` + `crossterm`** | `argh` / 纯文本表格输出 | `clap` (`derive`), `ratatui`, `crossterm` | `MIT OR Apache-2.0` (`clap`) / `MIT` (`ratatui`, `crossterm`) | `sahasra-cli` | 单静态二进制覆盖 `start` / `hand` / `swarm` / `top` / `takeover` / `resume` / `mcp` / `exec`；`sahasra top` 在 SSH 与纯终端工作流下即刻提供类 `htop` 的 Swarm 监控体验（Phase 1/2）。 |
| 14 | **桌面控制中心与实时画面流** | **Tauri v2（`tray-icon`）+ React 19 + TypeScript + Tailwind + CDP Screencast（WS 二进制 JPEG/WebP + Canvas 叠加层）** | GPUI / Electron / WebRTC 全量编码 | `tauri` (`2.x`, `tray-icon`), `react`, `tailwindcss`, `zustand` | `MIT OR Apache-2.0` (`tauri`) / `MIT`（前端栈） | `apps/sahasra-desk` | 复用开发者既有 Rust+Tauri 经验；安装包体积极小、内存远低于 Electron；仅在 Observe / Takeover 态按需开启低帧率 Screencast，避免无谓 CPU/GPU 浪费（Phase 3，详见 ADR-005）。 |
| 15 | **结构化日志与可观测性** | **`tracing` + `tracing-subscriber` + 滚动文件 + 脱敏 Layer** | `log` + `env_logger` / 重量级 OTel Collector | `tracing`, `tracing-subscriber`, `tracing-appender` | `MIT` | 全 Workspace | 异步 Span 完美贯穿 Tokio 任务、Swarm 节点、CDP 调用与代理连接；支持 `--json` 输出和后续无缝桥接 OpenTelemetry（Phase 1）。 |
| 16 | **测试、Schema 共享与合规工具** | **`cargo-nextest` + `cargo-deny` + `ts-rs` + `schemars` + `utoipa`（可选）** | 默认 `cargo test` / 手动同步 TS 类型 | `ts-rs`, `schemars`, `utoipa`, `insta`, `wiremock` | `MIT` / `MIT OR Apache-2.0` | CI & 开发工具链 | Rust 领域模型作为单一事实源自动生成 TS 接口与 JSON Schema；`cargo-deny` 在每次 PR 拦截违规协议与 CVE（Phase 1 建仓即启用）。 |

---

## 3. 浏览器引擎评估矩阵与许可证合规分析

### 3.1 候选浏览器引擎深度对比

Sahasra 坚决不在引擎层“押注单一项目”，而是通过 `sahasra-proto` 中的可插拔 `BrowserDriver` trait 抽象引擎差异，并将引擎划分为 **Full Engine（完整渲染与交互兼容）** 与 **Eco Engine（轻量高并发结构化执行）** 两类。

| 评估维度 | **Chromium**（Full 默认） | **Obscura**（Eco 首选评估） | **Moli**（Eco 并行评估） | **Lightpanda**（Eco 可选兼容） | **Camoufox**（Post-MVP 可选） |
| :--- | :--- | :--- | :--- | :--- | :--- |
| **上游仓库与语言** | Chromium Project（C++ / Blink / V8）`[Verified]` | `h4ckf0r0day/obscura`（Rust + 嵌入 V8 / `deno_core`）`[Verified]` | `lexmount/moli`（Rust：`html5ever` + V8 + Servo `Stylo` + `Taffy`/`Parley` + `Vello CPU`）`[Verified]` | `lightpanda-io/browser`（Zig，自研 DOM + JS 执行）`[Verified]` | `daijro/camoufox`（Firefox C++ Fork + Juggler 补丁）`[Verified]` |
| **开源协议** | 源码主协议 **`BSD-3-Clause`**（含第三方开源组件）；**注意**：Google 官方预编译 **Chrome for Testing (CfT)** 二进制受 Google ToS 约束，非自由二次分发 `[Verified]` | **`Apache-2.0`**（商业友好）`[Verified]` | **`MIT OR Apache-2.0`**（商业友好）`[Verified]` | **`AGPL-3.0-only`**（强网络传染 Copyleft；另提供付费 Self-Hosted 商业授权）`[Verified]` | 浏览器核心 **`MPL-2.0`**（文件级弱 Copyleft）；外围启动器 `MIT` `[Verified]` |
| **控制协议** | 原生完整 **CDP**（+ WebDriver BiDi）`[Verified]` | **CDP**（`obscura serve`）+ 内置 MCP `[Verified]` | **CDP** + WebDriver Classic + **WebDriver BiDi** `[Verified]` | **CDP** 子集（服务化模式）`[Verified]` | **WebDriver BiDi** / Playwright Firefox Juggler 通道 `[Verified]` |
| **视觉渲染与人工接管** | 完整像素渲染、Headed 窗口、CDP `Page.startScreencast`、原生人工接管 | 支持按需光栅化截图 / PDF，但非面向完整人工 GUI 交互 `[Verified]` | 结构优先（Structure-First），默认跳过绘制，按需软件渲染截图/PDF `[Verified]` | 刻意剥离 CSS 排版绘制、GPU 合成与图像解码，**不支持视觉渲染与直接接管** `[Verified]` | 完整 Firefox 渲染引擎，支持 Headed 交互 |
| **资源占用与启动速度** | 重（典型单实例 150–400MB+ RAM，启动数百 ms 至 1s+）`[Pending POC]` | 宣称 ~30–40MB RAM、近瞬时启动（**必须经 Benchmark Gate 实测**）`[Pending POC]` | 宣称约 Headless Chrome 的 1/7–1/10 内存（**必须经 Benchmark Gate 实测**）`[Pending POC]` | 宣称极低内存与毫秒级冷启动（**必须经 Benchmark Gate 实测**）`[Pending POC]` | 与标准 Firefox 相当（中等偏重，数百 MB RAM）`[Pending POC]` |
| **现代 SPA 兼容性** | **行业标杆（~100%）**，完整 Web API / OAuth / Canvas / WebGL | 新兴独立内核，对复杂 React/Next.js、WebCrypto、Shadow DOM、长链 OAuth 兼容性**待实测** `[Pending POC]` | 强调高兼容（含 IndexedDB / Wasm / iframe / Web Workers），但工程成熟度与边界 Bug **待实测** `[Pending POC]` | 已发布 1.0，适合文档/检索/常规 JS 站点，复杂交互 SPA 存在 Web API 缺口 `[Pending POC]` | 高（基于 Firefox Gecko），侧重指纹与反自动化测试场景 |
| **Sahasra 接入定位** | **Phase 1 唯一必选主引擎**（Full Engine 基石） | **Phase 5 Eco 引擎第一优先 POC**（Apache-2.0 + Rust 生态同构） | **Phase 5 Eco 引擎第二优先 POC**（MIT/Apache-2.0 + CDP/BiDi 双协议） | **Phase 5 进程外可选适配**（仅 BYOB，不捆绑分发） | **Post-MVP（Phase 6+）可选驱动**（不作为核心卖点承诺） |

> **工程务实性声明（Benchmark Gate 约束）**：网络资料或上游宣传中关于 Eco 引擎“100ms 启动”“固定 30MB 内存”“相比全量 DOM 节省 80%–90% Token”“休眠 0MB”等数据，在 Sahasra 文档中**一律视为待实测指标（`[Pending POC]`）**，不得直接写为产品 SLA。Phase 5 准入门槛必须通过至少 20 个真实高频站点（文档站、GitHub、Linear/Jira 类 SPA、电商搜索、登录流）的兼容性与 RSS/P95 启动耗时回归基准测试。

---

### 3.2 Lightpanda `AGPL-3.0-only` 许可证传染风险与隔离架构

Lightpanda 是目前曝光度最高的轻量无头引擎之一，但其采用 **`AGPL-3.0-only`**（无 `OR` 宽松选项），对 Sahasra 的长期 Open-Core 与商业化存在实质法务风险，必须在架构设计阶段彻底切断传染路径。

#### 3.2.1 风险面拆解（按商业化形态）

| 场景 | 若发生不当集成的后果 | 合规红线 |
| :--- | :--- | :--- |
| **直接静态链接 / FFI 绑定 / 合并源码** | `sahasrad` 构成 AGPL 衍生作品，整个闭源商业版本必须按 AGPL-3.0 开源 | **严禁**任何形式的源码引入、静态/动态库链接或 Zig-Rust FFI 绑定 |
| **将 Lightpanda 二进制打包进商业安装包分发** | 触发 GPL/AGPL 分发条款（须提供对应源码及安装信息），且与闭源 Pro/Team 客户端合并分发存在“组合作品（Combined Work）”争议 | **严禁**在 Sahasra 安装包、Docker 商业镜像或发行版 Release 中捆绑 Lightpanda 二进制 |
| **Sahasra Cloud（SaaS）托管运行修改版或深度耦合版 Lightpanda** | **AGPL 第 13 条网络交互条款**直接触发：凡通过网络与修改版 AGPL 服务交互的用户均有权索取完整对应源码 | Cloud 托管默认**仅使用 Apache-2.0 / MIT 引擎（Chromium / Obscura / Moli）**；若客户确需云端 Lightpanda，**必须采购 Lightpanda 官方 Self-Hosted Commercial License** |

#### 3.2.2 Sahasra 的四重隔离架构（BYOB + 协议边界）

为了在不承担 AGPL 传染风险的前提下，依然让本地已安装 Lightpanda 的社区用户顺畅使用它，Sahasra 实施严格的**四重隔离**：

1. **标准协议边界（Arms-Length IPC）**：`sahasra-proto` 仅通过公开、通用的 **Chrome DevTools Protocol（WebSocket + JSON-RPC）** 与外部引擎进程通信——与驱动 Chromium、Obscura、Moli 使用同一套标准协议，不依赖 Lightpanda 任何私有内部数据结构或源码头文件。
2. **进程外独立执行（Process Isolation）**：Lightpanda 仅作为用户机器上独立的操作系统子进程启动（或由用户预先启动后通过 `--cdp-url` 连接），与 `sahasrad` 无共享内存、无动态链接。
3. **BYOB（Bring Your Own Binary）发现模式**：Sahasra **不内嵌、不二次分发** Lightpanda 二进制。`sahasra-runtime` 仅通过 `$PATH` 探测或用户显式配置 `engine_binary = "/path/to/lightpanda"` 发现用户自行安装的二进制，并在首次启用时在 CLI/UI 明确展示该外部引擎受 `AGPL-3.0-only` 约束的告知提示。
4. **独立 Feature / 插件边界**：Lightpanda 专属的进程启动参数适配器隔离在单独模块（如 `sahasra-runtime` 的可选 feature `driver-lightpanda-external`）中，仅包含不超过数十行的命令行参数拼装，确保商业发行版可以零成本完全关闭该适配器。

#### 3.2.3 Chromium / Chrome for Testing（CfT）的分发合规补充

尽管 Chromium 源码主体采用 `BSD-3-Clause`，但经核验 `[Verified]`，Google 官方预编译发布的 **Chrome for Testing (CfT)** 二进制受 Google 软件服务条款约束，不允许商业软件直接将其打包进自身安装包二次分发。因此 Sahasra 对 Chromium 采取同样的**零捆绑策略**：
- **优先发现**：自动检测用户本机已安装的 Chrome / Chromium / Edge / 系统 Chrome for Testing。
- **按需客户端直拉**：提供 `sahasra engine install chromium` 辅助命令，在用户本机直接从上游官方发布清单下载 CfT 或开源 Chromium 构建至 `~/.sahasra/engines/`，不经过 Sahasra 服务端镜像转包。

---

### 3.3 `cargo-deny` 自动化许可证门禁策略

在仓库根目录配置 `deny.toml`，纳入每一条 PR 的 CI 强制门禁，确保 Rust 依赖树（含传递依赖）零 Copyleft 污染：

```toml
# deny.toml (Workspace 根目录，Phase 1 建仓即强制生效)
[graph]
all-features = true

[advisories]
version = 2
yanked = "deny"
# 已知 CVE 安全漏洞阻断合并
vulnerability = "deny"
unmaintained = "workspace"

[licenses]
version = 2
confidence-threshold = 0.85
# 严格白名单：仅允许商业友好的宽松开源协议
allow = [
    "MIT",
    "Apache-2.0",
    "Apache-2.0 WITH LLVM-exception",
    "BSD-2-Clause",
    "BSD-3-Clause",
    "ISC",
    "Zlib",
    "Unicode-3.0",
    "CC0-1.0",
    "BSL-1.0", # Boost Software License 1.0（宽松协议，注意区别于 Business Source License BUSL-1.1）
]
# 显式拒绝任何 Copyleft / 源码可用限制性协议进入依赖树
# 注：未在 allow 列表中的协议（包括 AGPL-3.0-only、GPL-*、LGPL-*、SSPL-1.0、BUSL-1.1、MPL-2.0）默认全部 deny；
# 若确需引入单个 MPL-2.0 传递依赖，必须通过 [[licenses.exceptions]] 人工评审记录理由。

[bans]
multiple-versions = "warn"
wildcards = "deny"
deny = [
    # 禁止意外引入 OpenSSL C 绑定（统一使用纯 Rust rustls，降低跨平台构建与许可证复杂度）
    { name = "openssl-sys", reason = "统一使用 rustls 以保证跨平台静态构建与单一 TLS 栈" },
]

[sources]
unknown-registry = "deny"
unknown-git = "deny"
allow-registry = ["https://github.com/rust-lang/crates.io-index"]
```

---

## 4. 核心架构决策记录（ADR-001 至 ADR-008）

### ADR-001：系统定位为本地 Runtime Supervisor / Control Plane（非浏览器 Fork、非 Hypervisor）

- **Status**：Accepted  
- **Phase**：Phase 1（全局架构总纲）  
- **Scope**：`sahasrad`、整体产品与代码边界

#### Context（背景与冲突）
早期架构构想中曾将 `sahasrad` 描述为“Browser Hypervisor”，同时也面临外部误解为“又一款套壳 AI 浏览器（类似 Arc / Dia / BrowserOS 桌面浏览形态）”。如果沿用“浏览器 Fork”路线，个人/小团队将被卷入 C++/Blink 编译、安全补丁同步与渲染崩溃维护的无底洞；而滥用“Hypervisor”术语会向基础设施工程师传递“提供硬件虚拟化/内核级强隔离”的错误预期，导致架构评审失焦。

#### Decision（决策）
1. **产品与工程边界**：Sahasra 明确定义为 **Local-first Agent Runtime（本地优先智能体运行时）**；`sahasrad` 准确命名为 **Runtime Supervisor / Control Plane**。
2. **零浏览器内核 Fork**：绝不维护自编译 Chromium/Firefox 分支，仅通过标准协议（CDP / WebDriver BiDi）监督与编排外部浏览器进程及本地 CLI 进程。
3. **Hand 抽象可扩展**：Browser Hand 是 Sahasra 的第一种执行手（Hand），领域模型从 Day 1 预留 `HandKind`（`Browser` / `Cli` / 未来 `Api` / `Desktop` / `Mcp`），面向所有外部 Agent（Claude Code、Codex、OpenClaw 等）提供中立公共基础设施，不做内嵌聊天机器人。

#### Alternatives Considered（备选对比）

| 选项 | 描述 | 优缺点评估 | 结论 |
| :--- | :--- | :--- | :--- |
| **A. Runtime Supervisor / Control Plane（主选）** | 常驻 Rust 守护进程通过协议监督外部浏览器与 CLI 进程 | 研发杠杆最高、多引擎可插拔、无内核维护债、可无缝对接任意 Agent | **采纳** |
| **B. Fork Chromium 打造专属 AI 浏览器** | 类似 Electron/Brave/ego 路线维护定制 Chromium | 可深度魔改 UI 与指纹，但 C++ 编译链动辄数小时、安全补丁跟进成本远超小团队承受极限 | 否决 |
| **C. 构建真正微虚机 Hypervisor（Firecracker / Virtualization.framework）** | 每个 Hand 跑独立 Guest OS VM | 隔离极强，但内存开销、macOS GPU/GUI 人工接管复杂度与冷启动延迟均违背本地桌面高频交互定位 | 否决（仅作为 Phase 6+ L3 可选强隔离扩展） |

#### Consequences & Trade-offs（影响与代价）
- **正面影响**：Phase 1 两周内即可交付可用的 Daemon + Chromium Supervisor；彻底隔离上游浏览器内核升级风险；与所有 Coding Agent 形成互补而非竞争。
- **代价与缓解**：无法像自研浏览器内核那样直接篡改渲染管线内部状态（例如无法无损冻结 V8 堆并跨内核热迁）；通过 **ADR-003 的正交模型与诚实迁移语义**，以及 **CDP Screencast + 输入事件代理** 满足人工接管需求。

#### Revisit Trigger（复审条件）
- 当 Chromium / 主流生态引擎彻底废弃远程 CDP 控制能力且 WebDriver BiDi 无法覆盖人工接管/画面流需求时；
- 或当团队规模 > 10 名专职内核工程师且客户明确愿为深度定制浏览器内核付费时。

---

### ADR-002：MVP 浏览器控制层决策——`BrowserDriver` 抽象与轻量原生 CDP 客户端

- **Status**：Accepted  
- **Phase**：Phase 1（落地）、Phase 5（扩展多引擎）  
- **Scope**：`sahasra-proto`、`sahasra-runtime`

#### Context（背景与冲突）
`vercel-labs/agent-browser`（Rust + Apache-2.0 `[Verified]`）已经实现了高性能 CLI + 后台 Daemon + CDP + 紧凑 AXTree Ref（`@e1`）+ Lightpanda 引擎切换。Sahasra 在 Phase 1 面临关键抉择：
1. 若直接把 `agent-browser` 当作底层 Worker 包装，Phase 1 可极速起步，但会引入**双守护进程管理冲突**（`sahasrad` 管 `agent-browser` daemon，再管 Chromium），且在 Phase 3（实时 CDP `Page.startScreencast` 画面流、亚百毫秒级虚拟光标坐标采集、人工键盘鼠标无缝接管）、Phase 4（Enclave 级代理路由与生命周期休眠）与 Phase 6（语义级多窗口同步）时，会受限于 `agent-browser` 的 CLI 命令边界，最终仍需重写。
2. 若引入重型 Rust CDP 绑定 `chromiumoxide` / `chromey`（v3），经核验 `[Verified]` 其基于完整 `.pdl` 协议代码生成，存在**编译耗时长**及**Chrome 升级导致 CDP 枚举反序列化报错（schema drift）**的历史痛点。

#### Decision（决策）
采取**“统一 `BrowserDriver` Trait + 轻量原生 CDP 核心 + 可选对照适配”**的落地策略：

1. **Day 1 定义引擎无关的 `BrowserDriver` Trait**（位于 `sahasra-proto`）：
   ```rust
   #[async_trait]
   pub trait BrowserDriver: Send + Sync {
       async fn navigate(&self, url: &str) -> Result<NavResult>;
       async fn snapshot(&self, opts: SnapshotOpts) -> Result<AxSnapshot>; // 产出 @h3:e14 短句柄与 Delta
       async fn execute(&self, action: HandAction) -> Result<ActionReceipt>;
       async fn execute_batch(&self, actions: Vec<HandAction>) -> Result<Vec<ActionReceipt>>;
       async fn start_screencast(&self, opts: ScreencastOpts) -> Result<FrameStream>; // Eco 引擎返回 Unsupported
       async fn dispatch_human_input(&self, input: HumanInputEvent) -> Result<()>;
       async fn export_state(&self) -> Result<PortableSessionState>; // Cookies + localStorage
       async fn import_state(&self, state: &PortableSessionState) -> Result<()>;
       fn capabilities(&self) -> DriverCapabilities;
   }
   ```
2. **Phase 1 主路径：自研精简 `CdpDriver`（薄协议层，约 600–1,000 行核心 Rust 代码）**：
   - 基于 `tokio-tungstenite` + `serde_json::Value` 与手写精简强类型 DTO，**只绑定 Sahasra 真正需要的 ~20 个稳定 CDP 域方法**（`Target.*`、`Page.navigate` / `Page.startScreencast` / `Page.captureScreenshot`、`Accessibility.getFullAXTree`、`DOM.*`、`Runtime.evaluate`、`Input.dispatchMouseEvent` / `dispatchKeyEvent`、`Network.getCookies` / `setCookies` / `setExtraHTTPHeaders`、`Emulation.*`）。
   - 对未知事件字段使用 `#[serde(default)]` 宽松解析，从根源免疫 Chrome 版本迭代引发的 schema drift 崩溃。
   - 借鉴 `agent-browser` 的紧凑 AXTree 压缩与 `@h<id>:e<idx>` 短句柄设计（外加 Sahasra 独有的 `--diff` 增量快照与批量宏执行）。
3. **可选逃生舱与基准对照（非主路径依赖）**：
   - 在 Phase 1 基准测试中，可将本机 `agent-browser` 作为外部对标基线（比较 AXTree 压缩率、单步延迟与 Token 消耗），必要时通过可选 feature 提供薄 CLI Adapter 用于对照验证，但**不把 `agent-browser` 设为 `sahasrad` 生产运行时依赖**。
4. **Phase 5 多引擎自然复用**：Obscura、Moli、Lightpanda 均原生暴露标准 CDP 端点 `[Verified]`，可直接复用 `CdpDriver` 核心并仅覆写 `DriverCapabilities` 能力探测矩阵（如是否支持 `Page.startScreencast`、完整 `Accessibility` 域、WebDriver BiDi 扩展）。

#### Alternatives Considered（备选对比）

| 选项 | Phase 1 速度 | Phase 3–6 控制权（接管/画面流/多光标） | 编译与维护成本 | 结论 |
| :--- | :--- | :--- | :--- | :--- |
| **A. 自研薄 CDP 客户端 + `BrowserDriver` trait（主选）** | 快（3–5 天完成核心 20 个 CDP 方法） | **完全掌控**（零双 Daemon 冲突，原生 Screencast & 坐标遥测） | 低（无 `.pdl` 巨量代码生成，免疫 schema drift） | **采纳** |
| **B. 包装 `vercel-labs/agent-browser` 为主 Worker** | 极快（1–2 天） | **低**（受限 CLI 边界，无法透传高频 Screencast 帧与细粒度人工输入，且与最大直接竞品强耦合） | 中（双 Daemon 进程泄漏与版本升级破坏风险） | 仅作基准对标，不作主驱动 |
| **C. 引入 `chromey`（原 `chromiumoxide` v3）** | 较快 | 高 | **高**（全量 PDL 代码生成拖慢编译，且上游更新存在反序列化兼容风险 `[Verified]`） | 否决 |
| **D. 桥接 Playwright Node.js Driver** | 较快 | 中高 | **高**（需捆绑 Node 运行时，违背单文件纯 Rust Daemon 原则与内存预算目标） | 否决 |

#### Consequences & Trade-offs（影响与代价）
- **正面影响**：彻底掌握 CDP 原始事件流，使 Phase 3 的 Swarm Grid 实时视口与零重启人工接管水到渠成；Phase 5 接入 Obscura/Moli/Lightpanda 时协议层复用度极高；构建速度与二进制体积保持精简。
- **代价与缓解**：需要自行处理跨 iframe 节点解析、Shadow DOM 穿透、网络空闲等待（Network Idle）等浏览器自动化细节；缓解策略为在 Phase 1 建立针对真实 SPA（含 iframe/Shadow DOM/重定向）的 `sahasra-proto` 自动化集成测试集，并参考 `agent-browser`（Apache-2.0）与 Playwright 的成熟定位启发式算法。

#### Revisit Trigger（复审条件）
- 若 Phase 1 第 1 周末核心 `CdpDriver` 在主流站点上的稳定性未达预期（点击/输入/快照成功率 < 95%），可临时启用 `AgentBrowserCompatDriver` 保证 Phase 2 Swarm 演示不延期，同时并行补齐 `CdpDriver`；
- 当 W3C **WebDriver BiDi** 成为 Chromium + Firefox/Camoufox + Moli 的共同高成熟度标准时，在 `sahasra-proto` 新增 `BiDiDriver` 实现同一 `BrowserDriver` trait。

---

### ADR-003：正交二维执行模型（Engine Mode × Interaction Mode）取代单一 Dual-Gear

- **Status**：Accepted  
- **Phase**：Phase 1（数据模型确立）、Phase 3（Observe/Takeover 落地）、Phase 5（Eco 引擎落地）  
- **Scope**：`sahasra-core`、`sahasra-runtime`、`sahasra-vault`

#### Context（背景与冲突）
初版架构以单一维度“Dual-Gear（轻档 Lightpanda / 重档 Chromium）”同时混淆了两个正交问题：**底层执行引擎的资源开销**，以及**人类是否正在观看或接管操作**。现实中用户完全可能需要“用 Full Engine（Chromium）跑 Headless 高兼容抓取”，也需要在“Chromium 遇到支付确认或人机校验时**零重启**直接人工接管”。此外，把跨引擎切换包装为“零损状态热切换”在技术上是不诚实的——Cookie 与 `localStorage` 并不等于完整的 V8 JS 堆内存、未落盘 `IndexedDB`、内存 `sessionStorage`、正在进行的 WebSocket 或复杂 SPA 瞬态表单状态。

#### Decision（决策）
彻底废弃单一 Dual-Gear 概念，在 `sahasra-core` 中采用**正交二维状态机**：

1. **维度一：`EngineMode`（引擎维度）**
   - `Full`：完整浏览器引擎（Phase 1 默认 `Chromium`，Post-MVP 可选 `Camoufox`）——100% 现代 Web 兼容，支持视觉流与人类直接交互。
   - `Eco`：轻量无头引擎（Phase 5 接入 `Obscura` / `Moli` / 外部 `Lightpanda`）——面向文档读取、列表检索、常规数据提取的高并发低内存执行。
2. **维度二：`InteractionMode`（交互维度）**
   - `Headless`：Agent 自主无头执行，不开启视觉画面推送，资源开销最低。
   - `Observe`：实时遥测监控模式——开启按需 CDP `Page.startScreencast` 低帧率缩略流与 Agent 虚拟光标坐标推送，人类只读旁观。
   - `Takeover`：人工接管模式——暂停该 Hand 的 Agent 写指令队列（MCP/Swarm 收到 `HAND_PAUSED_FOR_HUMAN` 状态码），将桌面 Control Deck 的鼠标/键盘/滚轮输入通过 CDP `Input.*` 直接转发至目标页面，直到用户点击或执行 `sahasra resume <hand-id>`。
3. **显式区分三类状态转换原语（诚实语义契约）**：

| 转换原语 | 触发场景 | 技术机制 | 状态保真度保证 |
| :--- | :--- | :--- | :--- |
| **`ZeroRestartTakeover`**（同引擎零重启接管） | `Full × Headless/Observe` ↔ `Full × Takeover` | **同一 Chromium 进程不重启**：开启高帧率 Screencast + 焦点接管（或按需拉起 Headed 视窗），暂停 Agent 写通道 | **100% 保真**（完整 DOM、JS 内存、表单草稿、WebSocket、登录态原封不动） |
| **`EngineMigration`**（跨引擎尽力迁移） | `Eco` → `Full`（例如 Eco 引擎遇复杂 SPA / 需视觉人工介入） | 导出当前 URL + Cookies + `localStorage`（及允许序列化的 `sessionStorage`）至加密传输快照 → 拉起目标 Full Engine → 注入状态并导航重载 | **Best-Effort（明确告知非完整热迁）**：API 返回 `MigrationReport` 标注已迁移项与不可迁移项（V8 堆、IndexedDB 瞬态、活跃流），并在 Enclave 策略中允许配置自动升级条件 |
| **`SessionResume`**（休眠检查点恢复） | 进程因空闲超时或 RAM 预算被驱逐至 `Hibernated` 后重新唤醒 | 销毁浏览器进程释放内存，保留 Enclave 磁盘 Profile 与 SQLite Checkpoint；唤醒时拉起新进程挂载原 Profile 并恢复至检查点 URL | **持久化层保真**（完整保留磁盘 Profile 中的 Cookie、IndexedDB、缓存与任务上下文，不承诺内存瞬态） |

#### Alternatives Considered（备选对比）

| 选项 | 评估 | 结论 |
| :--- | :--- | :--- |
| **A. 正交二维模型 + 三类显式转换语义（主选）** | 概念正交无歧义；Phase 1–3 用 Full 引擎即可完整实现 Headless/Observe/Takeover 闭环，无需等待 Eco 引擎成熟 | **采纳** |
| **B. 单一 Dual-Gear（Eco=Headless, Full=Headed）** | 无法表达“Chromium 无头高兼容”与“Chromium 零重启接管”，且误导用户把跨引擎切换当作无损操作 | 否决 |

#### Consequences & Trade-offs（影响与代价）
- **正面影响**：完美支撑 MVP 路线反转（Phase 1–3 无需引入轻量引擎就能交付“实时观察 + 零重启人工接管”核心亮点）；状态边界清晰诚实，避免用户误判导致表单数据丢失。
- **代价与缓解**：状态机组合增加至 `2 × 3`（其中 `Eco × Takeover` 为非法态，触发时必须显式提示或按策略走 `EngineMigration` 升档到 `Full × Takeover`）；在 `sahasra-core` 用 Rust 类型系统与状态机校验禁止非法转移。

#### Revisit Trigger（复审条件）
- 若未来某款 Eco 引擎（如 Moli 或 Obscura）支持原生交互式渲染与低延迟 Screencast，可放宽其 `DriverCapabilities::supports_takeover` 标志位，无需修改二维状态机模型本身。

---

### ADR-004：本地通信与协议选型（Unix Domain Socket + Axum HTTP/WS + `rmcp` MCP Server）

- **Status**：Accepted  
- **Phase**：Phase 1（UDS + Axum HTTP/WS）、Phase 2（`rmcp` MCP）  
- **Scope**：`sahasrad`、`sahasra-cli`、`apps/sahasra-desk`

#### Context（背景与冲突）
`sahasrad` 需要同时服务三类截然不同的本地消费者：
1. **人类终端工具**：`sahasra-cli`（短平快命令与 `sahasra top` 实时 TUI 流）；
2. **桌面图形控制中心**：`apps/sahasra-desk`（Tauri v2 前端，需要请求-响应控制 API 以及高频双向 WebSocket 推送多光标、遥测指标与 Screencast 帧）；
3. **外部 AI Agent**：Claude Code、Codex、Cursor、OpenClaw 等（主流通过 **MCP** 协议接入，既可能是按需拉起的 Stdio 子进程，也可能是连接常驻守护进程的 Streamable HTTP 客户端）。

同时，本地暴露一个控制多个已登录浏览器 Enclave 的守护进程存在显著的**本机提权与跨站请求伪造（DNS Rebinding / 恶意网页直连 `localhost`）安全风险**。

#### Decision（决策）
1. **主控制总线：Unix Domain Socket（`~/.sahasra/run/sahasrad.sock`，文件权限 `0600`）**：
   - 在 macOS 与 Linux 上，`sahasrad` 默认**仅监听 Unix Domain Socket**，不向 TCP `0.0.0.0` 或未鉴权的 `127.0.0.1` 暴露控制 API——天然阻断浏览器网页通过 `fetch("http://127.0.0.1:...")` 或 DNS Rebinding 发起的本地 CSRF 攻击。
   - 基于 **Axum 0.8** 原生 `axum::serve(UnixListener, router)` `[Verified]` 承载统一的 REST + WebSocket 控制平面，并利用 `Connected<UnixListener>` 提取对端 `UCred` 校验同 UID 访问权限。
2. **桌面端桥接（Tauri v2 → UDS）**：
   - `apps/sahasra-desk` 的 Rust 侧通过 UDS 直连 `sahasrad`（或由 `sahasrad` 可选在随机高端口绑定 `127.0.0.1` 并强制校验高熵 Bearer Token + 严格 `Origin` 白名单供 WebView WS 直连高带宽视频帧，避免 Tauri IPC Base64 序列化大图像帧的开销）。
3. **Agent 接入层：`rmcp`（官方 Rust MCP SDK，Apache-2.0 `[Verified]`）双传输模式**：
   - **Stdio 模式（`sahasra mcp`）**：CLI 作为极轻量代理进程，启用 `rmcp` `transport-io`，通过 UDS 转发至常驻 `sahasrad`（若未启动则按需拉起），零配置兼容所有本地 MCP 客户端（Claude Code / Codex / Cursor）。
   - **Streamable HTTP 模式（可选显式开启）**：`sahasrad` 内置 `rmcp` `transport-streamable-http-server` `[Verified]`，监听受 Bearer Token 保护的本地端点，支持远程/多 Agent 共享同一 Swarm Runtime。
   - **Enclave 安全硬约束**：标记为 `human_only` 的 Enclave 在 `sahasrad` 策略层彻底过滤，对 MCP `list_tools` / `list_resources` 与所有 Agent 路由不可见。

#### Alternatives Considered（备选对比）

| 选项 | 安全性（防本地网页 CSRF） | 调试与前端集成便利性 | 高频二进制流（Screencast） | 结论 |
| :--- | :--- | :--- | :--- | :--- |
| **A. UDS (`0600`) + Axum 0.8 HTTP/WS + `rmcp`（主选）** | **高**（网页无法直连 UDS；可选本地 WS 强制 Token+Origin） | 极佳（标准 HTTP/WS + `curl --unix-socket` 调试） | 原生 WS Binary Frame，低拷贝低延迟 | **采纳** |
| **B. 纯 TCP `127.0.0.1` 明文端口** | 低（易受浏览器 DNS Rebinding 与本地任意进程扫描攻击） | 极佳 | 良好 | 否决（仅允许在强制 Token 鉴权下作为辅助通道） |
| **C. gRPC (`tonic`) + Protobuf over UDS** | 高 | 中（前端需 gRPC-Web 桥接，增加 Protobuf 代码生成维护链） | 良好 | 否决（MVP 阶段 JSON + 二进制 WS 帧足够高效且省去代码生成复杂度） |
| **D. 仅靠 Stdio MCP，无常驻守护进程** | 高 | 无法支持多 Agent 共享 Swarm、后台保活与 `sahasra desk` 协同 | 差 | 否决 |

#### Consequences & Trade-offs（影响与代价）
- **正面影响**：单一 `sahasrad` 协议栈同时赋能 CLI、TUI、Desktop GUI 与 MCP；大幅收敛本机攻击面；`curl --unix-socket` 可直接排障。
- **代价与缓解**：UDS 异常崩溃后会残留 `.sock` 文件；启动时通过 PID 文件 + `flock` 独占锁验证旧进程存活状态后再清理过期 Socket。Post-MVP 适配 Windows 时通过抽象 `LocalTransport` trait 映射至 Named Pipe（`\\.\pipe\sahasrad`）。

#### Revisit Trigger（复审条件）
- 当跨主机远程控制（Team / Cloud 模式）成为核心需求时，在 `sahasrad` 外围增加 mTLS / Noise 加密隧道网关，内部控制协议保持向后兼容。

---

### ADR-005：桌面控制中心选型（Tauri v2 + React + TS）与 Ratatui TUI 双端协同

- **Status**：Accepted  
- **Phase**：Phase 2（Ratatui TUI）、Phase 3（Tauri v2 Control Deck）  
- **Scope**：`apps/sahasra-desk`、`sahasra-cli`

#### Context（背景与冲突）
Sahasra 的核心差异化体验之一是 **Swarm Grid（多 Hand 实时画廊、多光标叠加、单点放大并零重启人工接管、代理/内存状态可视化）**。桌面壳选型有三条路线：
1. **Tauri v2 + React + TypeScript**：开发者在 XFXCode 项目中已有直接实战经验；安装包极小（数 MB），复用系统 WKWebView / WebKitGTK，Rust 侧天然支持 `tray-icon` 系统菜单栏常驻与安全能力清单（Capabilities）`[Verified]`。
2. **GPUI（Zed 框架）**：纯 Rust GPU 渲染（Metal/Vulkan），Apache-2.0 `[Verified]`，性能卓越，但经生态核验 `[Verified]` 目前仍处 **pre-1.0 快速变动期**，文档稀疏、自定义文本/IME 与复杂数据面板组件生态远不如 Web 成熟。
3. **Electron**：生态最成熟，但自带完整 Chromium 实例，空载常驻内存往往 > 150–300MB——对于一款主打“为本地数十个 Agent 节省内存预算”的运行时而言，控制面板自身吃掉数百 MB 内存存在明显产品定位反讽。

此外，大量重度开发者在 tmux / SSH / 服务器无桌面环境下工作，不能强制要求打开 GUI。

#### Decision（决策）
采取**“薄客户端双端协同”**架构：所有状态真值归属 `sahasrad`，GUI 与 TUI 均无核心业务逻辑，按需订阅状态流。

1. **桌面控制中心（`apps/sahasra-desk`，Phase 3）**：采用 **Tauri v2（`MIT OR Apache-2.0`）+ React + TypeScript + Tailwind CSS**。
   - **常驻形态**：启用 `tauri` `tray-icon` 菜单栏外壳，关闭主窗口后退居托盘保持极低内存；支持全局快捷键唤出 Swarm Grid。
   - **实时画面与多光标渲染**：仅对当前在视口内可见且处于 `Observe` / `Takeover` 模式的 Hand 开启 CDP `Page.startScreencast`（网格缩略图默认 2–5 FPS、低分辨率 JPEG/WebP；聚焦接管态自动提升至 15–30 FPS），通过 WebSocket 二进制帧直送前端 `<canvas>`，并在独立透明叠加层绘制平滑插值的 Agent 虚拟光标与操作意图标签（如 `@claude: click #submit`），不向目标网页注入破坏性 DOM 元素。
2. **终端仪表盘（`sahasra top`，Phase 2）**：采用 **`ratatui`（MIT）+ `crossterm`（MIT）** 直接内置在 `sahasra-cli` 单二进制中。
   - 展示实时 Hand 列表、Engine/Interaction 状态、RAM 预算水位线、Swarm DAG 进度、按键触发暂停/休眠/接管，并在纯 Linux 无桌面服务器上提供完整控制面体验。

#### Alternatives Considered（备选对比）

| 选项 | 开发效率（结合个人经验） | 空载内存与安装包体 | 复杂 Grid/图表/Takeover Canvas 能力 | 生态稳定性 | 结论 |
| :--- | :--- | :--- | :--- | :--- | :--- |
| **A. Tauri v2 + React/TS + Ratatui TUI（主选）** | **最高**（复用 XFXCode Rust+Tauri 经验） | 低（系统 WebView，安装包 < 15MB） | **极强**（Canvas/CSS Grid/虚拟列表成熟） | **成熟（Tauri v2 稳定版）** | **采纳** |
| **B. GPUI（Zed）** | 低（pre-1.0 API 频繁变动、组件需大量手写 `[Verified]`） | 极低（纯原生 GPU） | 中（图像帧流与复杂表单/中文 IME 适配成本高） | 较低（紧耦合 Zed 发布节奏） | 否决（Post-MVP 长期观察） |
| **C. Electron** | 高 | **差**（捆绑 Chromium，安装包 > 100MB，常驻内存重） | 极强 | 成熟 | 否决（违背轻量控制面定位） |

#### Consequences & Trade-offs（影响与代价）
- **正面影响**：Phase 2 极早通过 `sahasra top` 验证可观测性与交互闭环；Phase 3 两周内即可凭借 React 生态交付高质感 Swarm Grid 与多光标接管界面；后台托盘态极省内存。
- **代价与缓解**：macOS WKWebView 与 Linux WebKitGTK 在 CSS/WebGL 细节上偶有差异；缓解策略为画面渲染统一采用标准 Canvas 2D + 常规 Flexbox/Grid，避免实验性浏览器 API，并在 Linux CI 中验证基础构建。

#### Revisit Trigger（复审条件）
- 若在 16+ 路高帧率并发视口监控场景下 WKWebView Canvas 解码出现明显掉帧且 WebCodecs/分片降频无法缓解，评估将高频视频网格层迁移至 Tauri 原生金属/WGPU 子视图或评估成熟后的 GPUI。

---

### ADR-006：持久化、凭据与磁盘效率（SQLite WAL + `sqlx` + `keyring` + AEAD + CoW）

- **Status**：Accepted  
- **Phase**：Phase 1（SQLite WAL + Keychain + 基础 CoW）、Phase 4（Task Checkpoint）、Phase 6（加密迁移快照）  
- **Scope**：`sahasra-vault`、`sahasra-runtime`

#### Context（背景与冲突）
Sahasra 在本地运行中同时面对三类存储挑战：
1. **并发状态管理**：Swarm 并发执行时，多个 Hand 状态跃迁、DAG 节点检查点、网络审计日志与 UI 查询会高并发交错读写，普通 JSON 文件容易竞态损坏，而外部数据库（PostgreSQL）违背本地零运维原则。
2. **敏感凭据安全**：Enclave 涉及代理账号密码、认证 Cookie、本地 Storage 快照及未来多窗口同步模板变量（`{{totp}}` 等），明文落盘会导致严重的本地凭据泄漏。
3. **浏览器 Profile 磁盘爆炸**：单个登录后的 Chromium Profile 目录动辄 200MB–800MB，如果一个 10 并发 Swarm 从基础 Enclave 克隆临时隔离副本，传统逐字节拷贝既耗时数秒又瞬间吃掉数 GB SSD 写入寿命。

#### Decision（决策）
1. **元数据、检查点与审计库：SQLite WAL + `sqlx`（`MIT OR Apache-2.0` `[Verified]`）**：
   - 统一数据库位于 `~/.sahasra/state.db`，启动初始化固定开启 `PRAGMA journal_mode = WAL;`、`PRAGMA synchronous = NORMAL;`、`PRAGMA foreign_keys = ON;`、`PRAGMA busy_timeout = 5000;`。
   - 使用 `sqlx` 内置迁移（`sqlx::migrate!`）与读写连接池分离（单写通道/序列化写入 + 并发读池），彻底消除 `SQLITE_BUSY` 抖动。
   - 声明式人类可读配置（`~/.sahasra/enclaves/<name>/enclave.toml`、`~/.sahasra/swarms/<name>.toml`）保持为 **TOML 文本文件**，便于 Git 版本管理与手动编辑；运行时动态状态、检查点与审计事件存入 SQLite。
2. **凭据与静态加密：`keyring` + `chacha20poly1305` + `zeroize`**：
   - 通过 `keyring` crate（`MIT OR Apache-2.0` `[Verified]`）将 Sahasra Master Key（KEK）与代理敏感密钥托管至 **macOS Keychain / Linux Secret Service**。
   - 跨引擎迁移快照（Cookies / `localStorage`）与导出备份使用 **ChaCha20-Poly1305（AEAD）** 加密，关联认证数据（AAD）绑定 `enclave_id` 防跨 Enclave 重放；Linux 无桌面 Secret Service 环境下支持通过 `SAHASRA_MASTER_KEY` 环境变量或 Argon2id 口令派生降级（并输出明确安全提示）。
3. **Profile 瞬时分叉：文件系统 CoW（Copy-on-Write）分级策略**：
   - 使用 **`clonetree`（MIT）+ `reflink-copy`（`MIT OR Apache-2.0`）** `[Verified]` 封装 `clone_profile_dir(src, dst)`：
     - **macOS（APFS）**：走 `clonefile(2)` 单次原子目录级 CoW 克隆（仅克隆元数据指针，毫秒级完成且初始零额外磁盘块占用），并跳过浏览器锁文件（`SingletonLock`、`SingletonCookie`、`SingletonSocket`）和易失缓存目录（`Cache/`、`Code Cache/`）。
     - **Linux（Btrfs / XFS / bcachefs）**：逐文件调用 `FICLONE` ioctl 实现块级共享。
     - **不支持 CoW 的文件系统（如 Linux ext4）**：自动平滑降级为排除缓存目录后的选择性浅拷贝，并在日志与 `sahasra doctor` 中给出提示。

#### Alternatives Considered（备选对比）

| 维度 | 备选方案 | 否决理由 |
| :--- | :--- | :--- |
| 状态库 | `rusqlite`（同步）/ `redb`（KV） | `rusqlite` 需手动桥接 `spawn_blocking` 且缺少原生异步迁移与编译期 SQL 校验；`redb` 缺乏关系查询与聚合统计（审计日志筛选、DAG 状态联表成本高） |
| 凭据库 | 明文 `enclave.toml` / 自研密码保险箱 | 明文高危不可接受；自研脱离系统 Keychain 会增加用户每次启动输入主密码的摩擦 |
| Profile 克隆 | OverlayFS（Linux） | 需要 `CAP_SYS_ADMIN` / root 权限或复杂 FUSE 依赖，不适合普通桌面/非特权用户开箱即用 |

#### Consequences & Trade-offs（影响与代价）
- **正面影响**：零外部 DB 运维；macOS 上高并发 Swarm 临时 Profile 分叉几乎瞬时完成且不损耗 SSD；密钥与快照静态加密符合安全最佳实践。
- **代价与缓解**：macOS Keychain 在无头 SSH 会话或签名变更时可能触发系统弹窗；需在 `sahasra doctor` 中提供 Keychain 可达性检测，并为 CI/无头服务器提供环境变量密钥注入路径。同时需注意 Chromium 正在运行中的 Profile 不能直接热克隆（SQLite/LevelDB 可能处于脏态），必须要求模板 Enclave 处于静默/休眠状态或采用逻辑状态导出。

#### Revisit Trigger（复审条件）
- 若审计日志量单机突破千万行导致单 SQLite 文件膨胀，拆分为独立的按月归档审计库（`audit-YYYYMM.db`），保持主 `state.db` 小巧高速。

---

### ADR-007：分层网络隔离与 Fail-Closed 现实边界（L1 / L2 / L3）

- **Status**：Accepted  
- **Phase**：Phase 1（Enclave 网络配置 Schema 预留）、Phase 6（完整 Enclave Proxy 与 OS 隔离落地）  
- **Scope**：`sahasra-net`、`sahasra-runtime`、`sahasra-core`

#### Context（背景与冲突）
初版方案设想仅通过本地 `127.0.0.1` loopback 代理 + 环境变量（`HTTP_PROXY` / `HTTPS_PROXY` / `ALL_PROXY`）与浏览器 `--proxy-server` 参数，即可做到“任何 Hand（包括 CLI 子进程、UDP/QUIC、DNS、忽略环境变量的二进制工具）100% Fail-Closed 防直连”。  
这是一个典型的安全架构误区：
- **应用层代理无法强制约束不守规矩的子进程**：诸如忽略 `HTTP_PROXY` 的自定义 CLI 工具、直连 UDP/QUIC（WebRTC / HTTP3）、或直接调用系统解析器的原生 DNS 查询，都可能绕过应用层代理发生直连。
- **macOS 与 Linux 的内核拦截成本天差地别**：Linux 可用非特权/轻特权 **Network Namespace + `veth` + `nftables`** 实现真内核级 Fail-Closed；而 **macOS 若要做透明流量劫持与强阻断，必须开发并分发经 Apple 特殊 Entitlement 审批、公证（Notarization）且需用户手动授权的 System Extension（Network Extension / `NETransparentProxyProvider`）**，对于个人/早期开源项目属于极高分发与签名门槛。
- **产品定位底线**：Sahasra 不应以“规避平台风控 / 防封号 / 深度伪装设备”作为核心承诺，而应诚实定位于**企业/工作空间网络策略与流量审计、防止意外直连与未授权数据外传、统一浏览器与终端 Agent 网络出口配置**。

#### Decision（决策）
在 `sahasra-net` 中实施**诚实透明的三层隔离模型（Isolation Level L1 / L2 / L3）**，并在配置与 UI 中显式标明每个 Enclave 当前所处的真实保证等级：

| 隔离等级 | 适用平台 | 技术实现 | 真实保证范围（诚实契约） | 已知局限（显式告知用户） |
| :--- | :--- | :--- | :--- | :--- |
| **L1：应用层 Loopback 代理与统一环境注入（默认，跨平台开箱可用）** | macOS / Linux / Windows | `sahasra-net`（基于 `hyper 1.x` + `tokio-socks`）为每个 Enclave 分配专属 Loopback 代理入口；向 Browser Hand 注入 `--proxy-server`；向 CLI Hand（`sahasra exec` / `sahasra env`）注入 `HTTP(S)_PROXY`、`ALL_PROXY`、`NO_PROXY`；上游断连即时阻断（应用层 Fail-Closed） | 覆盖遵循代理协议的浏览器 HTTP/HTTPS/WS 流量与主流 CLI 工具（`curl`/`git`/`node`/`python`/`gh` 等）；统一浏览器与终端代理出口、防止配置错误导致的常规意外直连 | **非内核级 Fail-Closed**：不保证拦截恶意/硬编码直连套接字、原生 UDP 或忽略代理环境变量的第三方二进制 |
| **L2：协议防泄漏、Pre-flight 审计与 Auth-Safe 缓存（全平台默认叠加）** | macOS / Linux / Windows | 基于 `hickory-resolver` 与代理隧道实现远端 DNS（SOCKS5h / HTTP CONNECT），浏览器策略禁用非代理 WebRTC UDP；启动 Hand 前执行出口 IP/ASN/GeoIP 预检；记录域名级元数据审计与白/黑名单拦截；对非严格 Enclave 启用只读公共 CDN 缓存（`strict_isolation = true` 绕过） | 显著降低协议级 DNS / WebRTC 泄漏与误配出口风险；提供可回溯的工作空间流量审计与企业域名访问策略 | 仍属应用与代理层防御；无法强制约束无视代理设置的原生子进程直连 |
| **L3：OS 内核级 / 容器强隔离 Fail-Closed** | **L3-Linux**（Linux 一等支持，Phase 6）；**L3-Container**（macOS 经由 OrbStack/Colima/Docker 或 Linux，高敏可选） | **L3-Linux**：为 `strict_isolation = true` 的 Enclave 创建独立 Linux **Network Namespace** + 仅放行通往 `sahasra-net` 代理入口的 `nftables` 出站规则（默认 `drop` 一切直连 TCP/UDP/53）。<br>**L3-Container**：将高敏 Hand 调度至禁用直连外网网卡（`--network=none` + 仅挂载 UDS 代理桥）的轻量容器或微虚机 | **真内核/边界级 Fail-Closed**：Enclave 内任何浏览器或 CLI 子进程（含 `curl --noproxy '*'` 等绕过脚本）均无法建立直连外网连接，彻底杜绝直连与 DNS 泄漏 | Linux 端需要内核 userns/slirp4netns 或受限 `CAP_NET_ADMIN` helper；**macOS 本机暂不提供原生 Network Extension 级 L3**（高敏强约束需走 L3-Container 模式，启动开销略高且仅支持 Screencast 观察与接管） |

补充约束：
- **公共资产缓存安全边界**：`sahasra-net` 的静态公共 CDN 缓存（仅限 `Cache-Control: public, immutable` 且不含 `Authorization`/`Cookie` 请求头的响应）默认**仅对非严格隔离 Enclave 启用**；一旦设置 `strict_isolation = true`，强制绕过共享缓存，杜绝跨 Enclave 侧信道关联。
- **零 GPL 代理内核污染**：不内嵌 Clash/Mihomo 等 GPLv3 代理内核，纯用 `hyper 1.x` + `rustls` + `tokio-socks` + `hickory-resolver` 构建最小必要代理复用层（支持上游 HTTP/HTTPS/SOCKS5 代理转发与健康预检）。

#### Alternatives Considered（备选对比）

| 选项 | 评估 | 结论 |
| :--- | :--- | :--- |
| **A. L1/L2/L3 诚实分层模型（主选）** | 跨平台零阻断交付（L1+L2），Linux 端提供真正内核 Fail-Closed（L3-Linux），macOS 端通过 L3-Container 提供诚实替代方案而不踩 Network Extension 签名泥潭 | **采纳** |
| **B. 宣称“纯 Loopback 环境变量即 100% Fail-Closed”** | 存在明显绕过漏洞，一旦被安全社区验证击穿会严重损害产品公信力 | 否决 |
| **C. MVP 即开发 macOS Network Extension（`NETransparentProxyProvider`）** | 需付费 Apple Developer 特殊 Entitlement 审批、无法通过常规开源 Homebrew/Cargo 分发、系统级调试风险极高 | 否决（仅在未来 Team/Enterprise 商业版有明确客户需求时评估） |
| **D. 嵌入第三方 Clash/Sing-box 内核** | 强 Copyleft（GPLv3）许可证风险且功能过重，与 Sahasra 只需要干净的上游代理复用+审计不匹配 | 否决 |

#### Consequences & Trade-offs（影响与代价）
- **正面影响**：Phase 1–5 不被网络内核工程拖累，确保 MVP 快速聚焦于 Swarm + MCP + Control Deck 核心价值；Phase 6 在 Linux 服务端与企业场景仍能交付经得起审计的真 Fail-Closed。
- **代价与缓解**：macOS 本机运行 `strict_isolation = true` 且请求 `isolation_level = "l3"` 时，绝不能静默降级为 L1/L2，必须**显式报错并引导切换至 L3-Container 模式或由用户显式确认 `allow_l2_fallback = true`**（遵守 Fail-Closed 诚实原则）。

#### Revisit Trigger（复审条件）
- 当企业付费客户对 macOS 本机无容器化原生 L3 强拦截提出明确采购需求，且公司具备 Apple Developer Enterprise / notarized System Extension 发布资质时。

---

### ADR-008：开源与 Open-Core 许可证治理策略

- **Status**：Accepted  
- **Phase**：Phase 1（建仓即锁定协议与结构边界）  
- **Scope**：全仓库、未来商业扩展边界

#### Context（背景与冲突）
Sahasra 的商业路径规划为 **Open-Core**：
- **Community（免费开源）**：完整单机核心运行时（Daemon、Chromium + 可插拔 Eco 引擎驱动、Swarm、MCP、CLI + Ratatui TUI、基础桌面控制中心、本地 Enclave）。
- **Pro（个人一次性买断，$49–99 区间待验证）**：高级桌面效率功能（如增强版多光标语义同步工作流、高级模板与可视化编排器、跨机加密配置同步等）。
- **Team / Cloud（订阅 / 按量付费）**：团队 Enclave 策略治理与 RBAC、集中审计日志与合规导出、SSO、云端托管分布式 Swarm 集群。

若建仓期未理清开源协议、贡献者授权与商业模块代码隔离边界，后期极易陷入“核心依赖被 AGPL/GPL 污染”或“开源与闭源代码耦合在同一 Crate 导致无法合法闭源商业化”的困境。

#### Decision（决策）
1. **核心开源仓库采用 `Apache-2.0`（或双协议 `MIT OR Apache-2.0`）**：
   - 推荐主仓库对外采用 **`Apache-2.0`**（附带明确专利授权条款，企业采纳度最高，且与 `rmcp`、`vercel-labs/agent-browser`、Tauri 生态完全兼容）；基础通用库（如 `sahasra-core`、`sahasra-proto`）若未来独立发布至 `crates.io`，可采用 Rust 社区惯例 `MIT OR Apache-2.0`。
2. **代码边界物理隔离（Clean Open-Core Boundary）**：
   - 开源仓库中的扩展点严格通过 **Trait / Hook / 协议边界** 暴露（例如 `AuthProvider`、`AuditSink`、`SyncBackend`、`ClusterScheduler`），绝不在开源仓库中混入专有闭源源码。
   - 未来 Pro / Team / Cloud 专有功能放置在**独立私有仓库（如 `sahasra-ee`）**中，以依赖开源核心 crate 的方式组合构建，保持开源版可独立完整编译与运行（Zero-crippled Community Edition）。
3. **外部引擎与依赖红线**：
   - Rust 依赖树由 `cargo-deny` 强门禁锁定宽松协议白名单（第 3.3 节）。
   - Lightpanda（`AGPL-3.0-only`）与 Camoufox（`MPL-2.0`）严格限定为进程外 BYOB 标准协议驱动，不入依赖树、不打包分发。
   - Cloud 托管版若提供轻量引擎，**默认运行 Apache-2.0 / MIT 引擎（Obscura / Moli / 自构建 Chromium）**，如需托管 Lightpanda 必须另签官方商业授权。
4. **贡献者治理**：
   - 早期启用轻量 **DCO（Developer Certificate of Origin，`Signed-off-by`）**；若后续接受大规模外部核心贡献且涉及双协议商业化需求，再审慎评估是否引入标准 Apache-style CLA（提前在 `CONTRIBUTING.md` 透明公示）。

#### Alternatives Considered（备选对比）

| 选项 | 社区采纳度 | 商业化灵活性 | 维护摩擦 | 结论 |
| :--- | :--- | :--- | :--- | :--- |
| **A. 核心 `Apache-2.0` + 私有 `sahasra-ee` 扩展（主选）** | **高**（大厂与企业法务零障碍） | **高**（Open-Core 清晰无争议） | 低 | **采纳** |
| **B. 核心采用 `AGPL-3.0` + 商业双授权** | 中低（企业与大厂法务常一刀切禁用 AGPL 工具） | 高（但强依赖 CLA，且阻吓开发者生态集成） | 中高 | 否决（作为 Agent 基础设施，前期首要目标是成为开发者标配，需最大程度降低采纳阻力） |
| **C. 核心采用 `BUSL-1.1` / `ELv2`（Source-Available）** | 低（不属于 OSI 开源，社区口碑敏感） | 中高 | 中 | 否决 |

#### Consequences & Trade-offs（影响与代价）
- **正面影响**：最大化开发者与企业法务信任，扫清社区推广与集成阻力；提前规避专利与 Copyleft 法律雷区。
- **代价与缓解**：宽松协议允许云厂商直接托管开源核心；通过将真正的长期护城河沉淀在**桌面端极佳人机协同体验、企业策略治理、团队协作同步、托管云调度与品牌生态**（而非靠苛刻许可证锁死单机版）来应对。

#### Revisit Trigger（复审条件）
- 若社区版上线后外部贡献占比超过 30% 且核心模块出现商业化边界模糊时，复审 CLA 策略与 `sahasra-ee` 扩展 Trait 切分粒度。

---

## 5. 工程质量、依赖治理与开发工具链

### 5.1 Workspace `Cargo.toml` 规范与统一 Lints

从 Phase 1 初始化仓库开始，所有 Crate 共享统一的 Edition、MSRV、依赖版本与严格静态检查规则：

```toml
[workspace]
resolver = "3" # Rust 2024 默认 MSRV-aware resolver
members = [
    "crates/sahasra-core",
    "crates/sahasra-proto",
    "crates/sahasra-vault",
    "crates/sahasra-net",
    "crates/sahasra-runtime",
    "crates/sahasra-swarm",
    "crates/sahasrad",
    "crates/sahasra-cli",
    "apps/sahasra-desk/src-tauri",
]

[workspace.package]
edition = "2024"
rust-version = "1.94.1"
license = "Apache-2.0"
repository = "https://github.com/EazyLee30/sahasra"

[workspace.lints.rust]
unsafe_code = "deny" # 仅允许在极少数 OS 底层封装（如平台 FFI/CoW 备选）局部 #[allow] 并强制附带 // SAFETY: 注释
missing_debug_implementations = "warn"
unreachable_pub = "warn"

[workspace.lints.clippy]
all = { level = "warn", priority = -1 }
pedantic = { level = "warn", priority = -1 }
unwrap_used = "deny"      # 生产代码禁止裸 unwrap()，测试模块中通过 #[cfg(test)] 允许
expect_used = "deny"      # 强制显式错误处理与上下文传播
dbg_macro = "deny"
todo = "warn"
# 过滤 pedantic 中过于琐碎的噪音规则
module_name_repetitions = "allow"
missing_errors_doc = "allow"
missing_panics_doc = "allow"
```

### 5.2 MSRV（最低支持 Rust 版本）策略

- **初始基线**：锁定 **`1.94.1`**（与已验证本地工具链一致，原生开启 Rust 2024 Edition 与 Resolver v3）。
- **升级节奏**：遵循“**按需推进、仅在 Minor 版本递增**”原则，不在 Patch 版本中破坏 MSRV；GitHub Actions CI 固定运行一套 `MSRV` 矩阵校验 `cargo check --workspace`。
- **锁文件策略**：仓库内包含可执行二进制（`sahasrad`、`sahasra-cli`、`sahasra-desk`），因此**提交 `Cargo.lock`** 保证开发机与 CI 构建 100% 可复现。

### 5.3 测试、审计与 CI 质量门禁

| 工具 | 许可证 | 职责与配置策略 |
| :--- | :--- | :--- |
| **`cargo-nextest`** | `MIT OR Apache-2.0` `[Verified]` | 替代默认 `cargo test`：每个用例独立进程隔离（防浏览器子进程/全局环境污染）、并行加速、支持 `retries = 2`（仅限标注为端到端浏览器集成测试的 profile）与 JUnit XML 报告。 |
| **`cargo-deny`** | `MIT OR Apache-2.0` `[Verified]` | CI 强制运行 `cargo deny check advisories licenses bans sources`，阻断 Copyleft 协议、已知 CVE、未审核 git 依赖与重复重型依赖。 |
| **`cargo clippy --workspace --all-targets -- -D warnings`** | Rust 官方 | 零 Warning 门禁。 |
| **`insta`** | `Apache-2.0` `[Verified]` | 用于 `sahasra-proto` 的 AXTree 压缩输出、Delta Diff 与 MCP Tool Schema 快照回归测试，防止 Token 压缩率悄悄退化。 |
| **`wiremock`** | `MIT OR Apache-2.0` `[Verified]` | 用于 `sahasra-net` 代理路由、失败回退、资产缓存策略与预检重试的确定性离线单测（不依赖外网）。 |

### 5.4 结构化日志与隐私安全可观测性（`tracing`）

- **统一日志框架**：全 Workspace 采用 `tracing` + `tracing-subscriber` + `tracing-appender`（按天滚动写入 `~/.sahasra/logs/sahasrad.log`，CLI/Daemon 同时支持 `--log-format pretty|json`）。
- **核心关联字段（Span Context）**：所有异步任务与关键操作强制挂载结构化字段：`enclave_id`、`hand_id`、`swarm_id`、`step_id`、`engine`、`interaction_mode`、`request_id`，使多并发 Swarm 问题可直接按 Hand 或任务链路完整回溯。
- **强制脱敏边界（Redaction Guard）**：
  - 所有包含代理鉴权 URI、Cookie 值、`Authorization` 请求头、TOTP 密钥、`localStorage` 负载的字段必须包装在自定义 `SecretString` 新类型中，其 `Debug` / `Display` 实现固定输出 `"[REDACTED]"`，**从类型系统杜绝敏感信息意外写入日志或错误栈**。

### 5.5 前后端与跨端共享 Schema 策略（Single Source of Truth）

为消除 Rust 守护进程、React 控制中心、TOML 配置文件与 MCP 工具定义之间的手工同步漂移，统一以 **`sahasra-core` 中的 Rust 结构体与枚举作为唯一事实源**：

```mermaid
flowchart LR
    CoreTypes["sahasra-core\nRust Domain Models & DTOs"]
    CoreTypes -- "ts-rs (MIT)" --> DeskTS["apps/sahasra-desk/src/gen/\nTypeScript 绑定类型"]
    CoreTypes -- "schemars (MIT)" --> JsonSchema["schemas/\nenclave.schema.json & tasks.schema.json"]
    CoreTypes -- "schemars + rmcp" --> McpSchema["MCP Tools Input/Output\n运行时动态 JSON Schema"]
    CoreTypes -- "utoipa (按需, Phase 3+)" --> OpenAPI["REST Control Plane\nOpenAPI 3.1 文档"]
```

- **桌面端类型零漂移**：在 CI 中执行 `cargo test -p sahasra-core export_bindings && git diff --exit-code apps/sahasra-desk/src/gen`，任何 Rust DTO 改动若未同步刷新 TS 类型则直接阻断 PR。
- **配置文件编辑器智能提示**：`enclave.toml` 与 `swarms/*.toml` 由 `schemars` 自动产出 JSON Schema，支持 VS Code / Zed（Even Better TOML）实时自动补全与静态校验。

---

### 5.6 待验证技术选型 POC 清单（Pending Tech POC Gates）

为防止架构文档把未经实测的技术选型假设写成既定承诺，以下关键技术验证项列为选型 **Tech POC Gate（`POC-01`–`POC-06`）**，并与 [04 — 完整项目计划与路线图](04-project-plan-and-roadmap.md) 中的正式发布性能基准门禁（`BG-01`–`BG-07`）逐项对应：

| POC 编号 | 对应阶段 | 关联发布门禁（见 `04` 文档） | 待验证项（`[Pending POC]`） | 量化验收标准（示例门槛） | 备选回退预案 |
| :--- | :--- | :--- | :--- | :--- | :--- |
| **POC-01** | Phase 1（Week 1） | `BG-01` | 自研薄 `CdpDriver` 核心 20 个 CDP 方法 + AXTree 压缩稳定性 | 在 10 个代表性静态/SPA 站点（含 shadow DOM、表单、跳转）核心操作成功率 ≥ 95%，单步本机往返延迟 < 80ms | 临时启用 `AgentBrowserCompatDriver` 保底交付，同时补齐薄 CDP 边角用例 |
| **POC-02** | Phase 1–2 / Phase 5 | `BG-02` / `BG-03` | macOS APFS `clonetree`（`clonefile`）与 Linux `FICLONE` Profile 分叉可靠性 | 克隆 300MB 级 Chromium 模板 Profile 耗时 < 200ms（APFS），启动克隆体零锁冲突、零 Cookie 损坏 | 改为清理缓存后的最小状态目录克隆（仅克隆关键状态文件而非全量 Profile） |
| **POC-03** | Phase 2 | `BG-04` | Token 压缩引擎（短句柄 `@h3:e14` + `--diff` 增量快照）真实压缩比 | 在实测测试集上量化对比原始 HTML / 全量 AXTree / 增量 Diff 的实际 Token 降幅并如实公布（不盲目宣称 80%–90%） | 迭代剪枝策略（交互节点优先、折叠重复列表项、按视口裁剪） |
| **POC-04** | Phase 3 | `BG-05` | Tauri v2 Swarm Grid 并发 CDP Screencast 性能（6–12 路缩略图 + 1 路聚焦接管） | 主控台（`sahasra-desk`）在 6 路 3 FPS 缩略流下自身内存 < 150MB、CPU < 15%；聚焦接管端到端输入反馈延迟 < 100ms | 启用非聚焦卡片静态定时截帧降频（1 FPS）+ 仅聚焦卡片流式 Screencast |
| **POC-05** | Phase 5 | `BG-01` / `BG-02` / `BG-06` | **Eco 引擎横向实测**（`Obscura` vs `Moli` vs 外部 `Lightpanda` vs `Chromium`） | 在 20 个真实站点集上实测冷启动耗时（P50/P95）、常驻 RSS、SPA 渲染成功率和 CDP 接口完整度，据此选定默认 Eco 引擎 | 若 Eco 引擎复杂站点失败率高，默认将对应域名自动路由至 `Full (Chromium)` 并完善 `EngineMigration` 自动升级规则 |
| **POC-06** | Phase 6 | `BG-07` | Linux `L3-Linux`（Network Namespace + `nftables`）非 root/轻特权 Fail-Closed 拦截 | 验证 Enclave 内 `curl --noproxy '*'`, 原生 UDP/DNS 查询均被 100% 阻断且代理通道可用 | 在受限 Linux 宿主机或 macOS 环境清晰引导切换至 `L3-Container` 隔离模式 |
