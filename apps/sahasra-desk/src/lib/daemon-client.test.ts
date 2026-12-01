// @ts-expect-error -- `bun:test` is a built-in Bun runtime module without @types/bun in package.json
import { afterEach, describe, expect, test } from 'bun:test';
import {
  auditRecordToEventDto,
  buildMultiCursorTargets,
  createDaemonClient,
  daemonEventToDto,
  fetchLiveDaemonSnapshot,
} from './daemon-client';
import {
  INITIAL_DEMO_AUDIT_RECORDS,
  INITIAL_DEMO_DAG_RUNS,
  INITIAL_DEMO_ENCLAVE_PROXIES,
  INITIAL_DEMO_EVENTS,
  INITIAL_DEMO_HANDS,
  INITIAL_DEMO_MULTI_CURSOR_GROUP,
} from '../data/demo-fixtures';
import type {
  AuditRecordDto,
  DaemonEvent,
  DaemonEventDto,
  HandSummary,
  MultiCursorGroupDto,
} from '../types/control-plane';

const originalFetch = globalThis.fetch;

type GlobalWithTauri = typeof globalThis & {
  __TAURI_INTERNALS__?: {
    invoke: <T>(cmd: string, args?: Record<string, unknown>) => Promise<T>;
  };
};

function setMockTauriInvoke(
  invokeImpl: ((cmd: string, args?: Record<string, unknown>) => Promise<unknown>) | undefined
): void {
  const g = globalThis as GlobalWithTauri;
  if (invokeImpl) {
    g.__TAURI_INTERNALS__ = {
      invoke: invokeImpl as <T>(cmd: string, args?: Record<string, unknown>) => Promise<T>,
    };
  } else {
    delete g.__TAURI_INTERNALS__;
  }
}

function makeJsonResponse(body: unknown, status = 200): Response {
  return new Response(JSON.stringify(body), {
    status,
    headers: { 'Content-Type': 'application/json' },
  });
}

afterEach(() => {
  globalThis.fetch = originalFetch;
  setMockTauriInvoke(undefined);
});

describe('DaemonControlClient — live vs demo automatic fallback', () => {
  test('falls back cleanly to demo-simulation when HTTP /v1/health fails', async () => {
    globalThis.fetch = (async () => {
      throw new Error('ECONNREFUSED 127.0.0.1:47821');
    }) as unknown as typeof fetch;

    const client = createDaemonClient({ baseUrl: 'http://127.0.0.1:47821', bearerToken: '' });
    const snapshot = await client.fetchSnapshot(true);

    expect(snapshot.mode).toBe('demo-simulation');
    expect(snapshot.daemonConnected).toBe(false);
    expect(snapshot.fallbackReason).toContain('ECONNREFUSED');
    expect(snapshot.hands.length).toBe(INITIAL_DEMO_HANDS.length);
    expect(snapshot.auditRecords.length).toBe(INITIAL_DEMO_AUDIT_RECORDS.length);
    expect(snapshot.health.daemon_connected).toBe(false);
    expect(client.connectionMode).toBe('demo-simulation');
    expect(client.daemonConnected).toBe(false);
  });

  test('falls back cleanly to demo-simulation when Tauri daemon_health returns daemon_connected: false', async () => {
    setMockTauriInvoke(async (cmd) => {
      if (cmd === 'daemon_health') {
        return {
          daemon_connected: false,
          status: 'offline',
          daemon_version: '0.1.0-alpha',
          pid: 0,
          uptime_sec: 0,
          socket_path: '/tmp/missing-sahasrad.sock',
          available_engines: [],
          active_hands: 0,
          max_hands: 12,
          ram_budget: { used_mb: 0, limit_mb: 2048, ratio: 0, watermark: 'normal' },
          edition: 'community',
          error_message: 'UDS socket not found at /tmp/missing-sahasrad.sock',
        };
      }
      throw new Error(`Unexpected invoke: ${cmd}`);
    });

    const client = createDaemonClient();
    const snapshot = await client.fetchSnapshot(true, INITIAL_DEMO_HANDS, 'pro');

    expect(snapshot.mode).toBe('demo-simulation');
    expect(snapshot.daemonConnected).toBe(false);
    expect(snapshot.fallbackReason).toContain('UDS socket not found');
    expect(snapshot.license.edition).toBe('pro');
    expect(client.connectionMode).toBe('demo-simulation');
    expect(client.daemonConnected).toBe(false);

    let liveErr: Error | null = null;
    try {
      await fetchLiveDaemonSnapshot(client.getConfig());
    } catch (err) {
      liveErr = err instanceof Error ? err : new Error(String(err));
    }
    expect(liveErr).not.toBeNull();
    expect(liveErr?.message).toContain('UDS socket not found');
  });

  test('connects in live-tauri mode when Tauri UDS bridge reports daemon_connected: true', async () => {
    setMockTauriInvoke(async (cmd) => {
      switch (cmd) {
        case 'daemon_health':
          return {
            daemon_connected: true,
            status: 'ok',
            daemon_version: '0.2.0',
            pid: 9911,
            uptime_sec: 420,
            socket_path: '~/.sahasra/sahasrad.sock',
            available_engines: ['full', 'cli'],
            active_hands: 1,
            max_hands: 12,
            ram_budget: { used_mb: 256, limit_mb: 2048, ratio: 0.125, watermark: 'normal' },
            edition: 'pro',
          };
        case 'list_hands':
          return {
            daemon_connected: true,
            hands: [
              {
                hand_id: 'h42',
                name: 'Live UDS Hand',
                enclave: 'research',
                engine_mode: 'full',
                interaction_mode: 'observe',
                policy: 'autonomous',
                state: 'running',
                url: 'https://example.com',
                title: 'Example',
                rss_mb: 180,
                snapshot_rev: 3,
              },
            ],
          };
        case 'license_status':
          return {
            daemon_connected: true,
            edition: 'pro',
            display_name: 'Pro',
            license_id: 'SHSR-PRO-LIVE',
            signature_valid: true,
            offline_verified: true,
          };
        case 'list_audit_events':
          return {
            daemon_connected: true,
            events: [
              {
                id: 'aud-live-1',
                timestamp: '2026-12-01T16:00:00Z',
                enclave: 'research',
                hand_id: 'h42',
                actor: 'sahasrad',
                action: 'hand.create',
                outcome: 'ok',
                metadata: { source: 'uds' },
              },
            ],
          };
        default:
          throw new Error(`Unexpected command: ${cmd}`);
      }
    });

    const client = createDaemonClient();
    const snapshot = await client.fetchSnapshot(true);

    expect(snapshot.mode).toBe('live-tauri');
    expect(snapshot.daemonConnected).toBe(true);
    expect(snapshot.fallbackReason).toBeNull();
    expect(snapshot.health.transport).toBe('tauri_ipc');
    expect(snapshot.hands.length).toBe(1);
    expect(snapshot.hands[0]?.hand_id).toBe('h42');
    expect(snapshot.hands[0]?.state).toBe('Running');
    expect(snapshot.license.edition).toBe('pro');
    expect(snapshot.auditRecords.length).toBe(1);
    expect(snapshot.auditRecords[0]?.id).toBe('aud-live-1');
  });

  test('connects in live-http mode and unwraps ApiEnvelope responses', async () => {
    globalThis.fetch = (async (input: string | URL | Request) => {
      const url = typeof input === 'string' ? input : input instanceof URL ? input.toString() : input.url;
      if (url.endsWith('/v1/health')) {
        return makeJsonResponse({
          ok: true,
          data: {
            status: 'ok',
            version: '0.2.0-http',
            pid: 7777,
            uptime_secs: 88,
            total_rss_mb: 512,
            max_ram_mb: 2048,
            active_hands: 1,
            max_hands: 12,
            edition: 'team',
          },
          error: null,
        });
      }
      if (url.endsWith('/v1/hands')) {
        return makeJsonResponse({
          ok: true,
          data: {
            hands: [
              {
                hand_id: 'h77',
                name: 'HTTP Hand',
                enclave: 'work',
                engine_mode: 'full',
                interaction_mode: 'takeover',
                policy: 'supervised',
                state: 'paused',
                url: 'https://work.example.com',
                rss_mb: 210,
                snapshot_rev: 5,
              },
            ],
          },
          error: null,
        });
      }
      if (url.endsWith('/v1/license')) {
        return makeJsonResponse({
          ok: true,
          data: { edition: 'team', display_name: 'Team', seats: 12 },
          error: null,
        });
      }
      if (url.includes('/v1/audit')) {
        return makeJsonResponse({
          ok: true,
          data: {
            records: [
              {
                id: 'aud-http-1',
                timestamp: '2026-12-01T16:05:00Z',
                enclave: 'work',
                hand_id: 'h77',
                actor: 'policy-engine',
                action: 'policy.require_approval',
                outcome: 'require_approval',
                metadata: {},
              },
            ],
          },
          error: null,
        });
      }
      return makeJsonResponse({ ok: false, data: null, error: { message: 'Not found' } }, 404);
    }) as unknown as typeof fetch;

    const client = createDaemonClient({ baseUrl: 'http://127.0.0.1:47821', bearerToken: 'secret' });
    const snapshot = await client.fetchSnapshot(true);

    expect(snapshot.mode).toBe('live-http');
    expect(snapshot.daemonConnected).toBe(true);
    expect(snapshot.fallbackReason).toBeNull();
    expect(snapshot.health.ram_budget.used_mb).toBe(512);
    expect(snapshot.hands[0]?.hand_id).toBe('h77');
    expect(snapshot.hands[0]?.pause_reason).toBe('Takeover');
    expect(snapshot.license.edition).toBe('team');
    expect(snapshot.auditRecords[0]?.id).toBe('aud-http-1');
  });

  test('returns clean demo snapshot with null fallbackReason when preferLive is false', async () => {
    const client = createDaemonClient();
    const snapshot = await client.fetchSnapshot(false);

    expect(snapshot.mode).toBe('demo-simulation');
    expect(snapshot.daemonConnected).toBe(false);
    expect(snapshot.fallbackReason).toBeNull();
    expect(snapshot.hands.length).toBeGreaterThan(0);
  });
});

