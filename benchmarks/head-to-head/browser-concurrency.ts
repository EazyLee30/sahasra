/** Full Chromium, loopback only. See README.md for timing boundaries and gates. */
import { browserBuild } from './browser-build.ts';
import { execFileSync } from 'node:child_process';
import { mkdirSync, writeFileSync } from 'node:fs';
import { arch, cpus, platform, release, totalmem } from 'node:os';
import { dirname, resolve } from 'node:path';
import { startFixtureServer } from '../fixtures/server.ts';
import { extractToolText, probeVersion, type DiscoveredBinaries, type McpStdioClient } from './mcp_client.ts';
import { extractSahasraSnapshotText, parseSahasraHandle, SahasraTestDaemon } from './runner.ts';
import { verifyInitial, verifyMutation, verifyPage } from './validation.ts';
import { assess, modes, parseSettings, type Group, type Mode, type Settings, type Trial } from './browser-concurrency/metrics.ts';
import { receiptDelayMs, startReceiptFixture } from './browser-concurrency/receipt.ts';

type Json = Record<string, unknown>;
type ReceiptFixture = ReturnType<typeof startReceiptFixture>;
type Hand = { id: string; docs: string; client: McpStdioClient };
type Context = Pick<Group, 'restart' | 'width' | 'mode' | 'round'>;
interface Startup {
  restart: number;
  daemonPid: number;
  daemonMs: number;
  mcpMs: number;
  hands: { id: string; createMs: number; firstReadableMs: number }[];
  firstSharedSnapshotMs?: number;
  rosterProbeMs?: number;
}

const now = () => performance.now();
const message = (e: unknown) => String(e).slice(0, 300);
const root = decodeURIComponent(new URL('../../', import.meta.url).pathname);
const waitMs = 125;
const offsetMs = 10;
const timeoutMs = 8_000;

async function call(client: McpStdioClient, tool: string, args: Json): Promise<Json> {
  const body: unknown = JSON.parse(extractToolText(await client.callTool(tool, args, timeoutMs)));
  if (!body || typeof body !== 'object' || Array.isArray(body)) throw new Error('Invalid MCP reply for ' + tool);
  if (args.hand_id && tool !== 'hand_close' && (body as Json).hand_id !== args.hand_id) {
    throw new Error('Wrong Hand in ' + tool + ' reply');
  }
  return body as Json;
}

async function snapshot(hand: Hand, url: string, includeText = true) {
  const body = await call(hand.client, 'hand_snapshot', { hand_id: hand.id, include_text: includeText });
  if (body.url !== url) throw new Error('Snapshot came from a different document');
  return extractSahasraSnapshotText(body);
}

async function open(hand: Hand, url: string) {
  await call(hand.client, 'hand_navigate', { hand_id: hand.id, url });
  return snapshot(hand, url);
}

function steps(hand: Hand, before: string, field: string, text: string, button: string): Json[] {
  const input = parseSahasraHandle(before, field);
  const click = parseSahasraHandle(before, button);
  if (![input, click].every(ref => ref.startsWith('@' + hand.id + ':')) || input === click) {
    throw new Error('Missing or misrouted target handle');
  }
  return [{ action: 'fill', ref: input, text }, { action: 'click', ref: click }];
}

async function batch(hand: Hand, url: string, actions: Json[]) {
  const res = await call(hand.client, 'hand_batch', {
    hand_id: hand.id, steps: actions, return_diff: true, include_text: true,
  });
  if (res.url !== url || res.completed_steps !== actions.length || typeof res.diff !== 'string') {
    throw new Error('Batch did not return the expected document, step count and diff');
  }
  return res.diff;
}

function trial(hand: Hand): Trial {
  return { hand: hand.id, ms: 0, observed: false, confirmed: false, errors: [] };
}

// No global hand_list or shared setup calls before this probe. Client A created
// only A. Its first overlapping B request must establish B's identity.
async function queue(ctx: Context, [a, b]: Hand[]): Promise<Group> {
  const item = trial(b!);
  const start = now();
  let waitDone = 0;
  const waiting = call(a!.client, 'hand_act', { hand_id: a!.id, action: 'wait', ms: waitMs })
    .then(result => {
      if (result.applied !== 1) throw new Error('Wait did not run');
    })
    .catch(e => item.errors.push('wait: ' + message(e)))
    .finally(() => { waitDone = now(); });
  await Bun.sleep(offsetMs);
  const sent = now();
  if (waitDone) item.errors.push('Wait already finished before B was sent');
  try {
    verifyPage(await snapshot(b!, b!.docs, false), b!.docs);
    item.observed = item.confirmed = true;
  } catch (e) {
    item.errors.push('snapshot: ' + message(e));
  }
  item.ms = now() - sent;
  await waiting;
  if (waitDone - start < waitMs - 2) item.errors.push('Wait ended early');
  return {
    ...ctx, suite: 'queue', firstShared: ctx.mode === 'shared' && ctx.round === 0,
    wallMs: item.ms, waitMs: waitDone - start, offsetMs: sent - start, items: [item],
  };
}

