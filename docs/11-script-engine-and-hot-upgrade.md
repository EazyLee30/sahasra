# 11 — Zero-Browser Script Engine (`ProtocolPipeline` & `ScriptHand`), Vault Cookie Bridge & Zero-Downtime Hot-Upgrade Recovery

> **Applies to**: Sahasra `v1.2.0+` (Wave F) & `v1.3.0+` (Wave G)  
> **Scope**: The Zero-Browser First paradigm, declarative multi-step `ProtocolPipelineSpec` & `ScriptHand` execution (`/v1/scripts*`, `/v1/hands/script/run`), Zero-Browser Script Recorder (`/v1/hands/{id}/record/{start,status,stop}`), template interpolation & HMAC-SHA256 signing with automatic secret redaction, `BG-08` multi-step script telemetry, true zero-downtime hot-upgrade recovery (`hot_upgrade_checkpoint.json`), production Ed25519 OTA signing & background Auto-OTA policy (`pending_idle_swap`), zero-restart script & config hot-reload, macOS CoreGraphics native `DesktopHand` driver, and $0 GitHub Actions CI/CD (Docker Linux release builder, multi-platform `local-release.sh`, and self-hosted macOS ARM64 runner).

---

## 1. The Zero-Browser First Paradigm Shift

Most web automation tasks spend 95%+ of their wall-clock lifetime polling JSON APIs, checking inventory or price feeds, acquiring CSRF/reservation tokens, or chaining authenticated HTTP calls—yet traditional browser agents pay **150–350 MiB of Chromium RSS per tab** and **120–450 ms per round-trip** just to render pixels nobody is looking at.

Sahasra Wave F shifts the default execution posture to **Zero-Browser First**:

1. **Zero Chromium Processes by Default (`browser_launched = false`)**: Multi-step declarative HTTP pipelines (`ProtocolPipeline`) and standalone scripts (`ScriptHand`: Python, Bun/TypeScript, JavaScript, or Shell) execute directly inside `sahasrad` under Enclave `NetPolicyGuard` with **0 MiB Chromium RAM**.
2. **Vault Cookie Bridge**: Authenticated session cookies from an existing Enclave or `source_hand_id` are bridged securely into the HTTP pipeline client or exported to an ephemeral, permission-restricted `SAHASRA_SESSION_COOKIES_FILE` (read in-memory by scripts, never persisted in logs or telemetry).
3. **On-Demand Full Chromium Materialization ONLY at Human Boundaries**: Full Chromium is launched **exclusively** when a pipeline or script emits a human-boundary directive (`handoff_payment`, `handoff_review`, or `halt_verification`) and `materialize_browser_on_handoff = true`. Cookies and the extracted `checkout_url` are injected straight into the materialized Hand, which pauses in Zero-Restart Focus Takeover with an optional OS desktop notification (`notify_desktop = true`).

```mermaid
flowchart LR
    A["Trigger / Agent / Schedule (script_pipeline)"] --> B{"Execution Runtime"}
    B -- "Declarative TOML / JSON" --> C["ProtocolPipeline Engine (0 Chromium RAM)"]
    B -- "Python / TS / JS / Shell" --> D["ScriptHand Subprocess (0 Chromium RAM)"]
    V["Enclave Vault + Source Hand"] -. "Vault Cookie Bridge + Secrets" .-> C
    V -. "SAHASRA_SESSION_COOKIES_FILE + SAHASRA_VARS_JSON" .-> D
    C --> E{"Handoff Action"}
    D --> E
    E -- "done / none" --> F["Return ScriptRunResult (browser_launched = false)"]
    E -- "halt_verification (403 / CAPTCHA)" --> G["Materialize Full Chromium + Pause in Takeover"]
    E -- "handoff_payment / handoff_review" --> H["Inject Cookies + checkout_url into Full Chromium"]
    H --> I["waiting_human_payment (Human Reviews & Pays Locally)"]
```

### 1.1 Execution Profile Comparison

