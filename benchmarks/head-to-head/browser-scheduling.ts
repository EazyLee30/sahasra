/**
 * Functional scheduling checks against a temporary loopback daemon and real Chromium.
 * From the repository root, run
 *   bun run benchmarks/head-to-head/browser-scheduling.ts [--output report.json]
 * The default CLI and daemon are target/release/{sahasra,sahasrad}. Set SAHASRA_BIN,
 * SAHASRAD_BIN and SAHASRA_CHROMIUM_BIN to pin another local build.
 */
import { browserBuild } from './browser-build.ts';
import { mkdirSync, writeFileSync } from 'node:fs';
import { dirname, resolve } from 'node:path';
import { extractToolText, type McpStdioClient, type McpToolCallResult } from './mcp_client.ts';
import { parseSahasraHandle, SahasraTestDaemon } from './runner.ts';
import { schedulingStream, type Id, type Request } from './browser-scheduling/stdio.ts';

const alias = 'h987654'; // Deliberately resembles a canonical Hand ID.
const labels = ['Hold', 'First', 'Late', 'Cancelled', 'StaleAlias', 'ViaName', 'Tail', 'Peer', 'Blocked'] as const;
type Label = typeof labels[number];
type Slot = 'A' | 'B';
type Ledger = Record<Slot, string[]>;

function check(condition: unknown, reason: string): asserts condition {
  if (!condition) throw new Error(reason);
}

function same(actual: unknown, expected: unknown, what: string) {
  check(JSON.stringify(actual) === JSON.stringify(expected),
    `${what} expected ${JSON.stringify(expected)}, got ${JSON.stringify(actual)}`);
}

/** A trusted click records a DOM event before the POST. Only the server knows
 * its receipt, and the first A receipt stays blocked until the test releases it. */
function fixture() {
  const writes: Ledger = { A: [], B: [] };
  const navigations: string[] = [];
  const nonce = crypto.randomUUID();
  const receipt = (slot: Slot, label: string) => `ack-${nonce}-${slot}-${label}`;
  let release!: () => void;
  const held = new Promise<void>(resolveHold => { release = resolveHold; });
  const server = Bun.serve({
    hostname: '127.0.0.1', port: 0,
    async fetch(req) {
      const url = new URL(req.url);
      const slot = url.pathname.slice(1);
      if (slot !== 'A' && slot !== 'B') return new Response(null, { status: 404 });
      if (req.method === 'GET') {
        navigations.push(url.pathname + url.search);
        return new Response(`<!doctype html><meta charset="utf-8"><title>Slot ${slot}</title>
          ${labels.map(label => '<button>' + label + '</button>').join('')}
          <h2 id="history">Writes empty</h2><h2 id="ack">Pending</h2>
          <script>
            const historyLog = [];
            for (const button of document.querySelectorAll('button')) {
              button.addEventListener('click', async event => {
                const label = (event.isTrusted ? '' : 'untrusted-') + button.textContent;
                historyLog.push(label);
                document.querySelector('#history').textContent = 'Writes ' + historyLog.join(',');
                const reply = await fetch(location.pathname, { method:'POST', body:label });
                document.querySelector('#ack').textContent = await reply.text();
              });
            }
          </script>`, { headers: { 'Content-Type': 'text/html; charset=utf-8', 'Cache-Control': 'no-store' } });
      }
      if (req.method !== 'POST' || req.headers.get('origin') !== url.origin) {
        return new Response(null, { status: 403 });
      }
      const label = await req.text();
      writes[slot].push(label);
      if (slot === 'A' && label === 'Hold') await held;
      return new Response(receipt(slot, label));
    },
  });
  return {
    writes, navigations, release, receipt,
    url: (slot: Slot) => `http://127.0.0.1:${server.port}/${slot}`,
    stop() { release(); server.stop(true); },
  };
}

type Site = ReturnType<typeof fixture>;
type Tool = (name: string, args: Record<string, unknown>, queueMs?: number) => Promise<Record<string, unknown>>;