describe('DaemonControlClient — Takeover & Resume transitions with human_note', () => {
  test('takeoverHand and resumeHand transition state and emit takeover events with human_note', async () => {
    const client = createDaemonClient();
    const received: DaemonEventDto[] = [];
    const unsubscribe = client.subscribeEvents((ev) => received.push(ev));

    const takeoverRes = await client.takeoverHand('h1', 'Manual 2FA check');
    expect(takeoverRes.hand_id).toBe('h1');
    expect(takeoverRes.state).toBe('Paused');
    expect(takeoverRes.pause_reason).toBe('Takeover');
    expect(takeoverRes.agent_queue_frozen).toBe(true);
    expect(takeoverRes.zero_restart).toBe(true);
    expect(takeoverRes.takeover_token.startsWith('tk_demo_h1_')).toBe(true);

    const resumeRes = await client.resumeHand('h1', '  2FA completed, now on dashboard  ', true);
    expect(resumeRes.hand_id).toBe('h1');
    expect(resumeRes.previous_state).toBe('Paused');
    expect(resumeRes.state).toBe('Running');
    expect(resumeRes.snapshot_rev).toBe(2);
    expect(resumeRes.human_note).toBe('2FA completed, now on dashboard');

    unsubscribe();

    expect(received.length).toBe(2);
    expect(received[0]?.type).toBe('takeover.acquired');
    expect(received[0]?.category).toBe('takeover');
    expect(received[0]?.hand_id).toBe('h1');
    expect(received[0]?.payload.zero_restart).toBe(true);

    expect(received[1]?.type).toBe('takeover.released');
    expect(received[1]?.category).toBe('takeover');
    expect(received[1]?.hand_id).toBe('h1');
    expect(received[1]?.summary).toContain('2FA completed, now on dashboard');
    expect(received[1]?.payload.human_note).toBe('2FA completed, now on dashboard');
    expect(received[1]?.payload.refresh_snapshot).toBe(true);
  });

  test('live Tauri takeoverHand and resumeHand forward human_note and snapshot arguments', async () => {
    const calls: { cmd: string; args: Record<string, unknown> | undefined }[] = [];

    setMockTauriInvoke(async (cmd, args) => {
      calls.push({ cmd, args });
      if (cmd === 'daemon_health') {
        return {
          daemon_connected: true,
          status: 'ok',
          daemon_version: '0.2.0',
          pid: 1234,
          uptime_sec: 10,
          socket_path: '~/.sahasra/sahasrad.sock',
          available_engines: ['full'],
          active_hands: 1,
          max_hands: 12,
          ram_budget: { used_mb: 128, limit_mb: 2048, ratio: 0.06, watermark: 'normal' },
          edition: 'community',
        };
      }
      if (cmd === 'list_hands') {
        return { daemon_connected: true, hands: [] };
      }
      if (cmd === 'license_status') {
        return { daemon_connected: true, edition: 'community' };
      }
      if (cmd === 'list_audit_events') {
        return { daemon_connected: true, events: [] };
      }
      if (cmd === 'takeover_hand') {
        return {
          daemon_connected: true,
          hand_id: 'h3',
          state: 'Paused',
          pause_reason: 'Takeover',
          takeover_token: 'tk_uds_live_999',
          agent_queue_frozen: true,
          zero_restart: true,
        };
      }
      if (cmd === 'resume_hand') {
        return {
          daemon_connected: true,
          hand_id: 'h3',
          previous_state: 'Paused',
          state: 'Running',
          url: 'https://www.notion.so/sahasra/release-approval',
          snapshot_rev: 19,
          human_note: 'Approved release gate',
        };
      }
      throw new Error(`Unexpected command: ${cmd}`);
    });

    const client = createDaemonClient();
    await client.fetchSnapshot(true);

    const tk = await client.takeoverHand('h3', 'Approve release');
    expect(tk.takeover_token).toBe('tk_uds_live_999');

    const res = await client.resumeHand('h3', 'Approved release gate', true);
    expect(res.snapshot_rev).toBe(19);
    expect(res.human_note).toBe('Approved release gate');

    const resumeCall = calls.find((c) => c.cmd === 'resume_hand');
    expect(resumeCall?.args).toEqual({
      handId: 'h3',
      humanNote: 'Approved release gate',
      snapshot: true,
    });
  });
});

