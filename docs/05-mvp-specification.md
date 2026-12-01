# 05 — Sahasra MVP 规格说明书（Weeks 1–6）

> **SAHASRA — The Agent Runtime for the Web. One mind. A thousand hands. Local-first. Multi-engine. Agent-agnostic.**
>
> 本文档定义 Sahasra 前 6 周（Phase 1 Runtime → Phase 2 Swarm → Phase 3 Control Deck）的精确工程契约，涵盖 MVP 范围边界、CLI 命令接口、MCP 工具协议、本地控制面 UDS/HTTP/WS 协议、核心状态机与零重启人工接管时序、Control Deck / TUI 交互规格，以及 Day-1 工程启动与首个 Vertical Slice 验收清单。

| 文档属性 | 说明 |
| :--- | :--- |
| **适用阶段** | Weeks 1–6（MVP 核心闭环：Phase 1 Runtime + Phase 2 Swarm + Phase 3 Control Deck） |
| **目标读者** | 核心研发（Rust / Tauri）、外部 Agent 集成方（Claude Code / Codex / OpenClaw） |
| **守护进程定位** | `sahasrad` = **Runtime Supervisor / Control Plane**（非 Hypervisor） |
| **相关文档** | [01 项目章程](./01-project-charter-and-positioning.md) · [02 架构与领域设计](./02-architecture-and-domain-design.md) · [03 技术选型与 ADRs](./03-tech-stack-and-adrs.md) · [04 实施计划与路线图](./04-project-plan-and-roadmap.md) |

---

## 1. MVP 范围界定（Week 1–6 核心闭环）

Sahasra 采用**路线反转策略**：不在前 6 周陷入重度代理封锁或自研浏览器内核，而是优先交付最具辨识度的 **Swarm Runtime + Agent-Agnostic MCP + 可视化 Swarm Grid 与 Zero-restart Takeover** 端到端闭环。

### 1.1 In-Scope（P0 必做，Weeks 1–6）

| 能力域 | 阶段 | 核心 Crate / 应用 | MVP 交付内容与验收标准 |
| :--- | :---: | :--- | :--- |
| **控制平面与监督 (`sahasrad`)** | W1–2 | `sahasrad`, `sahasra-core`, `sahasra-vault` | 单机 Rust 异步守护进程（Runtime Supervisor / Control Plane），监听 `~/.sahasra/sahasrad.sock`（权限 `0600`），提供 Axum HTTP/WS API、SQLite WAL 状态持久化与退出零孤儿进程回收。 |
| **Hand 生命周期与 Enclave 基础隔离** | W1–2 | `sahasra-runtime`, `sahasra-core` | 独立 User Data Dir / Profile 隔离；支持 Hand 创建、启动、导航、快照、动作、暂停/恢复、休眠（Session Resume）与销毁；支持基础权限策略 `autonomous` / `supervised` / `human_only`。 |
| **Chromium Full Engine 驱动** | W1–2 | `sahasra-proto` | 基于可插拔 `BrowserDriver` trait 实现首个 `full` 引擎驱动（Chromium CDP）；支持 AXTree 压缩快照、短句柄 `@h3:e14`、Delta Diff (`--diff`) 与 `hand_batch` 宏执行。 |
| **Swarm 并发调度** | W3–4 | `sahasra-swarm` | `sahasra swarm` 散射-聚合（Scatter-Gather）并发执行器；支持 `--concurrency`、TOML 任务清单、超时与重试、结构化结果聚合输出。 |
| **Agent-Agnostic MCP Server** | W3–4 | `sahasrad`, `sahasra-cli` | `sahasra mcp`（基于 `rmcp`，stdio 桥接 `sahasrad` UDS），向 Claude Code / Codex / OpenClaw 暴露 10 个核心工具并强制执行 Enclave 策略边界。 |
| **全局 RAM 预算监控与调度** | W3–4 | `sahasra-runtime` | 基于 `sysinfo` 与 OS 进程 RSS 采集，支持全局 RAM 预算上限、软/硬水位告警（70% / 85%）、新 Hand 准入控制（Admission Control）与空闲 Hand 自动休眠。 |
| **终端仪表盘 (`sahasra top`)** | W4–5 | `sahasra-cli` | 基于 Ratatui 的实时终端监控界面，展示活跃 Hand、RAM 预算、Swarm 进度与事件流，支持 `g` / `p` / `h` / `q` 快捷操作。 |
| **Control Deck（Swarm Grid + 接管）** | W5–6 | `apps/sahasra-desk` | Tauri v2 + React 桌面控制面板；支持 2×2 / 3×3 / 4×4 实时缩略图网格（CDP Screencast）、彩色虚拟光标与点击涟漪、**Zero-restart Takeover** 与 `Esc` / `sahasra resume` 无缝交还。 |

### 1.2 Out-of-Scope（显式推迟至 Phase 4–6，Weeks 7–12+）

以下能力在 MVP 中**不做实现**，仅在 CLI 子命令、TOML Schema 与 `BrowserDriver` trait 上预留扩展点，避免返工：

| 推迟能力 | 目标阶段 | 推迟原因与架构约束 | MVP 向前兼容预留 |
| :--- | :---: | :--- | :--- |
| **DAG 编排 (`sahasra orchestrate`) 与 CLI Hand (`sahasra exec` / `env`)** | Phase 4 (W7–8) | 需在单类型 Browser Hand 与 Swarm 并发稳定后再扩展 `petgraph` DAG、统一终端进程注入与复杂人工审批流。 | `HandKind` 枚举预留 `Browser \| Cli`；CLI 保留子命令占位。 |
| **多引擎 Eco Mode（Obscura / Moli / Lightpanda）与 Engine Migration** | Phase 5 (W9–10) | 轻量引擎在真实 Web 兼容性差异大，且 **Lightpanda 默认采用 AGPL-3.0-only**，必须以进程外独立二进制隔离集成，不能静态链接进主二进制。 | `BrowserDriver` trait 与 `--engine <full\|eco>` 参数预留；`deny.toml` 拦截 AGPL 传递依赖。 |
| **L1–L3 Proxy Enclave（Loopback 代理复用、OS 网络隔离、共享 CDN 缓存）** | Phase 6 (W11–12+) | 环境变量/loopback proxy 无法独立保证子进程 100% 无直连；Linux 需 Network Namespace / nftables，macOS 受 Network Extension 权限与分发限制。其诚实定位为企业/工作空间网络策略与流量审计，非“防封号/伪装设备”。 | `enclave.toml` 预留 `[network]` 段与 `strict_isolation` 字段（MVP 仅校验解析，不启用代理劫持）。 |
| **Human Multi-Cursor 语义级多窗口同步 (`sahasra sync`)** | Phase 6 (W11–12+) | 跨页面 DOM 语义对齐、模板变量 (`{{email}}`/`{{totp}}`) 与操作抖动 (`--jitter`) 依赖成熟事件总线与风控隔离策略。 | `enclave.toml` 预留 `allow_multi_cursor = false` 默认安全位；CLI 保留 `sahasra sync` 占位。 |
| **Camoufox 引擎扩展、商业云端 Sync 与团队计费** | Post-W12 | 属于后期生态与商业化能力，不阻塞单机本地闭环验证。 | — |

### 1.3 二维正交执行模型与三种状态转换辨析

Sahasra 摒弃模糊的“双挡位”描述，严格采用 **Engine Mode × Interaction Mode** 二维正交模型：

| Engine Mode \ Interaction Mode | `headless`（自主无头执行） | `observe`（实时画面只读监控） | `takeover`（人类交互接管，Agent 冻结） |
| :--- | :--- | :--- | :--- |
| **`full`（Chromium via CDP）** | **MVP P0 支持**（默认） | **MVP P0 支持**（CDP Screencast 低帧率） | **MVP P0 支持**（Zero-restart Takeover 高帧率 + 输入透传） |
| **`eco`（Obscura / Moli / 进程外 Lightpanda）** | Phase 5 支持 | Phase 5 按驱动能力可选 | 不支持原地接管，需经 Engine Migration 切换至 `full` |

必须严格区分三种状态转换机制，禁止在文档、日志或 UI 中混淆：

1. **Zero-restart Takeover（同引擎零重启接管 — MVP 核心）**：仅发生在 `full` 引擎内部（`Running[Headless/Observe] <-> Paused[Takeover]`）。不关闭 Chromium 进程、不刷新页面、不丢失 JS 内存态 / DOM / 表单草稿 / WebSocket 连接；通过冻结 Agent 指令队列、开启 CDP Screencast 与 `Input.dispatch*` 事件透传完成人机交接。
2. **Engine Migration（跨引擎尽力迁移 — Phase 5）**：在 `eco` 与 `full` 之间切换时，由 `sahasra-vault` 导出 URL、Cookies 与 `localStorage` 并重新加载到目标引擎。**明确边界**：该迁移为 Best-Effort，**不等价于**完整 JS 运行时堆状态、`sessionStorage`、复杂 `IndexedDB` 或内存态 WebSocket 会话的无缝克隆。
3. **Session Resume（休眠检查点恢复 — MVP 支持）**：当 Hand 因空闲超时、RAM 预算驱逐或用户手动执行休眠进入 `Hibernated` 时，保存当前 URL、Enclave Profile 磁盘状态与加密会话检查点至 SQLite WAL，随后终止浏览器进程释放内存；恢复时重新拉起引擎进程并载入检查点。

