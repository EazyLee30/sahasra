/** Test the 11 P0 browser contracts through the real stdio process and daemon.
 * See browser-p0/fixture.ts for the independent page and server assertions. */
import { browserBuild } from './browser-build.ts';
import { mkdirSync, mkdtempSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { dirname, join, resolve } from 'node:path';
import { bundleReact, startCases } from './browser-p0/fixture.ts';
import { extractToolText, type McpStdioClient, type McpToolCallResult } from './mcp_client.ts';
import { parseSahasraHandle, SahasraTestDaemon } from './runner.ts';

type Args = Record<string, unknown>;
type Progress = {
  operation_id?: string; outcome: string; completed_steps: number; failed_step?: number;
  evidence?: string; error_code?: string;
};
type Reply = {
  hand_id: string; snapshot: string; rev: number; diff?: string; snapshot_rev?: number;
  active_tab_id?: string; code?: string; execution?: Progress;
};
type Page = ReturnType<ReturnType<typeof startCases>['page']>;
type Result = { id: number; scenario: string; iteration: number; passed: boolean; reason?: string };
const root = decodeURIComponent(new URL('../../', import.meta.url).pathname);
const button = '<button id="t" aria-label="Target">Save</button>';
const toggle = '<button id="t" role="switch" aria-label="Target" aria-checked="false">Notify</button>';
const tel = '<input id="t" type="tel" aria-label="Target">';
const format = "target().oninput = e => { e.target.value = e.target.value.replace(/^([0-9]{3})([0-9]{3})$/, '$1-$2'); };";
const react = '<div id="root"></div><script src="/react.js"></script><button>Blur</button>';
const id = () => crypto.randomUUID();

function check(condition: unknown, message: string): asserts condition {
  if (!condition) throw new Error(message);
}

function session(mcp: McpStdioClient, hand_id: string) {
  async function call(name: string, args: Args, failure?: string): Promise<Reply> {
    const response = await mcp.request<McpToolCallResult>(
      'tools/call', { name, arguments: { hand_id, ...args } }, 8_000,
    );
    const result = JSON.parse(extractToolText(response)) as Reply;
    check(failure ? response.isError && result.code === failure : !response.isError,
      name + ' expected ' + (failure ?? 'success') + ', got ' + (result.code ?? 'success'));
    return result;
  }
  const snap = () => call('hand_snapshot', { include_text: true });
  const act = (args: Args, failure?: string) => call('hand_act', args, failure);
  const batch = (steps: Args[], options: Args, failure?: string) =>
    call('hand_batch', { steps, ...options }, failure);
  const status = async (operation_id: string) =>
    await call('hand_inspect', { kind: 'operation', operation_id }) as unknown as Progress;
  async function open(p: Page) {
    await call('hand_navigate', { url: p.url });
    await p.observe();
    const { snapshot, rev } = await snap();
    function ref(label = 'Target') {
      const handle = parseSahasraHandle(snapshot, label);
      check(handle, 'No handle for ' + label);
      return handle;
    }
    return { ...p, snapshot, rev, ref };
  }
  return { call, snap, act, batch, status, open };
}

async function suite(
  mcp: McpStdioClient, hand: string, fixture: ReturnType<typeof startCases>,
  upload: string, iteration: number, rows: Result[],
) {
  const { call, snap, act, batch, status, open } = session(mcp, hand);
  type OpenPage = Awaited<ReturnType<typeof open>>;
  async function probe(number: number, scenario: string, p: Page, run: (page: OpenPage) => Promise<void>) {
    const row: Result = { id: number, iteration, scenario, passed: false };
    try {
      await run(await open(p));
      row.passed = true;
    } catch (e) {
      row.reason = String(e).slice(0, 350);
    } finally {
      p.dispose();
    }
    rows.push(row);
    console.log(row.passed ? 'ok' : 'FAIL', number, scenario, row.reason ?? '');
  }

  const { page } = fixture;
  await probe(18, 'aria-read', page(toggle, "target().onclick = () => target().setAttribute('aria-checked', 'true');"), async p => {
    const r = await act({ action: 'click', ref: p.ref(), return_diff: true, expected_rev: p.rev, include_text: true });
    const state = await p.observe();
    check(state.checked === 'true' && state.clicks === 1, 'Switch was not changed exactly once');
    check(r.diff?.includes(p.ref()) && r.diff.includes('checked') && r.snapshot_rev !== p.rev,
      'Change missing from diff or handle changed');
  });
  await probe(29, 'mask', page(tel, format), async p => {
    const opts = { action: 'fill', ref: p.ref(), text: '123456' };
    const operation_id = id();
    const mismatch = await act({ ...opts, operation_id }, 'VALUE_MISMATCH');
    const journal = await status(operation_id);
    check(journal.outcome === 'dispatched' && journal.completed_steps === 0 && journal.failed_step === 1,
      'The page saw input, but the operation was reported as unexecuted or confirmed');
    check(!JSON.stringify(mismatch).includes('123456'), 'Input leaked into error');
    const before = await p.observe();
    check(before.value === '123-456', 'Unexpected formatter result');
    await act({ ...opts, normalization: 'digits', text: '987654' });
    check((await p.observe()).value === '987-654', 'Explicit normalization failed');
  });
  await probe(30, 'maxlength', page('<input id="t" maxlength="3" aria-label="Target" value="old">'), async p => {
    const operation_id = id();
    await act({ action: 'fill', ref: p.ref(), text: '中文录入', operation_id }, 'TARGET_NOT_ACTIONABLE');
    const journal = await status(operation_id);
    check(journal.outcome === 'not_started' && journal.completed_steps === 0 && journal.failed_step === 1,
      'A preflight rejection must not be reported as a dispatched edit');
    const state = await p.observe();
    check(state.value === 'old' && state.inputs === 0 && state.changes === 0, 'A truncated edit escaped');
  });
  for (const rollback of [true, false]) {
    await probe(33, rollback ? 'react-rollback' : 'react-commit', page(react, 'window.rollback = ' + rollback), async p => {
      const operation_id = id();
      const r = await batch([
        { action: 'fill', ref: p.ref(), text: '上海' },
        { action: 'click', ref: p.ref('Blur') },
        { action: 'wait_for_value', text: '上海', ref: p.ref(), stable_ms: 180, timeout_ms: 550 },
      ], { operation_id }, rollback ? 'CONFIRMATION_FAILED' : undefined);
      const state = await p.observe();
      const expected = rollback ? 'old' : '上海';
      check(state.value === expected && state.react === expected && state.inputs > 0, 'Browser and React disagree');
      const outcome = await status(operation_id);
      check(r.execution?.outcome === outcome.outcome, 'Journal disagrees');
      if (rollback) {
        check(outcome.outcome === 'partial' && outcome.completed_steps === 2 && outcome.failed_step === 3,
          'Rollback reported as success or prefix lost');
      } else {
        check(outcome.outcome === 'confirmed' && outcome.evidence === 'value', 'Missing value evidence');
      }
    });
  }
  for (const header of ['<tr><th>Task</th><th>Status</th></tr>', '']) {
    const table = '<table>' + header + '<tr><td>Alpha</td><td>Pending</td></tr><tr><td>Beta</td><td id="t">Pending</td></tr></table>';
    await probe(36, header ? 'table-repeat' : 'table-repeat-headerless', page(table + '<button id="change">Update</button>',
      "document.querySelector('#change').onclick = () => target().textContent = 'Approved';"), async p => {
      const repeated = p.snapshot.split('\n').filter(line => line.includes('"Pending"'));
      check(repeated.length === 2 && repeated[0] !== repeated[1], 'Equal cell text was conflated: ' + p.snapshot);
      check((await snap()).rev === p.rev, 'Repeated values made the snapshot unstable');
      const r = await act({ action: 'click', ref: p.ref('Update'), return_diff: true, expected_rev: p.rev, include_text: true });
      const second = repeated[1]?.split(' ')[0];
      check(second && r.diff?.includes(second) && r.diff.includes('Approved') && !r.diff.includes('Pending'),
        'Changed cell lost its identity or the other row appeared in the diff: ' + r.diff);
    });
  }
  await probe(38, 'hidden-file', page(`<input id="t" type="file" accept=".txt" hidden aria-label="Target">
      <button onclick="document.getElementById('t').click()">Choose file</button>`), async p => {
    await act({ action: 'upload', ref: p.ref(), files: [upload], if_rev: p.rev });
    const state = await p.observe(s => s.bytes !== undefined);
    check(state.filename === 'probe.txt' && state.bytes === 'local fixture only' && state.changes === 1, 'Upload content or event count mismatch');
  });
  await probe(51, 'contextmenu', page(button), async p => {
    await act({ action: 'click', ref: p.ref(), button: 'right' });
    const state = await p.observe();
    check(state.right === 1 && state.clicks === 0, 'Right click fell back to ordinary click');
  });
  await probe(52, 'shift-click', page(button), async p => {
    const click = { action: 'click', ref: p.ref() };
    for (const invalid of [{ button: 'extra' }, { modifiers: ['Shift','shift'] },
      { modifiers: 'shift' }, { button: 'right', modifiers: ['Ctrl'] }, { offset: [4, 4] }]) {
      await batch([click, { ...click, ...invalid }], {}, 'INVALID_PARAMS');
    }
    check((await p.observe()).clicks === 0, 'Malformed batch was partially dispatched');
    await act({ ...click, modifiers: ['Shift'] });
    const state = await p.observe();
    check(state.clicks === 1 && state.shift === 1, 'Shift was lost');
  });
  await probe(54, 'rev-guard', page(button), async p => {
    const click = { action: 'click', ref: p.ref() };
    const tabs = await call('hand_inspect', { kind: 'tabs' });
    check(tabs.active_tab_id, 'Missing active tab');
    for (const invalid of [{ if_rev: p.rev - 1 }, { if_tab_id: 'wrong' }, { if_url: p.url + '#wrong' }]) {
      const operation_id = id();
      const failure = await act({ ...click, operation_id, ...invalid }, 'PRECONDITION_FAILED');
      check(failure.execution?.outcome === 'not_started' && (await status(operation_id)).completed_steps === 0,
        'Guard did not identify the unexecuted attempt');
    }
    check((await p.observe()).clicks === 0, 'Guard let a stale write through');
    await act({ ...click, if_rev: p.rev, if_url: p.url, if_tab_id: tabs.active_tab_id,
      expected_rev: p.rev - 1, return_diff: true });
    check((await p.observe()).clicks === 1, 'Valid guard incorrectly rejected an older diff cursor');
  });
  await probe(54, 'same-label replacement', page(button + '<button id="swap">Swap</button>',
    "document.querySelector('#swap').onclick = () => target().replaceWith(target().cloneNode(true));"), async p => {
    await act({ action: 'click', ref: p.ref('Swap') });
    await act({ action: 'click', ref: p.ref(), if_rev: p.rev }, 'PRECONDITION_FAILED');
    const after = await snap();
    check(after.rev > p.rev && parseSahasraHandle(after.snapshot, 'Target') !== p.ref(), 'Replacement retained its old identity');
    await act({ action: 'click', ref: p.ref(), if_rev: p.rev }, 'PRECONDITION_FAILED');
    check((await p.observe()).clicks === 0, 'Replacement got the guarded event');
  });
  await probe(54, 'refresh-after-remount', page(button + '<button id="swap">Swap</button>',
    "document.querySelector('#swap').onclick = () => target().replaceWith(target().cloneNode(true));"), async p => {
    await act({ action: 'click', ref: p.ref('Swap') });
    const refreshed = await snap();
    check(refreshed.rev > p.rev, 'An intervening snapshot kept the stale revision alive');
    await act({ action: 'click', ref: p.ref(), if_rev: p.rev }, 'PRECONDITION_FAILED');
    check((await p.observe()).clicks === 0, 'Replacement received a stale write after refresh');
  });
  await probe(55, 'partial-prefix', page(button + '<button disabled>Stop</button>'), async p => {
    const steps = [{ action:'click', ref:p.ref() }, { action:'click', ref:p.ref('Stop') }];
    const operation_id = id();
    const r = await batch(steps, { operation_id }, 'TARGET_NOT_ACTIONABLE');
    const saved = await status(operation_id);
    check(r.execution?.completed_steps === 1 && saved.outcome === 'partial' && saved.failed_step === 2,
      'Incorrect completed prefix or failure index');
    await batch(steps, { operation_id }, 'OPERATION_CONFLICT');
    check((await p.observe()).clicks === 1, 'Retry duplicated a write');
  });
  await probe(56, 'delayed-diff', page(button + '<output>Pending</output>', 'target().onclick = save;'), async p => {
    const operation_id = id();
    const opts = { action: 'click', ref: p.ref(), operation_id, expect_text: p.receipt, return_diff: true,
      expect_timeout_ms: 2_000, if_rev: p.rev, expected_rev: p.rev };
    const r = await act(opts);
    check(r.diff?.includes(p.receipt) && r.execution?.evidence === 'receipt_text', 'New receipt missing from first observation');
    check((await status(operation_id)).outcome === 'confirmed', 'Missing receipt evidence');
    await act(opts, 'OPERATION_CONFLICT');
    await act({ ...opts, operation_id: id(), if_rev: r.snapshot_rev }, 'PRECONDITION_FAILED');
    check((await p.observe()).saved === p.receipt && p.writes() === 1, 'Receipt reused or write duplicated');
    await call('hand_navigate', { url: p.read });
    check((await snap()).snapshot.includes('Number of writes 1'), 'Independent server read disagrees');
  });
}

async function main() {
  const trials = Number(process.env.TRIALS ?? '3');
  check(Number.isSafeInteger(trials) && trials > 0, 'TRIALS must be a positive integer');
  const { bins, metadata } = await browserBuild(root);
  const tmp = mkdtempSync(join(tmpdir(), 'sahasra-p0-'));
  const rows: Result[] = [];
  try {
    const upload = join(tmp, 'probe.txt');
    writeFileSync(upload, 'local fixture only');
    const js = await bundleReact(tmp, process.env.REACT_DIR ?? join(root, 'apps/sahasra-desk/node_modules'));
    const fixture = startCases(js);
    try {
      const daemon = await SahasraTestDaemon.start(bins);
      try {
        const mcp = daemon.spawnMcp();
        try {
          await mcp.initialize();
          const { hand_id } = JSON.parse(extractToolText(await mcp.callTool('hand_create',
            { name: 'p0-probe', engine: 'full', url: 'about:blank' }))) as Reply;
          for (let i = 1; i <= trials; i++) await suite(mcp, hand_id, fixture, upload, i, rows);
          await mcp.callTool('hand_close', { hand_id });
        } finally { await mcp.close(); }
      } finally { await daemon.stop(); }
    } finally { fixture.stop(); }
  } finally { rmSync(tmp, { recursive: true, force: true }); }
  const ids = [...new Set(rows.map(row => row.id))];
  const passed = ids.filter(id => rows.filter(row => row.id === id).every(row => row.passed));
  const index = process.argv.indexOf('--output');
  if (index !== -1) {
    const path = process.argv[index + 1];
    check(path, '--output needs a JSON path');
    mkdirSync(dirname(resolve(path)), { recursive: true });
    writeFileSync(path, JSON.stringify({ metadata, trials, passed, rows }, null, 2) + '\n');
  }
  console.log('Validated ' + passed.length + '/11 P0 contracts across ' + trials + ' trials');
  if (passed.length !== 11) process.exitCode = 1;
}

if (import.meta.main) await main();