| Execution Profile / Engine | Browser Processes | Typical Steady-State RAM | Typical Trigger / Pipeline Latency | Best For |
| :--- | :---: | :---: | :---: | :--- |
| `standard_browser` | 1 Full / Eco Hand | ~2 MiB (Eco) – 180 MiB (Full) | ~150–450 ms | Complex DOM/Canvas interactions requiring continuous rendering |
| `turbo_browser` | 1 Pre-Warmed Full Hand | ~150–220 MiB | ~40–120 ms | JS-heavy drops needing live page hydration ahead of `T = 0` |
| `hybrid_protocol` | Pre-Warmed Full Hand + Keep-Alive HTTP | ~150 MiB (ready) | **<= 25 ms** | Single-step probe + order countdowns with immediate payment view |
| `script_pipeline` / `ScriptHand` | **0** (until handoff) | **0 MiB Chromium RAM** | **< 5 ms** (loopback 2-step) | Multi-step CSRF/reserve/order pipelines, restock & price watchers, signed API flows |

---

## 2. Declarative `ProtocolPipelineSpec` & `ScriptHand` Contract

### 2.1 Multi-Step Variable Chaining

A `ProtocolPipelineSpec` executes ordered `ProtocolPipelineStep` items sequentially over a pooled keep-alive HTTP/1.1 + HTTP/2 (Rustls) client governed by Enclave network rules:

1. **Variable Extraction (`extract`, `extract_headers`)**: Each step extracts dotted JSON paths (e.g. `csrf_token = "data.csrf_token"`, `reservation_id = "data.reservation_id"`, `order_id = "data.order_id"`, `checkout_url = "data.checkout_url"`) or HTTP response headers into the run's variable map for downstream steps.
2. **Per-Step Telemetry (`PipelineStepTelemetry`)**: Every step records `step_id`, `method`, `url`, `status_code`, `ok`, `latency_ms`, `extracted_keys`, `etag_hit`, and `halted_for_verification` inside `ScriptRunResult.steps`.
3. **Structured Script Stdout Directives (`ScriptHand`)**: External zero-browser scripts (see [`examples/scripts/restock-watcher.py`](../examples/scripts/restock-watcher.py) and [`examples/scripts/price-drop-alert.ts`](../examples/scripts/price-drop-alert.ts)) read `SAHASRA_SESSION_COOKIES_FILE` and `SAHASRA_VARS_JSON`, and emit a single JSON line to `stdout`:

```json
{"action": "handoff_payment", "checkout_url": "https://shop.example/checkout/pay?order_id=ORD-100", "order_id": "ORD-100"}
```

| `action` Value | Meaning | Browser Materialization |
| :--- | :--- | :--- |
| `"done"` / `"none"` | Completed cleanly with no human interaction required | Never (`browser_launched = false`) |
| `"handoff_payment"` | Pending order or price target ready for human payment | On-demand Full Chromium at `checkout_url` if `materialize_browser_on_handoff = true` |
| `"handoff_review"` | Prepared state requires human review before proceeding | On-demand Full Chromium paused in Takeover |
| `"halt_verification"` | HTTP `403`, anti-bot header, or CAPTCHA detected (**fail-closed**) | Immediate stop + optional Full Chromium Takeover for manual user verification |

---

## 3. Template Interpolation, HMAC-SHA256 Signing & Secret Redaction

Declarative `ProtocolPipelineStep` URLs, headers, and bodies support deterministic template expansion without writing glue code:

| Placeholder | Expansion | Notes |
| :--- | :--- | :--- |
| `{{var_name}}` | Runtime `vars` or extracted variable from an earlier step | Fails closed if referenced variable is missing |
| `{{unix_ms}}` | Current UTC Unix epoch timestamp in milliseconds | Ideal for replay-protected request headers and signed payloads |
| `{{uuid}}` | Fresh RFC 4122 UUIDv4 string | Ideal for `X-Idempotency-Key` and request nonces |
| `{{hmac_sha256:VAULT_KEY:message}}` | Hex-encoded HMAC-SHA256 digest using secret `VAULT_KEY` from the governing Enclave Vault | Secret key material never leaves the Vault or enters script files |

### Automatic Secret Redaction Guarantees

