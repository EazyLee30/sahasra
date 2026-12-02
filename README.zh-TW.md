<p align="center"><img src="assets/banner.svg" alt="Sahasra（千手）——一顆沉靜的中央大腦，一千隻彼此隔離的執行之手。" width="100%"></p>

<p align="center"><a href="README.md">English</a> · <a href="README.zh-CN.md">简体中文</a> · <strong>繁體中文</strong></p>
<p align="center">
  <img src="https://img.shields.io/badge/release-v1.0.0_GA-2e8b57?style=flat-square" alt="版本：v1.0.0 GA">
  <img src="https://img.shields.io/badge/runtime-%E6%9C%AC%E5%9C%B0%E5%84%AA%E5%85%88_%C2%B7_%E6%99%BA%E6%85%A7%E9%AB%94%E7%84%A1%E9%97%9C-3d998f?style=flat-square" alt="執行階段：本地優先，智慧體無關">
  <img src="https://img.shields.io/badge/Rust_2024-Tauri_2-4d5b6e?style=flat-square&logo=rust&logoColor=white" alt="Rust 2024 與 Tauri 2">
  <img src="https://img.shields.io/badge/SDKs-TypeScript_%C2%B7_Python-384454?style=flat-square" alt="官方 SDK：TypeScript 與 Python">
  <img src="https://img.shields.io/badge/protocol-MCP_%C2%B7_UDS_%C2%B7_CDP-384454?style=flat-square" alt="協定：MCP、UDS、CDP">
  <img src="https://img.shields.io/badge/docs-EN_%2F_%E7%AE%80%E4%B8%AD_%2F_%E7%B9%81%E4%B8%AD-2b3542?style=flat-square" alt="文件：英文、简体中文、繁體中文">
  <img src="https://img.shields.io/badge/license-Apache--2.0-3d7a5a?style=flat-square" alt="授權條款：Apache-2.0">
</p>

# Sahasra · 千手

**一顆沉靜的中央大腦，一千隻彼此隔離的執行之手。**

**Sahasra（千手）** 是一個以 Rust 打造的**本地優先智慧體瀏覽器執行階段與控制平面（Local-first Agent Browser Runtime & Agent Control Plane）**。它不做另一款內建聊天機器人的 AI 瀏覽器，也不與 **Claude Code、Codex、OpenClaw** 或自訂 MCP/SDK 用戶端競爭入口，而是成為所有外部 Agent 共用的本地執行基礎設施——在同一套記憶體預算、防竄改稽核鏈、分層隔離策略與視覺化控制中心下，統一協調多型執行之手（Browser、CLI、API、MCP、Desktop）、並行 Swarm、混合 DAG 與零重啟人工接管。

正如 Docker 不負責撰寫業務應用程式，而是管理程式的執行環境：**Sahasra 不必成為最聰明的 Agent，而是讓所有 Agent 擁有更多的手。**

> **發佈狀態（`v1.0.0` GA）：** Phase 1–7 全部里程碑（`v0.1.0-alpha` → `v1.0.0` GA）皆已完成交付，涵蓋 8-Crate Rust 2024 Workspace、Tauri v2 `Sahasra Desk` 控制中心、零依賴 TypeScript（`@sahasra/sdk`）與 Python（`sahasra_sdk`）官方 SDK、多型 Hand、誠實 L1/L2/L3 隔離與 SHA-256 雜湊鏈稽核、Windows／公證 macOS／Linux 跨平台散佈，以及四層 Open-Core 商業控制平面。詳見 [`CHANGELOG.md`](CHANGELOG.md) 與 [`docs/09-phase7-ecosystem-and-ga.md`](docs/09-phase7-ecosystem-and-ga.md)。

---

### 核心領域模型