describe('Multi-cursor target preview, template redaction & policy gating', () => {
  const sampleHands: HandSummary[] = [
    INITIAL_DEMO_HANDS[0]!, // h1: research, autonomous, Running
    INITIAL_DEMO_HANDS[2]!, // h3: work, supervised, Paused
    INITIAL_DEMO_HANDS[7]!, // h8: work, supervised, Hibernated
    {
      ...INITIAL_DEMO_HANDS[4]!,
      hand_id: 'h_vault',
      name: 'Bank Portal',
      enclave: 'banking',
      policy: 'human_only',
      state: 'Running',
    },
  ];

  test('redacts {{email}} and {{totp}} variables and blocks human_only & Hibernated hands', () => {
    const targets = buildMultiCursorTargets(
      sampleHands,
      ['h1', 'h3', 'h8', 'h_vault'],
      'fill @email={{email}} otp={{totp}} env={{env}}',
      'fill'
    );

    expect(targets.length).toBe(4);

    const h1Target = targets.find((t) => t.hand_id === 'h1');
    expect(h1Target?.allowed).toBe(true);
    expect(h1Target?.blocked_reason).toBeNull();
    expect(h1Target?.resolved_vars).toEqual(['email', 'totp', 'env']);
    expect(h1Target?.redacted_preview).toContain('r***@research.sahasra.local');
    expect(h1Target?.redacted_preview).toContain('otp=••••••');
    expect(h1Target?.redacted_preview).toContain('env=research-sandbox');
    // Ensure raw non-redacted secrets never leak into previews
    expect(h1Target?.redacted_preview).not.toContain('researcher@research.sahasra.local');
    expect(h1Target?.redacted_preview).not.toContain('731904');

    const h3Target = targets.find((t) => t.hand_id === 'h3');
    expect(h3Target?.allowed).toBe(true);
    expect(h3Target?.redacted_preview).toContain('o***@work.sahasra.local');
    expect(h3Target?.redacted_preview).toContain('otp=••••••');
    expect(h3Target?.redacted_preview).not.toContain('604218');

    const h8Target = targets.find((t) => t.hand_id === 'h8');
    expect(h8Target?.allowed).toBe(false);
    expect(h8Target?.blocked_reason).toBe('Blocked: hand is not active');

    const vaultTarget = targets.find((t) => t.hand_id === 'h_vault');
    expect(vaultTarget?.allowed).toBe(false);
    expect(vaultTarget?.blocked_reason).toBe(
      'Blocked: human_only enclave forbids multi-cursor broadcast'
    );
  });

  test('dispatchMultiCursorBroadcast reports dispatched/blocked counts and emits redacted event', async () => {
    const client = createDaemonClient();
    const events: DaemonEventDto[] = [];
    client.subscribeEvents((ev) => events.push(ev));

    const group: MultiCursorGroupDto = {
      ...INITIAL_DEMO_MULTI_CURSOR_GROUP,
      follower_hand_ids: ['h1', 'h8', 'h_vault'],
      sync_enabled: true,
    };

    const result = await client.dispatchMultiCursorBroadcast(
      group,
      sampleHands,
      'fill',
      'fill @email={{email}} otp={{totp}}'
    );

    expect(result.dispatched_count).toBe(1);
    expect(result.blocked_count).toBe(2);
    expect(result.targets.length).toBe(3);

    expect(events.length).toBe(1);
    const ev = events[0]!;
    expect(ev.type).toBe('multi_cursor.broadcast');
    expect(ev.category).toBe('audit');
    expect(ev.level).toBe('warn');
    expect(ev.summary).toContain('1 dispatched, 2 blocked');
    expect(JSON.stringify(ev.payload)).not.toContain('731904');
    expect(JSON.stringify(ev.payload)).not.toContain('researcher@research.sahasra.local');
  });
});

describe('Event bus subscription & DTO normalization', () => {
  test('subscribeEvents, unsubscribe, getRecentEvents, and clearEvents work reliably', () => {
    const client = createDaemonClient();
    const seenA: string[] = [];
    const seenB: string[] = [];

    const unsubA = client.subscribeEvents((ev) => seenA.push(ev.type));
    const unsubFaulty = client.subscribeEvents(() => {
      throw new Error('subscriber bug should be isolated');
    });
    const unsubB = client.subscribeEvents((ev) => seenB.push(ev.type));

    const first = client.emitEvent({
      type: 'hand.state_changed',
      category: 'hand',
      level: 'info',
      hand_id: 'h1',
      summary: 'h1 started',
      payload: { to_state: 'Running' },
    });

    unsubA();

    const second = client.emitEvent({
      type: 'budget.warning',
      category: 'ram',
      level: 'warn',
      hand_id: null,
      summary: 'RAM at 75%',
      payload: { used_mb: 1536, limit_mb: 2048 },
    });

    unsubFaulty();
    unsubB();

    expect(seenA).toEqual(['hand.state_changed']);
    expect(seenB).toEqual(['hand.state_changed', 'budget.warning']);
    expect(second.seq).toBeGreaterThan(first.seq);

    const recent = client.getRecentEvents();
    expect(recent.length).toBe(2);
    // Newest-first ordering
    expect(recent[0]?.id).toBe(second.id);
    expect(recent[1]?.id).toBe(first.id);

    client.clearEvents();
    expect(client.getRecentEvents()).toEqual([]);
  });

  test('daemonEventToDto normalizes legacy DaemonEvent variants with category and level', () => {
    const dtos = INITIAL_DEMO_EVENTS.map(daemonEventToDto);
    expect(dtos.length).toBe(3);
    expect(dtos[0]?.category).toBe('cursor');
    expect(dtos[0]?.level).toBe('info');
    expect(dtos[1]?.category).toBe('takeover');
    expect(dtos[1]?.level).toBe('warn');
    expect(dtos[2]?.category).toBe('swarm');

    const criticalRamEvent: DaemonEvent = {
      seq: 2001,
      ts: '2026-12-01T16:10:00Z',
      type: 'budget.critical',
      hand_id: null,
      payload: {
        used_mb: 1920,
        limit_mb: 2048,
        ratio: 0.9375,
        watermark: 'hard',
        affected_hands: ['h7'],
        action: 'hibernate_idle',
      },
    };
    const ramDto = daemonEventToDto(criticalRamEvent);
    expect(ramDto.category).toBe('ram');
    expect(ramDto.level).toBe('error');
    expect(ramDto.summary).toContain('1920/2048 MB');
  });

  test('auditRecordToEventDto maps audit records and severity levels', () => {
    const okRecord = INITIAL_DEMO_AUDIT_RECORDS[0]!;
    const okDto = auditRecordToEventDto(okRecord, 10);
    expect(okDto.id).toBe(`audit-${okRecord.id}`);
    expect(okDto.category).toBe('audit');
    expect(okDto.level).toBe('info');
    expect(okDto.summary).toContain('[research]');

    const approvalRecord = INITIAL_DEMO_AUDIT_RECORDS[4]!;
    const warnDto = auditRecordToEventDto(approvalRecord, 11);
    expect(warnDto.level).toBe('warn');

    const deniedRecord: AuditRecordDto = {
      id: 'aud-denied-1',
      timestamp: '2026-12-01T16:15:00Z',
      enclave: 'banking',
      hand_id: 'h9',
      actor: 'policy-engine',
      action: 'multi_cursor.broadcast',
      outcome: 'denied',
      metadata: { reason: 'human_only' },
    };
    const errDto = auditRecordToEventDto(deniedRecord, 12);
    expect(errDto.level).toBe('error');
    expect(errDto.summary).toContain('denied');
  });
});