function observer(client: McpStdioClient): Tool {
  return async (name, args, queueMs) => {
    const reply = queueMs === undefined
      ? await client.callTool(name, args, 10_000)
      : await client.request<McpToolCallResult>('tools/call', {
        name, arguments: args, _meta: { 'sahasra/queue_timeout_ms': queueMs },
      }, 10_000);
    check(!reply.isError, 'Observer command failed: ' + extractToolText(reply));
    return JSON.parse(extractToolText(reply)) as Record<string, unknown>;
  };
}

async function readPage(tool: Tool, hand: string, url: string) {
  const page = await tool('hand_snapshot', { hand_id: hand, include_text: true });
  check(page.hand_id === hand && page.url === url && typeof page.snapshot === 'string', 'Wrong observer page');
  return page.snapshot;
}

function write(
  id: Id, hand: string, slot: Slot, label: Label, page: string, site: Site, timeout?: number,
): Request {
  const ref = parseSahasraHandle(page, label);
  check(ref, 'Missing button ' + label);
  return {
    id, method: 'tools/call',
    params: {
      name: 'hand_batch',
      ...(timeout === undefined ? {} : { _meta: { 'sahasra/queue_timeout_ms': timeout } }),
      arguments: {
        hand_id: hand, include_text: true, return_diff: true,
        steps: [
          { action: 'click', ref },
          { action: 'wait_for_text', text: site.receipt(slot, label), timeout_ms: 10_000 },
        ],
      },
    },
  };
}

function cancel(requestId: Id): Request {
  return { method: 'notifications/cancelled', params: { requestId, reason: 'scheduling fixture' } };
}

function admissionFailure(reply: McpToolCallResult | undefined, action: string) {
  check(reply?.isError, action + ' bypassed the daemon deadline on the held Hand');
  const error = JSON.parse(extractToolText(reply)) as Record<string, unknown>;
  const progress = error.execution as { outcome: string; completed_steps: number } | undefined;
  check(error.code === 'PRECONDITION_FAILED' && progress?.outcome === 'not_started' && progress.completed_steps === 0,
    action + ' did not return definitive daemon admission evidence');
  return progress;
}

