# 10 — Turbo Scheduler (`HybridProtocol`), Zero-Disruption OTA Auto-Update & Zero-Cost Local Releases

> **Applies to**: Sahasra `v1.0.2+` (Wave E)  
> **Scope**: Sub-25 ms trigger latency architecture, `/v1/schedules*` wire extensions, `/v1/system/*` zero-disruption OTA & hot-reload, Benchmark Gate `BG-08`, and GitHub Actions quota optimization (`scripts/local-release.sh`).

---

## 1. Breaking the 100 ms Browser Automation Ceiling

Traditional browser-level scheduled triggers (`standard_browser`) hit a structural latency floor between **120 ms and 450 ms** even on low-latency networks:

1. **Cold TCP/TLS Setup & Navigation**: Re-establishing connections or triggering `Page.reload` incurs RTT + TLS + document download overhead.
2. **HTML Parse, JS Hydration & Layout**: Waiting for SPA frameworks to fetch inventory JSON, hydrate React/Vue trees, and commit paint frames adds tens to hundreds of milliseconds.
3. **AXTree Extraction & Input Dispatch**: Pulling an Accessibility Tree snapshot, resolving a button handle, dispatching CDP mouse events, and awaiting navigation adds multiple IPC round-trips.
4. **Local Wall-Clock Drift**: Uncalibrated desktop clocks routinely drift 50–500 ms from merchant servers, causing either premature clicks (rejected before drop time) or late clicks (inventory already exhausted).

Sahasra Wave E introduces a three-tier `execution_profile` model on `/v1/schedules*` so operators can choose the exact latency/fidelity trade-off needed for each workload:

| Execution Profile | Mechanism | Typical P95 Trigger Latency | Best For |
| :--- | :--- | :---: | :--- |
| `standard_browser` | Eco/Full Browser Hand + `Page.reload` + Compact AXTree Snapshot + Click | ~150–450 ms | Complex interactive flows where DOM rendering must be observed at every step |
| `turbo_browser` | Pre-warmed Chromium `BrowserContext` pool + Server-Clock Calibration + direct pre-payment actions | ~40–120 ms | Sites requiring live JS execution/rendering at trigger time without cold-start tax |
| `hybrid_protocol` | Server-Clock Calibration + Pre-Warmed Keep-Alive HTTP Pool + Protocol Probe & Order Action + Instant Full-Chromium Payment Handoff | **<= 25 ms** (loopback < 2 ms) | Exact countdown drops and JSON-backed restock triggers where wire-speed dispatch matters |

### 1.1 Four Architectural Pillars of `hybrid_protocol`

```mermaid
flowchart LR
    A["T - 30s: Pre-Warm Phase"] --> B["Server-Clock Calibration (HTTP Date + RTT/2)"]
    A --> C["Keep-Alive HTTP Pool Warmup (TCP/TLS)"]
    A --> D["Full-Chromium Enclave Hand Pre-Warmed"]
    B --> E["Sub-ms Wake Timer at Adjusted T0"]
    C --> F["Protocol Probe (GET /api/stock, ETag/304)"]
    E --> F
    F -- "Match" --> G["Protocol Action (POST /api/order -> checkout_url + order_id)"]
    G --> H["Instant Full-Chromium Handoff -> checkout_url"]
    D --> H
    H --> I["waiting_human_payment (Zero-Restart Focus Takeover + Desktop Alert)"]
```

1. **Server-Clock Calibration (`calibrate_server_clock = true`)**
   - Before trigger time, `sahasrad` sends lightweight `HEAD`/`GET` probes against the target origin, inspects the HTTP `Date` header (and optional high-resolution server timestamp headers), compensates by `RTT / 2`, and records `clock_offset_ms` and `probe_rtt_ms` on `ScheduleTaskSummary`.
   - Countdown tasks (`trigger.kind = "at"`) schedule their monotonic wakeup against server time rather than uncalibrated local wall-clock time.