describe('DaemonControlClient — Swarm Run launcher', () => {
  test('launches a demo swarm run respecting concurrency and emits swarm.progress event', async () => {
    const client = createDaemonClient();
    const events: DaemonEventDto[] = [];
    client.subscribeEvents((ev) => events.push(ev));

    const run = await client.launchSwarmRun({
      name: 'pricing-sweep',
      concurrency: 2,
      engine_mode: 'full',
      enclave: 'research',
      tasks: [
        { id: 't1', url: 'https://vendor-a.example.com/pricing', goal: 'Extract tiers' },
        { id: 't2', url: 'https://vendor-b.example.com/pricing', goal: 'Extract limits' },
        { id: 't3', url: 'https://vendor-c.example.com/pricing', goal: 'Extract SLA' },
      ],
    });

    expect(run.name).toBe('pricing-sweep');
    expect(run.status).toBe('Running');
    expect(run.concurrency).toBe(2);
    expect(run.total).toBe(3);
    expect(run.running).toBe(2);
    expect(run.completed).toBe(0);
    expect(run.failed).toBe(0);
    expect(run.results.length).toBe(3);

    expect(run.results[0]?.state).toBe('running');
    expect(run.results[0]?.hand_id).toBe('h_sw_1');
    expect(run.results[1]?.state).toBe('running');
    expect(run.results[1]?.hand_id).toBe('h_sw_2');
    expect(run.results[2]?.state).toBe('queued');
    expect(run.results[2]?.hand_id).toBeNull();

    expect(events.length).toBe(1);
    expect(events[0]?.type).toBe('swarm.progress');
    expect(events[0]?.category).toBe('swarm');
    expect(events[0]?.summary).toContain('pricing-sweep');
  });

  test('handles concurrency higher than task count and empty task arrays cleanly', async () => {
    const client = createDaemonClient();

    const smallRun = await client.launchSwarmRun({
      name: 'docs-check',
      concurrency: 6,
      engine_mode: 'eco',
      enclave: 'default',
      tasks: [{ id: 't1', url: 'https://docs.rs/rmcp/', goal: 'Check API' }],
    });

    expect(smallRun.running).toBe(1);
    expect(smallRun.total).toBe(1);
    expect(smallRun.engine_mode).toBe('eco');
    expect(smallRun.results[0]?.state).toBe('running');

    const emptyRun = await client.launchSwarmRun({
      name: 'empty-run',
      concurrency: 2,
      engine_mode: 'full',
      enclave: 'research',
      tasks: [],
    });
    expect(emptyRun.status).toBe('Completed');
    expect(emptyRun.total).toBe(0);
    expect(emptyRun.running).toBe(0);
  });
});


async function connectClientToMockTauri(
  extraHandler: (cmd: string, args?: Record<string, unknown>) => Promise<unknown>
) {
  const calls: { cmd: string; args: Record<string, unknown> | undefined }[] = [];

  setMockTauriInvoke(async (cmd, args) => {
    calls.push({ cmd, args });
    switch (cmd) {
      case 'daemon_health':
        return {
          daemon_connected: true,
          status: 'ok',
          daemon_version: '0.4.0',
          pid: 5511,
          uptime_sec: 120,
          socket_path: '~/.sahasra/sahasrad.sock',
          available_engines: ['full', 'eco', 'cli'],
          active_hands: 2,
          max_hands: 12,
          ram_budget: { used_mb: 320, limit_mb: 2048, ratio: 0.156, watermark: 'normal' },
          edition: 'pro',
        };
      case 'list_hands':
        return { daemon_connected: true, hands: [] };
      case 'license_status':
        return { daemon_connected: true, edition: 'pro' };
      case 'list_audit_events':
        return { daemon_connected: true, events: [] };
      default:
        return extraHandler(cmd, args);
    }
  });

  const client = createDaemonClient();
  const snap = await client.fetchSnapshot(true);
  expect(snap.mode).toBe('live-tauri');
  return { client, calls };
}

async function connectClientToMockHttp(
  extraHandler: (
    url: string,
    method: string,
    body: Record<string, unknown> | null
  ) => Response | Promise<Response>
) {
  const requests: { url: string; method: string; body: Record<string, unknown> | null }[] = [];

  globalThis.fetch = (async (input: string | URL | Request, init?: RequestInit) => {
    const url =
      typeof input === 'string' ? input : input instanceof URL ? input.toString() : input.url;
    const method = (init?.method ?? 'GET').toUpperCase();
    let parsedBody: Record<string, unknown> | null = null;
    if (typeof init?.body === 'string' && init.body.trim().length > 0) {
      parsedBody = JSON.parse(init.body) as Record<string, unknown>;
    }
    requests.push({ url, method, body: parsedBody });

    if (url.endsWith('/v1/health')) {
      return makeJsonResponse({
        ok: true,
        data: {
          status: 'ok',
          version: '0.4.0-http',
          pid: 8822,
          uptime_secs: 60,
          total_rss_mb: 256,
          max_ram_mb: 2048,
          active_hands: 2,
          max_hands: 12,
          edition: 'pro',
        },
        error: null,
      });
    }
    if (url.endsWith('/v1/hands') && method === 'GET') {
      return makeJsonResponse({ ok: true, data: { hands: [] }, error: null });
    }
    if (url.endsWith('/v1/license')) {
      return makeJsonResponse({ ok: true, data: { edition: 'pro' }, error: null });
    }
    if (url.includes('/v1/audit')) {
      return makeJsonResponse({ ok: true, data: { records: [] }, error: null });
    }

    return extraHandler(url, method, parsedBody);
  }) as unknown as typeof fetch;

  const client = createDaemonClient({ baseUrl: 'http://127.0.0.1:47821', bearerToken: 'tok' });
  const snap = await client.fetchSnapshot(true);
  expect(snap.mode).toBe('live-http');
  return { client, requests };
}