- **Zero Hardcoded Secrets**: Pipeline TOML files reference Vault keys by symbolic name (e.g. `{{hmac_sha256:SHOP_SIGN_KEY:POST:/api/v1/inventory/reserve}}` in [`examples/scripts/multi-step-order-pipeline.toml`](../examples/scripts/multi-step-order-pipeline.toml)).
- **Telemetry & Audit Scrubbing**: Raw Vault secrets, resolved `Cookie` headers, `Authorization` tokens, and HMAC key material are stripped/redacted from `PipelineStepTelemetry`, `ScriptRunResult`, `GET /v1/audit`, and error strings.
- **Compliance Invariants**:
  - **Zero CAPTCHA / Anti-Bot Bypass**: HTTP `403`, `cf-mitigated: challenge`, `x-captcha-required`, or guard keywords (`captcha`, `turnstile`, `验证码`, `滑块`, `人机验证`) immediately emit `halt_verification`.
  - **Mandatory Human Payment Handoff**: Pipelines and scripts never submit payment credentials; checkout stops at `handoff_payment`.
  - **HTTP Hygiene**: `ETag` / `If-None-Match` (`304 Not Modified`), HTTP `429`/`503` `Retry-After` backoff, and `>= 500 ms` poll floors are enforced.

---

## 4. Control Plane Wire Contract & SDK Parity

### 4.1 Script Engine & Auto-OTA Endpoints

| Endpoint | Request DTO | Response DTO | TypeScript SDK | Python SDK (Sync & Async) |
| :--- | :--- | :--- | :--- | :--- |
| `GET /v1/scripts` | — | `ScriptSummary[]` | `client.listScripts()` | `client.list_scripts()` |
| `GET /v1/scripts/{name}` | — | `ScriptRecord` | `client.getScript(name)` | `client.get_script(name)` |
| `POST /v1/scripts` | `UpsertScriptRequest` | `ScriptRecord` | `client.saveScript(req)` | `client.save_script(...)` |
| `DELETE /v1/scripts/{name}` | — | `DeleteScriptResponse` | `client.deleteScript(name)` | `client.delete_script(name)` |
| `POST /v1/hands/script/run` | `ScriptRunRequest` | `ScriptRunResult` | `client.runScript(req)` | `client.run_script(...)` / `run_script_tool(...)` |
| `GET /v1/system/update/policy` | — | `OtaAutoPolicy` | `client.getUpdatePolicy()` | `client.get_update_policy()` |
| `POST /v1/system/update/policy` | `OtaAutoPolicy` | `OtaAutoPolicy` | `client.setUpdatePolicy(policy)` | `client.set_update_policy(...)` |
| `POST /v1/hands/{id}/record/start` | `StartScriptRecordingRequest` | `ScriptRecordingStatus` | `client.startScriptRecording(id, req?)` | `client.start_script_recording(id, ...)` / `record_script_tool(..., action="start")` |
| `GET /v1/hands/{id}/record/status` | — | `ScriptRecordingStatus` | `client.getScriptRecordingStatus(id)` | `client.get_script_recording_status(id)` / `record_script_tool(..., action="status")` |
| `POST /v1/hands/{id}/record/stop` | `StopScriptRecordingRequest` | `StopScriptRecordingResponse` | `client.stopScriptRecording(id, req?)` | `client.stop_script_recording(id, ...)` / `record_script_tool(..., action="stop")` |

### 4.2 Extended Wave E/F DTO Fields

- `ScheduleExecutionProfile` / `ExecutionProfile`: adds `'script_pipeline'`.
- `CreateScheduleRequest`: adds optional `script_name`, `script_pipeline`, and `script_vars`.
- `OtaStatusResponse`: adds optional `last_recovery?: HotUpgradeRecoveryReport | null`.
- `ConfigReloadResponse`: adds optional `scripts_loaded?: number`.

### 4.3 Quick SDK Usage (TypeScript & Python)

```ts
import { createSahasraClient } from '@sahasra/sdk';

const client = createSahasraClient({ socketPath: `${process.env.HOME}/.sahasra/sahasrad.sock` });

const run = await client.runScript({
  script_name: 'multi-step-order-pipeline',
  enclave: 'shop',
  source_hand_id: 'h1',
  vars: { sku: 'SAHASRA-LIMITED-01', qty: '1' },
  materialize_browser_on_handoff: true,
  notify_desktop: true,
});

console.log({
  ok: run.ok,
  browser_launched: run.browser_launched,
  order_id: run.order_id,
  checkout_url: run.checkout_url,
  total_latency_ms: run.total_latency_ms,
});
```

