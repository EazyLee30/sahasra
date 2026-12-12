/** Compare browser effects, independently of the time, memory and token suites. */
import { mkdirSync, mkdtempSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { dirname, join, resolve } from 'node:path';
import {
  checkInitialTargets, isTargetingCase, startProbe, targetingActions, verdict,
  type Case, type State, type Trial, type Verdict,
} from './outcome-fixture.ts';
import { discoverBinaries, extractToolText, McpStdioClient, ToolActionError, probeVersion, type DiscoveredBinaries } from './mcp_client.ts';
import {
  extractSahasraSnapshotText, parseChromeDevtoolsPageId, parseSahasraHandle,
  resolvePlaywrightSnapshotText, runAgentBrowser, SahasraTestDaemon,
} from './runner.ts';

interface Driver {
  open(url: string, label: string): Promise<string>;
  act(task: Case, ref: string): Promise<unknown>;
}

interface Row {
  tool: string;
  task: Trial;
  verdict: Verdict;
  observed: Omit<State, 'seq'>;
  rejection?: Rejection;
  response: 'blocked' | 'error' | 'ok' | 'no reference';
}

const labels: Record<Case, string> = {
  fill: 'Existing text', clear: 'Existing text', click: 'Test button',
  select: 'Colour choice', 'shift-tab': 'Existing text', hover: 'Test button',
  'double-click': 'Test button', covered: 'Covered action', disabled: 'Disabled action',
};

function sahasra(mcp: McpStdioClient, hand_id: string, canClear: boolean): Driver {
  return {
    async open(url, label) {
      await mcp.callTool('hand_navigate', { hand_id, url });
      const snapshot = await mcp.callTool('hand_snapshot', { hand_id, include_text: true });
      return parseSahasraHandle(extractSahasraSnapshotText(JSON.parse(extractToolText(snapshot))), label);
    },
    act(task, ref) {
      const call = (args: Record<string, unknown>) => mcp.callTool('hand_act', { hand_id, ...args });
      switch (task) {
        case 'shift-tab': return call({ action: 'key', key: 'Shift+Tab' });
        case 'select': return call({ action: 'select', ref, value: 'green' });
        case 'clear': return call(canClear ? { action: 'clear', ref } : { action: 'fill', ref, text: '' });
        case 'fill': return call({ action: 'fill', ref, text: 'NEW' });
        case 'hover': return call({ action: 'hover', ref });
        case 'double-click': return call({ action: 'double_click', ref });
        default: return call({ action: 'click', ref });
      }
    },
  };
}

export function findReference(snapshot: string, label: string, devtools = false): string {
  const line = snapshot.split('\n').find(s => s.includes('"' + label + '"') &&
    /\b(?:textbox|combobox|button)\s+"/i.test(s) && (devtools ? s.includes('uid=') : s.includes('ref=')));
  const ref = line?.match(devtools ? /uid=([^\s]+)/ : /\bref=([^,\]\s]+)/)?.[1];
  return ref ?? '';
}

function playwright(mcp: McpStdioClient, dir: string): Driver {
  return {
    async open(url, label) {
      await mcp.callTool('browser_navigate', { url });
      const snap = extractToolText(await mcp.callTool('browser_snapshot'));
      return findReference(resolvePlaywrightSnapshotText(snap, dir), label);
    },
    act(task, target) {
      switch (task) {
        case 'shift-tab': return mcp.callTool('browser_press_key', { key: 'Shift+Tab' });
        case 'select': return mcp.callTool('browser_select_option', { target, values: ['green'] });
        case 'clear':
        case 'fill': return mcp.callTool('browser_type', { target, text: task === 'fill' ? 'NEW' : '' });
        case 'hover': return mcp.callTool('browser_hover', { target });
        default: return mcp.callTool('browser_click', { target, doubleClick: task === 'double-click' });
      }
    },
  };
}

function devtools(mcp: McpStdioClient): Driver {
  let pageId: number | undefined;
  return {
    async open(url, label) {
      if (pageId === undefined) pageId = parseChromeDevtoolsPageId(extractToolText(await mcp.callTool('new_page', { url })));
      else await mcp.callTool('navigate_page', { pageId, type: 'url', url });
      const snap = extractToolText(await mcp.callTool('take_snapshot', { pageId }));
      return findReference(snap, label, true);
    },
    act(task, uid) {
      switch (task) {
        case 'shift-tab': return mcp.callTool('press_key', { pageId, key: 'Shift+Tab' });
        case 'select': return mcp.callTool('fill', { pageId, uid, value: 'green' });
        case 'fill':
        case 'clear': return mcp.callTool('fill', { pageId, uid, value: task === 'fill' ? 'NEW' : '' });
        case 'hover': return mcp.callTool('hover', { pageId, uid });
        default: return mcp.callTool('click', { pageId, uid, dblClick: task === 'double-click' });
      }
    },
  };
}

function agentBrowser(run: (args: string[]) => Promise<string>): Driver {
  return {
    async open(url, label) {
      await run(['open', url]);
      const ref = findReference(await run(['snapshot', '-i']), label);
      return ref ? '@' + ref : '';
    },
    act(task, ref) {
      switch (task) {
        case 'shift-tab': return run(['press', 'Shift+Tab']);
        case 'select': return run(['select', ref, 'green']);
        case 'fill':
        case 'clear': return run(['fill', ref, task === 'fill' ? 'NEW' : '']);
        case 'double-click': return run(['dblclick', ref]);
        case 'hover': return run(['hover', ref]);
        default: return run(['click', ref]);
      }
    },
  };
}

type Rejection = 'intercepted' | 'disabled' | 'read-only' | 'unspecified' | 'request error';

export function rejectionEvidence(error: unknown): Rejection {
  if (!(error instanceof ToolActionError)) return 'request error';
  const message = error.message.replace(/\x1b\[[0-9;]*m/g, '');
  if (/\b(?:intercepts? pointer events|obscured|covered by|occluded|hit test failed|does not receive pointer events)\b/i.test(message)) return 'intercepted';
  if (/\b(?:is|was) (?:disabled|not enabled)\b/i.test(message)) return 'disabled';
  if (/\b(?:is read[- ]?only and cannot be filled|(?:target|element|input|field) (?:is|was) (?:read[- ]?only|not editable))\b/i.test(message)) return 'read-only';
  return 'unspecified';
}

export function classifyRejection(task: Trial, evidence: Rejection): 'blocked' | 'error' {
  switch (task) {
    case 'covered':
    case 'covered-hover': return evidence === 'intercepted' ? 'blocked' : 'error';
    case 'disabled':
    case 'disabled-select':
    case 'disabled-optgroup': return evidence === 'disabled' ? 'blocked' : 'error';
    case 'readonly-fill': return evidence === 'read-only' ? 'blocked' : 'error';
    default: return 'error';
  }
}

async function evaluate(tool: string, driver: Driver, probe: ReturnType<typeof startProbe>): Promise<Row[]> {
  const rows: Row[] = [];
  for (const task of probe.trials) {
    const action = isTargetingCase(task) ? targetingActions[task] : task;
    const label = task === 'covered-hover' ? labels.covered : labels[action];
    const ref = await driver.open(probe.next(task), label);
    // Drop reports queued during navigation and snapshot setup.
    const initial = await probe.observe(true);
    checkInitialTargets(task, initial);
    if (initial.value !== 'old' || initial.choice !== 'red' || initial.focus !== 'field' ||
        (task === 'hover' && initial.hovers) || initial.clicks || initial.doubles || initial.overlayClicks || initial.blockedClicks || initial.reverseTab) {
      throw new Error(tool + ' did not start with a fresh fixture for ' + task);
    }
    let rejection: Rejection | undefined;
    let response: Row['response'] = 'ok';
    if (!ref && task !== 'shift-tab') response = 'no reference';
    else {
      try {
        await driver.act(action, ref);
      } catch (err) {
        const message = String(err);
        rejection = rejectionEvidence(err);
        response = classifyRejection(task, rejection);
        process.stderr.write(tool + ' ' + task + ' ' + message.slice(0, 1200) + '\n');
      }
    }
    const { seq: _seq, ...observed } = await probe.observe(true);
    const result = response === 'no reference' ? 'unavailable' : verdict(task, observed, response);
    process.stderr.write(tool + ' ' + task + ' => ' + result + '\n');
    rows.push({ tool, task, verdict: result, response, rejection, observed });
  }
  return rows;
}

async function withMcp(cmd: string[], dir: string, run: (mcp: McpStdioClient) => Promise<Row[]>) {
  const client = McpStdioClient.spawn(cmd, { cwd: dir });
  try {
    await client.initialize();
    return await run(client);
  } finally {
    await client.close();
  }
}

async function checkSahasra(bins: DiscoveredBinaries, probe: ReturnType<typeof startProbe>) {
  const daemon = await SahasraTestDaemon.start(bins);
  try {
    const client = daemon.spawnMcp();
    try {
      await client.initialize();
      const tools = await client.listTools();
      const schema = tools.find(t => t.name === 'hand_act')?.inputSchema;
      const canClear = JSON.stringify(schema ?? {}).includes('"clear"');
      const created = await client.callTool('hand_create', { name: 'outcomes', engine: 'full', url: 'about:blank' });
      const { hand_id } = JSON.parse(extractToolText(created)) as { hand_id: string };
      if (!hand_id) throw new Error('Missing Hand ID');
      return await evaluate('Sahasra', sahasra(client, hand_id, canClear), probe);
    } finally {
      await client.close();
    }
  } finally {
    await daemon.stop();
  }
}

export function failedOutcomes(rows: ReadonlyArray<Pick<Row, 'tool' | 'task' | 'verdict'>>): string[] {
  return rows.filter(row => row.verdict !== 'pass').map(row => `${row.tool} ${row.task} (${row.verdict})`);
}

async function main() {
  const argv = process.argv.slice(2);
  const only = argv.includes('--sahasra-only');
  const index = argv.indexOf('--output');
  const file = index < 0 ? undefined : argv[index + 1];
  if (index >= 0 && (!file || file.startsWith('-'))) throw new Error('Missing --output filename');
  const bins = discoverBinaries(process.cwd());
  const chrome = bins.chromePath;
  if (!chrome || !bins.sahasraCli || !bins.sahasraDaemon) throw new Error('Install Chrome, sahasra and sahasrad first');
  const versions: Record<string, string> = {
    chrome: probeVersion([chrome]),
    sahasra: probeVersion([bins.sahasraCli]),
    sahasrad: probeVersion([bins.sahasraDaemon]),
  };
  const timestamp = new Date().toISOString();
  const probe = startProbe(argv.includes('--targeting'));
  const tmp = mkdtempSync(join(tmpdir(), 'sahasra-outcomes-'));
  try {
    const rows = await checkSahasra(bins, probe);
    const viewport = rows[0]?.observed.viewport;
    if (!viewport) throw new Error('Missing recorded CSS viewport');
    if (!only) {
      const { playwrightMcp, chromeDevtoolsMcp, agentBrowser: bin } = bins;
      if (!playwrightMcp || !chromeDevtoolsMcp || !bin) throw new Error('Full runs require Playwright MCP, Chrome DevTools MCP and agent-browser');
      versions.playwright = probeVersion([playwrightMcp]);
      versions.devtools = probeVersion([chromeDevtoolsMcp]);
      versions.agentBrowser = probeVersion([bin]);
      rows.push(...await withMcp([
        playwrightMcp, '--headless', '--isolated', '--executable-path', chrome,
        '--viewport-size', viewport, '--output-dir', tmp,
      ], tmp, mcp => evaluate('Playwright MCP', playwright(mcp, tmp), probe)));
      rows.push(...await withMcp([
        chromeDevtoolsMcp, '--headless', '--isolated', '--executablePath', chrome,
        '--viewport', viewport, '--no-usage-statistics',
      ], tmp, mcp => evaluate('Chrome DevTools MCP', devtools(mcp), probe)));
      const session = 'outcomes-' + process.pid;
      const run = async (args: string[]) => (await runAgentBrowser(bin, session, args, 45_000, chrome)).stdout;
      try {
        rows.push(...await evaluate('agent-browser', agentBrowser(run), probe));
      } finally {
        await run(['close']);
      }
    }
    if (Object.values(versions).includes('unknown')) throw new Error('Binary version probe failed');
    if (rows.some(row => row.observed.viewport !== viewport)) throw new Error('Inconsistent CSS viewports');
    const json = JSON.stringify({ timestamp, versions, viewport, rows }, null, 2) + '\n';
    if (file) {
      mkdirSync(dirname(resolve(file)), { recursive: true });
      writeFileSync(file, json);
    } else process.stdout.write(json);
    if (argv.includes('--require-pass')) {
      const failures = failedOutcomes(rows);
      if (failures.length) {
        process.stderr.write(`Failed browser actions: ${failures.join(', ')}\n`);
        process.exitCode = 1;
      }
    }
  } finally {
    probe.close();
    rmSync(tmp, { recursive: true, force: true });
  }
}

if (import.meta.main) {
  main().catch(err => {
    process.stderr.write(String(err) + '\n');
    process.exit(1);
  });
}