| 概念 | 隱喻角色 | 技術定義 |
| --- | --- | --- |
| **`sahasrad`** | 中央大腦（Central Mind） | 本地 Rust **執行階段監督器 / 控制平面（Runtime Supervisor / Control Plane，非硬體虛擬化 Hypervisor）**，透過僅擁有者可讀寫的 Unix Domain Socket（`0600`）、Axum `/v1` HTTP/WS 與 `rmcp`/stdio MCP 對外提供服務。 |
| **Enclave** | 隔離工作空間 | 持久化身分與策略邊界：獨立 Profile 儲存目錄、語系／時區設定、分層網路隔離（`L1` / `L2` / `L3`）、金鑰範本與權限護欄（`autonomous` / `supervised` / `human_only`）。 |
| **Hand** | 多型執行單元 | 在 Enclave 內隔離運作的執行器，完整涵蓋 **Browser**（Chromium Full + 6 引擎 Eco 矩陣）、**CLI**（`sahasra exec`/`env`）、**API**（`ApiHand`）、**MCP**（`McpHand`）與 **Desktop**（`DesktopHand`）。 |
| **The Eye** | 即時遙測 | 低開銷觀測層：精簡裁剪的無障礙樹快照（短控制代碼 `@h3:e14`）與差異比對（`--diff`）、虛擬游標座標、記憶體遙測與即時 WebSocket CDP Screencast 畫面串流。 |
| **Swarm、DAG 與 Sync** | 千手協同 | 以信號量控管背壓的 `/swarm` 並行散射、支援檢查點與人工審核門禁的 `petgraph` 混合 `/dags` 編排，以及語意級多游標 `/sync` 同步廣播。 |

### 正交二維瀏覽器執行模型

Sahasra 將**底層瀏覽器引擎**與**人機互動模式**拆分為兩個正交維度，而非耦合於單一切換開關：

| 維度 | 模式 | 誠實的狀態轉換契約 |
| --- | --- | --- |
| **Engine Mode（引擎維度）** | **`full`**（Chromium CDP；可選 Camoufox）· **`eco`**（6 引擎能力矩陣：內建純 Rust `native_http_eco`、`R-11` Lite Chromium 回退、Obscura、Moli，以及嚴格外部行程 BYOB `AGPL-3.0-only` Lightpanda） | **雙向 `Eco <-> Full` 跨引擎遷移**（`/v1/hands/{id}/migrate`）盡力轉移 URL、Cookies 與 `localStorage`，並透過 `MigrationReport` 明確發出不可遷移的 `IndexedDB` 與 `ServiceWorker` 警告。 |
| **Interaction Mode（互動維度）** | **`headless`**（自主執行）· **`observe`**（即時觀測）· **`takeover`**（人工接管） | **Zero-restart Takeover（零重啟接管）** 透過 `/v1/hands/{id}/stream` 與 `/input` 於同一 Chromium 工作階段即時接管，無須重啟程序；**Session Resume**（`/hibernate` + `/resume`）終止閒置子瀏覽器程序（`0` 殘留子程序 / `0 MiB` 殘留 RSS）並自 SQLite WAL 檢查點喚醒。 |

### 多型執行之手（Multi-Kind Hands）與核心能力

- **統一策略平面下的五類多型 Hand**：
  - **Browser Hand**：完整無頭 Chromium CDP + 6 引擎 Eco 矩陣（`GET /v1/engines`），內建零 Chromium 程序的純 Rust `native_http_eco` 驅動，並對 `AGPL-3.0-only` Lightpanda 維持嚴格外部行程 BYOB 隔離（絕不靜態連結或打包散佈）。
  - **CLI Hand**：在同一 Enclave 網路策略與代理環境下執行終端機 Agent 或腳本（`sahasra exec --enclave work -- claude`、`sahasra env`），並與網頁步驟、人工審核門禁串聯於單一 `petgraph` DAG（參見 [`examples/dags/release-audit.toml`](examples/dags/release-audit.toml)）。
  - **API Hand（`ApiHand`）**：結構化 REST/GraphQL 呼叫（`POST /v1/hands/api/invoke`），強制套用 Enclave `DomainFilter`、逾時控制與回應大小上限。
  - **MCP Hand（`McpHand`）**：外部 stdio JSON-RPC 2.0（`2024-11-05`）工具橋接（`POST /v1/hands/mcp/call`），支援 Fail-Closed 的 `allowed_tools` 白名單與 `human_only` 拒絕護欄。
  - **Desktop Hand（`DesktopHand`）**：受監督的作業系統 GUI 檢視與輸入（`POST /v1/hands/desktop/action`），預設 Fail-Closed（`allow_live_os_mutations = false`），強制 `Supervised` 審核門禁與 `HumanOnly` 拒絕，並提供 macOS JXA 唯讀探測。