```python
from sahasra_sdk import SahasraClient, run_script_tool

with SahasraClient() as client:
    # Direct SDK call (zero-browser dry run: browser_launched == False)
    result = client.run_script(
        script_name="multi-step-order-pipeline",
        enclave="shop",
        vars={"sku": "SAHASRA-LIMITED-01", "qty": "1"},
        materialize_browser_on_handoff=False,
    )

    # Or invoke via the AI agent tool wrapper (`sahasra_script_run`)
    tool_envelope = run_script_tool(
        client,
        script_name="restock-watcher",
        enclave="shop",
        vars={"stock_url": "https://shop.example/api/stock"},
    )
```

### 4.4 Bundled Non-Browser Examples

- [`examples/scripts/multi-step-order-pipeline.toml`](../examples/scripts/multi-step-order-pipeline.toml): 3-step declarative `ProtocolPipelineSpec` (`fetch_session` -> `reserve_item` with HMAC-SHA256, `unix_ms`, `uuid` -> `create_order` extracting `order_id` & `checkout_url`).
- [`examples/scripts/restock-watcher.py`](../examples/scripts/restock-watcher.py): Zero-dependency Python 3 stdlib watcher using `SAHASRA_SESSION_COOKIES_FILE`, `SAHASRA_VARS_JSON`, `ETag`/`304`, `429`/`Retry-After`, fail-closed `403`/CAPTCHA `halt_verification`, and `handoff_payment`.
- [`examples/scripts/price-drop-alert.ts`](../examples/scripts/price-drop-alert.ts): Zero-browser Bun/TypeScript JSON price monitor emitting `handoff_payment` or `done` without spawning Chromium.

---

## 5. Benchmark Gate `BG-08` Multi-Step Script Pipeline Telemetry

`BG-08` (`benchmarks/gates/bg08.ts`) preserves all three binding latency/handoff gates (`hybrid_trigger_p95_ms <= 25 ms`, `hybrid_vs_browser_speedup_ratio >= 10x`, `human_payment_handoff_pct = 100%`) and additionally executes a 2-step zero-browser `ProtocolPipeline` (`check_stock` -> `create_order` with `materialize_browser_on_handoff: false`):

| Telemetry Metric | Description | Expected Zero-Browser Value |
| :--- | :--- | :---: |
| `script_pipeline_latency_ms` | End-to-end latency of the 2-step `POST /v1/hands/script/run` pipeline (`p50`, `p95`, `p99`) | Single-digit ms on loopback |
| `script_pipeline_browser_launched` | Boolean flag (`0 = false`, `1 = true`) proving whether Chromium was spawned | `0` (`false` = **0 Chromium RAM**) |

```bash
# Deterministic offline harness (BG-01..BG-08 including 2-step ProtocolPipeline telemetry)
bun run benchmarks/runner.ts --mode harness --gate all --warmup 1 --rounds 2

# Live sahasrad verification (exercises POST /v1/hands/script/run; degrades cleanly on 404)
bun run benchmarks/runner.ts --mode daemon --gate bg08 --socket ~/.sahasra/sahasrad.sock --warmup 1 --rounds 3
```

---

## 6. True Zero-Downtime Hot-Upgrade Recovery & Background Auto-OTA Policy

### 6.1 Hot-Upgrade Checkpoint & Automatic Startup Restoration

When `sahasrad` applies a staged binary update (`POST /v1/system/update/apply` or automatic idle swap), it guarantees continuity across process replacement via an atomic checkpoint handoff:

1. **Pre-Swap Checkpoint (`<ota_dir>/hot_upgrade_checkpoint.json`)**: Serializes `from_version`, `to_version`, active/hibernated Hand metadata (enclave, URL, engine mode, session checkpoint paths), and persisted Watch-and-Order schedules before swapping the binary (with `<target>.prev` backup retained for instant rollback).
2. **Startup Restoration**: On boot, the upgraded `sahasrad` detects `hot_upgrade_checkpoint.json`, rehydrates Hands and Schedules, verifies health, clears the consumed checkpoint, and records a structured `HotUpgradeRecoveryReport` on `GET /v1/system/update/status` under `last_recovery`:
   ```json
   {
     "recovered": true,
     "from_version": "1.1.0",
     "to_version": "1.2.0",
     "hands_restored": 3,
     "hands_failed": 0,
     "schedules_restored": 2,
     "recovered_at": "2026-12-03T09:00:00Z"
   }
   ```