describe('DaemonControlClient — Phase 5 hibernateHand', () => {
  test('demo mode transitions hand to Hibernated at 0 MiB and emits hand.hibernated', async () => {
    const client = createDaemonClient();
    const events: DaemonEventDto[] = [];
    client.subscribeEvents((ev) => events.push(ev));

    const targetHand = INITIAL_DEMO_HANDS[0]!; // h1: Running, 164 MiB, snapshot_rev 14
    const result = await client.hibernateHand('h1', '  RAM governor eviction  ', targetHand);

    expect(result.hand_id).toBe('h1');
    expect(result.previous_state).toBe('Running');
    expect(result.state).toBe('Hibernated');
    expect(result.rss_mb).toBe(0);
    expect(result.reclaimed_mb).toBe(164);
    expect(result.checkpoint_rev).toBe(15);
    expect(result.reason).toBe('RAM governor eviction');

    expect(events.length).toBe(1);
    expect(events[0]?.type).toBe('hand.hibernated');
    expect(events[0]?.category).toBe('hand');
    expect(events[0]?.level).toBe('warn');
    expect(events[0]?.hand_id).toBe('h1');
    expect(events[0]?.summary).toContain('0 MiB');
  });

  test('live-tauri invokes hibernate_hand and falls back cleanly when daemon_connected is false', async () => {
    let returnOffline = false;
    const { client, calls } = await connectClientToMockTauri(async (cmd) => {
      if (cmd === 'hibernate_hand') {
        if (returnOffline) {
          return {
            daemon_connected: false,
            ok: false,
            data: null,
            error_message: 'socket disconnected',
          };
        }
        return {
          daemon_connected: true,
          ok: true,
          data: {
            hand_id: 'h1',
            previous_state: 'Running',
            state: 'Hibernated',
            checkpoint_rev: 22,
            reclaimed_mb: 190,
            rss_mb: 0,
            reason: 'Manual UDS hibernate',
            hibernated_at: '2026-12-01T17:00:00Z',
          },
          error_message: null,
        };
      }
      throw new Error(`Unexpected command: ${cmd}`);
    });

    const liveRes = await client.hibernateHand('h1', 'Manual UDS hibernate');
    expect(liveRes.state).toBe('Hibernated');
    expect(liveRes.rss_mb).toBe(0);
    expect(liveRes.checkpoint_rev).toBe(22);
    expect(liveRes.reclaimed_mb).toBe(190);

    const hibernateCall = calls.find((c) => c.cmd === 'hibernate_hand');
    expect(hibernateCall?.args).toEqual({
      handId: 'h1',
      reason: 'Manual UDS hibernate',
    });

    returnOffline = true;
    const fallbackRes = await client.hibernateHand('h2', 'Offline fallback');
    expect(fallbackRes.state).toBe('Hibernated');
    expect(fallbackRes.rss_mb).toBe(0);
    expect(fallbackRes.hand_id).toBe('h2');
  });

  test('live-http sends POST /v1/hands/:id/hibernate and unwraps ApiEnvelope', async () => {
    const { client, requests } = await connectClientToMockHttp((url, method) => {
      if (url.endsWith('/v1/hands/h5/hibernate') && method === 'POST') {
        return makeJsonResponse({
          ok: true,
          data: {
            hand_id: 'h5',
            previous_state: 'Running',
            state: 'Hibernated',
            checkpoint_rev: 12,
            reclaimed_mb: 178,
            rss_mb: 0,
            reason: 'HTTP hibernate',
            hibernated_at: '2026-12-01T17:01:00Z',
          },
          error: null,
        });
      }
      return makeJsonResponse({ ok: false, data: null, error: { message: 'Not found' } }, 404);
    });

    const res = await client.hibernateHand('h5', 'HTTP hibernate');
    expect(res.hand_id).toBe('h5');
    expect(res.state).toBe('Hibernated');
    expect(res.rss_mb).toBe(0);
    expect(res.checkpoint_rev).toBe(12);

    const req = requests.find((r) => r.url.endsWith('/v1/hands/h5/hibernate'));
    expect(req?.method).toBe('POST');
    expect(req?.body).toEqual({ reason: 'HTTP hibernate' });
  });
});

