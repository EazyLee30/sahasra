# Sahasra（千手）商业化、Open-Core 授权与混合云规格说明书

> **SAHASRA — The Agent Runtime for the Web. One mind. A thousand hands. Local-first. Multi-engine. Agent-agnostic.**
>
> **千手 · 洁净 Open-Core 边界、离线 Ed25519 授权体系与本地优先混合云溢出架构**

| 文档属性 | 内容 |
| :--- | :--- |
| **文档编号** | `DOC-06` |
| **上位与关联文档** | [01 项目章程](./01-project-charter-and-positioning.md) · [02 架构与领域设计](./02-architecture-and-domain-design.md) · [03 技术选型与 ADRs（含 ADR-008）](./03-tech-stack-and-adrs.md) · [04 实施计划与路线图](./04-project-plan-and-roadmap.md) · [05 MVP 工程规范](./05-mvp-specification.md) |
| **核心契约位置** | `sahasra-core::commercial`（Edition / Feature Gate / 离线验签）与 `sahasra-core::ext`（商业扩展 Trait） |
| **加密与协议基线** | Rust 2024 Edition、`ed25519-dalek v2`、`base64 v0.22`（`URL_SAFE_NO_PAD`）、`Apache-2.0` 公开仓 + `sahasra-ee` 私有仓组合编译 |
| **适用阶段** | Phase 1 锁定零 IO 授权与扩展 Trait 契约；Phase 3–4 启动预售验证；Phase 7 全面落地 Pro / Team / Cloud (Hybrid) |
| **文档状态** | Canonical Commercialization & Entitlements Spec v1.0（2026-12-01） |

> [!NOTE]
> **商业假设与工程契约边界声明**
> 本文档中关于**开源协议边界、Rust Trait/Enum 契约、Ed25519 离线 License 格式、双仓隔离编译与 Cloud 透明溢出协议**属于可执行的工程规格；所有**价格区间、付费转化率、云端单价系数与阶段营收预期**均明确标注为**商业假设（Hypothesis）**，将在 Phase 3–6 种子用户访谈与小规模预售数据回流后校准，不作为未经市场验证的承诺。

---

## 1. 商业化设计原则（Open-Core Red Lines）

Sahasra 的定位是 Agent 时代的本地执行底座（类比 Docker）。基础设施类开源产品能否赢得开发者社区长期信任，取决于商业化边界是否**诚实、可预期、不可逆地保护社区利益**。项目全生命周期严守三条不可逾越的 Open-Core 红线：

### 1.1 Zero-crippled Community（社区版永不阉割）

1. **核心执行链路永久完整开源（`Apache-2.0`）**：
   - `sahasrad` 控制平面、`sahasra-cli`、`sahasra top`（Ratatui TUI）、标准 `rmcp` MCP Server、单机 Enclave 隔离、单机 `/swarm` 并发调度、基础 `petgraph` DAG 编排、Browser + CLI 统一执行（`sahasra exec` / `env`）、可插拔 `BrowserDriver`（Chromium + 开源 Eco 驱动）以及同引擎 `Zero-restart Takeover` 永久归属 **Community** 开源版。
2. **严禁人为设置单机并发墙与时间炸弹**：
   - 社区版**绝不对单机 `--concurrency` 或活跃 `max_hands` 数量施加人工付费软上限**。单机能并发运行多少个 Hand，仅由用户宿主机物理内存/CPU 以及用户自配的 `RAM Governor` 预算决定。
   - 不设置“免费版 14 天后变砖”“每运行 50 次强制弹窗等待”等破坏开发者工作流的暗黑模式（Dark Patterns）。
3. **社区版独立完整可编译与可运行**：
   - 公开仓库 `EazyLee30/sahasra` 零依赖任何私有仓库、私有 Token 或闭源预编译库。任意外部开发者克隆公开仓并执行 `cargo build --workspace`，即可获得完整可运行的 Community 二进制，内部自动装配纯开源默认扩展实现（`LocalUidAuthProvider`、`LocalSqliteAuditSink`、`LocalEnclavePolicyHook`、`LocalOnlyOverflowScheduler`）。
   - 商业化收费聚焦于三类真正独立的增量价值：**个人高级桌面效率与回放备份（Pro）**、**团队策略治理与安全合规审计（Team）**、**免运维弹性托管算力（Cloud Hybrid）**。

### 1.2 Pro 离线买断友好（Offline-First Perpetual Licensing）

1. **Ed25519 本地离线验签，绝不强制联网鉴权（No Phone-Home DRM）**：
   - Pro License 采用标准 **Ed25519 非对称数字签名**，校验公钥直接静态嵌入发行二进制。
   - 无论是飞机断网、企业内网（Air-gapped）还是极端情况下未来 Sahasra 授权站点离线，已合法激活的 Pro License 在其覆盖的大版本范围内（`major_version_cap`）**永远离线有效，零网络请求即可启动与运行**。
2. **零默认遥测与零侵入硬件锁**：
   - 遵循 `DOC-04` 确立的 **Zero Telemetry by Default** 原则：License 验证与激活过程不采集、不上报任何硬件指纹（MAC/主板序列号）、浏览 URL、DOM 快照或 Enclave 名称。
   - 不采用“换一台开发机或重装系统就永久作废”的脆弱硬件绑定（HWID Lock）。Pro 授权遵循诚实开发者协议（单人名下个人主力开发机/笔记本合理多端使用）；团队多席位合规交由 Team 版组织策略与服务端审计治理。
3. **受限特性优雅降级，永不锁死本地数据**：
   - 当用户调用当前授权未解锁的商业能力时，控制面返回结构化错误 `SahasraError::LicenseRequired` 与清晰的本地化升级提示，**绝不崩溃、不中断正在执行的 Swarm、不静默失败**。
   - 任何时候降级回 Community 版，用户本地 `~/.sahasra/` 中的 `enclave.toml`、Profile、SQLite WAL 状态与审计日志 **100% 保持开放可读**。

### 1.3 物理仓库隔离与供应链洁净（Clean Open-Core Boundary）

1. **双仓物理隔离（Composition over Forking）**：
   - **公开仓库 `EazyLee30/sahasra`（`Apache-2.0`）**：存放全部开源核心 Crate、零 IO 的授权与扩展 Trait 契约（`sahasra-core::commercial` / `sahasra-core::ext`）以及开源基础版 `apps/sahasra-desk`。
   - **私有仓库 `EazyLee30/sahasra-ee`（Proprietary Commercial）**：以固定版本依赖引入公开仓 Crates，仅存放 Pro / Team / Cloud 专有 Trait 实现、高级 Desk 插件、打包签名流水线与服务端网关。
   - **严禁在开源仓中混入闭源二进制、私有权重、商业签名私钥或未开源的条件编译闭源源码**。
2. **依赖树零 Copyleft 传染红线**：
   - 公开仓与私有仓共用根目录 `deny.toml` 强门禁（与 `ADR-008` 及 `DOC-03` §3.3 对齐），CI 强制运行 `cargo deny check advisories licenses bans sources`，严禁 `AGPL-3.0-only`、`GPL-*`、`LGPL-*`、`SSPL-1.0`、`BUSL-1.1` 进入任何编译依赖树。
3. **第三方浏览器引擎分发合规红线**：
   - **Lightpanda（`AGPL-3.0-only`）**：仅作为用户本机进程外 BYOB（Bring Your Own Binary）标准 CDP 外部引擎驱动，**严禁**打包进 Pro/Team 安装包或默认部署至 Sahasra Cloud 托管池（若 Cloud 客户确需 Lightpanda，须采购官方 Self-Hosted Commercial License）。
   - **Chromium / Chrome for Testing（CfT）**：尊重 Google 软件服务条款，零二次捆绑打包，采用本机自动探测或客户端直连上游按需拉取（`sahasra engine install chromium`）。
4. **对等透明的贡献者协议**：
   - 公开仓使用轻量 **DCO（Developer Certificate of Origin，`Signed-off-by`）**，通过双仓物理分离确保 `Apache-2.0` 贡献可直接用于公开核心且不阻塞私有组合发布，避免早期引入重型 CLA 劝退社区贡献者。

### 1.4 商业化红线速查表（Red Lines Checklist）

| 评估维度 | 允许并鼓励（Do） | 严令禁止（Don't） |
| :--- | :--- | :--- |
| **单机核心能力** | 用 `RAM Governor` 物理预算保护宿主机不 OOM | 对社区版人为限制 `concurrency <= 3` 或屏蔽 MCP/CLI |
| **Pro 授权校验** | 本地 Ed25519 公钥离线验签 + `major_version_cap` | 启动时强制联网 Heartbeat、暗中上报设备指纹、到期锁死旧版本 |
| **仓库与依赖** | `sahasra` 暴露纯 Trait，`sahasra-ee` 外部组合注入 | 在开源仓提交闭源 `.a`/`.dylib`、或静态链接 AGPL/GPL Crate |
| **Cloud 托管引擎** | 默认部署 `Apache-2.0` / `MIT` / `BSD` 系引擎（Chromium / Obscura / Moli） | 未购商业授权直接在云端多租户托管修改版 `AGPL-3.0-only` 引擎 |
| **降级与报错** | 返回明确 `LicenseRequired`、错误码与本地化升级引导 | 静默忽略商业配置参数、崩溃 panic 或加密扣留用户本地数据 |

---

## 2. 四层产品矩阵与 Feature Gate 精确映射