2. **Pre-Warmed Keep-Alive HTTP Pool**
   - TCP and TLS handshakes are established during the pre-warm window so the trigger-moment request reuses an already open keep-alive socket with zero TLS setup cost.
   - Conditional `ETag` / `If-None-Match` (`respect_etag = true`) allows restock probes to receive tiny `304 Not Modified` responses when stock has not changed, minimizing bandwidth and merchant load.
3. **Declarative Protocol Probe & Action (`protocol_probe`, `protocol_action`)**
   - `protocol_probe` evaluates `match_json_path`, `match_contains`, and `absent_contains` directly on the HTTP response payload.
   - Once matched, `protocol_action` immediately dispatches the pre-payment order request over the warm connection, validates status within `[expected_status_min, expected_status_max]`, extracts `checkout_url` and `order_id` via JSONPath, and records `trigger_dispatch_latency_ms`.
4. **Instant Full-Chromium Payment Handoff**
   - Immediately upon receiving `checkout_url`, `sahasrad` hands the authenticated Enclave session and `checkout_url` directly into a pre-warmed Full Chromium Hand, pauses the schedule in `waiting_human_payment`, emits a desktop alert (`notify_desktop = true`), and opens zero-restart Focus Takeover for the user.

### 1.2 Strict Compliance & Safety Guardrails

Sahasra enforces non-negotiable compliance invariants across all three execution profiles:

- **Zero CAPTCHA / Anti-Bot Bypass**: Sahasra **never** solves, computes, or bypasses CAPTCHAs, sliders, Turnstile, or proof-of-work challenges. Detecting any verification challenge or guard keyword immediately transitions the task into `waiting_human_verification` for manual user takeover.
- **Mandatory Human Payment Handoff**: Every watch-and-order workflow halts at `waiting_human_payment` (`handoff_mode = "wait_for_human_payment"`). Sahasra never stores raw payment credentials or auto-submits payment confirmation.
- **Respectful Polling & ETag Hygiene**: Minimum poll interval floors remain enforced (`>= 500 ms`) and `respect_etag = true` is recommended for all restock monitors.

### 1.3 Locked Wire Contract (`/v1/schedules*`)

#### Request Extensions (`POST /v1/schedules`)

- `execution_profile?: "standard_browser" | "turbo_browser" | "hybrid_protocol"`
- `calibrate_server_clock?: boolean`
- `protocol_probe?: { url, method?, headers?, match_json_path?, match_contains?, absent_contains?, respect_etag? }`
- `protocol_action?: { url, method?, headers?, body?, extract_checkout_url_json_path?, extract_order_id_json_path?, expected_status_min?, expected_status_max? }`

#### Telemetry Extensions (`ScheduleTaskSummary`)

- `execution_profile?: ExecutionProfile`
- `clock_offset_ms?: number | null`
- `probe_rtt_ms?: number | null`
- `trigger_dispatch_latency_ms?: number | null`
- `trigger_dispatch_latency_us?: number | null`
- `checkout_url?: string | null`
- `order_id?: string | null`
- `persisted?: boolean`

The daemon derives the two dispatch fields from the same monotonic elapsed interval. Each field truncates to its stated unit. Older daemon responses and persisted schedules can omit the microsecond field.

- Hybrid protocol measures from the start of trigger dispatch through receipt and reading of the configured action response. Clock calibration, stock polling, checkout extraction, and browser handoff run outside this interval.
- Turbo browser measures from the start of pre-resolved dispatch through the acknowledged browser action, including any Full engine preparation in that path. A missing pre-resolved action leaves dispatch telemetry absent even if later handoff steps execute.
- Script pipeline measures the scheduled script call through its result, including browser materialization when requested. Standard browser schedules have no measured dispatch interval.

When a hybrid schedule has no protocol action, both fields are absent. A recorded zero reflects the resolution of the corresponding integer unit.

#### SDK Quick Example (TypeScript & Python)