### 1.4 务实指标与 Benchmark Gate

MVP 不对未经实测的硬件/引擎指标作出无条件承诺（例如固定 30MB 内存、100ms 启动、固定节省 80%–90% Token、休眠绝对 0MB 等均不作为对外硬口径）。所有关键性能目标均以 **Benchmark Gate** 形式在开发周期内实测验收：

| Gate 节点 | 实测项目 | 记录与验证方式 |
| :--- | :--- | :--- |
| **W2 Gate** | 单 Chromium Hand 冷启动耗时、空闲 RSS、典型页面 AXTree 原始体积 vs 压缩快照体积 vs Delta Diff 体积 | Apple Silicon 本机基准脚本输出 JSON 报告，写入版本基线 |
| **W4 Gate** | `concurrency = 6` Swarm 并发下的总 RSS 曲线、RAM 水位触发自动休眠响应时延、MCP 往返延迟 | 6 任务标准回归集压测 |
| **W6 Gate** | 3×3 Swarm Grid 下的 CPU/GPU 占用、Screencast 端到端帧延迟、Zero-restart Takeover 输入回显延迟 | Tauri Desk 实机录制 + 指标采样 |

---

## 2. MVP CLI 契约规范 (`sahasra`)

CLI 由 `crates/sahasra-cli` 编译为单文件二进制 `sahasra`，默认通过 Unix Domain Socket (`~/.sahasra/sahasrad.sock`) 与 `sahasrad` 通信。

### 2.1 全局选项、JSON Envelope 与退出码

**全局选项（适用于所有子命令）**：

| 选项 | 类型 / 默认值 | 说明 |
| :--- | :--- | :--- |
| `--socket <PATH>` | `~/.sahasra/sahasrad.sock`（可用 `SAHASRA_SOCKET` 覆盖） | 指定 `sahasrad` UDS 路径 |
| `--json` | `bool` (`false`) | 以稳定、机器可读的单对象或 NDJSON 格式输出，供脚本/外部工具解析 |
| `-q, --quiet` | `bool` (`false`) | 仅输出必要结果或错误信息 |
| `-v, --verbose` | `count` (`0`) | 递增日志级别（`-v` debug，`-vv` trace），日志输出到 `stderr` |
| `--no-color` | `bool` (`false`) | 禁用 ANSI 彩色输出（同时遵守 `NO_COLOR` 环境变量） |

**统一 JSON Envelope（启用 `--json` 时）**：

```json
{
  "ok": true,
  "data": { "...": "..." },
  "error": null,
  "meta": {
    "request_id": "req_01JEV7M9X2K8P4",
    "daemon_version": "0.1.0-alpha",
    "timestamp": "2026-12-01T14:40:00.123Z"
  }
}
```

失败时 `ok: false`，`data: null`，`error` 固定结构：

```json
{
  "ok": false,
  "data": null,
  "error": {
    "code": "BUDGET_EXCEEDED",
    "message": "RAM budget 4096 MiB would be exceeded by launching hand 'research'",
    "hint": "Hibernate an idle hand with `sahasra hand hibernate <id>` or raise `--ram-budget`.",
    "retryable": true
  },
  "meta": {
    "request_id": "req_01JEV7M9X2K8P5",
    "daemon_version": "0.1.0-alpha",
    "timestamp": "2026-12-01T14:40:02.456Z"
  }
}
```

**统一退出码表（Exit Codes）**：

| 退出码 | 常量名 | 含义 |
| :---: | :--- | :--- |
| `0` | `EXIT_OK` | 执行成功 |
| `1` | `EXIT_RUNTIME_ERR` | 通用运行时错误或未预期内部异常 |
| `2` | `EXIT_USAGE_OR_CONFIG` | CLI 参数无效、TOML 校验失败、或调用了 MVP 未启用的预留子命令 |
| `3` | `EXIT_DAEMON_UNREACHABLE` | `sahasrad` 未启动或 UDS 权限/连接失败 |
| `4` | `EXIT_NOT_FOUND` | 指定的 Hand / Swarm / Enclave 不存在 |
| `5` | `EXIT_BUDGET_REJECTED` | 超出全局 RAM 预算或最大并发槽位，且自动回收未能释放足够空间 |
| `6` | `EXIT_POLICY_OR_TAKEOVER` | 触发 `supervised` 策略拦截、`human_only` 拒绝、或目标 Hand 正处于 Takeover 锁定期 |
| `7` | `EXIT_ENGINE_TIMEOUT` | 浏览器进程启动超时、CDP 断连或页面导航/操作超时 |
| `130` | `EXIT_SIGINT` | 收到 `SIGINT` / `Ctrl+C` 用户主动中断 |

---

### 2.2 核心 7 条 MVP 命令规范

#### 命令 1：`sahasra start` — 启动 `sahasrad` 控制平面

```sh
sahasra start [--foreground] [--ram-budget <SIZE>] [--max-hands <N>] [--config <PATH>] [--socket <PATH>]
```

| 参数 | 默认值 | 说明 |
| :--- | :--- | :--- |
| `--foreground` | `false` | 前台运行（日志直出 `stderr`，适用于开发调试与 systemd/launchd 托管）；默认后台守护化启动并等待健康检查就绪 |
| `--ram-budget <SIZE>` | 系统可用内存的 50%（上限默认 `4GiB`） | 全局浏览器进程 RSS 预算（支持 `2048MiB`、`4GiB`） |
| `--max-hands <N>` | `12` | 单机同时活跃（非休眠）Hand 数量上限 |
| `--config <PATH>` | `~/.sahasra/config.toml` | 全局配置文件路径 |

- **配套辅助命令（同属 Daemon 管理组）**：`sahasra status`（输出 PID、Uptime、RAM 预算与 Hand 统计）、`sahasra stop [--force]`（优雅关闭所有 Hand 与守护进程）。
- **标准输出示例**：
  ```text
  sahasrad started (pid 48210)
    socket     : /Users/eazylee/.sahasra/sahasrad.sock (0600)
    ram_budget : 4096 MiB (soft 70% / hard 85%)
    max_hands  : 12
    engine     : full (Chromium 131.0.6778.85)
  ```
- **JSON 输出示例 (`--json`)**：
  ```json
  {
    "ok": true,
    "data": {
      "pid": 48210,
      "socket": "/Users/eazylee/.sahasra/sahasrad.sock",
      "ram_budget_mb": 4096,
      "max_hands": 12,
      "available_engines": ["full"]
    },
    "error": null,
    "meta": { "request_id": "req_01", "daemon_version": "0.1.0-alpha", "timestamp": "2026-12-01T14:40:00Z" }
  }
  ```
- **常见退出码**：`0`（已启动或已健康运行幂等返回）、`2`（配置非法）、`1`（Socket 占用或绑定失败）。

---

#### 命令 2：`sahasra hand create` — 创建并启动 Hand

```sh
sahasra hand create --name <NAME> \
  [--enclave <ENCLAVE>] \
  [--engine <full|eco>] \
  [--interaction <headless|observe>] \
  [--policy <autonomous|supervised|human_only>] \
  [--url <URL>] \
  [--ram-limit <SIZE>] \
  [--idle-timeout <DUR>]
```

| 参数 | 默认值 | 说明 |
| :--- | :--- | :--- |
| `--name <NAME>` | 自动生成（如 `hand-01`） | 人类可读唯一名称（字母/数字/连字符） |
| `--enclave <ENCLAVE>` | `default` | 绑定的 Enclave Profile（对应 `~/.sahasra/enclaves/<enclave>/`）；若不存在且未设 `--strict` 则按默认模板初始化 |
| `--engine <full\|eco>` | `full` | 引擎模式；**MVP 仅启用 `full`**，传入 `eco` 将明确报错 `ENGINE_NOT_ENABLED_IN_MVP`（退出码 `2`） |
| `--interaction <headless\|observe>` | `headless` | 初始交互模式（`observe` 立即开启低帧率 Screencast 供 Control Deck 观察） |
| `--policy <autonomous\|supervised\|human_only>` | 继承 Enclave 配置（默认 `autonomous`） | 覆盖本次会话权限策略 |
| `--url <URL>` | `about:blank` | 启动后立即导航至初始 URL |
| `--ram-limit <SIZE>` | `1024MiB` | 单个 Hand 软内存提醒阈值 |
| `--idle-timeout <DUR>` | `15m` | 空闲自动休眠时间（`0s` 禁用） |

- **同组生命周期配套命令**：`sahasra hand list`、`sahasra hand inspect <hand>`、`sahasra hand hibernate <hand>`、`sahasra hand close <hand>`。
- **标准输出示例**：
  ```text
  created hand h1 (name: research)
    enclave     : default
    engine      : full (Chromium CDP)
    interaction : headless
    policy      : autonomous
    state       : Running
    url         : https://example.com
  ```
- **JSON 输出示例 (`--json`)**：
  ```json
  {
    "ok": true,
    "data": {
      "hand_id": "h1",
      "uuid": "019381a4-7b2c-7e11-9a10-4f88c2100a01",
      "name": "research",
      "enclave": "default",
      "engine_mode": "full",
      "interaction_mode": "headless",
      "policy": "autonomous",
      "state": "Running",
      "url": "https://example.com",
      "rss_mb": 142
    },
    "error": null,
    "meta": { "request_id": "req_02", "daemon_version": "0.1.0-alpha", "timestamp": "2026-12-01T14:40:05Z" }
  }
  ```