### 2.1 四层商业矩阵（Canonical 4-Tier Commercial Matrix）

> [!IMPORTANT]
> 以下四层能力划分与商业模式沿用 [DOC-01 项目章程 §5.3](./01-project-charter-and-positioning.md) 的规范口径；价格与付费模式属于**商业假设（Hypothesis）**，最终定价将依据 Phase 3–6 早期种子用户验证结果确定。

| Tier | Target Audience | Suggested Business Model (Hypothesis) | Core Capability Boundary |
| :--- | :--- | :--- | :--- |
| **Community** | 开源社区开发者、个人实验者 | 免费开源（Core Runtime + CLI + MCP，Apache-2.0） | `sahasrad`、`sahasra-cli`、`sahasra top`、单机 Enclave 与 Swarm、标准 MCP 接入、基础开源驱动 |
| **Pro** | 重度 Vibe Coder、独立构建者、QA 个人 | 买断制（假设 $49–$99 一次性 + 可选大版本升级） | `sahasra-desk` 高级 Swarm Grid 多光标控制、语义多窗口同步增强、高级网络审计回放、本地加密 Vault 备份与模板库 |
| **Team** | 研发团队、QA 团队、自动化运营小组 | 订阅制（假设 $19–$39 / 席位 / 月） | 团队级 Enclave 策略模板与审批流、集中式网络合规审计日志、RBAC 权限隔离、高敏环境安全策略强校验 |
| **Cloud (Hybrid)** | 需要超大并发或无人值守执行的团队 | 按量付费（Usage-based） | 保持与本地完全一致的 `enclave.toml` / `swarm-dag.toml` 契约，本地算力不足时透明溢出至云端托管 Hand 池并支持远程 Live Takeover |

### 2.2 `sahasra-core::commercial` 领域契约（Zero-IO）

`sahasra-core` 保持严格零 IO（仅依赖 `serde`、`serde_json`、`thiserror`、`chrono`、`uuid`、`ed25519-dalek`、`base64`、`async-trait`），在 `crates/sahasra-core/src/commercial.rs` 中定义版本层级、商业特性门禁与授权上下文：

```rust
// crates/sahasra-core/src/commercial.rs (规范契约)
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

/// Sahasra 四层商业版本枚举，严格满足递增包含序：
/// Community < Pro < Team < Cloud
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Edition {
    Community,
    Pro,
    Team,
    Cloud,
}

impl Edition {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Community => "community",
            Self::Pro => "pro",
            Self::Team => "team",
            Self::Cloud => "cloud",
        }
    }
}

/// 精确映射到四层矩阵的商业特性门禁枚举
/// 注意：所有 Community 核心能力（sahasrad / CLI / top / MCP / 单机 Swarm / 基础驱动）
/// 均不进入此门禁枚举，在代码层永久无条件放行。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CommercialFeature {
    // --- Pro 个人买断特性 ---
    /// sahasra-desk 高级 Swarm Grid 多光标控制（分组画廊、画中画聚焦、自定义视图预设）
    DeskAdvancedSwarmGrid,
    /// 语义多窗口同步增强（同步组模板、批量变量编排、失步自动重对齐与回滚）
    SemanticMultiCursorSyncPro,
    /// 高级网络审计回放（时间轴过滤、HAR/Trace 导出、域名策略离线仿真）
    NetworkAuditReplay,
    /// 本地加密 Vault 备份与跨机离线迁移包（AEAD 加密导出/恢复）
    EncryptedVaultBackup,
    /// 高级 Enclave 与 Swarm DAG 商业模板库
    WorkflowTemplateLibrary,

    // --- Team 团队订阅特性 ---
    /// 团队级 Enclave 策略模板集中分发与版本锁
    TeamEnclavePolicyTemplates,
    /// 团队级多人审批流（supervised / approval 路由、值班签核、审计留痕）
    TeamApprovalWorkflows,
    /// 集中式网络合规审计日志（SIEM / OTel / S3 实时汇流与不可篡改归档）
    CentralizedAuditLog,
    /// RBAC 角色权限隔离与 SSO/OIDC 身份映射
    TeamRbacIsolation,
    /// 高敏环境安全策略强校验（防篡改签名策略、强制 L3、不可覆盖 allow_multi_cursor=false）
    StrictHighSensitivityGuard,

    // --- Cloud (Hybrid) 按量弹性特性 ---
    /// 本地 RAM/并发受限时透明溢出至云端托管 Hand 池
    CloudHandOverflow,
    /// 全云端无人值守 Swarm / DAG 调度执行（overflow_mode = "cloud_only"）
    CloudOnlyExecution,
    /// 端到端加密（E2EE）的远程 CDP Screencast Live Takeover
    RemoteLiveTakeover,
    /// 云端用量实时计量与 Hard Budget Cap 硬预算熔断
    CloudUsageBudgetControl,
}

impl CommercialFeature {
    /// 每个商业特性对应的最低标准版级
    pub const fn minimum_edition(self) -> Edition {
        match self {
            Self::DeskAdvancedSwarmGrid
            | Self::SemanticMultiCursorSyncPro
            | Self::NetworkAuditReplay
            | Self::EncryptedVaultBackup
            | Self::WorkflowTemplateLibrary => Edition::Pro,

            Self::TeamEnclavePolicyTemplates
            | Self::TeamApprovalWorkflows
            | Self::CentralizedAuditLog
            | Self::TeamRbacIsolation
            | Self::StrictHighSensitivityGuard => Edition::Team,

            Self::CloudHandOverflow
            | Self::CloudOnlyExecution
            | Self::RemoteLiveTakeover
            | Self::CloudUsageBudgetControl => Edition::Cloud,
        }
    }

    /// 用于 LicenseClaims.allowed_features、审计日志与 API 错误响应的稳定特征码
    pub const fn code(self) -> &'static str {
        match self {
            Self::DeskAdvancedSwarmGrid => "pro.desk.advanced_swarm_grid",
            Self::SemanticMultiCursorSyncPro => "pro.sync.semantic_multi_cursor",
            Self::NetworkAuditReplay => "pro.net.audit_replay",
            Self::EncryptedVaultBackup => "pro.vault.encrypted_backup",
            Self::WorkflowTemplateLibrary => "pro.templates.library",

            Self::TeamEnclavePolicyTemplates => "team.enclave.policy_templates",
            Self::TeamApprovalWorkflows => "team.policy.approval_workflows",
            Self::CentralizedAuditLog => "team.audit.centralized_log",
            Self::TeamRbacIsolation => "team.auth.rbac_isolation",
            Self::StrictHighSensitivityGuard => "team.policy.strict_high_sensitivity",

            Self::CloudHandOverflow => "cloud.overflow.hand_pool",
            Self::CloudOnlyExecution => "cloud.execution.cloud_only",
            Self::RemoteLiveTakeover => "cloud.takeover.remote_e2ee",
            Self::CloudUsageBudgetControl => "cloud.billing.hard_budget_cap",
        }
    }
}
```

> **特性放行判定规则（Deterministic Evaluation）**：
> 1. 任何未落入 `CommercialFeature` 的社区核心能力，不经过任何授权检查，永久放行。
> 2. 对于某个 `CommercialFeature`，当且仅当以下条件同时满足时放行：
>    - 本地处于有效授权状态（`Active` 或处于 Team 订阅的 `GracePeriod`）；
>    - 若存在 `major_version_cap`，当前二进制主版本号 `CURRENT_MAJOR <= major_version_cap`；
>    - `claims.allowed_features` 显式包含 `feature.code()` 或匹配通配符（如 `"pro.*"`、`"team.*"`、`"cloud.*"`），或者在 `allowed_features` 为空时按 `claims.edition >= feature.minimum_edition()` 兜底放行（默认签发始终显式填充 `allowed_features` 以支持精准审计与早鸟定制包）。

### 2.3 `sahasra-core::ext` 扩展 Trait 体系

为保证公开仓 `sahasra` 与私有仓 `sahasra-ee` 零源码耦合，所有跨层级扩展能力均抽象为 `crates/sahasra-core/src/ext.rs` 中的 4 个核心异步 Trait，并由 `sahasrad` 在启动期通过依赖注入装配：

