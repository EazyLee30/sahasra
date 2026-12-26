# Changelog

All notable changes to **Sahasra** are documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.1.0/), and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

---

## [1.4.0] - 2026-12-27

### Added
- Guard a browser write with the expected snapshot revision, URL and tab. Record an operation ID and look up its receipt after a timeout, disconnect or restart. A failed batch reports which earlier steps ran.
- Run independent Hands concurrently over one MCP connection. Requests for the same Hand stay ordered. Set `SAHASRA_MCP_MAX_IN_FLIGHT` from 1 to 32 (default 8) and use a queue deadline to discard work that is no longer useful.
- Inspect tabs and dialogs, read bounded network response previews and save authorized attachments through the CLI. Native HTTP Eco supports static form edits and explicit file selection.
- Use guarded execution and receipt lookup from the CLI, TypeScript and Python. Desk shares preview streams and maps takeover input to the browser viewport when the preview is scaled.

### Fixed
- Fill replaces existing text. Clear, selection, pointer modifiers, right-click, hidden file inputs and controlled inputs now have browser regressions that check page effects.
- Snapshots retain control states and repeated table cells. Stale targets, disabled controls and occluded elements produce errors before dispatch.
- Session restore preserves driver selection and checks memory limits when multiple Hands resume together.

### Upgrade
- Install matching `sahasra` and `sahasrad` binaries. Restart any running daemon before using the new execution API. Existing clients using concurrent MCP calls should correlate replies by JSON-RPC ID.
- See [browser execution and recovery](docs/browser-execution.md) and [local verification](CONTRIBUTING.md#4-mandatory-local-verification-gates).

---

## [1.3.4] - 2026-12-11

### Security
- **Daemon RBAC, Enclave Isolation & Persisted Audit Chain (#41 / #52)**:
  - Closed `?enclave=` query-parameter spoofing across `/v1/hands/{id}*`, `/v1/enclaves/{name}*`, and POST payload routes; matched exact static `/v1/hands/{api|mcp|desktop|script}` sub-routes and rejected reserved or path-unsafe hand/enclave names.
  - Prevented enclave-scoped `Admin` privilege escalation when minting or revoking RBAC tokens, enforced cross-enclave authorization on `source_hand_id` (blocking `HttpOnly` cookie theft in `/v1/hands/script/run`), `/v1/schedules`, `/v1/multicursor/groups`, `/v1/dags/runs`, and `/v1/swarms`, and filtered unscoped list/audit endpoints strictly to the caller's allowed enclaves.
  - Propagated per-request `CallerSource` (`HumanLocal` / `ExternalApi` / `McpAgent`) so `human_only` and `supervised` (`pause_on_urls` / `pause_on_actions`) enclave policies trigger properly, required `ManageHands` for `?clear=true` on console/network buffers, aligned `/v1/rbac/status` with enforcement mode, attributed audit records to authenticated RBAC principals, and persisted audit hash-chain columns (`sequence`, `prev_hash`, `entry_hash`) in SQLite so tampering sets `chain_valid: false`.
- **Eco Engine SSRF Protection (#42 / #51)**: Enforced `NetPolicyGuard` (`allow_domains` / `deny_domains`) inside `NativeHttpEcoDriver::fetch_http` across initial URLs, 301/302 redirect hops, link clicks, and form submissions.
- **MCP `--enclave-allow` & `--read-only` Hardening (#43 / #48)**: Enforced `--enclave-allow` on `sahasra_schedule_watch`, `sahasra_api_invoke`, `dag_approve`, and `swarm_status` (failing closed when run enclaves are missing/disallowed), filtered mutating tools out of `tools/list` under `--read-only`, and trimmed whitespace around comma-separated `--enclave-allow` entries.

### Added
- **Official MCP Registry & Zero-Dependency `sahasra-mcp` Launcher (`server.json`, `packages/sahasra-mcp/`)**: Published official `io.github.EazyLee30/sahasra` MCP Registry manifest and `npx -y sahasra-mcp` stdio launcher with fail-closed SHA-256 release binary verification and `.sha256` sidecar self-healing on corrupt caches (#44 / #47).
- **WebP Screenshots & Python SDK `hand_inspect` Parity (#41 / #42 / #45)**: Added end-to-end `"webp"` (`image/webp`) screenshot support in `sahasra-proto` and `sahasrad`, and added Wave L/M `hand_inspect` (console/network/screenshot/pdf) plus `swarm_status(include_results=False)` support to `sdk/python/sahasra_sdk/tools.py`.
- **Sahasra Desk Tauri Wave M IPC Commands (#46 / #50)**: Implemented and registered `get_hand_console_logs`, `get_hand_network_logs`, `capture_hand_screenshot`, and `capture_hand_pdf` in `apps/sahasra-desk/src-tauri`, and preserved `health.driver` in `DaemonHealthDto`.

### Fixed
- **Chrome CDP Typing, Cross-Origin Iframes, Scoped Snapshots & DevTools (#42 / #51)**: Fixed ASCII punctuation corruption (e.g. `.` triggering `VK_DELETE`) and dropped `\n` in `act type`, resolved cross-origin and sandboxed iframe pointer coordinates via CDP `Page.getFrameTree` + `DOM.getFrameOwner` + `DOM.getBoxModel`, included HTTP 4xx/5xx in `hand network --failed-only`, preserved active page handles and `--diff` baselines on `--selector`/`--max-nodes` snapshots, restored real JS exception messages in `evaluate_js` (fixing `wait-selector` invalid-CSS fast-fail), and fixed negative-offset offscreen `--selector` screenshot clipping.
- **Eco Engine `gzip`, Non-UTF-8 Charsets, `upload`, & Wave L/M Parity (#42 / #51)**: Added bounded `gzip`/`deflate` decompression and `Content-Type`/`<meta charset>` decoding, validated `<input type="file">` and regular file paths on `upload`, recorded HTTP requests in `/network`, added `>` CSS child selector support, and wired `srcdoc` text/form handling.
- **Daemon Lifecycle, Scheduler Race & Query/WS Filters (#41 / #52)**: Fixed `hand close <NAME>` and canonical `hand_id` handling in `hibernate`/`resume`/`takeover`, raised `act wait` cap to 30s with explicit validation, added in-flight cancellation on `hand close`, eliminated scheduler `schedules_state.json.tmp` save races, honored `HandListFilter.include_hibernated`, `AuditQuery` filters, and `/v1/events` WebSocket `subscribe` filters, and recorded `ActKind::Navigate` in simulated script recordings.
- **CLI & MCP Protocol Compliance (#43 / #48 & #44 / #47)**: Fixed JSON-RPC 2.0 handling of `"id": null`, `-32600`/`-32602`, and strict tool parameter typing, resolved relative `act upload` paths against the CLI's CWD, unified `hand_id` validation across `DaemonClient`, formatted `--json` clap errors as JSON envelopes, completed missing MCP `inputSchema` parameters within compact byte budgets, and fixed `sahasra-mcp` argument splitting and `-h`/`-V` flag interception.
- **TypeScript/Python SDKs & Sahasra Desk Live Parity (#45 / #49 & #46 / #50)**: Fixed TS SDK wire DTOs (`startDagRun` flat `DagNodeSpec`, `DagRunSummary`, `navigate`/`takeover`/`resume`, Multi-Cursor `vars`/`deliveries`, flat `EnclaveProxyStatus`, `ProtocolPipelineStep` `name`/`extract_header`, `HibernateHandResponse`/`ShutdownDaemonResponse`), stopped Sahasra Desk from silently swallowing live HTTP/Tauri errors into fake demo payloads, fixed RBAC 403/0-hands/Wake handling, and aligned `live-http` state, proxy, DAG, and migration normalizers.

---

## [1.3.3] - 2026-12-08

### Added
- **Unified DevTools Observability & Multimodal Inspection (`hand_inspect`, `/console`, `/network`, `/screenshot`, `/pdf`)**: Added passive 256-entry CDP `console`/`exception` and `network` ring buffers (zero hot-path latency overhead), on-demand PNG/JPEG screenshots (viewport, full-page, and CSS selector clip), and `Page.printToPDF` PDF export across `sahasra-proto`, `sahasrad` (`GET /v1/hands/{id}/console`, `GET /v1/hands/{id}/network`, `POST /v1/hands/{id}/screenshot`, `POST /v1/hands/{id}/pdf` with `ReadHands` RBAC + audit), CLI (`sahasra hand console|network|screenshot|pdf`), TypeScript/Python SDKs, and the single strictly read-only multimodal MCP tool `hand_inspect` (returning native MCP `image` blocks for screenshots).
- **7 Rich Action Primitives (`hover`, `select`, `scroll`, `wait_for_text`, `wait_for_url`, `wait_for_selector`, `upload`)**: Extended `ActKind`, CLI `sahasra hand act`, MCP `hand_act`/`hand_batch`, DAG token expansion, and TS/Python SDKs with native DOM hover, `<select>` selection, viewport/element scroll, deterministic text/URL/selector waits (clamped to 30s), and `DOM.setFileInputFiles` file uploads.
- **Multi-Iframe Piercing & Scoped Snapshots (`--include-iframes`, `--selector`)**: Added opt-in multi-frame AXTree traversal (`Page.getFrameTree` + concurrent child-frame `Accessibility.getFullAXTree`, capped at 16 frames, with accurate nested/bordered iframe viewport coordinate resolution and `<iframe srcdoc>` support in Native Eco) plus CSS selector subtree scoping (`SnapshotRequest.selector`).
- **Unambiguous Stale-Ref Self-Healing & Off-Screen Click Auto-Scroll**: Automatically recovers detached handles after SPA re-renders when a single unambiguous `(role, name)` match exists in the live AXTree (failing closed with `STALE_ELEMENT_REF` when 0 or >1 matches exist), checks `this.isConnected` before `DOM.setFileInputFiles`, and scrolls off-screen targets into view before clicking.
- **Lean MCP `--profile core` Mode**: Added `sahasra mcp --profile <full|core>` (`core` exposes 11 essential browser-Hand tools including `hand_inspect` in 5,645 bytes while keeping all 25 `full` tools in 13,997 bytes with 4 explicit boolean `ToolAnnotations` hints on every tool).
- **Sahasra Desk Live DevTools & Export Panel**: Added collapsible `DevToolsInspectorPanel` inside `TakeoverModal` with live Console/Network filtering and one-click PNG/PDF downloads (supporting live HTTP/Tauri daemons and simulated mode).
- **Reproducible Head-to-Head Benchmark Suite (`benchmarks/head-to-head/`)**: Added zero-dependency live comparison harness and Apple M5 reference reports (`v1.3.2` baseline + Wave K post-optimization) comparing Sahasra against Playwright MCP, Chrome DevTools MCP, Vercel `agent-browser`, and CUA/Vision screenshots across B1–B5.

### Changed & Performance
- **MCP Wire & Schema Compression (-40% Schema, -75% Snapshot Payload)**: Tightened all MCP tool descriptions, switched `tool_ok_result` to compact JSON, defaulted `hand_snapshot` to `include_nodes=false` (omitting redundant `nodes[]`), and propagated `include_text` into `hand_navigate(return_snapshot=true)` / `hand_act(return_diff=true)` / `hand_batch(return_diff=true)` for 1-RTT verified text diffs.
- **Parallel CDP & Pipelined Actions (3× Faster Interactions)**: Parallelized 5-domain `enable_core_domains()` (5→1 RTT), coalesced `url+title` with concurrent `Accessibility.getFullAXTree` (3→1 RTT), enabled `TCP_NODELAY` + coalesced WebSocket flushes + FIFO-pipelined input batches (slashing 1-RTT `/spa` fill+click+diff from 17.7 ms to 6.3–6.4 ms P50).
- **Lean Chromium Pooling & Faster Cold Boot (-37% 5-Hand RSS, -28% Cold Start)**: Disabled Chrome 158's hidden per-context `WebUIOmniboxPopup` / `PreloadTopChromeWebUI` / `BackForwardCache` / `SpareRendererForSitePerProcess` overhead, moved default `about:blank` cleanup off the critical path, tightened 8 ms CDP/page-ready polling, reused post-load metadata, and eliminated synchronous `ps`/`footprint` stalls on `hand_create` (dropping 5 concurrent Full Hands from 1,674.5 MiB / 16 procs to 1,052.0 MiB / 10 procs with 97.4% hibernation reclaim to 27.5 MiB).

---

## [1.3.2] - 2026-12-07

### Added
- **MCP Tool Annotations & `2025-03-26` Negotiation**: Declared explicit `annotations` (`readOnlyHint`, `destructiveHint`, `idempotentHint`, `openWorldHint`) on all 24 `sahasra mcp` tools aligned with `McpConfig::is_read_only_tool`, added `2025-03-26` protocol version negotiation alongside the `2024-11-05` default, and added the verified M8ven badge to the trilingual READMEs.
- **Opt-In Snapshot Text Capture (`--include-text` / `SnapshotRequest.include_text`)**: Kept default compact AXTree pruning (~90% token reduction) while adding `--include-text` on `sahasra snapshot` and `include_text` on MCP `hand_snapshot` / SDKs to include visible `<p>` / `blockquote` / non-redundant `StaticText` nodes and track text mutations in diffs.

### Fixed
- **CLI `hibernate`, `resume`, and `takeover` Wire Decoding**: Added rich-plus-summary wire compatibility decoders (`HibernateHandResponse`, `ResumeHandResponse`, `TakeoverHandResponse`) and formatters in `sahasra-cli`, eliminating false `error[INTERNAL]: unexpected daemon response` (exit code 1) failures on successful state transitions.
- **Env-Proxy TLS Roots, `https://` Proxy Scheme, Error Diagnostics & Audit Routing**: Merged OS CA bundles and `SSL_CERT_FILE` / `SSL_CERT_DIR` / `CURL_CA_BUNDLE` / `REQUESTS_CA_BUNDLE` / `NODE_EXTRA_CA_CERTS` with `webpki-roots` in `sahasra-net`, added TLS-to-proxy (`https://`) support, exposed full error cause chains via `format_error_chain`, and logged `routing=env_proxy` in navigation audit records when an environment proxy applies.
- **Unique Active Hand Names**: Enforced unique `name` among active (non-closed) Hands across both `LiveChromiumBackend` and `LocalDaemonBackend` (reusable after `hand close`), preventing name ambiguity.
- **Unambiguous Snapshot Header (`snapshot=full|diff`)**: Renamed the CLI snapshot header attribute from `mode=` to `snapshot=` so Eco Hands no longer display a misleading `mode=full`.
- **Normalized Release Tarball Ownership & Single-Archive Checksum Guidance**: Normalized `.tar.gz` entries to `0:0` (`root:root`) across `release.yml`, `build-linux-docker.sh`, and `local-release.sh` (plus `--no-same-owner` in `install.sh`), and documented `--ignore-missing` checksum verification in the trilingual READMEs.

---

## [1.3.1] - 2026-12-05

### Fixed
- **Fail-Closed Real Chromium Default (`--driver chromium`)**: Changed `sahasrad` to default to the real Chromium CDP driver (`--driver chromium`) rather than silent simulation; when Chrome/Chromium is missing, `full` Hand creation fails closed with `BROWSER_NOT_FOUND` (and emits a Linux `SAHASRA_CHROMIUM_NO_SANDBOX=1` hint on early container sandbox exits). `--driver simulated` is strictly opt-in for offline testing only.
- **`act eval` Return Values (`ActResponse.eval_results`)**: Populated ordered JavaScript evaluation return values across `ChromiumCdpDriver`, `EcoCdpDriver`, `MockBrowserDriver`, `NativeHttpEcoDriver` (with explicit `PROTOCOL_ERROR` guidance for unsupported JS expressions in zero-JS Eco mode), `sahasrad`, `sahasra act eval`, TypeScript/Python SDKs, and Sahasra Desk.
- **`sahasra stop` Graceful Teardown Alignment**: Aligned `sahasra stop` with `POST /v1/shutdown` and waited for daemon socket teardown.
- **`sahasrad` Resource Budget Flags**: Added validated `--ram-budget` and `--max-hands` flags to `sahasrad`, matching `sahasra start`.
- **CLI & MCP `--engine eco` Unblocked**: Removed stale MVP engine guards to enable `sahasra hand create --engine eco`, `sahasra swarm` manifests with `engine_mode = "eco"`, and MCP `hand_create` (`engine: "eco"`).
- **Environment Proxy Support (`sahasra-net::env_proxy`)**: Honored `HTTP_PROXY`, `HTTPS_PROXY`, `ALL_PROXY`, and `NO_PROXY` (HTTP forward, HTTPS `CONNECT`, SOCKS5/5h, and Basic auth) across `sahasra api`, `NativeHttpEcoDriver`, `ScriptManager`, `ScheduleManager`, and `OtaManager`.

### Added & Changed
- **Explicit Driver Flag & Telemetry (`sahasra start --driver`, `HealthResponse.driver`)**: Added `--driver <chromium|simulated>` (`SAHASRA_DRIVER`) to `sahasra start`, added optional `driver` on `HealthResponse`, flagged `simulated (NO REAL BROWSER — testing only)` in `sahasra status` and `[SIMULATED]` in `sahasra top`, and synced across SDKs and Sahasra Desk.
- **Global RBAC, Vault Schema V2 & Live Commercial License Verification**: Enforced global Axum HTTP/WS RBAC middleware (`require_rbac`, `sahasra --token`, `sahasra rbac revoke`), SQLite Vault Schema V2 (`rbac_tokens`, `fleet_nodes`), fail-closed `allow_live_desktop_mutations = false`, live `MultiCursor` execution, and live `CommercialDrawer` license verify/activate in Sahasra Desk.
- **Pure-Rust OTA Archive Extraction & Dual-Binary Swap**: Implemented pure-Rust `.tar.gz`/`.zip` OTA extraction after SHA-256/Ed25519 verification, Windows-safe dual-binary (`sahasrad` + `sahasra`) atomic swap/rollback, and delayed restart handoff.
- **External Eco CDP Engines & CoW/L3 Enclaves**: Wired external Eco CDP engines (Obscura, Moli, Lightpanda) into `LiveChromiumBackend`, added APFS/reflink CoW Enclave cloning (`sahasra enclave clone`), and added fail-closed L3 Linux/container `sahasra enclave exec` wrappers with `--dry-run`.
- **Public Open-Core Cloud CI/Release & Refreshed App Icon**: Switched to Public Cloud GitHub Actions CI (Linux + macOS + `cargo-deny`) and multi-platform Cloud Release matrix (Linux x86-64/ARM64, macOS Intel/Apple Silicon, Windows x86-64 + Sahasra Desk bundles + CycloneDX SBOM), streamlined English/Chinese documentation, and refreshed the Sahasra Desk risograph lotus icon across desktop bundles and UI.

---

## [1.3.0] - 2026-12-03

### Added
- **Zero-Browser Script Recorder (`/v1/hands/{id}/record/{start,status,stop}`)**:
  - Added real CDP `Network` capture and intelligent `ProtocolPipeline` synthesizer (`crates/sahasrad/src/recorder.rs`) turning live browser workflows into reusable zero-browser TOML pipelines in seconds: strips static assets & hop-by-hop headers, auto-wires cross-step dynamic JSON variables (`{{step1_token}}`), auto-detects payment/order handoff fields (`handoff_checkout_var`, `handoff_order_id_var`), exports live CDP session cookies into the Enclave Vault Cookie Bridge (`save_enclave_cookies`), and optionally saves directly into `ScriptManager`.
  - Added CLI commands `sahasra script record <start|status|stop>` (with `--out <file.toml>`, `--save-script`, `--no-save-cookies`), **24th MCP tool** (`sahasra_script_record`), Control Deck **"Record from Browser Hand"** UI in `ScriptStudioDrawer.tsx` + 3 path-validated Tauri v2 IPC commands, and full TypeScript (`@sahasra/sdk`) & Python (`sahasra_sdk` + `record_script_tool`) parity.
- **Native macOS CoreGraphics & Accessibility `DesktopHand` Driver (`crates/sahasra-runtime/src/desktop_hand.rs`)**:
  - Replaced the macOS live-mutation guard stub with native CoreGraphics (`CGEventCreateMouseEvent`, `CGEventCreateKeyboardEvent`, `CGEventKeyboardSetUnicodeString`, `CGEventSetFlags`, `CGEventPost`) + `ApplicationServices::AXIsProcessTrusted()` TCC preflight + safe argv JXA window activation for `focus_window`, `click`, `type_text`, and `press_key` (strictly fail-closed by default unless `allow_live_os_mutations == true`).
- **Official Embedded Ed25519 OTA Verification Key & Multi-Platform Zero-Cost CD**:
  - Embedded `OFFICIAL_OTA_PUBLIC_KEY_B64` in `crates/sahasrad/src/ota.rs` so signed official GitHub Releases verify cryptographically out of the box (overridable via `SAHASRA_OTA_PUBLIC_KEY_B64`).
  - Added repeatable `--extra-artifact <triple>:<tarball>` multi-platform manifest merging in `scripts/local-release.sh` and zero-cost local Docker Linux release builder `scripts/build-linux-docker.sh` (`linux-x86_64` & `linux-aarch64`).
  - Upgraded `.github/workflows/ci.yml` to run full verification on `[self-hosted, macOS, ARM64]` at `$0` GitHub Actions billing cost while preserving opt-in `workflow_dispatch` cloud runners.

### Fixed
- **Canonical Ed25519 OTA Signing Alignment (`scripts/local-release.sh`)**: Fixed `local-release.sh --sign-key-file` to sign the exact canonical UTF-8 payload `sahasra-ota-v1:{version}:{sha256_hex}` verified by `crates/sahasrad/src/ota.rs` (replacing raw tarball byte signing).

---

## [1.2.0] - 2026-12-03

### Added
- **Zero-Browser First Scriptable Engine (`ScriptHand` + Multi-Step `ProtocolPipeline`, `/v1/scripts*` & `/v1/hands/script/run`)**:
  - Added `ScriptManager` (`crates/sahasrad/src/scripts.rs`) supporting **pure-Rust zero-browser multi-step `ProtocolPipeline`** execution (0 Chromium processes, automatic cross-step `Set-Cookie` chaining, JSONPath / Header / Cookie extraction, pure-Rust RFC 2104 `{{hmac_sha256:ENV:payload}}`, `{{sha256:...}}`, `{{base64:...}}`, `{{unix_ms}}`, `{{unix_s}}`, `{{uuid}}`, `{{env:...}}` with automatic secret redaction, Enclave `NetPolicyGuard`, and fail-closed CAPTCHA/403/429 halt into `halt_verification`).
  - Added **Enclave-Governed External `ScriptHand`** (`python` / `bun` / `node` / `shell`) with `0o600` ephemeral Vault Session Cookie Bridge (`SAHASRA_SESSION_COOKIES_FILE`), Enclave proxy environment injection, bounded stdout/stderr, structured JSON handoff (`handoff_payment` / `halt_verification` / `done` / `retry`), and **on-demand Full Chromium materialization ONLY when human payment or verification handoff is required**.
  - Shipped 3 built-in hot-reloadable templates (`builtin-order-pipeline`, `builtin-restock-probe`, `builtin-webhook-monitor`) plus 3 runnable zero-browser example scripts in `examples/scripts/` (`multi-step-order-pipeline.toml` measured **1 ms** 3-step live latency, `restock-watcher.py`, `price-drop-alert.ts`).
  - Added 4th scheduler profile `ExecutionProfile::ScriptPipeline` (`script_pipeline`) in `ScheduleManager`.
- **True Startup Hot-Upgrade Checkpoint Recovery, Background Auto-OTA Policy & WS Heartbeats**:
  - Added idempotent startup recovery (`OtaManager::recover_from_hot_upgrade_checkpoint`) restoring active Hands from `hot_upgrade_checkpoint.json` on daemon boot and surfacing `last_recovery` on `GET /v1/system/update/status` (verified live across 2-process daemon restart).
  - Added persisted background Auto-OTA policy (`GET/POST /v1/system/update/policy`) with background silent staging, `require_ed25519_signature` enforcement, and `auto_apply_when_idle` deferral while human takeover/payment sessions are active.
  - Extended `POST /v1/system/reload` to hot-reload both `sahasrad.toml`/enclaves AND `<scripts_dir>` user scripts with zero downtime (`scripts_loaded`), and added 20-second WebSocket `Ping` heartbeats in `crates/sahasrad/src/ws.rs`.
- **CLI, Upgraded `sahasra top`, 23-Tool MCP Bridge, Control Deck Script Studio & SDK Parity**:
  - Added `sahasra script <list|get|save|delete|run>`, `sahasra watch --profile script`, `sahasra update policy`, upgraded `sahasra top` bottom status bar (active schedules, loaded scripts, OTA state), and expanded MCP stdio bridge to **23 tools** (`sahasra_script_run`, `sahasra_script_manage`).
  - Added `ScriptStudioDrawer.tsx` (zero-browser script runner, hot-reload editor, per-step ms telemetry, 1-click Takeover & Pay), `script_pipeline` schedule profile, Auto-OTA Policy toggles, `last_recovery` banner, and 7 new Tauri v2 IPC commands in `apps/sahasra-desk`.
  - Added full TS (`@sahasra/sdk`) & Python (`sahasra_sdk` + `run_script_tool`) parity, live `BG-08` multi-step zero-browser `ProtocolPipeline` benchmark telemetry (`benchmarks/results/v1.2.0/bg01-08.md`), and architecture guide [`docs/11-script-engine-and-hot-upgrade.md`](docs/11-script-engine-and-hot-upgrade.md).

### Fixed
- **Focus Takeover Screencast FPS & CDP Input Contention (`crates/sahasrad/src/v02_controls.rs` & `live_backend.rs`)**: Fixed `fps_to_every_nth_frame(24)` rounding up via `div_ceil` to stride `2` (silently throttling 24 FPS Focus Takeover to 15 FPS) and eliminated synchronous back-to-back 50 ms `Page.captureScreenshot` polling on idle pages in `run_live_screencast_forwarder` (retaining live `Page.screencastFrame` push + 250 ms idle real-frame refreshes). Improved live `BG-05` from `19.69 fps` / `11.59 ms` input RTT to **`41.57 fps` (PASS)** and **`0.80 ms` input RTT (`-93.1%`)**.
- **Benchmark Resource Leak (`benchmarks/gates/bg08.ts`)**: Fixed `BG-08` live cleanup to delete Hands spawned by temporary benchmark schedules (eliminating 7 leaked Takeover Hands after benchmark completion).
- **Pipeline TOML Compatibility (`crates/sahasrad/src/scripts.rs` & `examples/scripts/multi-step-order-pipeline.toml`)**: Aligned example TOML fields with canonical `ProtocolPipelineSpec` and added backward-compatible `serde(alias)` entries (`extract`, `checkout_url_var`, `order_id_var`, `expected_status_min/max`).

---

## [1.1.0] - 2026-12-03

### Added
- **Hybrid Protocol-Accelerated Turbo Scheduler (`StandardBrowser` / `TurboBrowser` / `HybridProtocol`)**:
  - Added HTTP server-clock calibration (`Date` header + half-RTT offset compensation), persistent TLS 1.3 / HTTP/2 keep-alive connection pooling enforcing Enclave `NetPolicyGuard`, `ETag`/`If-None-Match` structured polling (`protocol_probe`), single-digit millisecond native Rust protocol dispatch (`protocol_action`), instant `Set-Cookie` + `checkout_url` transfer into pre-warmed Full Chromium (`waiting_human_payment` via zero-restart `Takeover`), `TurboBrowser` pre-resolved CDP handle dispatch, and atomic disk persistence/rehydration (`schedules_state.json`).
  - Strict compliance guardrails enforced fail-closed: HTTP `403`/`429` challenge headers or CAPTCHA keywords immediately halt into `waiting_human_verification`, HTTP `429`/`503` `Retry-After` headers are honored automatically, and checkout always pauses for explicit human payment.
  - Added benchmark gate **`BG-08`** (`benchmarks/gates/bg08.ts`, live results in `benchmarks/results/v1.1.0/bg01-08.md`): live `sahasrad` `HybridProtocol` P95 dispatch latency **< 1 ms** (`0 ms` rounded, target `<= 25 ms`), **4,980x** faster than `TurboBrowser` (`249 ms`), **100%** `waiting_human_payment` handoff.
- **Zero-Disruption OTA Auto-Update & Live Config Hot-Reload (`/v1/system/*`)**:
  - Added `OtaManager` (`crates/sahasrad/src/ota.rs`) serving `GET /v1/system/update/status`, `POST /v1/system/update/{check,stage,apply,rollback}`, and `POST /v1/system/reload`.
  - Enforces fail-closed SHA-256 + Ed25519 signature verification (`sahasra-ota-v1:{version}:{sha256}`), background artifact staging, active-session busy deferral (`pending_idle_swap` whenever any Hand is in `Takeover` or Schedule is in `waiting_human_payment`/`waiting_human_verification`/`executing`), atomic hot-upgrade checkpointing + `.prev` binary rollback, same-origin HTTPS bearer auth (`SAHASRA_OTA_AUTH_TOKEN`/`GITHUB_TOKEN`, stripped on cross-origin redirects), and zero-downtime `sahasrad.toml`/enclave hot-reloading preserving all active Hands.
- **Native Pure-Rust HTTPS/TLS 1.3 + HTTP/2 (`hyper-rustls` + `rustls` + `webpki-roots`)**:
  - Enabled native TLS 1.2/1.3 & HTTP/2 (zero OpenSSL C dependency) across `NativeHttpEcoDriver` (cutting real-world HTTPS Eco Hand memory from **174 MiB → 2 MiB**), `ApiHand`, `HybridProtocol` Scheduler, and `OtaManager` (removing the `curl` subprocess fallback and adding HTTPS-downgrade-proof redirect following).
- **CLI, 21-Tool MCP Bridge, Control Deck UI & SDK Parity**:
  - Added `sahasra watch --profile <standard|turbo|hybrid>` protocol options, `sahasra update <status|check|stage|apply|rollback>`, `sahasra reload`, and expanded MCP stdio bridge to **21 tools** (`sahasra_system_update`, `sahasra_system_reload`).
  - Added `WatchOrderDrawer.tsx`, 5th `Updates & Reload` tab in `EcosystemDrawer.tsx`, 12 new Tauri v2 IPC commands, and seamless Hot-Swap daemon auto-reconnect in `apps/sahasra-desk`.
  - Updated `@sahasra/sdk` (TypeScript) and `sdk/python` (sync/async + agent tools) with 1:1 parity for Turbo Scheduler and `/v1/system/*`.
- **GitHub Actions Quota Rescue & Zero-Cost Local Release Pipeline**:
  - Updated `.github/workflows/ci.yml` to default push/PR checks to 1x-cost `ubuntu-latest` with `paths-ignore` and opt-in `workflow_dispatch` `include_macos`, cutting CI billing usage by ~90%.
  - Added `scripts/local-release.sh` to build local native binaries, `Sahasra Desk` DMG, `SHA256SUMS.txt`, and signed `ota-manifest.json` at `$0` Actions cost.

### Fixed
- **Windows `Sahasra Desk` Loopback TCP Connectivity**: Upgraded `apps/sahasra-desk/src-tauri/src/uds_client.rs` to support strictly loopback TCP (`127.0.0.1`, `::1`, `SAHASRA_LISTEN_TCP`) alongside `#[cfg(unix)]` UDS so Windows desktop builds connect cleanly to `sahasrad --listen-tcp` instead of returning `UnsupportedPlatform`.
- **Daemon & Cross-Layer Reliability**: Fixed macOS `bind_unix_listener` stale-socket probe race, added `SIGINT`/`SIGTERM` schedule drain in `sahasrad`, added pooled Chromium host crash self-healing, fixed GitHub Release OTA asset matching to prefer `sahasra-v*` archives over desktop `.dmg`/`.msi` installers and match Rust target triples, fixed CLI/Desk OTA wire normalization, and fixed Python SDK `list_schedules` response unwrapping.

---

## [1.0.1] - 2026-12-03

### Fixed
- **Cross-Platform Release CI (`Windows x86_64` & `Linux ARM64`)**:
  - Added cross-platform loopback TCP transport (`http://127.0.0.1:<port>`, `tcp://...`, `SAHASRA_LISTEN_TCP`) alongside `#[cfg(unix)]` UDS support in `crates/sahasra-cli/src/client.rs`, resolving `tokio::net::UnixStream` compilation errors on `x86_64-pc-windows-msvc` and eliminating Windows-only unused-import warnings across `sahasra-vault`, `sahasra-runtime`, and `sahasrad`.
  - Installed `libc6-dev-arm64-cross` and `linux-libc-dev-arm64-cross` in `.github/workflows/release.yml` so `aarch64-unknown-linux-gnu` builds `libsqlite3-sys` cleanly.

### Performance
- **Shared-Browser Multi-`BrowserContext` Pooling & Shared-Page-Adjusted Physical Memory Accounting**:
  - Pooled live Chromium hosts per `(enclave, engine_mode)` via CDP `Target.createBrowserContext` / `Target.createTarget` / `Target.disposeBrowserContext` with reference-counted zero-residual host shutdown and idle startup tab cleanup.
  - Upgraded Unix process-tree memory measurement to batched macOS `footprint --noCategories -f bytes` (`phys_footprint`) and Linux `/proc/<pid>/smaps_rollup` (`Pss:`) with exact proportional attribution across shared-host Hands.
  - Improved screencast fallback frame pacing (`sleep_until`), raising live Chrome 158 `BG-05` stream throughput to **23.63 fps**.
  - Live `BG-01..BG-07` results (`benchmarks/results/v1.0.1/bg01-07.md`, Apple Silicon arm64 + Chrome 158): **0 FAIL across all 7 gates** (`BG-02` single Full Hand **674 MiB → 278 MiB**, dual concurrent Full Hands **1,352 MiB → 365 MiB** = **-73.0%**).

### Added
- **Scheduled Watch-and-Order & Human-in-the-Loop Payment Handoff (`/v1/schedules*`)**:
  - Added daemon-supervised `ScheduleManager` (`crates/sahasrad/src/scheduler.rs`) supporting exact countdown triggers (`at` + `prewarm_secs`), low-RAM Eco/Full availability watchers (`poll` with `>= 500 ms` floor, `text_contains`, `text_absent`, `element_present`), automatic `Eco -> Full` upgrade, automatic CAPTCHA/anti-bot safety halt (`waiting_human_verification`), mandatory checkout pause (`waiting_human_payment` via zero-restart `Takeover`), and local OS desktop notifications.
  - Added CLI commands `sahasra watch <URL>` and `sahasra schedule <run|list|get|trigger|complete|cancel>`, expanded MCP stdio bridge to **19 tools** (`sahasra_schedule_watch`), added typed schedule methods to `@sahasra/sdk` and `sdk/python`, and added [`examples/workflows/scheduled-order-watch.toml`](examples/workflows/scheduled-order-watch.toml).

---

## [1.0.0] - 2026-12-02

### Phase 7 — Ecosystem & General Availability (GA)

#### Added
- **Zero-Dependency Python SDK (`sdk/python`, `sahasra_sdk`)**:
  - Pure Python 3.10+ stdlib-only package with zero external runtime dependencies.
  - Both synchronous (`SahasraClient`) and asynchronous (`AsyncSahasraClient`) transports over Unix Domain Sockets (`AF_UNIX`) and HTTP/HTTPS with Bearer token auth, plus WebSocket event (`/v1/events`) and live CDP screencast (`/v1/hands/{id}/stream`) streaming.
  - Full coverage of all 15 new Phase 4–7 `/v1` APIs (`resume_dag_run`, `get_engine_matrix`, `get_enclave_isolation`, `export_audit`, `invoke_api_hand`, `call_mcp_hand`, `run_desktop_action`, `activate_license`, `verify_license`, `get_rbac_status`, `mint_rbac_token`, `get_fleet_snapshot`, `register_fleet_node`, `remove_fleet_node`, `plan_fleet_placement`).
  - Built-in OpenAI, Anthropic, and MCP agent tool schemas and sync/async dispatchers (`CANONICAL_TOOL_NAMES` + `EXTENDED_TOOL_NAMES`: `sahasra_engines_matrix`, `sahasra_audit_export`, `sahasra_api_invoke`, `sahasra_fleet_status`).
- **Expanded Zero-Dependency TypeScript SDK (`sdk/typescript`, `@sahasra/sdk`)**:
  - Extended with 1:1 Rust wire DTOs and typed `SahasraClient` methods covering all 15 new Phase 4–7 `/v1` endpoints over both HTTP and UDS (`unix` socket), with full `bun:test` coverage.
- **Multi-Kind Hands (`crates/sahasra-runtime`)**:
  - **`ApiHand`** (`POST /v1/hands/api/invoke`): Structured REST and GraphQL execution enforcing Enclave `DomainFilter`, request timeouts, and response size caps.
  - **`McpHand`** (`POST /v1/hands/mcp/call`): Stdio JSON-RPC 2.0 (`2024-11-05`) external MCP server bridge (`StdioMcpTransport`, `MAX_MCP_LINE_BYTES`, fail-closed `allowed_tools` allowlist, `human_only` denial, and deterministic `MockMcpTransport`).
  - **`DesktopHand`** (`POST /v1/hands/desktop/action`): Supervised OS GUI inspection and input with fail-closed `allow_live_os_mutations = false` default, `EnclavePolicyMode::Supervised` approval gate, `HumanOnly` denial, macOS JXA read-only probes, and deterministic `MockDesktopBackend`.
- **Commercial Control Plane (`crates/sahasra-core`)**:
  - **Offline Ed25519 Licensing (`LicenseKeyRing`)**: Key-rotating offline `SAHASRA-LIC-V1` activation and verification (`POST /v1/license/activate`, `POST /v1/license/verify`) with zero phone-home DRM across the 4-tier Open-Core ladder (`community`, `pro`, `team`, `cloud_hybrid`) and 15 `CommercialFeature` gates.
  - **Team RBAC (`crates/sahasra-core/src/rbac.rs`)**: 4-role ladder (`Viewer < Operator < Admin < Owner`), 15 fine-grained permissions, pure-Rust FIPS 180-4 SHA-256 hashed bearer tokens with constant-time verification (`ct_eq`), per-token enclave allowlists, and `local_uid` vs `bearer_rbac` modes (`GET /v1/rbac/status`, `POST /v1/rbac/tokens`).
  - **Cloud Hybrid Fleet Management (`CloudOverflowScheduler`)**: Deterministic placement scheduler (`local_only` / `cloud_on_pressure` / `cloud_only`) ranking nodes by health, region, utilization, and node ID (`GET|POST /v1/fleet/nodes`, `DELETE /v1/fleet/nodes/{id}`, `POST /v1/fleet/plan`).
- **Windows & Notarized macOS Distribution + Multi-OS Release CI**:
  - **Windows**: Multi-file Winget `1.6.0` manifests (`packaging/winget/EazyLee30.Sahasra*.yaml`), Scoop manifest (`packaging/scoop/sahasra.json`), PowerShell installer (`scripts/install.ps1` with `Get-FileHash` SHA-256 verification and `-DryRun`), and Tauri `.msi` / NSIS `-setup.exe` bundles.
  - **macOS Hardened Runtime & Notarization**: Minimal WKWebView entitlements (`packaging/macos/entitlements.plist`), Developer ID signing & `xcrun notarytool` / `xcrun stapler` guide (`packaging/macos/README.md`), and Bash 3.2 notarization helper (`scripts/notarize-macos.sh` with `--dry-run` and `--ad-hoc-verify` fallback).
  - **5-Target Multi-OS Release CI (`.github/workflows/release.yml`)**: Automated CLI/daemon builds across `linux-x86_64`, `linux-aarch64`, `darwin-x86_64`, `darwin-arm64`, and `windows-x86_64`; Tauri v2 desktop builds (`.dmg`, `.msi`, `-setup.exe`, `.deb`, `.AppImage`); `checksums-sha256.txt` + `SHA256SUMS`; and CycloneDX 1.5 SBOM (`sahasra-<tag>-sbom.cdx.json`).
- **GA Example & Documentation**:
  - Added [`examples/dags/release-audit.toml`](examples/dags/release-audit.toml) mixed Browser + CLI + Approval Gate release-audit workflow DAG.
  - Added [`docs/09-phase7-ecosystem-and-ga.md`](docs/09-phase7-ecosystem-and-ga.md) (`DOC-09`) Phase 7 Ecosystem & GA architecture, API, distribution, isolation, and operations guide.

#### Changed
- Updated trilingual READMEs (`README.md`, `README.zh-CN.md`, `README.zh-TW.md`) and `CHANGELOG.md` to reflect the completed Phase 1–7 `v1.0.0` GA milestone, multi-kind Hands, SDKs, distribution matrix, and hardware-scoped `BG-01`–`BG-07` live benchmark results.

---

## [0.5.0] - 2026-12-02

### Phase 6 — Enclave Isolation, Audit & Multi-Cursor Sync

#### Added
- **Honest L1/L2/L3 Isolation Probing & Preflight Verification (`crates/sahasra-net/src/l3_isolation.rs`)**:
  - Added unprivileged capability probing (`L3CapabilityProbe`, `probe_l3_isolation_capabilities`) and preflight verification (`verify_enclave_network_preflight`, `GET /v1/enclaves/{name}/isolation`).
  - Implemented deterministic fail-closed Linux `unshare --net` + `nftables` isolation plans (`linux_net_ns_nftables`), honest macOS `NEFilterDataProvider` / `pf` anchor advisory specs with explicit leak-check assertions (never falsely claiming kernel enforcement without an Apple-entitled notarized Network Extension), Windows WFP advisory, and `l3_container` guidance.
- **Fail-Closed Per-Enclave Loopback Proxies (`crates/sahasra-net`)**:
  - Live per-Enclave HTTP/CONNECT loopback proxy supervision (`/v1/enclaves/{name}/proxy/{start,stop,status}`) enforcing domain allow/deny rules and Fail-Closed cutover (`100%` block rate and `0` escaped payload bytes in `BG-07`) with metadata-only logging (no HTTPS MITM).
- **Tamper-Evident SHA-256 Hash-Chained Audit Export (`crates/sahasra-vault/src/audit_export.rs`)**:
  - Pure-Rust, zero-dependency FIPS 180-4 SHA-256 hash chain (`SignedAuditEntry`, `AuditChainSummary`, `build_hash_chain`, `verify_hash_chain`) with automatic secret redaction (`redact_audit_metadata`) and `JSONL` / RFC 4180 `CSV` export (`GET /v1/audit/export`).
- **Enclave Secret Templates (`crates/sahasra-vault/src/secrets.rs`)**:
  - Added object-safe `resolve_enclave_templates` and key-name-only `list_enclave_secret_keys` (zero secret value leakage) across `MemorySecretStore`, `EnvSecretStore`, and `LayeredSecretStore`.
- **Semantic Multi-Cursor Synchronization (`crates/sahasra-swarm`, `sahasra sync`)**:
  - Added Multi-Cursor sync group management and semantic action fan-out (`/v1/multicursor/groups*`, `sahasra sync create|list|broadcast`) enforcing `allow_multi_cursor` Enclave guardrails with per-follower secret-redacted template rendering.

---

## [0.4.0-rc] - 2026-12-02

### Phase 5 — Multi-Engine Matrix, Hibernation & Migration

#### Added
- **6-Engine Capability Matrix (`crates/sahasra-runtime/src/engine_matrix.rs`, `crates/sahasra-proto`)**:
  - Added runtime engine discovery and capability reporting (`GET /v1/engines`) across all 6 engines:
    1. **`native_http_eco` (`NativeHttpEcoDriver`)**: Pure-Rust zero-Chromium HTTP/1.1 Eco driver over `hyper`/`hyper-util` with redirect handling, RFC 6265 cookie jar, per-origin `localStorage`/`sessionStorage`, zero-dep HTML-to-AXTree scanner, and sub-millisecond cold start.
    2. **Chromium Full + `LiteChromiumDriver` (`R-11` fallback)**: Full headless Chromium CDP driver with automatic `R-11` Lite Chromium fallback for TLS `https://` URLs and explicit Chromium requests.
    3. **`ObscuraCdpDriver`** and 4. **`MoliCdpDriver`**: Lightweight Eco CDP driver adapters.
    5. **`LightpandaExternalDriver`**: Strictly out-of-process BYOB `AGPL-3.0-only` driver over external CDP WebSocket (zero linking or bundling in the `Apache-2.0` workspace).
    6. **`Camoufox`**: Optional Firefox/Gecko-based Full engine (`MPL-2.0`) discovered from `PATH` with zero-restart takeover support.
- **Bidirectional `Eco <-> Full` Engine Migration (`POST /v1/hands/{id}/migrate`)**:
  - Transfers URL, cookies, and `localStorage` across engines (`sahasra hand migrate`, `hand_migrate` MCP tool) while emitting explicit, honest `MigrationReport` warnings and `non_migratable_items` for `IndexedDB` and `ServiceWorker` state.
- **Session Resume Hibernation & Wake (`POST /v1/hands/{id}/hibernate`, `POST /v1/hands/{id}/resume`)**:
  - Persists session checkpoints to SQLite WAL and terminates idle child browser processes (`0` residual child processes, `0 MiB` residual child RSS, `100%` cookie/URL/`localStorage` recovery in `BG-03`).
- **Recorded Live-Daemon Benchmark Suite (`benchmarks/results/v0.2.0-mvp/bg01-07.md`)**:
  - Executed `BG-01`–`BG-07` against live `sahasrad` + headless Chromium on `darwin 27.0.0 arm64` (10 CPUs, 24 GiB RAM, commit `7935e99e074a`): **5 PASS / 1 WARN / 1 FAIL** (honestly disclosing `BG-02` `673 MiB` live Chromium single-hand RSS `FAIL` vs Eco `2 MiB`, `BG-05` `21.73 fps` `WARN`, and external-harness `SKIP` sub-checks per §4.1 Iron Rule).

#### Changed
- **Tightened AXTree Token Compression (`crates/sahasra-proto/src/axtree.rs`)**:
  - Pruned redundant non-focusable roles, closed `<select>` options, and unnamed layout prose while maintaining `100%` (`90/90`) interactive control recall — achieving `98.09%` AXTree reduction, `90.83%` raw-HTML reduction, and `75.72%` Delta Diff reduction in `BG-04`.

---

## [0.3.0-beta] - 2026-12-02

### Phase 4 — Hybrid Orchestration & DAGs

#### Added
- **`petgraph` Hybrid Workflow DAG Runner (`crates/sahasra-swarm`, `sahasra dag` / `orchestrate`)**:
  - Added topological wave scheduling (`/v1/dags/runs*`, `sahasra dag run|status|list|approve`, `dag_run` & `dag_approve` MCP tools) combining Browser Hands, CLI Hands, and human Approval Gates in a single workflow manifest.
- **Unified Enclave CLI Hands (`sahasra exec`, `sahasra env`)**:
  - Execute local CLI tools (`claude`, `codex`, `git`, build/audit scripts) inside the same Enclave network policy and loopback proxy environment, or export shell environment scripts (`bash`, `zsh`, `fish`, `powershell`).
- **Crash-Recovery Checkpoints, Approval Gates & DAG Resume**:
  - Persisted per-node `DagCheckpoint` state for deterministic recovery, added interactive human `approval_gate` pause/approve/reject transitions (`POST /v1/dags/runs/{id}/approve`), and added DAG run resumption (`POST /v1/dags/runs/{id}/resume`).

---

## [0.2.0-mvp] - 2026-12-02

### Phase 3 — Control Deck & Live Takeover

#### Added
- **Tauri v2 `Sahasra Desk` Control Deck (`apps/sahasra-desk`)**:
  - Packaged native `Sahasra Desk.app` / `.dmg` with 16 pure-`std`, zero-`unsafe` UDS bridge commands, `2×2`/`3×2`/`3×3` Swarm Grid, Focus Takeover modal, DAG Approval Drawer, Engine & Proxy Drawer, Multi-Cursor Bar, Event & Audit Timeline, and Commercial Drawer.
- **Live CDP Screencast & Zero-Restart Human Takeover**:
  - Added live WebSocket CDP Screencast streaming (`GET /v1/hands/{id}/stream`, `ScreencastWireFrame`, tuned to `21.73 fps` on Chrome 158) and pointer/key input forwarding (`POST /v1/hands/{id}/input`, `5.85 ms` P95 RTT) within the same Chromium session without process restart.
- **Active RAM Governor Enforcement**:
  - Added `/v1/governor/status` and `/v1/governor/enforce` (`dry_run` and `force_target_mb` LRU eviction) achieving `0%` overshoot and `0` OOM kills in `BG-02`.
- **14-Tool MCP Bridge, Expanded CLI & Zero-Dependency `@sahasra/sdk`**:
  - Expanded `sahasra mcp` to 14 tools (`2024-11-05` stdio JSON-RPC 2.0 with `--read-only`, `--enclave-allow`, and `human_only` invisibility), wired 18 top-level `sahasra` CLI subcommands, and shipped `@sahasra/sdk` (zero runtime npm deps, dual UDS + HTTP/WS transport).
- **Packaging & Release Documentation**:
  - Added Docker & Compose (non-root UID `10001`, read-only rootfs, `0600` UDS volume), macOS `launchd` LaunchAgent, Linux `systemd --user` unit, Homebrew formula, `scripts/install.sh`, `scripts/verify-workspace.sh`, `scripts/release-check.sh`, and [`docs/08-v0.2.0-mvp-release-notes.md`](docs/08-v0.2.0-mvp-release-notes.md).

---

## [0.1.0-alpha] - 2026-12-01

### Phase 1–2 — Runtime Foundation & Parallel Swarm

#### Added
- **8-Crate Rust 2024 Cargo Workspace**:
  - Bootstrapped Rust `1.94.1` (`rust-toolchain.toml`, Edition `2024`, Cargo resolver `3`) across `sahasra-core`, `sahasra-proto`, `sahasra-vault`, `sahasra-net`, `sahasra-runtime`, `sahasra-swarm`, `sahasrad`, and `sahasra-cli`, with strict workspace lints (`unsafe_code = "deny"`, `clippy::unwrap_used = "deny"`, `clippy::expect_used = "deny"`, `clippy::dbg_macro = "deny"`, `clippy::pedantic = "warn"`).
- **Local `sahasrad` Control Plane & Chromium CDP Driver**:
  - Built owner-only `0600` Unix Domain Socket (`~/.sahasra/sahasrad.sock`) + Axum `/v1` HTTP/WS daemon, SQLite WAL `VaultStore`, and native `tokio-tungstenite` headless Chromium CDP automation (`ChromiumCdpDriver`).
- **Compact `@hN:eM` AXTree Snapshots, Parallel `/swarm`, 10-Tool MCP & `sahasra top`**:
  - Implemented pruned accessibility tree snapshots with short `@hN:eM` handles and incremental Delta Diff (`--diff`), semaphore-bounded parallel `/swarm` fan-out, initial 10-tool `rmcp`/stdio MCP server, and Ratatui terminal control deck (`sahasra top`).
- **Specifications, Examples & Supply-Chain Governance**:
  - Authored `docs/01`–`07` architecture/ADR/roadmap/MVP/commercialization/quickstart specs, validated `examples/` manifests, `Apache-2.0` `LICENSE`, `CONTRIBUTING.md`, `SECURITY.md`, CI workflow hardening (`.github/workflows/ci.yml`), and `cargo-deny` v2 (`deny.toml`) permissive-only license & crates.io-only source enforcement.

[Unreleased]: https://github.com/EazyLee30/sahasra/compare/v1.4.0...HEAD
[1.4.0]: https://github.com/EazyLee30/sahasra/compare/v1.3.4...v1.4.0
[1.3.4]: https://github.com/EazyLee30/sahasra/compare/v1.3.3...v1.3.4
[1.3.3]: https://github.com/EazyLee30/sahasra/compare/v1.3.2...v1.3.3
[1.3.2]: https://github.com/EazyLee30/sahasra/compare/v1.3.1...v1.3.2
[1.3.1]: https://github.com/EazyLee30/sahasra/compare/v1.3.0...v1.3.1
[1.3.0]: https://github.com/EazyLee30/sahasra/compare/v1.2.0...v1.3.0
[1.2.0]: https://github.com/EazyLee30/sahasra/compare/v1.1.0...v1.2.0
[1.1.0]: https://github.com/EazyLee30/sahasra/compare/v1.0.1...v1.1.0
[1.0.1]: https://github.com/EazyLee30/sahasra/compare/v1.0.0...v1.0.1
[1.0.0]: https://github.com/EazyLee30/sahasra/compare/v0.5.0...v1.0.0
[0.5.0]: https://github.com/EazyLee30/sahasra/compare/v0.4.0-rc...v0.5.0
[0.4.0-rc]: https://github.com/EazyLee30/sahasra/compare/v0.3.0-beta...v0.4.0-rc
[0.3.0-beta]: https://github.com/EazyLee30/sahasra/compare/v0.2.0-mvp...v0.3.0-beta
[0.2.0-mvp]: https://github.com/EazyLee30/sahasra/compare/v0.1.0-alpha...v0.2.0-mvp
[0.1.0-alpha]: https://github.com/EazyLee30/sahasra/releases/tag/v0.1.0-alpha