- **常见退出码**：`0`、`2`（传入 `eco` 或非法策略）、`3`（Daemon 未运行）、`5`（超出 RAM 预算或 `max_hands`）、`7`（Chromium 启动或初始导航超时）。

---

#### 命令 3：`sahasra swarm` — 并发任务散射-聚合执行

```sh
sahasra swarm --concurrency <N> --task <FILE.toml> \
  [--ram-budget <SIZE>] \
  [--timeout <DUR>] \
  [--retry <N>] \
  [--out <FILE>] \
  [--watch]
```

| 参数 | 默认值 | 说明 |
| :--- | :--- | :--- |
| `--concurrency <N>` | `4` | 同时执行的 Hand 并发槽位数（受 `sahasrad` 全局 `max_hands` 与 RAM 预算动态约束） |
| `--task <FILE.toml>` | **必填** | Swarm 任务清单路径（可位于 `~/.sahasra/swarms/<name>.toml` 或任意路径） |
| `--ram-budget <SIZE>` | 继承 Daemon 预算 | 本次 Swarm 可用的子预算上限 |
| `--timeout <DUR>` | `5m` | 单个子任务默认超时 |
| `--retry <N>` | `1` | 子任务遇可恢复引擎/网络错误时的自动重试次数 |
| `--out <FILE>` | 仅输出到 `stdout` | 将聚合结果写入指定 JSON/Markdown 文件 |
| `--watch` | `true`（TTY 下） | 实时渲染进度并在全部子任务完成后退出；`--no-watch` 提交后立即返回 `swarm_id` |

**MVP `tasks.toml` 最小契约示例**：

```toml
[swarm]
name = "competitor-pricing-scan"
default_enclave = "research"
engine = "full"
policy = "autonomous"
interaction = "observe"

[[tasks]]
id = "t1"
name = "vendor-a"
url = "https://vendor-a.example.com/pricing"
steps = [
  { action = "wait", selector = "main", timeout_ms = 5000 },
  { action = "snapshot", mode = "full" }
]

[[tasks]]
id = "t2"
name = "vendor-b"
url = "https://vendor-b.example.com/pricing"
steps = [
  { action = "wait", selector = "main", timeout_ms = 5000 },
  { action = "snapshot", mode = "full" }
]
```

- **标准输出示例**：
  ```text
  swarm sw_01JEV7P2 (competitor-pricing-scan)  concurrency=6  budget=4096MiB
  [1/2] t1 (h1:vendor-a)  DONE   2.1s  rss=158MiB
  [2/2] t2 (h2:vendor-b)  DONE   2.4s  rss=164MiB
  summary: 2 succeeded, 0 failed, 0 paused (elapsed 2.5s)
  ```
- **JSON 输出示例 (`--json`)**：启用 `--json --no-watch` 返回 `{ "swarm_id", "status", "total_tasks" }`；启用 `--json --watch` 在结束时返回聚合对象（含 `swarm_id`, `status`, `counts: { succeeded, failed, cancelled, paused }`, `results: [...]`）。
- **常见退出码**：`0`（全部子任务成功）、`1`（部分或全部子任务失败，详情见输出）、`2`（TOML 解析错误）、`5`（预算不足无法启动最小并发 1）、`6`（存在子任务等待人工 Takeover 且到达等待上限）。

---

#### 命令 4：`sahasra top` — Ratatui 终端实时控制仪表盘

```sh
sahasra top [--refresh-ms <MS>] [--filter <STATE|SWARM_ID>] [--no-alt-screen]
```

| 参数 | 默认值 | 说明 |
| :--- | :--- | :--- |
| `--refresh-ms <MS>` | `500` | 本地 UI 刷新间隔（事件仍由 WS 实时驱动） |
| `--filter <EXPR>` | 全部 | 仅展示匹配状态（如 `Paused`）或指定 `swarm_id` 的 Hand |
| `--no-alt-screen` | `false` | 禁用终端备用屏幕缓冲区（便于测试/录屏） |

- **输出模式**：交互式 TTY 全屏 TUI（详细布局与 `g` / `p` / `h` / `q` 快捷键见第 6.2 节）；传入 `--json` 时退化为单次非交互式快照输出（便于监控脚本采集指标，等价于 `GET /v1/hands` + `GET /v1/metrics/budget`）。
- **退出码**：`0`（按 `q` 正常退出）、`3`（`sahasrad` 不可达）、`130`（`Ctrl+C`）。

---

#### 命令 5：`sahasra takeover` — 触发 Zero-restart Takeover 人工接管

```sh
sahasra takeover <HAND_ID_OR_NAME> [--reason <TEXT>] [--open-desk] [--timeout <DUR>] [--wait]
```

| 参数 | 默认值 | 说明 |
| :--- | :--- | :--- |
| `<HAND_ID_OR_NAME>` | **必填** | 目标 Hand 短号（如 `h3`）、名称（如 `hand-03`）或 UUID |
| `--reason <TEXT>` | `"manual cli takeover"` | 记录至审计日志与控制面板横幅的接管原因 |
| `--open-desk` | `false` | 接管后自动唤起/聚焦 `apps/sahasra-desk` 并直接进入该 Hand 焦点视口 |
| `--timeout <DUR>` | `0s`（无超时） | 超时未 `resume` 时触发提醒事件（不会擅自恢复 Agent） |
| `--wait` | `false` | 阻塞当前终端，直到人类在 Desk 或另一终端执行 `sahasra resume` 后返回 |

- **标准输出示例**：
  ```text
  takeover acquired on h3 (hand-03)
    state            : Paused (Takeover)
    agent_queue      : frozen (1 pending command held)
    zero_restart     : true (Chromium pid 48312 preserved)
    next             : interact in Control Deck, then press Esc or run `sahasra resume hand-03`
  ```
- **JSON 输出示例 (`--json`)**：返回 `{ "hand_id": "h3", "state": "Paused", "pause_reason": "Takeover", "takeover_token": "tk_01JEV8", "agent_queue_frozen": true, "screencast_ws": "/v1/hands/h3/stream" }`。
- **常见退出码**：`0`、`4`（Hand 不存在）、`6`（已被另一操作员持有接管锁，或引擎处于不可接管状态）。

---

#### 命令 6：`sahasra resume` — 归还控制权或从休眠恢复

```sh
sahasra resume <HAND_ID_OR_NAME> [--snapshot] [--note <TEXT>] [--from-hibernate]
```

| 参数 | 默认值 | 说明 |
| :--- | :--- | :--- |
| `<HAND_ID_OR_NAME>` | **必填** | 目标 Hand 短号、名称或 UUID |
| `--snapshot` | `true` | 恢复前刷新一次最新页面 AXTree 快照并递增 `snapshot_rev`，避免 Agent 使用接管前失效句柄 |
| `--note <TEXT>` | 无 | 人类留给 Agent 的简短交接备注（例如 `"2FA login completed, now on dashboard"`），将通过 MCP 返回给等待中的 Agent |
| `--from-hibernate` | 自动检测 | 当目标处于 `Hibernated` 时触发 Session Resume 重新拉起引擎并加载检查点 |

- **标准输出示例**：
  ```text
  resumed hand h3 (hand-03)
    transition   : Paused(Takeover) -> Running(Headless)
    url          : https://app.example.com/dashboard
    snapshot_rev : 14 (refreshed)
    agent_queue  : unfrozen
  ```
- **JSON 输出示例 (`--json`)**：返回 `{ "hand_id": "h3", "previous_state": "Paused", "state": "Running", "url": "https://app.example.com/dashboard", "snapshot_rev": 14, "human_note": "2FA login completed" }`。
- **常见退出码**：`0`、`4`（Hand 不存在）、`7`（从休眠恢复拉起进程失败）。

---

#### 命令 7：`sahasra mcp` — 启动 Agent-Agnostic MCP 桥接服务

```sh
sahasra mcp [--transport <stdio>] [--socket <PATH>] [--enclave-allow <LIST>] [--read-only] [--client-name <NAME>]
```

| 参数 | 默认值 | 说明 |
| :--- | :--- | :--- |
| `--transport <stdio>` | `stdio` | MVP 固定采用标准 `stdio` 传输（兼容 Claude Code / Codex / OpenClaw 原生 MCP 加载）；`sse` / Streamable HTTP 留待后续扩展 |
| `--socket <PATH>` | `~/.sahasra/sahasrad.sock` | 上游 `sahasrad` UDS 路径 |
| `--enclave-allow <LIST>` | 全部非 `human_only` Enclave | 逗号分隔的白名单（如 `research,staging`），限制当前 Agent 会话可见的 Enclave |
| `--read-only` | `false` | 只读观测模式（仅允许 `hand_list`、`hand_snapshot`、`swarm_status`，屏蔽写操作与导航） |
| `--client-name <NAME>` | 自动从 MCP `initialize.clientInfo.name` 提取 | 显示在 Control Deck 虚拟光标胶囊上的 Agent 标签（如 `claude-code`、`codex`） |

- **输出模式**：`stdout` 严格保留给 JSON-RPC 2.0 MCP 协议帧；所有诊断日志强制写入 `stderr`，绝不污染 `stdout`。
- **外部 Agent 接入配置示例（Claude Code / Codex 通用 MCP JSON）**：
  ```json
  {
    "mcpServers": {
      "sahasra": {
        "command": "sahasra",
        "args": ["mcp", "--client-name", "claude-code"]
      }
    }
  }
  ```
