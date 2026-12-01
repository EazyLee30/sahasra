import { afterAll, beforeAll, beforeEach, describe, expect, test } from 'bun:test';
import { mkdtempSync, rmSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import {
  COMMERCIAL_FEATURES,
  createSahasraClient,
  DAEMON_EVENT_TYPES,
  ERROR_CODES,
  isDaemonEvent,
  isSahasraApiError,
  parseDaemonEvent,
  SahasraApiError,
  SahasraClient,
  type ActKind,
  type ActResponse,
  type ApiEnvelope,
  type AuditRecord,
  type DaemonEvent,
  type DeleteHandResponse,
  type EventSubscribeFrame,
  type HandSummary,
  type HealthResponse,
  type LicenseStatusResponse,
  type SnapshotResponse,
  type SwarmRunStatus,
} from '../src/index.ts';

interface RecordedRequest {
  method: string;
  pathname: string;
  rawPath: string;
  searchParams: Record<string, string>;
  headers: Record<string, string>;
  body: unknown;
}

interface WsClientState {
  mode: string;
  authHeader: string | null;
  tokenQuery: string | null;
  receivedFrames: string[];
}

const TEST_TOKEN = 'sahasra-test-bearer-token-256bit';
const ISO_NOW = '2026-12-01T14:40:00.000Z';

function makeHandSummary(overrides: Partial<HandSummary> = {}): HandSummary {
  return {
    hand_id: 'h1',
    name: 'research',
    enclave: 'default',
    kind: 'browser',
    engine_mode: 'full',
    engine: 'chromium',
    interaction_mode: 'headless',
    state: 'running',
    url: 'https://example.com',
    title: 'Example Domain',
    rss_mb: 148,
    pid: 42100,
    snapshot_rev: 3,
    created_at: ISO_NOW,
    updated_at: ISO_NOW,
    ...overrides,
  };
}

function makeHealthResponse(socketPath = '/tmp/sahasrad.sock'): HealthResponse {
  return {
    status: 'ok',
    version: '0.1.0',
    pid: 48210,
    uptime_secs: 120,
    edition: 'community',
    active_hands: 2,
    total_rss_mb: 312,
    max_ram_mb: 2048,
    socket_path: socketPath,
  };
}

function makeLicenseResponse(): LicenseStatusResponse {
  return {
    edition: 'pro',
    valid: true,
    license_id: 'lic_01JEV8TEST',
    holder: 'dev@example.com',
    seats: 2,
    issued_at: ISO_NOW,
    expires_at: '2027-12-01T14:40:00.000Z',
    major_version_cap: 1,
    enabled_features: [
      'core_runtime',
      'cli_and_tui',
      'local_enclave_and_swarm',
      'standard_mcp',
      'open_source_drivers',
      'desk_advanced_swarm_grid',
      'semantic_multi_window_sync_pro',
      'network_audit_replay',
      'vault_encrypted_backup_and_templates',
    ],
    license_path: '/Users/dev/.sahasra/license.key',
  };
}

function makeSnapshotResponse(overrides: Partial<SnapshotResponse> = {}): SnapshotResponse {
  return {
    hand_id: 'h1',
    rev: 4,
    url: 'https://example.com/checkout',
    title: 'Checkout',
    changed: true,
    mode: 'full',
    nodes: [
      {
        handle: '@h1:e1',
        role: 'textbox',
        name: 'Promo code',
        value: '',
        focusable: true,
      },
      {
        handle: '@h1:e2',
        role: 'button',
        name: 'Apply',
        value: null,
        focusable: true,
      },
    ],
    removed_handles: [],
    text: '@h1:e1 textbox "Promo code" value=""\n@h1:e2 button "Apply"',
    ...overrides,
  };
}

function makeSwarmStatus(swarmId = 'sw_01'): SwarmRunStatus {
  return {
    swarm_id: swarmId,
    total: 2,
    completed: 1,
    failed: 0,
    running: 1,
    results: [
      {
        task_id: 't1',
        hand_id: 'h1',
        state: 'succeeded',
        url: 'https://example.com/docs',
        elapsed_ms: 420,
        snapshot_rev: 2,
        output: 'ok',
        error: null,
      },
      {
        task_id: 't2',
        hand_id: 'h2',
        state: 'running',
        url: 'https://example.com/spa',
        elapsed_ms: 110,
        snapshot_rev: null,
        output: null,
        error: null,
      },
    ],
  };
}

function makeAuditRecord(overrides: Partial<AuditRecord> = {}): AuditRecord {
  return {
    id: '019381a4-7b2c-7e11-9a10-4f88c2100a01',
    timestamp: ISO_NOW,
    enclave: 'default',
    hand_id: 'h1',
    actor: 'claude-code',
    action: 'hand.create',
    outcome: 'ok',
    metadata: { url: 'https://example.com' },
    ...overrides,
  };
}

function makeAllDaemonEvents(): DaemonEvent[] {
  return [
    {
      type: 'hand_state_changed',
      hand_id: 'h1',
      from: 'starting',
      to: 'running',
      interaction_mode: 'headless',
      url: 'https://example.com',
      rss_mb: 140,
      reason: null,
      timestamp: ISO_NOW,
    },
    {
      type: 'cursor_moved',
      hand_id: 'h1',
      actor: 'claude-code',
      color_token: 'cyan-500',
      x: 642.5,
      y: 418.0,
      viewport_width: 1280,
      viewport_height: 800,
      target_handle: '@h1:e2',
      label: 'Apply',
      timestamp: ISO_NOW,
    },
    {
      type: 'screencast_frame',
      hand_id: 'h1',
      frame_id: 7,
      format: 'jpeg',
      width: 640,
      height: 360,
      data_b64: 'AAAA',
      timestamp: ISO_NOW,
    },
    {
      type: 'takeover_requested',
      hand_id: 'h1',
      requested_by: 'claude-code',
      reason: 'MFA challenge',
      url: 'https://app.example.com/2fa',
      timestamp: ISO_NOW,
    },
    {
      type: 'ram_pressure_warning',
      used_mb: 1850,
      limit_mb: 2048,
      active_hands: 6,
      watermark: 'hard',
      affected_hands: ['h4', 'h5'],
      timestamp: ISO_NOW,
    },
    {
      type: 'audit_logged',
      record: makeAuditRecord(),
    },
  ];
}

function jsonEnvelope<T>(
  data: T,
  status = 200,
  extraHeaders?: Record<string, string>,
  requestId = 'req_meta_default',
): Response {
  const envelope: ApiEnvelope<T> = {
    ok: true,
    data,
    error: null,
    meta: {
      request_id: requestId,
      daemon_version: '0.1.0',
      timestamp: ISO_NOW,
    },
  };
  return new Response(JSON.stringify(envelope), {
    status,
    headers: {
      'content-type': 'application/json; charset=utf-8',
      ...extraHeaders,
    },
  });
}

describe('Sahasra TypeScript SDK — HTTP + WebSocket Control Plane', () => {
  let server: Bun.Server<WsClientState>;
  let baseUrl: string;
  let recordedRequests: RecordedRequest[] = [];
  let wsObservedAuthHeaders: Array<string | null> = [];
  let wsObservedTokenQueries: Array<string | null> = [];
  let wsObservedSubscribeFrames: EventSubscribeFrame[] = [];
  let wsClosedCount = 0;
  let activeServerSockets = new Set<Bun.ServerWebSocket<WsClientState>>();

  let listHandsWrapped = false;
  let listSwarmsWrapped = false;
  let listAuditWrapped = false;
  let nextErrorMode:
    | null
    | 'meta_429'
    | 'header_403'
    | 'ok200_envelope_false'
    | 'plain_503'
    | 'invalid_json_200'
    | 'null_data_200'
    | 'slow_response' = null;

  beforeAll(() => {
    server = Bun.serve<WsClientState>({
      hostname: '127.0.0.1',
      port: 0,
      async fetch(req, srv) {
        const url = new URL(req.url);

        if (url.pathname === '/v1/events') {
          const mode = url.searchParams.get('mode') ?? 'all_events';
          const upgraded = srv.upgrade(req, {
            data: {
              mode,
              authHeader: req.headers.get('authorization'),
              tokenQuery: url.searchParams.get('token'),
              receivedFrames: [],
            },
          });
          if (upgraded) {
            return undefined;
          }
          return new Response('WebSocket upgrade failed', { status: 400 });
        }

        const headers: Record<string, string> = {};
        req.headers.forEach((value, key) => {
          headers[key.toLowerCase()] = value;
        });

        let body: unknown = undefined;
        if (req.method !== 'GET' && req.method !== 'HEAD' && req.method !== 'DELETE') {
          const raw = await req.text();
          if (raw.length > 0) {
            body = JSON.parse(raw) as unknown;
          }
        }

        const searchParams: Record<string, string> = {};
        url.searchParams.forEach((value, key) => {
          searchParams[key] = value;
        });

        recordedRequests.push({
          method: req.method,
          pathname: url.pathname,
          rawPath: req.url,
          searchParams,
          headers,
          body,
        });

        if (nextErrorMode !== null) {
          const mode = nextErrorMode;
          nextErrorMode = null;

          if (mode === 'slow_response') {
            await Bun.sleep(250);
            return jsonEnvelope(makeHealthResponse());
          }
          if (mode === 'meta_429') {
            const envelope: ApiEnvelope<null> = {
              ok: false,
              data: null,
              error: {
                code: 'RAM_BUDGET_EXCEEDED',
                message: 'RAM budget exceeded: requested 512 MiB of 2048 MiB',
                hint: 'Hibernate an idle hand or raise max_ram_mb.',
                retryable: true,
                details: { requested_mb: 512, used_mb: 1800, limit_mb: 2048 },
              },
              meta: {
                request_id: 'req_from_meta_429',
                daemon_version: '0.1.0',
                timestamp: ISO_NOW,
              },
            };
            return new Response(JSON.stringify(envelope), {
              status: 429,
              headers: {
                'content-type': 'application/json',
                'x-request-id': 'req_from_header_should_lose',
              },
            });
          }
          if (mode === 'header_403') {
            const envelope: ApiEnvelope<null> = {
              ok: false,
              data: null,
              error: {
                code: 'POLICY_DENIED',
                message: 'enclave `personal-bank` is human_only',
                retryable: false,
                details: { enclave: 'personal-bank' },
              },
            };
            return new Response(JSON.stringify(envelope), {
              status: 403,
              headers: {
                'content-type': 'application/json',
                'x-request-id': 'req_from_header_403',
              },
            });
          }
          if (mode === 'ok200_envelope_false') {
            const envelope: ApiEnvelope<null> = {
              ok: false,
              data: null,
              error: {
                code: 'LICENSE_REQUIRED',
                message: 'feature requires pro edition',
                hint: 'Activate a license key with `sahasra license activate <key>`.',
                retryable: false,
                details: { required_edition: 'pro' },
              },
              meta: { request_id: 'req_envelope_false' },
            };
            return new Response(JSON.stringify(envelope), {
              status: 200,
              headers: { 'content-type': 'application/json' },
            });
          }
          if (mode === 'plain_503') {
            return new Response('Chromium binary not found on host', {
              status: 503,
              headers: {
                'content-type': 'text/plain',
                'x-request-id': 'req_plain_503',
              },
            });
          }
          if (mode === 'invalid_json_200') {
            return new Response('<<<not-json>>>', {
              status: 200,
              headers: {
                'content-type': 'application/json',
                'x-request-id': 'req_bad_json',
              },
            });
          }
          if (mode === 'null_data_200') {
            return new Response(
              JSON.stringify({
                ok: true,
                data: null,
                error: null,
                meta: { request_id: 'req_null_data' },
              }),
              {
                status: 200,
                headers: { 'content-type': 'application/json' },
              },
            );
          }
        }

        if (req.method === 'GET' && url.pathname === '/v1/health') {
          return jsonEnvelope(makeHealthResponse());
        }
        if (req.method === 'GET' && url.pathname === '/v1/license') {
          return jsonEnvelope(makeLicenseResponse());
        }
        if (req.method === 'GET' && url.pathname === '/v1/hands') {
          const hands = [makeHandSummary({ hand_id: 'h1' }), makeHandSummary({ hand_id: 'h2', name: 'qa' })];
          return jsonEnvelope(listHandsWrapped ? { hands } : hands);
        }
        if (req.method === 'POST' && url.pathname === '/v1/hands') {
          const payload = body as {
            name: string;
            enclave?: string;
            url?: string | null;
            engine_mode?: 'full' | 'eco';
            interaction_mode?: 'headless' | 'observe' | 'takeover';
          };
          return jsonEnvelope(
            makeHandSummary({
              hand_id: 'h3',
              name: payload.name,
              enclave: payload.enclave ?? 'default',
              url: payload.url ?? null,
              engine_mode: payload.engine_mode ?? 'full',
              interaction_mode: payload.interaction_mode ?? 'headless',
            }),
            201,
          );
        }
        if (req.method === 'GET' && url.pathname.startsWith('/v1/hands/')) {
          const encodedId = url.pathname.slice('/v1/hands/'.length);
          const handId = decodeURIComponent(encodedId);
          return jsonEnvelope(makeHandSummary({ hand_id: handId }));
        }
        if (req.method === 'DELETE' && url.pathname.startsWith('/v1/hands/')) {
          const handId = decodeURIComponent(url.pathname.slice('/v1/hands/'.length));
          const deleted: DeleteHandResponse = {
            hand_id: handId,
            state: 'closed',
            closed: true,
            freed_rss_mb: 148,
            checkpoint_saved: false,
          };
          return jsonEnvelope(deleted);
        }
        if (req.method === 'POST' && url.pathname.endsWith('/navigate')) {
          const handId = decodeURIComponent(
            url.pathname.slice('/v1/hands/'.length, -'/navigate'.length),
          );
          const navBody = body as { url?: string };
          const res: ActResponse = {
            hand_id: handId,
            applied: 1,
            url: navBody.url ?? 'https://example.com',
            snapshot_rev: 5,
          };
          return jsonEnvelope(res);
        }
        if (req.method === 'POST' && url.pathname.endsWith('/snapshot')) {
          const handId = decodeURIComponent(
            url.pathname.slice('/v1/hands/'.length, -'/snapshot'.length),
          );
          const snapReq = (body ?? {}) as { mode?: 'full' | 'diff'; since_rev?: number | null };
          const isDiff = snapReq.mode === 'diff';
          return jsonEnvelope(
            makeSnapshotResponse({
              hand_id: handId,
              mode: isDiff ? 'diff' : 'full',
              rev: isDiff ? (snapReq.since_rev ?? 4) + 1 : 4,
              removed_handles: isDiff ? ['@h1:e0'] : [],
              text: isDiff
                ? '~ @h1:e1 textbox "Promo code" value="SAVE10"'
                : '@h1:e1 textbox "Promo code" value=""\n@h1:e2 button "Apply"',
            }),
          );
        }
        if (req.method === 'POST' && url.pathname.endsWith('/act')) {
          const handId = decodeURIComponent(url.pathname.slice('/v1/hands/'.length, -'/act'.length));
          const actBody = body as { actions: ActKind[] };
          const res: ActResponse = {
            hand_id: handId,
            applied: actBody.actions.length,
            url: 'https://example.com/checkout',
            snapshot_rev: 6,
          };
          return jsonEnvelope(res);
        }
        if (req.method === 'POST' && url.pathname.endsWith('/batch')) {
          const handId = decodeURIComponent(
            url.pathname.slice('/v1/hands/'.length, -'/batch'.length),
          );
          const batchBody = body as { actions: ActKind[] };
          const res: ActResponse = {
            hand_id: handId,
            applied: batchBody.actions.length,
            url: 'https://example.com/checkout/done',
            snapshot_rev: 7,
          };
          return jsonEnvelope(res);
        }
        if (req.method === 'POST' && url.pathname.endsWith('/takeover')) {
          const handId = decodeURIComponent(
            url.pathname.slice('/v1/hands/'.length, -'/takeover'.length),
          );
          return jsonEnvelope(
            makeHandSummary({
              hand_id: handId,
              state: 'paused',
              interaction_mode: 'takeover',
            }),
          );
        }
        if (req.method === 'POST' && url.pathname.endsWith('/resume')) {
          const handId = decodeURIComponent(
            url.pathname.slice('/v1/hands/'.length, -'/resume'.length),
          );
          return jsonEnvelope(
            makeHandSummary({
              hand_id: handId,
              state: 'running',
              interaction_mode: 'headless',
              snapshot_rev: 8,
            }),
          );
        }
        if (req.method === 'POST' && url.pathname === '/v1/swarms') {
          return jsonEnvelope(makeSwarmStatus('sw_created_01'), 201);
        }
        if (req.method === 'GET' && url.pathname === '/v1/swarms') {
          const swarms = [makeSwarmStatus('sw_01'), makeSwarmStatus('sw_02')];
          return jsonEnvelope(listSwarmsWrapped ? { swarms } : swarms);
        }
        if (req.method === 'GET' && url.pathname.startsWith('/v1/swarms/')) {
          const swarmId = decodeURIComponent(url.pathname.slice('/v1/swarms/'.length));
          return jsonEnvelope(makeSwarmStatus(swarmId));
        }
        if (req.method === 'GET' && url.pathname === '/v1/audit') {
          const records = [makeAuditRecord(), makeAuditRecord({ action: 'hand.takeover', outcome: 'paused' })];
          return jsonEnvelope(listAuditWrapped ? { records } : records);
        }

        return new Response(
          JSON.stringify({
            ok: false,
            data: null,
            error: {
              code: 'HAND_NOT_FOUND',
              message: `Unhandled route ${req.method} ${url.pathname}`,
              retryable: false,
            },
          }),
          { status: 404, headers: { 'content-type': 'application/json' } },
        );
      },
      websocket: {
        open(ws) {
          activeServerSockets.add(ws);
          wsObservedAuthHeaders.push(ws.data.authHeader);
          wsObservedTokenQueries.push(ws.data.tokenQuery);

          if (ws.data.mode === 'all_events') {
            for (const event of makeAllDaemonEvents()) {
              ws.send(JSON.stringify(event));
            }
            ws.close(1000, 'batch_complete');
          } else if (ws.data.mode === 'wait_for_subscribe') {
            // Wait for client subscribe frame before emitting events.
          } else if (ws.data.mode === 'stream_until_closed') {
            const first = makeAllDaemonEvents()[0]!;
            ws.send(JSON.stringify(first));
          } else if (ws.data.mode === 'multi_for_break') {
            for (const event of makeAllDaemonEvents()) {
              ws.send(JSON.stringify(event));
            }
          } else if (ws.data.mode === 'invalid_json') {
            ws.send('{malformed-json');
          } else if (ws.data.mode === 'invalid_schema') {
            ws.send(JSON.stringify({ type: 'unknown_event_kind', foo: 'bar' }));
          }
        },
        message(ws, message) {
          const text = typeof message === 'string' ? message : new TextDecoder().decode(message);
          ws.data.receivedFrames.push(text);
          try {
            const parsed = JSON.parse(text) as EventSubscribeFrame;
            if (parsed.type === 'subscribe') {
              wsObservedSubscribeFrames.push(parsed);
              if (ws.data.mode === 'wait_for_subscribe') {
                for (const event of makeAllDaemonEvents()) {
                  ws.send(JSON.stringify(event));
                }
                ws.close(1000, 'subscribed_batch_done');
              }
            }
          } catch {
            // Ignore non-JSON frames in mock server
          }
        },
        close(ws) {
          activeServerSockets.delete(ws);
          wsClosedCount += 1;
        },
      },
    });

    baseUrl = `http://127.0.0.1:${server.port}`;
  });

  afterAll(() => {
    for (const ws of activeServerSockets) {
      ws.close(1000, 'shutdown');
    }
    activeServerSockets.clear();
    server.stop(true);
  });

  beforeEach(() => {
    recordedRequests = [];
    wsObservedAuthHeaders = [];
    wsObservedTokenQueries = [];
    wsObservedSubscribeFrames = [];
    wsClosedCount = 0;
    listHandsWrapped = false;
    listSwarmsWrapped = false;
    listAuditWrapped = false;
    nextErrorMode = null;
  });

  test('constants mirror all Rust core ErrorCode, CommercialFeature, and DaemonEvent enums', () => {
    expect(ERROR_CODES).toHaveLength(13);
    expect(ERROR_CODES).toContain('RAM_BUDGET_EXCEEDED');
    expect(ERROR_CODES).toContain('LICENSE_REQUIRED');
    expect(ERROR_CODES).toContain('INVALID_STATE_TRANSITION');
    expect(COMMERCIAL_FEATURES).toHaveLength(15);
    expect(COMMERCIAL_FEATURES).toContain('core_runtime');
    expect(COMMERCIAL_FEATURES).toContain('remote_live_takeover');
    expect(DAEMON_EVENT_TYPES).toHaveLength(6);
    expect(DAEMON_EVENT_TYPES).toEqual([
      'hand_state_changed',
      'cursor_moved',
      'screencast_frame',
      'takeover_requested',
      'ram_pressure_warning',
      'audit_logged',
    ]);
  });

  test('health() and license() send Bearer auth and decode exact DTOs', async () => {
    const client = createSahasraClient({
      baseUrl,
      bearerToken: TEST_TOKEN,
      headers: { 'X-Client-Name': 'sdk-verifier' },
    });

    const health = await client.health();
    expect(health.status).toBe('ok');
    expect(health.edition).toBe('community');
    expect(health.active_hands).toBe(2);
    expect(health.max_ram_mb).toBe(2048);

    const license = await client.license({ headers: { 'X-Call-Tag': 'lic-check' } });
    expect(license.edition).toBe('pro');
    expect(license.valid).toBe(true);
    expect(license.seats).toBe(2);
    expect(license.enabled_features).toContain('desk_advanced_swarm_grid');

    expect(recordedRequests).toHaveLength(2);
    expect(recordedRequests[0]?.method).toBe('GET');
    expect(recordedRequests[0]?.pathname).toBe('/v1/health');
    expect(recordedRequests[0]?.headers['authorization']).toBe(`Bearer ${TEST_TOKEN}`);
    expect(recordedRequests[0]?.headers['x-client-name']).toBe('sdk-verifier');
    expect(recordedRequests[0]?.headers['accept']).toBe('application/json');

    expect(recordedRequests[1]?.method).toBe('GET');
    expect(recordedRequests[1]?.pathname).toBe('/v1/license');
    expect(recordedRequests[1]?.headers['x-call-tag']).toBe('lic-check');
  });

  test('hand CRUD methods: listHands (array & wrapped + query), createHand, getHand (URL-encoded), deleteHand', async () => {
    const client = new SahasraClient({ baseUrl, bearerToken: TEST_TOKEN });

    // Plain array response
    listHandsWrapped = false;
    const handsPlain = await client.listHands();
    expect(handsPlain).toHaveLength(2);
    expect(handsPlain[0]?.hand_id).toBe('h1');
    expect(recordedRequests[0]?.method).toBe('GET');
    expect(recordedRequests[0]?.pathname).toBe('/v1/hands');
    expect(recordedRequests[0]?.searchParams).toEqual({});

    // Wrapped `{ hands: [...] }` response with query filters
    listHandsWrapped = true;
    const handsWrapped = await client.listHands({
      state: 'running',
      enclave: 'research',
      include_hibernated: true,
    });
    expect(handsWrapped).toHaveLength(2);
    expect(recordedRequests[1]?.searchParams).toEqual({
      state: 'running',
      enclave: 'research',
      include_hibernated: 'true',
    });

    // createHand
    const created = await client.createHand({
      name: 'docs-hand',
      enclave: 'research',
      url: 'https://docs.rs',
      engine_mode: 'full',
      interaction_mode: 'observe',
    });
    expect(created.hand_id).toBe('h3');
    expect(created.name).toBe('docs-hand');
    expect(created.enclave).toBe('research');
    expect(created.interaction_mode).toBe('observe');
    expect(recordedRequests[2]?.method).toBe('POST');
    expect(recordedRequests[2]?.pathname).toBe('/v1/hands');
    expect(recordedRequests[2]?.headers['content-type']).toBe('application/json');
    expect(recordedRequests[2]?.body).toEqual({
      name: 'docs-hand',
      enclave: 'research',
      url: 'https://docs.rs',
      engine_mode: 'full',
      interaction_mode: 'observe',
    });

    // getHand with URL-encoded special characters
    const specialId = 'h/3 with space?x=1';
    const fetched = await client.getHand(specialId);
    expect(fetched.hand_id).toBe(specialId);
    expect(recordedRequests[3]?.method).toBe('GET');
    expect(recordedRequests[3]?.pathname).toBe(`/v1/hands/${encodeURIComponent(specialId)}`);

    // deleteHand
    const deleted = await client.deleteHand('h3');
    expect(deleted.hand_id).toBe('h3');
    expect(deleted.closed).toBe(true);
    expect(deleted.state).toBe('closed');
    expect(deleted.freed_rss_mb).toBe(148);
    expect(recordedRequests[4]?.method).toBe('DELETE');
    expect(recordedRequests[4]?.pathname).toBe('/v1/hands/h3');
  });

  test('hand action & lifecycle methods: navigate, snapshot (full & diff), act (all ActKind variants), batch, takeover, resume', async () => {
    const client = new SahasraClient({ baseUrl, bearerToken: TEST_TOKEN });

    const nav = await client.navigate('h1', {
      action: 'goto',
      url: 'https://example.com/checkout',
      wait_until: 'domcontentloaded',
      timeout_ms: 10_000,
    });
    expect(nav.hand_id).toBe('h1');
    expect(nav.applied).toBe(1);
    expect(nav.snapshot_rev).toBe(5);
    expect(recordedRequests[0]?.method).toBe('POST');
    expect(recordedRequests[0]?.pathname).toBe('/v1/hands/h1/navigate');

    const fullSnap = await client.snapshot('h1');
    expect(fullSnap.mode).toBe('full');
    expect(fullSnap.nodes).toHaveLength(2);
    expect(recordedRequests[1]?.pathname).toBe('/v1/hands/h1/snapshot');
    expect(recordedRequests[1]?.body).toEqual({});

    const diffSnap = await client.snapshot('h1', {
      mode: 'diff',
      since_rev: 4,
      max_nodes: 100,
    });
    expect(diffSnap.mode).toBe('diff');
    expect(diffSnap.rev).toBe(5);
    expect(diffSnap.removed_handles).toEqual(['@h1:e0']);
    expect(recordedRequests[2]?.body).toEqual({
      mode: 'diff',
      since_rev: 4,
      max_nodes: 100,
    });

    const allActions: ActKind[] = [
      { kind: 'navigate', url: 'https://example.com/checkout' },
      { kind: 'type', handle: '@h1:e1', text: 'SAVE10', submit: false },
      { kind: 'click', handle: '@h1:e2' },
      { kind: 'key', key: 'Enter' },
      { kind: 'wait_ms', ms: 150 },
      { kind: 'eval', expression: 'document.title' },
    ];
    const actRes = await client.act('h1', { actions: allActions });
    expect(actRes.applied).toBe(6);
    expect(recordedRequests[3]?.pathname).toBe('/v1/hands/h1/act');
    expect(recordedRequests[3]?.body).toEqual({ actions: allActions });

    const batchRes = await client.batch('h1', {
      actions: [
        { kind: 'type', handle: '@h1:e1', text: 'SAVE10', submit: true },
        { kind: 'click', handle: '@h1:e2' },
      ],
    });
    expect(batchRes.applied).toBe(2);
    expect(batchRes.snapshot_rev).toBe(7);
    expect(recordedRequests[4]?.pathname).toBe('/v1/hands/h1/batch');

    const paused = await client.takeover('h1', { reason: 'solve 2FA challenge' });
    expect(paused.state).toBe('paused');
    expect(paused.interaction_mode).toBe('takeover');
    expect(recordedRequests[5]?.pathname).toBe('/v1/hands/h1/takeover');
    expect(recordedRequests[5]?.body).toEqual({ reason: 'solve 2FA challenge' });

    const resumed = await client.resume('h1', { note: '2FA completed', snapshot: true });
    expect(resumed.state).toBe('running');
    expect(resumed.interaction_mode).toBe('headless');
    expect(resumed.snapshot_rev).toBe(8);
    expect(recordedRequests[6]?.pathname).toBe('/v1/hands/h1/resume');
    expect(recordedRequests[6]?.body).toEqual({ note: '2FA completed', snapshot: true });
  });

  test('swarm & audit methods: startSwarmRun, getSwarmRun, listSwarmRuns (array & wrapped), listAudit (array & wrapped + query)', async () => {
    const client = new SahasraClient({ baseUrl, bearerToken: TEST_TOKEN });

    const started = await client.startSwarmRun({
      concurrency: 4,
      enclave: 'research',
      tasks: [
        {
          id: 't1',
          name: 'docs',
          url: 'https://example.com/docs',
          actions: [{ kind: 'wait_ms', ms: 50 }],
          timeout_secs: 30,
        },
      ],
    });
    expect(started.swarm_id).toBe('sw_created_01');
    expect(started.total).toBe(2);
    expect(started.results).toHaveLength(2);
    expect(recordedRequests[0]?.method).toBe('POST');
    expect(recordedRequests[0]?.pathname).toBe('/v1/swarms');

    const fetched = await client.getSwarmRun('sw_created_01');
    expect(fetched.swarm_id).toBe('sw_created_01');
    expect(recordedRequests[1]?.method).toBe('GET');
    expect(recordedRequests[1]?.pathname).toBe('/v1/swarms/sw_created_01');

    listSwarmsWrapped = false;
    const swarmsPlain = await client.listSwarmRuns();
    expect(swarmsPlain).toHaveLength(2);

    listSwarmsWrapped = true;
    const swarmsWrapped = await client.listSwarmRuns();
    expect(swarmsWrapped).toHaveLength(2);
    expect(swarmsWrapped[1]?.swarm_id).toBe('sw_02');

    listAuditWrapped = false;
    const auditPlain = await client.listAudit();
    expect(auditPlain).toHaveLength(2);
    expect(recordedRequests[4]?.pathname).toBe('/v1/audit');
    expect(recordedRequests[4]?.searchParams).toEqual({});

    listAuditWrapped = true;
    const auditWrapped = await client.listAudit({
      enclave: 'default',
      hand_id: 'h1',
      actor: 'claude-code',
      action: 'hand.create',
      outcome: 'ok',
      limit: 25,
      since: ISO_NOW,
    });
    expect(auditWrapped).toHaveLength(2);
    expect(recordedRequests[5]?.searchParams).toEqual({
      enclave: 'default',
      hand_id: 'h1',
      actor: 'claude-code',
      action: 'hand.create',
      outcome: 'ok',
      limit: '25',
      since: ISO_NOW,
    });
  });

  test('SahasraApiError mapping from meta.request_id, x-request-id, ok=false envelopes, plain-text errors, and protocol errors', async () => {
    const client = new SahasraClient({ baseUrl, bearerToken: TEST_TOKEN });

    // 1. 429 with meta.request_id taking priority over x-request-id
    nextErrorMode = 'meta_429';
    try {
      await client.createHand({ name: 'oom-hand' });
      throw new Error('Expected createHand to reject');
    } catch (err) {
      expect(isSahasraApiError(err)).toBe(true);
      if (isSahasraApiError(err)) {
        expect(err).toBeInstanceOf(SahasraApiError);
        expect(err.code).toBe('RAM_BUDGET_EXCEEDED');
        expect(err.message).toContain('RAM budget exceeded');
        expect(err.hint).toBe('Hibernate an idle hand or raise max_ram_mb.');
        expect(err.retryable).toBe(true);
        expect(err.httpStatus).toBe(429);
        expect(err.requestId).toBe('req_from_meta_429');
        expect(err.details).toEqual({ requested_mb: 512, used_mb: 1800, limit_mb: 2048 });
      }
    }

    // 2. 403 without meta.request_id -> falls back to x-request-id header
    nextErrorMode = 'header_403';
    try {
      await client.getHand('h99');
      throw new Error('Expected getHand to reject');
    } catch (err) {
      expect(isSahasraApiError(err)).toBe(true);
      if (isSahasraApiError(err)) {
        expect(err.code).toBe('POLICY_DENIED');
        expect(err.httpStatus).toBe(403);
        expect(err.retryable).toBe(false);
        expect(err.hint).toBeUndefined();
        expect(err.requestId).toBe('req_from_header_403');
        expect(err.details).toEqual({ enclave: 'personal-bank' });
      }
    }

    // 3. HTTP 200 with envelope.ok === false
    nextErrorMode = 'ok200_envelope_false';
    try {
      await client.license();
      throw new Error('Expected license to reject on ok=false');
    } catch (err) {
      expect(isSahasraApiError(err)).toBe(true);
      if (isSahasraApiError(err)) {
        expect(err.code).toBe('LICENSE_REQUIRED');
        expect(err.httpStatus).toBe(200);
        expect(err.requestId).toBe('req_envelope_false');
        expect(err.hint).toContain('sahasra license activate');
      }
    }

    // 4. Plain-text 503 error -> fallback code + header requestId
    nextErrorMode = 'plain_503';
    try {
      await client.health();
      throw new Error('Expected health to reject on 503');
    } catch (err) {
      expect(isSahasraApiError(err)).toBe(true);
      if (isSahasraApiError(err)) {
        expect(err.code).toBe('BROWSER_NOT_FOUND');
        expect(err.httpStatus).toBe(503);
        expect(err.retryable).toBe(true);
        expect(err.requestId).toBe('req_plain_503');
        expect(err.message).toBe('Chromium binary not found on host');
      }
    }

    // 5. Invalid JSON on 200 OK -> PROTOCOL_ERROR
    nextErrorMode = 'invalid_json_200';
    try {
      await client.health();
      throw new Error('Expected health to reject on invalid JSON');
    } catch (err) {
      expect(isSahasraApiError(err)).toBe(true);
      if (isSahasraApiError(err)) {
        expect(err.code).toBe('PROTOCOL_ERROR');
        expect(err.requestId).toBe('req_bad_json');
      }
    }

    // 6. ok=true with null data -> PROTOCOL_ERROR
    nextErrorMode = 'null_data_200';
    try {
      await client.health();
      throw new Error('Expected health to reject on null data');
    } catch (err) {
      expect(isSahasraApiError(err)).toBe(true);
      if (isSahasraApiError(err)) {
        expect(err.code).toBe('PROTOCOL_ERROR');
        expect(err.requestId).toBe('req_null_data');
      }
    }

    // 7. Empty handId rejected client-side
    try {
      await client.getHand('');
      throw new Error('Expected empty handId to reject');
    } catch (err) {
      expect(isSahasraApiError(err)).toBe(true);
      if (isSahasraApiError(err)) {
        expect(err.code).toBe('INVALID_CONFIG');
      }
    }
  });

  test('timeoutMs and AbortSignal cancellation work cleanly on HTTP requests', async () => {
    const client = new SahasraClient({ baseUrl, bearerToken: TEST_TOKEN, timeoutMs: 40 });

    nextErrorMode = 'slow_response';
    try {
      await client.health();
      throw new Error('Expected timeout error');
    } catch (err) {
      expect(isSahasraApiError(err)).toBe(true);
      if (isSahasraApiError(err)) {
        expect(err.code).toBe('PROTOCOL_ERROR');
        expect(err.httpStatus).toBe(504);
        expect(err.retryable).toBe(true);
      }
    }

    const ac = new AbortController();
    ac.abort(new Error('caller cancelled'));
    let threw = false;
    try {
      await client.health(ac.signal);
    } catch {
      threw = true;
    }
    expect(threw).toBe(true);
  });

  test('live WebSocket subscribeEvents() streams all 6 DaemonEvent variants, sends auth & subscribe frame', async () => {
    const client = new SahasraClient({ baseUrl, bearerToken: TEST_TOKEN });
    const received: DaemonEvent[] = [];

    for await (const event of client.subscribeEvents({
      url: `${baseUrl.replace(/^http/, 'ws')}/v1/events?mode=wait_for_subscribe`,
      authTransport: 'both',
      topics: ['hand', 'cursor', 'takeover', 'budget', 'audit'],
      handIds: ['h1', 'h4'],
    })) {
      expect(isDaemonEvent(event)).toBe(true);
      received.push(event);
    }

    expect(received).toHaveLength(6);
    expect(received.map((e) => e.type)).toEqual([
      'hand_state_changed',
      'cursor_moved',
      'screencast_frame',
      'takeover_requested',
      'ram_pressure_warning',
      'audit_logged',
    ]);

    const cursorEvent = received[1];
    expect(cursorEvent?.type).toBe('cursor_moved');
    if (cursorEvent?.type === 'cursor_moved') {
      expect(cursorEvent.x).toBe(642.5);
      expect(cursorEvent.target_handle).toBe('@h1:e2');
    }

    const auditEvent = received[5];
    expect(auditEvent?.type).toBe('audit_logged');
    if (auditEvent?.type === 'audit_logged') {
      expect(auditEvent.record.actor).toBe('claude-code');
      expect(auditEvent.record.action).toBe('hand.create');
    }

    expect(wsObservedAuthHeaders[0]).toBe(`Bearer ${TEST_TOKEN}`);
    expect(wsObservedTokenQueries[0]).toBe(TEST_TOKEN);
    expect(wsObservedSubscribeFrames[0]).toEqual({
      type: 'subscribe',
      topics: ['hand', 'cursor', 'takeover', 'budget', 'audit'],
      hand_ids: ['h1', 'h4'],
    });
  });

  test('live WebSocket subscribeEvents() cleanly tears down on AbortSignal and on for-await break', async () => {
    const client = new SahasraClient({ baseUrl, bearerToken: TEST_TOKEN });

    // 1. AbortSignal teardown while awaiting next frame
    const ac = new AbortController();
    const abortedEvents: DaemonEvent[] = [];
    for await (const event of client.subscribeEvents({
      url: `${baseUrl.replace(/^http/, 'ws')}/v1/events?mode=stream_until_closed`,
      signal: ac.signal,
    })) {
      abortedEvents.push(event);
      setTimeout(() => ac.abort(), 15);
    }
    expect(abortedEvents).toHaveLength(1);
    expect(abortedEvents[0]?.type).toBe('hand_state_changed');

    // Wait briefly for server close callback to confirm socket closed cleanly
    await Bun.sleep(40);
    expect(wsClosedCount).toBeGreaterThanOrEqual(1);

    // 2. Break teardown discards remaining queued events and closes WS
    const prevClosed = wsClosedCount;
    const breakEvents: DaemonEvent[] = [];
    for await (const event of client.subscribeEvents({
      url: `${baseUrl.replace(/^http/, 'ws')}/v1/events?mode=multi_for_break`,
    })) {
      breakEvents.push(event);
      if (breakEvents.length === 2) {
        break;
      }
    }
    expect(breakEvents).toHaveLength(2);
    await Bun.sleep(40);
    expect(wsClosedCount).toBeGreaterThan(prevClosed);

    // 3. Pre-aborted signal resolves done immediately without connecting
    const preAborted = new AbortController();
    preAborted.abort();
    const emptyEvents: DaemonEvent[] = [];
    for await (const event of client.subscribeEvents({ signal: preAborted.signal })) {
      emptyEvents.push(event);
    }
    expect(emptyEvents).toHaveLength(0);
  });

  test('subscribeEvents() surfaces PROTOCOL_ERROR on malformed JSON or unknown schema', async () => {
    const client = new SahasraClient({ baseUrl });

    expect(() => parseDaemonEvent('not json')).toThrow(SahasraApiError);
    expect(() => parseDaemonEvent(JSON.stringify({ type: 'bogus' }))).toThrow(SahasraApiError);

    let caughtInvalidJson: unknown = null;
    try {
      for await (const _event of client.subscribeEvents({
        url: `${baseUrl.replace(/^http/, 'ws')}/v1/events?mode=invalid_json`,
      })) {
        // should fail
      }
    } catch (err) {
      caughtInvalidJson = err;
    }
    expect(isSahasraApiError(caughtInvalidJson)).toBe(true);
    if (isSahasraApiError(caughtInvalidJson)) {
      expect(caughtInvalidJson.code).toBe('PROTOCOL_ERROR');
    }

    let caughtInvalidSchema: unknown = null;
    try {
      for await (const _event of client.subscribeEvents({
        url: `${baseUrl.replace(/^http/, 'ws')}/v1/events?mode=invalid_schema`,
      })) {
        // should fail
      }
    } catch (err) {
      caughtInvalidSchema = err;
    }
    expect(isSahasraApiError(caughtInvalidSchema)).toBe(true);
    if (isSahasraApiError(caughtInvalidSchema)) {
      expect(caughtInvalidSchema.code).toBe('PROTOCOL_ERROR');
    }
  });
});

describe('Sahasra TypeScript SDK — Genuine Unix Domain Socket (UDS) Transport', () => {
  let tmpDir: string;
  let tmpSockPath: string;
  let udsServer: Bun.Server<unknown>;
  let udsObservedRequests: Array<{ method: string; pathname: string; auth: string | null }> = [];

  beforeAll(() => {
    tmpDir = mkdtempSync(join(tmpdir(), 'sahasra-uds-'));
    tmpSockPath = join(tmpDir, 's.sock');

    udsServer = Bun.serve({
      unix: tmpSockPath,
      async fetch(req) {
        const url = new URL(req.url);
        udsObservedRequests.push({
          method: req.method,
          pathname: url.pathname,
          auth: req.headers.get('authorization'),
        });

        if (req.method === 'GET' && url.pathname === '/v1/health') {
          return jsonEnvelope(makeHealthResponse(tmpSockPath), 200, undefined, 'req_uds_health');
        }

        if (req.method === 'POST' && url.pathname === '/v1/hands') {
          const body = (await req.json()) as { name: string; enclave?: string; url?: string | null };
          return jsonEnvelope(
            makeHandSummary({
              hand_id: 'h-uds-1',
              name: body.name,
              enclave: body.enclave ?? 'default',
              url: body.url ?? 'about:blank',
            }),
            201,
            undefined,
            'req_uds_create',
          );
        }

        if (req.method === 'POST' && url.pathname === '/v1/hands/h-uds-1/snapshot') {
          const body = (await req.json()) as { mode?: 'full' | 'diff' };
          return jsonEnvelope(
            makeSnapshotResponse({
              hand_id: 'h-uds-1',
              mode: body.mode ?? 'full',
              rev: 2,
            }),
            200,
            undefined,
            'req_uds_snap',
          );
        }

        const errEnvelope: ApiEnvelope<null> = {
          ok: false,
          data: null,
          error: {
            code: 'HAND_NOT_FOUND',
            message: `hand not found on UDS: ${url.pathname}`,
            hint: 'List active hands via GET /v1/hands.',
            retryable: false,
          },
        };
        return new Response(JSON.stringify(errEnvelope), {
          status: 404,
          headers: {
            'content-type': 'application/json',
            'x-request-id': 'req_uds_404',
          },
        });
      },
    });
  });

  afterAll(() => {
    try {
      udsServer.stop(true);
    } finally {
      rmSync(tmpDir, { recursive: true, force: true });
    }
  });

  beforeEach(() => {
    udsObservedRequests = [];
  });

  test('SahasraClient({ socketPath }) executes health(), createHand(), snapshot(), and error propagation over real UDS', async () => {
    const client = new SahasraClient({
      socketPath: tmpSockPath,
      bearerToken: 'uds-local-token',
    });

    expect(client.socketPath).toBe(tmpSockPath);
    expect(client.baseUrl).toBe('http://localhost');

    const health = await client.health();
    expect(health.status).toBe('ok');
    expect(health.socket_path).toBe(tmpSockPath);

    const created = await client.createHand({
      name: 'uds-smoke',
      enclave: 'local',
      url: 'http://127.0.0.1/docs',
    });
    expect(created.hand_id).toBe('h-uds-1');
    expect(created.name).toBe('uds-smoke');
    expect(created.enclave).toBe('local');

    const snap = await client.snapshot('h-uds-1', { mode: 'full' });
    expect(snap.hand_id).toBe('h-uds-1');
    expect(snap.rev).toBe(2);
    expect(snap.nodes.length).toBeGreaterThan(0);

    // Error propagation over UDS
    try {
      await client.getHand('missing-hand');
      throw new Error('Expected UDS 404 error');
    } catch (err) {
      expect(isSahasraApiError(err)).toBe(true);
      if (isSahasraApiError(err)) {
        expect(err.code).toBe('HAND_NOT_FOUND');
        expect(err.httpStatus).toBe(404);
        expect(err.requestId).toBe('req_uds_404');
        expect(err.hint).toBe('List active hands via GET /v1/hands.');
        expect(err.retryable).toBe(false);
      }
    }

    expect(udsObservedRequests.map((r) => `${r.method} ${r.pathname}`)).toEqual([
      'GET /v1/health',
      'POST /v1/hands',
      'POST /v1/hands/h-uds-1/snapshot',
      'GET /v1/hands/missing-hand',
    ]);
    expect(udsObservedRequests.every((r) => r.auth === 'Bearer uds-local-token')).toBe(true);

    // UDS-only client without baseUrl rejects subscribeEvents with INVALID_CONFIG
    expect(() => client.subscribeEvents()).toThrow(SahasraApiError);
  });
});
