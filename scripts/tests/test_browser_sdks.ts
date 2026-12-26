// Invoked only by test_browser_sdks.py with its isolated socket and loopback page.
import {
  SahasraApiError, SahasraClient, type ExecuteRequest, type ExecutionProgress, type SnapshotResponse,
} from '../../sdk/typescript/src/index.ts';

function check(value: unknown, message: string): asserts value {
  if (!value) throw new Error(message);
}

function sameProgress(a: ExecutionProgress, b: ExecutionProgress): boolean {
  const keys = Object.keys(a) as (keyof ExecutionProgress)[];
  return keys.length === Object.keys(b).length && keys.every(key => a[key] === b[key]);
}

function handle(snapshot: SnapshotResponse, name: string): string {
  const hits = snapshot.nodes.filter(node => node.name === name);
  check(hits.length === 1 && hits[0], `Expected a unique ${name}: ${snapshot.text}`);
  return hits[0].handle;
}

const [, , socketPath, url] = process.argv;
check(socketPath && socketPath.startsWith('/tmp/sh-sdk-') && socketPath === process.env.SAHASRA_SOCKET,
  'Use the isolated Python test runner');
check(url && /^http:\/\/127\.0\.0\.1:\d+\/fixture$/.test(url), 'Only the loopback test page is supported');

const client = new SahasraClient({ socketPath, timeoutMs: 15000 });
const hand = await client.createHand({
  name: 'typescript', url, engine: 'chromium', engine_mode: 'full', interaction_mode: 'headless',
});
const id = hand.hand_id;
const operationId = 'typescript-save';

async function rejected(req: ExecuteRequest, code: string, expected?: Partial<ExecutionProgress>) {
  try {
    await client.execute(id, req);
  } catch (error) {
    if (!(error instanceof SahasraApiError) || error.code !== code || error.retryable) throw error;
    if (expected) {
      check(error.execution && error.execution.error_code === code, 'Missing error progress');
      const record = await client.getOperation(id, req.operation_id!);
      check(sameProgress(record, error.execution), 'Operation journal diverged');
      for (const key of Object.keys(expected) as (keyof ExecutionProgress)[]) {
        check(expected[key] === record[key], `Unexpected progress.${key}: ${record[key]}`);
      }
    }
    return;
  }
  throw new Error(`Expected ${code} without replay`);
}

try {
  check(hand.pid && hand.engine === 'chromium', 'A real Chromium process is required');
  const tab = (await client.listTabs(id)).active_tab_id;
  const before = await client.snapshot(id, { include_text: true });
  check(tab && before.rev > 0, 'Expected a real tab and revision');
  const phone = handle(before, 'Phone');
  const save = handle(before, 'Save');
  check(before.nodes.find(n => n.name === 'Consent')?.states?.checked === false, 'Missing initial checkbox state');
  const result = await client.execute(id, {
    operation_id: operationId, if_rev: before.rev, if_tab_id: tab, if_url: url,
    expect_text: 'Local receipt accepted', expect_timeout_ms: 1500, return_diff: true,
    return_snapshot: true, expected_rev: before.rev, include_text: true,
    actions: [
      { kind: 'fill_digits', handle: phone, text: '001234' },
      { kind: 'wait_for_value', handle: phone, text: '001-234', stable_ms: 50 },
      { kind: 'check', handle: handle(before, 'Consent') },
      { kind: 'pointer_click', handle: save, button: 'left', modifiers: ['Shift'] },
    ],
  });
  check(result.execution.outcome === 'confirmed' && result.execution.evidence === 'receipt_text'
    && result.execution.completed_steps === 4, 'Missing receipt evidence');
  check(result.snapshot && result.snapshot.rev > before.rev && result.snapshot.rev === result.snapshot_rev
    && result.snapshot.text === result.diff && result.diff.includes('Local receipt accepted'),
    'Missing structured receipt diff');
  check(result.snapshot.nodes.find(n => n.name === 'Consent')?.states?.checked === true, 'Missing checked state in diff');
  check(sameProgress(await client.getOperation(id, operationId), result.execution),
    'Missing recorded receipt');
  await rejected({ operation_id: operationId, actions: [{ kind: 'click', handle: save }] }, 'OPERATION_CONFLICT');
  for (const guard of [
    { if_rev: before.rev }, { if_tab_id: 'inactive-tab' }, { if_url: url + '?different' },
    { dispatch_before_unix_ms: 1 },
    { expect_text: 'Local receipt accepted' },
  ]) {
    await rejected({
      operation_id: 'typescript-stale-' + Object.keys(guard)[0], actions: [{ kind: 'click', handle: save }], ...guard,
    }, 'PRECONDITION_FAILED', { outcome: 'not_started', completed_steps: 0, failed_step: undefined });
  }

  const current = await client.snapshot(id, { include_text: true });
  handle(current, 'Events shift');
  await rejected({
    operation_id: 'typescript-prefix', if_rev: current.rev,
    actions: [
      { kind: 'pointer_click', handle: handle(current, 'Save'), button: 'right' },
      { kind: 'fill', handle: handle(current, 'Phone'), text: '654321' },
      { kind: 'click', handle: handle(current, 'Save') },
    ],
  }, 'VALUE_MISMATCH', { outcome: 'partial', completed_steps: 1, failed_step: 2 });

  const after = await client.snapshot(id, { include_text: true });
  handle(after, 'Events shift right');
  const value = await client.execute(id, {
    operation_id: 'typescript-value', if_rev: after.rev,
    actions: [
      { kind: 'pointer_click', handle: handle(after, 'Save'), button: 'middle' },
      { kind: 'wait_for_value', handle: handle(after, 'Phone'), text: '654-321', stable_ms: 50 },
    ],
  });
  check(value.execution.outcome === 'confirmed' && value.execution.evidence === 'value', 'Expected value evidence');
  const final = await client.snapshot(id);
  handle(final, 'Events shift right middle');
  await rejected({
    operation_id: 'typescript-missing-receipt', expect_text: 'Never shown', expect_timeout_ms: 100,
    actions: [{ kind: 'focus', handle: handle(final, 'Phone') }],
  }, 'CONFIRMATION_FAILED', { outcome: 'partial', completed_steps: 1, failed_step: undefined });
  try {
    await client.getOperation(id, 'typescript-missing');
    throw new Error('Unknown operation unexpectedly returned a record');
  } catch (error) {
    if (!(error instanceof SahasraApiError) || error.code !== 'OPERATION_NOT_FOUND' || error.httpStatus !== 404) {
      throw error;
    }
  }
} finally {
  await client.deleteHand(id);
}
check((await client.getOperation(id, operationId)).evidence === 'receipt_text', 'Lost record after closing Hand');
console.log('PASS typescript guarded receipt, stale revision/tab/URL, duplicate, partial prefix, pointer events, missing evidence, journal');