- **常见退出码**：`0`（客户端关闭 stdin 正常退出）、`3`（启动握手时无法连接 `sahasrad`）。

---

### 2.3 Phase 4–6 扩展命令预留语法（向前兼容）

为保证脚本命名空间稳定，MVP CLI 解析器已注册以下 4 条预留子命令（标注为 `experimental / planned`），在 MVP 阶段调用将打印明确路线图提示并以退出码 `2` 返回 `NOT_IMPLEMENTED_IN_MVP`：

| 预留命令 | 预留语法 | 目标阶段 | 职责说明 |
| :--- | :--- | :---: | :--- |
| **`sahasra orchestrate`** | `sahasra orchestrate --dag <workflow.toml> [--resume <run-id>] [--approve <node-id>]` | Phase 4 (W7–8) | 基于 `petgraph` DAG 的浏览器 + CLI 混合工作流编排、节点检查点续跑与人工审批门禁。 |
| **`sahasra exec`** | `sahasra exec --enclave <name> [--hand <id>] -- <cmd> [args...]` | Phase 4 (W7–8) | 在指定 Enclave 统一执行环境中运行 CLI Hand / 终端子命令。 |
| **`sahasra env`** | `eval "$(sahasra env <name> [--shell <zsh\|bash\|fish>])"` | Phase 4 (W7–8) | 输出与指定 Enclave 绑定的代理、环境变量与会话上下文导出语句。 |
| **`sahasra sync`** | `sahasra sync --hands <h1,h2,...> [--leader <h1>] [--jitter <ms>] [--vars <file.toml>]` | Phase 6 (W11–12+) | Human Multi-Cursor 语义级多窗口同步（支持 `{{email}}`/`{{totp}}` 模板变量，遵守 `allow_multi_cursor` 安全开关）。 |

---

## 3. MCP 工具集规范 (`sahasra mcp`)

### 3.1 架构边界与安全不变量

- **无状态薄桥接**：`sahasra mcp` 不直接持有浏览器子进程，而是基于 `rmcp` 将外部 Agent 的 MCP `tools/call` 翻译为 `sahasrad` UDS 请求，同时将 `clientInfo.name` 透传给 `sahasrad` 用于 Control Deck 虚拟光标归属标注与审计。
- **策略硬隔离**：
  - `policy = "human_only"` 的 Enclave 与其内部 Hand 对 MCP **完全不可见**（`hand_list` 自动过滤，显式按 ID 访问返回 `POLICY_FORBIDDEN`，不泄露 URL/标题/DOM）。
  - `policy = "supervised"` 的 Hand 在命中 `pause_on_urls` 或高风险动作（如提交表单、支付按钮）时，`sahasrad` 自动暂停队列并返回 `POLICY_TAKEOVER_REQUIRED`，引导 Agent 通知人类接管。

### 3.2 短句柄 (`@h3:e14`)、Delta Diff 与 Batch 约定

1. **稳定短句柄格式 `@h<hand_seq>:e<elem_seq>`**：
   - `h<hand_seq>`：`sahasrad` 运行期内单调递增的 Hand 逻辑短号（如 `h1`, `h2`, `h3`），大幅减少 LLM 上下文中重复传递 36 字符 UUID 的开销。
   - `e<elem_seq>`：在 `sahasra-proto` 压缩 AXTree 阶段为每个可交互或语义关键节点分配的递增整数索引（如 `e14`），绑定至 Chromium 底层 `backendDOMNodeId` 并附带 `snapshot_rev`。
   - **防陈旧机制（Stale Ref Protection）**：客户端调用 `hand_act` 时传入 `@h3:e14`（可选携带 `expected_rev`）。若页面导航或 DOM 节点已卸载，驱动返回 `STALE_ELEMENT_REF` 与最新 `snapshot_rev`，禁止静默点错坐标。
2. **紧凑 AXTree 快照与 Delta Diff**：
   - `mode = "full"`：返回紧凑缩进文本，剔除不可见与纯布局容器节点，格式示例：
     ```text
     [hand=h3 rev=12 url="https://shop.example.com/checkout" title="Checkout"]
     @h3:e1  heading "Order Summary"
     @h3:e4  textbox "Promo code" value=""
     @h3:e5  button "Apply"
     @h3:e14 button "Place Order" [supervised-guard]
     ```
   - `mode = "diff"`：对比上一次成功快照游标（或显式 `since_rev`），仅输出变更行（`+` 新增、`-` 移除、`~` 属性变化）：
     ```text
     [hand=h3 diff=12->13 url="https://shop.example.com/checkout"]
     ~ @h3:e4 textbox "Promo code" value="SAVE10"
     + @h3:e18 status "Discount -$10.00 applied"
     ```
   - 当页面无结构性交互变化时返回 `changed: false` 与空 `diff`，显著减少 LLM 无效重试和上下文膨胀。
3. **Batch 宏执行**：允许 Agent 在单次 `hand_batch` 调用中提交 1–20 条原子步骤（如 `fill` → `fill` → `click` → `wait`），由 `sahasrad` 本地顺序执行并在末尾统一返回一次 Delta Diff，降低模型往返轮次。

### 3.3 MVP 10 个 MCP Tools 完整契约

| # | Tool 名称 | 核心用途 |
| :-: | :--- | :--- |
| 1 | `hand_create` | 创建一个新 Browser Hand（MVP 固定 `full` 引擎） |
| 2 | `hand_list` | 列出当前 Agent 可见的全部 Hand 状态与资源摘要 |
| 3 | `hand_navigate` | 导航至目标 URL，支持前进/后退/刷新与加载等待 |
| 4 | `hand_snapshot` | 获取紧凑 AXTree 全量快照或增量 Delta Diff（含 `@hN:eM` 句柄） |
| 5 | `hand_act` | 对指定短句柄执行原子交互（点击、输入、按键、选择、滚动、等待等） |
| 6 | `hand_batch` | 本地连续执行一组动作宏并返回最终状态/增量快照 |
| 7 | `swarm_run` | 提交多目标并发任务批处理（散射-聚合） |
| 8 | `swarm_status` | 查询指定 Swarm 进度、子 Hand 状态与聚合输出 |
| 9 | `hand_request_takeover` | Agent 主动挂起并请求人类接管（登录/MFA/支付/高敏确认） |
| 10 | `hand_close` | 关闭 Hand 释放资源，或切换为 `hibernate` 执行 Session Resume 休眠 |

下面给出每个工具的精确入参 / 出参契约：

#### 1. `hand_create`
- **Input**:
  ```json
  {
    "name": "research-docs",
    "enclave": "default",
    "engine": "full",
    "interaction": "headless",
    "policy": "autonomous",
    "url": "https://docs.rs",
    "idle_timeout_sec": 900
  }
  ```
  （除可选字段外全部具备默认值：`engine="full"`, `interaction="headless"`, `enclave="default"`）
- **Output**:
  ```json
  {
    "hand_id": "h3",
    "name": "research-docs",
    "enclave": "default",
    "engine_mode": "full",
    "interaction_mode": "headless",
    "policy": "autonomous",
    "state": "Running",
    "url": "https://docs.rs",
    "snapshot_rev": 1
  }
  ```

#### 2. `hand_list`
- **Input**: `{ "state_filter": "Running", "enclave": "default", "include_hibernated": true }`（所有字段可选）
- **Output**:
  ```json
  {
    "hands": [
      {
        "hand_id": "h3",
        "name": "research-docs",
        "enclave": "default",
        "engine_mode": "full",
        "interaction_mode": "observe",
        "policy": "supervised",
        "state": "Running",
        "url": "https://docs.rs",
        "rss_mb": 162,
        "snapshot_rev": 12
      }
    ],
    "budget": { "used_mb": 640, "limit_mb": 4096, "watermark": "normal" }
  }
  ```

#### 3. `hand_navigate`
- **Input**:
  ```json
  {
    "hand_id": "h3",
    "action": "goto",
    "url": "https://example.com/login",
    "wait_until": "domcontentloaded",
    "timeout_ms": 15000,
    "return_snapshot": true
  }
  ```
  （`action`: `"goto" | "back" | "forward" | "reload"`；`wait_until`: `"load" | "domcontentloaded" | "networkidle"`）
- **Output**:
  ```json
  {
    "hand_id": "h3",
    "url": "https://example.com/login",
    "title": "Sign In",
    "http_status": 200,
    "snapshot_rev": 13,
    "snapshot": "[hand=h3 rev=13 ...]"
  }
  ```

#### 4. `hand_snapshot`
- **Input**:
  ```json
  {
    "hand_id": "h3",
    "mode": "diff",
    "since_rev": 12,
    "max_nodes": 250,
    "include_viewport_text": false
  }
  ```
  （`mode`: `"full" | "diff"`，默认 `"full"`）
- **Output**:
  ```json
  {
    "hand_id": "h3",
    "mode": "diff",
    "from_rev": 12,
    "snapshot_rev": 13,
    "changed": true,
    "url": "https://shop.example.com/checkout",
    "title": "Checkout",
    "content": "~ @h3:e4 textbox \"Promo code\" value=\"SAVE10\"\n+ @h3:e18 status \"Discount -$10.00 applied\"",
    "node_count": 48,
    "truncated": false
  }
  ```