3. **Fail-Safe Rollback**: If startup health checks fail or the operator triggers `POST /v1/system/update/rollback`, `<target>.prev` is restored atomically without losing persisted checkpoints.

### 6.2 Background Auto-OTA Policy & `pending_idle_swap`

Operators can enable autonomous, non-disruptive updates via `GET /v1/system/update/policy` and `POST /v1/system/update/policy` (`OtaAutoPolicy`):

```json
{
  "enabled": true,
  "check_interval_secs": 3600,
  "auto_stage": true,
  "auto_apply_when_idle": true,
  "channel": "stable",
  "manifest_url": null,
  "require_ed25519_signature": true
}
```

```mermaid
stateDiagram-v2
    [*] --> idle
    idle --> checking : Auto-OTA timer (check_interval_secs)
    checking --> idle : Up to date
    checking --> update_available : Newer version found
    update_available --> staging : auto_stage = true
    staging --> staged : SHA-256 + Ed25519 verified
    staging --> error : Checksum or signature failure (fail-closed)
    staged --> pending_idle_swap : auto_apply_when_idle = true & busy_sessions > 0
    pending_idle_swap --> applying : busy_sessions reaches 0
    staged --> applying : busy_sessions == 0
    applying --> idle : Checkpoint saved -> atomic swap -> startup HotUpgradeRecoveryReport
```

- **Fail-Closed Cryptography**: With `require_ed25519_signature = true` (recommended default), `sahasrad` rejects any unsigned or tampered artifact before staging completes.
- **Zero-Disruption Busy Guard (`pending_idle_swap`)**: Whenever any Hand is in human `Takeover` or any schedule is in `waiting_human_payment`, `waiting_human_verification`, or `executing`, the updater parks cleanly in `pending_idle_swap` and performs the checkpoint + atomic swap only once active busy sessions reach `0`.

### 6.3 Zero-Restart Script & Config Hot-Reload (`POST /v1/system/reload`)

Calling `POST /v1/system/reload` refreshes three live subsystems in-place with **zero daemon restart, zero dropped WebSockets, and zero interrupted Hands**:

1. **Daemon Configuration**: Updates RAM governor budgets, concurrency limits, and runtime settings from `config_path`.
2. **Enclave Policies (`enclaves_loaded`)**: Re-parses Enclave `.toml` network allow/deny lists and policy boundaries from `enclaves_dir`.
3. **Script Registry (`scripts_loaded`)**: Re-scans disk scripts and `ProtocolPipeline` `.toml` definitions from the scripts directory, immediately making edited or newly added zero-browser scripts available to `POST /v1/hands/script/run` and `script_pipeline` schedules.

---

## 7. Zero-Browser Script Recorder (Wave G)

Writing multi-step `ProtocolPipeline` TOML files by hand works well for clean APIs, but real-world flows often involve multi-request CSRF handshakes, dynamic reservation tokens, and authenticated browser cookies. Wave G introduces the **Zero-Browser Script Recorder** (`/v1/hands/{id}/record/{start,status,stop}`): perform the task **once** inside a real Browser Hand, and `sahasrad` automatically synthesizes a reusable **0-browser `ProtocolPipelineSpec`** with auto-wired variables and bridged Vault session cookies.

```mermaid
flowchart LR
    A["Running Browser Hand (h1)"] --> B["POST /v1/hands/h1/record/start\n(host filter + static asset filter)"]
    B --> C["Human or Agent Performs Flow Once\n(CDP Network Capture -> CapturedHttpExchangeSummary[])"]
    C --> D["POST /v1/hands/h1/record/stop"]
    D --> E["Auto Variable Extraction & Wiring\n(csrf_token, reservation_id, order_id, checkout_url)"]
    D --> F["Vault Cookie Bridge\n(save_cookies_to_vault -> vault_session_key)"]
    D --> G["Synthesized ProtocolPipelineSpec + TOML\n(optional save_script -> /v1/scripts)"]
    E --> H["Zero-Browser Replay (0 Chromium RAM)\nCLI / MCP / Desk / TS & Python SDK"]
    F --> H
    G --> H
```

### 7.1 Recorder Wire Contract

