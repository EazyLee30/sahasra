<p align="center"><img src="assets/banner.svg" alt="Sahasra（千手）——一顆沉靜的中央大腦，一千隻彼此隔離的執行之手。" width="100%"></p>

<p align="center"><a href="README.md">English</a> · <a href="README.zh-CN.md">简体中文</a> · <strong>繁體中文</strong></p>
<p align="center">
  <img src="https://img.shields.io/badge/status-%E8%A6%8F%E5%8A%83%E8%88%87%E6%9E%B6%E6%A7%8B%E9%9A%8E%E6%AE%B5-c9923d?style=flat-square" alt="狀態：規劃與架構階段">
  <img src="https://img.shields.io/badge/runtime-%E6%9C%AC%E5%9C%B0%E5%84%AA%E5%85%88_%C2%B7_%E6%99%BA%E6%85%A7%E9%AB%94%E7%84%A1%E9%97%9C-3d998f?style=flat-square" alt="執行階段：本地優先，智慧體無關">
  <img src="https://img.shields.io/badge/Rust_2024-Tauri_2-4d5b6e?style=flat-square&logo=rust&logoColor=white" alt="Rust 2024 與 Tauri 2">
  <img src="https://img.shields.io/badge/protocol-MCP_%C2%B7_UDS_%C2%B7_CDP-384454?style=flat-square" alt="協定：MCP、UDS、CDP">
  <img src="https://img.shields.io/badge/docs-EN_%2F_%E7%AE%80%E4%B8%AD_%2F_%E7%B9%81%E4%B8%AD-2b3542?style=flat-square" alt="文件：英文、简体中文、繁體中文">
  <img src="https://img.shields.io/badge/license-Apache--2.0_(%E6%93%AC%E5%AE%9A)-697586?style=flat-square" alt="擬定授權條款：Apache-2.0">
</p>

# Sahasra · 千手

**一顆沉靜的中央大腦，一千隻彼此隔離的執行之手。**

**Sahasra（千手）** 是一個以 Rust 打造的**本地優先智慧體瀏覽器執行階段與控制平面（Local-first Agent Browser Runtime & Agent Control Plane）**。它不做另一款內建聊天機器人的 AI 瀏覽器，也不與 **Claude Code、Codex、OpenClaw** 等外部 Agent 競爭入口，而是成為所有 Agent 共用的本地執行基礎設施——在同一套記憶體預算、隔離工作空間與視覺化控制中心下，統一協調瀏覽器、終端機 CLI、並行叢集與人工接管。

正如 Docker 不負責撰寫業務應用程式，而是管理程式的執行環境：**Sahasra 不必成為最聰明的 Agent，而是讓所有 Agent 擁有更多的手。**

> **儲存庫目前狀態**：私有規劃與架構階段。產品定位、系統架構、技術選型與 ADR、12 週專案計畫及 MVP 工程規範皆已完整收錄於 `docs/`，下一步將展開 Day-1 Cargo Workspace 骨架初始化。

---

### 核心領域模型

| 概念 | 隱喻角色 | 技術定義 |
| --- | --- | --- |
| **`sahasrad`** | 中央大腦（Central Mind） | 本地 Rust 非同步**執行階段監督器 / 控制平面（Runtime Supervisor / Control Plane，非硬體虛擬化 Hypervisor）**，透過 Unix Domain Socket（`0600`）、Axum HTTP/WS 與 `rmcp` MCP 對外提供服務。 |
| **Enclave** | 隔離工作空間 | 持久化身分與安全邊界：獨立 Profile 儲存目錄、語系／時區設定、分層網路策略（`L1` / `L2` / `L3`）以及權限護欄（`autonomous` / `supervised` / `human_only`）。 |
| **Hand** | 執行單元 | 在 Enclave 內執行的運作單元。首波支援 **Browser Hand** 與 **CLI Hand**，架構並預留 API、MCP 與 Desktop Hand 擴充介面。 |
| **The Eye** | 即時遙測 | 每個 Hand 的低開銷觀測層：精簡無障礙樹快照（短控制代碼 `@h3:e14`）與差異比對（`--diff`）、虛擬游標座標、記憶體遙測與按需 CDP Screencast 畫面串流。 |
| **Swarm & Sync** | 千手協同 | 以信號量控管背壓的 `/swarm` 並行散射、結合瀏覽器與 CLI 的 `petgraph` DAG `/orchestrate` 編排，以及語意級多游標 `/sync` 同步。 |

### 正交二維執行模型

Sahasra 將**底層瀏覽器引擎**與**人機互動模式**拆分為兩個正交維度，取代原本耦合的單一 Dual-Gear 概念：