#### 5. `hand_act`
- **Input**:
  ```json
  {
    "hand_id": "h3",
    "action": "click",
    "ref": "@h3:e14",
    "value": null,
    "key": null,
    "delta_y": null,
    "expected_rev": 13,
    "return_diff": true,
    "timeout_ms": 8000
  }
  ```
  - `action` 枚举：`"click" | "dblclick" | "fill" | "type" | "press" | "select" | "hover" | "scroll" | "wait"`
  - 执行同时向 `sahasrad` 事件总线发射虚拟光标事件（`cursor.moved` + `cursor.action`），供 Swarm Grid 实时渲染。
- **Output**:
  ```json
  {
    "hand_id": "h3",
    "ok": true,
    "executed_action": "click",
    "ref": "@h3:e14",
    "snapshot_rev": 14,
    "url": "https://shop.example.com/confirmation",
    "diff": "+ @h3:e22 heading \"Order Confirmed\""
  }
  ```

#### 6. `hand_batch`
- **Input**:
  ```json
  {
    "hand_id": "h3",
    "expected_rev": 12,
    "stop_on_error": true,
    "return_diff": true,
    "steps": [
      { "action": "fill", "ref": "@h3:e4", "value": "SAVE10" },
      { "action": "click", "ref": "@h3:e5" },
      { "action": "wait", "ms": 800 }
    ]
  }
  ```
- **Output**:
  ```json
  {
    "hand_id": "h3",
    "completed_steps": 3,
    "total_steps": 3,
    "halted_reason": null,
    "snapshot_rev": 13,
    "diff": "~ @h3:e4 textbox \"Promo code\" value=\"SAVE10\"\n+ @h3:e18 status \"Discount -$10.00 applied\""
  }
  ```
  （若某一步触发 `supervised` 拦截，立即停止后续步骤，`halted_reason: "POLICY_TAKEOVER_REQUIRED"`，并自动将 Hand 切入 `Paused[Takeover]`）

#### 7. `swarm_run`
- **Input**:
  ```json
  {
    "name": "docs-audit",
    "concurrency": 4,
    "enclave": "research",
    "interaction": "observe",
    "wait": false,
    "tasks": [
      { "id": "t1", "url": "https://a.example.com", "steps": [{ "action": "snapshot", "mode": "full" }] },
      { "id": "t2", "url": "https://b.example.com", "steps": [{ "action": "snapshot", "mode": "full" }] }
    ]
  }
  ```
- **Output**:
  ```json
  {
    "swarm_id": "sw_01JEV7P2",
    "status": "Running",
    "concurrency": 4,
    "total_tasks": 2,
    "assigned_hands": ["h4", "h5"]
  }
  ```

#### 8. `swarm_status`
- **Input**: `{ "swarm_id": "sw_01JEV7P2", "include_results": true }`
- **Output**:
  ```json
  {
    "swarm_id": "sw_01JEV7P2",
    "status": "Completed",
    "counts": { "queued": 0, "running": 0, "paused": 0, "succeeded": 2, "failed": 0 },
    "tasks": [
      { "id": "t1", "hand_id": "h4", "state": "Succeeded", "elapsed_ms": 1820, "snapshot_rev": 2, "summary": "..." },
      { "id": "t2", "hand_id": "h5", "state": "Succeeded", "elapsed_ms": 2110, "snapshot_rev": 2, "summary": "..." }
    ]
  }
  ```

#### 9. `hand_request_takeover`
- **Input**:
  ```json
  {
    "hand_id": "h3",
    "reason": "MFA verification required on login page",
    "category": "auth",
    "wait_for_resume": true,
    "timeout_sec": 300
  }
  ```
  （`category`: `"auth" | "captcha" | "payment" | "approval" | "other"`）
- **Output**:
  - 当 `wait_for_resume: false`：立即返回 `{ "hand_id": "h3", "state": "Paused", "pause_reason": "Takeover", "notified_clients": 2 }`。
  - 当 `wait_for_resume: true`：挂起直至人类按 `Esc` 或运行 `sahasra resume`，随后返回：
    ```json
    {
      "hand_id": "h3",
      "state": "Running",
      "resumed": true,
      "human_note": "MFA done, redirected to workspace",
      "url": "https://app.example.com/home",
      "snapshot_rev": 15,
      "snapshot": "[hand=h3 rev=15 ...]"
    }
    ```

#### 10. `hand_close`
- **Input**: `{ "hand_id": "h3", "mode": "close" }`（`mode`: `"close" | "hibernate"`，默认 `"close"`）
- **Output**:
  ```json
  {
    "hand_id": "h3",
    "state": "Closed",
    "freed_rss_mb": 168,
    "checkpoint_saved": false
  }
  ```

### 3.4 MCP 统一错误码

所有 MCP Tool 错误均返回 `isError: true` 且附带结构化 JSON 负载（`code`, `message`, `hand_id`, `snapshot_rev`, `suggested_action`）：

| 错误码 | 触发场景 | Agent 建议恢复动作 |
| :--- | :--- | :--- |
| `DAEMON_UNREACHABLE` | UDS 连接失败 | 提示用户运行 `sahasra start` |
| `HAND_NOT_FOUND` | 短号或名称不存在 | 调用 `hand_list` 校验可用 Hand |
| `STALE_ELEMENT_REF` | `@hN:eM` 节点已失效或 `expected_rev` 过旧 | 调用 `hand_snapshot(mode="full")` 获取新句柄 |
| `HAND_IN_TAKEOVER` | 人类正在接管，Agent 指令被冻结 | 等待 `takeover.released` 或稍后重试 |
| `POLICY_TAKEOVER_REQUIRED` | 命中 `supervised` 规则需人工介入 | 提示用户查看 Control Deck 或 `sahasra takeover` |
| `POLICY_FORBIDDEN` | 试图访问 `human_only` Enclave 或在 `--read-only` 下执行写操作 | 停止操作并告知用户策略限制 |
| `BUDGET_EXCEEDED` | RAM 预算或并发上限已满 | 调用 `hand_close(mode="hibernate")` 释放空闲 Hand |
| `ENGINE_TIMEOUT` | CDP 调用或页面等待超时 | 提高 `timeout_ms` 或调用 `hand_snapshot` 检查页面状态 |

---

## 4. 本地控制面协议（UDS / HTTP / WebSocket）

### 4.1 传输层与本地安全边界

- **主传输**：Axum HTTP/1.1 + WebSocket over Unix Domain Socket `~/.sahasra/sahasrad.sock`。
- **权限控制**：`sahasrad` 启动时确保 `~/.sahasra/` 目录权限 `0700`、Socket 文件权限 `0600`（仅当前 OS 用户可访问）；启动前校验并清理陈旧无效的 stale socket 文件。
- **Tauri Desktop (`apps/sahasra-desk`) 访问方式**：Tauri Rust 后端直接连接 UDS，通过 Tauri IPC / 本地双向流转发至 React UI，**不在 MVP 默认暴露任何 TCP `0.0.0.0` 或公网监听端口**。
- **可选开发调试端口**：仅在显式设置 `SAHASRA_DEBUG_HTTP=127.0.0.1:<port>` 时开启 loopback 监听，且必须强制校验每次启动随机生成的 256-bit `Authorization: Bearer <token>`。

### 4.2 REST API `/v1` 端点规范

所有响应均遵循第 2.1 节统一 JSON Envelope 格式；非 `2xx` 映射标准 HTTP 状态码（`400`, `403`, `404`, `409`, `429`, `500`, `504`）。

| 分类 | Method & Path | 说明 | 关键状态码 |
| :--- | :--- | :--- | :--- |
| **Daemon** | `GET /v1/health` | 健康检查、版本号、可用引擎列表、Uptime | `200` |
| **Daemon** | `GET /v1/metrics/budget` | 全局 RAM 预算、总 RSS、水位状态与各 Hand 内存占比 | `200` |
| **Daemon** | `POST /v1/daemon/shutdown` | 触发优雅关机（`{ "force": false }`） | `202` |
| **Hands** | `GET /v1/hands` | 列出 Hand 列表（支持 `?state=&enclave=&include_hibernated=`） | `200` |
| **Hands** | `POST /v1/hands` | 创建并启动 Hand（触发 RAM 预算准入检查） | `201`, `429`, `504` |
| **Hands** | `GET /v1/hands/{id}` | 获取单个 Hand 详情、最新 URL、RSS 与策略状态 | `200`, `404` |
| **Hands** | `DELETE /v1/hands/{id}` | 关闭 Hand 并终止对应浏览器进程 | `200`, `404` |
| **Actions** | `POST /v1/hands/{id}/navigate` | 导航控制（`goto` / `back` / `forward` / `reload`） | `200`, `409`, `504` |
| **Actions** | `POST /v1/hands/{id}/snapshot` | 获取紧凑 AXTree 全量快照或 Delta Diff | `200`, `409` |
| **Actions** | `POST /v1/hands/{id}/act` | 执行单个短句柄动作并广播虚拟光标事件 | `200`, `409`, `422` |
| **Actions** | `POST /v1/hands/{id}/batch` | 执行批量宏动作序列 | `200`, `409`, `422` |
| **Lifecycle** | `POST /v1/hands/{id}/takeover` | 触发 Zero-restart Takeover，冻结 Agent 队列 | `200`, `409` |
| **Lifecycle** | `POST /v1/hands/{id}/resume` | 释放接管锁或从 `Hibernated` 触发 Session Resume | `200`, `409` |
| **Lifecycle** | `POST /v1/hands/{id}/pause` | 普通暂停/冻结 Agent 执行（不强制占用聚焦接管锁） | `200`, `409` |
| **Lifecycle** | `POST /v1/hands/{id}/hibernate` | 保存检查点并休眠释放浏览器进程 | `200`, `409` |
| **Lifecycle** | `PATCH /v1/hands/{id}/interaction-mode` | 切换 `headless` <-> `observe`（`{ "interaction_mode": "observe" }`） | `200`, `409` |
| **Swarm** | `POST /v1/swarms` | 提交 Swarm 并发任务批 | `201`, `429` |
| **Swarm** | `GET /v1/swarms` | 列出活跃及近期 Swarm 运行记录 | `200` |
| **Swarm** | `GET /v1/swarms/{id}` | 查询指定 Swarm 详细状态与子任务结果 | `200`, `404` |
| **Swarm** | `POST /v1/swarms/{id}/cancel` | 取消运行中 Swarm 的未完成子任务 | `200`, `404` |
| **Enclave** | `GET /v1/enclaves` | 列出已配置的 Enclave 摘要与策略模式 | `200` |