```rust
// crates/sahasra-core/src/ext.rs (规范契约)
use async_trait::async_trait;
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use std::sync::Arc;

/// 1. 身份认证与 RBAC 授权扩展点
/// - Community 默认：LocalUidAuthProvider（基于 UDS UCred 同 UID 信任）
/// - Team/Cloud 注入：OidcRbacAuthProvider / MtlsOrgAuthProvider
#[async_trait]
pub trait AuthProvider: Send + Sync {
    async fn authenticate(&self, credential: &AuthCredential) -> Result<Principal, ExtError>;
    async fn authorize(
        &self,
        principal: &Principal,
        action: &ResourceAction,
    ) -> Result<AuthzDecision, ExtError>;
}

/// 2. 合规审计日志下沉扩展点
/// - Community 默认：LocalSqliteAuditSink（写入 ~/.sahasra/state.db）
/// - Pro 注入：ReplayIndexedAuditSink（附加时间轴与 HAR/Trace 索引）
/// - Team/Cloud 注入：CentralizedSiemAuditSink（流式投递 SIEM / S3 / OTel + 防篡改哈希链）
#[async_trait]
pub trait AuditSink: Send + Sync {
    async fn emit(&self, event: AuditEvent) -> Result<(), ExtError>;
    async fn flush(&self) -> Result<(), ExtError>;
}

/// 3. 策略强校验与审批流拦截钩子
/// - Community 默认：LocalEnclavePolicyHook（执行本地 autonomous/supervised/human_only 与多光标锁）
/// - Team 注入：OrgPolicyEnforcementHook（校验组织签名策略模板、高敏强制 L3、多人审批路由）
#[async_trait]
pub trait PolicyEnforcementHook: Send + Sync {
    async fn before_enclave_load(&self, enclave: &EnclavePolicyContext) -> Result<HookDecision, ExtError>;
    async fn before_hand_action(&self, req: &ActionPolicyContext) -> Result<HookDecision, ExtError>;
    async fn before_sync_broadcast(&self, req: &SyncPolicyContext) -> Result<HookDecision, ExtError>;
}

/// 4. 本地与混合云透明溢出调度器
/// - Community/Pro/Team 默认：LocalOnlyOverflowScheduler（恒返回 PlacementDecision::Local）
/// - Cloud (Hybrid) 注入：HybridCloudOverflowScheduler（结合 RAM Governor 指标与 overflow_mode 透明路由）
#[async_trait]
pub trait OverflowScheduler: Send + Sync {
    async fn decide_placement(
        &self,
        request: &HandPlacementRequest,
        host_pressure: &HostResourceSnapshot,
    ) -> Result<PlacementDecision, ExtError>;
    async fn release_remote_lease(&self, remote_hand_id: &str) -> Result<(), ExtError>;
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OverflowMode {
    LocalOnly,
    CloudOnPressure,
    CloudOnly,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "target", rename_all = "snake_case")]
pub enum PlacementDecision {
    Local,
    Cloud {
        region: String,
        pool_id: String,
        lease_token: String,
        estimated_rate_multiplier: f32, // Eco = 0.3, Full = 1.0
    },
    Reject {
        code: String,
        reason: String,
    },
}

/// sahasrad 启动期组合注入的扩展注册表
pub struct ExtensionRegistry {
    pub auth: Arc<dyn AuthProvider>,
    pub audit: Arc<dyn AuditSink>,
    pub policy_hook: Arc<dyn PolicyEnforcementHook>,
    pub overflow: Arc<dyn OverflowScheduler>,
}
```

### 2.4 四层能力 × `Edition` × `CommercialFeature` × 扩展 Trait 精确映射总表

| 层级 (`Edition`) | 产品能力项 | `CommercialFeature` 枚举变体 | 稳定 Feature Code | 关联 `sahasra-core::ext` Trait | 落地模块 / 仓库 | Community 开源默认行为（Zero-crippled 对照） |
| :--- | :--- | :--- | :--- | :--- | :--- | :--- |
| **`Community`** | `sahasrad`、`sahasra-cli`、`sahasra top`、单机 Enclave/Swarm/DAG、标准 MCP、开源驱动、基础 Takeover | *（无门禁，永久放行）* | `oss.core.*` | 全部 4 个 Trait 的开源默认实现 | 公开仓 `sahasra` | 完整无阉割、无限单机并发（受物理 RAM 预算约束） |
| **`Pro`** | `sahasra-desk` 高级 Swarm Grid 多光标控制 | `DeskAdvancedSwarmGrid` | `pro.desk.advanced_swarm_grid` | —（桌面扩展槽位 + Entitlement 校验） | `sahasra-ee` (`desk-pro`) | 开源 Desk 提供基础 2×2 / 3×3 / 4×4 Swarm Grid 与单卡零重启 Takeover |
| **`Pro`** | 语义多窗口同步增强（模板/批量变量/失步自愈） | `SemanticMultiCursorSyncPro` | `pro.sync.semantic_multi_cursor` | `PolicyEnforcementHook`（校验安全锁） | `sahasra-ee` (`ee-pro`) | 开源版提供基础 `sahasra sync` 语义同步、`--jitter` 与基础变量槽位 |
| **`Pro`** | 高级网络审计回放（时间轴/HAR/Trace/策略仿真） | `NetworkAuditReplay` | `pro.net.audit_replay` | `AuditSink`（`ReplayIndexedAuditSink`） | `sahasra-ee` (`ee-pro`) | 开源版提供本地实时域名拦截与 SQLite 元数据审计日志查询 |
| **`Pro`** | 本地加密 Vault 跨机备份与恢复快照 | `EncryptedVaultBackup` | `pro.vault.encrypted_backup` | —（基于 `sahasra-vault` AEAD 接口扩展） | `sahasra-ee` (`ee-pro`) | 开源版完整提供本机 Keychain 托管与会话加密检查点 |
| **`Pro`** | 高级 Enclave 与 Swarm DAG 模板库 | `WorkflowTemplateLibrary` | `pro.templates.library` | —（声明式 TOML 资产包） | `sahasra-ee` (`ee-pro`) | 开源版支持自由编写与运行任意自定义 `enclave.toml` / `swarm-dag.toml` |
| **`Team`** | 团队级 Enclave 策略模板集中下发与锁定 | `TeamEnclavePolicyTemplates` | `team.enclave.policy_templates` | `PolicyEnforcementHook` | `sahasra-ee` (`ee-team`) | 开源版由开发者手动通过 Git 管理本地 `enclave.toml` |
| **`Team`** | 团队级多人审批流（`supervised` / `approval` 路由） | `TeamApprovalWorkflows` | `team.policy.approval_workflows` | `PolicyEnforcementHook` + `AuthProvider` | `sahasra-ee` (`ee-team`) | 开源版提供本机单人弹窗与 CLI `approve` / `takeover` |
| **`Team`** | 集中式网络合规审计日志（SIEM / S3 / OTel） | `CentralizedAuditLog` | `team.audit.centralized_log` | `AuditSink`（`CentralizedSiemAuditSink`） | `sahasra-ee` (`ee-team`) | 开源版提供单机 `~/.sahasra/state.db` 与 JSONL 本地导出 |
| **`Team`** | RBAC 权限隔离与 SSO/OIDC 组织身份映射 | `TeamRbacIsolation` | `team.auth.rbac_isolation` | `AuthProvider`（`OidcRbacAuthProvider`） | `sahasra-ee` (`ee-team`) | 开源版基于 OS 单用户 UDS `UCred` (`0600`) 同 UID 隔离 |
| **`Team`** | 高敏环境安全策略强校验（签名防篡改、强制 L3） | `StrictHighSensitivityGuard` | `team.policy.strict_high_sensitivity` | `PolicyEnforcementHook` | `sahasra-ee` (`ee-team`) | 开源版提供本地 `human_only`、`strict_isolation` 与 `allow_multi_cursor = false` |
| **`Cloud`** | 本地算力不足时透明溢出至云端托管 Hand 池 | `CloudHandOverflow` | `cloud.overflow.hand_pool` | `OverflowScheduler`（`HybridCloudOverflowScheduler`） | `sahasra-ee` (`ee-cloud`) | 开源版使用 `LocalOnlyOverflowScheduler`，超限时按 RAM Governor 排队或休眠 |
| **`Cloud`** | 全云端无人值守 Swarm / DAG 调度 | `CloudOnlyExecution` | `cloud.execution.cloud_only` | `OverflowScheduler` + `AuthProvider` | `sahasra-ee` (`ee-cloud`) | 开源版支持在用户自有 Linux 服务器上自托管运行 `sahasrad` |
| **`Cloud`** | 端到端加密（E2EE）的远程 CDP Screencast Live Takeover | `RemoteLiveTakeover` | `cloud.takeover.remote_e2ee` | `OverflowScheduler` + `AuditSink` | `sahasra-ee` (`ee-cloud`) | 开源版支持本地同进程 Zero-restart Takeover |
| **`Cloud`** | 云端用量计量与防超支 Hard Budget Cap | `CloudUsageBudgetControl` | `cloud.billing.hard_budget_cap` | `OverflowScheduler` + `AuditSink` | `sahasra-ee` (`ee-cloud`) | 本地执行零云端账单，由 `RAM Governor` 控制本机内存上限 |

---

## 3. 离线授权与 Ed25519 License Key 工程规范

### 3.1 便携单行 License 格式与密码学规约

Sahasra 采用极简、便携、可复制粘贴且可存入环境变量或 `.lic` 文件的单行编码格式：

```text
SAHASRA-LIC-V1.<key_id>.<payload_b64>.<sig_b64>
```

#### 字段与密码学规范

| 段落 | 编码与格式约束 | 说明 |
| :--- | :--- | :--- |
| **`SAHASRA-LIC-V1`** | 固定 ASCII 字面量 | 协议版本与算法族标识：`V1` 固定绑定 **Ed25519（RFC 8032）+ UTF-8 JSON Payload**；未来如需升级后量子混合签名，直接启用 `SAHASRA-LIC-V2` 而不破坏向后兼容。 |
| **`<key_id>`** | ASCII 正则 `^[a-z0-9_-]{4,16}$`（如 `k2026a`） | 指向二进制内置受信任公钥表中的对应 Ed25519 验签公钥，支持零停机平滑轮换。 |
| **`<payload_b64>`** | RFC 4648 **Base64url 无填充（`URL_SAFE_NO_PAD`）** | 对紧凑序列化 UTF-8 JSON 格式的 `LicenseClaims` 编码；限制最大解码长度 `<= 16 KiB` 防止恶意超长输入 DoS。 |
| **`<sig_b64>`** | RFC 4648 **Base64url 无填充（`URL_SAFE_NO_PAD`）** | 精确 64 字节（编码后 86 字符）的原始 Ed25519 签名字节。 |