```ts
import { createSahasraClient } from '@sahasra/sdk';

const client = createSahasraClient({ socketPath: `${process.env.HOME}/.sahasra/sahasrad.sock` });

const task = await client.createSchedule({
  name: '10am-drop-hybrid',
  enclave: 'shop',
  url: 'https://shop.example/item/limited-edition',
  trigger: { kind: 'at', run_at: '2026-12-03T10:00:00+08:00', prewarm_secs: 30 },
  handoff_mode: 'wait_for_human_payment',
  notify_desktop: true,
  execution_profile: 'hybrid_protocol',
  calibrate_server_clock: true,
  protocol_probe: {
    url: 'https://shop.example/api/stock?sku=LIMITED-01',
    method: 'GET',
    match_json_path: 'data.status',
    match_contains: 'available',
    absent_contains: 'sold_out',
    respect_etag: true,
  },
  protocol_action: {
    url: 'https://shop.example/api/order',
    method: 'POST',
    headers: { 'Content-Type': 'application/json' },
    body: JSON.stringify({ sku: 'LIMITED-01', qty: 1 }),
    extract_checkout_url_json_path: 'data.checkout_url',
    extract_order_id_json_path: 'data.order_id',
    expected_status_min: 200,
    expected_status_max: 299,
  },
});
```

```python
from sahasra_sdk import SahasraClient

with SahasraClient() as client:
    task = client.create_schedule(
        {
            "name": "10am-drop-hybrid",
            "enclave": "shop",
            "url": "https://shop.example/item/limited-edition",
            "trigger": {"kind": "at", "run_at": "2026-12-03T10:00:00+08:00", "prewarm_secs": 30},
            "handoff_mode": "wait_for_human_payment",
        },
        execution_profile="hybrid_protocol",
        calibrate_server_clock=True,
        protocol_probe={
            "url": "https://shop.example/api/stock?sku=LIMITED-01",
            "match_json_path": "data.status",
            "match_contains": "available",
            "respect_etag": True,
        },
        protocol_action={
            "url": "https://shop.example/api/order",
            "method": "POST",
            "body": '{"sku":"LIMITED-01","qty":1}',
            "extract_checkout_url_json_path": "data.checkout_url",
            "extract_order_id_json_path": "data.order_id",
        },
    )
```

---

## 2. Benchmark Gate BG-08 (`#bg-08-hybrid-protocol-latency-gate`)

`BG-08` validates end-to-end trigger latency and human payment handoff compliance in both offline harness mode and live-daemon mode:

| Metric | Target | Warn | Unit | Description |
| :--- | :---: | :---: | :---: | :--- |
| `hybrid_trigger_p95_ms` | `<= 25` | `<= 15` | `ms` | P95 hybrid scheduler dispatch in live mode. The offline harness times the local probe, action, and extraction together. |
| `hybrid_vs_browser_speedup_ratio` | `>= 10` | `>= 15` | `x` | P50 speedup of `HybridProtocol` over standard/turbo browser trigger path |
| `human_payment_handoff_pct` | `= 100` | — | `%` | Percentage of triggered runs entering `waiting_human_payment` with valid `checkout_url` |

Additional non-gated telemetry recorded in the JSON report: `trigger_dispatch_latency_ms`, `probe_rtt_ms`, `clock_offset_ms`, `standard_browser_trigger_p50_ms` (harness) / `turbo_browser_trigger_p95_ms` (live daemon).

Live BG-08 converts the daemon's microsecond samples to milliseconds when available and falls back to legacy millisecond samples. Both profiles need a dispatch sample for every measured round and a positive median to report speedup. Client create-to-handoff latency includes polling and is recorded separately.

Each live schedule has 15 seconds after creation to reach handoff. A failed, cancelled, or timed-out schedule fails BG-08, including during warmup. The report names the profile, round, and last observed state and retains measurements from completed sample rounds. When the daemon lacks the schedules endpoint, BG-08 reports a skip.

