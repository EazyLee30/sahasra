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

本機為 Apple M5（24 GiB），四款工具都用 Chrome 159 開啟同一組本機頁面，實際檢視區為 1280 × 713 CSS 像素。表中時間為 4 組共 12 次實測的中位數。測試時有其他工作在執行，冷啟動耗時受負載影響較大。

| 工具 | MCP 工具數 · token 數 | 冷啟動 (ms) | 暖機後互動 (ms) | 文件快照 (token) | RSS，1 → 5 工作階段 (MiB) |
| --- | ---: | ---: | ---: | ---: | ---: |
| Sahasra Full `1.3.4` | 25 · 3,475 | 1,014.4 | 19.5 | 1,954 | 503.7 → 791.8 |
| Playwright MCP `0.0.87` | 25 · 4,717 | 997.3 | 602.0 | 2,694 | 700.8 → 1,394.1 |
| Chrome DevTools MCP `1.16.0` | 37 · 8,089 | 1,402.8 | 497.6 | 2,318 | 740.2 → 1,148.7 |
| agent-browser `0.45.0` | — (CLI) | 3,021.8 | 70.5 | 2,342 | 994.2 → 4,066.3 |

冷啟動計時到首次取得可讀快照。頁面載入後的任務是在空白篩選欄輸入內容再按一下，確認可見列數從 8 降至 4、計數器從 0 變為 1。Sahasra 使用 1 次批次操作，另兩個 MCP 服務各呼叫 2 次，agent-browser 執行 3 條 CLI 命令。各工具保留預設等待策略。

文件快照保留頁面正文，文字用 `o200k_base` 計數。各工具的快照格式與工作階段隔離方式不同。RSS 為每種規模下的單次程序樹取樣，共用記憶體可能重複計入。 [本機結果與原始資料](benchmarks/results/v1.3.4/README.md) · [重現橫向比較](benchmarks/head-to-head/README.md)

## 文件與參與

- [從原始碼驗證瀏覽器操作](docs/browser-verification.md) · [已安裝版與開發版的九項頁面實測](benchmarks/results/v1.3.4/action-outcomes.md)
- [快速開始與接管示範](docs/07-quickstart-and-demo-playbook.md) · [Sahasra Desk 原始碼](apps/sahasra-desk/) · [封裝指南](packaging/README.md)
- [架構設計](docs/02-architecture-and-domain-design.md) · [路線圖](docs/04-project-plan-and-roadmap.md) · [更新紀錄](CHANGELOG.md)
- [貢獻指南](CONTRIBUTING.md) · [安全政策](SECURITY.md) · [Apache-2.0 授權](LICENSE)