### 4.3 WebSocket 事件流协议

提供两条专用 WebSocket 通道，避免高吞吐 Screencast 帧流阻塞控制面状态事件：

1. **全局控制事件流：`GET /v1/events`（WebSocket Upgrade）**
   - 用于 `sahasra top`、`apps/sahasra-desk` 全局状态头、虚拟光标层、Takeover 告警与内存预算推送。
   - 连接后客户端可发送订阅控制帧按需过滤：
     ```json
     {
       "type": "subscribe",
       "topics": ["hand", "cursor", "takeover", "budget", "swarm"],
       "hand_ids": ["*"]
     }
     ```
2. **单 Hand 视口与输入流：`GET /v1/hands/{id}/stream`（WebSocket Upgrade）**
   - 承载高频 `screencast.frame` 下行图像帧与 Takeover 态下的上行键鼠透传指令（`input.*`），支持 Query 参数 `?profile=grid|focus&max_fps=8`（Grid 缩略图默认 `4–8 FPS`、JPEG 质量 `60`；进入 Takeover 焦点态自动升级为 `24–30 FPS`、质量 `80`）。

**统一事件信封（Server → Client）**：

```json
{
  "seq": 1042,
  "ts": "2026-12-01T14:42:10.312Z",
  "type": "<event_type>",
  "hand_id": "h3",
  "payload": {}
}
```

**核心消息类型规范**：

| 类别 | `type` | 方向 | Payload 核心字段 |
| :--- | :--- | :---: | :--- |
| **Hand 状态变更** | `hand.state_changed` | S → C | `from_state`, `to_state`, `engine_mode`, `interaction_mode`, `pause_reason`, `url`, `rss_mb`, `reason` |
| **虚拟光标移动** | `cursor.moved` | S → C | `actor` (`agent`\|`human`), `agent_label`, `color_token`, `x`, `y`, `viewport_w`, `viewport_h` |
| **虚拟光标动作** | `cursor.action` | S → C | `actor`, `agent_label`, `color_token`, `action` (`click`\|`type`\|`hover`\|`scroll`), `x`, `y`, `target_ref`, `label` |
| **Screencast 帧** | `screencast.frame` | S → C | `frame_id`, `format` (`jpeg`\|`webp`), `width`, `height`, `device_scale`, `data_b64`（或二进制帧头 + 图像字节） |
| **Screencast 背压确认** | `screencast.ack` | C → S | `frame_id`（服务端维持 `max_in_flight = 2`，客户端未 ACK 时自动丢弃旧帧防队列堆积） |
| **人工接管请求** | `takeover.requested` | S → C | `requested_by` (`agent`\|`policy`\|`human`), `category`, `reason`, `url`, `urgent` |
| **人工接管锁定** | `takeover.acquired` | S → C | `owner_client`, `takeover_token`, `agent_queue_depth`, `zero_restart: true` |
| **人工接管释放** | `takeover.released` | S → C | `released_by`, `human_note`, `new_snapshot_rev`, `url` |
| **人工输入透传** | `input.mouse` / `input.keyboard` / `input.wheel` | C → S | `takeover_token`, 坐标/按键/修饰键/滚动增量（仅当 Hand 处于 `Paused[Takeover]` 且 token 匹配时透传至 CDP `Input.dispatch*`） |
| **内存预算告警** | `budget.warning` / `budget.critical` / `budget.action_taken` | S → C | `used_mb`, `limit_mb`, `ratio`, `watermark` (`soft`\|`hard`), `affected_hands`, `action` (`notify`\|`hibernate_idle`) |
| **Swarm 进度** | `swarm.progress` | S → C | `swarm_id`, `status`, `completed`, `running`, `paused`, `failed`, `total`, `active_hand_ids` |

**典型事件 JSON 示例**：

```json
{
  "seq": 1088,
  "ts": "2026-12-01T14:43:01.045Z",
  "type": "cursor.action",
  "hand_id": "h3",
  "payload": {
    "actor": "agent",
    "agent_label": "claude-code",
    "color_token": "cyan-500",
    "action": "click",
    "x": 642,
    "y": 418,
    "target_ref": "@h3:e14",
    "label": "Place Order"
  }
}
```

```json
{
  "seq": 1089,
  "ts": "2026-12-01T14:43:01.112Z",
  "type": "budget.action_taken",
  "hand_id": "h1",
  "payload": {
    "used_mb": 3560,
    "limit_mb": 4096,
    "ratio": 0.869,
    "watermark": "hard",
    "affected_hands": ["h1"],
    "action": "hibernate_idle"
  }
}
```

---

## 5. 核心状态机设计

### 5.1 Hand 生命周期状态机

```mermaid
stateDiagram-v2
    [*] --> Created : hand_create
    Created --> Starting : launch Full Engine
    Created --> Failed : budget or config rejected

    Starting --> Running : CDP connected
    Starting --> Failed : launch timeout or crash

    state Running {
        [*] --> Headless
        Headless --> Observe : attach screencast
        Observe --> Headless : detach screencast
    }

    state Paused {
        [*] --> Takeover
        Takeover --> Approval : policy gate pending
        Approval --> Takeover : human opens viewport
    }

    Running --> Paused : takeover request or supervised hit
    Paused --> Running : Esc or sahasra resume

    Running --> Hibernated : hibernate and save checkpoint
    Paused --> Hibernated : budget evict or manual hibernate
    Hibernated --> Starting : Session Resume

    Running --> Closed : hand_close
    Paused --> Closed : hand_close
    Hibernated --> Closed : hand_close
    Running --> Failed : Chromium crash
    Paused --> Failed : Chromium crash

    Failed --> Starting : retry launch
    Failed --> Closed : cleanup
    Closed --> [*]
```

### 5.2 状态不变量与行为矩阵

| 状态 | 子态 | 浏览器进程 | CDP 连接 | Agent 指令队列 | RAM 预算计费 | 关键说明 |
| :--- | :--- | :---: | :---: | :---: | :---: | :--- |
| **`Created`** | — | 无 | 无 | 未开启 | 预留配额 | 已通过基础校验并在 SQLite 注册元数据 |
| **`Starting`** | — | 拉起中 | 握手中 | 排队等待就绪 | 计入监控 | 拉起 Chromium Full Engine 或执行 Session Resume 恢复检查点 |
| **`Running`** | `Headless` | 运行 | 活跃 | **正常执行** | 实时 RSS | 默认自主执行态，无 Screencast 编码开销 |
| **`Running`** | `Observe` | 运行 | 活跃 | **正常执行** | 实时 RSS | 开启低帧率 Screencast，Control Deck 只读观察多光标动态 |
| **`Paused`** | `Takeover` | **保持运行** | **活跃（高帧率）** | **严格冻结** | 实时 RSS | Zero-restart Takeover 态；允许人类输入透传，Agent 新指令阻塞或返回 `HAND_IN_TAKEOVER` |
| **`Paused`** | `Approval` | **保持运行** | 活跃 | **严格冻结** | 实时 RSS | 命中 `supervised` 规则挂起，等待人类审批放行或切入 `Takeover` 亲自处理 |
| **`Hibernated`** | — | **已终止** | 无 | 拒绝（提示 Resume） | **已释放** | Profile 磁盘数据 + 检查点已写入 SQLite WAL，可经 Session Resume 恢复 |
| **`Failed`** | — | 已退出/清理 | 无 | 拒绝 | 0 | 记录崩溃原因与退出码，支持重试或归档关闭 |
| **`Closed`** | — | 已终止 | 无 | 拒绝 | 0 | 终态，保留审计元数据，可选保留或清理临时 Profile |

### 5.3 Zero-restart Takeover 交互时序图