- **Swarm Grid、多游標與零重啟人工接管**：於 `apps/sahasra-desk`（Tauri v2 `Sahasra Desk`）或 `sahasra top`（Ratatui TUI）即時監控並行 Hand；按 `1`–`9` 透過即時 CDP Screencast 與鍵鼠輸入轉發接管任意受阻 Hand，按 `Esc` 無縫交還 Agent 且不重啟工作階段。
- **全域記憶體預算排程（RAM Governor）**：透過 `sysinfo` 追蹤真實程序樹記憶體用量（`/v1/governor/status`、`/v1/governor/enforce`），依 `max_ram_mb` 水位線執行 LRU 回收與閒置休眠，防止 OOM。
- **誠實的 L1/L2/L3 分層隔離與防竄改 SHA-256 稽核鏈**：
  - 無特權能力探測與啟動前預檢（`GET /v1/enclaves/{name}/isolation`）：**L1** 按 Enclave 隔離的 Fail-Closed Loopback HTTP/CONNECT 代理與環境變數注入；**L2** 網域策略與純中繼資料稽核（不進行 HTTPS MITM）；**L3** 依作業系統如實提供隔離計畫——Linux `unshare --net` + `nftables`（`linux_net_ns_nftables`）、誠實的 macOS `NEFilterDataProvider` / `pf` 錨點建議（明確說明核心阻斷須具備經 Apple 授權並公證的 Network Extension）、Windows WFP 建議以及跨平台 `l3_container`。
  - 純 Rust FIPS 180-4 SHA-256 雜湊鏈防竄改稽核匯出（`GET /v1/audit/export?format=jsonl|csv`），內建敏感資訊自動遮罩與離線鏈驗證；同步提供僅揭露金鑰名稱、零明文外洩的 Enclave 金鑰範本（`vault://`）。
- **官方零依賴 SDK（`@sahasra/sdk` 與 `sahasra_sdk`）**：
  - **TypeScript（`sdk/typescript`）**：零第三方執行階段 npm 依賴，支援 UDS（`unix`）與 HTTP/Bearer 雙傳輸、WebSocket 事件流與 CDP Screencast 非同步疊代器，涵蓋包含全部 15 個 Phase 4–7 新增端點在內的完整 `/v1` API。
  - **Python（`sdk/python`）**：零外部執行階段依賴（僅使用 Python 3.10+ 標準函式庫），提供同步（`SahasraClient`）與非同步（`AsyncSahasraClient`）雙用戶端、UDS（`AF_UNIX`）+ HTTP/Bearer + WebSocket 串流，完整對應 Phase 4–7 `/v1` API，並內建 OpenAI / Anthropic / MCP Agent 工具轉接器。

---

### 系統架構全景

```mermaid
flowchart TD
    subgraph Clients["外部智慧體、操作者與官方 SDK"]
        A1["Claude Code / Codex / OpenClaw (MCP stdio)"]
        A2["sahasra-cli 與 Ratatui top"]
        A3["apps/sahasra-desk (Tauri v2 Sahasra Desk)"]
        A4["@sahasra/sdk (TS) 與 sahasra_sdk (Python)"]
    end

    subgraph ControlPlane["sahasrad — Runtime Supervisor / Control Plane"]
        IPC["0600 UDS + Axum /v1 HTTP/WS + rmcp MCP"]
        COMM["sahasra-core: Schema、Ed25519 LicenseKeyRing、Team RBAC、Fleet 排程"]
        SWARM["sahasra-swarm: 並行排程、petgraph DAG + 審核門禁、多游標匯流排"]
        RT["sahasra-runtime: Hand 生命週期、6 引擎矩陣、RAM 預算與休眠"]
        PROTO["sahasra-proto: BrowserDriver、CDP、NativeHttpEco、AXTree Delta Diff"]
        VAULT["sahasra-vault: SQLite WAL、金鑰範本、SHA-256 防竄改稽核鏈"]
        NET["sahasra-net: L1/L2 Fail-Closed 代理、L3 預檢與 OS 建議"]
    end

    subgraph Hands["隔離 Enclave 與多型執行之手"]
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

### 快速開始：CLI、TypeScript 與 Python SDK

```bash
# 啟動本地 0600 UDS 控制平面並執行 Swarm 與混合 DAG
sahasra start
sahasra hand create --name research
sahasra swarm --concurrency 6 --task examples/swarms/competitor-research.toml
sahasra dag run examples/dags/release-audit.toml
sahasra top

