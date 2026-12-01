# `@sahasra/sdk`

Zero-dependency TypeScript SDK for the **Sahasra Control Plane** (`sahasrad`).

- **Zero runtime npm dependencies** — pure TypeScript using Bun / Web standard `fetch`, `WebSocket`, `AbortController`, and `URL`.
- **1:1 Rust `sahasra-core` wire parity** — exact `snake_case` DTOs, enums, error taxonomy (`ErrorCode`), and `DaemonEvent` discriminated unions.
- **Dual transport** — native Unix Domain Socket (`~/.sahasra/sahasrad.sock` via Bun `fetch(..., { unix })`) and HTTP + Bearer token (`SAHASRA_DEBUG_HTTP` / remote control planes).
- **Live WebSocket events** — typed `AsyncIterable<DaemonEvent>` over `/v1/events` with clean `AbortSignal` and `break` teardown.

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
| `resume(handId, req?, signal?)` | `POST /v1/hands/{id}/resume` | `HandSummary` |
| `startSwarmRun(req, signal?)` | `POST /v1/swarms` | `SwarmRunStatus` |
| `getSwarmRun(swarmId, signal?)` | `GET /v1/swarms/{id}` | `SwarmRunStatus` |
| `listSwarmRuns(signal?)` | `GET /v1/swarms` | `SwarmRunStatus[]` |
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