| 維度 | 模式 | 誠實的狀態轉換契約 |
| --- | --- | --- |
| **Engine Mode（引擎維度）** | **`full`**（必選 Chromium；後期可選 Camoufox）· **`eco`**（可插拔 `BrowserDriver`：Obscura / Moli / 外部行程 BYOB Lightpanda） | **Engine Migration（跨引擎遷移）** 盡力轉移 URL、Cookies 與 `localStorage`，並明確揭露 `IndexedDB`、`SessionStorage` 與記憶體 JS 狀態的邊界限制。 |
| **Interaction Mode（互動維度）** | **`headless`**（自主執行）· **`observe`**（即時觀測）· **`takeover`**（人工接管） | **Zero-restart Takeover（零重啟接管）** 於同一 Chromium 工作階段透過 CDP Screencast 與輸入轉發即時接管，無須重啟程序；**Session Resume** 則負責閒置休眠後的檢查點恢復。 |

### 核心差異化優勢

- **瀏覽器與 CLI 統一執行環境**：在同一 Enclave 與網路策略下並行驅動網頁 Hand 與終端機 CLI（`sahasra exec --enclave work -- claude`），並於單一 `petgraph` DAG 中串聯資料蒐集、推論與操作。
- **Swarm Grid 視覺化多游標與零重啟接管**：`apps/sahasra-desk`（Tauri v2）與 `sahasra top`（Ratatui TUI）即時顯示 6–12 路並行 Hand、彩色虛擬游標與點擊漣漪；遇到登入、2FA 或審核攔截時按 `1`–`9` 接管單一視窗，處理完畢按 `Esc` 交還 Agent，其餘 Hand 全程不受影響。
- **全域記憶體預算排程（RAM Governor）**：透過 `sysinfo` 追蹤真實程序樹記憶體用量，強制執行 `max_ram_mb` 上限背壓與閒置自動休眠回收，避免多並行 OOM。
- **可插拔多引擎與純淨授權治理**：自 Day 1 即以 `BrowserDriver` trait 解耦引擎。核心 Crate 擬採 **Apache-2.0**；對 `AGPL-3.0-only` 的 Lightpanda 採取嚴格外部行程 BYOB 隔離，絕不靜態連結或隨儲存庫打包散佈。
- **誠實的分層網路隔離與稽核**：定位於工作空間網路策略、流量稽核與防止意外直連，不以「防封號／規避風控」作為承諾；清楚區隔 **L1**（Loopback 代理多工 + 環境變數注入）、**L2**（遠端 DNS、WebRTC 限制、啟動前 IP/ASN 預檢、非嚴格模式共用靜態快取）與 **L3**（Linux NetNS + `nftables` 核心隔離或跨平台容器隔離橋接）。

---

### 系統架構全景

```mermaid
flowchart TD
    subgraph Agents["外部智慧體與人類操作者"]
        A1["Claude Code / Codex / OpenClaw"]
        A2["sahasra-cli 與 Ratatui top"]
        A3["apps/sahasra-desk (Tauri v2 Swarm Grid)"]
    end

    subgraph ControlPlane["sahasrad — Runtime Supervisor / Control Plane"]
        IPC["UDS Socket 0600 + Axum HTTP/WS + rmcp MCP"]
        SWARM["sahasra-swarm: 並行排程、petgraph DAG、多游標匯流排"]
        RT["sahasra-runtime: Hand 生命週期、RAM 預算、CoW 與休眠"]
        PROTO["sahasra-proto: BrowserDriver Trait、AXTree 快照與 Delta Diff"]
        VAULT["sahasra-vault: SQLite WAL + OS Keychain"]
        NET["sahasra-net: L1 Loopback / L2 稽核 / L3 OS 隔離配接器"]
    end

    subgraph Hands["隔離 Enclave 與多型執行單元"]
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

### MVP 核心指令預覽（Weeks 1–6 目標閉環）

```bash
# 啟動本地執行階段控制平面
sahasra start

# 建立獨立工作階段 Hand（MVP 預設採用 Chromium Full Engine）
sahasra hand create --name research

# 啟動 6 路並行 Swarm 並受全域記憶體預算約束
sahasra swarm --concurrency 6 --task tasks.toml

# 於終端機即時監控所有 Hand 狀態與記憶體佔用
sahasra top

# 零重啟接管單一受阻的 Hand，處理完成後無縫交還 Agent
sahasra takeover hand-03
sahasra resume hand-03

# 啟動 MCP Server 供 Claude Code / Codex / OpenClaw 呼叫
sahasra mcp
```

> Phase 4–6 擴充指令（`sahasra orchestrate`、`sahasra exec`、`sahasra env`、`sahasra sync`）已於 CLI 契約中預留向前相容語法。

---

### Cargo Workspace 規劃結構

```text
sahasra/
├── assets/
│   └── banner.svg                # 儲存庫視覺 Banner
├── docs/                         # 定位、架構、選型與 ADR、計畫、MVP 規範
├── Cargo.toml                    # Rust 2024 Workspace 根目錄（Day-1 初始化）
├── crates/
│   ├── sahasra-core/             # 零 IO 純領域模型、TOML Schema、策略引擎
│   ├── sahasra-proto/            # BrowserDriver trait、CDP/BiDi、@hN:eM 短控制代碼、Delta Diff
│   ├── sahasra-runtime/          # 程序監督、RAM 預算排程器、CoW 複製、休眠回收
│   ├── sahasra-swarm/            # 並行 Swarm 排程、petgraph DAG、多游標廣播匯流排
│   ├── sahasra-vault/            # SQLite WAL (sqlx)、OS Keychain、加密遷移快照
│   ├── sahasra-net/              # L1/L2/L3 代理多工器、預檢稽核、安全資產快取
│   ├── sahasrad/                 # 統一常駐程式（UDS + Axum HTTP/WS + rmcp MCP）
│   └── sahasra-cli/              # 單一執行檔 CLI + Ratatui 終端機儀表板
└── apps/
    └── sahasra-desk/             # Tauri v2 + React Swarm Grid 與零重啟人工接管介面