- **域分离签名输入（Domain-Separated Signing Input）**：
  Ed25519 签名对象严格为以下字节拼接结果（即最后一个 `.` 之前的完整 ASCII 字符串）：
  ```text
  signing_input = "SAHASRA-LIC-V1." || key_id || "." || payload_b64
  ```
  将协议版本与 `key_id` 强制纳入签名范围，可彻底防御算法降级攻击与跨密钥 ID 混淆攻击。
- **`.lic` 文件兼容封装**：
  发给用户的 `sahasra-pro.lic` 文件允许包含以 `#` 开头的纯文本注释头（展示持有人、版本与激活命令），解析器自动跳过空行与 `#` 注释行并读取首条有效 `SAHASRA-LIC-V1.` 单行记录：
  ```text
  # Sahasra License File (Offline Ed25519 Verified)
  # Holder: Eazy Lee <eazy@example.com>
  # Edition: pro (major_version_cap = 1, perpetual)
  # Activate: sahasra license activate ~/.sahasra/license.lic
  SAHASRA-LIC-V1.k2026a.eyJsaWNlbnNlX2lkIjoi...<truncated>...
  ```

### 3.2 `LicenseClaims` JSON Schema 与示例载荷

#### `LicenseClaims` JSON Schema（Draft 2020-12）

```json
{
  "$schema": "https://json-schema.org/draft/2020-12/schema",
  "$id": "https://sahasra.dev/schemas/license-claims.v1.json",
  "title": "Sahasra LicenseClaims",
  "type": "object",
  "additionalProperties": false,
  "required": [
    "license_id",
    "edition",
    "holder",
    "seats",
    "issued_at",
    "expires_at",
    "allowed_features",
    "major_version_cap"
  ],
  "properties": {
    "license_id": {
      "type": "string",
      "format": "uuid",
      "description": "全局唯一许可证 UUID（建议 UUIDv4/v7），用于台账追踪与可选 CRL 吊销索引"
    },
    "edition": {
      "type": "string",
      "enum": ["pro", "team", "cloud"],
      "description": "授权目标版本层级（Community 无需许可证）"
    },
    "holder": {
      "type": "object",
      "additionalProperties": false,
      "required": ["name", "email"],
      "properties": {
        "name": { "type": "string", "minLength": 1, "maxLength": 128 },
        "email": { "type": "string", "format": "email", "maxLength": 254 },
        "org": { "type": ["string", "null"], "maxLength": 128 }
      }
    },
    "seats": {
      "type": "integer",
      "minimum": 1,
      "maximum": 100000,
      "description": "授权席位数；Pro 买断固定为 1（允许单人名下个人设备使用）；Team 为组织有效席位"
    },
    "issued_at": {
      "type": "string",
      "format": "date-time",
      "description": "签发时间（RFC 3339 UTC）"
    },
    "expires_at": {
      "type": ["string", "null"],
      "format": "date-time",
      "description": "到期时间（RFC 3339 UTC）；Pro 永久买断必须为 null；Team/Cloud 订阅填写当期截止时间"
    },
    "allowed_features": {
      "type": "array",
      "items": {
        "type": "string",
        "pattern": "^(pro|team|cloud)\\.([a-z0-9_.]+|\\*)$"
      },
      "description": "显式授权的 CommercialFeature 特征码或层级通配符（如 pro.*）"
    },
    "major_version_cap": {
      "type": ["integer", "null"],
      "minimum": 1,
      "description": "Pro 买断永久有效的大版本上限（如 1 表示覆盖全部 v1.x.y）；活跃订阅可为 null"
    }
  }
}
```

#### 典型载荷示例

**示例 A — Pro 一次性买断 License（永久有效，锁定 `v1.x` 大版本）**：

```json
{
  "license_id": "019381c8-4a12-7c90-b411-9c2a8f01d3e4",
  "edition": "pro",
  "holder": {
    "name": "Alice Chen",
    "email": "alice@indie.dev",
    "org": null
  },
  "seats": 1,
  "issued_at": "2026-12-01T08:00:00Z",
  "expires_at": null,
  "allowed_features": [
    "pro.desk.advanced_swarm_grid",
    "pro.sync.semantic_multi_cursor",
    "pro.net.audit_replay",
    "pro.vault.encrypted_backup",
    "pro.templates.library"
  ],
  "major_version_cap": 1
}
```

**示例 B — Team 团队订阅 License（15 席位，年付周期 + 14 天宽限期）**：

```json
{
  "license_id": "019381d0-91be-7840-9e32-11a7e5c40209",
  "edition": "team",
  "holder": {
    "name": "QA Platform Engineering",
    "email": "infra@acme.example",
    "org": "Acme Corp"
  },
  "seats": 15,
  "issued_at": "2026-12-01T09:30:00Z",
  "expires_at": "2027-12-01T09:30:00Z",
  "allowed_features": [
    "pro.*",
    "team.*"
  ],
  "major_version_cap": null
}
```

### 3.3 零 IO 本地验签流水线（`sahasra-core::commercial`）

整个验证过程在 `sahasra-core` 内以纯函数实现（依赖 `ed25519-dalek` 与 `base64`，零文件/网络 IO），单次验签耗时微秒级：

1. **格式解析与限长防御**：提取有效单行，按 `.` 精确拆分为 4 段；验证前缀等于 `SAHASRA-LIC-V1` 且 `payload_b64.len() <= 24_576`。
2. **公钥表查表**：按 `key_id` 查找静态内置 `TRUSTED_PUBLIC_KEYS`；若不存在返回 `LicenseError::UnknownKeyId`，若公钥状态为 `Revoked` 返回 `LicenseError::KeyRevoked`。
3. **Ed25519 密码学验签**：解码 64 字节 `<sig_b64>`，使用 `ed25519_dalek::VerifyingKey::verify_strict`（强制严格抗延展性校验）验证 `signing_input`；失败立即拒绝（`LicenseError::InvalidSignature`）。
4. **结构化反序列化与不变量检查**：Base64url 解码 `<payload_b64>` 为 `LicenseClaims`，校验 `seats >= 1`、非空 `holder.email`、`edition == Pro` 时 `expires_at.is_none()`（或符合试用/促销约束）。
5. **可选离线 CRL 检查**：比对 `license_id` 是否命中内置或本地签名吊销列表；命中则返回 `LicenseError::Revoked`。
6. **大版本窗口与订阅有效期裁决**：
   - 检查 `major_version_cap`：若 `Some(cap)` 且 `current_major > cap`，返回 `LicenseStatus::MajorVersionUpgradeRequired { licensed_major: cap, current_major }`（不破坏用户回退旧版永久使用权）。
   - 检查 `expires_at`（相对于 `now_utc` 及 SQLite 单调时间水位 `last_seen_utc`）：
     - `now <= expires_at` -> `LicenseStatus::Active`
     - `expires_at < now <= expires_at + 14 days` -> `LicenseStatus::GracePeriod { remaining_days }`（Team/Cloud 仍可正常执行并持续预警）
     - `now > expires_at + 14 days` -> `LicenseStatus::Expired`（平滑降级至 `Community`）。

### 3.4 密钥生命周期、轮换、可选 CRL 与到期治理

| 治理机制 | 具体工程设计 | 离线容错与用户体验保证 |
| :--- | :--- | :--- |
| **多公钥表与年度轮换** | 商业发行版内嵌 `TRUSTED_PUBLIC_KEYS` 表，包含 `key_id`、`ed25519_pubkey: [u8; 32]`、`status: Active \| VerifyOnly \| Revoked`。每年轮换新签发私钥（如 `k2026a -> k2027a`），旧公钥转入 `VerifyOnly` 持续保留。 | 已售出的所有旧年 Pro 买断 Key 无需换码，永久有效；私钥泄露时仅将泄露 `key_id` 置为 `Revoked` 并向合法购买者自动补发新 Key。 |
| **签名离线吊销列表（Optional CRL）** | 仅用于极端欺诈拒付或私钥事故。发行包可内嵌轻量 SHA-256 前缀吊销列表；Team 自托管环境允许管理员按需导入由独立 `crl-signing-key` 签名的 `sahasra-crl.json` 离线文件。 | **严格 Fail-Open**：无网络或未配置外部 CRL 时不影响离线验签；严禁因连不上吊销服务器而阻断离线客户。 |
| **Pro 永久买断与 `major_version_cap`** | Pro 买断 `expires_at = null`，购买 `v1.x` 获得 `major_version_cap = 1`。`v1.0.0` 到 `v1.99.x` 全部补丁与次版本更新免费且永久离线有效。发布 `v2.0.0` 时老用户可自由留在 `v1.x`，或享老客折扣升级获取 `major_version_cap = 2` 新 Key。 | 真正兑现“买断制”承诺，彻底消除订阅疲劳与强制勒索升级担忧。 |
| **Team 14 天宽限期（Grace Period）** | Team 订阅到期后自动进入 **14 天完整可用宽限期**，CLI/Desk/日志及管理员通知持续提示续约；14 天结束后自动平滑回退至 Community 核心能力集。 | 杜绝因财务审批延迟或外币信用卡过期导致线上 CI/QA 流水线半夜宕机；历史配置、Enclave 与审计库零损失。 |
| **离线时钟回拨防护** | `sahasra-vault` 在 `state.db` 中维护单调递增的 `last_monotonic_utc` 水位（仅单向推进）。若检测到系统时钟大幅早于 `issued_at - 24h` 或明显早于历史水位超过 `48h`，记录 `ClockSkewDetected` 警告并要求校准时钟。 | 容忍正常的时区切换、休眠唤醒与 NTP 校时漂移，绝不误伤经常跨时区飞行的开发者。 |

