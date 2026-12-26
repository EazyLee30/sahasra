# `@sahasra/sdk`

Zero-dependency TypeScript SDK for the **Sahasra Control Plane** (`sahasrad`).

- **Zero runtime npm dependencies** — pure TypeScript using Bun / Web standard `fetch`, `WebSocket`, `AbortController`, and `URL`.
- **1:1 Rust wire parity** — exact `snake_case` DTOs, enums, error taxonomy (`ErrorCode`), Phase 4–7 hibernation/migration/DAG/Multi-Cursor/proxy/engine-matrix/L3-isolation/audit-export/multi-kind-Hands/licensing/RBAC/fleet contracts, `v0.2.0-mvp` screencast/input/RAM Governor contracts, and `DaemonEvent` discriminated unions mirroring `sahasra-core`, `sahasra-runtime`, `sahasra-swarm`, `sahasra-net`, and `sahasra-vault`.
- **Dual transport** — native Unix Domain Socket (`~/.sahasra/sahasrad.sock` via Bun `fetch(..., { unix })`) and HTTP + Bearer token (`SAHASRA_DEBUG_HTTP` / remote control planes).
- **Live WebSocket streams** — typed `AsyncIterable<DaemonEvent>` over `/v1/events` and `AsyncIterable<ScreencastWireFrame>` over `/v1/hands/{id}/stream` with clean `AbortSignal` and `break` teardown.

## Quick Start

### Unix Domain Socket (Default Local Daemon)

```ts
import { createSahasraClient } from './src/index.ts';

const client = createSahasraClient({
  socketPath: `${process.env.HOME}/.sahasra/sahasrad.sock`,
});

const health = await client.health();
console.log(health.status, health.edition, health.active_hands);

const hand = await client.createHand({
  name: 'research',
  enclave: 'default',
  url: 'https://example.com',
  engine_mode: 'full',
  interaction_mode: 'headless',
});

const snap = await client.snapshot(hand.hand_id, { mode: 'full' });
console.log(snap.text);

await client.deleteHand(hand.hand_id);
```

### HTTP + Bearer Token & Live Event Streaming

```ts
import { SahasraClient, isSahasraApiError } from './src/index.ts';

const client = new SahasraClient({
  baseUrl: 'http://127.0.0.1:8787',
  bearerToken: process.env.SAHASRA_TOKEN,
  timeoutMs: 10_000,
});

const controller = new AbortController();

try {
  for await (const event of client.subscribeEvents({
    topics: ['hand', 'cursor', 'takeover'],
    handIds: ['h1'],
    signal: controller.signal,
  })) {
    if (event.type === 'takeover_requested') {
      console.log(`Takeover requested on ${event.hand_id}: ${event.reason}`);
      controller.abort();
    }
  }
} catch (err) {
  if (isSahasraApiError(err)) {
    console.error(err.code, err.httpStatus, err.requestId, err.message, err.hint);
  }
}
```

## Guarded browser actions

Use a live Chromium Hand and an element handle from a recent full snapshot. Retain the canonical Hand ID and a fresh operation ID for each attempt.

```ts
const operationId = crypto.randomUUID();
const result = await client.execute(handId, {
  operation_id: operationId,
  if_rev: snapshot.rev,
  actions: [
    { kind: 'fill_digits', handle, text: '1234' },
    { kind: 'wait_for_value', handle, text: '12 34', stable_ms: 100, timeout_ms: 2000 },
  ],
  return_diff: true, expected_rev: snapshot.rev, return_snapshot: true,
});
console.log(result.execution.outcome, result.diff);
```

Use `if_rev`, `if_url` or `if_tab_id` for preconditions. `expected_rev` selects the diff baseline. `return_snapshot` adds the structured diff when `return_diff` is true. Use `fill` for exact text and `fill_digits` only for fields that reformat ASCII digits. For secondary clicks use `{ kind: 'pointer_click', handle, button: 'right' }`. Only primary clicks accept `modifiers`.

