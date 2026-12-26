// @ts-expect-error -- `bun:test` is a built-in Bun runtime module without @types/bun in package.json
import { afterEach, describe, expect, test } from 'bun:test';
import {
  auditRecordToEventDto,
  buildDefaultDeskDagNodes,
  buildMultiCursorTargets,
  createDaemonClient,
  daemonEventToDto,
  fetchLiveDaemonSnapshot,
  normalizeCancelScheduleResponse,
  normalizeCapturedHttpExchangeSummary,
  normalizeConfigReloadResponse,
  normalizeConsoleEntry,
  normalizeConsoleLogResponse,
  normalizeDeleteScriptResponse,
  normalizeEnclaveProxyStatus,
  normalizeMigrationReport,
  normalizeNetworkEntry,
  normalizeNetworkLogResponse,
  normalizeOtaApplyResponse,
  normalizeOtaAutoPolicy,
  normalizeOtaCheckResponse,
  normalizeOtaRollbackResponse,
  normalizeOtaStageResponse,
  normalizeOtaStatusResponse,
  normalizePdfExportResponse,
  normalizeScheduleExecutionProfile,
  normalizeScheduleTaskSummary,
  normalizeScreenshotResponse,
  normalizeScriptRecord,
  normalizeScriptRecordingStatus,
  normalizeScriptRunResult,
  normalizeScriptSummary,
  normalizeStopScriptRecordingResponse,
  parseProtocolPipelineInput,
  requestLiveResume,
  requestLiveTakeover,
  validateHandIdInput,
} from './daemon-client';
import {
  EDITION_CATALOG,
  INITIAL_DEMO_AUDIT_RECORDS,
  INITIAL_DEMO_DAG_RUNS,
  INITIAL_DEMO_ENCLAVE_PROXIES,
  INITIAL_DEMO_EVENTS,
  INITIAL_DEMO_HANDS,
  INITIAL_DEMO_MULTI_CURSOR_GROUP,
  serializeProtocolPipelineToToml,
} from '../data/demo-fixtures';
import type {
  ActResponse,
  AuditRecordDto,
  DaemonEvent,
  DaemonEventDto,
  HandSummary,
  MultiCursorGroupDto,
  ScreencastWireFrameDto,
} from '../types/control-plane';

const originalFetch = globalThis.fetch;
const originalWebSocket = globalThis.WebSocket;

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
  globalThis.WebSocket = originalWebSocket;
  setMockTauriInvoke(undefined);
});

describe('DaemonControlClient — live connection status and explicit demo', () => {
  test('keeps HTTP live mode when /v1/health fails', async () => {
    globalThis.fetch = (async () => {
      throw new Error('ECONNREFUSED 127.0.0.1:47821');
    }) as unknown as typeof fetch;

    const client = createDaemonClient({ baseUrl: 'http://127.0.0.1:47821', bearerToken: '' });
    const snapshot = await client.fetchSnapshot(true);

    expect(snapshot.mode).toBe('live-http');
    expect(snapshot.daemonConnected).toBe(false);
    expect(snapshot.fallbackReason).toContain('ECONNREFUSED');
    expect(snapshot.hands).toEqual([]);
    expect(snapshot.auditRecords).toEqual([]);
    expect(snapshot.health.daemon_connected).toBe(false);
    expect(client.connectionMode).toBe('live-http');
    expect(client.daemonConnected).toBe(false);
    await expect(client.createHand({ name: 'offline' })).rejects.toThrow('offline');
    await expect(client.deleteHand('h1')).rejects.toThrow('offline');
    await expect(client.getConsoleLogs('h1')).rejects.toThrow('offline');
    expect(client.getRecentEvents()).toEqual([]);

    client.setDataSource(false);
    const demo = await client.createHand({ name: 'demo' });
    expect(demo.name).toBe('demo');
    expect(client.getRecentEvents()).toHaveLength(1);
  });

  test('keeps Tauri live mode when daemon_health reports an offline socket', async () => {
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

    expect(snapshot.mode).toBe('live-tauri');
    expect(snapshot.daemonConnected).toBe(false);
    expect(snapshot.fallbackReason).toContain('UDS socket not found');
    expect(snapshot.hands).toEqual([]);
    expect(client.connectionMode).toBe('live-tauri');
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
    if (url.includes('/v1/audit') && !url.includes('/v1/audit/export')) {
      return makeJsonResponse({ ok: true, data: { records: [] }, error: null });
    }

    return extraHandler(url, method, parsedBody);
  }) as unknown as typeof fetch;

  const client = createDaemonClient({ baseUrl: 'http://127.0.0.1:47821', bearerToken: 'tok' });
  const snap = await client.fetchSnapshot(true);
  expect(snap.mode).toBe('live-http');
  return { client, requests };
}

describe('Live browser Hand lifecycle', () => {
  const url = 'http://127.0.0.1:49100/fixture';
  const hand = { hand_id: 'h3', name: 'fixture', state: 'running', pid: 123, url: 'about:blank' };
  const page = { hand_id: 'h3', url, title: 'Fixture', snapshot_rev: 4 };
  const snapshot = { hand_id: 'h3', url, title: 'Fixture', rev: 5, text: 'button "Local fixture"' };

  test('HTTP uses actual Hand endpoints and rejects denied mutations', async () => {
    const { client, requests } = await connectClientToMockHttp((requestUrl, method) => {
      const path = new URL(requestUrl).pathname;
      const denied = { error: { code: 'POLICY_DENIED', message: 'Hand policy denied' } };
      if (path.endsWith('/takeover') || path.endsWith('/h4')) return makeJsonResponse(denied, 403);
      const data = path.endsWith('/navigate') ? page : path.endsWith('/snapshot') ? snapshot
        : { ...hand, state: method === 'DELETE' ? 'closed' : 'running' };
      return makeJsonResponse({ ok: true, data });
    });
    const created = await client.createHand({ name: 'fixture' });
    expect(created.chromium_pid).toBe(123);
    expect((await client.navigateHand(created, { action: 'goto', url })).url).toBe(url);
    await client.navigateHand(created, { action: 'reload' });
    expect(await client.snapshotHand(created)).toEqual({
      url, title: 'Fixture', snapshot_rev: 5, text: snapshot.text,
    });
    expect((await client.getHand('h3')).state).toBe('Running');
    expect((await client.deleteHand('h3')).deleted).toBe(true);
    await expect(client.deleteHand('h4')).rejects.toThrow('Hand policy denied');
    await expect(client.takeoverHand('h3')).rejects.toThrow('Hand policy denied');
    expect(client.getRecentEvents()).toEqual([]);
    expect(requests.slice(4).map(({ url: endpoint, method, body }) => [new URL(endpoint).pathname, method, body])).toEqual([
      ['/v1/hands', 'POST', { name: 'fixture', enclave: 'default', url: 'about:blank', engine_mode: 'full', interaction_mode: 'observe' }],
      ['/v1/hands/h3/navigate', 'POST', { action: 'goto', url }],
      ['/v1/hands/h3/navigate', 'POST', { action: 'reload' }],
      ['/v1/hands/h3/snapshot', 'POST', { mode: 'full', max_nodes: 200, include_text: true }],
      ['/v1/hands/h3', 'GET', null],
      ['/v1/hands/h3', 'DELETE', null],
      ['/v1/hands/h4', 'DELETE', null],
      ['/v1/hands/h3/takeover', 'POST', { reason: 'Control Deck keyboard takeover' }],
    ]);
  });

  test('Tauri mirrors browser operations and renders only real capture frames', async () => {
    const { client, calls } = await connectClientToMockTauri(async (command) => {
      switch (command) {
        case 'create_hand':
        case 'get_hand':
          return { daemon_connected: true, ok: true, data: hand };
        case 'navigate_hand':
          return { daemon_connected: true, ok: true, data: page };
        case 'snapshot_hand':
          return { daemon_connected: true, ok: true, data: snapshot };
        case 'delete_hand':
          return { daemon_connected: true, ok: true, data: { ...hand, state: 'closed' } };
        case 'takeover_hand':
          throw 'HTTP 403: Hand policy denied';
        case 'capture_hand_screenshot':
          return { daemon_connected: true, ok: true, data: {
            hand_id: 'h3', format: 'jpeg', mime_type: 'image/jpeg', data_b64: 'YWJj',
            width: 1280, height: 800, byte_len: 3,
          } };
        default:
          throw new Error(`Unexpected command ${command}`);
      }
    });
    const created = await client.createHand({ name: 'fixture' });
    await client.getHand(created.hand_id);
    await client.navigateHand(created, { action: 'back' });
    expect((await client.snapshotHand(created)).snapshot_rev).toBe(5);
    await expect(client.takeoverHand(created.hand_id)).rejects.toThrow('Hand policy denied');
    const frame = await new Promise<ScreencastWireFrameDto>((resolve, reject) => {
      const stop = client.subscribeScreencast('h3', {}, (frame) => { stop(); resolve(frame); },
        (message) => { stop(); reject(new Error(message)); });
    });
    expect(frame.source).toBe('screenshot');
    expect(frame.data_base64).toBe('YWJj');
    await client.deleteHand('h3');
    expect(calls.find(call => call.cmd === 'navigate_hand')?.args).toEqual({ handId: 'h3', payload: { action: 'back' } });
    expect(calls.find(call => call.cmd === 'snapshot_hand')?.args).toEqual({
      handId: 'h3', payload: { mode: 'full', max_nodes: 200, include_text: true },
    });
  });

  test('Swarm launch sends the daemon task schema and does not fabricate a run on refusal', async () => {
    let denied = false;
    const { client, requests } = await connectClientToMockHttp(() => denied
      ? makeJsonResponse({ error: { message: 'Swarm refused' } }, 403)
      : makeJsonResponse({ ok: true, data: {
          swarm_id: 'sw_3', total: 1, completed: 0, failed: 0, running: 1,
          results: [{ task_id: 'fixture', hand_id: 'h3', state: 'running', url }],
        } }));
    const request = {
      name: 'fixture', concurrency: 1, engine_mode: 'full' as const, enclave: 'default',
      tasks: [{ id: 'fixture', url, goal: 'Inspect local page' }],
    };
    expect((await client.launchSwarmRun(request)).swarm_id).toBe('sw_3');
    expect(requests.at(-1)?.body).toEqual({
      concurrency: 1, enclave: 'default', tasks: [{ id: 'fixture', url }],
    });
    denied = true;
    await expect(client.launchSwarmRun(request)).rejects.toThrow('Swarm refused');
  });
});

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

  test('live-tauri invokes hibernate_hand and reports a disconnected bridge', async () => {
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
    await expect(client.hibernateHand('h2')).rejects.toThrow('socket disconnected');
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
      routing_mode: 'proxy',
      upstream_endpoint: 'http://127.0.0.1:8890',
      strict_isolation: true,
    });

    const stopReq = requests.find((r) => r.url.endsWith('/v1/enclaves/staging/proxy/stop'));
    expect(stopReq?.method).toBe('POST');
    expect(stopReq?.body).toEqual({});
  });
});

function decodeBase64Utf8(b64: string): string {
  const binary = atob(b64);
  const bytes = Uint8Array.from(binary, (ch) => ch.charCodeAt(0));
  return new TextDecoder().decode(bytes);
}

function sleep(ms: number): Promise<void> {
  return new Promise((resolve) => {
    setTimeout(resolve, ms);
  });
}

class MockScreencastWebSocket {
  public static readonly CONNECTING = 0;
  public static readonly OPEN = 1;
  public static readonly CLOSING = 2;
  public static readonly CLOSED = 3;
  public static instances: MockScreencastWebSocket[] = [];

  public readonly url: string;
  public readyState = MockScreencastWebSocket.OPEN;
  public sent: string[] = [];
  public closed = false;
  public onopen: ((ev: Event) => void) | null = null;
  public onmessage: ((ev: MessageEvent) => void) | null = null;
  public onerror: ((ev: Event) => void) | null = null;
  public onclose: ((ev: CloseEvent) => void) | null = null;

  constructor(url: string) {
    this.url = url;
    MockScreencastWebSocket.instances.push(this);
  }

  public send(data: string): void {
    this.sent.push(data);
  }

  public close(): void {
    this.closed = true;
    this.readyState = MockScreencastWebSocket.CLOSED;
  }

  public emitJson(payload: unknown): void {
    this.onmessage?.({ data: JSON.stringify(payload) } as MessageEvent);
  }
}

describe('DaemonControlClient — v0.2 subscribeScreencast', () => {
  test('demo-simulation delivers synthetic SVG frames, computes measured_fps, reflects input, and stops on unsubscribe', async () => {
    const client = createDaemonClient();
    const frames: ScreencastWireFrameDto[] = [];

    await client.sendHandInput('h1', {
      kind: 'pointer',
      event: 'down',
      x: 420,
      y: 260,
      button: 'left',
      click_count: 1,
    });

    const unsubscribe = client.subscribeScreencast(
      'h1',
      {
        fps: 20,
        quality: 80,
        max_width: 1280,
        max_height: 720,
        profile: 'focus',
        hand: {
          hand_id: 'h1',
          name: 'GitHub',
          title: 'Pull Requests · sahasra',
          url: 'https://github.com/EazyLee30/sahasra/pulls',
          enclave: 'research',
          policy: 'autonomous',
          engine_mode: 'full',
        },
      },
      (frame) => {
        frames.push(frame);
      }
    );

    // Frame #1 arrives synchronously on subscribe
    expect(frames.length).toBe(1);
    const first = frames[0]!;
    expect(first.hand_id).toBe('h1');
    expect(first.seq).toBe(1);
    expect(first.format).toBe('svg');
    expect(first.source).toBe('demo');
    expect(first.width).toBe(1280);
    expect(first.height).toBe(720);
    expect(first.fps_target).toBe(20);
    expect(first.timestamp_ms).toBeGreaterThan(0);
    expect(first.measured_fps).toBeGreaterThan(0);
    expect(first.byte_length).toBeGreaterThan(0);

    const decodedSvg = decodeBase64Utf8(first.data_base64);
    expect(decodedSvg).toContain('<svg');
    expect(decodedSvg).toContain('Pull Requests');
    expect(decodedSvg).toContain('PTR DOWN 420,260');

    // Wait for at least one interval tick so rolling measured_fps updates across multiple frames
    await sleep(130);
    expect(frames.length).toBeGreaterThanOrEqual(2);
    expect(frames[frames.length - 1]!.measured_fps).toBeGreaterThan(0);

    // Unsubscribe must halt all further frame callbacks
    unsubscribe();
    const countAtUnsub = frames.length;
    await sleep(120);
    expect(frames.length).toBe(countAtUnsub);
  });

  test('protected grid previews use authorized screenshots and reject another Hand', async () => {
    MockScreencastWebSocket.instances = [];
    globalThis.WebSocket = MockScreencastWebSocket as unknown as typeof WebSocket;
    const { client } = await connectClientToMockHttp(() =>
      makeJsonResponse({ ok: false, data: null, error: { message: 'Not found' } }, 404)
    );
    const calls: { url: string; auth: string | null }[] = [];
    let id = 'h3';
    globalThis.fetch = (async (input: string | URL | Request, init?: RequestInit) => {
      calls.push({ url: String(input), auth: new Headers(init?.headers).get('Authorization') });
      return makeJsonResponse({ ok: true, data: { hand_id: id, data_b64: 'YWJj', format: 'jpeg' } });
    }) as unknown as typeof fetch;

    const next = () => new Promise<ScreencastWireFrameDto | string>(resolve => {
      const stop = client.subscribeScreencast('h3', { profile: 'grid' },
        frame => { stop(); resolve(frame); },
        message => { stop(); resolve(message); });
    });
    expect(await next()).toMatchObject({ hand_id: 'h3', source: 'screenshot', data_base64: 'YWJj' });
    id = 'h4';
    expect(await next()).toBe('Unexpected screenshot Hand');
    expect(MockScreencastWebSocket.instances).toHaveLength(0);
    expect(calls).toEqual(Array(2).fill({
      url: 'http://127.0.0.1:47821/v1/hands/h3/screenshot', auth: 'Bearer tok',
    }));
  });

  test('live-http opens /v1/hands/:id/stream WebSocket with canonical query params, parses ScreencastWireFrame and closes cleanly', async () => {
    MockScreencastWebSocket.instances = [];
    globalThis.WebSocket = MockScreencastWebSocket as unknown as typeof WebSocket;

    const { client } = await connectClientToMockHttp(() =>
      makeJsonResponse({ ok: false, data: null, error: { message: 'Not found' } }, 404)
    );

    const frames: ScreencastWireFrameDto[] = [];
    const unsubscribe = client.subscribeScreencast(
      'h3',
      { fps: 24, quality: 70, max_width: 1280, max_height: 720 },
      (frame) => frames.push(frame)
    );

    expect(MockScreencastWebSocket.instances.length).toBe(1);
    const socket = MockScreencastWebSocket.instances[0]!;
    expect(socket.url).toBe(
      'ws://127.0.0.1:47821/v1/hands/h3/stream?fps=24&quality=70&max_width=1280&max_height=720&token=tok'
    );

    // 1. Canonical v0.2.0-mvp ScreencastWireFrame JSON text frame
    socket.emitJson({
      hand_id: 'h3',
      seq: 101,
      format: 'jpeg',
      data_base64: 'ZmFrZS1qcGVnLTE=',
      width: 1280,
      height: 720,
      timestamp_ms: 1764678600000,
      fps_target: 24,
    });

    await sleep(40);

    // 2. Canonical png frame inside optional envelope
    socket.emitJson({
      type: 'screencast.frame',
      payload: {
        hand_id: 'h3',
        seq: 102,
        format: 'png',
        data_base64: 'ZmFrZS1wbmctMg==',
        width: 1280,
        height: 720,
        timestamp_ms: 1764678600050,
        fps_target: 24,
      },
    });

    // Non-frame control message should be ignored silently
    socket.emitJson({ type: 'screencast.ping' });

    expect(frames.length).toBe(2);
    expect(frames[0]?.hand_id).toBe('h3');
    expect(frames[0]?.seq).toBe(101);
    expect(frames[0]?.format).toBe('jpeg');
    expect(frames[0]?.data_base64).toBe('ZmFrZS1qcGVnLTE=');
    expect(frames[0]?.timestamp_ms).toBe(1764678600000);
    expect(frames[0]?.fps_target).toBe(24);
    expect(frames[0]?.source).toBe('ws');
    expect(frames[0]?.measured_fps).toBeGreaterThan(0);

    expect(frames[1]?.seq).toBe(102);
    expect(frames[1]?.format).toBe('png');
    expect(frames[1]?.data_base64).toBe('ZmFrZS1wbmctMg==');
    expect(frames[1]?.timestamp_ms).toBe(1764678600050);
    expect(frames[1]?.source).toBe('ws');
    expect(frames[1]?.measured_fps).toBeGreaterThan(0);

    unsubscribe();
    expect(socket.closed).toBe(true);
    expect(socket.onmessage).toBeNull();

    // Emitting after unsubscribe must not invoke callback
    socket.emitJson({
      hand_id: 'h3',
      seq: 103,
      format: 'jpeg',
      data_base64: 'YWZ0ZXItdW5zdWI=',
      width: 1280,
      height: 720,
      timestamp_ms: 1764678600100,
      fps_target: 24,
    });
    expect(frames.length).toBe(2);
  });
});

describe('DaemonControlClient — v0.2 sendHandInput (pointer & keyboard)', () => {
  test('demo-simulation accepts canonical pointer/key events and skips event bus spam only for pointer move', async () => {
    const client = createDaemonClient();
    const events: DaemonEventDto[] = [];
    client.subscribeEvents((ev) => events.push(ev));

    const downRes = await client.sendHandInput('h3', {
      kind: 'pointer',
      event: 'down',
      x: 640,
      y: 360,
      button: 'left',
      click_count: 1,
    });
    const moveRes = await client.sendHandInput('h3', {
      kind: 'pointer',
      event: 'move',
      x: 680,
      y: 390,
      button: 'none',
    });
    const wheelRes = await client.sendHandInput('h3', {
      kind: 'pointer',
      event: 'wheel',
      x: 680,
      y: 390,
      delta_x: 0,
      delta_y: -120,
    });
    const keyRes = await client.sendHandInput('h3', {
      kind: 'key',
      event: 'down',
      key: 'Enter',
      code: 'Enter',
      text: '\r',
      modifiers: 0,
    });
    const charRes = await client.sendHandInput('h3', {
      kind: 'key',
      event: 'char',
      key: 'a',
      code: 'KeyA',
      text: 'a',
      modifiers: 0,
    });

    for (const res of [downRes, moveRes, wheelRes, keyRes, charRes]) {
      expect(res.hand_id).toBe('h3');
      expect(res.accepted).toBe(true);
      expect(res.dispatched_to).toBe('demo');
      expect(res.rtt_ms).toBeGreaterThanOrEqual(0.1);
      expect(res.error).toBeNull();
    }
    expect(downRes.kind).toBe('pointer');
    expect(moveRes.kind).toBe('pointer');
    expect(wheelRes.kind).toBe('pointer');
    expect(keyRes.kind).toBe('key');
    expect(charRes.kind).toBe('key');

    // pointer/move is silent; pointer/down, pointer/wheel, key/down, key/char emit takeover.input events
    expect(events.length).toBe(4);
    expect(events.every((e) => e.type === 'takeover.input' && e.category === 'takeover')).toBe(
      true
    );
  });

  test('live-http sends canonical input payloads and reports transport errors', async () => {
    let failNext = false;
    const { client, requests } = await connectClientToMockHttp((url, method, body) => {
      if (url.endsWith('/v1/hands/h3/input') && method === 'POST') {
        if (failNext) {
          throw new Error('ECONNRESET');
        }
        return makeJsonResponse({
          ok: true,
          data: {
            hand_id: 'h3',
            accepted: true,
            kind: body?.kind ?? 'pointer',
            rtt_ms: 4,
          },
          error: null,
        });
      }
      return makeJsonResponse({ ok: false, data: null, error: { message: 'Not found' } }, 404);
    });

    const pointerRes = await client.sendHandInput('h3', {
      kind: 'pointer',
      event: 'down',
      x: 120.5,
      y: 240.0,
      button: 'left',
      click_count: 1,
    });
    expect(pointerRes.accepted).toBe(true);
    expect(pointerRes.kind).toBe('pointer');
    expect(pointerRes.dispatched_to).toBe('http');
    expect(pointerRes.rtt_ms).toBe(4);

    const keyRes = await client.sendHandInput('h3', {
      kind: 'key',
      event: 'down',
      key: 'Enter',
      code: 'Enter',
      text: '\r',
      modifiers: 0,
    });
    expect(keyRes.accepted).toBe(true);
    expect(keyRes.kind).toBe('key');
    expect(keyRes.dispatched_to).toBe('http');
    expect(keyRes.rtt_ms).toBe(4);

    const inputReqs = requests.filter((r) => r.url.endsWith('/v1/hands/h3/input'));
    expect(inputReqs.length).toBe(2);
    expect(inputReqs[0]?.method).toBe('POST');
    expect(inputReqs[0]?.body).toEqual({
      kind: 'pointer',
      event: 'down',
      x: 120.5,
      y: 240.0,
      button: 'left',
      click_count: 1,
    });
    expect(inputReqs[1]?.body).toEqual({
      kind: 'key',
      event: 'down',
      key: 'Enter',
      code: 'Enter',
      text: '\r',
      modifiers: 0,
    });

    failNext = true;
    await expect(client.sendHandInput('h3', {
      kind: 'pointer', event: 'wheel', x: 500, y: 300, delta_y: -120,
    })).rejects.toThrow('ECONNRESET');
  });

  test('live-tauri invokes send_hand_input and reports a disconnected bridge', async () => {
    let returnOffline = false;
    const { client, calls } = await connectClientToMockTauri(async (cmd, args) => {
      if (cmd === 'send_hand_input') {
        if (returnOffline) {
          return {
            daemon_connected: false,
            ok: false,
            data: null,
            error_message: 'UDS socket offline',
          };
        }
        const payload = args?.payload as Record<string, unknown> | undefined;
        return {
          daemon_connected: true,
          ok: true,
          data: {
            hand_id: 'h3',
            accepted: true,
            kind: payload?.kind ?? 'key',
            rtt_ms: 2,
          },
          error_message: null,
        };
      }
      throw new Error(`Unexpected command: ${cmd}`);
    });

    const keyRes = await client.sendHandInput('h3', {
      kind: 'key',
      event: 'down',
      key: 'Tab',
      code: 'Tab',
      modifiers: 8,
    });
    expect(keyRes.accepted).toBe(true);
    expect(keyRes.dispatched_to).toBe('tauri_uds');
    expect(keyRes.rtt_ms).toBe(2);
    expect(keyRes.kind).toBe('key');

    const moveRes = await client.sendHandInput('h3', {
      kind: 'pointer',
      event: 'move',
      x: 120,
      y: 240,
      button: 'none',
    });
    expect(moveRes.accepted).toBe(true);
    expect(moveRes.kind).toBe('pointer');
    expect(moveRes.dispatched_to).toBe('tauri_uds');

    const inputCall = calls.find((c) => c.cmd === 'send_hand_input');
    expect(inputCall?.args).toEqual({
      handId: 'h3',
      payload: {
        kind: 'key',
        event: 'down',
        key: 'Tab',
        code: 'Tab',
        modifiers: 8,
      },
    });

    returnOffline = true;
    await expect(client.sendHandInput('h3', {
      kind: 'key', event: 'char', key: 'x', code: 'KeyX', text: 'x',
    })).rejects.toThrow('UDS socket offline');
  });
});