describe('DaemonControlClient — Phase 5 migrateHand (Eco <-> Full)', () => {
  test('demo mode swaps Eco <-> Full with realistic RSS, degradations, metrics, and emits engine.migrated', async () => {
    const client = createDaemonClient();
    const events: DaemonEventDto[] = [];
    client.subscribeEvents((ev) => events.push(ev));

    const h1 = INITIAL_DEMO_HANDS[0]!; // full, 164 MiB
    const toEco = await client.migrateHand('h1', 'eco', 'Save RAM', { currentHand: h1 });

    expect(toEco.hand_id).toBe('h1');
    expect(toEco.from_mode).toBe('full');
    expect(toEco.to_mode).toBe('eco');
    expect(toEco.from_engine).toBe('chromium-cdp');
    expect(toEco.to_engine).toBe('lite-chromium');
    expect(toEco.url).toBe(h1.url);
    expect(toEco.url_preserved).toBe(true);
    expect(toEco.runtime_rehydrated).toBe(true);
    expect(toEco.previous_rss_mb).toBe(164);
    expect(toEco.new_rss_mb).toBe(68);
    expect(toEco.cookies_migrated).toBeGreaterThan(0);
    expect(toEco.local_storage_keys_migrated).toBeGreaterThan(0);
    expect(toEco.form_fields_migrated).toBeGreaterThan(0);
    expect(toEco.degradations).toContain('js_heap_not_migrated');
    expect(toEco.degradations).toContain('indexeddb_not_migrated');
    expect(toEco.degradations).toContain('service_worker_restarted');
    expect(toEco.warnings.length).toBeGreaterThan(0);

    const backToFull = await client.migrateHand('h1', 'full', 'Need Takeover');
    expect(backToFull.from_mode).toBe('eco');
    expect(backToFull.to_mode).toBe('full');
    expect(backToFull.from_engine).toBe('lite-chromium');
    expect(backToFull.to_engine).toBe('chromium-cdp');
    expect(backToFull.previous_rss_mb).toBe(68);
    expect(backToFull.new_rss_mb).toBe(168);
    expect(backToFull.snapshot_rev).toBe(toEco.snapshot_rev + 1);

    expect(events.length).toBe(2);
    expect(events[0]?.type).toBe('engine.migrated');
    expect(events[0]?.category).toBe('engine');
    expect(events[0]?.hand_id).toBe('h1');
    expect(events[1]?.summary).toContain('ECO');
    expect(events[1]?.summary).toContain('FULL');
  });

  test('live-tauri invokes migrate_hand with exact camelCase arguments', async () => {
    const { client, calls } = await connectClientToMockTauri(async (cmd) => {
      if (cmd === 'migrate_hand') {
        return {
          daemon_connected: true,
          ok: true,
          data: {
            hand_id: 'h2',
            from_mode: 'eco',
            to_mode: 'full',
            from_engine: 'lite-chromium',
            to_engine: 'chromium-cdp',
            url: 'https://arxiv.org/abs/2604.01942',
            url_preserved: true,
            cookies_migrated: 14,
            local_storage_keys_migrated: 9,
            form_fields_migrated: 2,
            runtime_rehydrated: true,
            duration_ms: 485,
            previous_rss_mb: 68,
            new_rss_mb: 172,
            snapshot_rev: 12,
            degradations: ['js_heap_not_migrated'],
            warnings: ['JS heap reset on engine switch'],
            migrated_at: '2026-12-01T17:02:00Z',
          },
          error_message: null,
        };
      }
      throw new Error(`Unexpected command: ${cmd}`);
    });

    const report = await client.migrateHand('h2', 'full', 'Promote to Full', {
      targetEngine: 'chromium-cdp',
    });
    expect(report.to_mode).toBe('full');
    expect(report.new_rss_mb).toBe(172);
    expect(report.cookies_migrated).toBe(14);
    expect(report.degradations).toEqual(['js_heap_not_migrated']);

    const call = calls.find((c) => c.cmd === 'migrate_hand');
    expect(call?.args).toEqual({
      handId: 'h2',
      targetMode: 'full',
      targetEngine: 'chromium-cdp',
      reason: 'Promote to Full',
    });
  });

  test('live-http sends POST /v1/hands/:id/migrate and parses MigrationReportDto', async () => {
    const { client, requests } = await connectClientToMockHttp((url, method) => {
      if (url.endsWith('/v1/hands/h1/migrate') && method === 'POST') {
        return makeJsonResponse({
          ok: true,
          data: {
            hand_id: 'h1',
            from_mode: 'full',
            to_mode: 'eco',
            from_engine: 'chromium-cdp',
            to_engine: 'lite-chromium',
            url: 'https://github.com/EazyLee30/sahasra/pulls',
            url_preserved: true,
            cookies_migrated: 24,
            local_storage_keys_migrated: 16,
            form_fields_migrated: 1,
            runtime_rehydrated: true,
            duration_ms: 390,
            previous_rss_mb: 164,
            new_rss_mb: 64,
            snapshot_rev: 16,
            degradations: ['js_heap_not_migrated', 'indexeddb_not_migrated'],
            warnings: ['IndexedDB not migrated'],
          },
          error: null,
        });
      }
      return makeJsonResponse({ ok: false, data: null, error: { message: 'Not found' } }, 404);
    });

    const report = await client.migrateHand('h1', 'eco', 'Budget save', {
      targetEngine: 'lite-chromium',
    });
    expect(report.to_mode).toBe('eco');
    expect(report.new_rss_mb).toBe(64);
    expect(report.cookies_migrated).toBe(24);

    const req = requests.find((r) => r.url.endsWith('/v1/hands/h1/migrate'));
    expect(req?.method).toBe('POST');
    expect(req?.body).toEqual({
      target_mode: 'eco',
      target_engine: 'lite-chromium',
      reason: 'Budget save',
    });
  });
});