After an interrupted write, read `await client.getOperation(handId, operationId)` and inspect the current page. Even a failed step may have side effects. `SahasraApiError.execution` can carry partial evidence. A confirmed predicate describes the observed UI. The SDK requires a daemon with `/execute` support and never falls back to a second write.

## Phase 4–6 Workflows (Hibernation, Migration, DAGs, Multi-Cursor & Enclave Proxy)

```ts
import { createSahasraClient } from './src/index.ts';

const client = createSahasraClient({ baseUrl: 'http://127.0.0.1:8787' });

// 1. Hibernate & Wake with checkpoint recovery
const hibernated = await client.hibernateHand('h1', {
  reason: 'idle-reclaim',
  save_checkpoint: true,
});
console.log(hibernated.state, hibernated.rss_mb, hibernated.checkpoint_saved);

const woken = await client.resume('h1', { from_hibernate: true });
console.log(woken.state, woken.cookie_url_recovery_pct, woken.local_storage_recovery_pct);

// 2. Eco <-> Full engine migration
const migration = await client.migrateHand('h1', {
  target_mode: 'full',
  preserve_cookies: true,
  preserve_local_storage: true,
});
console.log(migration.migrated, migration.cookies_migrated, migration.warnings);

// 3. Workflow DAG runs & human approval gates
const dag = await client.startDagRun({
  workflow_name: 'checkout-review',
  nodes: [
    { id: 'open', kind: { kind: 'browser', enclave: 'default', url: 'https://example.com' } },
    {
      id: 'approve',
      depends_on: ['open'],
      kind: { kind: 'approval_gate', prompt: 'Approve purchase?', required_reviewers: 1 },
    },
  ],
});
if (dag.state.state === 'paused_for_approval') {
  await client.approveDagNode(dag.run_id, {
    node_id: 'approve',
    approved: true,
    reviewer: 'alice',
    resume: true,
  });
}

// 4. Multi-Cursor semantic broadcast
await client.createMultiCursorGroup({ group_id: 'sync-1', leader: 'h1', followers: ['h2', 'h3'] });
const receipt = await client.broadcastMultiCursor('sync-1', {
  action: {
    kind: 'type',
    target: { role: 'textbox', name: 'Email' },
    text_template: '{{email}}',
  },
  variables: { h2: { email: 'a@example.com' }, h3: { email: 'b@example.com' } },
});
console.log(receipt.delivered, receipt.skipped, receipt.failed);

// 5. Enclave Proxy lifecycle & graceful daemon shutdown
const proxy = await client.startEnclaveProxy('default', {
  routing_mode: 'proxy',
  fail_closed: true,
  strict_isolation: true,
});
console.log(proxy.running, proxy.listen_addr, proxy.stats);
await client.stopEnclaveProxy('default');
await client.shutdownDaemon({ reason: 'maintenance' });
```

## Live Screencast, Human Takeover Input & RAM Governor (`v0.2.0-mvp`)

```ts
import { createSahasraClient } from './src/index.ts';

const client = createSahasraClient({
  baseUrl: 'http://127.0.0.1:8787',
  bearerToken: process.env.SAHASRA_TOKEN,
});

// 1. Live Screencast WebSocket streaming (/v1/hands/{id}/stream)
// Note: Standard and Bun native WebSocket constructors do not support Unix Domain
// Sockets (`{ unix }`). Use `baseUrl`/`url`, or pass a custom `webSocketFactory`.
const streamAbort = new AbortController();
setTimeout(() => streamAbort.abort(), 1_000);

for await (const frame of client.subscribeScreencast('h1', {
  fps: 24,
  quality: 70,
  max_width: 1280,
  max_height: 720,
  signal: streamAbort.signal,
})) {
  console.log(frame.seq, frame.format, `${frame.width}x${frame.height}`, frame.fps_target);
}

// 2. Human Takeover input forwarding (/v1/hands/{id}/input)
const clickAck = await client.sendHandInput('h1', {
  kind: 'pointer',
  event: 'down',
  x: 640,
  y: 360,
  button: 'left',
  click_count: 1,
});
const keyAck = await client.sendHandInput('h1', {
  kind: 'key',
  event: 'char',
  key: 'a',
  text: 'a',
});
console.log(clickAck.accepted, clickAck.rtt_ms, keyAck.accepted, keyAck.rtt_ms);

// 3. RAM Governor status & dry-run / live eviction enforcement
const govStatus = await client.getGovernorStatus();
console.log(govStatus.watermark, govStatus.used_mb, govStatus.limit_mb, govStatus.overshoot_pct);

const dryRun = await client.enforceGovernor({ dry_run: true });
const enforced = await client.enforceGovernor({
  dry_run: false,
  force_target_mb: 1024,
});
console.log(dryRun.evicted_hands, enforced.evicted_hands, enforced.enforcement_ms);
```