# 零重啟人工接管、Enclave CLI Hand 與 14 工具 MCP Server
sahasra takeover hand-03 && sahasra resume hand-03
sahasra exec --enclave work -- claude
sahasra mcp
```

```ts
// TypeScript (@sahasra/sdk —— 零第三方執行階段 npm 依賴)
import { SahasraClient } from '@sahasra/sdk';

const client = new SahasraClient({ socketPath: `${process.env.HOME}/.sahasra/sahasrad.sock` });
const engines = await client.getEngineMatrix();
const isolation = await client.getEnclaveIsolation('work');
const audit = await client.exportAudit({ format: 'jsonl', enclave: 'work', limit: 100 });
```

```python
# Python (sahasra_sdk —— 僅依賴 Python 3.10+ 標準函式庫，同步與非同步雙堆疊)
from sahasra_sdk import SahasraClient

with SahasraClient() as client:
    matrix = client.get_engine_matrix()
    fleet = client.get_fleet_snapshot()
    decision = client.plan_fleet_placement(estimated_ram_mb=512, enclave="work")
```

---

### 四層 Open-Core 商業控制平面

Sahasra 堅持本地開發者核心 **100% Apache-2.0 且絕不閹割**（無單機並行付費牆、無時間炸彈、無強制連網 DRM）。商業層級透過 `sahasra-core::{commercial,rbac,fleet}` 清晰疊加：

| 層級 | 授權與啟用方式 | 核心能力 |
| --- | --- | --- |
| **Community（社群版）** | `Apache-2.0`（永久免費） | 完整 8-Crate 本地執行階段、無人工限制的單機並行與 Swarm（僅受主機記憶體與 RAM Governor 約束）、CLI/TUI/MCP、Tauri 控制中心、`@sahasra/sdk` 與 `sahasra_sdk`、五類多型 Hand、L1/L2/L3 預檢。 |
| **Pro（專業版）** | 一次買斷離線 Ed25519（`SAHASRA-LIC-V1`） | 基於 `LicenseKeyRing` 的本地離線啟用與驗簽（`/v1/license/{activate,verify}`）、金鑰輪換、零連網 DRM，以及進階桌面回放與備份權益。 |
| **Team（團隊版）** | 席次離線 Ed25519 + Team RBAC | 四級角色階梯（`Viewer < Operator < Admin < Owner`）、15 項細粒度權限、純 Rust FIPS 180-4 SHA-256 雜湊 Bearer Token 與常數時間驗證（`/v1/rbac/{status,tokens}`，`local_uid` vs `bearer_rbac`）、Enclave 白名單及防竄改合規稽核匯出（`/v1/audit/export`）。 |
| **Cloud Hybrid（混合雲）** | 確定性算力溢位排程 | `CloudOverflowScheduler`（`local_only` / `cloud_on_pressure` / `cloud_only`）、叢集節點註冊管理（`/v1/fleet/nodes`）以及依據健康度／區域／使用率的確定性配置決策（`/v1/fleet/plan`）。 |

---

### 跨平台散佈與服務託管

所有打包與散佈目標皆嚴格維持 `0700` `SAHASRA_HOME`、`0600` UDS 控制通訊端、`umask 0077` 且預設零公開 TCP 連接埠（詳見 [`packaging/README.md`](packaging/README.md)）：

| 平台 | 散佈產物與服務託管 |
| --- | --- |
| **Windows** | Winget `1.6.0` 多檔清單（[`packaging/winget/`](packaging/winget/)）、Scoop 清單（[`packaging/scoop/sahasra.json`](packaging/scoop/sahasra.json)）、PowerShell 安裝程式（[`scripts/install.ps1`](scripts/install.ps1)，內建 `Get-FileHash` SHA-256 驗證）、Tauri `.msi` 與 NSIS `-setup.exe`。 |
| **macOS（公證散佈）** | 最小化 Hardened Runtime 權限設定（[`packaging/macos/entitlements.plist`](packaging/macos/entitlements.plist)）、`codesign` + `xcrun notarytool` + `xcrun stapler` 自動化腳本（[`scripts/notarize-macos.sh`](scripts/notarize-macos.sh)，支援 `--dry-run` 與 `--ad-hoc-verify` 降級驗證）、`.dmg`（`Sahasra Desk.app`）、Homebrew（[`packaging/homebrew/sahasra.rb`](packaging/homebrew/sahasra.rb)）、`launchd`（[`packaging/launchd/com.sahasra.daemon.plist`](packaging/launchd/com.sahasra.daemon.plist)）與 [`scripts/install.sh`](scripts/install.sh)。 |
| **Linux 與 Docker** | `systemd --user` 強化單元（[`packaging/systemd/sahasrad.service`](packaging/systemd/sahasrad.service)）、非 root UID `10001` 唯讀根檔案系統 Docker Compose 堆疊（[`packaging/docker/`](packaging/docker/README.md)）、`.deb` / `.AppImage` 及 [`scripts/install.sh`](scripts/install.sh)。 |
| **多平台 Release CI** | [`.github/workflows/release.yml`](.github/workflows/release.yml)：5 目標 CLI／常駐程式矩陣（`linux-x86_64`、`linux-aarch64`、`darwin-x86_64`、`darwin-arm64`、`windows-x86_64`）、Tauri v2 桌面端建置、`checksums-sha256.txt` + `SHA256SUMS`，以及 CycloneDX 1.5 SBOM。 |

---

### 誠實的硬體限定實測基準摘要（§4.1 鐵律）

> [!IMPORTANT]
> **§4.1 基準測試鐵律（[DOC-04](docs/04-project-plan-and-roadmap.md)）：** 以下全部數據皆逐字引自 [`benchmarks/results/v0.2.0-mvp/bg01-07.md`](benchmarks/results/v0.2.0-mvp/bg01-07.md)，於 **`darwin 27.0.0 arm64`（Apple Silicon，10 CPUs，24 GiB RAM）**、Bun `1.3.11`、提交 **`7935e99e074a`**（`2026-12-02T13:38:33.149Z`）的 `live-daemon` 模式下實測蒐集。總評：**5 PASS / 1 WARN / 1 FAIL**（總體狀態：**FAIL**）。數據僅適用於該已記錄之軟硬體環境，絕不跨硬體外推，亦絕不隱藏失敗項目。

| 基準門禁 | 狀態 | 實測數據（`darwin 27.0.0 arm64`，`7935e99e074a`） | 誠實揭露與邊界說明 |
| :--- | :---: | :--- | :--- |
| **`BG-01` 冷啟動延遲** | **PASS** | Chromium CDP 就緒 P95 **`271.29 ms`**（目標 `<= 1500`）；首次快照 P95 **`304.82 ms`**（目標 `<= 2500`）；Eco 加速比 **`485.31x`**（Full P50 `256.34 ms` vs Eco P50 `0.53 ms`）。 | 對本地測試夾具伺服器與即時 `sahasrad` 實測。 |
| **`BG-02` 記憶體與 Governor** | **FAIL** | Eco **`2 MiB`**（佔 Full **`0.3%`**）；RAM Governor 過衝 **`0%`**、回應 **`102.04 ms`**、OOM 擊殺 **`0`** 次。 | **誠實 FAIL：** 實機 Chromium 單一 Hand 程序樹累計 RSS 為 **`673 MiB`**，未達 `<= 350 MiB` 目標（未調整的 BSD `ps` 全子程序樹合計 RSS）。 |
| **`BG-03` 休眠與喚醒** | **PASS** | 休眠殘留子程序 **`0`** 個、殘留子程序 RSS **`0 MiB`**；喚醒 P95 **`300.08 ms`**（Full）/ **`0.64 ms`**（Eco）；Cookie/URL 與 `localStorage` 恢復率皆為 **`100%`**。 | 經 10 次休眠檢查點與 5 輪喚醒實測。 |
| **`BG-04` AXTree 與差異 Diff** | **PASS** | AXTree 壓縮 **`98.09%`**、原始 HTML 壓縮 **`90.83%`**、Delta Diff 縮減 **`75.72%`**、互動控制項召回率 **`100%`**（`90/90`）。 | 使用離線 `approx-bpe-4char-offline` 斷詞器於 4 個實機 Chrome 夾具頁面測得。 |
| **`BG-05` 零重啟接管** | **WARN** | 接管 TTFF P95 **`0.64 ms`**（`<= 400`）；人工輸入 RTT P95 **`5.85 ms`**（`<= 120`）。 | **誠實 WARN 與 SKIP：** 即時 WS 畫面串流實測 **`21.73 fps`**（符合 `>= 20` 硬目標，低於 `24` 預警線）；`grid6_desk_cpu_pct` 維持 **`SKIP`**（須 6 格 Tauri 桌面端即時剖析器）。 |
| **`BG-06` `Eco <-> Full` 遷移** | **PASS** | 靜態 URL、SPA 路由/`localStorage`、驗證 Cookie／工作階段保留率皆為 **`100%`**；**`100%`** 明確輸出 `IndexedDB`/`ServiceWorker` 不可遷移警告。 | 5 輪雙向實測（10 次 `Eco -> Full`，10 次 `Full -> Eco`）。 |
| **`BG-07` Fail-Closed 與稽核** | **PASS** | 斷流阻斷率 **`100%`**（`10/10` 拒絕）、外洩位元組 **`0`**、SQLite WAL 稽核查詢 P95 **`0.51 ms`**（`<= 5`）。 | **3 項外部子檢查 `SKIP`：** `dns_leak_queries`、`webrtc_non_proxied_candidates` 與 `strict_isolation_shared_cache_hit_pct` 須核心封包擷取與瀏覽器專項測試夾具（絕不編造）。 |

---

### 儲存庫與 Workspace 結構

```text
sahasra/
├── assets/
│   └── banner.svg                        # 儲存庫視覺 Banner
├── docs/                                 # 完整設計規範、ADR、快速上手、發佈說明與 GA 指南（01–09）
├── Cargo.toml                            # Rust 2024 Workspace 根目錄（rustc 1.94.1，Apache-2.0）
├── deny.toml                             # cargo-deny v2 寬鬆授權供應鏈門禁
├── crates/
│   ├── sahasra-core/                     # 零 IO 領域模型、Schema、Ed25519 LicenseKeyRing、Team RBAC、Fleet
│   ├── sahasra-proto/                    # BrowserDriver、CDP、NativeHttpEcoDriver、@hN:eM AXTree 與 Delta Diff
│   ├── sahasra-runtime/                  # 監督器、6 引擎矩陣、RAM Governor、休眠、Api/Mcp/Desktop Hand
│   ├── sahasra-swarm/                    # 並行 Swarm 排程、petgraph DAG、審核門禁、多游標廣播匯流排
│   ├── sahasra-vault/                    # SQLite WAL、SecretStore 金鑰範本、FIPS 180-4 SHA-256 稽核雜湊鏈
│   ├── sahasra-net/                      # L1/L2 Fail-Closed 代理、L3 能力探測、Linux/macOS/Windows 方案
│   ├── sahasrad/                         # 統一 0600 UDS + Axum /v1 HTTP/WS 控制平面常駐程式
│   └── sahasra-cli/                      # 單一執行檔 CLI、14 工具 stdio MCP 橋接、Ratatui sahasra top
├── apps/
│   └── sahasra-desk/                     # Tauri v2 + React 19 控制中心（Swarm Grid 與零重啟人工接管）
├── sdk/
│   ├── typescript/                       # @sahasra/sdk —— 零依賴 TypeScript SDK（UDS + HTTP + WS）
│   └── python/                           # sahasra_sdk —— 零依賴 Python 3.10+ 同步／非同步 SDK 與 Agent 工具
├── examples/
│   ├── config.toml                       # 經 Schema 驗證的全域組態範例
│   ├── enclaves/                         # work、supervised-ops、personal-human-only 隔離組態範本
│   ├── swarms/                           # competitor-research.toml 並行 Swarm 範例
│   ├── dags/release-audit.toml           # 混合 Browser + CLI + 人工審核門禁工作流程 DAG 範例
│   └── mcp/                              # 開箱即用的 Claude Code 與 Codex MCP 設定
├── packaging/                            # Docker、Homebrew、launchd、systemd、macOS 公證、Winget、Scoop
├── scripts/                              # install.sh、install.ps1、notarize-macos.sh、verify-workspace.sh、release-check.sh
└── benchmarks/                           # BG-01..BG-07 基準套件與實測報告 results/v0.2.0-mvp/bg01-07.md
```

---

### 完整設計與維運文件導覽

> 詳細架構與工程規格文件主要以簡體中文或英文搭配統一英文技術術語與 Schema 撰寫：

| 文件 | 核心內容 |
| --- | --- |
| [01 — 專案章程與產品定位](docs/01-project-charter-and-positioning.md) | 定位升級、六類產品融合圖譜、10 大競品矩陣與 5 大護城河、明確 Non-Goals |
| [02 — 系統架構與領域設計](docs/02-architecture-and-domain-design.md) | 核心領域模型、Engine × Interaction 二維模型、Workspace 拓樸與 `enclave.toml` / `swarm-dag.toml` 規範 |
| [03 — 技術選型與架構決策紀錄 (ADRs)](docs/03-tech-stack-and-adrs.md) | 16 子系統選型矩陣、5 引擎授權核驗與 AGPL 隔離、`ADR-001`–`ADR-008`、`cargo-deny` 門禁 |
| [04 — 完整專案計畫與路線圖](docs/04-project-plan-and-roadmap.md) | Swarm 優先的 12 週 + Phase 7 路線圖、`v0.1`–`v1.0` 里程碑、`BG-01`–`BG-07` 實測基準門禁 |
| [05 — MVP 工程規範](docs/05-mvp-specification.md) | Weeks 1–6 MVP 邊界、CLI/MCP/UDS 契約、Takeover 狀態機與 Swarm Grid UX |
| [06 — 商業化、Open-Core 授權與混合雲規格](docs/06-commercialization-and-entitlements.md) | 純淨 Open-Core 邊界、離線 Ed25519 `SAHASRA-LIC-V1` 授權體系、Pro / Team / Cloud Hybrid |
| [07 — 快速上手與 60 秒 MVP 示範劇本](docs/07-quickstart-and-demo-playbook.md) | 建置 Workspace、驗證 `examples/`、6 路 Swarm 與零重啟接管示範、MCP 整合指南 |
| [08 — `v0.2.0-mvp` 發佈說明與驗收報告](docs/08-v0.2.0-mvp-release-notes.md) | Control Deck、即時 CDP Screencast、RAM Governor、14 工具 MCP、打包與基線實測報告 |
| [09 — Phase 7 生態系與 `v1.0.0` GA 指南](docs/09-phase7-ecosystem-and-ga.md) | `v1.0.0` GA 架構、15 個 Phase 4–7 新增 `/v1` API、多型 Hand、L3 隔離、RBAC/Fleet、散佈與 `BG-01`–`BG-07` 總結 |

---

### Phase 1–7 里程碑演進歷程

全部七個階段皆已完成交付，詳細變更紀錄請見 [`CHANGELOG.md`](CHANGELOG.md)：

| 階段 | 里程碑 | 狀態 | 核心交付 |
| --- | --- | :---: | --- |
| **Phase 1–2 — 基礎底座與並行 Swarm** | [`v0.1.0-alpha`](CHANGELOG.md#010-alpha---2026-12-01) | 已發佈 | 8-Crate Rust 2024 Workspace、`0600` UDS `sahasrad`、Chromium CDP、`@hN:eM` AXTree + Delta Diff、`/swarm`、10 工具 MCP、`sahasra top`、`cargo-deny` v2 |
| **Phase 3 — 控制中心與即時接管** | [`v0.2.0-mvp`](CHANGELOG.md#020-mvp---2026-12-02) | 已發佈 | Tauri v2 `Sahasra Desk`、即時 CDP Screencast WS、零重啟接管 `/input`、主動 RAM Governor、14 工具 MCP、`@sahasra/sdk`、Docker/`launchd`/`systemd`/Homebrew |
| **Phase 4 — 混合編排與工作流程 DAG** | [`v0.3.0-beta`](CHANGELOG.md#030-beta---2026-12-02) | 已發佈 | `petgraph` 混合 Browser + CLI 工作流程 DAG（`sahasra dag` / `exec` / `env`）、崩潰恢復檢查點、人工審核門禁、DAG 恢復執行 |
| **Phase 5 — 多引擎矩陣、休眠與遷移** | [`v0.4.0-rc`](CHANGELOG.md#040-rc---2026-12-02) | 已發佈 | 6 引擎能力矩陣（`native_http_eco`、Chromium + `R-11` Lite、Obscura、Moli、BYOB Lightpanda、Camoufox）、`Eco <-> Full` 雙向遷移、休眠與喚醒、實測 `BG-01`–`BG-07` 報告 |
| **Phase 6 — Enclave 隔離、稽核與多游標** | [`v0.5.0`](CHANGELOG.md#050---2026-12-02) | 已發佈 | 誠實 L1/L2/L3 能力探測與預檢（`linux_net_ns_nftables`、macOS `NEFilterDataProvider`/`pf` 建議、Windows WFP、`l3_container`）、Fail-Closed 代理、SHA-256 雜湊鏈稽核匯出、金鑰範本、語意多游標 `sahasra sync` |
| **Phase 7 — 生態系與 GA** | **[`v1.0.0` GA](CHANGELOG.md#100---2026-12-02)** | **已發佈** | 零依賴 Python（`sahasra_sdk`）與擴充 TypeScript（`@sahasra/sdk`）SDK（涵蓋全部 15 個 Phase 4–7 `/v1` API）、`ApiHand`/`McpHand`/`DesktopHand`、Windows Winget/Scoop/PS1 + 公證 macOS + 5 目標 Release CI + CycloneDX 1.5 SBOM、商業平面（`LicenseKeyRing`、Team RBAC、`CloudOverflowScheduler`）、`examples/dags/release-audit.toml`、`DOC-09` |

---

### 環境與前置條件

- **Rust**：`rustc 1.94.1+`（Rust 2024 Edition，鎖定於 [`rust-toolchain.toml`](rust-toolchain.toml)）
- **前端與 TypeScript SDK**：Bun `1.3+` 或 Node.js `24+`、Tauri v2 CLI（用於建置 `Sahasra Desk`）
- **Python SDK**：Python `3.10+`（僅依賴標準函式庫，零第三方套件）
- **目標平台**：macOS（`arm64` / `x86_64`）、Linux（`x86_64` / `arm64`，含 L3 NetNS）與 Windows（`x64` / `arm64`）
- **瀏覽器**：`full` 模式自動偵測本機 Chromium / Chrome；`eco` HTTP 情境可直接採用開箱即用的零 Chromium 純 Rust `native_http_eco` 驅動

### 授權條款

本專案採用 **Apache-2.0** 授權條款（詳見 [`LICENSE`](LICENSE)、[`deny.toml`](deny.toml) 與 [ADR-008](docs/03-tech-stack-and-adrs.md)）。透過 `cargo-deny` v2 強制執行寬鬆授權供應鏈治理；外部 `AGPL-3.0-only` 瀏覽器引擎（如 Lightpanda）嚴格以獨立行程 BYOB 模式隔離，絕不靜態連結或打包納入本儲存庫。