describe('DaemonControlClient — v0.2 RAM Governor (getGovernorStatus & enforceRamGovernor)', () => {
  function buildHighPressureHands(): HandSummary[] {
    const baseRunning = INITIAL_DEMO_HANDS[0]!;
    const baseTakeover = INITIAL_DEMO_HANDS[2]!;
    const baseHibernated = INITIAL_DEMO_HANDS[7]!;

    return [
      {
        ...baseTakeover,
        hand_id: 'h_takeover',
        name: 'Active Takeover Hand',
        state: 'Paused',
        pause_reason: 'Takeover',
        interaction_mode: 'takeover',
        rss_mb: 620,
        // Oldest timestamp: MUST STILL BE PROTECTED because in_takeover is true
        updated_at: '2026-12-01T14:00:00Z',
      },
      {
        ...baseRunning,
        hand_id: 'h_idle_old',
        name: 'Oldest Idle Hand',
        state: 'Running',
        pause_reason: null,
        interaction_mode: 'observe',
        rss_mb: 580,
        updated_at: '2026-12-01T14:10:00Z',
      },
      {
        ...baseRunning,
        hand_id: 'h_idle_mid',
        name: 'Middle Idle Hand',
        state: 'Running',
        pause_reason: null,
        interaction_mode: 'observe',
        rss_mb: 440,
        updated_at: '2026-12-01T14:20:00Z',
      },
      {
        ...baseRunning,
        hand_id: 'h_idle_new',
        name: 'Newest Active Hand',
        state: 'Running',
        pause_reason: null,
        interaction_mode: 'observe',
        rss_mb: 240,
        updated_at: '2026-12-01T14:30:00Z',
      },
      {
        ...baseHibernated,
        hand_id: 'h_already_hib',
        state: 'Hibernated',
        rss_mb: 0,
      },
    ];
  }

  test('demo-simulation dry_run previews LRU evictions without mutating hands; enforce hibernates LRU idle hands while protecting in_takeover', async () => {
    const client = createDaemonClient();
    const events: DaemonEventDto[] = [];
    client.subscribeEvents((ev) => events.push(ev));

    const pressureHands = buildHighPressureHands();
    // Total active RSS = 620 + 580 + 440 + 240 = 1880 MiB / 2048 MiB (~91.8%, critical)
    const statusBefore = await client.getGovernorStatus(pressureHands);
    expect(statusBefore.used_mb).toBe(1880);
    expect(statusBefore.limit_mb).toBe(2048);
    expect(statusBefore.watermark).toBe('critical');
    expect(statusBefore.overshoot_mb).toBeGreaterThan(0);
    expect(statusBefore.overshoot_pct).toBeGreaterThan(0);
    expect(statusBefore.active_hands).toBe(4);
    expect(statusBefore.hibernated_hands).toBe(1);
    expect(statusBefore.protected_hands).toEqual(['h_takeover']);
    // Recommended evictions must start with oldest eligible LRU hand and never include takeover hand
    expect(statusBefore.recommended_evictions).toEqual(['h_idle_old']);
    expect(statusBefore.recommended_evictions).not.toContain('h_takeover');

    // Dry-run preview must NOT mutate hands or emit budget.action_taken
    const dryRun = await client.enforceRamGovernor({
      dry_run: true,
      force_target_mb: 900,
      hands: pressureHands,
    });
    expect(dryRun.dry_run).toBe(true);
    expect(dryRun.watermark_before).toBe('critical');
    expect(dryRun.used_mb_before).toBe(1880);
    expect(dryRun.target_mb).toBe(900);
    expect(dryRun.evicted_hands).toEqual(['h_idle_old', 'h_idle_mid']);
    expect(dryRun.evicted_hands).not.toContain('h_takeover');
    expect(dryRun.skipped_hand_ids).toContain('h_takeover');
    expect(dryRun.reclaimed_mb).toBe(1020);
    expect(dryRun.used_mb_after).toBe(860);
    expect(dryRun.overshoot_pct).toBe(0);
    expect(dryRun.enforcement_ms).toBeGreaterThanOrEqual(0);
    expect(dryRun.watermark_after).toBe('normal');
    // Original hands array was not mutated, nor were any budget events emitted
    expect(pressureHands.find((h) => h.hand_id === 'h_idle_old')?.state).toBe('Running');
    expect(events.length).toBe(0);

    // Real enforcement with very aggressive target (200 MiB) must evict ALL eligible idle hands
    // yet STILL strictly protect active takeover hand (h_takeover)!
    const applied = await client.enforceRamGovernor({
      dry_run: false,
      force_target_mb: 200,
      hands: pressureHands,
    });
    expect(applied.dry_run).toBe(false);
    expect(applied.evicted_hands).toEqual(['h_idle_old', 'h_idle_mid', 'h_idle_new']);
    expect(applied.evicted_hands).not.toContain('h_takeover');
    expect(applied.skipped_hand_ids).toEqual(['h_takeover']);
    expect(applied.reclaimed_mb).toBe(1260);
    expect(applied.used_mb_after).toBe(620);
    expect(applied.watermark_after).toBe('normal');
    expect(applied.status.hibernated_hands).toBe(4);
    expect(applied.status.active_hands).toBe(1);
    expect(applied.status.protected_hands).toEqual(['h_takeover']);
    expect(applied.status.last_eviction_hand_id).toBe('h_idle_new');
    expect(
      applied.status.candidates.find((c) => c.hand_id === 'h_takeover')?.in_takeover
    ).toBe(true);

    // Emits budget.action_taken event
    expect(events.length).toBe(1);
    expect(events[0]?.type).toBe('budget.action_taken');
    expect(events[0]?.category).toBe('ram');
    expect(events[0]?.level).toBe('warn');

    // Internal demo hand state was updated for real enforce on default INITIAL_DEMO_HANDS too
    const defaultClient = createDaemonClient();
    const beforeDefault = await defaultClient.getGovernorStatus();
    const dryDefault = await defaultClient.enforceRamGovernor({
      dry_run: true,
      force_target_mb: 500,
    });
    expect(dryDefault.dry_run).toBe(true);
    expect(dryDefault.evicted_hands.length).toBeGreaterThan(0);
    expect(dryDefault.evicted_hands).not.toContain('h3');
    expect(dryDefault.skipped_hand_ids).toContain('h3');
    const afterDryDefault = await defaultClient.getGovernorStatus();
    expect(afterDryDefault.used_mb).toBe(beforeDefault.used_mb);
    expect(afterDryDefault.hibernated_hands).toBe(beforeDefault.hibernated_hands);

    const realDefault = await defaultClient.enforceRamGovernor({
      dry_run: false,
      force_target_mb: 500,
    });
    expect(realDefault.dry_run).toBe(false);
    expect(realDefault.evicted_hands).not.toContain('h3');
    expect(realDefault.skipped_hand_ids).toContain('h3');
    const afterRealDefault = await defaultClient.getGovernorStatus();
    expect(afterRealDefault.used_mb).toBeLessThan(beforeDefault.used_mb);
    expect(afterRealDefault.hibernated_hands).toBe(
      beforeDefault.hibernated_hands + realDefault.evicted_hands.length
    );
  });

  test('live-http calls GET /v1/governor/status and POST /v1/governor/enforce with canonical v0.2.0-mvp wire schema', async () => {
    const { client, requests } = await connectClientToMockHttp((url, method, body) => {
      if (url.endsWith('/v1/governor/status') && method === 'GET') {
        return makeJsonResponse({
          ok: true,
          data: {
            watermark: 'warn',
            used_mb: 1620,
            limit_mb: 2048,
            utilization_pct: 79,
            overshoot_pct: 4.1,
            active_hands: 5,
            hibernated_hands: 1,
            recommended_evictions: ['h7'],
          },
          error: null,
        });
      }
      if (url.endsWith('/v1/governor/enforce') && method === 'POST') {
        const isDry = Boolean(body?.dry_run);
        return makeJsonResponse({
          ok: true,
          data: {
            watermark_before: 'critical',
            watermark_after: 'normal',
            used_mb_before: 1900,
            used_mb_after: 900,
            limit_mb: 2048,
            overshoot_pct: 0.0,
            evicted_hands: ['h2'],
            enforcement_ms: 12,
            dry_run: isDry,
          },
          error: null,
        });
      }
      return makeJsonResponse({ ok: false, data: null, error: { message: 'Not found' } }, 404);
    });

    const status = await client.getGovernorStatus(INITIAL_DEMO_HANDS);
    expect(status.used_mb).toBe(1620);
    expect(status.limit_mb).toBe(2048);
    expect(status.utilization_pct).toBe(79);
    expect(status.overshoot_pct).toBe(4.1);
    expect(status.watermark).toBe('warn');
    expect(status.active_hands).toBe(5);
    expect(status.hibernated_hands).toBe(1);
    expect(status.recommended_evictions).toEqual(['h7']);
    // Live candidates enriched from active hands include protected takeover hand h3
    expect(status.protected_hands).toContain('h3');

    const dryRes = await client.enforceRamGovernor({
      dry_run: true,
      force_target_mb: 1024,
      hands: INITIAL_DEMO_HANDS,
    });
    expect(dryRes.dry_run).toBe(true);
    expect(dryRes.watermark_before).toBe('critical');
    expect(dryRes.watermark_after).toBe('normal');
    expect(dryRes.used_mb_before).toBe(1900);
    expect(dryRes.used_mb_after).toBe(900);
    expect(dryRes.overshoot_pct).toBe(0);
    expect(dryRes.evicted_hands).toEqual(['h2']);
    expect(dryRes.enforcement_ms).toBe(12);
    expect(dryRes.reclaimed_mb).toBe(1000);

    const applyRes = await client.enforceRamGovernor({ dry_run: false });
    expect(applyRes.dry_run).toBe(false);
    expect(applyRes.evicted_hands).toEqual(['h2']);
    expect(applyRes.enforcement_ms).toBe(12);

    const enforceReqs = requests.filter((r) => r.url.endsWith('/v1/governor/enforce'));
    expect(enforceReqs.length).toBe(2);
    expect(enforceReqs[0]?.body).toEqual({ dry_run: true, force_target_mb: 1024 });
    expect(enforceReqs[1]?.body).toEqual({ dry_run: false });
  });

  test('live-tauri invokes governor_status and enforce_ram_governor with canonical wire schema and falls back when offline', async () => {
    let returnOffline = false;
    const { client, calls } = await connectClientToMockTauri(async (cmd, args) => {
      if (cmd === 'governor_status') {
        if (returnOffline) {
          return {
            daemon_connected: false,
            ok: false,
            data: null,
            error_message: 'UDS socket offline',
          };
        }
        return {
          daemon_connected: true,
          ok: true,
          data: {
            watermark: 'critical',
            used_mb: 1840,
            limit_mb: 2048,
            utilization_pct: 90,
            overshoot_pct: 15.0,
            active_hands: 6,
            hibernated_hands: 2,
            recommended_evictions: ['h9', 'h7'],
          },
          error_message: null,
        };
      }
      if (cmd === 'enforce_ram_governor') {
        if (returnOffline) {
          return {
            daemon_connected: false,
            ok: false,
            data: null,
            error_message: 'UDS socket offline',
          };
        }
        return {
          daemon_connected: true,
          ok: true,
          data: {
            watermark_before: 'critical',
            watermark_after: 'normal',
            used_mb_before: 1840,
            used_mb_after: 1320,
            limit_mb: 2048,
            overshoot_pct: 0.0,
            evicted_hands: ['h9', 'h7'],
            enforcement_ms: 15,
            dry_run: Boolean(args?.dryRun),
          },
          error_message: null,
        };
      }
      throw new Error(`Unexpected command: ${cmd}`);
    });

    const status = await client.getGovernorStatus();
    expect(status.watermark).toBe('critical');
    expect(status.used_mb).toBe(1840);
    expect(status.utilization_pct).toBe(90);
    expect(status.overshoot_pct).toBe(15);
    expect(status.recommended_evictions).toEqual(['h9', 'h7']);

    const enforced = await client.enforceRamGovernor({
      dry_run: false,
      force_target_mb: 1400,
    });
    expect(enforced.watermark_before).toBe('critical');
    expect(enforced.watermark_after).toBe('normal');
    expect(enforced.evicted_hands).toEqual(['h9', 'h7']);
    expect(enforced.enforcement_ms).toBe(15);
    expect(enforced.reclaimed_mb).toBe(520);

    const enforceCall = calls.find((c) => c.cmd === 'enforce_ram_governor');
    expect(enforceCall?.args).toEqual({
      dryRun: false,
      forceTargetMb: 1400,
    });

    // Offline fallback computes clean demo governor status/enforce
    returnOffline = true;
    const fallbackStatus = await client.getGovernorStatus();
    expect(fallbackStatus.limit_mb).toBe(2048);
    expect(fallbackStatus.protected_hands).toContain('h3');

    const fallbackDry = await client.enforceRamGovernor({
      dry_run: true,
      force_target_mb: 500,
    });
    expect(fallbackDry.dry_run).toBe(true);
    expect(fallbackDry.evicted_hands).not.toContain('h3');
    expect(fallbackDry.skipped_hand_ids).toContain('h3');
  });
});

// ===========================================================================
// Phase 5–7 Ecosystem & Commercial Plane (Wave D `/v1` contract)
// ===========================================================================

describe('DaemonControlClient — Wave D resumeDagRun', () => {
  test('demo mode resumes failed checkpoint run, completes pending waves, persists state, and emits dag.run_resumed', async () => {
    const client = createDaemonClient();
    const events: DaemonEventDto[] = [];
    client.subscribeEvents((ev) => events.push(ev));

    const initialRuns = await client.listDagRuns();
    const failedRun = initialRuns.find((r) => r.run_id === 'dag_01JEV8F3');
    expect(failedRun?.status).toBe('failed');
    expect(failedRun?.completed_nodes).toBe(1);
    expect(failedRun?.nodes.find((n) => n.node_id === 'run-smoke-suite')?.status).toBe('failed');

    const resumed = await client.resumeDagRun('dag_01JEV8F3', 4);
    expect(resumed.run_id).toBe('dag_01JEV8F3');
    expect(resumed.status).toBe('completed');
    expect(resumed.total_nodes).toBe(3);
    expect(resumed.completed_nodes).toBe(3);
    expect(resumed.pending_approval_nodes).toEqual([]);
    expect(resumed.nodes.find((n) => n.node_id === 'run-smoke-suite')?.status).toBe('succeeded');
    expect(resumed.nodes.find((n) => n.node_id === 'run-smoke-suite')?.error).toBeNull();
    expect(resumed.nodes.find((n) => n.node_id === 'publish-canary-report')?.status).toBe(
      'succeeded'
    );

    const updatedRuns = await client.listDagRuns();
    expect(updatedRuns.find((r) => r.run_id === 'dag_01JEV8F3')?.status).toBe('completed');

    expect(events.length).toBe(1);
    expect(events[0]?.type).toBe('dag.run_resumed');
    expect(events[0]?.category).toBe('dag');
    expect(events[0]?.level).toBe('info');
    expect(events[0]?.payload.run_id).toBe('dag_01JEV8F3');
    expect(events[0]?.payload.concurrency).toBe(4);

    // Unknown run ID degrades cleanly to a synthetic resumed checkpoint
    const synthetic = await client.resumeDagRun('dag_unknown_ckpt');
    expect(synthetic.run_id).toBe('dag_unknown_ckpt');
    expect(synthetic.status).toBe('completed');
    expect(synthetic.completed_nodes).toBe(1);
  });

  test('live-tauri invokes resume_dag_run and falls back cleanly when offline', async () => {
    let returnOffline = false;
    const { client, calls } = await connectClientToMockTauri(async (cmd, args) => {
      if (cmd === 'resume_dag_run') {
        if (returnOffline) {
          return {
            daemon_connected: false,
            ok: false,
            data: null,
            error_message: 'UDS socket offline',
          };
        }
        return {
          daemon_connected: true,
          ok: true,
          data: {
            run_id: String(args?.runId ?? 'dag_live_1'),
            workflow_name: 'tauri-resumed-dag',
            status: 'completed',
            created_at: '2026-12-01T15:00:00Z',
            updated_at: '2026-12-01T15:05:00Z',
            total_nodes: 2,
            completed_nodes: 2,
            pending_approval_nodes: [],
            nodes: [
              {
                node_id: 'n1',
                name: 'Wave 0 Check',
                kind: 'cli',
                status: 'succeeded',
                depends_on: [],
                wave: 0,
              },
              {
                node_id: 'n2',
                name: 'Wave 1 Verify',
                kind: 'browser',
                status: 'succeeded',
                depends_on: ['n1'],
                wave: 1,
              },
            ],
          },
          error_message: null,
        };
      }
      throw new Error(`Unexpected command: ${cmd}`);
    });

    const resumed = await client.resumeDagRun('dag_live_1', 3);
    expect(resumed.run_id).toBe('dag_live_1');
    expect(resumed.workflow_name).toBe('tauri-resumed-dag');
    expect(resumed.status).toBe('completed');
    expect(resumed.completed_nodes).toBe(2);

    const resumeCall = calls.find((c) => c.cmd === 'resume_dag_run');
    expect(resumeCall?.args).toEqual({ runId: 'dag_live_1', concurrency: 3 });

    returnOffline = true;
    const fallback = await client.resumeDagRun('dag_01JEV8F3');
    expect(fallback.run_id).toBe('dag_01JEV8F3');
    expect(fallback.status).toBe('completed');
  });

  test('live-http calls POST /v1/dags/runs/{run_id}/resume and falls back on network failure', async () => {
    let failNext = false;
    const { client, requests } = await connectClientToMockHttp((url, method) => {
      if (url.endsWith('/v1/dags/runs/dag_http_1/resume') && method === 'POST') {
        if (failNext) {
          throw new Error('ECONNRESET');
        }
        return makeJsonResponse({
          ok: true,
          data: {
            run_id: 'dag_http_1',
            workflow_name: 'http-resumed-dag',
            status: 'paused_for_approval',
            created_at: '2026-12-01T15:00:00Z',
            updated_at: '2026-12-01T15:06:00Z',
            total_nodes: 2,
            completed_nodes: 1,
            pending_approval_nodes: ['gate-1'],
            nodes: [
              {
                node_id: 'step-1',
                name: 'Step 1',
                kind: 'cli',
                status: 'succeeded',
                depends_on: [],
                wave: 0,
              },
              {
                node_id: 'gate-1',
                name: 'Approve',
                kind: 'approval',
                status: 'waiting_approval',
                depends_on: ['step-1'],
                wave: 1,
              },
            ],
          },
          error: null,
        });
      }
      return makeJsonResponse({ ok: false, data: null, error: { message: 'Not found' } }, 404);
    });

    const resumed = await client.resumeDagRun('dag_http_1', 2);
    expect(resumed.run_id).toBe('dag_http_1');
    expect(resumed.status).toBe('paused_for_approval');
    expect(resumed.pending_approval_nodes).toEqual(['gate-1']);

    const resumeReq = requests.find((r) => r.url.endsWith('/v1/dags/runs/dag_http_1/resume'));
    expect(resumeReq?.method).toBe('POST');
    expect(resumeReq?.body).toEqual({ concurrency: 2 });

    failNext = true;
    const fallback = await client.resumeDagRun('dag_01JEV8F3');
    expect(fallback.status).toBe('completed');
  });
});

describe('DaemonControlClient — Wave D getEngineMatrix', () => {
  test('demo mode exposes all 6 engines including native_http_eco, chromium, obscura, moli, lightpanda BYOB AGPL flag, and camoufox', async () => {
    const client = createDaemonClient();
    const matrix = await client.getEngineMatrix();

    expect(matrix.host_os).toBe('macos');
    expect(matrix.default_full_engine).toBe('chromium');
    expect(matrix.default_eco_engine).toBe('obscura');
    expect(matrix.entries.map((e) => e.engine_id)).toEqual([
      'native_http_eco',
      'chromium',
      'obscura',
      'moli',
      'lightpanda',
      'camoufox',
    ]);

    const nativeEco = matrix.entries.find((e) => e.engine_id === 'native_http_eco')!;
    expect(nativeEco.engine).toBe('native_http_eco');
    expect(nativeEco.engine_mode).toBe('eco');
    expect(nativeEco.built_in).toBe(true);
    expect(nativeEco.available).toBe(true);
    expect(nativeEco.byob_agpl_external).toBe(false);

    const chromium = matrix.entries.find((e) => e.engine_id === 'chromium')!;
    expect(chromium.engine).toBe('chromium');
    expect(chromium.engine_mode).toBe('full');
    expect(chromium.supports_zero_restart_takeover).toBe(true);
    expect(chromium.byob_agpl_external).toBe(false);

    const obscura = matrix.entries.find((e) => e.engine_id === 'obscura')!;
    expect(obscura.engine).toBe('obscura');
    expect(obscura.engine_mode).toBe('eco');
    expect(obscura.byob_agpl_external).toBe(false);

    const moli = matrix.entries.find((e) => e.engine_id === 'moli')!;
    expect(moli.engine).toBe('moli');
    expect(moli.engine_mode).toBe('eco');
    expect(moli.byob_agpl_external).toBe(false);

    const lightpanda = matrix.entries.find((e) => e.engine_id === 'lightpanda')!;
    expect(lightpanda.engine).toBe('lightpanda');
    expect(lightpanda.engine_mode).toBe('eco');
    expect(lightpanda.built_in).toBe(false);
    expect(lightpanda.byob_agpl_external).toBe(true);
    expect(lightpanda.license).toBe('AGPL-3.0-only');

    const camoufox = matrix.entries.find((e) => e.engine_id === 'camoufox')!;
    expect(camoufox.engine).toBe('camoufox');
    expect(camoufox.engine_mode).toBe('full');
    expect(camoufox.supports_zero_restart_takeover).toBe(true);
    expect(camoufox.byob_agpl_external).toBe(false);
  });

  test('live-tauri keeps the native engine and surfaces unavailable explicit drivers', async () => {
    const { client } = await connectClientToMockTauri(async (cmd, args) => {
      if (cmd === 'create_hand' && args?.engine === 'native_http_eco') {
        return {
          daemon_connected: true,
          ok: true,
          data: { hand_id: 'h-native', engine_mode: 'eco', engine: 'native_http_eco' },
        };
      }
      throw new Error('requested Eco engine obscura is unavailable');
    });

    const native = await client.createHand({ name: 'native', engine_mode: 'eco', engine: 'native_http_eco' });
    expect(native.engine).toBe('native_http_eco');
    await expect(
      client.createHand({ name: 'external', engine_mode: 'eco', engine: 'obscura' })
    ).rejects.toThrow('unavailable');
    await expect(
      client.migrateHand(native.hand_id, 'eco', undefined, { targetEngine: 'obscura' })
    ).rejects.toThrow('unavailable');
  });

  test('live-tauri invokes get_engine_matrix and falls back to demo matrix when offline', async () => {
    let returnOffline = false;
    const { client, calls } = await connectClientToMockTauri(async (cmd) => {
      if (cmd === 'get_engine_matrix') {
        if (returnOffline) {
          return {
            daemon_connected: false,
            ok: false,
            data: null,
            error_message: 'socket unavailable',
          };
        }
        return {
          daemon_connected: true,
          ok: true,
          data: {
            host_os: 'linux',
            host_arch: 'x86_64',
            default_full_engine: 'chromium',
            default_eco_engine: 'native_http_eco',
            entries: [
              {
                engine_id: 'native_http_eco',
                engine: null,
                engine_mode: 'eco',
                available: true,
                built_in: true,
                byob_agpl_external: false,
                license: 'Apache-2.0',
              },
              {
                engine_id: 'chromium',
                engine: 'chromium',
                engine_mode: 'full',
                available: true,
                built_in: false,
                byob_agpl_external: false,
                binary_path: '/usr/bin/chromium',
                discovery_source: 'standard_path',
                license: 'BSD-3-Clause',
                supports_zero_restart_takeover: true,
              },
              {
                engine_id: 'lightpanda',
                engine: 'lightpanda',
                engine_mode: 'eco',
                available: true,
                built_in: false,
                byob_agpl_external: true,
                binary_path: '/opt/byob/lightpanda',
                discovery_source: 'env_override',
                license: 'AGPL-3.0-only',
                supports_zero_restart_takeover: false,
              },
            ],
          },
          error_message: null,
        };
      }
      throw new Error(`Unexpected command: ${cmd}`);
    });

    const matrix = await client.getEngineMatrix();
    expect(matrix.host_os).toBe('linux');
    expect(matrix.host_arch).toBe('x86_64');
    expect(matrix.entries.length).toBe(3);
    const lp = matrix.entries.find((e) => e.engine_id === 'lightpanda');
    expect(lp?.byob_agpl_external).toBe(true);
    expect(lp?.discovery_source).toBe('env_override');
    expect(lp?.binary_path).toBe('/opt/byob/lightpanda');
    expect(calls.some((c) => c.cmd === 'get_engine_matrix')).toBe(true);

    returnOffline = true;
    const fallback = await client.getEngineMatrix();
    expect(fallback.entries.length).toBe(6);
  });

  test('live-http calls GET /v1/engines and falls back cleanly on HTTP error', async () => {
    let failNext = false;
    const { client, requests } = await connectClientToMockHttp((url, method) => {
      if (url.endsWith('/v1/engines') && method === 'GET') {
        if (failNext) {
          return makeJsonResponse({ ok: false, data: null, error: { message: 'boom' } }, 500);
        }
        return makeJsonResponse({
          ok: true,
          data: {
            host_os: 'linux',
            host_arch: 'aarch64',
            default_full_engine: 'camoufox',
            default_eco_engine: 'moli',
            entries: [
              {
                engine_id: 'moli',
                engine: 'moli',
                engine_mode: 'eco',
                available: true,
                built_in: false,
                binary_path: '/usr/local/bin/moli',
                discovery_source: 'path_lookup',
                license: 'MIT/Apache-2.0',
              },
              {
                engine_id: 'lightpanda',
                engine: 'lightpanda',
                engine_mode: 'eco',
                available: false,
                built_in: false,
                license: 'AGPL-3.0-only',
              },
              {
                engine_id: 'camoufox',
                engine: 'camoufox',
                engine_mode: 'full',
                available: true,
                built_in: false,
                binary_path: '/usr/local/bin/camoufox',
                discovery_source: 'config_override',
                license: 'MPL-2.0',
                supports_zero_restart_takeover: true,
              },
            ],
          },
          error: null,
        });
      }
      return makeJsonResponse({ ok: false, data: null, error: { message: 'Not found' } }, 404);
    });

    const matrix = await client.getEngineMatrix();
    expect(matrix.default_full_engine).toBe('camoufox');
    expect(matrix.default_eco_engine).toBe('moli');
    expect(matrix.entries.find((e) => e.engine_id === 'lightpanda')?.byob_agpl_external).toBe(true);
    expect(requests.some((r) => r.url.endsWith('/v1/engines') && r.method === 'GET')).toBe(true);

    failNext = true;
    const fallback = await client.getEngineMatrix();
    expect(fallback.entries.length).toBe(6);
  });
});

