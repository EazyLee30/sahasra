<p align="center">
  <img src="assets/banner.svg" alt="Sahasra 千手。一心，千手。">
</p>

<h1 align="center">為代理程式打造的 Web 執行環境</h1>

<p align="center">本機優先 · 多引擎 · 支援不同代理程式</p>

<p align="center">
  <a href="#快速開始">快速開始</a> ·
  <a href="https://github.com/EazyLee30/sahasra/releases/latest">下載</a> ·
  <a href="#架構">架構</a> ·
  <a href="#open-core">Open Core</a>
</p>

<p align="center">
  <a href="https://github.com/EazyLee30/sahasra/actions/workflows/ci.yml"><img src="https://github.com/EazyLee30/sahasra/actions/workflows/ci.yml/badge.svg?branch=main" alt="main 分支 CI"></a>
  <a href="https://github.com/EazyLee30/sahasra/releases/latest"><img src="https://img.shields.io/github/v/release/EazyLee30/sahasra?style=flat-square&amp;label=Release" alt="最新版本"></a>
  <a href="LICENSE"><img src="https://img.shields.io/badge/License-Apache--2.0-2d7564?style=flat-square" alt="Apache-2.0 授權"></a>
  <a href="https://m8ven.ai/mcp/eazylee30-sahasra-zvfptu?s=readme"><img src="https://m8ven.ai/badge/mcp/eazylee30-sahasra-zvfptu?v=966583597d501950f3970de3045b25f2" alt="M8ven Score"></a>
  <a href="https://mcprush.com/to/sahasra-thousand-hands-mcp?ref=badge"><img src="https://mcprush.com/badge/sahasra-thousand-hands-mcp/score.svg?theme=light" alt="Sahasra (Thousand Hands) MCP on mcprush"></a>
</p>

<p align="center"><a href="README.md">English</a> · <a href="README.zh-CN.md">简体中文</a> · <strong>繁體中文</strong></p>

Sahasra（千手）為 Claude Code、Codex、OpenClaw 及其他 MCP 或 SDK 用戶端提供本機執行環境。你可以平行執行瀏覽器和指令碼任務、設定工作區政策，並在需要人工操作時接管執行中的 Chromium 工作階段。

## 快速開始

