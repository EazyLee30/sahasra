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