describe('DaemonControlClient — Wave D getEnclaveIsolation', () => {
  test('demo mode builds honest L1/L2/L3 preflight reports with Linux nftables ruleset and macOS NEFilterDataProvider advisory', async () => {
    const client = createDaemonClient();

    // L1 direct enclave
    const l1 = await client.getEnclaveIsolation('default');
    expect(l1.enclave).toBe('default');
    expect(l1.isolation_level).toBe('l1');
    expect(l1.routing_mode).toBe('direct');
    expect(l1.preflight_passed).toBe(true);
    expect(l1.capabilities.kernel_enforcement_ready).toBe(false);

    // L2 strict proxied enclave
    const l2 = await client.getEnclaveIsolation('work');
    expect(l2.enclave).toBe('work');
    expect(l2.isolation_level).toBe('l2');
    expect(l2.routing_mode).toBe('proxy');
    expect(l2.strict_isolation).toBe(true);
    expect(l2.preflight_passed).toBe(true);
    expect(l2.plan.linux_nftables_table).toBe('sahasra_work');
    expect(l2.plan.linux_nftables_ruleset).toContain('policy drop');
    expect(l2.plan.linux_nftables_ruleset).toContain('udp dport 53 drop');
    expect(l2.plan.linux_nftables_ruleset).toContain('oifname "lo"');
    expect(l2.plan.linux_unshare_args).toContain('--net');
    expect(l2.plan.macos_advisory.network_extension_class).toBe('NEFilterDataProvider');
    expect(l2.plan.macos_advisory.requires_apple_entitlement).toBe(true);
    expect(l2.plan.macos_advisory.pf_anchor_name).toBe('com.sahasra.enclave.work');
    expect(l2.plan.macos_advisory.pf_anchor_rules).toContain('block drop out all');
    expect(l2.plan.macos_advisory.leak_check_assertions.map((a) => a.id)).toEqual([
      'dns_leak',
      'webrtc_non_proxied_udp',
      'ipv6_fallback',
      'direct_egress_bypass',
    ]);

    // L3 candidate enclave on macOS emits honest warn preflight item (never claims fake native kernel blocking)
    const l3 = await client.getEnclaveIsolation('banking-l3');
    expect(l3.isolation_level).toBe('l3');
    expect(l3.strict_isolation).toBe(true);
    const hostCheck = l3.preflight_items.find((item) => item.id === 'host_isolation_level');
    expect(hostCheck?.status).toBe('warn');
    expect(hostCheck?.message).toContain('NEFilterDataProvider');
    expect(hostCheck?.remediation).toContain('l3_container');
  });

  test('live-tauri invokes get_enclave_isolation and falls back cleanly when offline', async () => {
    let returnOffline = false;
    const { client, calls } = await connectClientToMockTauri(async (cmd, args) => {
      if (cmd === 'get_enclave_isolation') {
        if (returnOffline) {
          return {
            daemon_connected: false,
            ok: false,
            data: null,
            error_message: 'UDS socket offline',
          };
        }
        return {
          daemon_connected: true,
          ok: true,
          data: {
            enclave: String(args?.enclave ?? 'work'),
            os: 'linux',
            arch: 'x86_64',
            isolation_level: 'l3_linux',
            routing_mode: 'proxy',
            strict_isolation: true,
            preflight_passed: true,
            capabilities: {
              os: 'linux',
              arch: 'x86_64',
              backend: 'linux_net_ns_nftables',
              kernel_enforcement_ready: true,
              requires_privileged_helper: false,
              unprivileged_userns_available: true,
              nft_binary_available: true,
              unshare_binary_available: true,
              container_runtime_available: 'podman',
              advisory_notes: ['Unprivileged user+net namespace ready.'],
            },
            preflight_items: [
              { id: 'host_isolation_level', status: 'pass', message: 'L3 Linux ready', remediation: null },
            ],
            plan: {
              enclave_name: 'work',
              isolation_level: 'l3',
              routing_mode: 'proxy',
              strict_isolation: true,
              backend: 'linux_net_ns_nftables',
              loopback_proxy_addr: '127.0.0.1:49102',
              linux_nftables_table: 'sahasra_work',
              linux_nftables_ruleset: 'table inet sahasra_work { chain output { policy drop; } }',
              linux_unshare_args: ['--user', '--net'],
            },
          },
          error_message: null,
        };
      }
      throw new Error(`Unexpected command: ${cmd}`);
    });

    const report = await client.getEnclaveIsolation('work');
    expect(report.os).toBe('linux');
    expect(report.isolation_level).toBe('l3_linux');
    expect(report.capabilities.backend).toBe('linux_net_ns_nftables');
    expect(report.capabilities.kernel_enforcement_ready).toBe(true);
    expect(report.plan.linux_nftables_ruleset).toContain('sahasra_work');
    expect(calls.find((c) => c.cmd === 'get_enclave_isolation')?.args).toEqual({ enclave: 'work' });

    returnOffline = true;
    const fallback = await client.getEnclaveIsolation('work');
    expect(fallback.os).toBe('macos');
    expect(fallback.plan.macos_advisory.network_extension_class).toBe('NEFilterDataProvider');
  });

  test('live-http calls GET /v1/enclaves/{enclave}/isolation and falls back on error', async () => {
    let failNext = false;
    const { client, requests } = await connectClientToMockHttp((url, method) => {
      if (url.endsWith('/v1/enclaves/staging/isolation') && method === 'GET') {
        if (failNext) {
          throw new Error('network error');
        }
        return makeJsonResponse({
          ok: true,
          data: {
            enclave: 'staging',
            os: 'macos',
            arch: 'aarch64',
            isolation_level: 'l2',
            routing_mode: 'proxy',
            strict_isolation: true,
            preflight_passed: true,
            capabilities: {
              os: 'macos',
              arch: 'aarch64',
              backend: 'mac_os_network_extension',
              kernel_enforcement_ready: false,
              requires_privileged_helper: true,
              nft_binary_available: false,
              unshare_binary_available: false,
              container_runtime_available: 'docker',
              advisory_notes: ['Advisory only on stock macOS'],
            },
            preflight_items: [
              { id: 'fail_closed_enforcement', status: 'pass', message: 'Verified', remediation: null },
            ],
            plan: {
              enclave_name: 'staging',
              loopback_proxy_addr: '127.0.0.1:49103',
              linux_nftables_table: 'sahasra_staging',
              linux_nftables_ruleset: 'table inet sahasra_staging { chain output { policy drop; } }',
              macos_advisory: {
                network_extension_class: 'NEFilterDataProvider',
                requires_apple_entitlement: true,
                pf_anchor_name: 'com.sahasra.enclave.staging',
                pf_anchor_rules: 'block drop out all',
                leak_check_assertions: [
                  {
                    id: 'dns_leak',
                    description: 'Block direct DNS',
                    expected_outcome: 'Dropped',
                    verification_command: 'dig @1.1.1.1 example.com',
                    requires_kernel_boundary: true,
                  },
                ],
              },
            },
          },
          error: null,
        });
      }
      return makeJsonResponse({ ok: false, data: null, error: { message: 'Not found' } }, 404);
    });

    const report = await client.getEnclaveIsolation('staging');
    expect(report.enclave).toBe('staging');
    expect(report.capabilities.container_runtime_available).toBe('docker');
    expect(report.plan.macos_advisory.leak_check_assertions.length).toBe(1);
    expect(requests.some((r) => r.url.endsWith('/v1/enclaves/staging/isolation'))).toBe(true);

    failNext = true;
    const fallback = await client.getEnclaveIsolation('staging');
    expect(fallback.enclave).toBe('staging');
    expect(fallback.plan.macos_advisory.leak_check_assertions.length).toBe(4);
  });
});

describe('DaemonControlClient — Wave D exportAuditChain', () => {
  test('demo mode exports verifiable SHA-256 JSONL & CSV hash chains with secret redaction', async () => {
    const client = createDaemonClient();
    const events: DaemonEventDto[] = [];
    client.subscribeEvents((ev) => events.push(ev));

    // JSONL export over all demo audit records
    const jsonlRes = await client.exportAuditChain({ format: 'jsonl' });
    expect(jsonlRes.format).toBe('jsonl');
    expect(jsonlRes.enclave).toBeNull();
    expect(jsonlRes.entry_count).toBe(INITIAL_DEMO_AUDIT_RECORDS.length);
    expect(jsonlRes.chain_valid).toBe(true);
    expect(jsonlRes.failures).toEqual([]);
    expect(jsonlRes.genesis_prev_hash).toBe('0'.repeat(64));
    expect(jsonlRes.head_hash).toMatch(/^[0-9a-f]{64}$/);

    const lines = jsonlRes.content.trim().split('\n');
    expect(lines.length).toBe(INITIAL_DEMO_AUDIT_RECORDS.length);
    let expectedPrev = jsonlRes.genesis_prev_hash;
    let lastHash = '';
    for (let i = 0; i < lines.length; i += 1) {
      const parsed = JSON.parse(lines[i]!) as {
        sequence: number;
        prev_hash: string;
        entry_hash: string;
        record: AuditRecordDto;
      };
      expect(parsed.sequence).toBe(i);
      expect(parsed.prev_hash).toBe(expectedPrev);
      expect(parsed.entry_hash).toMatch(/^[0-9a-f]{64}$/);
      expectedPrev = parsed.entry_hash;
      lastHash = parsed.entry_hash;
    }
    expect(jsonlRes.head_hash).toBe(lastHash);
    // Secret token metadata must be redacted from exported audit chain
    expect(jsonlRes.content).not.toContain('tk_01JEV8A3');
    expect(jsonlRes.content).toContain('[REDACTED]');

    // CSV export filtered to enclave=work with limit=2
    const csvRes = await client.exportAuditChain({
      format: 'csv',
      enclave: 'work',
      limit: 2,
    });
    expect(csvRes.format).toBe('csv');
    expect(csvRes.enclave).toBe('work');
    expect(csvRes.entry_count).toBe(2);
    expect(csvRes.chain_valid).toBe(true);
    expect(csvRes.head_hash).toMatch(/^[0-9a-f]{64}$/);
    const csvLines = csvRes.content.trim().split(/\r?\n/);
    expect(csvLines[0]).toBe(
      'sequence,id,timestamp,enclave,hand_id,actor,action,outcome,metadata_json,prev_hash,entry_hash'
    );
    expect(csvLines.length).toBe(3);
    expect(csvLines[1]).toContain(',work,');
    expect(csvLines[2]).toContain(',work,');

    expect(events.length).toBe(2);
    expect(events[0]?.type).toBe('audit.exported');
    expect(events[0]?.category).toBe('audit');
    expect(events[0]?.level).toBe('info');
  });

  test('live-tauri invokes export_audit_chain, surfaces tamper failures, and falls back when offline', async () => {
    let returnOffline = false;
    const { client, calls } = await connectClientToMockTauri(async (cmd, args) => {
      if (cmd === 'export_audit_chain') {
        if (returnOffline) {
          return {
            daemon_connected: false,
            ok: false,
            data: null,
            error_message: 'UDS socket offline',
          };
        }
        return {
          daemon_connected: true,
          ok: true,
          data: {
            format: args?.format ?? 'jsonl',
            enclave: args?.enclave ?? null,
            entry_count: 1,
            chain_valid: false,
            genesis_prev_hash: '0'.repeat(64),
            head_hash: 'a'.repeat(64),
            failures: [
              {
                index: 0,
                sequence: 0,
                kind: 'entry_hash_mismatch',
                detail: 'Tampered entry detected',
              },
            ],
            content: '{"sequence":0}\n',
            exported_at: '2026-12-01T16:30:00Z',
          },
          error_message: null,
        };
      }
      throw new Error(`Unexpected command: ${cmd}`);
    });

    const events: DaemonEventDto[] = [];
    client.subscribeEvents((ev) => events.push(ev));

    const res = await client.exportAuditChain({ format: 'csv', enclave: 'work', limit: 25 });
    expect(res.format).toBe('csv');
    expect(res.enclave).toBe('work');
    expect(res.chain_valid).toBe(false);
    expect(res.head_hash).toBe('a'.repeat(64));
    expect(res.failures.length).toBe(1);
    expect(events[0]?.level).toBe('error');
    expect(calls.find((c) => c.cmd === 'export_audit_chain')?.args).toEqual({
      format: 'csv',
      enclave: 'work',
      limit: 25,
    });

    returnOffline = true;
    const fallback = await client.exportAuditChain({ format: 'jsonl' });
    expect(fallback.chain_valid).toBe(true);
    expect(fallback.entry_count).toBe(INITIAL_DEMO_AUDIT_RECORDS.length);
  });

  test('live-http calls GET /v1/audit/export with query params and falls back cleanly on error', async () => {
    let failNext = false;
    const { client, requests } = await connectClientToMockHttp((url, method) => {
      if (url.includes('/v1/audit/export') && method === 'GET') {
        if (failNext) {
          throw new Error('timeout');
        }
        return makeJsonResponse({
          ok: true,
          data: {
            format: 'jsonl',
            enclave: 'research',
            entry_count: 3,
            chain_valid: true,
            genesis_prev_hash: '0'.repeat(64),
            head_hash: 'b'.repeat(64),
            failures: [],
            content: '{"sequence":0}\n{"sequence":1}\n{"sequence":2}\n',
            exported_at: '2026-12-01T16:40:00Z',
          },
          error: null,
        });
      }
      return makeJsonResponse({ ok: false, data: null, error: { message: 'Not found' } }, 404);
    });

    const res = await client.exportAuditChain({ format: 'jsonl', enclave: 'research', limit: 10 });
    expect(res.chain_valid).toBe(true);
    expect(res.head_hash).toBe('b'.repeat(64));
    expect(res.entry_count).toBe(3);

    const exportReq = requests.find((r) => r.url.includes('/v1/audit/export'));
    expect(exportReq?.url).toContain('format=jsonl');
    expect(exportReq?.url).toContain('enclave=research');
    expect(exportReq?.url).toContain('limit=10');

    failNext = true;
    const fallback = await client.exportAuditChain({ format: 'csv', enclave: 'research' });
    expect(fallback.format).toBe('csv');
    expect(fallback.chain_valid).toBe(true);
  });
});

describe('DaemonControlClient — Wave D invokeApiHand', () => {
  test('demo mode executes REST HTTP and GraphQL requests and rejects invalid URL schemes', async () => {
    const client = createDaemonClient();
    const events: DaemonEventDto[] = [];
    client.subscribeEvents((ev) => events.push(ev));

    const restRes = await client.invokeApiHand({
      enclave: 'research',
      method: 'POST',
      url: 'https://api.example.com/v1/items',
      headers: { 'x-trace-id': 'tr-01' },
      body: { query: 'sahasra' },
    });
    expect(restRes.status_code).toBe(200);
    expect(restRes.enclave).toBe('research');
    expect(restRes.method).toBe('POST');
    expect((restRes.body_json as Record<string, unknown>)?.ok).toBe(true);
    expect((restRes.body_json as Record<string, unknown>)?.echo_body).toEqual({
      query: 'sahasra',
    });

    const gqlRes = await client.invokeApiHand({
      enclave: 'work',
      method: 'POST',
      url: 'https://api.example.com/graphql',
      graphql_query: 'query Releases($limit: Int!) { releases(limit: $limit) { tag } }',
      graphql_variables: { limit: 5 },
    });
    expect(gqlRes.status_code).toBe(200);
    const gqlData = (gqlRes.body_json as { data?: Record<string, unknown> })?.data;
    expect(gqlData?.status).toBe('ok');
    expect(gqlData?.variables).toEqual({ limit: 5 });

    const badUrlRes = await client.invokeApiHand({
      enclave: 'default',
      method: 'GET',
      url: 'ftp://not-allowed.local/file',
    });
    expect(badUrlRes.status_code).toBe(400);
    expect((badUrlRes.body_json as Record<string, unknown>)?.error).toBe('invalid_url');

    expect(events.length).toBe(3);
    expect(events[0]?.type).toBe('hand.api_invoked');
    expect(events[1]?.payload.graphql).toBe(true);
    expect(events[2]?.level).toBe('warn');
  });

  test('live-tauri invokes invoke_api_hand and falls back cleanly when offline', async () => {
    let returnOffline = false;
    const { client, calls } = await connectClientToMockTauri(async (cmd, args) => {
      if (cmd === 'invoke_api_hand') {
        if (returnOffline) {
          return {
            daemon_connected: false,
            ok: false,
            data: null,
            error_message: 'UDS socket offline',
          };
        }
        const payload = args?.payload as {
          enclave?: string;
          request?: Record<string, unknown>;
        };
        return {
          daemon_connected: true,
          ok: true,
          data: {
            hand_id: 'api_uds_1',
            enclave: payload.enclave,
            method: payload.request?.method,
            url: payload.request?.url,
            status_code: 201,
            headers: { 'content-type': 'application/json' },
            body_text: '{"created":true}',
            body_json: { created: true },
            truncated: false,
            latency_ms: 9,
          },
          error_message: null,
        };
      }
      throw new Error(`Unexpected command: ${cmd}`);
    });

    const res = await client.invokeApiHand({
      enclave: 'staging',
      method: 'POST',
      url: 'https://staging.example.com/graphql',
      graphql_query: '{ health }',
    });
    expect(res.hand_id).toBe('api_uds_1');
    expect(res.status_code).toBe(201);
    expect(res.latency_ms).toBe(9);
    expect(calls.find((c) => c.cmd === 'invoke_api_hand')?.args).toEqual({
      payload: {
        enclave: 'staging',
        request: {
          method: 'POST',
          url: 'https://staging.example.com/graphql',
          graphql_query: '{ health }',
        },
      },
    });

    returnOffline = true;
    const fallback = await client.invokeApiHand({
      enclave: 'staging',
      method: 'GET',
      url: 'https://staging.example.com/health',
    });
    expect(fallback.status_code).toBe(200);
    expect(fallback.hand_id.startsWith('api_demo_')).toBe(true);
  });

  test('live-http calls POST /v1/hands/api/invoke for HTTP & GraphQL and falls back on error', async () => {
    let failNext = false;
    const { client, requests } = await connectClientToMockHttp((url, method, body) => {
      if (url.endsWith('/v1/hands/api/invoke') && method === 'POST') {
        if (failNext) {
          throw new Error('connection refused');
        }
        const nestedReq = body?.request as Record<string, unknown> | undefined;
        return makeJsonResponse({
          ok: true,
          data: {
            hand_id: 'api_http_1',
            enclave: body?.enclave ?? 'research',
            method: nestedReq?.method ?? 'POST',
            url: nestedReq?.url ?? '',
            status_code: 200,
            headers: { 'content-type': 'application/json' },
            body_text: '{"data":{"viewer":{"login":"sahasra-bot"}}}',
            body_json: { data: { viewer: { login: 'sahasra-bot' } } },
            truncated: false,
            latency_ms: 11,
          },
          error: null,
        });
      }
      return makeJsonResponse({ ok: false, data: null, error: { message: 'Not found' } }, 404);
    });

    const res = await client.invokeApiHand({
      enclave: 'research',
      method: 'POST',
      url: 'https://api.github.com/graphql',
      graphql_query: '{ viewer { login } }',
      graphql_variables: {},
    });
    expect(res.hand_id).toBe('api_http_1');
    expect(res.status_code).toBe(200);
    expect(res.latency_ms).toBe(11);

    const req = requests.find((r) => r.url.endsWith('/v1/hands/api/invoke'));
    expect(req?.method).toBe('POST');
    expect((req?.body?.request as Record<string, unknown> | undefined)?.graphql_query).toBe(
      '{ viewer { login } }'
    );

    failNext = true;
    const fallback = await client.invokeApiHand({
      enclave: 'research',
      method: 'GET',
      url: 'https://api.github.com/zen',
    });
    expect(fallback.status_code).toBe(200);
  });
});

describe('DaemonControlClient — Wave D invokeMcpHand', () => {
  test('demo mode allows allowlisted MCP tools and fails closed on disallowed tools', async () => {
    const client = createDaemonClient();
    const events: DaemonEventDto[] = [];
    client.subscribeEvents((ev) => events.push(ev));

    const allowedRes = await client.invokeMcpHand({
      enclave: 'research',
      server_command: 'npx',
      server_args: ['-y', '@modelcontextprotocol/server-filesystem'],
      tool_name: 'read_file',
      arguments: { path: 'README.md' },
      allowed_tools: ['read_file', 'list_directory'],
    });
    expect(allowedRes.is_error).toBe(false);
    expect(allowedRes.tool_name).toBe('read_file');
    expect(allowedRes.simulated).toBe(true);

    const blockedRes = await client.invokeMcpHand({
      enclave: 'research',
      server_command: 'npx',
      tool_name: 'delete_file',
      arguments: { path: '/etc/hosts' },
      allowed_tools: ['read_file', 'list_directory'],
    });
    expect(blockedRes.is_error).toBe(true);
    expect(blockedRes.tool_name).toBe('delete_file');
    expect(JSON.stringify(blockedRes.content)).toContain('PolicyDenied');
    expect(JSON.stringify(blockedRes.content)).toContain('delete_file');

    expect(events.length).toBe(2);
    expect(events[0]?.type).toBe('hand.mcp_invoked');
    expect(events[0]?.level).toBe('info');
    expect(events[1]?.level).toBe('warn');
  });

  test('live-http calls POST /v1/hands/mcp/call for allowed & denied tools and falls back on error', async () => {
    let failNext = false;
    const { client, requests } = await connectClientToMockHttp((url, method, body) => {
      if (url.endsWith('/v1/hands/mcp/call') && method === 'POST') {
        if (failNext) {
          throw new Error('503 unavailable');
        }
        const allowed = Array.isArray(body?.allowed_tools)
          ? (body.allowed_tools as string[])
          : [];
        const toolName = String(body?.tool_name ?? '');
        const denied = allowed.length > 0 && !allowed.includes(toolName);
        return makeJsonResponse({
          ok: true,
          data: {
            hand_id: 'mcp_http_1',
            enclave: body?.enclave ?? 'work',
            tool_name: toolName,
            is_error: denied,
            content: denied
              ? [{ type: 'text', text: `PolicyDenied: ${toolName}` }]
              : [{ type: 'text', text: '{"files":["Cargo.toml"]}' }],
            latency_ms: 18,
          },
          error: null,
        });
      }
      return makeJsonResponse({ ok: false, data: null, error: { message: 'Not found' } }, 404);
    });

    const okRes = await client.invokeMcpHand({
      enclave: 'work',
      server_command: 'uvx',
      tool_name: 'list_directory',
      allowed_tools: ['list_directory'],
    });
    expect(okRes.hand_id).toBe('mcp_http_1');
    expect(okRes.is_error).toBe(false);
    expect(okRes.simulated).toBeUndefined();

    const deniedRes = await client.invokeMcpHand({
      enclave: 'work',
      server_command: 'uvx',
      tool_name: 'shell_exec',
      allowed_tools: ['list_directory'],
    });
    expect(deniedRes.is_error).toBe(true);
    expect(JSON.stringify(deniedRes.content)).toContain('PolicyDenied');

    expect(requests.filter((r) => r.url.endsWith('/v1/hands/mcp/call')).length).toBe(2);

    failNext = true;
    const fallbackBlocked = await client.invokeMcpHand({
      enclave: 'work',
      server_command: 'uvx',
      tool_name: 'shell_exec',
      allowed_tools: ['list_directory'],
    });
    expect(fallbackBlocked.is_error).toBe(true);
    expect(fallbackBlocked.simulated).toBe(true);
  });

  test('live-tauri invokes invoke_mcp_hand and falls back cleanly when offline', async () => {
    let returnOffline = false;
    const { client, calls } = await connectClientToMockTauri(async (cmd, args) => {
      if (cmd === 'invoke_mcp_hand') {
        if (returnOffline) {
          return {
            daemon_connected: false,
            ok: false,
            data: null,
            error_message: 'UDS socket offline',
          };
        }
        const payload = args?.payload as Record<string, unknown>;
        return {
          daemon_connected: true,
          ok: true,
          data: {
            hand_id: 'mcp_uds_1',
            tool_name: String(payload?.tool_name ?? ''),
            is_error: false,
            content: [{ type: 'text', text: '{"ok":true}' }],
            latency_ms: 12,
          },
          error_message: null,
        };
      }
      throw new Error(`Unexpected Tauri IPC command: ${cmd}`);
    });

    const allowed = await client.invokeMcpHand({
      enclave: 'research',
      server_command: 'npx',
      tool_name: 'list_directory',
      allowed_tools: ['list_directory'],
    });
    expect(allowed.hand_id).toBe('mcp_uds_1');
    expect(allowed.is_error).toBe(false);
    expect(allowed.simulated).toBeUndefined();
    expect(calls.some((c) => c.cmd === 'invoke_mcp_hand')).toBe(true);

    returnOffline = true;
    const denied = await client.invokeMcpHand({
      enclave: 'research',
      server_command: 'npx',
      tool_name: 'drop_table',
      allowed_tools: ['list_directory'],
    });
    expect(denied.is_error).toBe(true);
    expect(denied.simulated).toBe(true);
    expect(JSON.stringify(denied.content)).toContain('PolicyDenied');
  });
});

describe('DaemonControlClient — Wave D invokeDesktopAction', () => {
  test('demo mode lists windows, enforces supervised mutation guard when unapproved, and executes approved mutations', async () => {
    const client = createDaemonClient();
    const events: DaemonEventDto[] = [];
    client.subscribeEvents((ev) => events.push(ev));

    const listed = await client.invokeDesktopAction({
      enclave: 'work',
      action: { kind: 'list_windows' },
    });
    expect(listed.ok).toBe(true);
    expect(listed.action_kind).toBe('list_windows');
    expect(listed.windows.length).toBe(4);
    expect(listed.windows[0]?.focused).toBe(true);

    // Mutating click WITHOUT approved: true MUST fail closed
    const blockedClick = await client.invokeDesktopAction({
      enclave: 'work',
      action: { kind: 'click', x: 320, y: 240, button: 'left' },
    });
    expect(blockedClick.ok).toBe(false);
    expect(blockedClick.action_kind).toBe('click');
    expect(blockedClick.summary).toContain('requires explicit operator approval');
    expect((blockedClick.data as Record<string, unknown>)?.policy_decision).toBe(
      'require_approval'
    );

    // Mutating focus_window WITH approved: true succeeds and updates focus state
    const approvedFocus = await client.invokeDesktopAction({
      enclave: 'work',
      action: { kind: 'focus_window', app_name: 'Visual Studio Code' },
      approved: true,
    });
    expect(approvedFocus.ok).toBe(true);
    expect(approvedFocus.windows.find((w) => w.app_name === 'Visual Studio Code')?.focused).toBe(
      true
    );

    expect(events[0]?.type).toBe('hand.desktop_action');
    expect(events[0]?.level).toBe('info');
    expect(events[1]?.level).toBe('warn');
    expect(events[2]?.level).toBe('info');
  });

  test('live-tauri invokes invoke_desktop_action for list_windows & supervised guard and falls back when offline', async () => {
    let returnOffline = false;
    const { client, calls } = await connectClientToMockTauri(async (cmd, args) => {
      if (cmd === 'invoke_desktop_action') {
        if (returnOffline) {
          return {
            daemon_connected: false,
            ok: false,
            data: null,
            error_message: 'UDS socket offline',
          };
        }
        const payload = args?.payload as {
          action?: { kind?: string };
          approved?: boolean;
        };
        const kind = payload?.action?.kind ?? 'list_windows';
        if (kind === 'list_windows') {
          return {
            daemon_connected: true,
            ok: true,
            data: {
              hand_id: 'desktop_uds_1',
              action_kind: 'list_windows',
              ok: true,
              summary: 'Listed 1 live window',
              windows: [
                {
                  window_id: 'Term:0',
                  app_name: 'Terminal',
                  title: 'sahasrad',
                  bounds: { x: 0, y: 0, width: 800, height: 600 },
                  focused: true,
                },
              ],
              data: { count: 1 },
              latency_ms: 5,
            },
            error_message: null,
          };
        }
        return {
          daemon_connected: true,
          ok: true,
          data: {
            hand_id: 'desktop_uds_2',
            action_kind: kind,
            ok: Boolean(payload?.approved),
            summary: payload?.approved ? 'Approved mutation executed' : 'Blocked: approval required',
            windows: [],
            data: { approved: Boolean(payload?.approved) },
            latency_ms: 4,
          },
          error_message: null,
        };
      }
      throw new Error(`Unexpected command: ${cmd}`);
    });

    const listed = await client.invokeDesktopAction({
      enclave: 'work',
      action: { kind: 'list_windows' },
    });
    expect(listed.hand_id).toBe('desktop_uds_1');
    expect(listed.windows.length).toBe(1);
    expect(listed.windows[0]?.app_name).toBe('Terminal');

    const guarded = await client.invokeDesktopAction({
      enclave: 'work',
      action: { kind: 'type_text', text: 'hello' },
      approved: false,
    });
    expect(guarded.ok).toBe(false);
    expect(calls.filter((c) => c.cmd === 'invoke_desktop_action').length).toBe(2);

    returnOffline = true;
    const fallback = await client.invokeDesktopAction({
      enclave: 'work',
      action: { kind: 'click', x: 10, y: 10, button: 'left' },
    });
    expect(fallback.ok).toBe(false);
  });

  test('live-http calls POST /v1/hands/desktop/action and falls back cleanly on error', async () => {
    let failNext = false;
    const { client, requests } = await connectClientToMockHttp((url, method, body) => {
      if (url.endsWith('/v1/hands/desktop/action') && method === 'POST') {
        if (failNext) {
          throw new Error('ECONNREFUSED');
        }
        const action = body?.action as { kind?: string } | undefined;
        return makeJsonResponse({
          ok: true,
          data: {
            hand_id: 'desktop_http_1',
            action_kind: action?.kind ?? 'list_windows',
            ok: true,
            summary: 'HTTP desktop action succeeded',
            windows: [
              {
                window_id: 'Code:1',
                app_name: 'Code',
                title: 'App.tsx',
                bounds: { x: 10, y: 20, width: 1200, height: 800 },
                focused: true,
              },
            ],
            data: { count: 1 },
            latency_ms: 7,
          },
          error: null,
        });
      }
      return makeJsonResponse({ ok: false, data: null, error: { message: 'Not found' } }, 404);
    });

    const res = await client.invokeDesktopAction({
      enclave: 'staging',
      action: { kind: 'list_windows' },
    });
    expect(res.hand_id).toBe('desktop_http_1');
    expect(res.windows[0]?.app_name).toBe('Code');
    expect(requests.some((r) => r.url.endsWith('/v1/hands/desktop/action'))).toBe(true);

    failNext = true;
    const fallback = await client.invokeDesktopAction({
      enclave: 'staging',
      action: { kind: 'press_key', key: 'Enter', modifiers: ['Meta'] },
    });
    expect(fallback.ok).toBe(false);
  });
});