async function exercise(
  cli: string, daemon: SahasraTestDaemon, tool: Tool, hands: Record<Slot, string>, limit?: number,
) {
  const site = fixture();
  const channel = schedulingStream(cli, daemon, limit);
  const replies = channel.replies;
  const serial = limit === 1;
  const order = () => [...replies.keys()];
  const serverBefore: Ledger = { A: ['Hold'], B: serial ? [] : ['Peer'] };
  const serverAfter: Ledger = { A: ['Hold', 'First', 'ViaName', 'Tail'], B: ['Peer'] };
  const open = async (slot: Slot) => {
    const hand = hands[slot];
    const nav = await tool('hand_navigate', {
      hand_id: hand, url: site.url(slot), return_snapshot: slot === 'B',
      ...(slot === 'B' ? { action: 'goto' } : {}),
    }, 3_000);
    check(nav.hand_id === hand && nav.url === site.url(slot) && typeof nav.snapshot_rev === 'number',
      'Timed goto lost the navigation response');
    if (slot === 'B') {
      check(nav.title === 'Slot B' && typeof nav.snapshot === 'string' && nav.snapshot.includes('Writes empty'),
        'Timed goto lost the requested initial snapshot');
    } else {
      check(nav.applied === 1 && !('execution' in nav), 'Timed goto changed the ActResponse shape');
    }
    const page = await readPage(tool, hand, site.url(slot));
    check(page.includes('Writes empty'), 'Fixture did not start empty');
    return page;
  };
  const verifyWrite = (id: Id, slot: Slot, label: Label) => {
    const frame = replies.get(id);
    check(frame?.result && !frame.result.isError, `Failed ${label} reply ${JSON.stringify(frame)}`);
    const result = JSON.parse(extractToolText(frame.result)) as Record<string, unknown>;
    check(result.hand_id === hands[slot] && result.url === site.url(slot) && result.completed_steps === 2 &&
      typeof result.diff === 'string' && result.diff.includes(site.receipt(slot, label)),
      `Misrouted write or missing unique receipt for ${label}`);
  };
  try {
    const [a, b] = await Promise.all([open('A'), open('B')]);
    await channel.send([{
      id: 0, method: 'initialize', params: {
        protocolVersion: '2024-11-05', capabilities: {}, clientInfo: { name: 'scheduling-probe', version: '1' },
      },
    }]);
    await channel.until(() => replies.has(0), 'initialize');
    check(replies.get(0)?.result?.protocolVersion, 'Missing MCP version');

    await channel.send([
      { method: 'notifications/initialized' },
      write('slow', hands.A, 'A', 'Hold', a, site),
    ]);
    await channel.until(() => site.writes.A.length > 0 || replies.has('slow'), 'held A POST');
    same(site.writes.A, ['Hold'], 'First dispatch');

    // Bypass the local queue with a second MCP process. The same Hand is
    // already locked at the daemon, so this write must expire there.
    const second = schedulingStream(cli, daemon, limit);
    let competingClient: ReturnType<typeof admissionFailure>;
    let competingGoto: ReturnType<typeof admissionFailure>;
    const history = ['back', 'forward', 'reload'];
    try {
      const pending = write('other-client', hands.A, 'A', 'Blocked', a, site, 80);
      await second.send([{
        id: 'hello', method: 'initialize', params: {
          protocolVersion: '2024-11-05', capabilities: {}, clientInfo: { name: 'competing-client', version: '1' },
        },
      }, { method: 'notifications/initialized' }, pending]);
      // Separate the budgets. Sending both calls together could expire goto
      // in the MCP queue, hiding a missing cutoff in daemon admission.
      await second.until(() => second.replies.has('other-client'), 'competing batch admission');
      competingClient = admissionFailure(second.replies.get('other-client')?.result, 'Competing batch');
      await second.send([{
        id: 'goto', method: 'tools/call', params: {
          name: 'hand_navigate', _meta: { 'sahasra/queue_timeout_ms': 80 },
          arguments: { hand_id: hands.A, action: 'goto', url: site.url('A') + '?expired', return_snapshot: true },
        },
      }, ...history.map(action => ({
        id: action, method: 'tools/call', params: {
          name: 'hand_navigate', _meta: { 'sahasra/queue_timeout_ms': 3_000 },
          arguments: { hand_id: hands.A, action },
        },
      }))], true);
      await second.finish();
      competingGoto = admissionFailure(second.replies.get('goto')?.result, 'Competing goto');
      for (const id of history) {
        const reply = second.replies.get(id)?.result;
        check(reply?.isError, 'Unsupported timed history action ran: ' + id);
        const error = JSON.parse(extractToolText(reply)) as Record<string, unknown>;
        check(error.code === 'INVALID_PARAMS' && String(error.message).includes('queue_timeout_ms'),
          'Missing explicit history deadline rejection: ' + id);
      }
      same([...second.replies.keys()], ['hello', 'other-client', 'goto', ...history], 'Competing replies');
    } finally { await second.dispose(); }

    // Keep a numeric request alive while cancelling its string namesake.
    // Closing stdin now requires draining both running and queued requests.
    const expired = ['late', 'stale-alias', ...(serial ? ['serial'] : [])];
    await channel.send([
      cancel('slow'), // A dispatched write must still finish and reply.
      write(1, hands.A, 'A', 'First', a, site),
      write('1', hands.A, 'A', 'Cancelled', a, site),
      cancel('1'),
      write('late', hands.A, 'A', 'Late', a, site, 50),
      ...(serial ? [write('serial', hands.B, 'B', 'Blocked', b, site, 50)] : []),
      write(2, hands.B, 'B', 'Peer', b, site),
      write('stale-alias', alias, 'A', 'StaleAlias', a, site, 50),
      write('2', alias, 'A', 'ViaName', a, site),
      { id: 'ping', method: 'ping' },
      write(3, hands.A, 'A', 'Tail', a, site),
    ], true);

    await channel.until(() => expired.every(id => replies.has(id)) && replies.has('ping') &&
      (serial || replies.has(2)), 'timeouts, ping and allowed peer response while A is held');
    const queueErrors = expired.map(id => {
      const error = replies.get(id)?.error;
      check(error?.code === -32002 && error.data?.execution === 'not_dispatched',
        'Missing queue timeout evidence for ' + id);
      return { id, code: error.code, execution: error.data.execution };
    });
    same(replies.get('ping')?.result, {}, 'Ping response');
    const beforeRelease = order();
    check(![1, '1', 'slow', '2', 3].some(id => replies.has(id)), 'A completed while its receipt was held');
    if (serial) check(!replies.has(2), 'B ran with a one-worker limit');
    else verifyWrite(2, 'B', 'Peer');
    same(site.writes, serverBefore, 'Writes before releasing A');
    const postsBeforeRelease = { A: [...site.writes.A], B: [...site.writes.B] };

    site.release();
    await channel.finish();
    const expected: Id[] = [0, 'slow', 1, 2, '2', 3, 'ping', ...expired];
    const ids = order();
    check(ids.length === expected.length && expected.every(id => replies.has(id)),
      `Lost, cancelled or extra JSON-RPC replies ${JSON.stringify(ids)}`);
    same(ids.filter(id => ['slow', 1, '2', 3].includes(id)), ['slow', 1, '2', 3], 'A FIFO responses');
    check((ids.indexOf(2) > ids.indexOf('slow')) === serial, 'Peer overtaking disagrees with concurrency setting');
    verifyWrite('slow', 'A', 'Hold');
    verifyWrite(1, 'A', 'First');
    verifyWrite(2, 'B', 'Peer');
    verifyWrite('2', 'A', 'ViaName');
    verifyWrite(3, 'A', 'Tail');

    const pageWrites: Ledger = { A: [], B: [] };
    for (const slot of ['A', 'B'] as const) {
      const page = await readPage(tool, hands[slot], site.url(slot));
      pageWrites[slot] = /heading "Writes ([^"]+)"/.exec(page)?.[1]?.split(',') ?? [];
    }
    same(pageWrites, serverAfter, 'Independent page readback');
    same(site.writes, serverAfter, 'Final POST ledger');
    same([...site.navigations].sort(), ['/A', '/B'], 'An expired navigation reached the server');
    return {
      limit: limit ?? 'default', alias, canonical: hands.A, expired, queueErrors,
      cancelled: ['1'], cancelledAfterDispatch: 'slow', beforeRelease, postsBeforeRelease,
      ids, pageWrites, posts: site.writes, competingClient, competingGoto,
      rejectedTimedHistory: history, navigations: site.navigations, exitCode: 0,
    };
  } catch (e) {
    throw new Error(`limit=${limit ?? 'default'}: ${String(e)} ${JSON.stringify({ ids: order(), writes: site.writes })}`);
  } finally {
    site.release();
    try { await channel.dispose(); } finally { site.stop(); }
  }
}

