import { describe, expect, test } from 'bun:test';
import {
  ERROR_CODES, SahasraClient, type ExecuteRequest, type ExecutionProgress,
} from '../src/index.ts';

const handle = '@h1:e1';
const operation = 'save_42-A';
const progress: ExecutionProgress = {
  operation_id: operation, outcome: 'confirmed', completed_steps: 4, evidence: 'receipt_text',
};
const request: ExecuteRequest = {
  actions: [
    { kind: 'fill', handle, text: 'Alice' },
    { kind: 'fill_digits', handle, text: '1234' },
    { kind: 'wait_for_value', handle, text: '12 34', stable_ms: 70, timeout_ms: 3000 },
    { kind: 'pointer_click', handle, button: 'left', modifiers: ['Ctrl', 'Shift'] },
  ],
  operation_id: operation, if_url: 'https://example.test', if_rev: 5, if_tab_id: 'tab-2',
  expect_text: 'Saved', expect_timeout_ms: 500, return_diff: true, expected_rev: 0,
  include_iframes: true, include_text: false,
};

function client(fetch: typeof globalThis.fetch): SahasraClient {
  return new SahasraClient({ baseUrl: 'http://localhost:8080', fetch });
}

describe('guarded browser execution', () => {
  test('one write including the diff and a subsequent explicit read-only status lookup', async () => {
    const calls: string[] = [];
    const api = client(async (url, init) => {
      const path = new URL(String(url)).pathname;
      calls.push(`${init?.method} ${path}`);
      if (init?.method === 'GET') return Response.json({ ok: true, data: progress });
      expect(init?.redirect).toBe('error');
      expect(JSON.parse(String(init?.body))).toEqual(request);
      return Response.json({ ok: true, data: {
        hand_id: 'h1', applied: 4, snapshot_rev: 6, url: request.if_url,
        execution: progress, diff: 'Saved',
      } });
    });
    const result = await api.execute('named Hand', request);
    expect(result.execution).toEqual(progress);
    expect(result.diff).toBe('Saved');
    expect(await api.getOperation('named Hand', operation)).toEqual(progress);
    expect(calls).toEqual([
      'POST /v1/hands/named%20Hand/execute', 'GET /v1/hands/named%20Hand/operations/save_42-A',
    ]);
  });

  test('structured diff is returned in the same response', async () => {
    const snapshot = {
      hand_id: 'h1', rev: 6, url: request.if_url, title: 'Saved', mode: 'diff',
      changed: true, text: 'Saved', nodes: [], removed_handles: [],
    };
    const api = client(async (_, init) => {
      expect(JSON.parse(String(init?.body)).return_snapshot).toBe(true);
      return Response.json({ ok: true, data: {
        hand_id: 'h1', applied: 4, snapshot_rev: 6, url: request.if_url, execution: progress,
        diff: 'Saved', snapshot,
      } });
    });
    const result = await api.execute('h1', { ...request, return_snapshot: true });
    expect(result.snapshot).toEqual(snapshot);
    expect(result.diff).toBe('Saved');
    await expect(api.execute('h1', { ...request, return_snapshot: true, return_diff: false }))
      .rejects.toMatchObject({ code: 'INVALID_CONFIG' });
  });

  test('partial progress and daemon errors survive without write replay', async () => {
    for (const code of ['PRECONDITION_FAILED', 'CONFIRMATION_FAILED', 'OPERATION_CONFLICT',
      'OPERATION_NOT_FOUND', 'VALUE_MISMATCH']) expect(ERROR_CODES).toContain(code);
    const execution: ExecutionProgress = {
      operation_id: operation, outcome: 'partial', completed_steps: 1, failed_step: 2,
      error_code: 'VALUE_MISMATCH',
    };
    let attempts = 0;
    const api = client(async () => {
      attempts++;
      return Response.json({ ok: false, error: {
        code: 'VALUE_MISMATCH', message: 'Control changed', retryable: false, execution,
      } }, { status: 409 });
    });
    await expect(api.execute('h1', request)).rejects.toMatchObject({
      code: 'VALUE_MISMATCH', execution, retryable: false,
    });
    expect(attempts).toBe(1);
  });

  test('unavailable or uncertain execute never falls back to the legacy endpoint', async () => {
    for (const respond of [
      () => new Response('old daemon', { status: 404 }),
      () => new Response('Proxy failure', { status: 503 }),
      () => { throw new Error('socket closed'); },
      () => Response.json({ ok: true, data: { hand_id: 'h1', applied: 4 } }),
      () => Response.json({ ok: true, data: { execution: { ...progress, operation_id: 'other' } } }),
    ]) {
      let attempts = 0;
      const api = client(async () => { attempts++; return respond(); });
      await expect(api.execute('h1', request)).rejects.toMatchObject({ retryable: false });
      expect(attempts).toBe(1);
    }
  });

  test('invalid controls and legacy route guard downgrades are rejected before dispatch', async () => {
    let attempts = 0;
    const api = client(async () => { attempts++; throw new Error('unexpected dispatch'); });
    for (const step of [
      { kind: 'pointer_click', handle, button: 'middle', modifiers: ['Alt'] },
      { kind: 'pointer_click', handle, modifiers: ['Meta', 'Meta'] },
      { kind: 'click', handle, button: 'right' },
      { kind: 'click', handle, if_rev: 7 },
      { kind: 'fill', handle, text: '123', normalization: 'digits' },
      { kind: 'fill_digits', handle, text: '１２３' },
      { kind: 'wait_for_value', handle, text: '', timeout_ms: 100, stable_ms: 100 },
    ]) {
      const bad = { actions: [step] } as ExecuteRequest;
      await expect(api.execute('h1', bad)).rejects.toMatchObject({ code: 'INVALID_CONFIG' });
    }
    await expect(api.act('h1', request)).rejects.toMatchObject({ code: 'INVALID_CONFIG' });
    await expect(api.batch('h1', request)).rejects.toMatchObject({ code: 'INVALID_CONFIG' });
    await expect(api.execute('h1', { ...request, if_rev: 0 })).rejects.toMatchObject({ code: 'INVALID_CONFIG' });
    await expect(api.getOperation('h1', '../x')).rejects.toMatchObject({ code: 'INVALID_CONFIG' });
    await expect(api.getOperation('..', operation)).rejects.toMatchObject({ code: 'INVALID_CONFIG' });
    expect(attempts).toBe(0);
  });
});