describe('DaemonControlClient — Wave D verifyLicenseKey & activateLicenseKey', () => {
  const sampleTeamKey = EDITION_CATALOG.find((t) => t.id === 'team')?.sample_key!;

  test('demo mode verifies & activates valid SHSR and SAHASRA-LIC-V1 keys, rejects invalid keys, and syncs RBAC state', async () => {
    const client = createDaemonClient();
    const events: DaemonEventDto[] = [];
    client.subscribeEvents((ev) => events.push(ev));

    // Invalid key rejected
    const badVerify = await client.verifyLicenseKey('INVALID-KEY-123');
    expect(badVerify.valid).toBe(false);
    expect(badVerify.activated).toBe(false);
    expect(badVerify.edition).toBe('community');

    const badActivate = await client.activateLicenseKey('');
    expect(badActivate.valid).toBe(false);
    expect(badActivate.activated).toBe(false);

    // Valid SHSR Team sample key verifies (not activated) then activates + enables Team RBAC
    const verified = await client.verifyLicenseKey(sampleTeamKey);
    expect(verified.valid).toBe(true);
    expect(verified.activated).toBe(false);
    expect(verified.edition).toBe('team');
    expect(verified.seats).toBe(10);
    expect(verified.offline_verified).toBe(true);

    const activated = await client.activateLicenseKey(sampleTeamKey);
    expect(activated.valid).toBe(true);
    expect(activated.activated).toBe(true);
    expect(activated.edition).toBe('team');
    expect(activated.enabled_features).toContain('rbac_isolation');

    const rbacAfter = await client.getRbacStatus();
    expect(rbacAfter.enabled).toBe(true);
    expect(rbacAfter.edition).toBe('team');
    expect(rbacAfter.fallback_local_community).toBe(false);

    // Valid compact SAHASRA-LIC-V1 JSON payload token
    const payloadJson = JSON.stringify({
      edition: 'cloud_hybrid',
      license_id: 'LIC-CLOUD-TEST-01',
      holder: 'Acme Automation',
      seats: 25,
      expires_at: '2029-01-01T00:00:00Z',
    });
    const payloadB64 = btoa(payloadJson)
      .replace(/\+/g, '-')
      .replace(/\//g, '_')
      .replace(/=+$/g, '');
    const v1Token = `SAHASRA-LIC-V1.key2026.${payloadB64}.ed25519sigmock0123456789`;
    const v1Verify = await client.verifyLicenseKey(v1Token);
    expect(v1Verify.valid).toBe(true);
    expect(v1Verify.edition).toBe('cloud_hybrid');
    expect(v1Verify.license_id).toBe('LIC-CLOUD-TEST-01');
    expect(v1Verify.holder).toBe('Acme Automation');
    expect(v1Verify.seats).toBe(25);

    expect(events.length).toBe(2);
    expect(events[0]?.type).toBe('license.activated');
    expect(events[0]?.level).toBe('warn');
    expect(events[1]?.type).toBe('license.activated');
    expect(events[1]?.level).toBe('info');
  });

  test('live-tauri invokes verify_license_key & activate_license_key and surfaces daemon errors without demo fallback', async () => {
    let mode: 'normal' | 'reject_string' | 'offline' = 'normal';
    const { client, calls } = await connectClientToMockTauri(async (cmd, args) => {
      if (cmd === 'verify_license_key' || cmd === 'activate_license_key') {
        if (mode === 'offline') {
          return {
            daemon_connected: false,
            ok: false,
            data: null,
            error_message: 'UDS socket offline',
          };
        }
        if (mode === 'reject_string') {
          throw 'HTTP 401 Unauthorized: INVALID_LICENSE: invalid Ed25519 signature';
        }
        const key = String(args?.licenseKey ?? '');
        if (key === 'BAD-KEY') {
          return {
            daemon_connected: true,
            ok: false,
            data: null,
            error_message: 'Ed25519 signature verification failed',
          };
        }
        return {
          daemon_connected: true,
          ok: true,
          data: {
            valid: true,
            activated: cmd === 'activate_license_key',
            edition: 'pro',
            license_id: 'LIC-PRO-LIVE-1',
            holder: 'Live UDS User',
            seats: 1,
            offline_verified: true,
            message: 'Verified via daemon Ed25519',
          },
          error_message: null,
        };
      }
      throw new Error(`Unexpected command: ${cmd}`);
    });

    const verified = await client.verifyLicenseKey(sampleTeamKey);
    expect(verified.valid).toBe(true);
    expect(verified.activated).toBe(false);
    expect(verified.license_id).toBe('LIC-PRO-LIVE-1');

    const activated = await client.activateLicenseKey(sampleTeamKey);
    expect(activated.valid).toBe(true);
    expect(activated.activated).toBe(true);
    expect(activated.edition).toBe('pro');

    const rejected = await client.verifyLicenseKey('BAD-KEY');
    expect(rejected.valid).toBe(false);
    expect(rejected.activated).toBe(false);
    expect(rejected.offline_verified).toBe(true);
    expect(rejected.message).toContain('Ed25519 signature verification failed');

    expect(calls.find((c) => c.cmd === 'verify_license_key')?.args).toEqual({
      licenseKey: sampleTeamKey,
    });
    expect(calls.find((c) => c.cmd === 'activate_license_key')?.args).toEqual({
      licenseKey: sampleTeamKey,
    });

    // Tauri v2 rejects invoke() with a plain JS string when Rust returns Err(String)
    mode = 'reject_string';
    const stringRejectVerify = await client.verifyLicenseKey(sampleTeamKey);
    expect(stringRejectVerify.valid).toBe(false);
    expect(stringRejectVerify.activated).toBe(false);
    expect(stringRejectVerify.edition).toBe('community');
    expect(stringRejectVerify.offline_verified).toBe(true);
    expect(stringRejectVerify.message).toBe(
      'HTTP 401 Unauthorized: INVALID_LICENSE: invalid Ed25519 signature'
    );

    const stringRejectActivate = await client.activateLicenseKey(sampleTeamKey);
    expect(stringRejectActivate.valid).toBe(false);
    expect(stringRejectActivate.activated).toBe(false);
    expect(stringRejectActivate.edition).toBe('community');
    expect(stringRejectActivate.offline_verified).toBe(true);
    expect(stringRejectActivate.message).toBe(
      'HTTP 401 Unauthorized: INVALID_LICENSE: invalid Ed25519 signature'
    );

    // Offline bridge error in live-tauri never silently downgrades to demo simulation
    mode = 'offline';
    const offlineVerify = await client.verifyLicenseKey(sampleTeamKey);
    expect(offlineVerify.valid).toBe(false);
    expect(offlineVerify.activated).toBe(false);
    expect(offlineVerify.offline_verified).toBe(false);
    expect(offlineVerify.message).toContain('UDS socket offline');

    const offlineActivate = await client.activateLicenseKey(sampleTeamKey);
    expect(offlineActivate.valid).toBe(false);
    expect(offlineActivate.activated).toBe(false);
    expect(offlineActivate.offline_verified).toBe(false);
    expect(offlineActivate.message).toContain('UDS socket offline');
  });

  test('live-http calls POST /v1/license/{verify,activate} and surfaces real rejections without demo fallback', async () => {
    let httpMode: 'normal' | 'canonical_status' | 'http_401' | 'http_400' | 'network_err' = 'normal';
    const { client, requests } = await connectClientToMockHttp((url, method, body) => {
      if (
        (url.endsWith('/v1/license/verify') || url.endsWith('/v1/license/activate')) &&
        method === 'POST'
      ) {
        if (httpMode === 'network_err') {
          throw new Error('ECONNREFUSED');
        }
        if (httpMode === 'http_401') {
          return makeJsonResponse(
            {
              ok: false,
              data: null,
              error: {
                code: 'INVALID_LICENSE',
                message: 'ed25519 signature verification failed for key_id prod-2026',
                retryable: false,
              },
            },
            401
          );
        }
        if (httpMode === 'http_400') {
          return makeJsonResponse(
            {
              ok: false,
              data: null,
              error: {
                code: 'INVALID_LICENSE',
                message: 'malformed license token format',
                retryable: false,
              },
            },
            400
          );
        }
        if (httpMode === 'canonical_status' && url.endsWith('/activate')) {
          // Canonical Rust LicenseStatusResponse has no `activated` or `message` fields
          return makeJsonResponse({
            ok: true,
            data: {
              valid: true,
              edition: 'team',
              license_id: 'LIC-CANON-TEAM',
              holder: 'Canonical Org',
              seats: 15,
              expires_at: '2028-01-01T00:00:00Z',
              license_path: '/tmp/license.key',
              enabled_features: ['rbac_isolation'],
            },
            error: null,
          });
        }
        const key = String(body?.license_key ?? '');
        const valid = key.startsWith('SHSR-');
        return makeJsonResponse({
          ok: true,
          data: {
            valid,
            activated: valid && url.endsWith('/activate'),
            edition: valid ? 'team' : 'community',
            license_id: valid ? 'LIC-HTTP-TEAM' : null,
            holder: valid ? 'HTTP Team Org' : null,
            seats: valid ? 15 : 1,
            offline_verified: true,
            message: valid ? 'OK' : 'Invalid signature',
          },
          error: null,
        });
      }
      return makeJsonResponse({ ok: false, data: null, error: { message: 'Not found' } }, 404);
    });

    const verified = await client.verifyLicenseKey(sampleTeamKey);
    expect(verified.valid).toBe(true);
    expect(verified.activated).toBe(false);
    expect(verified.seats).toBe(15);

    httpMode = 'canonical_status';
    const canonicalActivated = await client.activateLicenseKey(sampleTeamKey);
    expect(canonicalActivated.valid).toBe(true);
    expect(canonicalActivated.activated).toBe(true);
    expect(canonicalActivated.edition).toBe('team');
    expect(canonicalActivated.seats).toBe(15);
    expect(canonicalActivated.expires_at).toBe('2028-01-01T00:00:00Z');
    expect(canonicalActivated.license_path).toBe('/tmp/license.key');

    httpMode = 'normal';
    const invalid = await client.verifyLicenseKey('garbage');
    expect(invalid.valid).toBe(false);
    expect(invalid.message).toBe('Invalid signature');

    // HTTP 400 on /v1/license/verify surfaces real daemon rejection
    httpMode = 'http_400';
    const badVerify = await client.verifyLicenseKey(sampleTeamKey);
    expect(badVerify.valid).toBe(false);
    expect(badVerify.activated).toBe(false);
    expect(badVerify.offline_verified).toBe(true);
    expect(badVerify.message).toBe('malformed license token format');

    // Network error in live-http never falls back to demo even for demo-valid sampleTeamKey
    httpMode = 'network_err';
    const netVerify = await client.verifyLicenseKey(sampleTeamKey);
    expect(netVerify.valid).toBe(false);
    expect(netVerify.activated).toBe(false);
    expect(netVerify.edition).toBe('community');
    expect(netVerify.offline_verified).toBe(false);
    expect(netVerify.message).toContain('ECONNREFUSED');

    const netActivate = await client.activateLicenseKey(sampleTeamKey);
    expect(netActivate.valid).toBe(false);
    expect(netActivate.activated).toBe(false);
    expect(netActivate.offline_verified).toBe(false);
    expect(netActivate.message).toContain('ECONNREFUSED');

    expect(requests.some((r) => r.url.endsWith('/v1/license/verify'))).toBe(true);
    expect(requests.some((r) => r.url.endsWith('/v1/license/activate'))).toBe(true);
  });

  test('live-http HTTP 401 InvalidLicense on activate does not fall back to demo or mutate RBAC', async () => {
    const { client } = await connectClientToMockHttp((url, method) => {
      if (url.endsWith('/v1/license/activate') && method === 'POST') {
        return makeJsonResponse(
          {
            ok: false,
            data: null,
            error: {
              code: 'INVALID_LICENSE',
              message: 'ed25519 signature verification failed for key_id prod-2026',
              retryable: false,
            },
          },
          401
        );
      }
      return makeJsonResponse({ ok: false, data: null, error: { message: 'Not found' } }, 404);
    });

    const events: DaemonEventDto[] = [];
    client.subscribeEvents((ev) => events.push(ev));

    // Even with a demo-valid sampleTeamKey, live-http must surface the 401 rejection
    const rejected = await client.activateLicenseKey(sampleTeamKey);
    expect(rejected.valid).toBe(false);
    expect(rejected.activated).toBe(false);
    expect(rejected.edition).toBe('community');
    expect(rejected.offline_verified).toBe(true);
    expect(rejected.message).toContain('ed25519 signature verification failed for key_id prod-2026');

    expect(events.length).toBe(1);
    expect(events[0]?.type).toBe('license.activated');
    expect(events[0]?.level).toBe('warn');
    expect(events[0]?.payload.valid).toBe(false);
    expect(events[0]?.payload.activated).toBe(false);

    await client.fetchSnapshot(false);
    const rbac = await client.getRbacStatus();
    expect(rbac.edition).toBe('community');
    expect(rbac.enabled).toBe(false);
  });
});

describe('DaemonControlClient — Wave D getRbacStatus', () => {
  test('demo mode returns community fallback RBAC status with roles, permissions, and metadata-only tokens', async () => {
    const client = createDaemonClient();
    const status = await client.getRbacStatus();

    expect(status.enabled).toBe(false);
    expect(status.edition).toBe('community');
    expect(status.fallback_local_community).toBe(true);
    expect(status.active_principal).toBe('local-user');
    expect(status.active_role).toBe('owner');
    expect(status.roles).toEqual(['viewer', 'operator', 'admin', 'owner']);
    expect(status.permissions).toContain('manage_hands');
    expect(status.token_count).toBe(3);
    expect(status.active_token_count).toBe(2);
    expect(status.tokens.length).toBe(3);
  });

  test('live-tauri invokes get_rbac_status and falls back cleanly when offline', async () => {
    let returnOffline = false;
    const { client, calls } = await connectClientToMockTauri(async (cmd) => {
      if (cmd === 'get_rbac_status') {
        if (returnOffline) {
          return {
            daemon_connected: false,
            ok: false,
            data: null,
            error_message: 'UDS socket offline',
          };
        }
        return {
          daemon_connected: true,
          ok: true,
          data: {
            enabled: true,
            edition: 'team',
            fallback_local_community: false,
            active_principal: 'sec-lead@acme.io',
            active_role: 'admin',
            token_count: 1,
            active_token_count: 1,
            roles: ['viewer', 'operator', 'admin', 'owner'],
            permissions: ['read_hands', 'export_audit', 'manage_tokens'],
            tokens: [
              {
                token_id: 'tok_live_1',
                principal: 'sec-lead@acme.io',
                role: 'admin',
                allowed_enclaves: ['work'],
                created_at: '2026-12-01T10:00:00Z',
                expires_at: null,
                revoked: false,
              },
            ],
          },
          error_message: null,
        };
      }
      throw new Error(`Unexpected command: ${cmd}`);
    });

    const status = await client.getRbacStatus();
    expect(status.enabled).toBe(true);
    expect(status.edition).toBe('team');
    expect(status.active_principal).toBe('sec-lead@acme.io');
    expect(status.active_role).toBe('admin');
    expect(status.tokens[0]?.token_id).toBe('tok_live_1');
    expect(calls.some((c) => c.cmd === 'get_rbac_status')).toBe(true);

    returnOffline = true;
    const fallback = await client.getRbacStatus();
    expect(fallback.fallback_local_community).toBe(true);
  });

  test('live-http calls GET /v1/rbac/status and falls back cleanly on error', async () => {
    let failNext = false;
    const { client, requests } = await connectClientToMockHttp((url, method) => {
      if (url.endsWith('/v1/rbac/status') && method === 'GET') {
        if (failNext) {
          throw new Error('500');
        }
        return makeJsonResponse({
          ok: true,
          data: {
            enabled: true,
            edition: 'cloud_hybrid',
            fallback_local_community: false,
            active_principal: 'fleet-admin@acme.io',
            active_role: 'owner',
            token_count: 2,
            active_token_count: 2,
            roles: ['viewer', 'operator', 'admin', 'owner'],
            permissions: ['manage_fleet', 'manage_tokens'],
            tokens: [],
          },
          error: null,
        });
      }
      return makeJsonResponse({ ok: false, data: null, error: { message: 'Not found' } }, 404);
    });

    const status = await client.getRbacStatus();
    expect(status.enabled).toBe(true);
    expect(status.edition).toBe('cloud_hybrid');
    expect(status.active_principal).toBe('fleet-admin@acme.io');
    expect(requests.some((r) => r.url.endsWith('/v1/rbac/status'))).toBe(true);

    failNext = true;
    const fallback = await client.getRbacStatus();
    expect(fallback.active_principal).toBe('local-user');
  });
});

describe('DaemonControlClient — Wave D getFleetSnapshot & registerFleetNode', () => {
  test('demo mode returns regional fleet snapshot, upserts registered nodes, and emits fleet.node_registered', async () => {
    const client = createDaemonClient();
    const events: DaemonEventDto[] = [];
    client.subscribeEvents((ev) => events.push(ev));

    const initial = await client.getFleetSnapshot();
    expect(initial.overflow_mode).toBe('cloud_on_pressure');
    expect(initial.total_nodes).toBe(3);
    expect(initial.healthy_nodes).toBe(2);
    expect(initial.nodes.map((n) => n.node_id)).toEqual([
      'cloud-ap-east-1',
      'cloud-eu-central-1',
      'cloud-us-west-1',
    ]);

    const afterAdd = await client.registerFleetNode({
      node_id: 'cloud-us-east-1',
      region: 'us-east-1',
      endpoint_url: 'https://east-1.fleet.sahasra.cloud',
      total_ram_mb: 16384,
      used_ram_mb: 2048,
      active_hands: 4,
      max_hands: 32,
      supported_engines: ['chromium', 'obscura'],
      health: 'healthy',
      labels: { tier: 'burst-east' },
    });

    expect(afterAdd.total_nodes).toBe(4);
    expect(afterAdd.healthy_nodes).toBe(3);
    expect(afterAdd.total_ram_mb).toBe(initial.total_ram_mb + 16384);
    expect(afterAdd.used_ram_mb).toBe(initial.used_ram_mb + 2048);
    expect(afterAdd.total_active_hands).toBe(initial.total_active_hands + 4);

    // Persisted in subsequent getFleetSnapshot and upserting same node_id updates without duplicating
    const fetched = await client.getFleetSnapshot();
    expect(fetched.total_nodes).toBe(4);
    expect(fetched.nodes.find((n) => n.node_id === 'cloud-us-east-1')?.region).toBe('us-east-1');

    const afterUpsert = await client.registerFleetNode({
      node_id: 'cloud-us-east-1',
      region: 'us-east-1',
      endpoint_url: 'https://east-1.fleet.sahasra.cloud',
      total_ram_mb: 32768,
      max_hands: 64,
      health: 'draining',
    });
    expect(afterUpsert.total_nodes).toBe(4);
    expect(afterUpsert.healthy_nodes).toBe(2);

    expect(events.length).toBe(2);
    expect(events[0]?.type).toBe('fleet.node_registered');
    expect(events[0]?.category).toBe('swarm');
    expect(events[0]?.payload.node_id).toBe('cloud-us-east-1');
  });

  test('live-tauri invokes get_fleet_snapshot & register_fleet_node and falls back when offline', async () => {
    let returnOffline = false;
    const { client, calls } = await connectClientToMockTauri(async (cmd, args) => {
      if (cmd === 'get_fleet_snapshot' || cmd === 'register_fleet_node') {
        if (returnOffline) {
          return {
            daemon_connected: false,
            ok: false,
            data: null,
            error_message: 'UDS socket offline',
          };
        }
        const payload = args?.payload as Record<string, unknown> | undefined;
        return {
          daemon_connected: true,
          ok: true,
          data: {
            overflow_mode: 'cloud_only',
            total_nodes: cmd === 'register_fleet_node' ? 2 : 1,
            healthy_nodes: cmd === 'register_fleet_node' ? 2 : 1,
            total_ram_mb: cmd === 'register_fleet_node' ? 24576 : 16384,
            used_ram_mb: 4096,
            total_active_hands: 6,
            nodes: [
              {
                node_id: String(payload?.node_id ?? 'uds-node-1'),
                region: String(payload?.region ?? 'eu-west-1'),
                endpoint_url: String(payload?.endpoint_url ?? 'https://uds-1.sahasra.cloud'),
                total_ram_mb: 16384,
                used_ram_mb: 4096,
                active_hands: 6,
                max_hands: 32,
                supported_engines: ['chromium', 'obscura'],
                health: 'healthy',
                labels: {},
                last_heartbeat_at: '2026-12-01T16:50:00Z',
              },
            ],
          },
          error_message: null,
        };
      }
      throw new Error(`Unexpected command: ${cmd}`);
    });

    const snap = await client.getFleetSnapshot();
    expect(snap.overflow_mode).toBe('cloud_only');
    expect(snap.total_nodes).toBe(1);

    const registered = await client.registerFleetNode({
      node_id: 'uds-node-2',
      region: 'ap-south-1',
      endpoint_url: 'https://uds-2.sahasra.cloud',
      total_ram_mb: 8192,
      max_hands: 16,
    });
    expect(registered.total_nodes).toBe(2);
    expect(registered.total_ram_mb).toBe(24576);
    expect(calls.find((c) => c.cmd === 'register_fleet_node')?.args).toEqual({
      payload: {
        node_id: 'uds-node-2',
        region: 'ap-south-1',
        endpoint_url: 'https://uds-2.sahasra.cloud',
        total_ram_mb: 8192,
        max_hands: 16,
      },
    });

    returnOffline = true;
    const fallback = await client.getFleetSnapshot();
    expect(fallback.total_nodes).toBe(3);
  });

  test('live-http calls GET /v1/fleet/nodes and POST /v1/fleet/nodes and falls back on error', async () => {
    let failNext = false;
    const { client, requests } = await connectClientToMockHttp((url, method, body) => {
      if (url.endsWith('/v1/fleet/nodes') && (method === 'GET' || method === 'POST')) {
        if (failNext) {
          throw new Error('gateway timeout');
        }
        return makeJsonResponse({
          ok: true,
          data: {
            overflow_mode: 'cloud_on_pressure',
            total_nodes: method === 'POST' ? 2 : 1,
            healthy_nodes: method === 'POST' ? 2 : 1,
            total_ram_mb: method === 'POST' ? 32768 : 16384,
            used_ram_mb: 2048,
            total_active_hands: 3,
            nodes: [
              {
                node_id: String(body?.node_id ?? 'http-node-1'),
                region: String(body?.region ?? 'us-west-2'),
                endpoint_url: String(body?.endpoint_url ?? 'https://http-1.sahasra.cloud'),
                total_ram_mb: 16384,
                used_ram_mb: 2048,
                active_hands: 3,
                max_hands: 24,
                supported_engines: ['chromium'],
                health: 'healthy',
                labels: { pool: 'http-test' },
                last_heartbeat_at: '2026-12-01T16:55:00Z',
              },
            ],
          },
          error: null,
        });
      }
      return makeJsonResponse({ ok: false, data: null, error: { message: 'Not found' } }, 404);
    });

    const snap = await client.getFleetSnapshot();
    expect(snap.total_nodes).toBe(1);
    expect(snap.nodes[0]?.node_id).toBe('http-node-1');

    const reg = await client.registerFleetNode({
      node_id: 'http-node-2',
      region: 'eu-north-1',
      endpoint_url: 'https://http-2.sahasra.cloud',
      total_ram_mb: 16384,
      max_hands: 24,
    });
    expect(reg.total_nodes).toBe(2);
    expect(reg.total_ram_mb).toBe(32768);

    const postReq = requests.find((r) => r.url.endsWith('/v1/fleet/nodes') && r.method === 'POST');
    expect(postReq?.body?.node_id).toBe('http-node-2');

    failNext = true;
    const fallback = await client.getFleetSnapshot();
    expect(fallback.total_nodes).toBe(3);
  });
});

describe('DaemonControlClient — Canonical Locked Wave D /v1 Wire Schema Alignment', () => {
  test('parses canonical EnclaveIsolationReport (host_capabilities, preflight, l3_plan, l3_linux), AuditExportResponse (count), LicenseVerifyResponse (error, null edition), RbacStatusResponse (mode, current_principal, current_roles), DagRunSummary (state, pending_gates), and POST /v1/fleet/nodes returning single CloudNodeSpec', async () => {
    const registeredNodes: Array<Record<string, unknown>> = [
      {
        node_id: 'cloud-init-1',
        region: 'us-west-2',
        endpoint_url: 'https://init-1.sahasra.cloud',
        total_ram_mb: 16384,
        used_ram_mb: 2048,
        active_hands: 2,
        max_hands: 32,
        supported_engines: ['chromium', 'obscura'],
        health: 'healthy',
        labels: {},
        last_heartbeat_at: '2026-12-02T14:00:00Z',
      },
    ];

    const { client } = await connectClientToMockHttp((url, method, body) => {
      if (url.endsWith('/v1/dags/runs/dag_canon_1/resume') && method === 'POST') {
        return makeJsonResponse({
          ok: true,
          data: {
            run_id: 'dag_canon_1',
            workflow_name: 'canonical-release-dag',
            state: 'paused_for_approval',
            pending_gates: ['gate_1'],
            failed_nodes: [],
            total_nodes: 2,
            completed_nodes: 1,
            nodes: [
              { node_id: 'fetch', name: 'Fetch', kind: 'browser', status: 'succeeded', wave: 0 },
              { node_id: 'gate_1', name: 'Approve', kind: 'approval', status: 'waiting_approval', depends_on: ['fetch'], wave: 1 },
            ],
          },
          error: null,
        });
      }
      if (url.endsWith('/v1/enclaves/work/isolation') && method === 'GET') {
        return makeJsonResponse({
          ok: true,
          data: {
            enclave: 'work',
            isolation_level: 'l3_linux',
            host_capabilities: {
              os: 'linux',
              arch: 'x86_64',
              backend: 'linux_net_ns_nftables',
              kernel_enforcement_ready: true,
              requires_privileged_helper: false,
              unprivileged_userns_available: true,
              nft_binary_available: true,
              unshare_binary_available: true,
              container_runtime_available: 'podman',
              advisory_notes: ['unshare --net ready'],
            },
            preflight: {
              os: 'linux',
              arch: 'x86_64',
              isolation_level: 'l3_linux',
              routing_mode: 'proxy',
              items: [
                { id: 'linux_netns', status: 'pass', message: 'NetNS verified', remediation: null },
              ],
            },
            l3_plan: {
              enclave_name: 'work',
              isolation_level: 'l3_linux',
              routing_mode: 'proxy',
              strict_isolation: true,
              backend: 'linux_net_ns_nftables',
              loopback_proxy_addr: '127.0.0.1:48201',
              linux_nftables_table: 'sahasra_work',
              linux_nftables_ruleset: 'table inet sahasra_work { chain output { policy drop; } }',
              linux_unshare_args: ['--user', '--net'],
              macos_advisory: {
                network_extension_class: 'NEFilterDataProvider',
                requires_apple_entitlement: true,
                pf_anchor_name: 'com.sahasra.work',
                pf_anchor_rules: 'block drop out quick all',
                leak_check_assertions: [],
              },
              windows_wfp_advisory: null,
            },
          },
          error: null,
        });
      }
      if (url.includes('/v1/audit/export') && method === 'GET') {
        return makeJsonResponse({
          ok: true,
          data: {
            format: 'jsonl',
            count: 7,
            chain_valid: true,
            head_hash: 'e'.repeat(64),
            content: '{"sequence":0}\n',
          },
          error: null,
        });
      }
      if (url.endsWith('/v1/license/verify') && method === 'POST') {
        return makeJsonResponse({
          ok: true,
          data: {
            valid: false,
            edition: null,
            license_id: null,
            holder: null,
            seats: null,
            expires_at: null,
            enabled_features: [],
            error: 'ed25519 signature mismatch for key_id prod-2026',
          },
          error: null,
        });
      }
      if (url.endsWith('/v1/rbac/status') && method === 'GET') {
        return makeJsonResponse({
          ok: true,
          data: {
            enabled: true,
            mode: 'bearer_rbac',
            token_count: 5,
            current_principal: 'alice@corp.example',
            current_roles: ['admin', 'operator'],
          },
          error: null,
        });
      }
      if (url.endsWith('/v1/fleet/nodes') && method === 'POST') {
        const created = {
          node_id: String(body?.node_id ?? 'cloud-added-2'),
          region: String(body?.region ?? 'eu-central-1'),
          endpoint_url: String(body?.endpoint_url ?? 'https://eu-2.sahasra.cloud'),
          total_ram_mb: Number(body?.total_ram_mb ?? 8192),
          used_ram_mb: 0,
          active_hands: 0,
          max_hands: Number(body?.max_hands ?? 16),
          supported_engines: ['chromium'],
          health: 'healthy',
          labels: {},
          last_heartbeat_at: '2026-12-02T14:05:00Z',
        };
        registeredNodes.push(created);
        // Canonical POST /v1/fleet/nodes returns a single CloudNodeSpec
        return makeJsonResponse({ ok: true, data: created, error: null });
      }
      if (url.endsWith('/v1/fleet/nodes') && method === 'GET') {
        return makeJsonResponse({
          ok: true,
          data: {
            overflow_mode: 'cloud_on_pressure',
            total_nodes: registeredNodes.length,
            healthy_nodes: registeredNodes.length,
            total_ram_mb: registeredNodes.reduce((acc, n) => acc + Number(n.total_ram_mb), 0),
            used_ram_mb: registeredNodes.reduce((acc, n) => acc + Number(n.used_ram_mb), 0),
            total_active_hands: registeredNodes.reduce((acc, n) => acc + Number(n.active_hands), 0),
            nodes: registeredNodes,
          },
          error: null,
        });
      }
      return makeJsonResponse({ ok: false, data: null, error: { message: 'Not found' } }, 404);
    });

    const dag = await client.resumeDagRun('dag_canon_1', 2);
    expect(dag.status).toBe('paused_for_approval');
    expect(dag.pending_approval_nodes).toEqual(['gate_1']);

    const iso = await client.getEnclaveIsolation('work');
    expect(iso.isolation_level).toBe('l3_linux');
    expect(iso.os).toBe('linux');
    expect(iso.capabilities.kernel_enforcement_ready).toBe(true);
    expect(iso.capabilities.container_runtime_available).toBe('podman');
    expect(iso.plan.linux_nftables_table).toBe('sahasra_work');
    expect(iso.preflight_items).toHaveLength(1);
    expect(iso.preflight_items[0]?.id).toBe('linux_netns');

    const audit = await client.exportAuditChain({ format: 'jsonl', enclave: 'work' });
    expect(audit.entry_count).toBe(7);
    expect(audit.chain_valid).toBe(true);
    expect(audit.head_hash).toBe('e'.repeat(64));

    const lic = await client.verifyLicenseKey('BAD-SIG');
    expect(lic.valid).toBe(false);
    expect(lic.edition).toBe('community');
    expect(lic.message).toBe('ed25519 signature mismatch for key_id prod-2026');

    const rbac = await client.getRbacStatus();
    expect(rbac.enabled).toBe(true);
    expect(rbac.mode).toBe('bearer_rbac');
    expect(rbac.fallback_local_community).toBe(false);
    expect(rbac.active_principal).toBe('alice@corp.example');
    expect(rbac.active_role).toBe('admin');
    expect(rbac.roles).toEqual(['admin', 'operator']);
    expect(rbac.token_count).toBe(5);
    expect(rbac.active_token_count).toBe(5);

    const fleet = await client.registerFleetNode({
      node_id: 'cloud-added-2',
      region: 'eu-central-1',
      endpoint_url: 'https://eu-2.sahasra.cloud',
      total_ram_mb: 8192,
      max_hands: 16,
    });
    expect(fleet.total_nodes).toBe(2);
    expect(fleet.nodes.map((n) => n.node_id)).toEqual(['cloud-init-1', 'cloud-added-2']);
  });
});

describe('DaemonControlClient — Wave E Schedule Watch-and-Order Normalizers & Client Methods', () => {
  test('normalizes canonical Wave E ScheduleTaskSummary and legacy v1.0.1 aliases', () => {
    const canonical = normalizeScheduleTaskSummary({
      id: 'sched_canon_1',
      name: 'Limited Drop',
      enclave: 'shop',
      url: 'https://example.com/item',
      state: 'waiting_human_payment',
      execution_profile: 'hybrid_protocol',
      hand_id: 'h9',
      takeover_token: 'tk_99',
      attempts: 3,
      last_condition_matched: true,
      last_note: 'Reserved order; paused for human payment',
      last_error: null,
      clock_offset_ms: 12,
      probe_rtt_ms: 7,
      trigger_dispatch_latency_ms: 9,
      trigger_dispatch_latency_us: 9_321,
      checkout_url: 'https://example.com/checkout/ORD-1',
      order_id: 'ORD-1',
      persisted: true,
      created_at: '2026-12-03T10:00:00Z',
      updated_at: '2026-12-03T10:01:00Z',
      triggered_at: '2026-12-03T10:00:59Z',
      handoff_at: '2026-12-03T10:01:00Z',
      completed_at: null,
    });
    expect(canonical).not.toBeNull();
    expect(canonical?.id).toBe('sched_canon_1');
    expect(canonical?.execution_profile).toBe('hybrid_protocol');
    expect(canonical?.clock_offset_ms).toBe(12);
    expect(canonical?.probe_rtt_ms).toBe(7);
    expect(canonical?.trigger_dispatch_latency_ms).toBe(9);
    expect(canonical?.trigger_dispatch_latency_us).toBe(9_321);
    expect(canonical?.order_id).toBe('ORD-1');
    expect(canonical?.checkout_url).toBe('https://example.com/checkout/ORD-1');
    expect(canonical?.persisted).toBe(true);

    // Backwards-compatible v1.0.1 alias fields (schedule_id, last_message, error)
    const legacy = normalizeScheduleTaskSummary({
      schedule_id: 'sched_v101',
      name: 'Legacy Restock',
      enclave: 'shop',
      url: 'https://example.com/old',
      state: 'waiting_human_verification',
      attempts: 1,
      last_message: 'CAPTCHA halted safely',
      error: null,
    });
    expect(legacy?.id).toBe('sched_v101');
    expect(legacy?.execution_profile).toBe('standard_browser');
    expect(legacy?.last_note).toBe('CAPTCHA halted safely');
    expect(legacy?.last_condition_matched).toBe(true);
    expect(legacy?.trigger_dispatch_latency_us).toBeNull();

    const cancelled = normalizeCancelScheduleResponse(
      { schedule_id: 'sched_v101', cancelled: true },
      'fallback'
    );
    expect(cancelled).toEqual({ id: 'sched_v101', state: 'cancelled', cancelled: true });
  });

  test('demo mode lists, validates interval_ms >= 500, creates hybrid_protocol task, triggers to waiting_human_payment, completes, and cancels', async () => {
    const client = createDaemonClient();
    const initial = await client.listSchedules();
    expect(initial.length).toBeGreaterThanOrEqual(3);
    expect(initial.some((t) => t.state === 'waiting_human_payment')).toBe(true);
    expect(initial.some((t) => t.state === 'waiting_human_verification')).toBe(true);

    // Enforce minimum 500ms poll interval
    let rateErr: Error | null = null;
    try {
      await client.createSchedule({
        name: 'Too Fast Poll',
        url: 'https://example.com/item',
        trigger: {
          kind: 'poll',
          interval_ms: 100,
          watch_mode: 'eco',
          condition: { kind: 'text_contains', needle: 'Buy' },
        },
      });
    } catch (err) {
      rateErr = err as Error;
    }
    expect(rateErr?.message).toContain('500');

    // Create hybrid_protocol countdown task
    const created = await client.createSchedule({
      name: 'Wave E Drop',
      enclave: 'shop',
      url: 'https://shop.example.com/limited',
      execution_profile: 'hybrid_protocol',
      calibrate_server_clock: true,
      trigger: { kind: 'at', run_at: '2026-12-03T12:00:00Z', prewarm_secs: 15 },
      protocol_probe: {
        url: 'https://shop.example.com/api/stock',
        method: 'GET',
        match_json_path: 'in_stock',
        match_contains: 'true',
        respect_etag: true,
      },
      protocol_action: {
        url: 'https://shop.example.com/api/order',
        method: 'POST',
        body: '{"sku":"A1"}',
        extract_checkout_url_json_path: 'data.checkout_url',
        extract_order_id_json_path: 'data.order_id',
      },
      pre_payment_actions: [{ kind: 'click_text', name_contains: '立即购买' }],
      handoff_mode: 'wait_for_human_payment',
      notify_desktop: true,
    });
    expect(created.state).toBe('scheduled');
    expect(created.execution_profile).toBe('hybrid_protocol');
    expect(created.clock_offset_ms).not.toBeNull();

    const fetched = await client.getSchedule(created.id);
    expect(fetched?.id).toBe(created.id);

    // Trigger transitions to waiting_human_payment with sub-20ms dispatch latency
    const triggered = await client.triggerSchedule(created.id);
    expect(triggered.state).toBe('waiting_human_payment');
    expect(triggered.trigger_dispatch_latency_ms).not.toBeNull();
    expect(triggered.trigger_dispatch_latency_ms!).toBeLessThan(20);
    expect(triggered.order_id).toBeTruthy();
    expect(triggered.checkout_url).toBeTruthy();

    // Complete with human note
    const completed = await client.completeSchedule(created.id, { note: 'Human paid cleanly' });
    expect(completed.state).toBe('completed');
    expect(completed.last_note).toBe('Human paid cleanly');

    // Cancel another task
    const cancelled = await client.cancelSchedule('sched_restock_02');
    expect(cancelled).toEqual({ id: 'sched_restock_02', state: 'cancelled', cancelled: true });

    const events = client.getRecentEvents();
    expect(events.some((e) => e.type === 'schedule.created' && e.category === 'schedule')).toBe(
      true
    );
    expect(events.some((e) => e.type === 'schedule.triggered')).toBe(true);
    expect(events.some((e) => e.type === 'schedule.completed')).toBe(true);
    expect(events.some((e) => e.type === 'schedule.cancelled')).toBe(true);
  });

  test('live-tauri invokes all 6 schedule IPC commands with camelCase args', async () => {
    const { client, calls } = await connectClientToMockTauri(async (cmd, args) => {
      switch (cmd) {
        case 'list_schedules':
          return {
            daemon_connected: true,
            ok: true,
            data: {
              schedules: [
                {
                  id: 'sched_tauri_1',
                  name: 'Tauri Drop',
                  enclave: 'shop',
                  url: 'https://example.com/t1',
                  state: 'watching',
                  execution_profile: 'turbo_browser',
                  trigger_dispatch_latency_ms: 14,
                },
              ],
            },
          };
        case 'create_schedule':
          return {
            daemon_connected: true,
            ok: true,
            data: {
              id: 'sched_tauri_2',
              name: String((args?.payload as Record<string, unknown>)?.name ?? 'Drop'),
              enclave: 'shop',
              url: 'https://example.com/t2',
              state: 'scheduled',
              execution_profile: 'hybrid_protocol',
              persisted: true,
            },
          };
        case 'get_schedule':
          return {
            daemon_connected: true,
            ok: true,
            data: {
              id: String(args?.scheduleId),
              name: 'Tauri Drop 2',
              state: 'waiting_human_payment',
              hand_id: 'h3',
              execution_profile: 'hybrid_protocol',
              trigger_dispatch_latency_ms: 8,
            },
          };
        case 'trigger_schedule':
          return {
            daemon_connected: true,
            ok: true,
            data: {
              id: String(args?.scheduleId),
              name: 'Tauri Drop 2',
              state: 'waiting_human_payment',
              hand_id: 'h3',
              order_id: 'ORD-TAURI-7',
              trigger_dispatch_latency_ms: 7,
            },
          };
        case 'complete_schedule':
          return {
            daemon_connected: true,
            ok: true,
            data: {
              id: String(args?.scheduleId),
              name: 'Tauri Drop 2',
              state: 'completed',
              last_note: String(args?.note ?? ''),
            },
          };
        case 'cancel_schedule':
          return {
            daemon_connected: true,
            ok: true,
            data: {
              id: String(args?.scheduleId),
              state: 'cancelled',
              cancelled: true,
            },
          };
        default:
          throw new Error(`Unexpected command ${cmd}`);
      }
    });

    const list = await client.listSchedules();
    expect(list).toHaveLength(1);
    expect(list[0]?.id).toBe('sched_tauri_1');

    const created = await client.createSchedule({
      name: 'Tauri Drop 2',
      url: 'https://example.com/t2',
      execution_profile: 'hybrid_protocol',
      trigger: { kind: 'at', run_at: '2026-12-03T12:00:00Z', prewarm_secs: 15 },
    });
    expect(created.id).toBe('sched_tauri_2');

    const got = await client.getSchedule('sched_tauri_2');
    expect(got?.hand_id).toBe('h3');

    const triggered = await client.triggerSchedule('sched_tauri_2');
    expect(triggered.order_id).toBe('ORD-TAURI-7');
    expect(triggered.trigger_dispatch_latency_ms).toBe(7);

    const completed = await client.completeSchedule('sched_tauri_2', {
      note: 'Paid',
      resume_after_verification: false,
    });
    expect(completed.state).toBe('completed');
    expect(completed.last_note).toBe('Paid');

    const cancelled = await client.cancelSchedule('sched_tauri_2');
    expect(cancelled.cancelled).toBe(true);

    const completeCall = calls.find((c) => c.cmd === 'complete_schedule');
    expect(completeCall?.args).toEqual({
      scheduleId: 'sched_tauri_2',
      note: 'Paid',
      resumeAfterVerification: false,
    });
  });

  test('live-http calls all /v1/schedules* endpoints and falls back cleanly on error', async () => {
    let failNext = false;
    const { client, requests } = await connectClientToMockHttp((url, method, body) => {
      if (failNext) {
        throw new Error('daemon restarting');
      }
      if (url.endsWith('/v1/schedules') && method === 'GET') {
        return makeJsonResponse({
          ok: true,
          data: [
            {
              id: 'sched_http_1',
              name: 'HTTP Watch',
              enclave: 'shop',
              url: 'https://example.com/item',
              state: 'watching',
              execution_profile: 'turbo_browser',
              clock_offset_ms: -4,
              probe_rtt_ms: 10,
              trigger_dispatch_latency_ms: 12,
            },
          ],
          error: null,
        });
      }
      if (url.endsWith('/v1/schedules') && method === 'POST') {
        return makeJsonResponse({
          ok: true,
          data: {
            id: 'sched_http_2',
            name: String(body?.name ?? 'Drop'),
            enclave: String(body?.enclave ?? 'shop'),
            url: String(body?.url ?? ''),
            state: 'scheduled',
            execution_profile: String(body?.execution_profile ?? 'standard_browser'),
          },
          error: null,
        });
      }
      if (url.endsWith('/v1/schedules/sched_http_2') && method === 'GET') {
        return makeJsonResponse({
          ok: true,
          data: { id: 'sched_http_2', state: 'watching', execution_profile: 'hybrid_protocol' },
          error: null,
        });
      }
      if (url.endsWith('/v1/schedules/sched_http_2/trigger') && method === 'POST') {
        return makeJsonResponse({
          ok: true,
          data: {
            id: 'sched_http_2',
            state: 'waiting_human_payment',
            hand_id: 'h3',
            order_id: 'ORD-HTTP-9',
            checkout_url: 'https://example.com/pay/9',
            trigger_dispatch_latency_ms: 6,
          },
          error: null,
        });
      }
      if (url.endsWith('/v1/schedules/sched_http_2/complete') && method === 'POST') {
        return makeJsonResponse({
          ok: true,
          data: { id: 'sched_http_2', state: 'completed', last_note: String(body?.note ?? '') },
          error: null,
        });
      }
      if (url.endsWith('/v1/schedules/sched_http_2') && method === 'DELETE') {
        return makeJsonResponse({
          ok: true,
          data: { id: 'sched_http_2', state: 'cancelled', cancelled: true },
          error: null,
        });
      }
      return makeJsonResponse({ ok: false, data: null, error: { message: 'Not found' } }, 404);
    });

    const list = await client.listSchedules();
    expect(list[0]?.id).toBe('sched_http_1');
    expect(list[0]?.clock_offset_ms).toBe(-4);

    const created = await client.createSchedule({
      name: 'HTTP Drop',
      url: 'https://example.com/item',
      execution_profile: 'hybrid_protocol',
      trigger: { kind: 'at', run_at: '2026-12-03T12:00:00Z', prewarm_secs: 15 },
    });
    expect(created.id).toBe('sched_http_2');

    expect((await client.getSchedule('sched_http_2'))?.state).toBe('watching');
    const triggered = await client.triggerSchedule('sched_http_2');
    expect(triggered.trigger_dispatch_latency_ms).toBe(6);
    expect(triggered.order_id).toBe('ORD-HTTP-9');

    const completed = await client.completeSchedule('sched_http_2', { note: 'Done' });
    expect(completed.state).toBe('completed');

    const cancelled = await client.cancelSchedule('sched_http_2');
    expect(cancelled.cancelled).toBe(true);
    expect(requests.some((r) => r.method === 'DELETE' && r.url.endsWith('/v1/schedules/sched_http_2'))).toBe(true);

    failNext = true;
    const fallback = await client.listSchedules();
    expect(fallback.length).toBeGreaterThanOrEqual(3);
  });
});

describe('DaemonControlClient — Wave E Zero-Disruption OTA & Config Hot-Reload', () => {
  test('normalizes OTA status, check, stage, apply, rollback, and config reload DTOs', () => {
    const status = normalizeOtaStatusResponse({
      current_version: '1.0.1',
      channel: 'beta',
      state: 'staged',
      available_version: '1.1.0-beta.1',
      staged_version: '1.1.0-beta.1',
      staged_path: '/tmp/sahasrad.staged',
      staged_sha256: 'a'.repeat(64),
      signature_verified: true,
      busy_sessions: 3,
      busy_reason: '3 active hands',
      deferred_apply: true,
      rollback_available: true,
      previous_binary_path: '/tmp/sahasrad.bak',
      last_checked_at: '2026-12-03T07:00:00Z',
      last_error: null,
      hot_reloads_count: 5,
    });
    expect(status?.channel).toBe('beta');
    expect(status?.signature_verified).toBe(true);
    expect(status?.busy_sessions).toBe(3);
    expect(status?.deferred_apply).toBe(true);
    expect(status?.hot_reloads_count).toBe(5);

    const check = normalizeOtaCheckResponse(
      { current_version: '1.0.1', channel: 'nightly', available_version: '1.2.0-nightly' },
      'stable',
      '1.0.1'
    );
    expect(check?.update_available).toBe(true);
    expect(check?.channel).toBe('nightly');

    const stage = normalizeOtaStageResponse({
      staged: true,
      staged_version: '1.1.0',
      staged_path: '/var/sahasrad.new',
      staged_sha256: 'deadbeef',
      signature_verified: true,
    });
    expect(stage?.signature_verified).toBe(true);
    expect(stage?.staged_version).toBe('1.1.0');

    const apply = normalizeOtaApplyResponse(
      { applied: false, deferred: true, busy_sessions: 2, target_version: '1.1.0' },
      '1.0.1'
    );
    expect(apply?.deferred).toBe(true);
    expect(apply?.restarting).toBe(false);

    const rb = normalizeOtaRollbackResponse(
      { rolled_back: true, restored_version: '1.0.0', previous_version: '1.1.0' },
      '1.1.0'
    );
    expect(rb?.rolled_back).toBe(true);
    expect(rb?.restored_version).toBe('1.0.0');

    const reload = normalizeConfigReloadResponse(
      {
        reloaded: true,
        zero_downtime: true,
        hot_reloads_count: 7,
        preserved_hands: 9,
        enclaves_reloaded: 4,
        changed_keys: ['enclaves.shop.fail_closed'],
      },
      1
    );
    expect(reload?.zero_downtime).toBe(true);
    expect(reload?.hot_reloads_count).toBe(7);
    expect(reload?.preserved_hands).toBe(9);
  });

  test('demo mode supports channel check, background stage with SHA-256/Ed25519, busy-guard deferral, force apply, rollback, and zero-downtime config reload', async () => {
    const client = createDaemonClient();

    const initialStatus = await client.getOtaStatus();
    expect(initialStatus.current_version).toBe('1.0.1');
    expect(initialStatus.busy_sessions).toBeGreaterThan(0);

    const checked = await client.checkOtaUpdate({ channel: 'beta' });
    expect(checked.channel).toBe('beta');
    expect(checked.update_available).toBe(true);
    expect(checked.available_version).toContain('beta');

    const staged = await client.stageOtaUpdate({ version: checked.available_version ?? '1.1.0' });
    expect(staged.staged).toBe(true);
    expect(staged.signature_verified).toBe(true);
    expect(staged.staged_sha256.length).toBeGreaterThan(10);

    // Active Work Busy Guard defers safe apply while busy_sessions > 0
    const deferred = await client.applyOtaUpdate({ defer_while_busy: true, force: false });
    expect(deferred.applied).toBe(false);
    expect(deferred.deferred).toBe(true);
    expect(deferred.restarting).toBe(false);

    // Dry run never mutates current_version
    const dry = await client.applyOtaUpdate({ dry_run: true });
    expect(dry.dry_run).toBe(true);
    expect(dry.applied).toBe(false);

    // Force apply hot-swaps version
    const forced = await client.applyOtaUpdate({ defer_while_busy: false, force: true });
    expect(forced.applied).toBe(true);
    expect(forced.restarting).toBe(true);
    const afterApply = await client.getOtaStatus();
    expect(afterApply.current_version).toBe(staged.staged_version);

    // Rollback restores previous binary
    const rolled = await client.rollbackOtaUpdate();
    expect(rolled.rolled_back).toBe(true);
    expect(rolled.restored_version).toBe('1.0.1');

    // Zero-downtime config reload increments hot_reloads_count and preserves hands
    const beforeReloads = (await client.getOtaStatus()).hot_reloads_count;
    const reloaded = await client.reloadSystemConfig({ config_path: '~/.sahasra/config.toml' });
    expect(reloaded.reloaded).toBe(true);
    expect(reloaded.zero_downtime).toBe(true);
    expect(reloaded.hot_reloads_count).toBe(beforeReloads + 1);
    expect(reloaded.preserved_hands).toBeGreaterThan(0);
  });

  test('live-tauri invokes all 6 OTA & hot-reload IPC commands with exact camelCase args', async () => {
    const { client, calls } = await connectClientToMockTauri(async (cmd, args) => {
      switch (cmd) {
        case 'ota_update_status':
          return {
            daemon_connected: true,
            ok: true,
            data: {
              current_version: '1.0.1',
              channel: 'stable',
              state: 'available',
              available_version: '1.1.0',
              busy_sessions: 1,
              deferred_apply: false,
              rollback_available: true,
              signature_verified: false,
              hot_reloads_count: 2,
            },
          };
        case 'ota_update_check':
          return {
            daemon_connected: true,
            ok: true,
            data: {
              current_version: '1.0.1',
              channel: String(args?.channel ?? 'stable'),
              update_available: true,
              available_version: '1.1.0',
            },
          };
        case 'ota_update_stage':
          return {
            daemon_connected: true,
            ok: true,
            data: {
              staged: true,
              staged_version: '1.1.0',
              staged_path: '/tmp/sahasrad.1.1.0',
              staged_sha256: 'f'.repeat(64),
              signature_verified: true,
            },
          };
        case 'ota_update_apply':
          return {
            daemon_connected: true,
            ok: true,
            data: {
              applied: false,
              deferred: true,
              dry_run: Boolean(args?.dryRun),
              previous_version: '1.0.1',
              target_version: '1.1.0',
              busy_sessions: 1,
              restarting: false,
            },
          };
        case 'ota_update_rollback':
          return {
            daemon_connected: true,
            ok: true,
            data: {
              rolled_back: true,
              previous_version: '1.1.0',
              restored_version: '1.0.1',
              restarting: true,
            },
          };
        case 'system_reload_config':
          return {
            daemon_connected: true,
            ok: true,
            data: {
              reloaded: true,
              zero_downtime: true,
              hot_reloads_count: 3,
              preserved_hands: 5,
              enclaves_reloaded: 4,
              changed_keys: ['ram_governor.warn_pct'],
              config_path: args?.configPath ?? null,
            },
          };
        default:
          throw new Error(`Unexpected command ${cmd}`);
      }
    });

    expect((await client.getOtaStatus()).available_version).toBe('1.1.0');
    expect(
      (await client.checkOtaUpdate({ channel: 'stable', manifest_url: 'https://m.local' }))
        .available_version
    ).toBe('1.1.0');
    expect((await client.stageOtaUpdate({ version: '1.1.0' })).signature_verified).toBe(true);
    expect(
      (await client.applyOtaUpdate({ defer_while_busy: true, force: false, dry_run: false }))
        .deferred
    ).toBe(true);
    expect((await client.rollbackOtaUpdate()).restored_version).toBe('1.0.1');
    const rel = await client.reloadSystemConfig({
      config_path: '/etc/sahasra/config.toml',
      enclaves_dir: '/etc/sahasra/enclaves',
    });
    expect(rel.preserved_hands).toBe(5);
    expect(rel.hot_reloads_count).toBe(3);

    expect(calls.find((c) => c.cmd === 'ota_update_check')?.args).toEqual({
      channel: 'stable',
      manifestUrl: 'https://m.local',
    });
    expect(calls.find((c) => c.cmd === 'ota_update_apply')?.args).toEqual({
      deferWhileBusy: true,
      force: false,
      dryRun: false,
    });
    expect(calls.find((c) => c.cmd === 'system_reload_config')?.args).toEqual({
      configPath: '/etc/sahasra/config.toml',
      enclavesDir: '/etc/sahasra/enclaves',
    });
  });

  test('live-http calls all 6 /v1/system/* endpoints and falls back cleanly on error', async () => {
    let failNext = false;
    const { client, requests } = await connectClientToMockHttp((url, method, body) => {
      if (failNext) {
        throw new Error('ECONNRESET during hot-swap');
      }
      if (url.endsWith('/v1/system/update/status') && method === 'GET') {
        return makeJsonResponse({
          ok: true,
          data: {
            current_version: '1.0.1',
            channel: 'stable',
            state: 'staged',
            staged_version: '1.1.0',
            staged_sha256: 'c'.repeat(64),
            signature_verified: true,
            busy_sessions: 0,
            deferred_apply: false,
            rollback_available: true,
            hot_reloads_count: 4,
          },
          error: null,
        });
      }
      if (url.endsWith('/v1/system/update/check') && method === 'POST') {
        return makeJsonResponse({
          ok: true,
          data: {
            current_version: '1.0.1',
            channel: String(body?.channel ?? 'stable'),
            update_available: true,
            available_version: '1.1.0',
          },
          error: null,
        });
      }
      if (url.endsWith('/v1/system/update/stage') && method === 'POST') {
        return makeJsonResponse({
          ok: true,
          data: {
            staged: true,
            staged_version: '1.1.0',
            staged_path: '/tmp/staged',
            staged_sha256: 'c'.repeat(64),
            signature_verified: true,
          },
          error: null,
        });
      }
      if (url.endsWith('/v1/system/update/apply') && method === 'POST') {
        return makeJsonResponse({
          ok: true,
          data: {
            applied: true,
            deferred: false,
            dry_run: Boolean(body?.dry_run),
            previous_version: '1.0.1',
            target_version: '1.1.0',
            busy_sessions: 0,
            rollback_available: true,
            restarting: true,
          },
          error: null,
        });
      }
      if (url.endsWith('/v1/system/update/rollback') && method === 'POST') {
        return makeJsonResponse({
          ok: true,
          data: {
            rolled_back: true,
            previous_version: '1.1.0',
            restored_version: '1.0.1',
            restarting: true,
          },
          error: null,
        });
      }
      if (url.endsWith('/v1/system/reload') && method === 'POST') {
        return makeJsonResponse({
          ok: true,
          data: {
            reloaded: true,
            zero_downtime: true,
            hot_reloads_count: 5,
            preserved_hands: 6,
            enclaves_reloaded: 4,
            changed_keys: ['scheduler.clock_calibration'],
          },
          error: null,
        });
      }
      return makeJsonResponse({ ok: false, data: null, error: { message: 'Not found' } }, 404);
    });

    const st = await client.getOtaStatus();
    expect(st.staged_version).toBe('1.1.0');
    expect(st.signature_verified).toBe(true);

    expect((await client.checkOtaUpdate({ channel: 'stable' })).available_version).toBe('1.1.0');
    expect((await client.stageOtaUpdate({ version: '1.1.0' })).staged).toBe(true);
    expect((await client.applyOtaUpdate({ defer_while_busy: true })).applied).toBe(true);
    expect((await client.rollbackOtaUpdate()).rolled_back).toBe(true);
    const rel = await client.reloadSystemConfig();
    expect(rel.hot_reloads_count).toBe(5);
    expect(rel.preserved_hands).toBe(6);

    expect(requests.some((r) => r.url.endsWith('/v1/system/reload') && r.method === 'POST')).toBe(
      true
    );

    failNext = true;
    const fallbackStatus = await client.getOtaStatus();
    expect(fallbackStatus.current_version).toBe('1.0.1');
  });
});

describe('DaemonControlClient — Wave F Zero-Browser Script Studio, Auto-OTA Policy & Extended Normalizers', () => {
  test('normalizes ScriptSummary, ScriptRecord, DeleteScriptResponse, ScriptRunResult, OtaAutoPolicy, OtaStatus.last_recovery, ConfigReload.scripts_loaded, and script_pipeline schedule profile', () => {
    const summary = normalizeScriptSummary({
      name: 'builtin-order-pipeline',
      kind: 'protocol_pipeline',
      description: 'Zero-browser order flow',
      source: 'builtin',
      path: 'builtin://order.json',
      hot_reloaded: false,
      updated_at: '2026-12-03T08:00:00Z',
      tags: ['zero-browser', 'commerce'],
    });
    expect(summary).not.toBeNull();
    expect(summary?.kind).toBe('protocol_pipeline');
    expect(summary?.source).toBe('builtin');
    expect(summary?.tags).toEqual(['zero-browser', 'commerce']);

    const record = normalizeScriptRecord({
      name: 'custom-probe',
      kind: 'bun',
      description: 'Bun HTTP probe',
      source: 'user',
      path: '~/.sahasra/scripts/custom-probe.ts',
      content: 'console.log("ok")',
      pipeline: null,
      tags: ['zero-browser'],
      updated_at: '2026-12-03T08:05:00Z',
    });
    expect(record?.kind).toBe('bun');
    expect(record?.content).toBe('console.log("ok")');
    expect(record?.pipeline).toBeNull();

    expect(normalizeDeleteScriptResponse({ name: 'custom-probe', deleted: true }, 'fallback')).toEqual(
      { name: 'custom-probe', deleted: true }
    );

    const run = normalizeScriptRunResult({
      run_id: 'srun_42',
      script_name: 'builtin-order-pipeline',
      kind: 'protocol_pipeline',
      enclave: 'shop',
      ok: true,
      browser_launched: true,
      hand_id: 'h3',
      takeover_token: 'tk_pay_42',
      handoff_action: 'handoff_payment',
      checkout_url: 'https://shop.example/pay/42',
      order_id: 'ORD-42',
      extracted_vars: { order_id: 'ORD-42', total: 99 },
      steps: [
        {
          name: 'probe',
          method: 'get',
          url: 'https://shop.example/api/stock',
          status_code: 200,
          latency_ms: 6,
          extracted_keys: ['in_stock'],
          error: null,
        },
      ],
      stdout: '',
      stderr: '',
      exit_code: 0,
      total_latency_ms: 11,
      error: null,
    });
    expect(run).not.toBeNull();
    expect(run?.handoff_action).toBe('handoff_payment');
    expect(run?.browser_launched).toBe(true);
    expect(run?.extracted_vars).toEqual({ order_id: 'ORD-42', total: '99' });
    expect(run?.steps).toHaveLength(1);
    expect(run?.steps[0]?.method).toBe('GET');

    const policy = normalizeOtaAutoPolicy({
      enabled: true,
      check_interval_secs: 1800,
      auto_stage: true,
      auto_apply_when_idle: false,
      channel: 'BETA',
      manifest_url: 'https://releases.sahasra.dev/manifest.json',
      require_ed25519_signature: true,
    });
    expect(policy).toEqual({
      enabled: true,
      check_interval_secs: 1800,
      auto_stage: true,
      auto_apply_when_idle: false,
      channel: 'beta',
      manifest_url: 'https://releases.sahasra.dev/manifest.json',
      require_ed25519_signature: true,
    });

    // OtaStatusResponse preserves last_recovery
    const otaWithRecovery = normalizeOtaStatusResponse({
      current_version: '1.1.0',
      channel: 'stable',
      state: 'up_to_date',
      hot_reloads_count: 3,
      last_recovery: {
        recovered: true,
        from_version: '1.0.1',
        to_version: '1.1.0',
        hands_restored: 6,
        hands_failed: 0,
        schedules_restored: 2,
        recovered_at: '2026-12-03T08:10:00Z',
      },
    });
    expect(otaWithRecovery?.last_recovery).toEqual({
      recovered: true,
      from_version: '1.0.1',
      to_version: '1.1.0',
      hands_restored: 6,
      hands_failed: 0,
      schedules_restored: 2,
      recovered_at: '2026-12-03T08:10:00Z',
    });

    const otaNullRecovery = normalizeOtaStatusResponse({
      current_version: '1.1.0',
      last_recovery: null,
    });
    expect(otaNullRecovery?.last_recovery).toBeNull();

    // ConfigReloadResponse preserves scripts_loaded
    const reload = normalizeConfigReloadResponse(
      {
        reloaded: true,
        zero_downtime: true,
        hot_reloads_count: 4,
        preserved_hands: 8,
        enclaves_reloaded: 4,
        scripts_loaded: 5,
        changed_keys: ['scripts.hot_reload'],
      },
      1
    );
    expect(reload?.scripts_loaded).toBe(5);

    // 4th schedule execution profile: script_pipeline
    expect(normalizeScheduleExecutionProfile('script_pipeline')).toBe('script_pipeline');
    const sched = normalizeScheduleTaskSummary({
      id: 'sched_sp_1',
      name: 'Zero-Browser Drop',
      enclave: 'shop',
      url: 'https://shop.example/item',
      state: 'watching',
      execution_profile: 'script_pipeline',
      script_name: 'builtin-order-pipeline',
    });
    expect(sched?.execution_profile).toBe('script_pipeline');
    expect(sched?.script_name).toBe('builtin-order-pipeline');
  });

  test('demo mode lists 3 builtin scripts, saves/hot-reloads user script, runs zero-browser & payment-handoff flows, deletes user script, updates OTA policy, and arms script_pipeline schedules', async () => {
    const client = createDaemonClient();

    const scripts = await client.listScripts();
    expect(scripts.map((s) => s.name)).toEqual([
      'builtin-order-pipeline',
      'builtin-restock-probe',
      'builtin-webhook-monitor',
    ]);

    const builtin = await client.getScript('builtin-order-pipeline');
    expect(builtin?.kind).toBe('protocol_pipeline');
    expect(builtin?.pipeline).not.toBeNull();

    // Reject path traversal script names
    let invalidNameErr: Error | null = null;
    try {
      await client.saveScript({ name: '../evil', kind: 'python', content: 'print(1)' });
    } catch (err) {
      invalidNameErr = err as Error;
    }
    expect(invalidNameErr?.message).toContain('Invalid script name');

    // Hot-reload save new user script
    const saved = await client.saveScript({
      name: 'user-stock-checker',
      kind: 'protocol_pipeline',
      description: 'Custom zero-browser checker',
      pipeline: {
        steps: [
          {
            name: 'check',
            method: 'GET',
            url: 'https://shop.example.com/api/stock?sku={{sku}}',
            extract_json: { in_stock: 'in_stock' },
          },
        ],
      },
      tags: ['zero-browser', 'custom'],
    });
    expect(saved.source).toBe('user');
    expect(saved.path).toContain('user-stock-checker');

    const afterSave = await client.listScripts();
    const savedSummary = afterSave.find((s) => s.name === 'user-stock-checker');
    expect(savedSummary?.hot_reloaded).toBe(true);

    // Run zero-browser probe (browser_launched === false)
    const probeRun = await client.runScriptHand({
      script_name: 'builtin-restock-probe',
      enclave: 'research',
      vars: { sku: 'GPU-4090' },
      materialize_browser_on_handoff: true,
    });
    expect(probeRun.ok).toBe(true);
    expect(probeRun.browser_launched).toBe(false);
    expect(probeRun.handoff_action).toBe('done');
    expect(probeRun.steps.length).toBeGreaterThanOrEqual(2);
    expect(probeRun.extracted_vars.in_stock).toBe('true');

    // Run order pipeline (materializes browser on handoff_payment)
    const payRun = await client.runScriptHand({
      script_name: 'builtin-order-pipeline',
      enclave: 'shop',
      source_hand_id: 'h3',
      vars: { sku: 'KEYCAP-A1', qty: '1' },
      materialize_browser_on_handoff: true,
    });
    expect(payRun.ok).toBe(true);
    expect(payRun.handoff_action).toBe('handoff_payment');
    expect(payRun.browser_launched).toBe(true);
    expect(payRun.hand_id).toBe('h3');
    expect(payRun.order_id).toBeTruthy();
    expect(payRun.checkout_url).toBeTruthy();

    // Run Python webhook monitor (0 Chromium, stdout captured)
    const pyRun = await client.runScriptHand({
      script_name: 'builtin-webhook-monitor',
      enclave: 'research',
    });
    expect(pyRun.ok).toBe(true);
    expect(pyRun.browser_launched).toBe(false);
    expect(pyRun.exit_code).toBe(0);
    expect(pyRun.stdout).toContain('builtin-webhook-monitor');

    // Delete user script succeeds, deleting builtin returns deleted: false
    const delBuiltin = await client.deleteScript('builtin-order-pipeline');
    expect(delBuiltin.deleted).toBe(false);
    const delUser = await client.deleteScript('user-stock-checker');
    expect(delUser).toEqual({ name: 'user-stock-checker', deleted: true });

    // Auto-OTA Policy get & set
    const initialPolicy = await client.getOtaPolicy();
    expect(initialPolicy.enabled).toBe(true);
    expect(initialPolicy.require_ed25519_signature).toBe(true);

    const updatedPolicy = await client.setOtaPolicy({
      ...initialPolicy,
      check_interval_secs: 900,
      auto_apply_when_idle: false,
      channel: 'beta',
    });
    expect(updatedPolicy.check_interval_secs).toBe(900);
    expect(updatedPolicy.auto_apply_when_idle).toBe(false);
    expect(updatedPolicy.channel).toBe('beta');

    // Config reload includes scripts_loaded
    const reloaded = await client.reloadSystemConfig();
    expect(reloaded.scripts_loaded).toBe(3);

    // Create schedule with 4th execution profile script_pipeline
    const sched = await client.createSchedule({
      name: 'Script Pipeline Watch',
      enclave: 'shop',
      url: 'https://shop.example.com/item/keycap',
      execution_profile: 'script_pipeline',
      script_name: 'builtin-order-pipeline',
      script_vars: { sku: 'KEYCAP-A1' },
      trigger: { kind: 'at', run_at: '2026-12-03T12:00:00Z', prewarm_secs: 10 },
    });
    expect(sched.execution_profile).toBe('script_pipeline');
    expect(sched.script_name).toBe('builtin-order-pipeline');

    const events = client.getRecentEvents();
    expect(events.some((e) => e.type === 'script.saved' && e.category === 'script')).toBe(true);
    expect(events.some((e) => e.type === 'script.executed' && e.category === 'script')).toBe(true);
    expect(events.some((e) => e.type === 'system.ota_policy_updated')).toBe(true);
  });

  test('live-tauri invokes all 7 Wave F IPC commands (list_scripts, get_script, save_script, delete_script, run_script_hand, ota_get_policy, ota_set_policy)', async () => {
    const { client, calls } = await connectClientToMockTauri(async (cmd, args) => {
      switch (cmd) {
        case 'list_scripts':
          return {
            daemon_connected: true,
            ok: true,
            data: {
              scripts: [
                {
                  name: 'builtin-order-pipeline',
                  kind: 'protocol_pipeline',
                  description: 'Live Tauri builtin',
                  source: 'builtin',
                  path: 'builtin://order.json',
                  hot_reloaded: false,
                  updated_at: '2026-12-03T08:00:00Z',
                  tags: ['zero-browser'],
                },
              ],
            },
          };
        case 'get_script':
          return {
            daemon_connected: true,
            ok: true,
            data: {
              name: String(args?.name),
              kind: 'protocol_pipeline',
              description: 'Fetched via Tauri',
              source: 'builtin',
              path: 'builtin://order.json',
              content: null,
              pipeline: { steps: [] },
              tags: ['zero-browser'],
              updated_at: '2026-12-03T08:00:00Z',
            },
          };
        case 'save_script': {
          const p = args?.payload as Record<string, unknown>;
          return {
            daemon_connected: true,
            ok: true,
            data: {
              name: String(p.name),
              kind: String(p.kind),
              description: String(p.description ?? ''),
              source: 'user',
              path: '~/.sahasra/scripts/live-script.py',
              content: p.content ?? null,
              pipeline: p.pipeline ?? null,
              tags: p.tags ?? [],
              updated_at: '2026-12-03T08:15:00Z',
            },
          };
        }
        case 'delete_script':
          return {
            daemon_connected: true,
            ok: true,
            data: { name: String(args?.name), deleted: true },
          };
        case 'run_script_hand':
          return {
            daemon_connected: true,
            ok: true,
            data: {
              run_id: 'srun_tauri_1',
              script_name: 'builtin-order-pipeline',
              kind: 'protocol_pipeline',
              enclave: 'shop',
              ok: true,
              browser_launched: false,
              hand_id: null,
              takeover_token: null,
              handoff_action: 'done',
              checkout_url: null,
              order_id: null,
              extracted_vars: { in_stock: 'true' },
              steps: [
                {
                  name: 'probe',
                  method: 'GET',
                  url: 'https://shop.example/api/stock',
                  status_code: 200,
                  latency_ms: 5,
                  extracted_keys: ['in_stock'],
                  error: null,
                },
              ],
              stdout: '',
              stderr: '',
              exit_code: 0,
              total_latency_ms: 7,
              error: null,
            },
          };
        case 'ota_get_policy':
          return {
            daemon_connected: true,
            ok: true,
            data: {
              enabled: true,
              check_interval_secs: 3600,
              auto_stage: true,
              auto_apply_when_idle: true,
              channel: 'stable',
              manifest_url: null,
              require_ed25519_signature: true,
            },
          };
        case 'ota_set_policy':
          return {
            daemon_connected: true,
            ok: true,
            data: args?.payload,
          };
        default:
          throw new Error(`Unexpected command ${cmd}`);
      }
    });

    const list = await client.listScripts();
    expect(list).toHaveLength(1);
    expect(list[0]?.description).toBe('Live Tauri builtin');

    const got = await client.getScript('builtin-order-pipeline');
    expect(got?.description).toBe('Fetched via Tauri');

    const saved = await client.saveScript({
      name: 'live-script',
      kind: 'python',
      description: 'Live Python',
      content: 'print("ok")',
    });
    expect(saved.source).toBe('user');

    const run = await client.runScriptHand({
      script_name: 'builtin-order-pipeline',
      enclave: 'shop',
      source_hand_id: 'h1',
      vars: { sku: 'A1' },
      materialize_browser_on_handoff: true,
    });
    expect(run.run_id).toBe('srun_tauri_1');
    expect(run.browser_launched).toBe(false);
    expect(run.total_latency_ms).toBe(7);

    const del = await client.deleteScript('live-script');
    expect(del).toEqual({ name: 'live-script', deleted: true });

    const policy = await client.getOtaPolicy();
    expect(policy.check_interval_secs).toBe(3600);

    const updatedPolicy = await client.setOtaPolicy({
      ...policy,
      enabled: false,
      check_interval_secs: 7200,
    });
    expect(updatedPolicy.enabled).toBe(false);
    expect(updatedPolicy.check_interval_secs).toBe(7200);

    expect(calls.find((c) => c.cmd === 'get_script')?.args).toEqual({
      name: 'builtin-order-pipeline',
    });
    expect(calls.find((c) => c.cmd === 'delete_script')?.args).toEqual({ name: 'live-script' });
    expect(calls.some((c) => c.cmd === 'run_script_hand')).toBe(true);
    expect(calls.some((c) => c.cmd === 'ota_get_policy')).toBe(true);
    expect(calls.some((c) => c.cmd === 'ota_set_policy')).toBe(true);
  });

  test('live-http calls all 7 Wave F REST endpoints and falls back cleanly on error', async () => {
    let failNext = false;
    const { client, requests } = await connectClientToMockHttp((url, method, body) => {
      if (failNext) {
        throw new Error('ECONNREFUSED');
      }
      if (url.endsWith('/v1/scripts') && method === 'GET') {
        return makeJsonResponse({
          ok: true,
          data: [
            {
              name: 'http-probe',
              kind: 'protocol_pipeline',
              description: 'HTTP script',
              source: 'user',
              path: '~/.sahasra/scripts/http-probe.json',
              hot_reloaded: true,
              updated_at: '2026-12-03T08:20:00Z',
              tags: ['zero-browser'],
            },
          ],
          error: null,
        });
      }
      if (url.endsWith('/v1/scripts/http-probe') && method === 'GET') {
        return makeJsonResponse({
          ok: true,
          data: {
            name: 'http-probe',
            kind: 'protocol_pipeline',
            description: 'HTTP script',
            source: 'user',
            path: '~/.sahasra/scripts/http-probe.json',
            content: null,
            pipeline: { steps: [{ name: 'ping', method: 'GET', url: 'https://api.example/ping' }] },
            tags: ['zero-browser'],
            updated_at: '2026-12-03T08:20:00Z',
          },
          error: null,
        });
      }
      if (url.endsWith('/v1/scripts') && method === 'POST') {
        return makeJsonResponse({
          ok: true,
          data: {
            name: String(body?.name),
            kind: String(body?.kind),
            description: String(body?.description ?? ''),
            source: 'user',
            path: '~/.sahasra/scripts/http-probe.json',
            content: body?.content ?? null,
            pipeline: body?.pipeline ?? null,
            tags: body?.tags ?? [],
            updated_at: '2026-12-03T08:21:00Z',
          },
          error: null,
        });
      }
      if (url.endsWith('/v1/scripts/http-probe') && method === 'DELETE') {
        return makeJsonResponse({
          ok: true,
          data: { name: 'http-probe', deleted: true },
          error: null,
        });
      }
      if (url.endsWith('/v1/hands/script/run') && method === 'POST') {
        return makeJsonResponse({
          ok: true,
          data: {
            run_id: 'srun_http_1',
            script_name: String(body?.script_name ?? 'http-probe'),
            kind: 'protocol_pipeline',
            enclave: String(body?.enclave ?? 'shop'),
            ok: true,
            browser_launched: true,
            hand_id: 'h3',
            takeover_token: 'tk_http_pay',
            handoff_action: 'handoff_payment',
            checkout_url: 'https://shop.example/checkout/HTTP-1',
            order_id: 'ORD-HTTP-1',
            extracted_vars: { order_id: 'ORD-HTTP-1' },
            steps: [],
            stdout: '',
            stderr: '',
            exit_code: 0,
            total_latency_ms: 9,
            error: null,
          },
          error: null,
        });
      }
      if (url.endsWith('/v1/system/update/policy') && method === 'GET') {
        return makeJsonResponse({
          ok: true,
          data: {
            enabled: true,
            check_interval_secs: 1800,
            auto_stage: true,
            auto_apply_when_idle: true,
            channel: 'stable',
            manifest_url: null,
            require_ed25519_signature: true,
          },
          error: null,
        });
      }
      if (url.endsWith('/v1/system/update/policy') && method === 'POST') {
        return makeJsonResponse({ ok: true, data: body, error: null });
      }
      return makeJsonResponse({ ok: false, data: null, error: { message: 'Not found' } }, 404);
    });

    const list = await client.listScripts();
    expect(list[0]?.name).toBe('http-probe');
    expect((await client.getScript('http-probe'))?.pipeline).not.toBeNull();
    expect(
      (
        await client.saveScript({
          name: 'http-probe',
          kind: 'protocol_pipeline',
          pipeline: { steps: [] },
        })
      ).name
    ).toBe('http-probe');

    const run = await client.runScriptHand({
      script_name: 'http-probe',
      enclave: 'shop',
      materialize_browser_on_handoff: true,
    });
    expect(run.handoff_action).toBe('handoff_payment');
    expect(run.order_id).toBe('ORD-HTTP-1');

    expect((await client.deleteScript('http-probe')).deleted).toBe(true);

    const policy = await client.getOtaPolicy();
    expect(policy.check_interval_secs).toBe(1800);
    const savedPolicy = await client.setOtaPolicy({ ...policy, auto_stage: false });
    expect(savedPolicy.auto_stage).toBe(false);

    expect(requests.some((r) => r.method === 'DELETE' && r.url.endsWith('/v1/scripts/http-probe'))).toBe(
      true
    );
    expect(requests.some((r) => r.method === 'POST' && r.url.endsWith('/v1/hands/script/run'))).toBe(
      true
    );
    expect(
      requests.some((r) => r.method === 'POST' && r.url.endsWith('/v1/system/update/policy'))
    ).toBe(true);

    // Offline fallback
    failNext = true;
    const fallbackScripts = await client.listScripts();
    expect(fallbackScripts.length).toBe(3);
    const fallbackPolicy = await client.getOtaPolicy();
    expect(fallbackPolicy.require_ed25519_signature).toBe(true);
  });

  test('forwards script_pipeline schedule fields and preserves OtaStatus.last_recovery and ConfigReload.scripts_loaded over live-http', async () => {
    const { client, requests } = await connectClientToMockHttp((url, method, body) => {
      if (url.endsWith('/v1/schedules') && method === 'POST') {
        return makeJsonResponse({
          ok: true,
          data: {
            id: 'sched_sp_live',
            name: String(body?.name ?? 'SP'),
            enclave: String(body?.enclave ?? 'shop'),
            url: String(body?.url ?? ''),
            state: 'scheduled',
            execution_profile: String(body?.execution_profile ?? 'script_pipeline'),
            script_name: body?.script_name ?? null,
          },
          error: null,
        });
      }
      if (url.endsWith('/v1/system/update/status') && method === 'GET') {
        return makeJsonResponse({
          ok: true,
          data: {
            current_version: '1.2.0',
            channel: 'stable',
            state: 'up_to_date',
            hot_reloads_count: 6,
            last_recovery: {
              recovered: true,
              from_version: '1.1.0',
              to_version: '1.2.0',
              hands_restored: 5,
              hands_failed: 0,
              schedules_restored: 2,
              recovered_at: '2026-12-03T09:00:00Z',
            },
          },
          error: null,
        });
      }
      if (url.endsWith('/v1/system/reload') && method === 'POST') {
        return makeJsonResponse({
          ok: true,
          data: {
            reloaded: true,
            zero_downtime: true,
            hot_reloads_count: 7,
            preserved_hands: 5,
            enclaves_reloaded: 4,
            scripts_loaded: 6,
            changed_keys: ['scripts.hot_reload'],
          },
          error: null,
        });
      }
      return makeJsonResponse({ ok: false, data: null, error: { message: 'Not found' } }, 404);
    });

    const sched = await client.createSchedule({
      name: 'Zero-Browser Drop',
      enclave: 'shop',
      url: 'https://shop.example.com/item/drop',
      execution_profile: 'script_pipeline',
      script_name: 'builtin-order-pipeline',
      script_vars: { sku: 'KEYCAP-Z1', qty: '2' },
      trigger: { kind: 'at', run_at: '2026-12-03T12:00:00Z', prewarm_secs: 5 },
    });
    expect(sched.execution_profile).toBe('script_pipeline');
    expect(sched.script_name).toBe('builtin-order-pipeline');

    const schedReq = requests.find((r) => r.url.endsWith('/v1/schedules') && r.method === 'POST');
    expect(schedReq?.body?.execution_profile).toBe('script_pipeline');
    expect(schedReq?.body?.script_name).toBe('builtin-order-pipeline');
    expect(schedReq?.body?.script_vars).toEqual({ sku: 'KEYCAP-Z1', qty: '2' });

    const ota = await client.getOtaStatus();
    expect(ota.last_recovery).toEqual({
      recovered: true,
      from_version: '1.1.0',
      to_version: '1.2.0',
      hands_restored: 5,
      hands_failed: 0,
      schedules_restored: 2,
      recovered_at: '2026-12-03T09:00:00Z',
    });

    const reload = await client.reloadSystemConfig();
    expect(reload.scripts_loaded).toBe(6);
  });
});

describe('DaemonControlClient — Wave G Zero-Browser Script Recorder & Pipeline TOML', () => {
  test('normalizes CapturedHttpExchangeSummary, ScriptRecordingStatus, and StopScriptRecordingResponse cleanly', () => {
    const exchange = normalizeCapturedHttpExchangeSummary({
      seq: 3,
      method: 'post',
      url: 'https://api.shop.example.com/v1/cart',
      status: 201,
      content_type: 'application/json',
      resource_type: 'fetch',
      duration_ms: 27,
      captured_at: '2026-12-03T11:05:00Z',
    });
    expect(exchange).toEqual({
      seq: 3,
      method: 'POST',
      url: 'https://api.shop.example.com/v1/cart',
      status: 201,
      content_type: 'application/json',
      resource_type: 'fetch',
      duration_ms: 27,
      captured_at: '2026-12-03T11:05:00Z',
    });

    const status = normalizeScriptRecordingStatus(
      {
        hand_id: 'h3',
        recording: true,
        started_at: '2026-12-03T11:00:00Z',
        captured_count: 1,
        ignored_static_count: 12,
        include_hosts: ['api.shop.example.com'],
        ignore_static_assets: true,
        max_entries: 150,
        captured_requests: [exchange],
      },
      'h3'
    );
    expect(status?.recording).toBe(true);
    expect(status?.captured_count).toBe(1);
    expect(status?.ignored_static_count).toBe(12);
    expect(status?.captured_requests).toHaveLength(1);

    // Stop response auto-generates pipeline_toml when omitted
    const stopWithPipelineOnly = normalizeStopScriptRecordingResponse(
      {
        hand_id: 'h3',
        enclave: 'shop',
        captured_count: 2,
        synthesized_steps: 1,
        extracted_variables: ['csrf_token', 'order_id'],
        cookies_captured: 4,
        cookies_saved_to_vault: true,
        vault_session_key: 'vault://enclaves/shop/sessions/h3',
        saved_script_name: 'recorded-checkout',
        pipeline: {
          materialize_browser_on_handoff: false,
          steps: [
            {
              name: 'probe_stock',
              method: 'GET',
              url: 'https://api.shop.example.com/v1/stock',
              expect_status_min: 200,
              expect_status_max: 299,
            },
          ],
        },
        warnings: ['1 non-2xx exchange skipped'],
      },
      'h3'
    );
    expect(stopWithPipelineOnly).not.toBeNull();
    expect(stopWithPipelineOnly?.extracted_variables).toEqual(['csrf_token', 'order_id']);
    expect(stopWithPipelineOnly?.cookies_saved_to_vault).toBe(true);
    expect(stopWithPipelineOnly?.pipeline_toml).toContain('[[steps]]');
    expect(stopWithPipelineOnly?.pipeline_toml).toContain('name = "probe_stock"');

    // Stop response parses pipeline from pipeline_toml if pipeline object omitted
    const stopWithTomlOnly = normalizeStopScriptRecordingResponse(
      {
        hand_id: 'h1',
        enclave: 'research',
        captured_count: 1,
        synthesized_steps: 1,
        extracted_variables: { token: 'data.token' },
        cookies_captured: 2,
        cookies_saved_to_vault: false,
        vault_session_key: null,
        saved_script_name: null,
        pipeline_toml: [
          'materialize_browser_on_handoff = false',
          '',
          '[[steps]]',
          'name = "fetch_feed"',
          'method = "GET"',
          'url = "https://api.github.com/repos/EazyLee30/sahasra/pulls"',
        ].join('\n'),
        warnings: [],
      },
      'h1'
    );
    expect(stopWithTomlOnly?.extracted_variables).toEqual(['token']);
    expect(Array.isArray(stopWithTomlOnly?.pipeline.steps)).toBe(true);
    expect((stopWithTomlOnly?.pipeline.steps as Array<Record<string, unknown>>)[0]?.name).toBe(
      'fetch_feed'
    );
  });

  test('round-trips ProtocolPipelineSpec TOML and JSON via serializeProtocolPipelineToToml and parseProtocolPipelineInput', () => {
    const spec: Record<string, unknown> = {
      handoff_checkout_var: 'checkout_url',
      handoff_order_id_var: 'order_id',
      materialize_browser_on_handoff: false,
      vars: {
        sku: 'KEYCAP-A1',
        qty: '2',
      },
      steps: [
        {
          name: 'bootstrap_session',
          method: 'GET',
          url: 'https://api.shop.example.com/v1/session',
          expect_status_min: 200,
          expect_status_max: 299,
          headers: {
            accept: 'application/json',
          },
          extract_json: {
            csrf_token: 'data.csrf_token',
          },
        },
        {
          name: 'reserve_order',
          method: 'POST',
          url: 'https://api.shop.example.com/v1/orders/reserve',
          body: '{"sku":"{{sku}}","qty":"{{qty}}"}',
          expect_status_min: 200,
          expect_status_max: 201,
          headers: {
            'content-type': 'application/json',
            'x-csrf-token': '{{csrf_token}}',
          },
          extract_json: {
            order_id: 'data.order_id',
            checkout_url: 'data.checkout_url',
          },
        },
      ],
    };

    const toml = serializeProtocolPipelineToToml(spec);
    expect(toml).toContain('handoff_checkout_var = "checkout_url"');
    expect(toml).toContain('[vars]');
    expect(toml).toContain('[[steps]]');
    expect(toml).toContain('[steps.headers]');
    expect(toml).toContain('[steps.extract_json]');

    const parsedFromToml = parseProtocolPipelineInput(`# Generated comment\n${toml}`);
    expect(parsedFromToml).toEqual(spec);

    // Inline tables & literal strings in TOML
    const customToml = [
      'materialize_browser_on_handoff = false',
      '[[steps]]',
      "name = 'inline_step'",
      'method = "POST"',
      'url = "https://api.example.com/v1/go" # inline comment',
      'body = \'{"ok":true}\'',
      'headers = { "x-api-key" = "{{key}}", accept = "application/json" }',
    ].join('\n');
    const parsedCustom = parseProtocolPipelineInput(customToml);
    const steps = parsedCustom.steps as Array<Record<string, unknown>>;
    expect(steps).toHaveLength(1);
    expect(steps[0]?.name).toBe('inline_step');
    expect(steps[0]?.body).toBe('{"ok":true}');
    expect(steps[0]?.headers).toEqual({
      'x-api-key': '{{key}}',
      accept: 'application/json',
    });

    // JSON input also works seamlessly
    const parsedFromJson = parseProtocolPipelineInput(JSON.stringify(spec));
    expect(parsedFromJson).toEqual(spec);

    // Malformed syntax throws cleanly
    expect(() => parseProtocolPipelineInput('   ')).toThrow();
    expect(() => parseProtocolPipelineInput('not a valid line')).toThrow();
  });

  test('demo mode supports Start -> Poll -> Stop & Synthesize TOML -> Auto-Save -> Zero-Browser Run', async () => {
    const client = createDaemonClient();

    // Validates dangerous hand_id and script_name inputs even in demo mode
    expect(() => validateHandIdInput('../etc')).toThrow();
    await expect(client.startScriptRecording('h1/bad')).rejects.toThrow();
    await expect(client.getScriptRecordingStatus('h1?x=1')).rejects.toThrow();
    await expect(
      client.stopScriptRecording('h1', { script_name: '../evil' })
    ).rejects.toThrow();

    // Idle status before recording starts
    const idle = await client.getScriptRecordingStatus('h1');
    expect(idle.recording).toBe(false);
    expect(idle.captured_count).toBe(0);

    // Start recording with host filter and static asset ignore
    const started = await client.startScriptRecording('h1', {
      include_hosts: ['api.shop.example.com'],
      ignore_static_assets: true,
      max_entries: 100,
    });
    expect(started.hand_id).toBe('h1');
    expect(started.recording).toBe(true);
    expect(started.include_hosts).toEqual(['api.shop.example.com']);
    expect(started.ignore_static_assets).toBe(true);
    expect(started.captured_count).toBeGreaterThanOrEqual(2);
    expect(started.ignored_static_count).toBeGreaterThan(0);

    // Polling streams additional exchanges and increments ignored_static_count
    const poll1 = await client.getScriptRecordingStatus('h1');
    expect(poll1.recording).toBe(true);
    expect(poll1.captured_count).toBeGreaterThan(started.captured_count);
    expect(poll1.ignored_static_count).toBeGreaterThan(started.ignored_static_count);

    const poll2 = await client.getScriptRecordingStatus('h1');
    expect(poll2.captured_count).toBeGreaterThanOrEqual(poll1.captured_count);

    // Stop recording, synthesize TOML, save cookies to Vault, and save script
    const stopped = await client.stopScriptRecording('h1', {
      script_name: 'recorded-demo-shop',
      description: 'Recorded from h1 in demo mode',
      save_script: true,
      save_cookies_to_vault: true,
    });
    expect(stopped.hand_id).toBe('h1');
    expect(stopped.synthesized_steps).toBeGreaterThanOrEqual(3);
    expect(stopped.extracted_variables.length).toBeGreaterThan(0);
    expect(stopped.cookies_captured).toBeGreaterThan(0);
    expect(stopped.cookies_saved_to_vault).toBe(true);
    expect(stopped.vault_session_key).toContain('vault://');
    expect(stopped.saved_script_name).toBe('recorded-demo-shop');
    expect(stopped.pipeline_toml).toContain('[[steps]]');

    // Recording status transitions to stopped
    const afterStop = await client.getScriptRecordingStatus('h1');
    expect(afterStop.recording).toBe(false);

    // Saved script immediately appears in Script Studio library & runs with 0 Chromium
    const scripts = await client.listScripts();
    const recordedSummary = scripts.find((s) => s.name === 'recorded-demo-shop');
    expect(recordedSummary).toBeDefined();
    expect(recordedSummary?.hot_reloaded).toBe(true);

    const runResult = await client.runScriptHand({
      script_name: 'recorded-demo-shop',
      enclave: stopped.enclave,
      materialize_browser_on_handoff: false,
    });
    expect(runResult.ok).toBe(true);
    expect(runResult.browser_launched).toBe(false);
    expect(runResult.steps.length).toBe(stopped.synthesized_steps);

    const events = client.getRecentEvents();
    expect(events.some((e) => e.type === 'script.recording_started' && e.category === 'script')).toBe(
      true
    );
    expect(events.some((e) => e.type === 'script.recording_stopped' && e.category === 'script')).toBe(
      true
    );
  });

  test('live-tauri invokes start_script_recording, get_script_recording_status, and stop_script_recording', async () => {
    const { client, calls } = await connectClientToMockTauri(async (cmd, args) => {
      switch (cmd) {
        case 'start_script_recording':
          return {
            daemon_connected: true,
            ok: true,
            data: {
              hand_id: String(args?.handId),
              recording: true,
              started_at: '2026-12-03T11:10:00Z',
              captured_count: 0,
              ignored_static_count: 0,
              include_hosts: ['api.acme.dev'],
              ignore_static_assets: true,
              max_entries: 120,
              captured_requests: [],
            },
          };
        case 'get_script_recording_status':
          return {
            daemon_connected: true,
            ok: true,
            data: {
              hand_id: String(args?.handId),
              recording: true,
              started_at: '2026-12-03T11:10:00Z',
              captured_count: 2,
              ignored_static_count: 9,
              include_hosts: ['api.acme.dev'],
              ignore_static_assets: true,
              max_entries: 120,
              captured_requests: [
                {
                  seq: 1,
                  method: 'GET',
                  url: 'https://api.acme.dev/v1/me',
                  status: 200,
                  content_type: 'application/json',
                  resource_type: 'fetch',
                  duration_ms: 11,
                  captured_at: '2026-12-03T11:10:01Z',
                },
                {
                  seq: 2,
                  method: 'POST',
                  url: 'https://api.acme.dev/v1/items',
                  status: 201,
                  content_type: 'application/json',
                  resource_type: 'xhr',
                  duration_ms: 24,
                  captured_at: '2026-12-03T11:10:03Z',
                },
              ],
            },
          };
        case 'stop_script_recording':
          return {
            daemon_connected: true,
            ok: true,
            data: {
              hand_id: String(args?.handId),
              enclave: 'work',
              captured_count: 2,
              synthesized_steps: 2,
              extracted_variables: ['session_token', 'item_id'],
              cookies_captured: 3,
              cookies_saved_to_vault: true,
              vault_session_key: 'vault://enclaves/work/sessions/h3',
              saved_script_name: 'acme-zero-browser',
              pipeline: {
                steps: [
                  { name: 'get_me', method: 'GET', url: 'https://api.acme.dev/v1/me' },
                  { name: 'create_item', method: 'POST', url: 'https://api.acme.dev/v1/items' },
                ],
              },
              pipeline_toml:
                '[[steps]]\nname = "get_me"\nmethod = "GET"\nurl = "https://api.acme.dev/v1/me"\n',
              warnings: [],
            },
          };
        default:
          throw new Error(`Unexpected command ${cmd}`);
      }
    });

    const startRes = await client.startScriptRecording('h3', {
      include_hosts: ['api.acme.dev'],
      ignore_static_assets: true,
      max_entries: 120,
    });
    expect(startRes.recording).toBe(true);
    expect(startRes.include_hosts).toEqual(['api.acme.dev']);

    const statusRes = await client.getScriptRecordingStatus('h3');
    expect(statusRes.captured_count).toBe(2);
    expect(statusRes.ignored_static_count).toBe(9);
    expect(statusRes.captured_requests[1]?.status).toBe(201);

    const stopRes = await client.stopScriptRecording('h3', {
      script_name: 'acme-zero-browser',
      save_script: true,
      save_cookies_to_vault: true,
    });
    expect(stopRes.synthesized_steps).toBe(2);
    expect(stopRes.extracted_variables).toEqual(['session_token', 'item_id']);
    expect(stopRes.saved_script_name).toBe('acme-zero-browser');
    expect(stopRes.pipeline_toml).toContain('name = "get_me"');

    expect(calls.find((c) => c.cmd === 'start_script_recording')?.args).toEqual({
      endpoint: null,
      handId: 'h3',
      payload: {
        include_hosts: ['api.acme.dev'],
        ignore_static_assets: true,
        max_entries: 120,
      },
    });
    expect(calls.find((c) => c.cmd === 'get_script_recording_status')?.args).toEqual({
      endpoint: null,
      handId: 'h3',
    });
    expect(calls.find((c) => c.cmd === 'stop_script_recording')?.args).toEqual({
      endpoint: null,
      handId: 'h3',
      payload: {
        script_name: 'acme-zero-browser',
        save_script: true,
        save_cookies_to_vault: true,
      },
    });
  });

  test('live-http calls /v1/hands/{id}/record/* endpoints and falls back cleanly on error', async () => {
    let failNext = false;
    const { client, requests } = await connectClientToMockHttp((url, method, body) => {
      if (failNext) {
        throw new Error('ECONNREFUSED');
      }
      if (url.endsWith('/v1/hands/h1/record/start') && method === 'POST') {
        return makeJsonResponse({
          ok: true,
          data: {
            hand_id: 'h1',
            recording: true,
            started_at: '2026-12-03T11:20:00Z',
            captured_count: 0,
            ignored_static_count: 0,
            include_hosts: body?.include_hosts ?? [],
            ignore_static_assets: body?.ignore_static_assets ?? true,
            max_entries: body?.max_entries ?? 200,
            captured_requests: [],
          },
          error: null,
        });
      }
      if (url.endsWith('/v1/hands/h1/record/status') && method === 'GET') {
        return makeJsonResponse({
          ok: true,
          data: {
            hand_id: 'h1',
            recording: true,
            started_at: '2026-12-03T11:20:00Z',
            captured_count: 1,
            ignored_static_count: 5,
            include_hosts: ['api.github.com'],
            ignore_static_assets: true,
            max_entries: 200,
            captured_requests: [
              {
                seq: 1,
                method: 'GET',
                url: 'https://api.github.com/repos/EazyLee30/sahasra/pulls',
                status: 200,
                content_type: 'application/json',
                resource_type: 'fetch',
                duration_ms: 16,
                captured_at: '2026-12-03T11:20:02Z',
              },
            ],
          },
          error: null,
        });
      }
      if (url.endsWith('/v1/hands/h1/record/stop') && method === 'POST') {
        return makeJsonResponse({
          ok: true,
          data: {
            hand_id: 'h1',
            enclave: 'research',
            captured_count: 1,
            synthesized_steps: 1,
            extracted_variables: ['pr_number'],
            cookies_captured: 2,
            cookies_saved_to_vault: Boolean(body?.save_cookies_to_vault),
            vault_session_key: 'vault://enclaves/research/sessions/h1',
            saved_script_name: body?.script_name ?? null,
            pipeline: {
              steps: [
                {
                  name: 'list_pulls',
                  method: 'GET',
                  url: 'https://api.github.com/repos/EazyLee30/sahasra/pulls',
                },
              ],
            },
            pipeline_toml:
              '[[steps]]\nname = "list_pulls"\nmethod = "GET"\nurl = "https://api.github.com/repos/EazyLee30/sahasra/pulls"\n',
            warnings: ['1 telemetry beacon ignored'],
          },
          error: null,
        });
      }
      return makeJsonResponse({ ok: false, data: null, error: { message: 'Not found' } }, 404);
    });

    const started = await client.startScriptRecording('h1', {
      include_hosts: ['api.github.com'],
      ignore_static_assets: true,
    });
    expect(started.recording).toBe(true);
    expect(started.include_hosts).toEqual(['api.github.com']);

    const polled = await client.getScriptRecordingStatus('h1');
    expect(polled.captured_count).toBe(1);
    expect(polled.captured_requests[0]?.url).toContain('/pulls');

    const stopped = await client.stopScriptRecording('h1', {
      script_name: 'gh-pulls-pipeline',
      save_script: true,
      save_cookies_to_vault: true,
    });
    expect(stopped.synthesized_steps).toBe(1);
    expect(stopped.saved_script_name).toBe('gh-pulls-pipeline');
    expect(stopped.warnings).toEqual(['1 telemetry beacon ignored']);

    expect(
      requests.some((r) => r.method === 'POST' && r.url.endsWith('/v1/hands/h1/record/start'))
    ).toBe(true);
    expect(
      requests.some((r) => r.method === 'GET' && r.url.endsWith('/v1/hands/h1/record/status'))
    ).toBe(true);
    expect(
      requests.some((r) => r.method === 'POST' && r.url.endsWith('/v1/hands/h1/record/stop'))
    ).toBe(true);

    // Offline fallback returns interactive demo recording session cleanly
    failNext = true;
    const fallbackStart = await client.startScriptRecording('h1');
    expect(fallbackStart.recording).toBe(true);
    expect(fallbackStart.captured_count).toBeGreaterThanOrEqual(1);
  });
});

describe('HealthResponse.driver & ActResponse.eval_results parity', () => {
  test('demo health sets driver=simulated and live normalizeHealthPayload preserves raw.driver', async () => {
    const demoClient = createDaemonClient();
    const demoSnap = await demoClient.fetchSnapshot(false);
    expect(demoSnap.health.driver).toBe('simulated');

    // Live HTTP with explicit driver
    globalThis.fetch = (async (input: string | URL | Request) => {
      const url = typeof input === 'string' ? input : input instanceof URL ? input.toString() : input.url;
      if (url.endsWith('/v1/health')) {
        return makeJsonResponse({
          ok: true,
          data: {
            status: 'ok',
            version: '1.3.0',
            pid: 9001,
            uptime_secs: 45,
            total_rss_mb: 128,
            max_ram_mb: 2048,
            active_hands: 1,
            edition: 'community',
            driver: 'chromium',
          },
          error: null,
        });
      }
      if (url.endsWith('/v1/hands')) {
        return makeJsonResponse({ ok: true, data: [], error: null });
      }
      if (url.endsWith('/v1/license')) {
        return makeJsonResponse({ ok: true, data: { edition: 'community' }, error: null });
      }
      if (url.includes('/v1/audit')) {
        return makeJsonResponse({ ok: true, data: [], error: null });
      }
      return makeJsonResponse({ ok: false, data: null, error: { message: 'Not found' } }, 404);
    }) as unknown as typeof fetch;

    const httpClient = createDaemonClient({ baseUrl: 'http://127.0.0.1:47821', bearerToken: '' });
    const httpSnap = await httpClient.fetchSnapshot(true);
    expect(httpSnap.health.driver).toBe('chromium');

    // Live Tauri with driver omitted leaves health.driver undefined
    setMockTauriInvoke(async (cmd) => {
      if (cmd === 'daemon_health') {
        return {
          daemon_connected: true,
          status: 'ok',
          daemon_version: '1.3.0',
          pid: 9002,
          uptime_sec: 20,
          socket_path: '~/.sahasra/sahasrad.sock',
          available_engines: ['full', 'eco'],
          active_hands: 0,
          max_hands: 12,
          ram_budget: { used_mb: 0, limit_mb: 2048, ratio: 0, watermark: 'normal' },
          edition: 'community',
        };
      }
      if (cmd === 'list_hands') return { daemon_connected: true, hands: [] };
      if (cmd === 'license_status') return { daemon_connected: true, edition: 'community' };
      if (cmd === 'list_audit_events') return { daemon_connected: true, events: [] };
      throw new Error(`Unexpected command: ${cmd}`);
    });

    const tauriClient = createDaemonClient();
    const tauriSnap = await tauriClient.fetchSnapshot(true);
    expect(tauriSnap.health.driver).toBeUndefined();

    const actWithEval: ActResponse = {
      hand_id: 'h1',
      applied: 1,
      url: 'https://example.com',
      snapshot_rev: 2,
      eval_results: ['Example Domain'],
    };
    const actWithoutEval: ActResponse = {
      hand_id: 'h1',
      applied: 1,
      url: 'https://example.com',
      snapshot_rev: 3,
    };
    expect(actWithEval.eval_results).toEqual(['Example Domain']);
    expect(actWithoutEval.eval_results).toBeUndefined();
  });
});

describe('DaemonControlClient — Wave M Live DevTools & Export', () => {
  test('normalizers validate Console, Network, Screenshot, and PDF DTOs cleanly', () => {
    expect(normalizeConsoleEntry(null)).toBeNull();
    expect(normalizeConsoleEntry({ level: 'error' })).toBeNull();
    expect(
      normalizeConsoleEntry({
        level: 'WARN',
        text: 'Storage quota near limit',
        timestamp_ms: 1700000000123,
        url: 'https://shop.example.com/app.js',
        line: 42,
      })
    ).toEqual({
      level: 'warn',
      text: 'Storage quota near limit',
      timestamp_ms: 1700000000123,
      url: 'https://shop.example.com/app.js',
      line: 42,
    });

    const consoleResp = normalizeConsoleLogResponse(
      {
        hand_id: 'h9',
        entries: [
          { level: 'error', text: 'Boom', timestamp_ms: 100 },
          { broken: true },
        ],
        total_captured: 5,
      },
      'fallback'
    );
    expect(consoleResp?.hand_id).toBe('h9');
    expect(consoleResp?.entries).toHaveLength(1);
    expect(consoleResp?.total_captured).toBe(5);

    expect(normalizeNetworkEntry({ method: 'GET' })).toBeNull();
    const netEntry = normalizeNetworkEntry({
      request_id: 'req-42',
      method: 'post',
      url: 'https://api.example.com/v1/checkout',
      status: 503,
      mime_type: 'application/json',
      resource_type: 'Fetch',
      duration_ms: 215,
      failed: true,
      error_text: 'Service Unavailable',
      timestamp_ms: 1700000001000,
    });
    expect(netEntry).toEqual({
      request_id: 'req-42',
      method: 'POST',
      url: 'https://api.example.com/v1/checkout',
      status: 503,
      mime_type: 'application/json',
      resource_type: 'Fetch',
      duration_ms: 215,
      failed: true,
      error_text: 'Service Unavailable',
      timestamp_ms: 1700000001000,
    });

    const netResp = normalizeNetworkLogResponse(
      {
        entries: [netEntry],
        total_captured: 1,
      },
      'h4'
    );
    expect(netResp?.hand_id).toBe('h4');
    expect(netResp?.entries).toHaveLength(1);

    expect(normalizeScreenshotResponse({ format: 'png' }, 'h1')).toBeNull();
    const shotResp = normalizeScreenshotResponse(
      {
        hand_id: 'h1',
        format: 'PNG',
        width: 1280,
        height: 720,
        data_b64: 'iVBORw0KGgo=',
      },
      'h1'
    );
    expect(shotResp).toEqual({
      hand_id: 'h1',
      format: 'png',
      mime_type: 'image/png',
      width: 1280,
      height: 720,
      byte_len: 8,
      data_b64: 'iVBORw0KGgo=',
    });

    expect(normalizePdfExportResponse({ mime_type: 'application/pdf' }, 'h1')).toBeNull();
    const pdfResp = normalizePdfExportResponse(
      {
        data_b64: btoa('%PDF-1.4\n%%EOF\n'),
      },
      'h2'
    );
    expect(pdfResp?.hand_id).toBe('h2');
    expect(pdfResp?.mime_type).toBe('application/pdf');
    expect(pdfResp?.byte_len).toBe(15);
  });

  test('simulated mode supports console/network filtering, clearing, PNG/JPEG/WebP screenshots, and PDF exports', async () => {
    const client = createDaemonClient();
    const events: DaemonEventDto[] = [];
    const unsubscribe = client.subscribeEvents((ev) => events.push(ev));

    // Console: full list + level filters + limit + clear
    const allConsole = await client.getConsoleLogs('h1');
    expect(allConsole.hand_id).toBe('h1');
    expect(allConsole.total_captured).toBe(5);
    expect(allConsole.entries).toHaveLength(5);

    const errConsole = await client.getConsoleLogs('h1', { level: 'error' });
    expect(errConsole.entries.length).toBe(2);
    expect(errConsole.entries.every((e) => e.level === 'error')).toBe(true);

    const warnConsole = await client.getConsoleLogs('h1', { level: 'warning' });
    expect(warnConsole.entries.length).toBe(1);
    expect(warnConsole.entries[0]?.level).toBe('warn');

    const limitedConsole = await client.getConsoleLogs('h1', { limit: 2 });
    expect(limitedConsole.entries).toHaveLength(2);
    expect(limitedConsole.total_captured).toBe(5);

    const clearedConsole = await client.getConsoleLogs('h1', { clear: true });
    expect(clearedConsole.entries).toHaveLength(5);
    const afterClearConsole = await client.getConsoleLogs('h1');
    expect(afterClearConsole.entries).toHaveLength(0);
    expect(afterClearConsole.total_captured).toBe(0);

    // Network: full list + status_min + url_contains + failed_only + limit + clear
    const allNet = await client.getNetworkLogs('h1');
    expect(allNet.hand_id).toBe('h1');
    expect(allNet.total_captured).toBe(6);
    expect(allNet.entries).toHaveLength(6);

    const statusMinNet = await client.getNetworkLogs('h1', { status_min: 400 });
    expect(statusMinNet.entries.length).toBe(2);
    expect(statusMinNet.entries.every((e) => (e.status ?? 0) >= 400)).toBe(true);

    const failedOnlyNet = await client.getNetworkLogs('h1', { failed_only: true });
    expect(failedOnlyNet.entries.length).toBe(2);
    expect(failedOnlyNet.entries.every((e) => e.failed)).toBe(true);

    const urlFilteredNet = await client.getNetworkLogs('h1', { url_contains: '/api/v2/session' });
    expect(urlFilteredNet.entries.length).toBe(2);
    expect(urlFilteredNet.entries.every((e) => e.url.includes('/api/v2/session'))).toBe(true);

    const limitedNet = await client.getNetworkLogs('h1', { limit: 3 });
    expect(limitedNet.entries).toHaveLength(3);

    await client.getNetworkLogs('h1', { clear: true });
    const afterClearNet = await client.getNetworkLogs('h1');
    expect(afterClearNet.entries).toHaveLength(0);
    expect(afterClearNet.total_captured).toBe(0);

    // Screenshot: PNG (1280x720 valid PNG magic bytes), full_page PNG, JPEG, WebP
    const pngShot = await client.captureScreenshot('h1', { format: 'png' });
    expect(pngShot.hand_id).toBe('h1');
    expect(pngShot.format).toBe('png');
    expect(pngShot.mime_type).toBe('image/png');
    expect(pngShot.width).toBe(1280);
    expect(pngShot.height).toBe(720);
    expect(pngShot.byte_len).toBeGreaterThan(100);
    const pngBinary = atob(pngShot.data_b64);
    expect(pngBinary.charCodeAt(0)).toBe(0x89);
    expect(pngBinary.slice(1, 4)).toBe('PNG');

    const fullPageShot = await client.captureScreenshot('h1', { full_page: true, format: 'png' });
    expect(fullPageShot.height).toBe(1440);

    const jpegShot = await client.captureScreenshot('h1', { format: 'jpeg', quality: 80 });
    expect(jpegShot.format).toBe('jpeg');
    expect(jpegShot.mime_type).toBe('image/jpeg');
    expect(jpegShot.byte_len).toBeGreaterThan(0);

    const webpShot = await client.captureScreenshot('h1', { format: 'webp', selector: '#main' });
    expect(webpShot.format).toBe('webp');
    expect(webpShot.mime_type).toBe('image/webp');
    expect(webpShot.width).toBe(640);
    expect(webpShot.height).toBe(360);

    // PDF export: valid %PDF-1.4 payload with portrait & landscape MediaBox
    const pdfRes = await client.capturePdf('h1', { print_background: true });
    expect(pdfRes.hand_id).toBe('h1');
    expect(pdfRes.mime_type).toBe('application/pdf');
    expect(pdfRes.byte_len).toBeGreaterThan(200);
    const decodedPdf = atob(pdfRes.data_b64);
    expect(decodedPdf.startsWith('%PDF-1.4')).toBe(true);
    expect(decodedPdf.trimEnd().endsWith('%%EOF')).toBe(true);
    expect(decodedPdf).toContain('MediaBox [0 0 612 792]');

    const landscapePdf = await client.capturePdf('h1', { landscape: true });
    expect(atob(landscapePdf.data_b64)).toContain('MediaBox [0 0 792 612]');

    unsubscribe();
    expect(events.some((ev) => ev.type === 'hand.screenshot_captured')).toBe(true);
    expect(events.some((ev) => ev.type === 'hand.pdf_exported')).toBe(true);

    // Reject invalid hand_id traversal attempts
    let badIdErr: Error | null = null;
    try {
      await client.getConsoleLogs('../escape');
    } catch (err) {
      badIdErr = err instanceof Error ? err : new Error(String(err));
    }
    expect(badIdErr).not.toBeNull();
  });

  test('live-http calls /v1/hands/{id}/console|network|screenshot|pdf with query params/bodies and propagates real HTTP errors without demo fallback', async () => {
    let failStatus: number | null = null;
    const { client, requests } = await connectClientToMockHttp((url, method, body) => {
      if (failStatus !== null) {
        return makeJsonResponse(
          {
            ok: false,
            data: null,
            error: {
              code: failStatus === 404 ? 'HAND_NOT_FOUND' : failStatus === 403 ? 'POLICY_DENIED' : 'INTERNAL',
              message: `Daemon failed with HTTP ${failStatus}`,
            },
          },
          failStatus
        );
      }
      if (url.includes('/v1/hands/h7/console') && method === 'GET') {
        return makeJsonResponse({
          ok: true,
          data: {
            hand_id: 'h7',
            entries: [
              {
                level: 'error',
                text: 'Live ReferenceError: token is not defined',
                timestamp_ms: 1700001000000,
                url: 'https://live.example.com/main.js',
                line: 91,
              },
            ],
            total_captured: 3,
          },
          error: null,
        });
      }
      if (url.includes('/v1/hands/h7/network') && method === 'GET') {
        return makeJsonResponse({
          ok: true,
          data: {
            hand_id: 'h7',
            entries: [
              {
                request_id: 'live-req-1',
                method: 'POST',
                url: 'https://live.example.com/api/orders',
                status: 502,
                mime_type: 'application/json',
                resource_type: 'Fetch',
                duration_ms: 412,
                failed: true,
                error_text: 'Bad Gateway',
                timestamp_ms: 1700001000500,
              },
            ],
            total_captured: 9,
          },
          error: null,
        });
      }
      if (url.endsWith('/v1/hands/h7/screenshot') && method === 'POST') {
        return makeJsonResponse({
          ok: true,
          data: {
            hand_id: 'h7',
            format: String(body?.format ?? 'png'),
            mime_type: 'image/png',
            width: 1440,
            height: 900,
            byte_len: 12,
            data_b64: btoa('fake-png-bin'),
          },
          error: null,
        });
      }
      if (url.endsWith('/v1/hands/h7/pdf') && method === 'POST') {
        return makeJsonResponse({
          ok: true,
          data: {
            hand_id: 'h7',
            mime_type: 'application/pdf',
            byte_len: 16,
            data_b64: btoa('%PDF-1.4\n%%EOF\n!'),
          },
          error: null,
        });
      }
      return makeJsonResponse({ ok: false, data: null, error: { message: 'Not found' } }, 404);
    });

    const consoleRes = await client.getConsoleLogs('h7', {
      level: 'error',
      limit: 25,
      clear: true,
    });
    expect(consoleRes.hand_id).toBe('h7');
    expect(consoleRes.total_captured).toBe(3);
    expect(consoleRes.entries[0]?.text).toBe('Live ReferenceError: token is not defined');

    const netRes = await client.getNetworkLogs('h7', {
      status_min: 400,
      url_contains: '/api/orders',
      failed_only: true,
      limit: 50,
      clear: true,
    });
    expect(netRes.hand_id).toBe('h7');
    expect(netRes.total_captured).toBe(9);
    expect(netRes.entries[0]?.status).toBe(502);
    expect(netRes.entries[0]?.failed).toBe(true);

    const shotRes = await client.captureScreenshot('h7', {
      full_page: true,
      format: 'png',
      quality: 90,
      selector: '#checkout',
    });
    expect(shotRes.width).toBe(1440);
    expect(shotRes.height).toBe(900);
    expect(shotRes.data_b64).toBe(btoa('fake-png-bin'));

    const pdfRes = await client.capturePdf('h7', {
      landscape: true,
      print_background: true,
      scale: 0.85,
      page_ranges: '1-2',
      prefer_css_page_size: false,
    });
    expect(pdfRes.mime_type).toBe('application/pdf');
    expect(pdfRes.byte_len).toBe(16);

    const consoleReq = requests.find((r) => r.url.includes('/v1/hands/h7/console'));
    expect(consoleReq?.method).toBe('GET');
    expect(consoleReq?.url).toContain('level=error');
    expect(consoleReq?.url).toContain('limit=25');
    expect(consoleReq?.url).toContain('clear=true');

    const netReq = requests.find((r) => r.url.includes('/v1/hands/h7/network'));
    expect(netReq?.method).toBe('GET');
    expect(netReq?.url).toContain('status_min=400');
    expect(netReq?.url).toContain('url_contains=%2Fapi%2Forders');
    expect(netReq?.url).toContain('failed_only=true');
    expect(netReq?.url).toContain('limit=50');
    expect(netReq?.url).toContain('clear=true');

    const shotReq = requests.find((r) => r.url.endsWith('/v1/hands/h7/screenshot'));
    expect(shotReq?.method).toBe('POST');
    expect(shotReq?.body).toEqual({
      full_page: true,
      format: 'png',
      quality: 90,
      selector: '#checkout',
    });

    const pdfReq = requests.find((r) => r.url.endsWith('/v1/hands/h7/pdf'));
    expect(pdfReq?.method).toBe('POST');
    expect(pdfReq?.body).toEqual({
      landscape: true,
      print_background: true,
      scale: 0.85,
      page_ranges: '1-2',
      prefer_css_page_size: false,
    });

    // Live HTTP 404 / 403 / 500 errors MUST propagate when connected (never fabricate fake demo logs/PNG/PDF)
    const emittedOnError: DaemonEventDto[] = [];
    const unsubscribe = client.subscribeEvents((ev) => emittedOnError.push(ev));
    try {
      failStatus = 404;
      await expect(client.getConsoleLogs('h-missing')).rejects.toThrow('Daemon failed with HTTP 404');
      await expect(client.getNetworkLogs('h-missing')).rejects.toThrow('Daemon failed with HTTP 404');
      await expect(client.captureScreenshot('h-missing', { format: 'png' })).rejects.toThrow(
        'Daemon failed with HTTP 404'
      );
      await expect(client.capturePdf('h-missing', { print_background: true })).rejects.toThrow(
        'Daemon failed with HTTP 404'
      );

      failStatus = 403;
      await expect(client.getConsoleLogs('h7')).rejects.toThrow('Daemon failed with HTTP 403');
      await expect(client.capturePdf('h7')).rejects.toThrow('Daemon failed with HTTP 403');

      failStatus = 500;
      await expect(client.getNetworkLogs('h7')).rejects.toThrow('Daemon failed with HTTP 500');
      await expect(client.captureScreenshot('h7')).rejects.toThrow('Daemon failed with HTTP 500');

      expect(emittedOnError).toHaveLength(0);
    } finally {
      unsubscribe();
    }
  });

  test('live-tauri invokes DevTools & Export commands, forwards bearerToken when configured, and propagates live IPC errors', async () => {
    let failBridge = false;
    const { client, calls } = await connectClientToMockTauri(async (cmd) => {
      if (failBridge) {
        throw new Error(`sahasrad API error (HTTP 404, HAND_NOT_FOUND): hand not found (${cmd})`);
      }
      if (cmd === 'get_hand_console_logs') {
        return {
          daemon_connected: true,
          ok: true,
          data: {
            hand_id: 'h3',
            entries: [{ level: 'warn', text: 'UDS warning', timestamp_ms: 1700002000000 }],
            total_captured: 1,
          },
        };
      }
      if (cmd === 'get_hand_network_logs') {
        return {
          daemon_connected: true,
          ok: true,
          data: {
            hand_id: 'h3',
            entries: [
              {
                request_id: 'uds-req-1',
                method: 'GET',
                url: 'https://uds.example.com/status',
                status: 200,
                duration_ms: 19,
                failed: false,
                timestamp_ms: 1700002000100,
              },
            ],
            total_captured: 1,
          },
        };
      }
      if (cmd === 'capture_hand_screenshot') {
        return {
          daemon_connected: true,
          ok: true,
          data: {
            hand_id: 'h3',
            format: 'png',
            mime_type: 'image/png',
            width: 1280,
            height: 720,
            byte_len: 7,
            data_b64: btoa('uds-png'),
          },
        };
      }
      if (cmd === 'capture_hand_pdf') {
        return {
          daemon_connected: true,
          ok: true,
          data: {
            hand_id: 'h3',
            mime_type: 'application/pdf',
            byte_len: 14,
            data_b64: btoa('%PDF-1.4\n%%EOF'),
          },
        };
      }
      throw new Error(`Unexpected command: ${cmd}`);
    });

    client.setConfig({ bearerToken: 'shs_live_rbac_token' });

    const c = await client.getConsoleLogs('h3', { level: 'warn' });
    expect(c.entries[0]?.text).toBe('UDS warning');
    const n = await client.getNetworkLogs('h3', { limit: 10 });
    expect(n.entries[0]?.request_id).toBe('uds-req-1');
    const s = await client.captureScreenshot('h3', { format: 'png' });
    expect(s.data_b64).toBe(btoa('uds-png'));
    const p = await client.capturePdf('h3', { print_background: true });
    expect(p.byte_len).toBe(14);

    const consoleCall = calls.find((call) => call.cmd === 'get_hand_console_logs');
    const netCall = calls.find((call) => call.cmd === 'get_hand_network_logs');
    const shotCall = calls.find((call) => call.cmd === 'capture_hand_screenshot');
    const pdfCall = calls.find((call) => call.cmd === 'capture_hand_pdf');
    expect(consoleCall?.args).toEqual({
      endpoint: null,
      handId: 'h3',
      query: { level: 'warn' },
      bearerToken: 'shs_live_rbac_token',
    });
    expect(netCall?.args).toEqual({
      endpoint: null,
      handId: 'h3',
      query: { limit: 10 },
      bearerToken: 'shs_live_rbac_token',
    });
    expect(shotCall?.args).toEqual({
      endpoint: null,
      handId: 'h3',
      payload: { format: 'png' },
      bearerToken: 'shs_live_rbac_token',
    });
    expect(pdfCall?.args).toEqual({
      endpoint: null,
      handId: 'h3',
      payload: { print_background: true },
      bearerToken: 'shs_live_rbac_token',
    });

    failBridge = true;
    await expect(client.getConsoleLogs('h3')).rejects.toThrow('HTTP 404');
    await expect(client.getNetworkLogs('h3')).rejects.toThrow('HTTP 404');
    await expect(client.captureScreenshot('h3', { format: 'png' })).rejects.toThrow('HTTP 404');
    await expect(client.capturePdf('h3')).rejects.toThrow('HTTP 404');
  });
});

describe('Issue #46 regressions — RBAC 401/403, live takeover/resume, proxy & migration DTOs, DAG nodes & errors', () => {
  test('fetchSnapshot(true) surfaces HTTP 403/401 from /v1/hands as auth/RBAC error instead of online', async () => {
    for (const status of [401, 403] as const) {
      globalThis.fetch = (async (input: string | URL | Request) => {
        const url =
          typeof input === 'string' ? input : input instanceof URL ? input.toString() : input.url;
        if (url.endsWith('/v1/health')) {
          return makeJsonResponse({
            ok: true,
            data: { status: 'ok', version: '1.3.4', pid: 42, uptime_secs: 10, driver: 'simulated' },
            error: null,
          });
        }
        if (url.endsWith('/v1/hands')) {
          return makeJsonResponse(
            {
              ok: false,
              data: null,
              error: {
                code: status === 401 ? 'UNAUTHORIZED' : 'POLICY_DENIED',
                message: `RBAC denied (${status})`,
              },
            },
            status
          );
        }
        return makeJsonResponse({ ok: false, data: null, error: { message: 'Forbidden' } }, status);
      }) as unknown as typeof fetch;

      const client = createDaemonClient({ baseUrl: 'http://127.0.0.1:47821', bearerToken: '' });
      const snap = await client.fetchSnapshot(true, INITIAL_DEMO_HANDS);

      expect(snap.daemonConnected).toBe(false);
      expect(snap.mode).toBe('live-http');
      expect(snap.hands).toEqual([]);
      expect(snap.fallbackReason).toContain(`HTTP ${status}`);
      expect(snap.fallbackReason).toContain('RBAC');
      expect(snap.authError).toBe(snap.fallbackReason);
      expect(client.daemonConnected).toBe(false);

      await expect(fetchLiveDaemonSnapshot(client.getConfig())).rejects.toThrow(`HTTP ${status}`);
    }
  });

  test('fetchSnapshot(true) in live-tauri surfaces RBAC 403 from list_hands and returns empty hands array when 0 live hands exist', async () => {
    setMockTauriInvoke(async (cmd) => {
      if (cmd === 'daemon_health') {
        return {
          daemon_connected: true,
          status: 'ok',
          daemon_version: '1.3.4',
          pid: 55,
          uptime_sec: 12,
          socket_path: '/tmp/sahasrad.sock',
          available_engines: ['full'],
          active_hands: 0,
          max_hands: 12,
          ram_budget: { used_mb: 0, limit_mb: 4096, ratio: 0, watermark: 'normal' },
          edition: 'community',
          driver: 'chromium',
        };
      }
      if (cmd === 'list_hands') {
        throw new Error('sahasrad API error (HTTP 403, POLICY_DENIED): missing bearer token');
      }
      throw new Error(`Unexpected command: ${cmd}`);
    });

    const rbacClient = createDaemonClient();
    const rbacSnap = await rbacClient.fetchSnapshot(true, INITIAL_DEMO_HANDS);
    expect(rbacSnap.daemonConnected).toBe(false);
    expect(rbacSnap.authError).toContain('HTTP 403');
    expect(rbacSnap.fallbackReason).toContain('missing bearer token');

    // Now test 0 live hands with valid auth: snapshot.hands must be [] (not demo hands) and driver preserved
    setMockTauriInvoke(async (cmd) => {
      if (cmd === 'daemon_health') {
        return {
          daemon_connected: true,
          status: 'ok',
          daemon_version: '1.3.4',
          pid: 55,
          uptime_sec: 12,
          socket_path: '/tmp/sahasrad.sock',
          available_engines: ['full'],
          active_hands: 0,
          max_hands: 12,
          ram_budget: { used_mb: 0, limit_mb: 4096, ratio: 0, watermark: 'normal' },
          edition: 'community',
          driver: 'chromium',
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
      throw new Error(`Unexpected command: ${cmd}`);
    });

    const emptyClient = createDaemonClient();
    const emptySnap = await emptyClient.fetchSnapshot(true, INITIAL_DEMO_HANDS);
    expect(emptySnap.daemonConnected).toBe(true);
    expect(emptySnap.authError).toBeNull();
    expect(emptySnap.fallbackReason).toBeNull();
    expect(emptySnap.hands).toEqual([]);
    expect(emptySnap.health.driver).toBe('chromium');
  });

  test('requestLiveTakeover and requestLiveResume normalize lowercase HandState and pause_reason in live-http mode', async () => {
    globalThis.fetch = (async (input: string | URL | Request, init?: RequestInit) => {
      const url =
        typeof input === 'string' ? input : input instanceof URL ? input.toString() : input.url;
      if (url.endsWith('/v1/hands/h1/takeover') && init?.method === 'POST') {
        return makeJsonResponse({
          ok: true,
          data: {
            hand_id: 'h1',
            state: 'paused',
            interaction_mode: 'takeover',
            takeover_token: 'tk_live_http_1',
            agent_queue_frozen: true,
            zero_restart: true,
            reason: 'Solve MFA',
            url: 'https://example.com/mfa',
          },
          error: null,
        });
      }
      if (url.endsWith('/v1/hands/h1/resume') && init?.method === 'POST') {
        return makeJsonResponse({
          ok: true,
          data: {
            hand_id: 'h1',
            previous_state: 'hibernated',
            state: 'running',
            interaction_mode: 'observe',
            url: 'https://example.com/dashboard',
            snapshot_rev: 9,
            human_note: 'Woke from Control Deck',
            agent_queue_frozen: false,
          },
          error: null,
        });
      }
      return makeJsonResponse({ ok: false, data: null, error: { message: 'Not found' } }, 404);
    }) as unknown as typeof fetch;

    const cfg = { baseUrl: 'http://127.0.0.1:47821', bearerToken: '' };
    const takeover = await requestLiveTakeover(cfg, 'h1', 'Solve MFA');
    expect(takeover).toEqual({
      hand_id: 'h1',
      state: 'Paused',
      pause_reason: 'Takeover',
      takeover_token: 'tk_live_http_1',
      agent_queue_frozen: true,
      zero_restart: true,
    });

    const resumed = await requestLiveResume(cfg, 'h1', 'Woke from Control Deck', true);
    expect(resumed).toEqual({
      hand_id: 'h1',
      previous_state: 'Hibernated',
      state: 'Running',
      url: 'https://example.com/dashboard',
      snapshot_rev: 9,
      human_note: 'Woke from Control Deck',
    });
  });

  test('resumeHand propagates daemon errors when connected (used by handleWakeHand)', async () => {
    const { client } = await connectClientToMockHttp((url, method) => {
      if (url.endsWith('/v1/hands/h8/resume') && method === 'POST') {
        return makeJsonResponse(
          { ok: false, data: null, error: { code: 'HAND_NOT_FOUND', message: 'hand h8 missing' } },
          404
        );
      }
      return makeJsonResponse({ ok: false, data: null, error: { message: 'Not found' } }, 404);
    });

    await expect(client.resumeHand('h8', 'wake', true)).rejects.toThrow('hand h8 missing');
  });

  test('toggleEnclaveProxy sends StartProxyRequest fields and normalizeEnclaveProxyStatus reads requests_allowed/requests_blocked', async () => {
    const { client, requests } = await connectClientToMockHttp((url, method) => {
      if (url.endsWith('/v1/enclaves/research/proxy/start') && method === 'POST') {
        return makeJsonResponse({
          ok: true,
          data: {
            enclave: 'research',
            running: true,
            listen_addr: '127.0.0.1:50123',
            routing_mode: 'direct',
            fail_closed: true,
            upstream_configured: false,
            upstream_healthy: true,
            requests_allowed: 412,
            requests_blocked: 19,
            fail_closed_blocks: 3,
            active_tunnels: 2,
          },
          error: null,
        });
      }
      return makeJsonResponse({ ok: false, data: null, error: { message: 'Not found' } }, 404);
    });

    const directStatus = await client.toggleEnclaveProxy('research', true, {
      failClosed: true,
    });
    expect(directStatus.allowed_requests).toBe(412);
    expect(directStatus.blocked_requests).toBe(19);
    expect(requests.at(-1)?.body).toEqual({
      routing_mode: 'direct',
      strict_isolation: true,
    });

    await client.toggleEnclaveProxy('research', true, {
      upstreamUrl: 'http://127.0.0.1:8899',
      failClosed: false,
    });
    expect(requests.at(-1)?.body).toEqual({
      routing_mode: 'proxy',
      upstream_endpoint: 'http://127.0.0.1:8899',
    });

    // Direct normalizer check for both sahasrad canonical keys and legacy keys
    const canonical = normalizeEnclaveProxyStatus(
      {
        enclave: 'work',
        running: true,
        requests_allowed: 77,
        requests_blocked: 5,
      },
      'work'
    );
    expect(canonical?.allowed_requests).toBe(77);
    expect(canonical?.blocked_requests).toBe(5);

    const legacy = normalizeEnclaveProxyStatus(
      {
        enclave: 'work',
        running: true,
        allowed_requests: 33,
        blocked_requests: 2,
      },
      'work'
    );
    expect(legacy?.allowed_requests).toBe(33);
    expect(legacy?.blocked_requests).toBe(2);
  });

  test('buildDefaultDeskDagNodes creates valid flat nodes and startDagRun propagates HTTP 4xx/5xx & Tauri errors when connected', async () => {
    const defaultNodes = buildDefaultDeskDagNodes('release-v2', 'staging');
    expect(defaultNodes.length).toBeGreaterThanOrEqual(3);
    expect(defaultNodes[0]).toMatchObject({
      id: 'browser-preflight',
      kind: 'browser',
      enclave: 'staging',
      depends_on: [],
    });
    expect(defaultNodes[0]?.url).toMatch(/^https:\/\//);
    expect(defaultNodes[1]).toMatchObject({
      id: 'operator-approval-gate',
      kind: 'approval',
      depends_on: ['browser-preflight'],
    });
    expect(defaultNodes[1]?.prompt).toContain('release-v2');

    // live-http: HTTP 400 propagates instead of fabricating a local demo DAG
    const { client: httpClient } = await connectClientToMockHttp((url, method) => {
      if (url.endsWith('/v1/dags/runs') && method === 'POST') {
        return makeJsonResponse(
          {
            ok: false,
            data: null,
            error: { code: 'INVALID_CONFIG', message: 'missing field `nodes`' },
          },
          400
        );
      }
      return makeJsonResponse({ ok: false, data: null, error: { message: 'Not found' } }, 404);
    });
    await expect(
      httpClient.startDagRun({ workflow_name: 'bad-dag', enclave: 'staging' })
    ).rejects.toThrow('missing field `nodes`');

    // live-tauri: daemon error propagates instead of fabricating a local demo DAG
    const { client: tauriClient } = await connectClientToMockTauri(async (cmd) => {
      if (cmd === 'start_dag_run') {
        throw new Error('sahasrad API error (HTTP 400, INVALID_CONFIG): nodes must not be empty');
      }
      throw new Error(`Unexpected command: ${cmd}`);
    });
    await expect(
      tauriClient.startDagRun({ workflow_name: 'bad-tauri-dag', enclave: 'staging' })
    ).rejects.toThrow('nodes must not be empty');
  });

  test('normalizeMigrationReport reads sahasrad local_storage_migrated and non_migratable_items aliases', () => {
    const liveReport = normalizeMigrationReport(
      {
        hand_id: 'h2',
        from_mode: 'full',
        to_mode: 'eco',
        from_engine: 'chromium',
        to_engine: 'native_http_eco',
        url: 'https://example.com/cart',
        url_preserved: true,
        cookies_migrated: 14,
        local_storage_migrated: 9,
        duration_ms: 85,
        warnings: ['IndexedDB not migrated'],
        non_migratable_items: ['indexeddb', 'service_worker'],
      },
      'h2',
      'eco'
    );
    expect(liveReport).not.toBeNull();
    expect(liveReport?.local_storage_keys_migrated).toBe(9);
    expect(liveReport?.degradations).toEqual(['indexeddb', 'service_worker']);

    const canonicalReport = normalizeMigrationReport(
      {
        hand_id: 'h2',
        local_storage_keys_migrated: 12,
        local_storage_migrated: 4,
        degradations: ['webgl_context'],
        non_migratable_items: ['indexeddb'],
      },
      'h2',
      'eco'
    );
    expect(canonicalReport?.local_storage_keys_migrated).toBe(12);
    expect(canonicalReport?.degradations).toEqual(['webgl_context']);
  });
});