```mermaid
sequenceDiagram
    autonumber
    participant Agent as External Agent (MCP)
    participant Daemon as sahasrad (Control Plane)
    participant Engine as Chromium Full Engine (CDP)
    participant Deck as Control Deck / sahasra top
    participant Human as Human Operator

    alt Agent-initiated or Supervised Policy Hit
        Agent->>Daemon: hand_request_takeover(h3, reason)
    else Human-initiated from Swarm Grid or CLI
        Human->>Deck: Press 1-9 / Click Card / sahasra takeover h3
        Deck->>Daemon: POST /v1/hands/h3/takeover
    end

    Daemon->>Daemon: Transition Running -> Paused(Takeover)
    Daemon->>Daemon: Freeze Agent command queue & acquire human lock
    Daemon-->>Agent: Hold pending queue / return HAND_IN_TAKEOVER
    Daemon->>Engine: CDP Page.startScreencast (focus FPS profile)
    Daemon-->>Deck: WS takeover.acquired + screencast.frame

    loop Interactive Human Control (Zero-restart)
        Human->>Deck: Mouse click / keyboard typing / wheel scroll
        Deck->>Daemon: WS input.mouse / input.keyboard / input.wheel
        Daemon->>Engine: CDP Input.dispatchMouseEvent / dispatchKeyEvent
        Engine-->>Daemon: CDP Page.screencastFrame
        Daemon-->>Deck: WS screencast.frame (ACK flow control)
    end

    alt Release via Control Deck
        Human->>Deck: Press Esc (optional human_note)
        Deck->>Daemon: POST /v1/hands/h3/resume
    else Release via CLI
        Human->>Daemon: sahasra resume h3 --snapshot --note
    end

    Daemon->>Engine: Downgrade or stop focus screencast
    Daemon->>Engine: Capture fresh AXTree & URL (increment snapshot_rev)
    Engine-->>Daemon: Fresh AXTree + current URL
    Daemon->>Daemon: Release human lock & Transition Paused -> Running
    Daemon-->>Deck: WS takeover.released
    Daemon-->>Agent: Unfreeze queue + deliver fresh snapshot_rev & human_note
```

### 5.4 Takeover 锁竞争与边界异常处理

1. **互斥接管锁**：同一时刻每个 Hand 仅允许一个 `takeover_token` 生效；若多个客户端同时点击接管，后到者收到 `409 Conflict`（可选择只读旁观，或显式 `force: true` 抢占并在审计日志记录）。
2. **指令原子边界**：若接管触发时 Agent 正处于某个原子 CDP 动作执行中，`sahasrad` 等待该单步完成（上限 `1000ms`）后再冻结队列，避免页面处于半点击或按键未抬起状态。
3. **进程异常崩溃**：若 Chromium 在 Takeover 期间意外退出，`sahasrad` 立即释放接管锁、将 Hand 切换至 `Failed` 并向 Control Deck 弹出重建提示，不让人类陷入死锁画面。
4. **快照基线强刷新**：每次 `resume` 必须递增 `snapshot_rev` 并刷新短句柄映射表，强制杜绝 Agent 在人类登录/跳转页面后继续误点旧句柄。

---

## 6. Control Deck（Swarm Grid + TUI）UX 规范

### 6.1 Tauri v2 Desktop Control Deck (`apps/sahasra-desk`)

Control Deck 是 Sahasra 的桌面可视化控制面，采用 Tauri v2 + React 构建，常驻系统托盘/菜单栏并可一键展开主窗口。

#### 界面信息架构与线框

```text
+--------------------------------------------------------------------------------------+
| [● sahasrad OK · 0.4ms]  Hands: 6 Run · 1 Takeover · 2 Hib   RAM: [██████░░] 2.8/4GB |
| Swarm: competitor-scan [4/6]                 Grid: [2x2] [3x3*] [4x4]   [Pause All]  |
+--------------------------------------------------------------------------------------+
| +-------------------------+ +-------------------------+ +-------------------------+  |
| | [1] h1 · research 158MB | | [2] h2 · billing  174MB | | [3] h3 · auth     192MB |  |
| | docs.rs          [AUTO] | | stripe.com      [SUPV]  | | [! TAKEOVER NEEDED]     |  |
| |                         | |                         | |                         |  |
| |    (Live Screencast)    | |    (Live Screencast)    | |    (Live Screencast)    |  |
| |      ↗ [Claude · h1]    | |      ◉ [Codex · h2]     | |   Waiting for 2FA...    |  |
| |                         | |                         | |                         |  |
| | act: scroll @h1:e8      | | act: fill @h2:e11       | | [Press 3 to Takeover]   |  |
| +-------------------------+ +-------------------------+ +-------------------------+  |
| +-------------------------+ +-------------------------+ +-------------------------+  |
| | [4] h4 · scan-a   148MB | | [5] h5 · scan-b   151MB | | [6] h6 · scan-c   146MB |  |
| | ...                     | | ...                     | | ...                     |  |
+--------------------------------------------------------------------------------------+
| Keys: [1-9] Takeover   [Esc] Resume Agent   [Space] Pause/Resume   [[] / []] Density |
+--------------------------------------------------------------------------------------+
```

#### 核心 UX 规范

1. **全局状态头部（Status Header）**：
   - **Daemon 状态灯**：绿色（已连 UDS + 延迟毫秒）、琥珀色（重连中）、红色（`sahasrad` 未启动，提供一键 `Start Daemon` 按钮）。
   - **Active Hands 计数**：分色展示 `Running`、`Takeover`（有待接管时脉动高亮）与 `Hibernated` 数量。
   - **RAM 预算水位条**：实时展示 `Used / Budget`；`<70%` 绿色正常、`70%–85%` 琥珀色软水位预警、`>85%` 红色硬水位并标注最近一次自动休眠记录。
   - **Swarm 进度条**：当前活跃 Swarm 名称与完成进度比（如 `4/6`）。
2. **Swarm Grid 布局密度**：
   - 支持 **`2×2`**（4 路高清观察）、**`3×3`**（9 路默认均衡视图）、**`4×4`**（16 路高密度全景）；超出当前页容量支持分页切换。
   - **告警自动置顶**：任何进入 `Paused[Takeover]` 或 `Paused[Approval]` 的 Hand 卡片自动获得高亮琥珀/红边框并可按筛选键 `f` 一键聚焦。
3. **彩色虚拟光标与点击涟漪（Agent Multi-Cursor Overlay）**：
   - 每个接入的外部 Agent 来源分配稳定高对比度色板（如 `claude-code` = Cyan、`codex` = Emerald、`openclaw` = Violet、`swarm-worker` = Amber），悬浮胶囊标签显示 `<Agent> · <hand_id>`。
   - 坐标基于 `viewport_w / viewport_h` 归一化映射到画布尺寸，客户端采用 `120ms` 线性/缓动插值渲染移动轨迹；收到 `cursor.action` 时在落点绘制 `300ms` 扩散点击涟漪（`click`）、脉冲输入光环（`type`）或方向指示（`scroll`）。
4. **单卡接管与快捷键规范**：
   - 当前页前 9 张卡片左上角固定编号 `[1]`–`[9]`。
   - 按数字键 **`1`–`9`**（或点击卡片内 `Takeover` 按钮）立即触发 Zero-restart Takeover 并切入**单卡焦点视口模式**：画布全宽放大、边框切换为人工接管高亮色、顶部固定显示横幅 `HUMAN TAKEOVER ACTIVE — Agent queue frozen. Press Esc to hand back control.`，同时支持输入可选交接备注。
   - 按 **`Esc`**（或点击 `Resume Agent`）立即执行 `resume`（刷新快照、归还控制权）并退回 Swarm Grid 视图。
   - 辅助快捷键：`Space` 暂停/恢复选中卡片；`[` / `]` 切换网格密度；`f` 仅显示待接管/异常卡片；`Cmd+Shift+P` 全局 Pause All 急停。
5. **视口帧率与能耗节流**：
   - 窗口最小化或隐入菜单栏时，前端自动暂停所有 Grid `screencast` 订阅，仅保留 `/v1/events` 轻量状态流；收到 `takeover.requested` 时发送 macOS 原生系统通知并高亮托盘图标。

### 6.2 `sahasra top` Ratatui TUI 规范 (`crates/sahasra-cli`)

面向纯终端、SSH 或无 GUI 偏好用户的零依赖监控面板，直接消费 `sahasrad` UDS API 与 `/v1/events` WebSocket：

```text
 SAHASRA TOP  |  sahasrad pid:48210 up:01h12m  |  RAM: [████████░░] 2.9 / 4.0 GiB (72%)
 Active: 6 Run  1 Takeover  2 Hib              |  Swarm: competitor-scan [4/6 running]
─────────────────────────────────────────────────────────────────────────────────────────
 ID   NAME        ENCLAVE    ENG   MODE      STATE       RSS     CURRENT URL / LAST ACT
 >h1  research    default    full  headless  Running     158MiB  docs.rs/rmcp (scroll)
  h2  billing     work       full  observe   Running     174MiB  stripe.com (fill @h2:e11)
 *h3  auth-flow   work       full  takeover  TAKEOVER    192MiB  app.example.com/2fa [!]
  h4  scan-a      research   full  headless  Hibernated    0MiB  checkpoint rev=8
─────────────────────────────────────────────────────────────────────────────────────────
 [14:43:01] h3 takeover.requested (auth: MFA verification required)
 [14:43:02] budget.warning 72% (2948/4096 MiB)
 [g] Takeover  [p] Pause/Resume  [h] Hibernate  [Enter] Inspect  [/] Filter  [q] Quit
```

**`sahasra top` 核心快捷键契约**：