下載適用於平台的壓縮檔，解壓縮後將 `sahasra` 和 `sahasrad` 放在 `PATH` 上的同一目錄。[v1.3.4 版本](https://github.com/EazyLee30/sahasra/releases/tag/v1.3.4)提供 macOS（Apple Silicon / Intel）、Linux（x86-64 / ARM64）和 Windows（x86-64）的 CLI 壓縮檔，以及各平台的 Sahasra Desk 桌面端安裝包。若只下載單一平台壓縮檔，請加上 `--ignore-missing` 進行驗證（Linux：`sha256sum --ignore-missing -c checksums-sha256.txt`；macOS：`shasum -a 256 --ignore-missing -c checksums-sha256.txt`）。

<details>
<summary>從原始碼建置 CLI 和常駐程式</summary>

透過 rustup 安裝 Rust 後，使用儲存庫鎖定的工具鏈建置這兩個執行檔。

```sh
git clone https://github.com/EazyLee30/sahasra.git
cd sahasra
cargo build --release --locked -p sahasra-cli -p sahasrad
export PATH="$(pwd)/target/release:$PATH"
```

桌面應用程式建置、容器部署和系統服務設定見[封裝指南](packaging/README.md)。

</details>

`sahasra start` 預設執行真實的 Chromium CDP 驅動程式（`--driver chromium`）。`full` 模式需要安裝 Chrome 或 Chromium；若找不到瀏覽器執行檔，建立 `full` Hand 會直接失敗並回傳 `BROWSER_NOT_FOUND`（不會靜默回退至模擬模式）。`--driver simulated` 僅在明確指定時供離線測試使用。

```sh
sahasra start
sahasra hand create --name demo --engine full --interaction observe \
  --url https://example.com
```

使用 CLI 顯示的 Hand ID，例如 `h1`。在 Hand 關閉前，可用 `sahasra top` 或 Sahasra Desk 觀察它的執行狀態。

```sh
sahasra snapshot h1
sahasra hand close h1
```

預設情況下，`sahasra snapshot` 僅保留可互動控制項與語意地標（標題、狀態/警示區、表格）並裁剪純 `<p>` 段落內文以節省約 90% Token；若需要將可見段落也納入快照與 Diff 變更偵測，請傳入 `--include-text`（MCP 傳入 `include_text: true`），使用 `--selector "#main"` 將快照限定於指定 CSS 子樹，或傳入 `--include-iframes`（MCP 傳入 `include_iframes: true`）穿透擷取子 `iframe` 元素。

不需 Chromium 進行輕量頁面擷取時，可傳入 `--engine eco`，使用內建的純 Rust HTTP/HTML-to-AXTree 引擎（約 2 MiB，無 JS 虛擬機）或選用的外部 Eco CDP 執行檔（Moli / Obscura / Lightpanda）。所有對外 HTTP 用戶端（`sahasra api`、Eco HTTP、指令碼與 OTA）皆遵循 `HTTP_PROXY`、`HTTPS_PROXY`、`ALL_PROXY`、`NO_PROXY` 以及系統 / `SSL_CERT_FILE` CA 憑證。

要連接代理程式，可參考 [Claude Code 和 Codex 設定範例](examples/mcp/)，將 `sahasra mcp`（完整工具集）、`sahasra mcp --profile core`（精簡 11 工具核心瀏覽器設定）或零相依的 `npx -y sahasra-mcp --profile core` 啟動器（[`packages/sahasra-mcp/`](packages/sahasra-mcp/)，配套官方清單 [`server.json`](server.json)）註冊為 stdio 伺服器。程式整合見 [TypeScript SDK](sdk/typescript/) 和 [Python SDK](sdk/python/)。

```sh
# 精簡 11 工具 MCP 核心設定
sahasra mcp --profile core

# CSS 選擇器限定快照、可見內文與子 iframe 穿透
sahasra snapshot h1 --selector "#main" --include-text --include-iframes

# DevTools 可觀測性檢查與 PDF 匯出（MCP 中可透過 `hand_inspect` 呼叫：console | network | screenshot | pdf）
sahasra hand console h1
sahasra hand network h1
sahasra hand screenshot h1 --out page.png
sahasra hand pdf h1 --out page.pdf --landscape

# 豐富互動動作、檔案上傳與等待：hover | select | scroll | upload | wait-text | wait-url | wait-selector
sahasra act h1 hover @h1:e2
sahasra act h1 select @h1:e3 pro
sahasra act h1 scroll
sahasra act h1 upload @h1:e4 ./invoice.pdf
sahasra act h1 wait-text "Saved"
sahasra act h1 wait-url "/dashboard"
sahasra act h1 wait-selector "#main"
```

## 能做什麼

| 功能 | Sahasra 提供的能力 |
| --- | --- |
| 瀏覽器自動化 | Full 模式預設使用真實 Chromium（`--driver chromium`，缺少瀏覽器時回傳 `BROWSER_NOT_FOUND` 故障關閉），支援互動網頁和人工接管。`eco` 模式使用內建純 Rust HTTP/HTML-to-AXTree 引擎（約 2 MiB，無 JS 虛擬機）或選用的外部 Eco CDP 執行檔（Moli / Obscura / Lightpanda）。用 `sahasra engines` 檢視可用引擎。 |
| 無瀏覽器的工作流程 | 用 TOML 編排多步驟 HTTP 請求，在步驟間傳遞 Cookie 和擷取結果，或在 Enclave 中執行外部指令碼。CDP 錄製器可將瀏覽器操作轉成可重用的流程。[指令碼指南](docs/11-script-engine-and-hot-upgrade.md) |
| 平行與混合工作流程 | 用 Swarm 控制同時執行的任務數，或在有檢查點和核准關卡的 DAG 中串接瀏覽器和 CLI 步驟。[工作流程範例](examples/) |
| API、MCP 和桌面 Hand | 在 Enclave 政策下呼叫 API 和外部 MCP 工具；對外 HTTP 用戶端（`sahasra api`、Eco HTTP、指令碼、OTA）皆遵循 `HTTP_PROXY`、`HTTPS_PROXY`、`ALL_PROXY` 與 `NO_PROXY`。原生桌面輸入支援 macOS，需明確啟用。 |
| 人工控制與本機政策 | 在 Sahasra Desk（內建 Live DevTools 即時主控台、網路、截圖與 PDF 匯出面板）或終端機觀察 Hand，接管支援的 Chromium 工作階段時可保留原程序。Enclave 管理工作區設定、網路規則和權限。記憶體管理與雜湊鏈稽核協助管理本機任務。 |

## 架構

`sahasrad` 是使用 Rust 編寫的執行環境與控制平面。**Hand** 是執行任務的單元，**Enclave** 為其定義工作區設定、權限和網路政策。常駐程式預設使用僅擁有者可存取的 Unix Socket。系統層級隔離取決於主機能力與設定。

```mermaid
flowchart LR
    Clients["代理程式 · CLI · SDK · Desk"] --> Runtime["sahasrad"]
    Runtime --> Enclave["Enclave 政策"]
    Enclave --> Hands["Hand 執行單元"]
```

引擎模式、工作階段切換和網路隔離層級見[架構與領域設計](docs/02-architecture-and-domain-design.md)。

## Open Core

| 儲存庫 | 提供的能力 |
| --- | --- |
| **`sahasra`** · 公開 · Apache-2.0 | 可獨立執行的社群版，包含執行環境、Sahasra Desk、CLI、MCP 伺服器、SDK，以及本機編排、政策和稽核。 |
| **`sahasra-ee`** · 私有 · 專有授權 | 商業擴充包含離線授權簽發、OIDC 到 RBAC 的對應、組織政策與 SIEM 稽核輸出，以及具備區域與預算控制的混合雲溢出排程。 |

商業擴充固定依賴公開核心的一個提交版本。社群版可獨立執行，透過可設定的同時執行上限和記憶體預算管理本機任務。[Open Core 設計](docs/06-commercialization-and-entitlements.md)

公開主儲存庫使用 GitHub 託管的 Linux 和 macOS Runner，驗證 Rust 工作區、Sahasra Desk、SDK、封裝與相依套件稽核。公開後首輪矩陣的 6 個工作全部通過。[CI 執行紀錄](https://github.com/EazyLee30/sahasra/actions/runs/47479224306)

## 實測基準

### 橫向對比基準摘要（Head-to-Head）

在 **Apple M5**（10 邏輯核心、24 GiB 記憶體）、`darwin arm64`（`27.0.0`）、`Google Chrome 158.0.8127.108`、`1280×720` 視埠下，於本機確定性離線 `127.0.0.1` 測試伺服器以本機直接執行檔實測（零 `npx` 啟動開銷；1 輪預熱 + 3 輪實測；`sahasra 1.3.2` @ `f71e1ab503f1`，`2026-12-07T14:52:05.070Z`）。對比版本：Playwright MCP `0.0.86`、Chrome DevTools MCP `1.15.0`、Vercel `agent-browser 0.45.0`、`cua-driver 0.70.0`。完整數據與重現步驟見 [Wave K 橫向對比報告](benchmarks/results/wave-k/head-to-head.md) 與 [測試方法說明](benchmarks/head-to-head/README.md)。

| 評測維度 | Sahasra `1.3.2` | Playwright MCP（`0.0.86`） | Chrome DevTools MCP（`1.15.0`） | Vercel `agent-browser`（`0.45.0`） | CUA / 視覺（`cua-driver 0.70.0`） |
| --- | --- | --- | --- | --- | --- |
| **B1 · MCP Schema 上下文稅**（`tools/list`） | `--profile core`：`10` 工具 · `4,545 B` · `1,677` tok（`5.0 ms`）<br>預設完整：`24` 工具 · `12,897 B` · `4,802` tok（`4.9 ms`） | `25` 工具 · `21,199 B` · `7,059` tok（`150.6 ms`） | `33` 工具 · `33,210 B` · `10,985` tok（`121.4 ms`） | `0` 工具 · `0 B` · `0` tok（CLI 優先） | `63` 工具 · `205,858 B` · `69,619` tok（`27.4 ms`） |
| **B2 · 冷啟動首幀快照 P50**（`/docs`） | `eco`：`1.4 ms`<br>`full` 溫常駐程式：`385.0 ms`<br>`full` 冷常駐程式 + MCP：`439.9 ms` | `477.2 ms` | `647.9 ms` | `3473.8 ms` | `648.9 ms`（僅 PNG 截圖） |
| **B3 · 快照與動作後 Diff Token**（`/docs` · 動作後 `/spa`） | 精簡文字：`414` · `255` tok<br>`include_text=true`：`2,452` · `345` tok<br>MCP 連線 JSON：`505` · `421` tok<br>`eco`：`428` tok（`/docs`） | `3,203` · `1,283` tok | `2,789` · `909` tok | `-c --delta`：`2,826` · `1,193` tok<br>`-i -c`：`895` tok（`/docs`） | `1,229` tok/幀（`/docs` PNG `205,236 B`） |
| **B4 · 多步驟 `/spa` 互動 P50**（`fill` → `click` → `Live events: 1`） | `6.3 ms`（1-RTT `hand_batch`）<br>`6.0 ms`（2-RTT）· `7.0 ms`（3-RTT） | `556.8 ms`（2-RTT） | `491.9 ms`（2-RTT） | `32.2 ms`（3-RTT CLI） | N/A |
| **B5 · 1 vs 5 並行工作階段 RSS + 休眠回收** | `full`：`535.9 MiB` → `1052.0 MiB` → `27.5 MiB`（回收 `97.4%`）<br>`eco`：`19.3 MiB` → `20.7 MiB` | `836.6 MiB` → `1841.4 MiB`（無休眠） | `886.3 MiB` → `1421.1 MiB`（無休眠） | `1214.8 MiB` → `5461.6 MiB`（無休眠） | N/A（單一前景桌面） |

> **能力邊界說明**：不同工具各有擅長領域——**Playwright MCP** 最適合 Firefox / WebKit 跨瀏覽器測試；**Chrome DevTools MCP** 擅長深度效能/LCP 追蹤、Lighthouse 稽核與堆積快照分析；**`agent-browser`** 透過純 CLI 流程實現零常駐 MCP Schema 開銷；**CUA（`cua-driver`）** 則擅長操作非瀏覽器原生作業系統桌面應用程式。

先前 `v1.3.0` 在 Apple Silicon 主機上實測（10 核心、24 GiB 記憶體，提交版本 `ada256ccadeb`），**7 項通過，1 項警告**，詳見 [v1.3.0 實測報告](benchmarks/results/v1.3.0-loop2/bg01-08.md)。重現方法見[基準測試套件](benchmarks/)。

## 文件與參與

- [快速開始與接管示範](docs/07-quickstart-and-demo-playbook.md) · [Sahasra Desk 原始碼](apps/sahasra-desk/) · [封裝指南](packaging/README.md)
- [架構設計](docs/02-architecture-and-domain-design.md) · [路線圖](docs/04-project-plan-and-roadmap.md) · [更新紀錄](CHANGELOG.md)
- [貢獻指南](CONTRIBUTING.md) · [安全政策](SECURITY.md) · [Apache-2.0 授權](LICENSE)