| Endpoint | Request DTO | Response DTO | Notes |
| :--- | :--- | :--- | :--- |
| `POST /v1/hands/{id}/record/start` | `StartScriptRecordingRequest`: `{ include_hosts?: string[], ignore_static_assets?: boolean (default true), max_entries?: number (default 200) }` | `ScriptRecordingStatus` | Attaches HTTP/CDP capture to Hand `{id}` while filtering images/CSS/JS/fonts by default |
| `GET /v1/hands/{id}/record/status` | — | `ScriptRecordingStatus` | Returns `recording`, `started_at`, `captured_count`, `ignored_static_count`, and `captured_requests: CapturedHttpExchangeSummary[]` |
| `POST /v1/hands/{id}/record/stop` | `StopScriptRecordingRequest`: `{ script_name?: string, description?: string, save_script?: boolean (default false), save_cookies_to_vault?: boolean (default true), vault_session_key?: string, min_status?: number (default 200), max_status?: number (default 399) }` | `StopScriptRecordingResponse` | Returns synthesized `pipeline`, `pipeline_toml`, `extracted_variables`, `cookies_captured`, `cookies_saved_to_vault`, `vault_session_key`, `saved_script_name`, and `warnings` |

### 7.2 Recording & Replaying Across CLI, MCP, Desk, and SDKs

#### CLI Workflow

```bash
# 1. Start recording API calls on an active Browser Hand (filtering static assets by default)
sahasra script record start h1 --host shop.example --max-entries 200

# 2. Check live captured exchange count while performing the workflow in the browser
sahasra script record status h1

# 3. Stop recording, bridge cookies into the Enclave Vault, save to registry, and export TOML
sahasra script record stop h1 \
  --name checkout-flow \
  --description "Recorded zero-browser checkout pipeline" \
  --save-script \
  --vault-session-key shop_session_cookies \
  --min-status 200 --max-status 399 \
  --out ./checkout-flow.toml

# 4. Replay with zero Chromium processes (browser materializes only on payment/verification handoff)
sahasra script run --name checkout-flow --enclave shop
```

Pass `--include-static` on `start` to retain static assets, or `--no-save-cookies` on `stop` to skip Vault cookie persistence.

#### MCP Tool #24 (`sahasra_script_record`) & Sahasra Desk

- **MCP (`sahasra_script_record`)**: Exposes the full recorder lifecycle (`hand_id`, `action: "start" | "status" | "stop"`, plus optional start/stop filter and synthesis options) to Claude Code, Cursor, OpenAI, and Anthropic agent runtimes.
- **Sahasra Desk (Script Studio)**: Start/stop recording directly on any active Hand tile, inspect live captured API exchanges, preview auto-wired `{{var}}` bindings and generated `pipeline_toml`, save to the daemon registry, and trigger 0-browser replay in one click.

#### TypeScript & Python SDK Usage

```ts
import { createSahasraClient } from '@sahasra/sdk';

const client = createSahasraClient({ socketPath: `${process.env.HOME}/.sahasra/sahasrad.sock` });

await client.startScriptRecording('h1', {
  include_hosts: ['shop.example'],
  ignore_static_assets: true,
  max_entries: 200,
});

// ... perform the target action once in Hand h1 ...
const live = await client.getScriptRecordingStatus('h1');
console.log(`Captured ${live.captured_count} API calls (${live.ignored_static_count} static filtered)`);

const synthesized = await client.stopScriptRecording('h1', {
  script_name: 'checkout-flow',
  save_script: true,
  save_cookies_to_vault: true,
  vault_session_key: 'shop_session_cookies',
});

// Replay with 0 Chromium RAM
const replay = await client.runScript({
  script_name: synthesized.saved_script_name ?? undefined,
  enclave: synthesized.enclave,
  materialize_browser_on_handoff: true,
});
```

```python
from sahasra_sdk import SahasraClient, record_script_tool

with SahasraClient() as client:
    client.start_script_recording("h1", include_hosts=["shop.example"], max_entries=200)
    status = client.get_script_recording_status("h1")
    result = client.stop_script_recording(
        "h1",
        script_name="checkout-flow",
        save_script=True,
        save_cookies_to_vault=True,
        vault_session_key="shop_session_cookies",
    )

    # Or invoke via the AI agent tool wrapper (`sahasra_script_record`)
    tool_out = record_script_tool(
        client,
        hand_id="h1",
        action="status",
    )
```

---

## 8. Production Ed25519 OTA Signing Workflow