### 3.5 CLI 与控制面授权体验规范

#### 1. License 存储与加载优先级

按以下优先级加载授权信息（无网络依赖）：
1. 环境变量 **`SAHASRA_LICENSE_KEY`**（直接传入单行 Key，最适合 CI/CD、Docker/Kubernetes Secret 挂载）；
2. 环境变量 **`SAHASRA_LICENSE_FILE`**（指定 `.lic` 文件路径）；
3. 默认本地文件 **`~/.sahasra/license.lic`**（文件权限强制 `0600`）；
4. 以上均不存在时，默认进入 **`Edition::Community`**（零警告、零干扰）。

#### 2. `sahasra license` CLI 子命令规范

```sh
sahasra license status [--json]
sahasra license verify <KEY_OR_FILE> [--json]
sahasra license activate <KEY_OR_FILE | --stdin> [--json]
sahasra license deactivate [--json]
```

**`sahasra license status` 标准输出示例**：

```text
Sahasra License Status (offline verified)
  edition           : Pro
  status            : Active (perpetual, major <= v1.x)
  holder            : Alice Chen <alice@indie.dev>
  seats             : 1
  license_id        : 019381c8-4a12-7c90-b411-9c2a8f01d3e4
  signing_key_id    : k2026a
  source            : /Users/alice/.sahasra/license.lic (0600)
  unlocked_features : 5 enabled
    - pro.desk.advanced_swarm_grid
    - pro.sync.semantic_multi_cursor
    - pro.net.audit_replay
    - pro.vault.encrypted_backup
    - pro.templates.library
```

**`sahasra license activate` 行为约定**：
- 先调用 `sahasra-core::commercial::verify_license_key` 完成离线验签；验签失败时原样保留既有配置并打印精确失败原因（如 `InvalidSignature` / `MajorVersionUpgradeRequired`）。
- 验签通过后以 `0600` 权限原子写入 `~/.sahasra/license.lic`（写临时文件 + `fsync` + `rename`）。
- 若 `sahasrad` 正在运行，通过 UDS 调用 `POST /v1/license/reload` 热刷新内存中的 `EntitlementContext`，**正在执行的 Swarm 与 Hand 零重启即刻生效**。

#### 3. 受限特性错误契约（`LicenseRequired`）

在全栈四端统一暴露结构化错误，确保人类开发者与外部 Agent 均能清晰理解并安全处理：

- **Rust 领域错误（`sahasra-core`）**：
  ```rust
  #[derive(Debug, thiserror::Error)]
  pub enum SahasraError {
      // ... 既有错误变体 ...
      #[error("feature '{feature_code}' requires Sahasra {required_edition} (current: {current_edition})")]
      LicenseRequired {
          feature: CommercialFeature,
          feature_code: &'static str,
          required_edition: Edition,
          current_edition: Edition,
          reason: LicenseDenialReason, // NotLicensed | EditionTooLow | MajorVersionCap | Expired
          upgrade_url: &'static str,
          community_alternative: Option<&'static str>,
      },
  }
  ```
- **CLI 退出码与本地化提示**：
  - 退出码固定为 **`8`（`EXIT_LICENSE_REQUIRED`）**，顺延 `DOC-05` §2.1 定义的 `0..=7` 退出码序列，不与任何既有错误码冲突。
  - 终端输出示例：
    ```text
    error[LICENSE_REQUIRED]: 高级网络审计回放 (pro.net.audit_replay) 需要 Sahasra Pro 授权（当前版本：Community）。
      原因     : 未检测到有效的 Pro/Team 离线许可证
      社区替代 : 你仍可使用 `sahasra net audit list` 免费查询本地 SQLite 网络审计日志
      升级与激活: https://sahasra.dev/pricing  |  已有许可证请运行: sahasra license activate <file.lic>
    ```
- **REST API（UDS / HTTP `/v1`）**：
  返回 HTTP **`402 Payment Required`** 与统一 JSON Envelope：
  ```json
  {
    "ok": false,
    "data": null,
    "error": {
      "code": "LICENSE_REQUIRED",
      "message": "Feature 'pro.net.audit_replay' requires Sahasra Pro (current edition: community).",
      "details": {
        "feature_code": "pro.net.audit_replay",
        "required_edition": "pro",
        "current_edition": "community",
        "reason": "not_licensed",
        "upgrade_url": "https://sahasra.dev/pricing"
      },
      "hint": "Run `sahasra license activate <license.lic>` or use local audit query in Community edition.",
      "retryable": false
    },
    "meta": {
      "request_id": "req_01JEV9K2P8",
      "daemon_version": "1.0.0",
      "timestamp": "2026-12-01T15:30:00.000Z"
    }
  }
  ```
- **MCP Server（`rmcp`）**：
  返回 `isError: true`，`code: "LICENSE_REQUIRED"`，`retryable: false`，并在 `suggested_action` 中明确指示外部 Agent **不要循环重试**，应向人类用户转达所需授权或改用社区版免费能力。
- **Desktop Control Deck（`apps/sahasra-desk`）**：
  对于 Pro/Team 专属面板或高级按钮，以克制标签（`Pro` / `Team`）标识；点击时弹出轻量化本地说明抽屉（含离线 `.lic` 拖拽激活区与功能对比），不中断后台任务流。

---

## 4. 开源 Core 与私有 `sahasra-ee` 仓库集成架构

### 4.1 双仓组合编译与发行流水线全景图

Sahasra 坚决放弃“维护一套私有 Fork 定期 Merge 上游”的高摩擦模式，改为**单向依赖的 Trait 注入组合编译架构**：

```mermaid
flowchart TD
    subgraph OSS_REPO["Public Repo: sahasra (Apache-2.0)"]
        CORE["sahasra-core: Domain Models, commercial, ext Traits"]
        LIBS["Core Crates: proto, net, vault, runtime, swarm"]
        DAEMON_LIB["sahasrad-lib: DaemonBuilder & Control Plane"]
        OSS_DEFAULTS["OSS Default Impls: LocalUidAuth, SqliteAudit, LocalPolicy, LocalOnlyOverflow"]
        OSS_CLI["sahasra-cli & ratatui top"]
        OSS_DESK["apps/sahasra-desk: OSS Shell + Extension Slots"]

        LIBS --> CORE
        DAEMON_LIB --> LIBS
        OSS_DEFAULTS --> CORE
        OSS_CLI --> CORE
        OSS_DESK --> CORE
    end

    subgraph EE_REPO["Private Repo: sahasra-ee (Proprietary Commercial)"]
        PIN["Pinned OSS Dependency: Cargo Git Tag / Submodule SHA"]
        EE_PRO["sahasra-ee-pro: Desk Pro UI, Replay AuditSink, Vault Backup, Templates"]
        EE_TEAM["sahasra-ee-team: OidcRbacAuth, SiemAuditSink, OrgPolicyHook, Team Server"]
        EE_CLOUD["sahasra-ee-cloud: HybridCloudOverflowScheduler, E2EE Takeover, Metering"]
        PUBKEYS["Embedded Ed25519 VerifyingKey Table (key_id Ring)"]

        PIN --> DAEMON_LIB
        PIN --> OSS_DESK
        EE_PRO --> PIN
        EE_TEAM --> PIN
        EE_CLOUD --> PIN
    end

    subgraph BUILD_PIPE["CI/CD & Release Assembly Pipelines"]
        GATE["Supply Chain Gate: cargo-deny (Zero AGPL) + clippy + tests"]
        REL_OSS["Community Release: sahasra, sahasrad, OSS Desk (GitHub / Homebrew / Cargo)"]
        REL_PRO["Pro Desktop Release: Signed & Notarized macOS DMG / Windows MSI"]
        REL_TEAM["Team & Cloud Release: Signed OCI Images (amd64/arm64) + Helm Chart"]
    end

    DAEMON_LIB -->|"OSS Binary Composition"| GATE
    OSS_DEFAULTS -->|"Inject Default Traits"| DAEMON_LIB
    OSS_CLI --> GATE
    OSS_DESK --> GATE
    GATE --> REL_OSS

    EE_PRO -->|"Trait & UI Slot Injection"| REL_PRO
    PUBKEYS -->|"Offline Verify Keys"| REL_PRO
    PUBKEYS -->|"Offline Verify Keys"| REL_TEAM
    EE_TEAM -->|"Trait Injection into DaemonBuilder"| REL_TEAM
    EE_CLOUD -->|"OverflowScheduler Injection"| REL_TEAM
    GATE -->|"Verified OSS Baseline"| REL_PRO
    GATE -->|"Verified OSS Baseline"| REL_TEAM
```

### 4.2 后端 Trait 注入与 `DaemonBuilder` 零 Fork 组装模式