## Phase 4–7 Ecosystem, Multi-Kind Hands, Isolation, RBAC & Fleet

```ts
import { createSahasraClient } from './src/index.ts';

const client = createSahasraClient({
  baseUrl: 'http://127.0.0.1:8787',
  bearerToken: process.env.SAHASRA_TOKEN,
});

// 1. Scoped snapshots, rich actions & DevTools observability (Wave L)
const scoped = await client.snapshot('h1', {
  mode: 'full',
  selector: '#main',
  include_text: true,
});
await client.batch('h1', {
  actions: [
    { kind: 'hover', handle: '@h1:e2' },
    { kind: 'select', handle: '@h1:e3', value: 'pro' },
    { kind: 'scroll', handle: '@h1:e4', delta_y: 480 },
    { kind: 'wait_for_text', text: 'Saved', timeout_ms: 5_000 },
    { kind: 'wait_for_url', pattern: '/dashboard', timeout_ms: 5_000 },
    { kind: 'wait_for_selector', selector: '[data-ready="true"]', timeout_ms: 5_000 },
  ],
});
const consoleLogs = await client.consoleLogs('h1', { level: 'error', limit: 20 });
const netLogs = await client.networkLogs('h1', { status_min: 400, failed_only: true });
const shot = await client.captureScreenshot('h1', {
  full_page: false,
  format: 'png',
  selector: '#main',
});
console.log(scoped.rev, consoleLogs.total_captured, netLogs.entries.length, shot.byte_len);

// 2. Resume checkpointed DAG runs, inspect Engine Matrix, Enclave L3 Isolation & Audit Chain Export
const resumedDag = await client.resumeDagRun('dag_01', { concurrency: 4 });
const engines = await client.getEngineMatrix();
const isolation = await client.getEnclaveIsolation('default');
const auditBundle = await client.exportAudit({ format: 'jsonl', enclave: 'default', limit: 100 });
console.log(resumedDag.state, engines.default_eco_engine, isolation.host_capabilities.backend, auditBundle.chain_valid);

// 2. Multi-Kind Hands: ApiHand (REST/GraphQL), McpHand, and DesktopHand
const apiRes = await client.invokeApiHand({
  enclave: 'default',
  request: { method: 'GET', url: 'https://api.example.com/v1/status' },
});
const mcpRes = await client.callMcpHand({
  enclave: 'default',
  allowed_tools: ['search_docs'],
  mock: true,
  tool_name: 'search_docs',
  arguments: { query: 'enclave isolation' },
});
const deskRes = await client.runDesktopAction({
  enclave: 'supervised-ops',
  approved: true,
  use_mock: true,
  action: { kind: 'list_windows' },
});
console.log(apiRes.status_code, mcpRes.is_error, deskRes.windows.length);

// 3. Offline Ed25519 Licensing, Team RBAC & Cloud Hybrid Fleet Overflow
const verify = await client.verifyLicense({ license_key: process.env.SAHASRA_LICENSE_KEY! });
if (verify.valid) {
  await client.activateLicense({ license_key: process.env.SAHASRA_LICENSE_KEY! });
}
const rbac = await client.getRbacStatus();
const minted = await client.mintRbacToken({
  principal: 'ci-runner@example.com',
  role: 'operator',
  allowed_enclaves: ['default'],
  ttl_secs: 86_400,
});
await client.registerFleetNode({
  node_id: 'node-us-east-1',
  region: 'us-east-1',
  endpoint_url: 'https://node-us-east-1.fleet.internal:8443',
  total_ram_mb: 16_384,
  max_hands: 32,
});
const fleet = await client.getFleetSnapshot();
const plan = await client.planFleetPlacement({ estimated_ram_mb: 512, preferred_region: 'us-east-1' });
await client.removeFleetNode('node-us-east-1');
console.log(rbac.mode, minted.token_id, fleet.total_nodes, plan.target);
```