`sahasrad` enforces fail-closed Ed25519 verification (`ed25519_dalek::VerifyingKey::verify_strict`) over a strict canonical signing payload so binary artifacts cannot be substituted or downgraded across versions:

1. **Canonical Signed Message**: Exact UTF-8 bytes with **no trailing newline**:
   ```text
   sahasra-ota-v1:{version}:{sha256_hex}
   ```
   where `{version}` is normalized without a leading `v` (e.g. `1.3.0`) and `{sha256_hex}` is the lowercase 64-character hex SHA-256 digest of the release archive.
2. **Embedded Official Verifying Key (`crates/sahasrad/src/ota.rs`)**:
   - Production builds embed `OFFICIAL_OTA_PUBLIC_KEY_B64 = "H7Kpi/8GrvYVfDuJe3LDdeO6HgvxIvW5EIZX2erDlwM="` directly inside `sahasrad`, enabling out-of-the-box signature verification without requiring manual environment configuration.
   - Operators running private enterprise forks can override the trusted key via `SAHASRA_OTA_PUBLIC_KEY_B64=<32-byte-raw-base64-pubkey>`, or explicitly set `SAHASRA_OTA_PUBLIC_KEY_B64=none` / `disabled` for unsigned local development testing.
3. **Signing Release Artifacts with `scripts/local-release.sh`**:
   - Pass `--sign-key-file <PATH_TO_ED25519_PEM>` when building releases.
   - For the primary build and every `--extra-artifact`, `scripts/local-release.sh` hashes the archive, writes `printf 'sahasra-ota-v1:%s:%s' "${version}" "${sha256}"` (no newline), signs via `openssl pkeyutl -sign -inkey <PEM> -rawin`, base64-encodes the raw 64-byte signature, and populates `artifacts[triple].signature_b64` in `ota-manifest.json`.

```bash
# Verify a signed ota-manifest.json entry independently with OpenSSL
printf 'sahasra-ota-v1:1.3.0:%s' "<sha256_hex>" > /tmp/ota.msg
printf '%s' "<signature_b64>" | base64 -d > /tmp/ota.sig
openssl pkeyutl -verify -pubin -inkey ~/.sahasra/ota-ed25519.pub.pem \
  -rawin -in /tmp/ota.msg -sigfile /tmp/ota.sig
```

---

## 9. macOS CoreGraphics Native `DesktopHand` Driver & TCC Accessibility

`DesktopHand` (`crates/sahasra-runtime/src/desktop_hand.rs`) provides supervised native OS GUI automation (`POST /v1/hands/desktop/action`) guarded by Enclave policy (`Supervised` / `HumanOnly`) and a strict fail-closed backend gate:

- **Fail-Closed by Default**: `OsDesktopBackend` initializes with `allow_live_os_mutations = false`. Read-only inspection (`list_windows`, `read_accessibility_tree`) works safely when trusted, while live OS input mutations (`click`, `type_text`, `press_key`) require explicit operator opt-in and Enclave approval.
- **macOS TCC Accessibility Preflight**: Before executing native UI actions, `OsDesktopBackend` checks process accessibility trust via macOS `ApplicationServices` `AXIsProcessTrusted()`. If trust is missing, `sahasrad` fails closed with an actionable permission diagnostic instead of silently dropping events.
- **Safe Window Activation & Native CoreGraphics Input**:
  - `focus_window` activates the target application safely via `argv`-parameterized JXA (no shell or AppleScript string interpolation).
  - `click`, `type_text`, and `press_key` dispatch native CoreGraphics `CGEvent` calls directly: `CGEventCreateMouseEvent`, `CGEventCreateKeyboardEvent`, `CGEventKeyboardSetUnicodeString`, `CGEventSetFlags`, and `CGEventPost`.

### Granting macOS TCC Accessibility Permission

1. Open **System Settings -> Privacy & Security -> Accessibility**.
2. Enable the host process launching `sahasrad` (for example your terminal emulator, `Sahasra Desk.app`, or the `sahasrad` LaunchAgent binary).
3. Restart `sahasrad` after toggling Accessibility so `AXIsProcessTrusted()` reflects the updated TCC grant.

---

## 10. Zero-Actions-Cost Multi-Platform CD & Self-Hosted macOS ARM64 CI