为了实现开源版与商业版共享同一套控制平面内核，`crates/sahasrad` 内部划分为：
- **`sahasrad` library (`src/lib.rs`)**：暴露 `DaemonBuilder`，接受 `ExtensionRegistry` 与 `EntitlementResolver` 注入；内部所有路由（UDS/HTTP/WS/MCP）与调度器仅面向 `Arc<dyn AuthProvider>`、`Arc<dyn AuditSink>`、`Arc<dyn PolicyEnforcementHook>`、`Arc<dyn OverflowScheduler>` 编程。
- **公开仓 `sahasrad` binary (`src/main.rs`)**：约 30 行极薄启动入口，直接注入 4 个开源默认实现与 `Edition::Community` 上下文，零闭源代码引用。
- **私有仓 `sahasrad-ee` binary (`sahasra-ee/crates/sahasrad-ee/src/main.rs`)**：以 Cargo 固定 tag 依赖公开 `sahasrad` library，读取离线 Ed25519 License 后，通过 `DaemonBuilder` 注入对应的 Pro / Team / Cloud 商业 Trait 实现。

```rust
// 公开仓 crates/sahasrad/src/main.rs（示意：纯开源默认装配）
let extensions = ExtensionRegistry::community_defaults(&state_db);
DaemonBuilder::new(config)
    .with_extensions(extensions)
    .with_entitlements(EntitlementContext::community())
    .run()
    .await?;

// 私有仓 sahasra-ee/crates/sahasrad-ee/src/main.rs（示意：组合注入商业插件）
let entitlements = load_and_verify_offline_license(&config, TRUSTED_PUBLIC_KEYS)?;
let extensions = build_ee_extensions(&config, &state_db, &entitlements)?;
DaemonBuilder::new(config)
    .with_extensions(extensions)
    .with_entitlements(entitlements)
    .run()
    .await?;
```

### 4.3 `apps/sahasra-desk` 前端插件槽位隔离策略

开源版与 Pro/Team 桌面端同样遵循物理隔离，避免在开源 React 代码里写满 `if (isPro)` 商业分支：

- 公开仓 `apps/sahasra-desk/src/extensions/slots.ts` 定义轻量只读扩展接口 `DeskExtensionModule`（含 `gridToolbarWidgets`、`auditReplayPanels`、`syncProControls`、`licenseSettingsTab`）。
- 开源构建默认加载空模块 `emptyDeskExtensions`，编译产物不含任何商业 UI 代码或推销弹窗。
- 私有仓 `sahasra-ee/apps/desk-pro` 通过 Vite 构建别名（`@sahasra/desk-ext`）在打包 Pro/Team 桌面端时静态挂载高级 Swarm Grid 编排组件、审计回放时间轴与团队审批抽屉。

### 4.4 三大发行物构建、代码签名与合规门禁矩阵

| 发行通道 | 构建来源仓 | 产物形态 | 签名与公证策略 | 许可证与合规门禁 |
| :--- | :--- | :--- | :--- | :--- |
| **Community（开源版）** | `EazyLee30/sahasra`（公开 CI） | `sahasra` / `sahasrad` 静态二进制、Homebrew Formula、Crates.io、OSS `sahasra-desk` | GitHub Release SHA256 校验和 + SLSA Provenance | `Apache-2.0` 全仓；`cargo-deny` 强拦截 AGPL/GPL；零内置商业公钥依赖 |
| **Pro（桌面商业版）** | `EazyLee30/sahasra-ee`（私有 CI） | macOS 签名 `.dmg`（`arm64` / 后期 Universal）、Windows 签名 `.msi`、Linux AppImage/deb | macOS Apple Developer ID Application 签名 + Apple Notarization + Staple；Windows EV/Trusted Signing | 继承公开仓 `cargo-deny` 门禁；内嵌只读 Ed25519 公钥表；严禁打包 Lightpanda / CfT |
| **Team / Cloud（服务端）** | `EazyLee30/sahasra-ee`（私有 CI） | `sahasra-team-server` & `sahasra-cloud-gateway` 多架构 OCI 镜像（`linux/amd64`, `linux/arm64`）+ Helm Chart | Sigstore `cosign` 无密钥/KMS 镜像签名 + SBOM（CycloneDX）随版本发布 | 仅运行宽松许可引擎（Chromium / Obscura / Moli）；支持自托管离线部署与签名 CRL |

---

## 5. Cloud (Hybrid) 透明溢出与远程 Live Takeover 架构设计

### 5.1 统一契约与三种 `overflow_mode`

Sahasra Cloud 的核心差异化在于**拒绝强迫用户把工作流重构成两套代码**：本地调通的 `enclave.toml` 与 `swarm-dag.toml`（`schema_version = 1`）保持 100% 向前兼容，只需按需声明 `[cloud]` 溢出策略即可从单机无缝弹性扩展至混合云。

#### `enclave.toml` 与 `swarm-dag.toml` 混合云扩展段（完全兼容现有 Schema）

```toml
# enclave.toml 或 swarm-dag.toml 中的可选 [cloud] 段
[cloud]
# 溢出路由模式：
# - "local_only"        : 仅在本机执行（所有版本默认；未配置 [cloud] 时等价于此模式）
# - "cloud_on_pressure" : 优先本机零延迟执行；当本地 RAM Governor 触发 Pressure/Critical 或并发满槽时透明溢出至云端
# - "cloud_only"        : 全部 Hand 直接调度至云端托管池（适合 CI/CD、无人值守或低配终端）
overflow_mode = "cloud_on_pressure"

# 目标云端区域（用于就近降低 RTT 或满足数据驻留要求）
region = "us-west-2"

# 云端会话状态水合模式：
# - "ephemeral"             : 每次溢出使用干净临时 Profile（最安全，默认）
# - "portable_cookies_only" : 仅通过 E2EE 信道同步 PortableSessionState（Cookies + localStorage）
sync_profile_mode = "ephemeral"

# 单次 Swarm / DAG 的云端硬费用上限（美元），触及后优雅保存检查点并终止云端实例
max_cost_usd = 5.00

# 强制要求远程 Live Takeover 走端到端加密（默认 true，不可被远端静默降级）
require_e2ee_takeover = true
```

> [!WARNING]
> **高敏本地边界硬锁（Local-Only Security Invariant）**
> 凡标记为 `policy.mode = "human_only"` 或 `network.strict_isolation = true` 且未显式声明 `allow_cloud_overflow = true` 的 Enclave，**`OverflowScheduler` 与 `PolicyEnforcementHook` 在架构层绝对禁止其溢出至任何云端节点**，防止个人银行、内网生产台或本机 Keychain 凭据在无意识状态下离开宿主机。

### 5.2 RAM Governor 与 `OverflowScheduler` 透明溢出协同机制

当本地 `RAM Governor`（详见 `DOC-02` §4.2）监控到宿主机进入 `Pressure (70%–85%)` / `Critical (85%–95%)` 水位，或本地 Tokio `Semaphore` 并发槽位已满且任务配置了 `overflow_mode = "cloud_on_pressure"` 时，触发透明溢出流水线：

```mermaid
sequenceDiagram
    autonumber
    participant Agent as External Agent (MCP / CLI)
    participant Daemon as Local sahasrad (Control Plane)
    participant Gov as RAM Governor (sysinfo)
    participant Sched as OverflowScheduler (sahasra-ee)
    participant GW as Sahasra Cloud Gateway (mTLS)
    participant Worker as Cloud MicroVM Hand (Firecracker/Kata)
    participant Desk as Local sahasra-desk (Swarm Grid)

    Agent->>Daemon: hand_create / swarm_run (enclave.toml)
    Daemon->>Gov: Query local RAM watermark and Semaphore slots
    Gov-->>Daemon: Watermark = Pressure (82%) / Slots Full
    Daemon->>Sched: decide_placement(req, host_pressure)
    Sched-->>Daemon: PlacementDecision::Cloud (region, lease_token, rate)
    Daemon->>GW: Allocate Cloud Hand (mTLS + lease_token + engine_mode)
    GW->>Worker: Boot isolated container/MicroVM (Chromium / Obscura / Moli)
    Worker-->>GW: Hand Ready (remote_hand_id)
    GW-->>Daemon: Bind Proxy Tunnel (remote_hand_id mapped to local @h7)
    Daemon-->>Agent: hand_id = h7, location = cloud:us-west-2 (same MCP/UDS contract)
    Agent->>Daemon: hand_snapshot(h7) / hand_act(@h7:e14)
    Daemon->>Worker: Forward compact proto over encrypted tunnel
    Worker-->>Daemon: Compact AXTree Delta (@h7:e14)
    Daemon-->>Agent: Identical response format

    Note over Worker,Desk: Supervised Policy Hit triggers E2EE Remote Live Takeover
    Worker-->>Daemon: Event takeover.requested (h7)
    Daemon-->>Desk: Highlight Card [7] (CLOUD 68ms RTT)
    Desk->>Worker: X25519 Ephemeral Key Exchange (via GW relay)
    loop E2EE Screencast and Input Dispatch
        Worker-->>Desk: XChaCha20-Poly1305 Encrypted Screencast Frame
        Desk->>Worker: Encrypted mouse / keyboard / wheel input
    end
    Desk->>Daemon: Esc triggers POST /v1/hands/h7/resume
    Daemon->>Worker: Release lock and refresh snapshot_rev
    Daemon-->>Agent: Resumed with fresh @h7:* handles
```

#### 协议透明性与句柄一致性契约