## Client API Surface

| Method | Endpoint | Return Type |
| :--- | :--- | :--- |
| `health(signal?)` | `GET /v1/health` | `HealthResponse` |
| `license(signal?)` | `GET /v1/license` | `LicenseStatusResponse` |
| `activateLicense(req, signal?)` | `POST /v1/license/activate` | `LicenseStatusResponse` |
| `verifyLicense(req, signal?)` | `POST /v1/license/verify` | `LicenseVerifyResponse` |
| `getEngineMatrix(signal?)` | `GET /v1/engines` | `EngineMatrixReport` |
| `listHands(query?, signal?)` | `GET /v1/hands` | `HandSummary[]` |
| `createHand(req, signal?)` | `POST /v1/hands` | `HandSummary` |
| `getHand(handId, signal?)` | `GET /v1/hands/{id}` | `HandSummary` |
| `deleteHand(handId, signal?)` | `DELETE /v1/hands/{id}` | `DeleteHandResponse` |
| `navigate(handId, req, signal?)` | `POST /v1/hands/{id}/navigate` | `ActResponse` |
| `snapshot(handId, req?, signal?)` | `POST /v1/hands/{id}/snapshot` | `SnapshotResponse` |
| `act(handId, req, signal?)` | `POST /v1/hands/{id}/act` | `ActResponse` |
| `batch(handId, req, signal?)` | `POST /v1/hands/{id}/batch` | `ActResponse` |
| `execute(handId, req, signal?)` | `POST /v1/hands/{id}/execute` | `ExecuteResponse` |
| `getOperation(handId, operationId, signal?)` | `GET /v1/hands/{id}/operations/{operationId}` | `ExecutionProgress` |
| `consoleLogs(handId, query?, signal?)` | `GET /v1/hands/{id}/console` | `ConsoleLogResponse` |
| `networkLogs(handId, query?, signal?)` | `GET /v1/hands/{id}/network` | `NetworkLogResponse` |
| `captureScreenshot(handId, req?, signal?)` / `screenshot(...)` | `POST /v1/hands/{id}/screenshot` | `ScreenshotResponse` |
| `takeover(handId, req?, signal?)` | `POST /v1/hands/{id}/takeover` | `HandSummary` |
| `resume(handId, req?, signal?)` | `POST /v1/hands/{id}/resume` | `ResumeHandResponse` |
| `hibernateHand(handId, req?, signal?)` | `POST /v1/hands/{id}/hibernate` | `HibernateHandResponse` |
| `migrateHand(handId, req, signal?)` | `POST /v1/hands/{id}/migrate` | `MigrationReport` |
| `sendHandInput(handId, req, signal?)` | `POST /v1/hands/{id}/input` | `HumanInputResponse` |
| `subscribeScreencast(handId, options?)` | `WS /v1/hands/{id}/stream` | `AsyncIterable<ScreencastWireFrame>` |
| `invokeApiHand(req, signal?)` | `POST /v1/hands/api/invoke` | `ApiResponseResult` |
| `callMcpHand(req, signal?)` | `POST /v1/hands/mcp/call` | `McpToolCallResult` |
| `runDesktopAction(req, signal?)` | `POST /v1/hands/desktop/action` | `DesktopActionResult` |
| `getGovernorStatus(signal?)` | `GET /v1/governor/status` | `RamGovernorStatus` |
| `enforceGovernor(req?, signal?)` | `POST /v1/governor/enforce` | `RamGovernorEnforceResponse` |
| `startSwarmRun(req, signal?)` | `POST /v1/swarms` | `SwarmRunStatus` |
| `getSwarmRun(swarmId, signal?)` | `GET /v1/swarms/{id}` | `SwarmRunStatus` |
| `listSwarmRuns(signal?)` | `GET /v1/swarms` | `SwarmRunStatus[]` |
| `startDagRun(req, signal?)` | `POST /v1/dags/runs` | `DagRunOutcome` |
| `listDagRuns(signal?)` | `GET /v1/dags/runs` | `DagRunOutcome[]` |
| `getDagRun(runId, signal?)` | `GET /v1/dags/runs/{id}` | `DagRunOutcome` |
| `approveDagNode(runId, req, signal?)` | `POST /v1/dags/runs/{id}/approve` | `DagRunOutcome` |
| `resumeDagRun(runId, req?, signal?)` | `POST /v1/dags/runs/{id}/resume` | `DagRunSummary` |
| `createMultiCursorGroup(req, signal?)` | `POST /v1/multicursor/groups` | `MultiCursorGroupSummary` |
| `listMultiCursorGroups(signal?)` | `GET /v1/multicursor/groups` | `MultiCursorGroupSummary[]` |
| `broadcastMultiCursor(groupId, req, signal?)` | `POST /v1/multicursor/groups/{id}/broadcast` | `BroadcastReceipt` |
| `startEnclaveProxy(enclave, req?, signal?)` | `POST /v1/enclaves/{name}/proxy/start` | `EnclaveProxyStatus` |
| `stopEnclaveProxy(enclave, signal?)` | `POST /v1/enclaves/{name}/proxy/stop` | `EnclaveProxyStatus` |
| `getEnclaveProxyStatus(enclave, signal?)` | `GET /v1/enclaves/{name}/proxy/status` | `EnclaveProxyStatus` |
| `getEnclaveIsolation(enclave, signal?)` | `GET /v1/enclaves/{name}/isolation` | `EnclaveIsolationReport` |
| `getRbacStatus(signal?)` | `GET /v1/rbac/status` | `RbacStatusResponse` |
| `mintRbacToken(req, signal?)` | `POST /v1/rbac/tokens` | `MintTokenResponse` |
| `getFleetSnapshot(signal?)` | `GET /v1/fleet/nodes` | `FleetSnapshot` |
| `registerFleetNode(req, signal?)` | `POST /v1/fleet/nodes` | `CloudNodeSpec` |
| `removeFleetNode(nodeId, signal?)` | `DELETE /v1/fleet/nodes/{id}` | `RemoveFleetNodeResponse` |
| `planFleetPlacement(req, signal?)` | `POST /v1/fleet/plan` | `FleetPlacementDecision` |
| `shutdownDaemon(req?, signal?)` | `POST /v1/shutdown` | `ShutdownDaemonResponse` |
| `listAudit(query?, signal?)` | `GET /v1/audit` | `AuditRecord[]` |
| `exportAudit(query?, signal?)` | `GET /v1/audit/export` | `AuditExportResponse` |
| `subscribeEvents(options?)` | `WS /v1/events` | `AsyncIterable<DaemonEvent>` |

Every HTTP method accepts an optional trailing `AbortSignal` or `{ signal?, timeoutMs?, headers? }`.

## Type-Checking & Tests

```sh
# Standalone strict TypeScript check (zero node_modules required)
tsc --noEmit -p sdk/typescript/tsconfig.json

# Run Bun test suite
bun test sdk/typescript/tests/client.test.ts
```

For a live browser check, use Python 3.10+, Bun, Chrome and a prebuilt release daemon on a host with Unix sockets. This runs all three client paths against an isolated temporary profile and a loopback fixture.

```sh
python3 -B scripts/tests/test_browser_sdks.py --bin-dir target/release
```