| 按键 | 动作 | 对应控制面调用 |
| :---: | :--- | :--- |
| **`g`** | **接管（Grab / Takeover）**当前选中 Hand（若已安装 Control Deck 且在桌面会话下，可选唤起焦点窗） | `POST /v1/hands/{id}/takeover` |
| **`p`** | **暂停 / 恢复（Pause / Resume）**切换：运行中则暂停；已暂停或接管中则执行 `resume` 归还 Agent | `POST /v1/hands/{id}/pause` 或 `/resume` |
| **`h`** | **休眠（Hibernate）**当前选中 Hand（保存 Session Resume 检查点并释放浏览器内存）；若已休眠则再次按 `p` 唤醒 | `POST /v1/hands/{id}/hibernate` |
| **`q`** | **退出 `sahasra top`**（安全断开 TUI，后台 `sahasrad` 与所有 Hand 保持运行） | 断开 WS 并退出进程 |
| `j` / `k` 或 `↑` / `↓` | 上下移动选中行 | 本地导航 |
| `Enter` | 展开侧边/底部详情抽屉（显示最新 URL、`snapshot_rev`、策略模式、近期 5 条动作） | `GET /v1/hands/{id}` |
| `/` | 按名称、Enclave 或状态实时过滤列表（`Esc` 清除过滤） | 本地过滤 |

---

## 7. Day-1 工程启动清单（Bootstrap Checklist）

本清单基于已验证的本地开发环境（macOS Apple Silicon `arm64`、`rustc 1.94.1` / `cargo 1.94.1` 支持 Rust 2024 Edition、`node v24.15.0`、`bun 1.3.11`），指导 Day-1 初始化至首个端到端 Vertical Slice 跑通。

### 7.1 Cargo Workspace 骨架与依赖分层

按既定 Workspace 结构初始化 8 个 Rust Crate 与 1 个 Tauri 桌面应用：

```toml
# 根目录 Cargo.toml
[workspace]
resolver = "2"
members = [
    "crates/sahasra-core",
    "crates/sahasra-proto",
    "crates/sahasra-runtime",
    "crates/sahasra-swarm",
    "crates/sahasra-vault",
    "crates/sahasra-net",
    "crates/sahasrad",
    "crates/sahasra-cli",
]
exclude = ["apps/sahasra-desk/src-tauri"]

[workspace.package]
version = "0.1.0"
edition = "2024"
rust-version = "1.94"
license = "Apache-2.0"

[workspace.dependencies]
tokio = { version = "1", features = ["full"] }
axum = { version = "0.8", features = ["ws"] }
serde = { version = "1", features = ["derive"] }
serde_json = "1"
toml = "0.8"
thiserror = "2"
tracing = "0.1"
tracing-subscriber = { version = "0.3", features = ["env-filter", "json"] }
sqlx = { version = "0.8", features = ["runtime-tokio", "sqlite", "macros", "migrate"] }
sysinfo = "0.33"
clap = { version = "4", features = ["derive", "env"] }
ratatui = "0.29"
rmcp = "0.1"
```

**严格的 Crate 单向依赖约束（防循环依赖）**：
- `sahasra-core`：最底层零业务 I/O 依赖，定义领域实体（`HandId`, `HandState`, `EngineMode`, `InteractionMode`, `EnclavePolicy`）、TOML Schema、协议消息结构与统一错误码。
- `sahasra-vault` / `sahasra-proto` / `sahasra-net`：仅依赖 `sahasra-core`。
- `sahasra-runtime`：依赖 `sahasra-core` + `sahasra-proto` + `sahasra-vault`。
- `sahasra-swarm`：依赖 `sahasra-core` + `sahasra-runtime`。
- `sahasrad`：组装以上全部内部 Crate，暴露 UDS HTTP/WS 控制面与 MCP 上游服务。
- `sahasra-cli`：仅依赖 `sahasra-core`（加轻量 UDS HTTP/WS 客户端、`rmcp` stdio 桥接与 `ratatui`），保持薄客户端快速编译。

### 7.2 `rust-toolchain.toml` 与 `cargo-deny` 合规配置

**1. 锁定工具链（仓库根目录 `rust-toolchain.toml`）**：

```toml
[toolchain]
channel = "1.94.1"
profile = "default"
components = ["rustfmt", "clippy"]
```

**2. 许可证与供应链守卫（仓库根目录 `deny.toml`）**：

重点防范后续引入强传染许可（特别是 Phase 5 兼容 Lightpanda 时严禁以 Rust Crate 形式静态链接 `AGPL-3.0-only` 代码，必须通过外部二进制子进程协议隔离）。

```toml
[advisories]
version = 2
ignore = []

[licenses]
version = 2
allow = [
    "MIT",
    "Apache-2.0",
    "Apache-2.0 WITH LLVM-exception",
    "BSD-2-Clause",
    "BSD-3-Clause",
    "ISC",
    "Zlib",
    "Unicode-3.0",
    "MPL-2.0",
]
confidence-threshold = 0.8

[bans]
multiple-versions = "warn"
wildcards = "deny"

[sources]
unknown-registry = "deny"
unknown-git = "deny"
```

### 7.3 本地目录初始化与默认 Enclave 配置

首次启动 `sahasrad` 自动初始化 `~/.sahasra/`（权限 `0700`）：

```text
~/.sahasra/
├── config.toml                  # 全局 RAM 预算、并发上限、Chromium 路径探测覆盖
├── sahasrad.sock                # 0600 UDS 控制面套接字（运行时存在）
├── sahasrad.pid                 # 守护进程锁与 PID 文件
├── state.db                     # SQLite WAL（Hands / Swarms / Checkpoints / 审计事件）
└── enclaves/
    └── default/
        ├── enclave.toml         # 策略模式（autonomous/supervised/human_only）与预留字段
        └── profile/             # Chromium 独立 User Data Dir
```

最小 `enclave.toml` 模板（兼容 Phase 6 预留位）：

```toml
[enclave]
name = "default"
policy = "autonomous"           # autonomous | supervised | human_only
allow_multi_cursor = false      # Phase 6 预留安全默认位

[supervised]
pause_on_urls = ["*://*/checkout*", "*://*/login*", "*://*/2fa*"]

[network]
# Phase 6 Proxy Enclave 预留段（MVP 仅校验 schema，不启用代理劫持）
strict_isolation = false
```

### 7.4 首个 Vertical Slice 端到端验收清单（Week 1 DoD）

目标闭环：**`sahasra start` → `sahasra hand create` → Chromium Full Engine CDP 导航 → 紧凑 AXTree Snapshot 输出 → 干净关机零孤儿进程**。

- [ ] **Step 1 — 骨架与合规门禁**：创建根 `Cargo.toml`、`rust-toolchain.toml`、`deny.toml` 与 8 个 Crate 初始代码，验证以下命令全部退出码 `0`：
  ```sh
  cargo check --workspace
  cargo clippy --workspace --all-targets -- -D warnings
  cargo deny check licenses bans advisories
  ```
- [ ] **Step 2 — 控制平面就绪**：前台启动 `sahasrad` 并校验 UDS 权限与健康接口：
  ```sh
  cargo run -p sahasra-cli -- start --foreground --ram-budget 2048MiB
  # 另一终端验证 socket 权限为 srw------- (0600) 且健康检查通过
  ls -la ~/.sahasra/sahasrad.sock
  curl --unix-socket ~/.sahasra/sahasrad.sock http://localhost/v1/health
  ```
- [ ] **Step 3 — 首个 Browser Hand 拉起与 CDP 建连**：自动发现本机 Chromium/Chrome（支持 `SAHASRA_CHROMIUM_BIN` 覆盖），以独立 Profile 拉起无头实例并完成导航：
  ```sh
  cargo run -p sahasra-cli -- hand create --name smoke --url https://example.com --json
  ```
  预期返回 `ok: true`、`hand_id: "h1"`、`engine_mode: "full"`、`state: "Running"`、`rss_mb > 0`。
- [ ] **Step 4 — AXTree Snapshot 与 Delta Diff 闭环**：调用快照接口（或 CLI 调试子命令）验证稳定短句柄与增量 Diff 生效：
  ```sh
  curl -s --unix-socket ~/.sahasra/sahasrad.sock \
    -X POST http://localhost/v1/hands/h1/snapshot \
    -H 'content-type: application/json' \
    -d '{"mode":"full"}'
  # 紧接着请求 diff，无变更时应返回 changed: false
  curl -s --unix-socket ~/.sahasra/sahasrad.sock \
    -X POST http://localhost/v1/hands/h1/snapshot \
    -H 'content-type: application/json' \
    -d '{"mode":"diff","since_rev":1}'
  ```
  预期首次快照包含可读短句柄（如 `@h1:e1 heading "Example Domain"`、`@h1:e2 link "More information..."`），二次 `diff` 返回 `changed: false`。
- [ ] **Step 5 — 零孤儿进程清理验收**：关闭 Hand 并向 `sahasrad` 发送 `SIGINT`（`Ctrl+C`），检查系统进程表确认无残留 Chromium 子进程且 stale socket 已清理：
  ```sh
  cargo run -p sahasra-cli -- hand close smoke
  # Ctrl+C 停止 sahasrad 后验证：
  pgrep -fl "sahasra/enclaves" || echo "Clean: zero orphan browser processes"
  test ! -S ~/.sahasra/sahasrad.sock && echo "Clean: socket removed"
  ```
- [ ] **Step 6 — Tauri Desk 占位脚手架验证**：确认 `apps/sahasra-desk` 可在 `node v24+` / `bun` 环境下完成依赖安装与前端构建，为 Week 5 Control Deck 接入做好准备。