1. **统一短句柄空间（`@hN:eM` 零感知）**：
   - 本地 `sahasrad` 始终是唯一的控制平面真相源（Single Control Plane）。远端云端 Hand 被映射为本地单调递增的逻辑短号（如 `h7`），其页面元素仍遵循完全一致的 `@h7:e14` 与 `snapshot_rev` 防陈旧机制。
   - Claude Code、Codex、OpenClaw、`sahasra top` 与 `sahasra-desk` **零代码改动即可透明操控本地与云端混合 Hand**；仅在元信息字段新增 `placement: { kind: "local" | "cloud", region, rtt_ms }` 以便清晰观测。
2. **远程计算前置压缩（Edge AXTree Compression）**：
   - AXTree 裁剪、短句柄分配与 `--diff` 增量计算直接在云端 Worker 侧完成，回传给本地 `sahasrad` 的是已经极致压缩的增量语义文本而非原始 MB 级 DOM，既省带宽又保持低延迟。
3. **云端隔离底座与引擎合规**：
   - 每个云端 Hand 运行在强隔离的微虚机/安全容器（Firecracker / Kata Containers + 独立 Linux Network Namespace L3 策略）中，任务结束后立即销毁临时卷，杜绝跨租户 Cookie 或内存残留。
   - 云端引擎池默认仅部署宽松开源协议的 **Chromium（`Full`）** 与 **Obscura / Moli（`Eco`）**，严格遵守 `ADR-008` 对 `AGPL-3.0-only` 的合规边界。

### 5.3 端到端加密（E2EE）的远程 CDP Screencast Live Takeover

当云端 Hand 命中 `supervised` 规则（如登录、MFA、关键业务确认）或操作员在本地 `sahasra-desk` 中点击对应云端卡片按下 `1`–`9` 接管时：

1. **零信任中继密钥协商**：
   - 本地 `sahasra-desk`（经本地 `sahasrad` 签发临时会话凭证）与目标云端 Worker 直接执行 **X25519 临时椭圆曲线密钥交换（Ephemeral ECDH）**，派生会话对称密钥，使用 **XChaCha20-Poly1305（AEAD）** 对每一帧 Screencast 图像载荷及每一条人类键鼠输入指令做端到端加密。
   - Cloud Relay Gateway 仅能看到加密外层路由信封（`remote_hand_id`, `seq`, `frame_len`），**无法解密屏幕内容，也无法窃取人类在 Takeover 期间输入的账号密码与二次验证码**。
2. **自适应码率与弱网背压**：
   - 复用 `DOC-05` §4.3 的 `/v1/hands/{id}/stream` 帧协议与背压确认（`screencast.ack`、`max_in_flight = 2`）。
   - 缩略宫格态自动限频至 `2–4 FPS`（低质量 WebP/JPEG，单路控制在 ~40–80 KB/s）；进入焦点 `Takeover` 后提升至 `15–24 FPS`，遇公网抖动自动降质保流畅而非堆积延迟帧。
3. **诚实延迟披露**：
   - 相比本地回环（`DOC-04` `BG-05` 目标 `Input_RTT P95 <= 120ms`），远程 Live Takeover 受跨城公网 RTT 物理约束（通常额外增加 `40–150ms`）。Control Deck 卡片与顶部状态栏固定标注 `CLOUD · <region> · <rtt>ms`，让用户对本地与云端手感差异保持透明预期。

### 5.4 云端计费计量单位与防超支 Hard Budget Cap

#### 1. 透明计量维度设计（Usage-Based Hypothesis）

| 计费维度 | 计量单位 | Engine 系数与计费口径（Hypothesis） | 透明度与成本优化机制 |
| :--- | :--- | :--- | :--- |
| **活跃执行算力** | **`Hand-minute`**（按 10 秒粒度向上取整累加，无单次最低 1 小时消费） | **`Eco` 引擎（Obscura / Moli）= `0.3×`**；**`Full` 引擎（Chromium）= `1.0×`**；**`Hibernated` 休眠态 = `0×`**（停止计算计费） | 鼓励用户按需混合路由：信息扫描走 `eco (0.3×)`，仅复杂交互与 Takeover 升档 `full (1.0×)`，直接降低云端账单。 |
| **网络出口流量** | **`Egress GB`** | 按实际出站字节计量，账单中明确拆分「目标网页抓取流量」与「Live Takeover 画面流流量」；若启用托管住宅/数据中心代理出口，单独透明列示附加费 | 缩略图仅在 UI 可见时按需拉流，最小化界面自动暂停 Screencast，避免无谓画面流量费。 |
| **审计与回放留存** | **`Audit Storage GB-month`** | 含默认免费短期窗口（假设 7 天元数据审计）；长期合规归档与视频/HAR 回放按实际加密存储体积按月计量 | 支持一键配置导出至客户自有 S3 桶，导出后自动清理云端副本实现零留存溢价。 |

#### 2. 四级防超支硬预算熔断（Hard Budget Cap）

为了彻底消除开发者对“自主 Agent 陷入死循环一夜烧穿信用卡”的恐惧，Sahasra Cloud 将预算熔断内置在调度网关最前端：

1. **任务级硬帽（Task / Swarm Cap）**：通过 `swarm-dag.toml` 的 `[cloud] max_cost_usd` 或 `max_hand_minutes` 设定单次执行天花板。
2. **账户月度硬封顶（Account Hard Cap）**：新开通 Cloud 账号默认强制开启可自定义月度硬上限（例如默认 `$25` 或 `$50` 需手动调高），默认支持预充值 Credit 模式（余额归零即停，绝不透支账单）。
3. **三档实时水位通知**：消费达到 Hard Cap 的 `50%`、`80%`、`100%` 时，同步推送邮件、Webhook 与本地 `sahasra-desk` / `sahasra top` 告警横幅。
4. **优雅检查点熔断与僵尸收割**：
   - 达到 `100%` Hard Cap 时，网关立即拒绝新云端溢出请求（返回 `CLOUD_BUDGET_CAP_REACHED`）；对当前运行中的云端 Hand 启动 **15 秒优雅熔断宽限**，将其最新 `CheckpointRecord` 回传保存后强制销毁容器，保住已完成阶段成果。
   - 云端 Worker 若连续 `5 分钟`（可配）无控制面心跳或操作指令，强制自动休眠（计费归 `0×`），彻底杜绝本地合盖断网导致云端“僵尸 Hand”空转扣费。

---

## 6. 支付、发码与商业化落地路线（Payment & Fulfillment Stack）

### 6.1 支付与税务合规栈对比及分阶段选型

对于从个人开发者起步、后续演进至全球 B2B Team 与 Cloud 按量计费的开源基础设施，支付底座的核心矛盾在于**早期极简全球税务合规**与**后期复杂用量计费灵活性**之间的平衡：

| 维度 | **Polar.sh**（MoR） | **LemonSqueezy**（MoR） | **Paddle**（MoR） | **Stripe Billing + Meters**（Direct PSP） |
| :--- | :--- | :--- | :--- | :--- |
| **商业角色与全球税务** | Merchant-of-Record（自动代收代缴全球 VAT/GST/销售税） | Merchant-of-Record（已被 Stripe 收购，自动处理全球税） | Merchant-of-Record（B2B 税务与欧洲 VAT 极成熟） | 直接支付通道（需主体自行处理各国税号注册与申报，Stripe Tax 仅辅助计算） |
| **费率区间（参考公开基线）** | ~`4% + $0.40`（无月费，开源友好） | ~`5% + $0.50`（国际卡/订阅有小幅附加） | ~`5% + $0.50` | ~`2.9% + $0.30`（另计 Billing / Tax / Meter 附加费） |
| **开源生态与买断适配** | **极佳**：面向开源与开发者工具设计，原生支持 Early Supporter、License Key Benefit 与 GitHub 联动 | **佳**：成熟的一次性买断发码、折扣码与客户自助门户 | **中上**：偏重 B2B 订阅与企业采购发票 | **强但重**：需自建发码与发票税务配套 |
| **Usage-based 按量计量** | 基础计量支持，复杂多维系数需外挂聚合 | 不适合高频按秒/多维用量计费 | 支持基础用量，定制灵活性弱于 Stripe | **行业标杆**：原生 Stripe Billing Meters、高吞吐事件流、阶梯定价、企业 PO/Wire 与预充值 Credits |
| **Sahasra 推荐阶段** | **Phase 3–4 首选**（预售 / Pro 买断） | **Phase 3–4 备选**（若需特定区域收款渠道） | **Phase 7 B2B 备选**（纯 MoR 卖 Team 订阅） | **Phase 7 主力**（Team 席位订阅 + Cloud 按量计费） |

#### 分阶段支付栈演进策略

1. **Stage 1（Phase 3–4：`v0.2.0-mvp` → `v0.4.0-rc`，独立开发者期）**：
   - 选用 **Polar**（首选）或 **LemonSqueezy** 上线 **Early Supporter Pass / Pro 预售** 与后续 **Pro 一次性买断**。
   - **理由**：零公司实体前置阻力、零全球 VAT 税务合规负担、1 天内接通 Webhook 自动发码，把 95% 研发精力留在核心引擎与 Control Deck 上。
2. **Stage 2（Phase 7 Track B–D：`v1.0.0` GA，商业主体成立后）**：
   - **Pro 个人买断**可继续保留在 Polar/LemonSqueezy 保持极低运维成本（或统一迁移至单一结算门户）。
   - **Team 席位订阅**与 **Cloud (Hybrid) 按量计费**（`Hand-minute × Engine 系数` + `Egress GB` + `Audit Storage`）正式接入 **Stripe Billing + Stripe Meters**，打通企业正式发票（Invoice / PO）、银行转账与预充值 Credit 扣减体系。