async function b4(ctx: Context, hands: Hand[], base: string): Promise<Group> {
  const tasks = await Promise.all(hands.map(async hand => {
    const item = trial(hand);
    const url = base + '/spa?task=' + crypto.randomUUID();
    let actions: Json[] = [];
    try {
      const page = await open(hand, url);
      verifyInitial(page);
      actions = steps(hand, page, 'Filter hands', 'eco', 'Increment Counter');
    } catch (e) {
      item.errors.push('setup: ' + message(e));
    }
    return { hand, url, item, actions };
  }));
  const start = now();
  await Promise.all(tasks.map(async ({ hand, url, item, actions }) => {
    if (!actions.length) return;
    try {
      verifyMutation(await batch(hand, url, actions));
      item.observed = true;
    } catch (e) {
      item.errors.push('batch: ' + message(e));
    }
    item.ms = now() - start;
  }));
  const wallMs = now() - start;
  // A late write can yield a correct final page after an unsuccessful call.
  // Keep both observations and never replay an action.
  await Promise.all(tasks.map(async ({ hand, url, item }) => {
    try {
      verifyMutation(await snapshot(hand, url));
      item.confirmed = true;
    } catch (e) {
      item.errors.push('readback: ' + message(e));
    }
  }));
  return { ...ctx, suite: 'b4', wallMs, items: tasks.map(t => t.item) };
}

async function receipt(ctx: Context, hands: Hand[], server: ReceiptFixture): Promise<Group> {
  const tasks = hands.map(hand => ({ hand, ...server.next() }));
  const start = now();
  const items = await Promise.all(tasks.map(async ({ hand, edit, read, record }) => {
    const item = trial(hand);
    item.record = record; // Retain the live counter until all browsers stop.
    try {
      const page = await open(hand, edit);
      if (!page.includes('Unsaved') || !page.includes('value="old"') || page.includes(record.receipt)) {
        throw new Error('Editor was not in its initial state');
      }
      const actions = steps(hand, page, 'Draft', record.expected, 'Save');
      actions.push({ action: 'wait_for_text', text: record.receipt, timeout_ms: 2_500 });
      item.readyMs = now() - start;
      const diff = await batch(hand, edit, actions);
      item.receiptMs = now() - start;
      item.observed = diff.includes(record.receipt);
    } catch (e) {
      item.errors.push('editor or write: ' + message(e));
    }
    try {
      const reopened = await open(hand, read);
      item.confirmed = reopened.includes('Saved value ' + record.expected);
    } catch (e) {
      item.errors.push('readback: ' + message(e));
    }
    item.ms = now() - start;
    return item;
  }));
  return { ...ctx, suite: 'receipt', wallMs: now() - start, items };
}

async function rosterProbe(d: SahasraTestDaemon, hands: Hand[]) {
  // Separate diagnostic only. This read runs after the first real shared B request.
  const start = now();
  const response = await fetch('http://localhost/v1/hands?refresh_usage=false', {
    unix: d.socketPath, signal: AbortSignal.timeout(timeoutMs),
  });
  const body = await response.json() as { data?: { hand_id: string }[] };
  const elapsed = now() - start;
  const ids = body.data?.map(h => h.hand_id);
  if (!response.ok || !ids || ids.length !== hands.length || !hands.every(h => ids.includes(h.id))) {
    throw new Error('Daemon roster does not match the benchmark Hands');
  }
  return elapsed;
}

async function measure(
  restart: number, settings: Settings, bins: DiscoveredBinaries, groups: Group[], startups: Startup[],
  base: string, fixture: ReceiptFixture,
) {
  const start = now();
  const daemon = await SahasraTestDaemon.start(bins);
  const setup: Startup = { restart, daemonPid: daemon.pid, daemonMs: now() - start, mcpMs: 0, hands: [] };
  startups.push(setup);
  const clients: McpStdioClient[] = [];
  const hands: Hand[] = [];
  try {
    const connected = now();
    const count = Math.max(2, ...settings.widths);
    for (let i = 0; i < count; i++) clients.push(daemon.spawnMcp());
    await Promise.all(clients.map(m => m.initialize()));
    setup.mcpMs = now() - connected;
    for (const [i, client] of clients.entries()) {
      const docs = base + '/docs?slot=' + i;
      const t = now();
      const created = await call(client, 'hand_create', { name: 'bench-' + i, engine: 'full', url: docs });
      const createMs = now() - t;
      const id = created.hand_id;
      if (typeof id !== 'string' || !id || hands.some(h => h.id === id) ||
          created.engine_mode !== 'full' || created.engine !== 'chromium') {
        throw new Error('Expected distinct Full Chromium Hands');
      }
      const hand = { id, docs, client };
      hands.push(hand);
      verifyPage(await snapshot(hand, docs, false), docs);
      setup.hands.push({ id, createMs, firstReadableMs: now() - t });
    }

    const select = (mode: Mode, n: number, shift: number) =>
      Array.from({ length: n }, (_, i) => {
        const h = hands[(i + shift) % hands.length]!;
        return mode === 'shared' ? { ...h, client: clients[0]! } : h;
      });
    for (let round = 0; round < settings.queueRounds; round++) {
      for (const mode of round % 2 ? [...modes].reverse() : modes) {
        const group = await queue({ restart, round, width: 2, mode }, select(mode, 2, 0));
        groups.push(group);
        if (group.firstShared) {
          setup.firstSharedSnapshotMs = group.wallMs;
          setup.rosterProbeMs = await rosterProbe(daemon, hands);
        }
      }
    }
    for (const suite of ['b4', 'receipt'] as const) {
      const repeats = suite === 'b4' ? settings.rounds : settings.receiptRounds;
      for (let round = -settings.warmup; round < repeats; round++) {
        const shift = round + settings.warmup + restart - 1;
        const cut = shift % settings.widths.length;
        const widths = [...settings.widths.slice(cut), ...settings.widths.slice(0, cut)];
        for (const width of widths) {
          for (const mode of shift % 2 ? [...modes].reverse() : modes) {
            const ctx = { restart, round, width, mode };
            const team = select(mode, width, shift);
            groups.push(suite === 'b4' ? await b4(ctx, team, base) : await receipt(ctx, team, fixture));
          }
        }
      }
    }
  } finally {
    try {
      for (const h of hands) {
        await call(h.client, 'hand_close', { hand_id: h.id }).catch(() => undefined);
      }
      await Promise.allSettled(clients.map(m => m.close()));
    } finally {
      await daemon.stop();
    }
  }
}