describe('DaemonControlClient — Phase 4 DAG Workflows & Approval Gates', () => {
  test('demo mode lists runs, starts new run, approves gate to completed, and rejects gate to rejected/skipped', async () => {
    const client = createDaemonClient();
    const events: DaemonEventDto[] = [];
    client.subscribeEvents((ev) => events.push(ev));

    const initialRuns = await client.listDagRuns();
    expect(initialRuns.length).toBe(INITIAL_DEMO_DAG_RUNS.length);
    const seedRun = initialRuns[0]!;
    expect(seedRun.status).toBe('paused_for_approval');
    expect(seedRun.pending_approval_nodes).toEqual(['release-approval-gate']);

    // Approve initial seeded run -> advances Wave 2 pending node to succeeded & completes run
    const approvedRun = await client.approveDagNode(
      seedRun.run_id,
      'release-approval-gate',
      true,
      'Verified staging diff & cargo tests'
    );
    expect(approvedRun.status).toBe('completed');
    expect(approvedRun.pending_approval_nodes).toEqual([]);
    expect(approvedRun.completed_nodes).toBe(approvedRun.total_nodes);
    const gateNode = approvedRun.nodes.find((n) => n.node_id === 'release-approval-gate');
    expect(gateNode?.status).toBe('approved');
    expect(gateNode?.approval_note).toBe('Verified staging diff & cargo tests');
    const downstreamNode = approvedRun.nodes.find((n) => n.node_id === 'staging-verify-browser');
    expect(downstreamNode?.status).toBe('succeeded');

    // Start a fresh demo DAG and reject its gate -> downstream becomes skipped and run becomes rejected
    const launched = await client.startDagRun({
      workflow_name: 'canary-release-dag',
      enclave: 'staging',
    });
    expect(launched.workflow_name).toBe('canary-release-dag');
    expect(launched.status).toBe('paused_for_approval');
    expect(launched.pending_approval_nodes).toEqual(['operator-approval-gate']);

    const afterStartRuns = await client.listDagRuns();
    expect(afterStartRuns.length).toBe(INITIAL_DEMO_DAG_RUNS.length + 1);
    expect(afterStartRuns[0]?.run_id).toBe(launched.run_id);

    const rejectedRun = await client.approveDagNode(
      launched.run_id,
      'operator-approval-gate',
      false,
      'Hold release pending smoke fix'
    );
    expect(rejectedRun.status).toBe('rejected');
    expect(rejectedRun.pending_approval_nodes).toEqual([]);
    const rejectedGate = rejectedRun.nodes.find((n) => n.node_id === 'operator-approval-gate');
    expect(rejectedGate?.status).toBe('rejected');
    expect(rejectedGate?.approval_note).toBe('Hold release pending smoke fix');
    const skippedDownstream = rejectedRun.nodes.find((n) => n.node_id === 'post-approval-verify');
    expect(skippedDownstream?.status).toBe('skipped');

    expect(events.map((e) => e.type)).toEqual([
      'dag.gate_decided',
      'dag.run_started',
      'dag.gate_decided',
    ]);
    expect(events[0]?.category).toBe('dag');
    expect(events[0]?.level).toBe('info');
    expect(events[2]?.level).toBe('warn');
  });

  test('live-tauri invokes list_dag_runs, start_dag_run, and approve_dag_node', async () => {
    const { client, calls } = await connectClientToMockTauri(async (cmd) => {
      if (cmd === 'list_dag_runs') {
        return {
          daemon_connected: true,
          ok: true,
          data: {
            runs: [
              {
                run_id: 'dag_live_1',
                workflow_name: 'uds-release-dag',
                status: 'paused_for_approval',
                total_nodes: 2,
                completed_nodes: 1,
                pending_approval_nodes: ['gate-1'],
                nodes: [
                  {
                    node_id: 'check-1',
                    name: 'Check',
                    kind: 'cli',
                    status: 'succeeded',
                    depends_on: [],
                    wave: 0,
                  },
                  {
                    node_id: 'gate-1',
                    name: 'Gate',
                    kind: 'approval',
                    status: 'waiting_approval',
                    depends_on: ['check-1'],
                    wave: 1,
                  },
                ],
              },
            ],
          },
          error_message: null,
        };
      }
      if (cmd === 'start_dag_run') {
        return {
          daemon_connected: true,
          ok: true,
          data: {
            run_id: 'dag_live_2',
            workflow_name: 'uds-new-dag',
            status: 'paused_for_approval',
            nodes: [
              {
                node_id: 'gate-new',
                name: 'Gate New',
                kind: 'approval',
                status: 'waiting_approval',
                depends_on: [],
                wave: 0,
              },
            ],
          },
          error_message: null,
        };
      }
      if (cmd === 'approve_dag_node') {
        return {
          daemon_connected: true,
          ok: true,
          data: {
            run_id: 'dag_live_1',
            workflow_name: 'uds-release-dag',
            status: 'completed',
            total_nodes: 2,
            completed_nodes: 2,
            pending_approval_nodes: [],
            nodes: [
              {
                node_id: 'check-1',
                name: 'Check',
                kind: 'cli',
                status: 'succeeded',
                depends_on: [],
                wave: 0,
              },
              {
                node_id: 'gate-1',
                name: 'Gate',
                kind: 'approval',
                status: 'approved',
                depends_on: ['check-1'],
                wave: 1,
                approval_note: 'Ship it',
              },
            ],
          },
          error_message: null,
        };
      }
      throw new Error(`Unexpected command: ${cmd}`);
    });

    const runs = await client.listDagRuns();
    expect(runs.length).toBe(1);
    expect(runs[0]?.run_id).toBe('dag_live_1');

    const started = await client.startDagRun({ workflow_name: 'uds-new-dag', enclave: 'work' });
    expect(started.run_id).toBe('dag_live_2');
    expect(calls.find((c) => c.cmd === 'start_dag_run')?.args).toEqual({
      payload: { workflow_name: 'uds-new-dag', enclave: 'work' },
    });

    const decided = await client.approveDagNode('dag_live_1', 'gate-1', true, 'Ship it');
    expect(decided.status).toBe('completed');
    expect(calls.find((c) => c.cmd === 'approve_dag_node')?.args).toEqual({
      runId: 'dag_live_1',
      nodeId: 'gate-1',
      approved: true,
      note: 'Ship it',
    });
  });

  test('live-http sends GET/POST /v1/dags/runs and POST /v1/dags/runs/:id/approve', async () => {
    const { client, requests } = await connectClientToMockHttp((url, method) => {
      if (url.endsWith('/v1/dags/runs') && method === 'GET') {
        return makeJsonResponse({
          ok: true,
          data: {
            runs: [
              {
                run_id: 'dag_http_1',
                workflow_name: 'http-dag',
                status: 'paused_for_approval',
                nodes: [
                  {
                    node_id: 'gate-a',
                    name: 'Gate A',
                    kind: 'approval',
                    status: 'waiting_approval',
                    depends_on: [],
                    wave: 0,
                  },
                ],
              },
            ],
          },
          error: null,
        });
      }
      if (url.endsWith('/v1/dags/runs') && method === 'POST') {
        return makeJsonResponse({
          ok: true,
          data: {
            run_id: 'dag_http_2',
            workflow_name: 'http-launched',
            status: 'running',
            nodes: [],
          },
          error: null,
        });
      }
      if (url.endsWith('/v1/dags/runs/dag_http_1/approve') && method === 'POST') {
        return makeJsonResponse({
          ok: true,
          data: {
            run_id: 'dag_http_1',
            workflow_name: 'http-dag',
            status: 'rejected',
            nodes: [
              {
                node_id: 'gate-a',
                name: 'Gate A',
                kind: 'approval',
                status: 'rejected',
                depends_on: [],
                wave: 0,
                approval_note: 'No go',
              },
            ],
          },
          error: null,
        });
      }
      return makeJsonResponse({ ok: false, data: null, error: { message: 'Not found' } }, 404);
    });

    const runs = await client.listDagRuns();
    expect(runs[0]?.run_id).toBe('dag_http_1');

    const started = await client.startDagRun({ workflow_name: 'http-launched', enclave: 'staging' });
    expect(started.run_id).toBe('dag_http_2');

    const decided = await client.approveDagNode('dag_http_1', 'gate-a', false, 'No go');
    expect(decided.status).toBe('rejected');

    const approveReq = requests.find((r) => r.url.endsWith('/v1/dags/runs/dag_http_1/approve'));
    expect(approveReq?.method).toBe('POST');
    expect(approveReq?.body).toEqual({
      node_id: 'gate-a',
      approved: false,
      note: 'No go',
    });
  });
});