```bash
# Offline deterministic harness verification
bun run benchmarks/runner.ts --mode harness --gate bg08 --warmup 1 --rounds 3

# Live sahasrad verification against local mock shop server
bun run benchmarks/runner.ts --mode daemon --gate bg08 --socket ~/.sahasra/sahasrad.sock --warmup 1 --rounds 3
```

---

## 3. Zero-Disruption OTA Auto-Update & Config Hot-Reload (`/v1/system/*`)

Long-running local automation daemons cannot afford disruptive restarts in the middle of an active checkout takeover or countdown schedule. Sahasra's `/v1/system/*` control plane separates **discovery**, **background staging**, **busy-aware atomic swap**, **rollback**, and **configuration hot-reload**.

### 3.1 OTA Update Lifecycle State Machine

```mermaid
stateDiagram-v2
    [*] --> idle
    idle --> checking : POST /v1/system/update/check
    checking --> idle : Up to date
    checking --> available : Newer version in ota-manifest.json
    available --> staging : POST /v1/system/update/stage
    staging --> staged : SHA-256 + Ed25519 verified
    staging --> failed : Digest or signature mismatch
    staged --> deferred_busy : POST /v1/system/update/apply (defer_while_busy=true & hands/schedules active)
    deferred_busy --> applying : Active sessions drain (or force=true)
    staged --> applying : Idle apply / atomic checkpoint + binary swap
    applying --> applied : Health probe passes
    applying --> rolling_back : Post-swap health probe fails
    applied --> rolling_back : POST /v1/system/update/rollback
    rolling_back --> rolled_back : Previous binary restored
```

### 3.2 Cryptographic Verification & Atomic Swap Guarantees

1. **Manifest Discovery (`ota-manifest.json`)**: Lists `version`, `channel`, `published_at`, `release_notes`, and per-triple `artifacts` (`url`, `sha256`, `signature_b64`).
2. **SHA-256 + Ed25519 Verification**: `POST /v1/system/update/stage` downloads the target archive into an isolated staging directory, verifies the exact 64-hex SHA-256 digest, and validates the Ed25519 `signature_b64` against the pinned `public_key_b64`. Any mismatch aborts immediately before touching live binaries.
3. **Busy-Session Deferral**: `POST /v1/system/update/apply` with `{ "defer_while_busy": true }` inspects active Browser Hands and active countdown Schedules. If any session is live, the daemon returns `applied: false, deferred: true` with active counts instead of severing sessions. Passing `{ "dry_run": true }` validates readiness without swapping binaries; `{ "force": true }` overrides deferral when explicitly requested by the operator.
4. **Atomic Checkpoint, Backup & Automatic Rollback**: Prior to swapping binaries, `sahasrad` checkpoints resumable state and retains a versioned backup of the previous binary set. If post-swap startup fails or the operator calls `POST /v1/system/update/rollback`, the previous version is restored cleanly.

### 3.3 Zero-Downtime Config Hot-Reload (`POST /v1/system/reload`)

`POST /v1/system/reload` re-reads daemon configuration (`config_path`) and Enclave policy files (`enclaves_dir`) in-place, reporting `enclaves_loaded`, `changed_keys`, and non-fatal `warnings` without killing running Chromium Hands, breaking WebSocket screencast streams, or resetting countdown schedules.

### 3.4 `/v1/system/*` API & SDK Parity Table

| Endpoint | Request Body | TypeScript SDK | Python SDK (Sync & Async) |
| :--- | :--- | :--- | :--- |
| `GET /v1/system/update/status` | — | `client.getUpdateStatus()` | `client.get_update_status()` |
| `POST /v1/system/update/check` | `{ channel?, manifest_url? }` | `client.checkUpdate(req)` | `client.check_update(channel=..., manifest_url=...)` |
| `POST /v1/system/update/stage` | `{ version?, artifact_url?, sha256?, signature_b64?, manifest_url?, public_key_b64? }` | `client.stageUpdate(req)` | `client.stage_update(...)` |
| `POST /v1/system/update/apply` | `{ defer_while_busy?, force?, dry_run? }` | `client.applyUpdate(req)` | `client.apply_update(defer_while_busy=..., force=..., dry_run=...)` |
| `POST /v1/system/update/rollback` | `{}` | `client.rollbackUpdate()` | `client.rollback_update()` |
| `POST /v1/system/reload` | `{ config_path?, enclaves_dir? }` | `client.reloadConfig(req)` | `client.reload_config(config_path=..., enclaves_dir=...)` |