function stamp(bins: DiscoveredBinaries) {
  const git = (...args: string[]) => {
    try { return execFileSync('git', args, { cwd: root, encoding: 'utf8', timeout: 3_000 }).trim(); }
    catch { return null; }
  };
  const status = git('status', '--porcelain');
  return {
    startedAt: new Date().toISOString(), gitSha: git('rev-parse', 'HEAD'), dirty: status === null ? null : !!status,
    os: [platform(), arch(), release()].join(' '), cpu: cpus()[0]?.model, cores: cpus().length,
    memoryBytes: totalmem(), bun: Bun.version,
    versions: {
      cli: probeVersion([bins.sahasraCli!]), daemon: probeVersion([bins.sahasraDaemon!]),
      chrome: probeVersion([bins.chromePath!]),
    },
    env: {
      SAHASRA_CHROMIUM_ALLOW_OCCLUSION: process.env.SAHASRA_CHROMIUM_ALLOW_OCCLUSION ?? null,
      SAHASRA_MCP_MAX_IN_FLIGHT: process.env.SAHASRA_MCP_MAX_IN_FLIGHT ?? null,
      SAHASRA_MAX_HANDS: process.env.SAHASRA_MAX_HANDS ?? null,
    },
    timeoutMs, waitMs, offsetMs, receiptDelayMs,
  };
}

async function main(argv: string[]) {
  if (argv.includes('--help')) {
    console.log('bun run benchmarks/head-to-head/browser-concurrency.ts [--gate] [--output REPORT.json] ' +
      '[--restarts N] [--rounds N] [--queue-rounds N] [--receipt-rounds N] [--warmup N] [--widths 1,2,5,8,10]');
    return;
  }
  const settings = parseSettings(argv);
  const { bins, metadata: build } = await browserBuild(root);
  if (settings.output) mkdirSync(dirname(resolve(settings.output)), { recursive: true });
  const metadata = { ...stamp(bins), sha256: build.sha256 };
  const groups: Group[] = [];
  const startups: Startup[] = [];
  let completed = 0;
  let fatal: string | undefined;
  const server = startFixtureServer();
  try {
    const fixture = startReceiptFixture();
    try {
      for (let restart = 1; restart <= settings.restarts; restart++) {
        await measure(restart, settings, bins, groups, startups, server.url, fixture);
        completed++;
        console.error(`[concurrency] Completed daemon ${restart}/${settings.restarts}`);
      }
    } finally { fixture.stop(); }
  } catch (e) {
    fatal = message(e);
  } finally { server.stop(); }
  const result = assess(groups, settings, completed);
  const json = JSON.stringify({ metadata, settings, completed, fatal, startups, ...result, groups }, null, 2) + '\n';
  if (settings.output) {
    writeFileSync(settings.output, json);
    console.error(`[concurrency] Wrote ${settings.output}`);
    for (const s of result.summary) {
      console.error(`${s.suite}/${s.width}/${s.mode}  n=${s.wallMs.count}  P50=${s.wallMs.p50.toFixed(2)}  P95=${s.wallMs.p95.toFixed(2)} ms  failed=${s.failed}/${s.tasks}`);
    }
  } else process.stdout.write(json);
  if (fatal) throw new Error(fatal);
  if (settings.gate && !result.gate.passed) throw new Error(result.gate.failures.join(' | '));
  if (result.totals.failed || result.warmup.failed) throw new Error('Failed browser task(s), inspect raw groups');
}

if (import.meta.main) {
  main(process.argv.slice(2)).catch(e => {
    console.error('[concurrency] ' + message(e));
    process.exitCode = 1;
  });
}