```

---

### 完整設計文件導覽

> 詳細架構與工程規格文件目前以簡體中文搭配英文技術術語與 Schema 撰寫：

| 文件 | 核心內容 |
| --- | --- |
| [01 — 專案章程與產品定位](docs/01-project-charter-and-positioning.md) | 定位升級、六類產品融合圖譜、10 大競品矩陣與 5 大護城河、明確 Non-Goals 與商業化假設 |
| [02 — 系統架構與領域設計](docs/02-architecture-and-domain-design.md) | 核心領域模型、Engine × Interaction 二維模型、Workspace 拓樸、子系統設計與 `enclave.toml` / `swarm-dag.toml` 規範 |
| [03 — 技術選型與架構決策紀錄 (ADRs)](docs/03-tech-stack-and-adrs.md) | 16 子系統選型矩陣、5 引擎授權核驗與 AGPL 隔離、`ADR-001`–`ADR-008`、`POC-01`–`POC-06`、`cargo-deny` 門禁 |
| [04 — 完整專案計畫與路線圖](docs/04-project-plan-and-roadmap.md) | Swarm 優先的 12 週 + Phase 7 路線圖、每週 WBS、`v0.1`–`v0.5` 發佈節奏、`BG-01`–`BG-07` 實測基準門禁與風險登記冊 |
| [05 — MVP 工程規範](docs/05-mvp-specification.md) | Weeks 1–6 MVP 邊界、CLI/MCP/UDS 契約、Takeover 狀態機與時序圖、Swarm Grid UX 與 Day-1 啟動清單 |

---

### 12 週分階段路線圖

採取 **Swarm-Runtime-first** 順序，確保前 6 週即完成最具差異化辨識度的完整示範閉環：

| 階段 | 週期 | 里程碑 | 核心交付 |
| --- | --- | --- | --- |
| **Phase 1 — Runtime** | Weeks 1–2 | 基礎底座 | `sahasrad` UDS 常駐程式、Hand 生命週期、Chromium CDP 驅動、獨立工作階段 |
| **Phase 2 — Swarm** | Weeks 3–4 | `v0.1.0-alpha` | `/swarm` 並行排程、`rmcp` MCP Server、RAM 預算排程器、`sahasra top` TUI |
| **Phase 3 — Control Deck** | Weeks 5–6 | **`v0.2.0-mvp`** | Tauri v2 Swarm Grid、即時虛擬游標、Zero-restart Takeover 與 Resume |
| **Phase 4 — Orchestration** | Weeks 7–8 | `v0.3.0-beta` | `petgraph` 混合 DAG（Browser + CLI Hand `sahasra exec`）、檢查點與審核門禁 |
| **Phase 5 — Multi-Engine** | Weeks 9–10 | `v0.4.0-rc` | Eco 輕量引擎矩陣（Obscura / Moli / 外部行程 Lightpanda）、跨引擎遷移、休眠與公開基準報告 |
| **Phase 6 — Enclave & Sync** | Weeks 11–12+ | `v0.5.0` | 分層 L1/L2/L3 網路隔離與稽核面板、語意級 Human Multi-Cursor（`sahasra sync`）與安全加固 |
| **Phase 7 — Ecosystem** | Post-MVP | 商用與擴充 | Windows 與公證 macOS 散佈、API/MCP/Desktop Hand 擴充、Pro / Team / Cloud |

> 12 週為個人開發者原型工期估算，不構成商用 GA 交付保證；所有冷啟動、記憶體與 Token 壓縮數據均須通過 `BG-01`–`BG-07` 自動化基準實測後公佈。

---

### 本地開發前置條件（Day-1）

- **Rust**：`rustc 1.94+`（Rust 2024 Edition）
- **前端（Phase 3+）**：Node.js `24+` 或 Bun `1.3+`、Tauri v2 CLI
- **目標平台**：macOS Apple Silicon（`arm64`，一級桌面平台）與 Linux（`x86_64` / `arm64`，一級伺服器與 L3 NetNS 驗證平台）；Windows 排入 Phase 7
- **瀏覽器**：本機 Chromium / Chrome 自動偵測（可選受控按需下載）

### 授權條款

核心執行階段 Crate 擬採用 **Apache-2.0**（詳見 [ADR-008](docs/03-tech-stack-and-adrs.md)）。外部 `AGPL-3.0-only` 瀏覽器引擎嚴格以獨立行程 BYOB 模式隔離，不會打包納入本儲存庫。