/** A second connection closes an ID and immediately reuses its spelling as
 * a name. Neither the first stale request nor its queued successor may
 * navigate the replacement. An explicit list lets the caller select it. */
async function externalRebind(daemon: SahasraTestDaemon, client: McpStdioClient, old: string) {
  const peer = daemon.spawnMcp();
  const site = fixture();
  try {
    await peer.initialize();
    const local = observer(client);
    const remote = observer(peer);
    check((await local('hand_snapshot', { hand_id: old })).hand_id === old, 'Old Hand absent');
    const rejected: string[] = [];
    for (const [name, args, reason] of [
      ['hand_navigate', { url: site.url('A'), if_rev: 1 }, 'if_rev'],
      ['hand_act', { action: 'reload' }, 'queue_timeout_ms'],
      ['hand_batch', { steps: [{ action: 'back' }] }, 'queue_timeout_ms'],
      ['hand_act', { action: 'tab', value: 'new', url: site.url('B') }, 'queue_timeout_ms'],
      ['hand_act', { action: 'dialog', ref: 'no-dialog', value: 'accept' }, 'queue_timeout_ms'],
      ['hand_act', { action: 'download_enable', url: site.url('A') }, 'queue_timeout_ms'],
    ] as const) {
      const reply = await client.request<McpToolCallResult>('tools/call', {
        name, arguments: { hand_id: old, ...args }, _meta: { 'sahasra/queue_timeout_ms': 3_000 },
      }, 10_000);
      const error = JSON.parse(extractToolText(reply)) as Record<string, unknown>;
      check(reply.isError && error.code === 'INVALID_PARAMS' && String(error.message).includes(reason),
        'Unsupported write option was ignored: ' + JSON.stringify({name, args, error}));
      rejected.push(name + '/' + ('action' in args ? args.action : reason));
    }
    await remote('hand_close', { hand_id: old });
    const replacement = await remote('hand_create', { name: old, engine: 'full', url: 'about:blank' });
    const id = replacement.hand_id;
    check(typeof id === 'string' && id !== old, 'Expected a distinct replacement ID');
    try {
      const codes = await Promise.all((['A', 'B'] as const).map(async slot => {
        const reply = await client.request<McpToolCallResult>('tools/call', {
          name: 'hand_navigate', arguments: { hand_id: old, url: site.url(slot) },
        }, 10_000);
        check(reply.isError, 'A stale ID navigated the replacement');
        return (JSON.parse(extractToolText(reply)) as {code: string}).code;
      }));
      same(codes, ['HAND_NOT_FOUND', 'HAND_NOT_FOUND'], 'Stale ID responses');
      await readPage(remote, id, 'about:blank');
      await local('hand_list', {});
      const selected = await local('hand_snapshot', { hand_id: old });
      check(selected.hand_id === id, 'Explicit roster refresh did not restore name lookup');
      same(site.navigations, [], 'Stale ID reached an unrelated Hand');
      return { old, replacement: id, codes, rejected, navigations: site.navigations, refreshed: selected.hand_id };
    } finally { await remote('hand_close', { hand_id: id }); }
  } finally {
    site.stop();
    await peer.close();
  }
}