describe('DaemonControlClient — Phase 6 Enclave Proxy (Fail-Closed)', () => {
  test('demo mode tracks fail_closed, telemetry counters, unknown enclaves, deduplication, and emits proxy.toggled', async () => {
    const client = createDaemonClient();
    const events: DaemonEventDto[] = [];
    client.subscribeEvents((ev) => events.push(ev));

    const research = await client.getEnclaveProxyStatus('research');
    expect(research.running).toBe(true);
    expect(research.fail_closed).toBe(true);
    expect(research.allowed_requests).toBe(INITIAL_DEMO_ENCLAVE_PROXIES.research!.allowed_requests);

    const unknown = await client.getEnclaveProxyStatus('sandbox-new');
    expect(unknown.enclave).toBe('sandbox-new');
    expect(unknown.running).toBe(false);
    expect(unknown.fail_closed).toBe(true);
    expect(unknown.allowed_requests).toBe(0);

    // Start proxy on default enclave (initially stopped)
    const beforeDefault = await client.getEnclaveProxyStatus('default');
    expect(beforeDefault.running).toBe(false);

    const startedDefault = await client.toggleEnclaveProxy('default', true, {
      upstreamUrl: 'vault://proxies/default-strict',
      failClosed: true,
    });
    expect(startedDefault.running).toBe(true);
    expect(startedDefault.listen_addr).toContain('127.0.0.1:');
    expect(startedDefault.routing_mode).toBe('proxy');
    expect(startedDefault.upstream_url).toBe('vault://proxies/default-strict');
    expect(startedDefault.fail_closed).toBe(true);
    expect(startedDefault.allowed_requests).toBeGreaterThan(beforeDefault.allowed_requests);
    expect(startedDefault.blocked_requests).toBeGreaterThan(beforeDefault.blocked_requests);
    expect(startedDefault.fail_closed_blocks).toBeGreaterThan(beforeDefault.fail_closed_blocks);
    expect(startedDefault.active_tunnels).toBeGreaterThanOrEqual(1);

    // Stop proxy on default enclave
    const stoppedDefault = await client.toggleEnclaveProxy('default', false);
    expect(stoppedDefault.running).toBe(false);
    expect(stoppedDefault.listen_addr).toBeNull();
    expect(stoppedDefault.routing_mode).toBe('direct');
    expect(stoppedDefault.active_tunnels).toBe(0);
    expect(stoppedDefault.fail_closed).toBe(true);

    // Deduplicate and preserve order in listEnclaveProxyStatuses
    const listed = await client.listEnclaveProxyStatuses([
      'research',
      ' work ',
      'research',
      '',
      'default',
    ]);
    expect(listed.map((item) => item.enclave)).toEqual(['research', 'work', 'default']);

    expect(events.length).toBe(2);
    expect(events[0]?.type).toBe('proxy.toggled');
    expect(events[0]?.category).toBe('proxy');
    expect(events[0]?.level).toBe('info');
    expect(events[1]?.level).toBe('warn');
  });

  test('live-tauri invokes enclave_proxy_status and toggle_enclave_proxy', async () => {
    const { client, calls } = await connectClientToMockTauri(async (cmd) => {
      if (cmd === 'enclave_proxy_status') {
        return {
          daemon_connected: true,
          ok: true,
          data: {
            enclave: 'work',
            running: true,
            listen_addr: '127.0.0.1:49202',
            routing_mode: 'proxy',
            upstream_url: 'vault://proxies/work',
            fail_closed: true,
            allowed_requests: 500,
            blocked_requests: 12,
            fail_closed_blocks: 4,
            active_tunnels: 3,
          },
          error_message: null,
        };
      }
      if (cmd === 'toggle_enclave_proxy') {
        return {
          daemon_connected: true,
          ok: true,
          data: {
            enclave: 'work',
            running: false,
            listen_addr: null,
            routing_mode: 'direct',
            upstream_url: 'vault://proxies/work',
            fail_closed: true,
            allowed_requests: 500,
            blocked_requests: 12,
            fail_closed_blocks: 4,
            active_tunnels: 0,
          },
          error_message: null,
        };
      }
      throw new Error(`Unexpected command: ${cmd}`);
    });

    const status = await client.getEnclaveProxyStatus('work');
    expect(status.running).toBe(true);
    expect(status.fail_closed_blocks).toBe(4);
    expect(calls.find((c) => c.cmd === 'enclave_proxy_status')?.args).toEqual({
      enclave: 'work',
    });

    const toggled = await client.toggleEnclaveProxy('work', false, {
      upstreamUrl: 'vault://proxies/work',
      failClosed: true,
    });
    expect(toggled.running).toBe(false);
    expect(toggled.active_tunnels).toBe(0);
    expect(calls.find((c) => c.cmd === 'toggle_enclave_proxy')?.args).toEqual({
      enclave: 'work',
      start: false,
      upstreamUrl: 'vault://proxies/work',
      failClosed: true,
    });
  });

  test('live-http calls GET /proxy/status and POST /proxy/start & /proxy/stop', async () => {
    const { client, requests } = await connectClientToMockHttp((url, method) => {
      if (url.endsWith('/v1/enclaves/staging/proxy/status') && method === 'GET') {
        return makeJsonResponse({
          ok: true,
          data: {
            enclave: 'staging',
            running: false,
            listen_addr: null,
            routing_mode: 'direct',
            upstream_url: null,
            fail_closed: true,
            allowed_requests: 10,
            blocked_requests: 1,
            fail_closed_blocks: 1,
            active_tunnels: 0,
          },
          error: null,
        });
      }
      if (url.endsWith('/v1/enclaves/staging/proxy/start') && method === 'POST') {
        return makeJsonResponse({
          ok: true,
          data: {
            enclave: 'staging',
            running: true,
            listen_addr: '127.0.0.1:49303',
            routing_mode: 'proxy',
            upstream_url: 'http://127.0.0.1:8890',
            fail_closed: true,
            allowed_requests: 12,
            blocked_requests: 2,
            fail_closed_blocks: 2,
            active_tunnels: 1,
          },
          error: null,
        });
      }
      if (url.endsWith('/v1/enclaves/staging/proxy/stop') && method === 'POST') {
        return makeJsonResponse({
          ok: true,
          data: {
            enclave: 'staging',
            running: false,
            listen_addr: null,
            routing_mode: 'direct',
            upstream_url: 'http://127.0.0.1:8890',
            fail_closed: true,
            allowed_requests: 12,
            blocked_requests: 2,
            fail_closed_blocks: 2,
            active_tunnels: 0,
          },
          error: null,
        });
      }
      return makeJsonResponse({ ok: false, data: null, error: { message: 'Not found' } }, 404);
    });

    const initial = await client.getEnclaveProxyStatus('staging');
    expect(initial.running).toBe(false);

    const started = await client.toggleEnclaveProxy('staging', true, {
      upstreamUrl: 'http://127.0.0.1:8890',
      failClosed: true,
    });
    expect(started.running).toBe(true);
    expect(started.listen_addr).toBe('127.0.0.1:49303');

    const stopped = await client.toggleEnclaveProxy('staging', false);
    expect(stopped.running).toBe(false);
    expect(stopped.active_tunnels).toBe(0);

    const startReq = requests.find((r) => r.url.endsWith('/v1/enclaves/staging/proxy/start'));
    expect(startReq?.method).toBe('POST');
    expect(startReq?.body).toEqual({
      upstream_url: 'http://127.0.0.1:8890',
      fail_closed: true,
    });

    const stopReq = requests.find((r) => r.url.endsWith('/v1/enclaves/staging/proxy/stop'));
    expect(stopReq?.method).toBe('POST');
    expect(stopReq?.body).toEqual({});
  });
});