---

## 4. Zero-Actions-Cost Local Release Workflow & CI Quota Optimization

### 4.1 Why GitHub Actions Quota Was Exhausted

GitHub Actions applies a **10x billing multiplier** to `macos-latest` runners (and 2x to `windows-latest`) vs **1x** on `ubuntu-latest`. Running Rust workspace + Tauri Rust builds on `macos-latest` on every commit consumed the free-tier 2,000-minute monthly budget in just a handful of pushes.

### 4.2 CI Quota Rescue (`.github/workflows/ci.yml` & `.github/workflows/release.yml`)

1. **`.github/workflows/ci.yml` (~90% billing reduction)**:
   - Adds `paths-ignore` on `push` and `pull_request` for `docs/**`, `benchmarks/results/**`, `**/*.md`, and `LICENSE` so documentation and benchmark result updates incur **0 Actions minutes**.
   - Runs `rust-check`, `license-audit`, `desk-frontend`, `desk-tauri-rust`, and `sdk-benchmarks-packaging` strictly on `ubuntu-latest` (1x billing) by default.
   - Moves macOS verification into an opt-in `macos-check` job gated by `workflow_dispatch` input `include_macos` (default `false`).
2. **`.github/workflows/release.yml` (Selective Platform Dispatch)**:
   - Adds `workflow_dispatch` inputs `tag`, `build_linux` (default `true`), `build_windows` (default `true`), and `build_macos` (default `false`) while preserving the complete multi-platform matrix on tag pushes (`v*`) and keeping the Linux ARM64 cross-compilation packages (`libc6-dev-arm64-cross`, `linux-libc-dev-arm64-cross`) intact.
   - Disabled platform legs on `workflow_dispatch` never provision `macos-latest` or `windows-latest` runners.

### 4.3 Building & Publishing macOS Releases Locally for $0 (`scripts/local-release.sh`)

Use `scripts/local-release.sh` on an Apple Silicon or Intel Mac to compile release binaries, bundle `.tar.gz` (and optional Sahasra Desk `.dmg`), compute `SHA256SUMS.txt`, generate a signed `ota-manifest.json`, and upload directly to GitHub Releases with **zero GitHub Actions minutes**:

```bash
# 1. Preview full plan with zero filesystem mutations
./scripts/local-release.sh --dry-run --version 1.0.2 --skip-desk

# 2. Build local macOS CLI + Daemon archive, SHA256SUMS.txt, and ota-manifest.json
./scripts/local-release.sh --version 1.0.2 --out-dir dist/v1.0.2 --skip-desk

# 3. Optional: Sign with Ed25519 private key PEM & upload to GitHub Release v1.0.2
./scripts/local-release.sh \
  --version 1.0.2 \
  --out-dir dist/v1.0.2 \
  --sign-key-file ~/.sahasra/ota-ed25519.pem \
  --upload v1.0.2
```

#### Generated `ota-manifest.json` Schema

```json
{
  "version": "1.0.2",
  "channel": "stable",
  "published_at": "2026-12-03T08:00:00Z",
  "release_notes": "Sahasra v1.0.2 local zero-cost release build (darwin-arm64)",
  "artifacts": {
    "aarch64-apple-darwin": {
      "url": "https://github.com/EazyLee30/sahasra/releases/download/v1.0.2/sahasra-v1.0.2-darwin-arm64.tar.gz",
      "sha256": "<64-hex-sha256>",
      "signature_b64": "<optional-ed25519-base64-signature-or-null>"
    }
  }
}
```