async function main(argv: string[]) {
  if (argv[0] === '--help') {
    console.log('bun run benchmarks/head-to-head/browser-scheduling.ts [--output report.json]');
    return;
  }
  check(!argv.length || (argv.length === 2 && argv[0] === '--output' && argv[1]), 'Use --output report.json');
  const root = decodeURIComponent(new URL('../../', import.meta.url).pathname);
  const { bins, metadata } = await browserBuild(root);
  const daemon = await SahasraTestDaemon.start(bins);
  const cases = [];
  let rebind;
  try {
    const client = daemon.spawnMcp();
    try {
      await client.initialize();
      const tool = observer(client);
      const create = async (name: string) => {
        const hand = await tool('hand_create', { name, engine: 'full', url: 'about:blank' });
        check(hand.engine_mode === 'full' && hand.engine === 'chromium' && typeof hand.hand_id === 'string',
          'Expected a Full Chromium Hand');
        return hand.hand_id;
      };
      const hands = { A: await create(alias), B: await create('peer') };
      check(new Set([hands.A, hands.B, alias]).size === 3, 'Need two distinct Hands and a distinct alias');
      for (const limit of [undefined, 1, 2]) {
        cases.push(await exercise(bins.sahasraCli, daemon, tool, hands, limit));
      }
      rebind = await externalRebind(daemon, client, hands.A);
      await tool('hand_close', { hand_id: hands.B });
    } finally { await client.close(); }
  } finally { await daemon.stop(); }
  const json = JSON.stringify({ ok: true, metadata, cases, rebind }, null, 2) + '\n';
  if (argv[1]) {
    mkdirSync(dirname(resolve(argv[1])), { recursive: true });
    writeFileSync(argv[1], json);
  } else process.stdout.write(json);
}

if (import.meta.main) {
  main(process.argv.slice(2)).catch(error => {
    console.error('[scheduling] ' + String(error));
    process.exitCode = 1;
  });
}
