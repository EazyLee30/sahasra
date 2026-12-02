# `@sahasra/sdk`

Zero-dependency TypeScript SDK for the **Sahasra Control Plane** (`sahasrad`).

- **Zero runtime npm dependencies** — pure TypeScript using Bun / Web standard `fetch`, `WebSocket`, `AbortController`, and `URL`.
- **1:1 Rust wire parity** — exact `snake_case` DTOs, enums, error taxonomy (`ErrorCode`), Phase 4–6 hibernation/migration/DAG/Multi-Cursor/proxy contracts, `v0.2.0-mvp` screencast/input/RAM Governor contracts, and `DaemonEvent` discriminated unions mirroring `sahasra-core`, `sahasra-runtime`, `sahasra-swarm`, and `sahasra-net`.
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

## Client API Surface

| Method | Endpoint | Return Type |
| :--- | :--- | :--- |
| `health(signal?)` | `GET /v1/health` | `HealthResponse` |
| `license(signal?)` | `GET /v1/license` | `LicenseStatusResponse` |
| `listHands(query?, signal?)` | `GET /v1/hands` | `HandSummary[]` |
| `createHand(req, signal?)` | `POST /v1/hands` | `HandSummary` |
| `getHand(handId, signal?)` | `GET /v1/hands/{id}` | `HandSummary` |
| `deleteHand(handId, signal?)` | `DELETE /v1/hands/{id}` | `DeleteHandResponse` |
| `navigate(handId, req, signal?)` | `POST /v1/hands/{id}/navigate` | `ActResponse` |
| `snapshot(handId, req?, signal?)` | `POST /v1/hands/{id}/snapshot` | `SnapshotResponse` |
| `act(handId, req, signal?)` | `POST /v1/hands/{id}/act` | `ActResponse` |
| `batch(handId, req, signal?)` | `POST /v1/hands/{id}/batch` | `ActResponse` |
| `takeover(handId, req?, signal?)` | `POST /v1/hands/{id}/takeover` | `HandSummary` |
| `resume(handId, req?, signal?)` | `POST /v1/hands/{id}/resume` | `ResumeHandResponse` |
| `hibernateHand(handId, req?, signal?)` | `POST /v1/hands/{id}/hibernate` | `HibernateHandResponse` |
| `migrateHand(handId, req, signal?)` | `POST /v1/hands/{id}/migrate` | `MigrationReport` |
| `sendHandInput(handId, req, signal?)` | `POST /v1/hands/{id}/input` | `HumanInputResponse` |
| `subscribeScreencast(handId, options?)` | `WS /v1/hands/{id}/stream` | `AsyncIterable<ScreencastWireFrame>` |
| `getGovernorStatus(signal?)` | `GET /v1/governor/status` | `RamGovernorStatus` |
| `enforceGovernor(req?, signal?)` | `POST /v1/governor/enforce` | `RamGovernorEnforceResponse` |
| `startSwarmRun(req, signal?)` | `POST /v1/swarms` | `SwarmRunStatus` |
| `getSwarmRun(swarmId, signal?)` | `GET /v1/swarms/{id}` | `SwarmRunStatus` |
| `listSwarmRuns(signal?)` | `GET /v1/swarms` | `SwarmRunStatus[]` |
| `startDagRun(req, signal?)` | `POST /v1/dags/runs` | `DagRunOutcome` |
| `listDagRuns(signal?)` | `GET /v1/dags/runs` | `DagRunOutcome[]` |
| `getDagRun(runId, signal?)` | `GET /v1/dags/runs/{id}` | `DagRunOutcome` |
| `approveDagNode(runId, req, signal?)` | `POST /v1/dags/runs/{id}/approve` | `DagRunOutcome` |
| `createMultiCursorGroup(req, signal?)` | `POST /v1/multicursor/groups` | `MultiCursorGroupSummary` |
| `listMultiCursorGroups(signal?)` | `GET /v1/multicursor/groups` | `MultiCursorGroupSummary[]` |
| `broadcastMultiCursor(groupId, req, signal?)` | `POST /v1/multicursor/groups/{id}/broadcast` | `BroadcastReceipt` |
| `startEnclaveProxy(enclave, req?, signal?)` | `POST /v1/enclaves/{name}/proxy/start` | `EnclaveProxyStatus` |
| `stopEnclaveProxy(enclave, signal?)` | `POST /v1/enclaves/{name}/proxy/stop` | `EnclaveProxyStatus` |
| `getEnclaveProxyStatus(enclave, signal?)` | `GET /v1/enclaves/{name}/proxy/status` | `EnclaveProxyStatus` |
| `shutdownDaemon(req?, signal?)` | `POST /v1/shutdown` | `ShutdownDaemonResponse` |
| `listAudit(query?, signal?)` | `GET /v1/audit` | `AuditRecord[]` |
| `subscribeEvents(options?)` | `WS /v1/events` | `AsyncIterable<DaemonEvent>` |

Every HTTP method accepts an optional trailing `AbortSignal` or `{ signal?, timeoutMs?, headers? }`.

## Type-Checking & Tests

```sh
# Standalone strict TypeScript check (zero node_modules required)
tsc --noEmit -p sdk/typescript/tsconfig.json

# Run Bun test suite
bun test sdk/typescript/tests/client.test.ts
```