### 6.2 全自动离线发码与售后流水线

无论前端支付来自 Polar、LemonSqueezy 还是 Stripe，后端统一收敛到同一套轻量、无状态、隔离私钥的 **Ed25519 Signing & Fulfillment Pipeline**：

```mermaid
flowchart LR
    BUY["User Checkout: Polar / LemonSqueezy / Stripe"]
    WH["Signed Webhook: order.paid / subscription.renewed"]
    SVC["Fulfillment API: Verify HMAC + Idempotency (order_id)"]
    SIGN["Isolated Ed25519 Signing Service (Cloud KMS / HSM Private Key)"]
    DB["Order Ledger: license_id, edition, holder, key_id (No Private Key)"]
    DELIV["Delivery: Email (.lic Attachment) + Self-Serve Customer Portal"]
    ACT["Local Activation: sahasra license activate sahasra-pro.lic"]
    DAEMON["Local sahasrad: Offline Verify via Embedded PubKey + Hot Reload"]

    BUY --> WH
    WH --> SVC
    SVC -->|"Construct LicenseClaims JSON"| SIGN
    SIGN -->|"SAHASRA-LIC-V1.key_id.payload.sig"| SVC
    SVC --> DB
    SVC --> DELIV
    DELIV --> ACT
    ACT -->|"Write 0600 ~/.sahasra/license.lic"| DAEMON
```

#### 关键工程与售后保障设计

1. **私钥物理隔离（Zero Key Exposure）**：Ed25519 签发私钥仅托管于 Cloud KMS / HSM（或严格受控的离线签名微服务的隔离密钥槽），Fulfillment Web 服务只拥有调用 `Sign` 接口的最小权限，即使业务服务器被攻破也无法导出私钥。
2. **Webhook 幂等与防重放**：以 `(provider, event_id, order_id)` 为唯一幂等键；同一订单重复推送 Webhook 直接返回既有签发记录，绝不重复签发多份失控 License。
3. **自助门户零工单找回**：用户通过下单邮箱验证登录 Customer Portal，随时重新下载 `.lic` 文件、开具发票、查看 `major_version_cap` 或购买 Pro 大版本升级包 / 增购 Team 席位。
4. **退款与席位变更处理**：
   - 正常退款：在台账标记 `refunded`，按需将异常滥用 `license_id` 纳入后续版本可选 CRL。
   - Team 增购/减配席位或续期：Webhook 触发签发携带新 `seats` / 新 `expires_at` 的新 License Key（保留同一 `org` 归属），团队管理员执行 `sahasra license activate` 即可在线热更新。

### 6.3 商业化验证漏斗、北极星指标与 Go/No-Go 门禁

> [!NOTE]
> 以下所有转化率区间与目标量级均为早期**验证假设（Hypotheses）**。客户端始终坚持 **Zero Telemetry by Default**，因此开源漏斗上游指标基于公开包管理器统计（GitHub Releases / Homebrew / Crates.io）、社区 Opt-in 调研及官网/文档转化测量，严禁偷偷埋点采集用户本机执行数据。

#### 五级商业漏斗与核心指标

| 漏斗阶段 | 核心定义 | 关键观测指标（Hypotheses） | 驱动杠杆与验证手段 |
| :--- | :--- | :--- | :--- |
| **1. 开源安装（Acquisition）** | 开发者下载并安装 `sahasra` CLI / `sahasrad` / OSS Desk | GitHub Stars `>= 1,000`；Homebrew / Release 累计独立安装量 | 60 秒 Swarm Grid 多光标与 Zero-restart Takeover 演示视频、Claude Code / Codex / OpenClaw 30 秒 MCP 接入模板 |
| **2. 核心激活（Activation）** | 成功接入至少 1 个外部 Agent（MCP）或跑通 `sahasra swarm` 并发任务 | 首批 100 名种子用户 15 分钟内完成首次端到端闭环比例 `>= 70%` | `sahasra mcp print-config`、`examples/` 单命令复现模板、零配置 Chromium 探测 |
| **3. 北极星留存（WASU）** | **Weekly Active Swarm Users（周活 Swarm 用户）**：每周稳定运行 `>= 3` 次多 Hand Swarm / DAG 或 Control Deck Takeover | 首批种子用户 4 周留存 `>= 30%`；周活深度开发者 `>= 200` | 真实高频痛点命中：Browser + CLI 统一 Enclave 联调、RAM Governor 稳态不 OOM、断点续跑 |
| **4. Pro 买断转化（Conversion）** | 深度周活开发者升级购买 Pro 一次性买断授权（`$49–$99` 假设） | **深度周活 → Pro 付费转化率假设 `2% – 5%`**；首个里程碑 **100 名付费用户** | 精准解决重度用户刚需：高级 Swarm Grid 多光标控制、语义多窗口同步增强、网络审计回放、加密 Vault 跨机备份与模板库 |
| **5. Team 扩席与 Cloud 溢出（Scale）** | 个人 Pro 用户在企业内部自底向上推荐引入 Team（`$19–$39/席位/月`），高并发场景开启 Cloud 透明溢出 | 签约 `>= 5` 家付费 Team Design Partners（平均 5–15 席位）；Cloud 溢出客户次月复购率与正向毛利（Eco `0.3×` 算力优化） | `enclave.toml` / `swarm-dag.toml` 零改造切换 `cloud_on_pressure`、SIEM 合规审计、E2EE 远程接管、Hard Budget Cap 防超支 |

#### 与项目路线图对齐的商业化 Go/No-Go 门禁

1. **Gate C1（Phase 3 / `v0.2.0-mvp`，Week 6）— 需求与价值验证**：
   - 发布开源 MVP 与 60 秒演示视频，同步开放 Pro 功能意向调研问卷（不收款），访谈至少 20 名高频种子用户，排序真实付费意愿 Top 3 特性。
2. **Gate C2（Phase 4–5 / `v0.3.0-beta` – `v0.4.0-rc`，Weeks 8–10）— 预售支付意愿验证**：
   - 通过 **Polar** 上线限量 **Early Supporter Pass**（验证真实掏钱意愿而非口头点赞），打通 Webhook → Ed25519 Signing Service → `sahasra license activate` 离线验签闭环。
   - **判据**：若首批真实付费转化与留存明显低于假设，优先迭代核心产品体验或重新校准 Pro 功能包，**绝不盲目提前重投入建设云集群**。
3. **Gate C3（Phase 6 / `v0.5.0`，Week 12+）— Pro 正式版与 Team Design Partner 签约**：
   - 建立私有仓库 `sahasra-ee`，完成 macOS 公证 `.dmg` 签名流水线并正式发售 Pro `v1.0`；同时寻找 3–5 家研发/QA 团队签约 Team Design Partner，以真实企业合规与审计需求驱动 `sahasra-ee-team` 落地。
4. **Gate C4（Phase 7 Months 7–9 / `v1.x`）— Hybrid Cloud 灰度上线**：
   - 在至少 3 家 Design Partner 提出明确的百级并发或 CI/CD 无人值守溢出刚需后，接入 **Stripe Billing + Meters** 上线 Cloud (Hybrid) 公开测试，严格以 `Eco 0.3× / Full 1.0×` 成本模型与 `Hard Budget Cap` 守住正毛利与口碑底线。

---

## 附录：商业化与授权开放决策登记表（Open Commercial Assumptions）

在进入 Phase 4 预售与 Phase 7 正式商业化之前，以下 5 项假设需结合种子用户反馈最终定案：

1. **Pro 定价与大版本升级折扣策略**：最终锚定 `$49`、`$69` 还是 `$99`？大版本升级（如 `v1 -> v2`）采用固定 50% 老客折扣，还是购买后 12 个月内跨大版本免费直升？*（建议：Early Supporter Pass 定 `$49` 锁定 `v1.x` 永久，正式 GA 根据功能厚度定 `$69–$79`，老客升级享 50% 永久折扣。）*
2. **开源版 `apps/sahasra-desk` 与 Pro 桌面的精确切分体验**：保持基础 Swarm Grid（2×2/3×3/4×4、彩色虚拟光标、Zero-restart Takeover、基础暂停/急停）在 Community 完全免费；将高级多分组视图、画中画多光标编排、语义同步增强模板、审计时间轴回放与加密 Vault 导出清晰划入 Pro，确保社区版口碑极佳且 Pro 升级理由直观。
3. **Team 版自托管与托管控制面形态**：首版 Team 优先提供单二进制/Docker Compose 自托管 `sahasra-team-server`（配合离线/季度续签 Ed25519 Team License），最大程度消除企业数据出境顾虑，待客户规模化后再补充可选托管 Team SaaS。
4. **Cloud (Hybrid) 定价锚点与免费试用额度**：Cloud 灰度期建议为每位认证开发者提供受 Hard Cap 保护的小额一次性体验额度（如 `$5` Credit，防滥用需绑卡或 GitHub 老账号校验），让开发者零门槛验证 `overflow_mode = "cloud_on_pressure"` 体验。
5. **非营利 / 教育与核心开源贡献者免费 Pro 计划**：对向公开仓 `EazyLee30/sahasra` 提交合并有效 PR 的核心社区贡献者，自动通过 Signing Service 免费签发个人 Pro 永久 License，正向强化开源生态飞轮。