Private repositories on GitHub Actions incur per-minute quotas (10x multiplier on `macos-latest`). Sahasra's Wave G release and CI pipeline runs at **$0 GitHub Actions cost** while keeping cloud runners 1-click accessible.

### 10.1 Local Docker Linux Release Builder (`scripts/build-linux-docker.sh`)

Compile Linux `x86_64` and `aarch64` release tarballs locally on Apple Silicon (or any Docker host) using official `rust:1.94-bookworm` containers and persistent Cargo cache volumes (`sahasra-cargo-registry`, `sahasra-cargo-target-amd64`, `sahasra-cargo-target-arm64`):

```bash
# Preview exact Docker commands with zero filesystem mutations
./scripts/build-linux-docker.sh --dry-run --version 1.3.0 --arch both

# Build linux/amd64 and linux/arm64 tarballs into dist/local-release/v1.3.0/
./scripts/build-linux-docker.sh --version 1.3.0 --arch both --out-dir dist/local-release/v1.3.0
```

Produces `sahasra-v1.3.0-linux-x86_64.tar.gz` and `sahasra-v1.3.0-linux-aarch64.tar.gz` (each containing `sahasra`, `sahasrad`, and `LICENSE`). If Docker Desktop / OrbStack is stopped, the script exits early with an actionable diagnostic.

### 10.2 Multi-Platform Merging, Canonical Signing & Upload (`scripts/local-release.sh`)

Combine the native macOS build with the Docker-built Linux tarballs into a unified, cryptographically signed `SHA256SUMS.txt` and `ota-manifest.json`, then publish directly to GitHub Releases:

```bash
./scripts/local-release.sh \
  --version 1.3.0 \
  --out-dir dist/local-release/v1.3.0 \
  --extra-artifact "x86_64-unknown-linux-gnu:dist/local-release/v1.3.0/sahasra-v1.3.0-linux-x86_64.tar.gz" \
  --extra-artifact "aarch64-unknown-linux-gnu:dist/local-release/v1.3.0/sahasra-v1.3.0-linux-aarch64.tar.gz" \
  --sign-key-file ~/.sahasra/ota-ed25519.pem \
  --upload v1.3.0
```

Each `--extra-artifact <triple>:<path>` archive is copied into `--out-dir` (if not already present), hashed into `SHA256SUMS.txt`, signed over `sahasra-ota-v1:{version}:{sha256_hex}`, merged under `artifacts[triple]` in `ota-manifest.json`, and uploaded via `gh release upload v1.3.0 ... --clobber`.

### 10.3 Self-Hosted macOS ARM64 Runner CI (`.github/workflows/ci.yml`)

- **Default $0 Path (`self-hosted-ci`)**: Runs on `runs-on: [self-hosted, macOS, ARM64]` on every `push` and `pull_request` (and default `workflow_dispatch`), executing the full verification suite: `cargo fmt --check`, `cargo clippy --workspace --all-targets -- -D warnings`, `cargo test --workspace`, W2 benchmark gate, `RUSTDOCFLAGS="-D warnings" cargo doc --workspace --no-deps`, `apps/sahasra-desk` (`bun run build`, `bun test`, Tauri `cargo fmt/clippy/test`), TypeScript SDK (`tsc --noEmit` + `bun test`), Python SDK (`compileall` + `unittest`), `BG-01..BG-08` benchmarks, and `scripts/tests/test_packaging.sh`.
- **1-Click Cloud Fallback**: Existing `ubuntu-latest` jobs (`rust-check`, `license-audit`, `desk-frontend`, `desk-tauri-rust`, `sdk-benchmarks-packaging`) run only on `workflow_dispatch` with `use_cloud_runners=true` (default `false`), and `macos-check` (`macos-latest`) additionally requires `include_macos=true` (default `false`), preventing accidental private-repo Actions billing while staying ready for Public release.
- **Runner Registration Quickstart**:
  1. On an Apple Silicon Mac with Rust `1.94.1`, `bun`, and `python3` installed, open **GitHub Repo -> Settings -> Actions -> Runners -> New self-hosted runner (macOS ARM64)**.
  2. Configure with default labels `self-hosted, macOS, ARM64` and install the launchd service (`./svc.sh install && ./svc.sh start`).
  3. Confirm runner status shows **Idle** in GitHub; subsequent pushes automatically run `self-hosted-ci` at **$0 Actions cost**.
