/**
 * Reproducible, zero-dependency head-to-head benchmark runner comparing
 * Sahasra (`full` Chromium CDP & `eco` pure-Rust HTTP/AXTree) against
 * Playwright MCP (`@playwright/mcp`), Chrome DevTools MCP (`chrome-devtools-mcp`),
 * Vercel `agent-browser`, and a Chrome DevTools PNG capture baseline.
 *
 * Strictly enforces §4.1 Iron Rule (`docs/04-project-plan-and-roadmap.md`):
 * every metric is measured live against real binaries and the deterministic
 * offline local fixture server (`127.0.0.1:0`), stamped with hardware, versions,
 * git SHA, and timestamp, or honestly reported as SKIP / N/A.
 */

import { execFileSync } from 'node:child_process';
import { existsSync, mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import { arch, cpus, platform, release, tmpdir, totalmem } from 'node:os';
import { dirname, join, resolve } from 'node:path';

import { checkB5Page, comparisonProgress } from './progress.ts';
import { startFixtureServer } from '../fixtures/server.ts';
import { B5_STATIC_FILTERED_SPA_PATH } from '../fixtures/pages.ts';
import {
  OFFLINE_TOKENIZER_LABEL,
  type StatisticalSummary,
  summarizeSamples,
} from '../stats.ts';
import {
  type DiscoveredBinaries,
  McpStdioClient,
  ToolActionError,
  collectDescendantPids,
  discoverBinaries,
  extractToolText,
  measureProcessTreeRssMb,
  probeVersion,
} from './mcp_client.ts';

import {
  countHandHosts, countTokens, pngBytes, readViewport, sessionPid, verifyInitial, verifyMutation, verifyPage,
} from './validation.ts';
import {
  b5ContextNote, b5StorageNote, devtoolsStartupBlank, b5ToolProperty, devtoolsB5Pages, matchB5Pages,
  playwrightB5Pages, verifyB5Fixture, verifyB5Hands, B5StorageProbe, type B5Hand, type B5StorageSample,
} from './b5-validation.ts';

let viewport = '1280x720';
let chromeExecutable: string | undefined;

const FIXTURE_PAGES = ['/docs', '/spa', '/checkout', '/stress'] as const;
type FixturePath = (typeof FIXTURE_PAGES)[number];

interface CliConfig {
  exact: boolean;
  warmup: number;
  rounds: number;
  blocks: number;
  outputPrefix: string | null;
  suites: Set<string>;
}

interface HostMetadata {
  suites: string[];
  tokenizer: 'o200k_base' | 'estimate';
  timestamp: string;
  gitSha: string;
  gitDirty: boolean;
  os: string;
  cpuModel: string;
  cpuCores: number;
  totalMemoryGb: number;
  bunVersion: string;
  viewport: string;
  tokenizerLabel: string;
  warmup: number;
  rounds: number;
  blocks: number;
  versions: Record<string, string>;
}

interface B1Row {
  contender: string;
  transport: string;
  status: 'OK' | 'SKIP';
  toolCount: number | null;
  schemaBytes: number | null;
  estimatedTokens: number | null;
  initAndListMs: number | null;
  note: string;
}

interface B2Row {
  contender: string;
  scope: string;
  status: 'OK' | 'SKIP';
  summaryMs: StatisticalSummary | null;
  samplesMs: number[];
  note: string;
}

interface PagePayloadMetrics {
  bytes: number;
  tokens: number | null;
  note?: string;
}

interface B3Row {
  contender: string;
  mode: string;
  status: 'OK' | 'SKIP';
  pages: Partial<Record<FixturePath, PagePayloadMetrics>>;
  postActionSpa: {
    bytes: number;
    tokens: number | null;
    containsLiveEvents1: boolean | null;
    note?: string;
  } | null;
  note: string;
}

interface B4Row {
  contender: string;
  flow: string;
  roundTrips: number;
  status: 'OK' | 'SKIP';
  verifiedMutation: boolean;
  summaryMs: StatisticalSummary | null;
  samplesMs: number[];
  note: string;
}

interface MemoryPoint {
  browserHostCount?: number;
  rssMb: number;
  processCount: number;
}

interface B5Row {
  storageAtLoad?: B5StorageSample[];
  contender: string;
  status: 'OK' | 'SKIP';
  oneSession: MemoryPoint | null;
  fiveSessions: MemoryPoint | null;
  postHibernateFive: MemoryPoint | null;
  hibernationReclaimedPct: number | null;
  note: string;
}

interface HeadToHeadReport {
  schemaVersion: '1.1.0';
  ironRuleNotice: string;
  metadata: HostMetadata;
  b1SchemaTax: B1Row[];
  b2ColdStart: B2Row[];
  b3SnapshotTokens: B3Row[];
  b4InteractionLatency: B4Row[];
  b5MemoryFootprint: B5Row[];
}

const TEXT_ENCODER = new TextEncoder();

function utf8ByteLength(text: string): number {
  return TEXT_ENCODER.encode(text).byteLength;
}

function nowMs(): number {
  return Bun.nanoseconds() / 1_000_000;
}

function round1(value: number): number {
  return Math.round(value * 10) / 10;
}

function formatNum(value: number | null | undefined, digits = 1): string {
  if (value === null || value === undefined || !Number.isFinite(value)) {
    return 'N/A';
  }
  return digits === 0 ? Math.round(value).toLocaleString('en-US') : value.toFixed(digits);
}

function parseCliArgs(argv: readonly string[]): CliConfig {
  let warmup = 1;
  let rounds = 3;
  let blocks = 1;
  let exact = false;
  let outputPrefix: string | null = null;
  const suites = new Set<string>(['B1', 'B2', 'B3', 'B4', 'B5']);

  for (let i = 0; i < argv.length; i += 1) {
    const arg = argv[i];
    if (arg === '--warmup' || arg === '--rounds' || arg === '--blocks') {
      const value = Number(argv[++i]);
      if (!Number.isSafeInteger(value) || value < (arg === '--warmup' ? 0 : 1)) {
        throw new Error('Invalid sample count for ' + arg);
      }
      if (arg === '--warmup') warmup = value;
      else if (arg === '--blocks') blocks = value;
      else rounds = value;
    } else if (arg === '--tokenizer') {
      const label = argv[++i];
      if (label !== 'o200k_base' && label !== 'estimate') throw new Error('Expected --tokenizer o200k_base or estimate');
      exact = label === 'o200k_base';
    } else if (arg === '--output' && argv[i + 1]) {
      outputPrefix = argv[i + 1] ?? null;
      i += 1;
    } else if (arg === '--suites' && argv[i + 1]) {
      suites.clear();
      for (const s of (argv[i + 1] ?? '').split(',')) {
        const cleaned = s.trim().toUpperCase();
        if (!/^B[1-5]$/.test(cleaned)) throw new Error('Unknown suite: ' + cleaned);
        suites.add(cleaned);
      }
      i += 1;
    } else {
      throw new Error('Unknown or incomplete argument: ' + arg);
    }
  }
  return { warmup, rounds, blocks, outputPrefix, suites, exact };
}

function collectGitInfo(repoRoot: string): { sha: string; dirty: boolean } {
  try {
    const sha = execFileSync('git', ['rev-parse', '--short=12', 'HEAD'], {
      cwd: repoRoot,
      encoding: 'utf8',
      timeout: 3_000,
    }).trim();
    const status = execFileSync('git', ['status', '--porcelain'], {
      cwd: repoRoot,
      encoding: 'utf8',
      timeout: 3_000,
    }).trim();
    return { sha: sha || 'unknown', dirty: status.length > 0 };
  } catch {
    return { sha: 'unknown', dirty: false };
  }
}

function collectMetadata(repoRoot: string, bins: DiscoveredBinaries, cfg: CliConfig): HostMetadata {
  const git = collectGitInfo(repoRoot);
  const cpuList = cpus();
  const versions: Record<string, string> = {
    chrome: bins.chromePath ? probeVersion([bins.chromePath], ['--version']) : 'not installed',
    sahasra: bins.sahasraCli ? probeVersion([bins.sahasraCli], ['--version']) : 'not installed',
    sahasrad: bins.sahasraDaemon ? probeVersion([bins.sahasraDaemon], ['--version']) : 'not installed',
    playwrightMcp: bins.playwrightMcp
      ? probeVersion([bins.playwrightMcp], ['--version'])
      : 'not installed',
    chromeDevtoolsMcp: bins.chromeDevtoolsMcp
      ? probeVersion([bins.chromeDevtoolsMcp], ['--version'])
      : 'not installed',
    agentBrowser: bins.agentBrowser
      ? probeVersion([bins.agentBrowser], ['--version'])
      : 'not installed',
    cuaDriver: bins.cuaDriver ? probeVersion([bins.cuaDriver], ['--version']) : 'not installed',
  };

  return {
    timestamp: new Date().toISOString(),
    gitSha: git.sha,
    gitDirty: git.dirty,
    os: `${platform()} ${arch()} (${release()})`,
    cpuModel: cpuList[0]?.model.trim() || 'unknown',
    cpuCores: cpuList.length,
    totalMemoryGb: round1(totalmem() / (1024 * 1024 * 1024)),
    bunVersion: Bun.version,
    viewport: cfg.suites.size === 1 && cfg.suites.has('B1') ? 'N/A' : viewport,
    suites: [...cfg.suites],
    tokenizer: cfg.exact ? 'o200k_base' : 'estimate',
    tokenizerLabel: cfg.exact ? 'tiktoken / o200k_base (encode_ordinary)' : OFFLINE_TOKENIZER_LABEL,
    warmup: cfg.warmup,
    rounds: cfg.rounds,
    blocks: cfg.blocks,
    versions,
  };
}

export class SahasraTestDaemon {
  readonly tmpDir: string;
  readonly socketPath: string;
  private readonly proc: BunSubprocess;
  private readonly cliBin: string;

  private constructor(tmpDir: string, socketPath: string, proc: BunSubprocess, cliBin: string) {
    this.tmpDir = tmpDir;
    this.socketPath = socketPath;
    this.proc = proc;
    this.cliBin = cliBin;
  }

  get pid(): number {
    return this.proc.pid;
  }

  static async start(bins: DiscoveredBinaries): Promise<SahasraTestDaemon> {
    if (!bins.sahasraDaemon || !bins.sahasraCli || !bins.chromePath) {
      throw new Error('Missing sahasra/sahasrad/Chrome binaries');
    }
    const tmpDir = mkdtempSync(join(tmpdir(), 'sahasra-h2h-'));
    const socketPath = join(tmpDir, 'sahasrad.sock');
    const proc = Bun.spawn({
      cmd: [bins.sahasraDaemon, '--driver', 'chromium', '--socket', socketPath],
      env: {
        ...process.env,
        SAHASRA_HOME: tmpDir,
        SAHASRA_CHROMIUM_BIN: bins.chromePath,
        SAHASRA_LISTEN_TCP: undefined,
        SAHASRA_CONFIG: undefined,
        SAHASRA_SOCKET: socketPath,
      },
      stdin: 'ignore',
      stdout: 'ignore',
      stderr: 'ignore',
    });

    const deadline = Date.now() + 15_000;
    let healthy = false;
    while (Date.now() < deadline) {
      try {
        const res = await fetch('http://localhost/v1/health', { unix: socketPath });
        if (res.ok) {
          const body = await res.json() as { data?: { driver?: string; pid?: number } };
          healthy = body.data?.driver === 'chromium' && body.data.pid === proc.pid;
          if (healthy) break;
        }
      } catch {
        // Retry until ready
      }
      await Bun.sleep(40);
    }
    if (!healthy) {
      try { proc.kill('SIGKILL'); } catch { /* Already exited. */ }
      rmSync(tmpDir, { recursive: true, force: true });
      throw new Error(`sahasrad failed to become healthy at ${socketPath}`);
    }
    return new SahasraTestDaemon(tmpDir, socketPath, proc, bins.sahasraCli);
  }

  spawnMcp(extraArgs: string[] = []): McpStdioClient {
    return McpStdioClient.spawn([this.cliBin, '--socket', this.socketPath, 'mcp', ...extraArgs], {
      env: { ...process.env, SAHASRA_HOME: this.tmpDir, SAHASRA_CONFIG: undefined, SAHASRA_TOKEN: undefined },
    });
  }

  async stop(): Promise<void> {
    const descendants = collectDescendantPids(this.proc.pid);
    try {
      await fetch('http://localhost/v1/shutdown', {
        method: 'POST',
        unix: this.socketPath,
      });
    } catch {
      // Fall back to signal below
    }
    const exited = await Promise.race([
      this.proc.exited.then(() => true),
      Bun.sleep(2_000).then(() => false),
    ]);
    if (!exited) {
      try {
        this.proc.kill('SIGTERM');
      } catch {
        // Ignore
      }
      const exitedAfterTerm = await Promise.race([
        this.proc.exited.then(() => true),
        Bun.sleep(1_500).then(() => false),
      ]);
      if (!exitedAfterTerm) {
        try {
          this.proc.kill('SIGKILL');
        } catch {
          // Ignore
        }
        await Promise.race([this.proc.exited, Bun.sleep(1_000)]);
      }
    }
    await Bun.sleep(150);
    for (const pid of descendants) {
      try {
        execFileSync('kill', ['-TERM', String(pid)], { stdio: 'ignore', timeout: 1_000 });
      } catch {
        // Already gone
      }
    }
    try {
      rmSync(this.tmpDir, { recursive: true, force: true });
    } catch {
      // Ignore
    }
  }
}

export async function runAgentBrowser(
  bin: string,
  session: string,
  args: string[],
  timeoutMs = 30_000,
  chromePath = chromeExecutable,
): Promise<{ stdout: string; stderr: string; exitCode: number }> {
  const proc = Bun.spawn({
    cmd: [bin, '--session', session, ...args],
    env: {
      ...process.env,
      AGENT_BROWSER_NAMESPACE: 'h2h_' + process.pid,
      AGENT_BROWSER_EXECUTABLE_PATH: chromePath,
      AGENT_BROWSER_ARGS: process.env.AGENT_BROWSER_ARGS ?? '--window-size=1280,800',
    },
    stdin: 'ignore',
    stdout: 'pipe',
    stderr: 'pipe',
  });
  let timedOut = false;
  const timer = setTimeout(() => {
    timedOut = true;
    try { proc.kill('SIGKILL'); } catch { /* The child already exited. */ }
  }, timeoutMs);
  try {
    const [stdout, stderr, exitCode] = await Promise.all([
      new Response(proc.stdout).text(),
      new Response(proc.stderr).text(),
      proc.exited,
    ]);
    if (exitCode !== 0 && args[0] !== 'close') {
      if (timedOut) throw new Error('agent-browser ' + args[0] + ' timed out');
      const Failure = exitCode === 1 ? ToolActionError : Error;
      throw new Failure('agent-browser ' + args[0] + ' failed (' + exitCode + '): ' + stderr.slice(0, 400));
    }
    return { stdout, stderr, exitCode };
  } finally {
    clearTimeout(timer);
  }
}

export function resolvePlaywrightSnapshotText(toolText: string, workDir: string): string {
  const ymlMatch = /\(([^)]+\.yml)\)/.exec(toolText);
  if (ymlMatch?.[1]) {
    const rawPath = ymlMatch[1];
    const resolved = rawPath.startsWith('/') ? rawPath : resolve(workDir, rawPath);
    if (existsSync(resolved)) {
      return readFileSync(resolved, 'utf8');
    }
  }
  return toolText;
}

export function parseChromeDevtoolsPageId(output: string): number {
  const selected = /^(\d+):.*\[selected\]/m.exec(output);
  if (selected?.[1]) {
    return Number.parseInt(selected[1], 10);
  }
  const allMatches = [...output.matchAll(/^(\d+):/gm)];
  const last = allMatches[allMatches.length - 1]?.[1];
  return last ? Number.parseInt(last, 10) : 1;
}

function parseJsonObject(raw: string): Record<string, unknown> {
  return JSON.parse(raw) as Record<string, unknown>;
}

export function extractSahasraSnapshotText(obj: Record<string, unknown>): string {
  if (typeof obj.snapshot === 'string') {
    return obj.snapshot;
  }
  if (typeof obj.text === 'string') {
    return obj.text;
  }
  return '';
}

export function parseSahasraHandle(snapshotText: string, label: string): string {
  const escaped = label.replace(/[.*+?^${}()|[\]\\]/g, '\\$&');
  const re = new RegExp(`(@h\\d+:e\\d+)\\s+\\S+\\s+"[^"]*${escaped}[^"]*"`);
  return re.exec(snapshotText)?.[1] ?? '';
}

// A launch window is not a CSS viewport. Read a DOM marker from each engine
// outside the timing loop and fail the comparison on a renderer mismatch.
async function verifyViewports(bins: DiscoveredBinaries, baseUrl: string): Promise<string> {
  const url = baseUrl + '/viewport';
  const observed: Record<string, string> = {};
  if (!bins.chromePath) throw new Error('No local Chrome for browser benchmarks');
  if (bins.sahasraCli && bins.sahasraDaemon) {
    const daemon = await SahasraTestDaemon.start(bins);
    const mcp = daemon.spawnMcp();
    try {
      await mcp.initialize();
      const hand = parseJsonObject(extractToolText(await mcp.callTool('hand_create', {
        name: 'viewport', engine: 'full', url,
      })));
      const hand_id = hand.hand_id;
      const snapshot = await mcp.callTool('hand_snapshot', { hand_id, include_text: true });
      observed.sahasra = readViewport(extractToolText(snapshot));
      await mcp.callTool('hand_close', { hand_id });
    } finally {
      await mcp.close();
      await daemon.stop();
    }
  }
  if (bins.agentBrowser) {
    const session = 'vp_' + process.pid;
    try {
      await runAgentBrowser(bins.agentBrowser, session, ['open', url]);
      const snapshot = await runAgentBrowser(bins.agentBrowser, session, ['snapshot', '-c']);
      observed.agentBrowser = readViewport(snapshot.stdout);
    } finally {
      await runAgentBrowser(bins.agentBrowser, session, ['close']);
    }
  }
  const target = observed.sahasra ?? observed.agentBrowser ?? '1280x720';
  if (bins.playwrightMcp) {
    const tmp = mkdtempSync(join(tmpdir(), 'pw-probe-'));
    const mcp = McpStdioClient.spawn([
      bins.playwrightMcp, '--headless', '--isolated', '--executable-path', bins.chromePath,
      '--viewport-size', target, '--output-dir', tmp,
    ], { cwd: tmp });
    try {
      await mcp.initialize();
      await mcp.callTool('browser_navigate', { url });
      const snapshot = await mcp.callTool('browser_snapshot', {});
      observed.playwright = readViewport(resolvePlaywrightSnapshotText(extractToolText(snapshot), tmp));
    } finally {
      await mcp.close();
      rmSync(tmp, { recursive: true, force: true });
    }
  }
  if (bins.chromeDevtoolsMcp) {
    const mcp = McpStdioClient.spawn([
      bins.chromeDevtoolsMcp, '--headless', '--isolated', '--executablePath', bins.chromePath,
      '--viewport', target,
    ]);
    try {
      await mcp.initialize();
      const pageId = parseChromeDevtoolsPageId(extractToolText(await mcp.callTool('new_page', { url })));
      observed.devtools = readViewport(extractToolText(await mcp.callTool('take_snapshot', { pageId })));
    } finally {
      await mcp.close();
    }
  }
  process.stderr.write('[h2h] CSS viewports ' + JSON.stringify(observed) + '\n');
  if (!Object.keys(observed).length || Object.values(observed).some(value => value !== target)) {
    throw new Error('No common CSS viewport. Check Chrome and AGENT_BROWSER_ARGS.');
  }
  return target;
}

async function runB1SchemaTax(bins: DiscoveredBinaries, exact: boolean): Promise<B1Row[]> {
  const rows: B1Row[] = [];

  // 1. Sahasra MCP (default full profile and reduced core profile)
  if (bins.sahasraCli && bins.sahasraDaemon && bins.chromePath) {
    const daemon = await SahasraTestDaemon.start(bins);
    try {
      for (const variant of [
        {
          label: 'Sahasra MCP (`sahasra mcp`, default full)',
          args: [] as string[],
          notePrefix: 'Full toolset',
        },
        {
          label: 'Sahasra MCP (`sahasra mcp --profile core`)',
          args: ['--profile', 'core'],
          notePrefix: 'Core browser-Hand toolset',
        },
      ]) {
        const t0 = nowMs();
        const mcp = daemon.spawnMcp(variant.args);
        try {
          await mcp.initialize();
          const tools = await mcp.listTools();
          const elapsed = nowMs() - t0;
          const rawJson = JSON.stringify(tools);
          rows.push({
            contender: variant.label,
            transport: 'MCP stdio',
            status: 'OK',
            toolCount: tools.length,
            schemaBytes: utf8ByteLength(rawJson),
            estimatedTokens: countTokens(rawJson, exact),
            initAndListMs: round1(elapsed),
            note: `${variant.notePrefix} (${tools.length} tools incl. 4-hint ToolAnnotations)`,
          });
        } finally {
          await mcp.close();
        }
      }
    } finally {
      await daemon.stop();
    }
  } else {
    rows.push({
      contender: 'Sahasra MCP (`sahasra mcp`)',
      transport: 'MCP stdio',
      status: 'SKIP',
      toolCount: null,
      schemaBytes: null,
      estimatedTokens: null,
      initAndListMs: null,
      note: 'Missing sahasra/sahasrad binary',
    });
  }

  // 2. Playwright MCP
  if (bins.playwrightMcp && bins.chromePath) {
    const tmp = mkdtempSync(join(tmpdir(), 'pw-b1-'));
    const t0 = nowMs();
    const mcp = McpStdioClient.spawn(
      [
        bins.playwrightMcp,
        '--headless',
        '--isolated',
        '--executable-path',
        bins.chromePath,
        '--viewport-size',
        viewport,
        '--output-dir',
        tmp,
      ],
      { cwd: tmp },
    );
    try {
      await mcp.initialize();
      const tools = await mcp.listTools();
      const elapsed = nowMs() - t0;
      const rawJson = JSON.stringify(tools);
      rows.push({
        contender: 'Playwright MCP (`@playwright/mcp`)',
        transport: 'MCP stdio',
        status: 'OK',
        toolCount: tools.length,
        schemaBytes: utf8ByteLength(rawJson),
        estimatedTokens: countTokens(rawJson, exact),
        initAndListMs: round1(elapsed),
        note: 'Default browser capability toolset (no --caps vision/pdf/devtools)',
      });
    } finally {
      await mcp.close();
      rmSync(tmp, { recursive: true, force: true });
    }
  } else {
    rows.push({
      contender: 'Playwright MCP (`@playwright/mcp`)',
      transport: 'MCP stdio',
      status: 'SKIP',
      toolCount: null,
      schemaBytes: null,
      estimatedTokens: null,
      initAndListMs: null,
      note: 'playwright-mcp binary not found',
    });
  }

  // 3. Chrome DevTools MCP
  if (bins.chromeDevtoolsMcp && bins.chromePath) {
    const t0 = nowMs();
    const mcp = McpStdioClient.spawn([
      bins.chromeDevtoolsMcp,
      '--headless',
      '--isolated',
      '--executablePath',
      bins.chromePath,
      '--viewport',
      viewport,
    ]);
    try {
      await mcp.initialize();
      const tools = await mcp.listTools();
      const elapsed = nowMs() - t0;
      const rawJson = JSON.stringify(tools);
      rows.push({
        contender: 'Chrome DevTools MCP (`chrome-devtools-mcp`)',
        transport: 'MCP stdio',
        status: 'OK',
        toolCount: tools.length,
        schemaBytes: utf8ByteLength(rawJson),
        estimatedTokens: countTokens(rawJson, exact),
        initAndListMs: round1(elapsed),
        note: 'Default DevTools + Lighthouse + network/console/a11y toolset',
      });
    } finally {
      await mcp.close();
    }
  } else {
    rows.push({
      contender: 'Chrome DevTools MCP (`chrome-devtools-mcp`)',
      transport: 'MCP stdio',
      status: 'SKIP',
      toolCount: null,
      schemaBytes: null,
      estimatedTokens: null,
      initAndListMs: null,
      note: 'chrome-devtools-mcp binary not found',
    });
  }

  // 4. Vercel agent-browser (CLI mode)
  rows.push({
    contender: 'Vercel `agent-browser`',
    transport: 'CLI',
    status: 'SKIP',
    toolCount: null,
    schemaBytes: null,
    estimatedTokens: null,
    initAndListMs: null,
    note: 'CLI mode has no comparable tools/list response. Shell prompt costs are outside this measurement.',
  });

  // 5. CUA Driver MCP
  if (bins.cuaDriver) {
    const t0 = nowMs();
    const mcp = McpStdioClient.spawn([bins.cuaDriver, 'mcp']);
    try {
      await mcp.initialize();
      const tools = await mcp.listTools();
      const elapsed = nowMs() - t0;
      const rawJson = JSON.stringify(tools);
      rows.push({
        contender: 'CUA Driver (`cua-driver mcp`)',
        transport: 'MCP stdio',
        status: 'OK',
        toolCount: tools.length,
        schemaBytes: utf8ByteLength(rawJson),
        estimatedTokens: countTokens(rawJson, exact),
        initAndListMs: round1(elapsed),
        note: 'Full native desktop + browser CUA MCP toolset',
      });
    } finally {
      await mcp.close();
    }
  } else {
    rows.push({
      contender: 'CUA Driver (`cua-driver mcp`)',
      transport: 'MCP stdio',
      status: 'SKIP',
      toolCount: null,
      schemaBytes: null,
      estimatedTokens: null,
      initAndListMs: null,
      note: 'cua-driver binary not found',
    });
  }

  return rows;
}

export async function runMeasuredRounds(
  variant: string,
  warmup: number,
  rounds: number,
  fn: (iteration: number) => Promise<number>,
): Promise<number[]> {
  const samples: number[] = [];
  const total = warmup + rounds;
  for (let i = 0; i < total; i += 1) {
    try {
      const elapsed = round1(await fn(i));
      if (i >= warmup) samples.push(elapsed);
    } catch (cause) {
      const step = i < warmup ? `warmup ${i + 1}/${warmup}` : `sample ${i - warmup + 1}/${rounds}`;
      throw new Error(`${variant} failed at ${step}. ${String(cause)}`, { cause });
    }
  }
  return samples;
}

/**
 * Repeat every timed variant before sampling the first one again. Each block starts
 * fresh sessions and does its own warmup. Keep chronological samples, including tails.
 */
export async function runTimedBlocks<T extends B2Row | B4Row>(
  cfg: Pick<CliConfig, 'blocks' | 'rounds'>,
  run: () => Promise<T[]>,
): Promise<T[]> {
  const rows: T[] = [];
  for (let block = 0; block < cfg.blocks; block++) {
    let current: T[];
    try {
      current = await run();
    } catch (cause) {
      throw new Error(`Timed block ${block + 1}/${cfg.blocks} failed. ${String(cause)}`, { cause });
    }
    if (block && current.length !== rows.length) throw new Error('Contenders changed between blocks');
    for (const [i, row] of current.entries()) {
      const previous = rows[i];
      if (block && (!previous || row.contender !== previous.contender || row.status !== previous.status)) {
        throw new Error('Contenders changed between blocks');
      }
      if (row.status === 'OK' && (
        row.samplesMs.length !== cfg.rounds ||
        row.samplesMs.some(ms => !Number.isFinite(ms) || ms < 0) ||
        ('verifiedMutation' in row && !row.verifiedMutation)
      )) throw new Error('Incomplete timed block for ' + row.contender);
      if (previous) previous.samplesMs.push(...row.samplesMs);
      else rows.push({ ...row, samplesMs: [...row.samplesMs] });
    }
  }
  for (const row of rows) {
    if (row.status === 'OK') row.summaryMs = summarizeSamples(row.samplesMs);
  }
  return rows;
}

/** Ask for a native Eco Hand only when the CLI can make that guarantee.
 * Older CLIs can auto-select external browsers and mislabel their fallback.
 * Keep the legacy results comparable without inferring a specific engine.
 */
export async function ecoSelection(mcp: Pick<McpStdioClient, 'listTools'>) {
  const tools = await mcp.listTools();
  const schema = tools.find(t => t.name === 'hand_create')?.inputSchema;
  if (!schema) throw new Error('Cannot identify the hand_create driver capabilities');
  const properties = schema.properties as { driver?: { enum?: unknown } } | undefined;
  const choices = properties?.driver?.enum;
  const explicit = Array.isArray(choices) && choices.includes('native_http_eco');
  if (properties?.driver && !explicit) throw new Error('CLI does not advertise the native HTTP Eco driver');
  return {
    args: explicit ? { engine: 'eco', driver: 'native_http_eco' } : { engine: 'eco' },
    label: explicit ? 'Native HTTP Eco' : 'automatic driver, unverified',
    verify(created: Record<string, unknown>) {
      if (typeof created.hand_id !== 'string' || !created.hand_id || created.engine_mode !== 'eco') {
        throw new Error('Expected a live Eco Hand');
      }
      if (explicit && created.engine !== 'native_http_eco') {
        throw new Error('Daemon did not confirm native HTTP Eco');
      }
    },
  };
}

async function runB2ColdStart(
  bins: DiscoveredBinaries,
  baseUrl: string,
  cfg: CliConfig,
): Promise<B2Row[]> {
  const rows: B2Row[] = [];
  const docsUrl = `${baseUrl}/docs`;

  // 1. Sahasra Eco (warm daemon -> cold Eco Hand + first snapshot)
  if (bins.sahasraCli && bins.sahasraDaemon && bins.chromePath) {
    const daemon = await SahasraTestDaemon.start(bins);
    const mcp = daemon.spawnMcp();
    try {
      await mcp.initialize();
      const eco = await ecoSelection(mcp);
      const ecoSamples = await runMeasuredRounds('Sahasra Eco', cfg.warmup, cfg.rounds, async (iter) => {
        const t0 = nowMs();
        const created = parseJsonObject(
          extractToolText(
            await mcp.callTool('hand_create', {
              name: `b2-eco-${iter}`,
              ...eco.args,
              url: docsUrl,
            }),
          ),
        );
        eco.verify(created);
        const handId = String(created.hand_id ?? '');
        try {
          const snap = parseJsonObject(
            extractToolText(await mcp.callTool('hand_snapshot', { hand_id: handId })),
          );
          const elapsed = nowMs() - t0;
          const text = extractSahasraSnapshotText(snap);
          verifyPage(text, docsUrl);
          return elapsed;
        } finally {
          await mcp.callTool('hand_close', { hand_id: handId });
        }
      });
      rows.push({
        contender: 'Sahasra `eco` (' + eco.label + ')',
        scope: 'Warm daemon -> cold Eco Hand + /docs snapshot',
        status: 'OK',
        summaryMs: summarizeSamples(ecoSamples),
        samplesMs: ecoSamples,
        note: 'Created a fresh Eco Hand on the running daemon (' + eco.label + ')',
      });

      // 2. Sahasra Full (warm daemon -> cold Chromium Hand + first snapshot)
      const fullWarmSamples = await runMeasuredRounds('Sahasra Full (warm daemon)', cfg.warmup, cfg.rounds, async (iter) => {
        const t0 = nowMs();
        const created = parseJsonObject(
          extractToolText(
            await mcp.callTool('hand_create', {
              name: `b2-full-${iter}`,
              engine: 'full',
              url: docsUrl,
            }),
          ),
        );
        const handId = String(created.hand_id ?? '');
        try {
          const snap = parseJsonObject(
            extractToolText(await mcp.callTool('hand_snapshot', { hand_id: handId })),
          );
          const elapsed = nowMs() - t0;
          const text = extractSahasraSnapshotText(snap);
          verifyPage(text, docsUrl);
          return elapsed;
        } finally {
          await mcp.callTool('hand_close', { hand_id: handId });
        }
      });
      rows.push({
        contender: 'Sahasra `full` (warm daemon -> cold Chromium)',
        scope: 'Warm daemon -> cold Chromium Hand + /docs snapshot',
        status: 'OK',
        summaryMs: summarizeSamples(fullWarmSamples),
        samplesMs: fullWarmSamples,
        note: 'Standard daemonized Sahasra workflow; spawns fresh headless Chrome per cold pool',
      });
    } finally {
      await mcp.close();
      await daemon.stop();
    }

    // 3. Sahasra Full (cold daemon + cold MCP + cold Chromium Hand + first snapshot)
    const fullColdAllSamples = await runMeasuredRounds('Sahasra Full (cold daemon)', cfg.warmup, cfg.rounds, async (iter) => {
      const t0 = nowMs();
      const daemon = await SahasraTestDaemon.start(bins);
      const mcp = daemon.spawnMcp();
      try {
        await mcp.initialize();
        const created = parseJsonObject(
          extractToolText(
            await mcp.callTool('hand_create', {
              name: `b2-cold-${iter}`,
              engine: 'full',
              url: docsUrl,
            }),
          ),
        );
        const handId = String(created.hand_id ?? '');
        const snap = parseJsonObject(
          extractToolText(await mcp.callTool('hand_snapshot', { hand_id: handId })),
        );
        const elapsed = nowMs() - t0;
        verifyPage(extractSahasraSnapshotText(snap), docsUrl);
        await mcp.callTool('hand_close', { hand_id: handId });
        return elapsed;
      } finally {
        await mcp.close();
        await daemon.stop();
      }
    });
    rows.push({
      contender: 'Sahasra `full` (cold daemon + MCP + Chrome)',
      scope: 'Cold sahasrad + MCP init + cold Chrome + /docs snapshot',
      status: 'OK',
      summaryMs: summarizeSamples(fullColdAllSamples),
      samplesMs: fullColdAllSamples,
      note: 'Worst-case cold boot from zero running processes (timer stops at first snapshot, before teardown)',
    });
  }

  // 4. Playwright MCP
  if (bins.playwrightMcp && bins.chromePath) {
    const samples = await runMeasuredRounds('Playwright MCP', cfg.warmup, cfg.rounds, async () => {
      const tmp = mkdtempSync(join(tmpdir(), 'pw-b2-'));
      const t0 = nowMs();
      const mcp = McpStdioClient.spawn(
        [
          bins.playwrightMcp!,
          '--headless',
          '--isolated',
          '--executable-path',
          bins.chromePath!,
          '--viewport-size',
          viewport,
          '--output-dir',
          tmp,
        ],
        { cwd: tmp },
      );
      try {
        await mcp.initialize();
        const navigation = await mcp.callTool('browser_navigate', { url: docsUrl });
        let text = resolvePlaywrightSnapshotText(extractToolText(navigation), tmp);
        if (!text.includes('Search documentation')) {
          text = resolvePlaywrightSnapshotText(extractToolText(await mcp.callTool('browser_snapshot', {})), tmp);
        }
        const elapsed = nowMs() - t0;
        verifyPage(text, docsUrl);
        await mcp.callTool('browser_close', {});
        return elapsed;
      } finally {
        await mcp.close();
        rmSync(tmp, { recursive: true, force: true });
      }
    });
    rows.push({
      contender: 'Playwright MCP (`@playwright/mcp`)',
      scope: 'Cold MCP + Chrome -> navigate (snapshot requested only if missing)',
      status: 'OK',
      summaryMs: summarizeSamples(samples),
      samplesMs: samples,
      note: 'Uses cached local binary directly (timer stops at first snapshot, before teardown)',
    });
  }

  // 5. Chrome DevTools MCP
  if (bins.chromeDevtoolsMcp && bins.chromePath) {
    const samples = await runMeasuredRounds('Chrome DevTools MCP (snapshot)', cfg.warmup, cfg.rounds, async () => {
      const t0 = nowMs();
      const mcp = McpStdioClient.spawn([
        bins.chromeDevtoolsMcp!,
        '--headless',
        '--isolated',
        '--executablePath',
        bins.chromePath!,
        '--viewport',
        viewport,
      ]);
      try {
        await mcp.initialize();
        const pg = await mcp.callTool('new_page', { url: docsUrl });
        const pageId = parseChromeDevtoolsPageId(extractToolText(pg));
        const snap = await mcp.callTool('take_snapshot', { pageId });
        const elapsed = nowMs() - t0;
        const text = extractToolText(snap);
        verifyPage(text, docsUrl);
        return elapsed;
      } finally {
        await mcp.close();
      }
    });
    rows.push({
      contender: 'Chrome DevTools MCP (`chrome-devtools-mcp`)',
      scope: 'Cold MCP + Chrome -> new_page + take_snapshot',
      status: 'OK',
      summaryMs: summarizeSamples(samples),
      samplesMs: samples,
      note: 'Uses cached local binary directly (timer stops at first snapshot, before teardown)',
    });
  }

  // 6. Vercel agent-browser
  if (bins.agentBrowser) {
    const samples = await runMeasuredRounds('agent-browser', cfg.warmup, cfg.rounds, async (iter) => {
      const sess = `h2h_b2_${Date.now()}_${iter}`;
      const t0 = nowMs();
      try {
        await runAgentBrowser(bins.agentBrowser!, sess, ['open', docsUrl]);
        const snap = await runAgentBrowser(bins.agentBrowser!, sess, ['snapshot', '-c']);
        const elapsed = nowMs() - t0;
        verifyPage(snap.stdout, docsUrl);
        return elapsed;
      } finally {
        await runAgentBrowser(bins.agentBrowser!, sess, ['close']);
      }
    });
    rows.push({
      contender: 'Vercel `agent-browser`',
      scope: 'Cold session + Chrome -> open + snapshot -c',
      status: 'OK',
      summaryMs: summarizeSamples(samples),
      samplesMs: samples,
      note: 'Native Rust CLI + headless Chrome daemon spawned on first open (timer stops before close)',
    });
  }

  // 7. DevTools capture (cold Chrome -> navigate + PNG)
  if (bins.chromeDevtoolsMcp && bins.chromePath) {
    const samples = await runMeasuredRounds('Chrome DevTools MCP (PNG)', cfg.warmup, cfg.rounds, async () => {
      const t0 = nowMs();
      const mcp = McpStdioClient.spawn([
        bins.chromeDevtoolsMcp!,
        '--headless',
        '--isolated',
        '--executablePath',
        bins.chromePath!,
        '--viewport',
        viewport,
      ]);
      try {
        await mcp.initialize();
        const pg = await mcp.callTool('new_page', { url: docsUrl });
        const pageId = parseChromeDevtoolsPageId(extractToolText(pg));
        const shot = await mcp.callTool('take_screenshot', { pageId, format: 'png' });
        const elapsed = nowMs() - t0;
        pngBytes(shot, viewport);
        // Confirm the capture target outside the timing window.
        verifyPage(extractToolText(await mcp.callTool('take_snapshot', { pageId })), docsUrl);
        return elapsed;
      } finally {
        await mcp.close();
      }
    });
    rows.push({
      contender: 'Chrome DevTools MCP (PNG capture)',
      scope: 'Cold MCP + Chrome through navigation and PNG capture',
      status: 'OK',
      summaryMs: summarizeSamples(samples),
      samplesMs: samples,
      note: 'Includes MCP startup, initialization, navigation and screenshot. Checks image dimensions, chunk checksums, scanline data and the docs page after timing. Excludes inference and teardown.',
    });
  }

  return rows;
}

async function runB3SnapshotTokens(bins: DiscoveredBinaries, baseUrl: string, exact: boolean): Promise<B3Row[]> {
  const rows: B3Row[] = [];

  // 1-4. Sahasra (full compact, full include_text, full raw MCP JSON, eco compact)
  if (bins.sahasraCli && bins.sahasraDaemon && bins.chromePath) {
    const daemon = await SahasraTestDaemon.start(bins);
    const mcp = daemon.spawnMcp();
    try {
      await mcp.initialize();

      // Full Hand across 4 pages
      const createdFull = parseJsonObject(
        extractToolText(
          await mcp.callTool('hand_create', {
            name: 'b3-full',
            engine: 'full',
            url: `${baseUrl}/docs`,
          }),
        ),
      );
      const fullId = String(createdFull.hand_id ?? '');

      const fullCompactPages: Partial<Record<FixturePath, PagePayloadMetrics>> = {};
      const fullTextPages: Partial<Record<FixturePath, PagePayloadMetrics>> = {};
      const fullRawMcpPages: Partial<Record<FixturePath, PagePayloadMetrics>> = {};

      for (const path of FIXTURE_PAGES) {
        await mcp.callTool('hand_navigate', { hand_id: fullId, url: `${baseUrl}${path}` });
        const rawCompact = extractToolText(await mcp.callTool('hand_snapshot', { hand_id: fullId }));
        const objCompact = parseJsonObject(rawCompact);
        const textCompact = extractSahasraSnapshotText(objCompact);
        verifyPage(textCompact, baseUrl + path);
        fullCompactPages[path] = {
          bytes: utf8ByteLength(textCompact),
          tokens: countTokens(textCompact, exact),
        };
        fullRawMcpPages[path] = {
          bytes: utf8ByteLength(rawCompact),
          tokens: countTokens(rawCompact, exact),
        };

        const rawWithText = extractToolText(
          await mcp.callTool('hand_snapshot', { hand_id: fullId, include_text: true }),
        );
        const objWithText = parseJsonObject(rawWithText);
        const textWithStatic = extractSahasraSnapshotText(objWithText);
        fullTextPages[path] = {
          bytes: utf8ByteLength(textWithStatic),
          tokens: countTokens(textWithStatic, exact),
        };
      }

      // Post-action delta on /spa (interactive compact diff vs 1-RTT include_text diff)
      await mcp.callTool('hand_navigate', { hand_id: fullId, url: `${baseUrl}/spa` });
      const spaCompactText = extractSahasraSnapshotText(
        parseJsonObject(extractToolText(await mcp.callTool('hand_snapshot', { hand_id: fullId }))),
      );
      const searchRef = parseSahasraHandle(spaCompactText, 'Filter hands');
      const btnRef = parseSahasraHandle(spaCompactText, 'Increment Counter');

      const batchDiffRaw = extractToolText(
        await mcp.callTool('hand_batch', {
          hand_id: fullId,
          steps: [
            { action: 'fill', ref: searchRef, text: 'eco' },
            { action: 'click', ref: btnRef },
          ],
          return_diff: true,
        }),
      );
      const batchDiffObj = parseJsonObject(batchDiffRaw);
      const compactDiffText = String(batchDiffObj.diff ?? '');
      // Compact deltas omit static status text. Verify separately, without
      // adding this snapshot to the payload measured above.
      verifyMutation(extractSahasraSnapshotText(parseJsonObject(extractToolText(
        await mcp.callTool('hand_snapshot', { hand_id: fullId, include_text: true }),
      ))));

      // Reset /spa, capture include_text baseline, and execute 1-RTT hand_batch(return_diff=true, include_text=true)
      await mcp.callTool('hand_navigate', { hand_id: fullId, url: `${baseUrl}/spa` });
      const spaTextBase = extractSahasraSnapshotText(
        parseJsonObject(
          extractToolText(
            await mcp.callTool('hand_snapshot', { hand_id: fullId, include_text: true }),
          ),
        ),
      );
      verifyInitial(spaTextBase);
      const searchRef2 = parseSahasraHandle(spaTextBase, 'Filter hands');
      const btnRef2 = parseSahasraHandle(spaTextBase, 'Increment Counter');
      const includeTextDiffRaw = extractToolText(
        await mcp.callTool('hand_batch', {
          hand_id: fullId,
          steps: [
            { action: 'fill', ref: searchRef2, text: 'eco' },
            { action: 'click', ref: btnRef2 },
          ],
          return_diff: true,
          include_text: true,
        }),
      );
      const includeTextDiffObj = parseJsonObject(includeTextDiffRaw);
      const includeTextDiffText = String(includeTextDiffObj.diff ?? '');
      verifyMutation(includeTextDiffText);

      await mcp.callTool('hand_close', { hand_id: fullId });

      rows.push({
        contender: 'Sahasra `full` (compact text / CLI & `hand_navigate`)',
        mode: 'Interactive AXTree (`snapshot`)',
        status: 'OK',
        pages: fullCompactPages,
        postActionSpa: {
          bytes: utf8ByteLength(compactDiffText),
          tokens: countTokens(compactDiffText, exact),
          containsLiveEvents1: compactDiffText.includes('Live events: 1'),
          note: 'Interactive-only delta; omits static text unless include_text=true',
        },
        note: 'Compact AXTree string emitted by CLI `hand snapshot`, `hand_navigate(return_snapshot=true)`, and `hand_batch(return_diff=true)`',
      });

      rows.push({
        contender: 'Sahasra `full` (`include_text=true`)',
        mode: 'Interactive + visible text (`snapshot`)',
        status: 'OK',
        pages: fullTextPages,
        postActionSpa: {
          bytes: utf8ByteLength(includeTextDiffText),
          tokens: countTokens(includeTextDiffText, exact),
          containsLiveEvents1: includeTextDiffText.includes('Live events: 1'),
          note: '1-RTT `hand_batch(return_diff=true, include_text=true)` captures `Live events: 1` directly',
        },
        note: 'Opt-in visible `<p>`/status text mode',
      });

      rows.push({
        contender: 'Sahasra `full` (raw MCP `hand_snapshot` wire JSON)',
        mode: 'Compact MCP wire JSON (default `include_nodes=false`)',
        status: 'OK',
        pages: fullRawMcpPages,
        postActionSpa: {
          bytes: utf8ByteLength(includeTextDiffRaw),
          tokens: countTokens(includeTextDiffRaw, exact),
          containsLiveEvents1: includeTextDiffRaw.includes('Live events: 1'),
          note: 'Full raw MCP tool JSON returned by 1-RTT `hand_batch(return_diff=true, include_text=true)`',
        },
        note: 'Exact MCP wire payload received by the LLM (compact JSON, `nodes[]` opt-in via `include_nodes=true`)',
      });

      // Eco Hand across 4 pages
      const eco = await ecoSelection(mcp);
      const createdEco = parseJsonObject(
        extractToolText(
          await mcp.callTool('hand_create', {
            name: 'b3-eco',
            ...eco.args,
            url: `${baseUrl}/docs`,
          }),
        ),
      );
      eco.verify(createdEco);
      const ecoId = String(createdEco.hand_id ?? '');
      const ecoPages: Partial<Record<FixturePath, PagePayloadMetrics>> = {};
      for (const path of FIXTURE_PAGES) {
        await mcp.callTool('hand_navigate', { hand_id: ecoId, url: `${baseUrl}${path}` });
        const snapObj = parseJsonObject(
          extractToolText(await mcp.callTool('hand_snapshot', { hand_id: ecoId })),
        );
        const text = extractSahasraSnapshotText(snapObj);
        verifyPage(text, baseUrl + path);
        ecoPages[path] = {
          bytes: utf8ByteLength(text),
          tokens: countTokens(text, exact),
        };
      }
      await mcp.callTool('hand_close', { hand_id: ecoId });

      rows.push({
        contender: 'Sahasra `eco` (' + eco.label + ')',
        mode: 'Eco compact text (`snapshot.text`)',
        status: 'OK',
        pages: ecoPages,
        postActionSpa: null,
        note: 'Eco snapshots only. The interaction benchmark uses Full Chromium.',
      });
    } finally {
      await mcp.close();
      await daemon.stop();
    }
  }

  // 5. Playwright MCP
  if (bins.playwrightMcp && bins.chromePath) {
    const tmp = mkdtempSync(join(tmpdir(), 'pw-b3-'));
    const mcp = McpStdioClient.spawn(
      [
        bins.playwrightMcp,
        '--headless',
        '--isolated',
        '--executable-path',
        bins.chromePath,
        '--viewport-size',
        viewport,
        '--output-dir',
        tmp,
      ],
      { cwd: tmp },
    );
    try {
      await mcp.initialize();
      const pages: Partial<Record<FixturePath, PagePayloadMetrics>> = {};
      for (const path of FIXTURE_PAGES) {
        await mcp.callTool('browser_navigate', { url: `${baseUrl}${path}` });
        const snapText = extractToolText(await mcp.callTool('browser_snapshot', {}));
        const resolved = resolvePlaywrightSnapshotText(snapText, tmp);
        verifyPage(resolved, baseUrl + path);
        pages[path] = {
          bytes: utf8ByteLength(resolved),
          tokens: countTokens(resolved, exact),
        };
      }
      // Post-action on /spa
      await mcp.callTool('browser_navigate', { url: `${baseUrl}/spa` });
      const spaSnap = resolvePlaywrightSnapshotText(
        extractToolText(await mcp.callTool('browser_snapshot', {})),
        tmp,
      );
      verifyInitial(spaSnap);
      const searchRef = /searchbox "Filter hands" \[ref=([^\]]+)\]/.exec(spaSnap)?.[1] ?? '';
      const btnRef = /button "Increment Counter" \[ref=([^\]]+)\]/.exec(spaSnap)?.[1] ?? '';
      await mcp.callTool('browser_type', { target: searchRef, text: 'eco' });
      const clickRes = await mcp.callTool('browser_click', { target: btnRef });
      const postSnap = resolvePlaywrightSnapshotText(extractToolText(clickRes), tmp);
      verifyMutation(postSnap);
      await mcp.callTool('browser_close', {});
      rows.push({
        contender: 'Playwright MCP (`@playwright/mcp`)',
        mode: 'Full ARIA YAML (`browser_snapshot`)',
        status: 'OK',
        pages,
        postActionSpa: {
          bytes: utf8ByteLength(postSnap),
          tokens: countTokens(postSnap, exact),
          containsLiveEvents1: postSnap.includes('Live events: 1'),
          note: 'Full YAML snapshot returned (or offloaded to .yml file) after action; no built-in delta mode',
        },
        note: 'Full accessibility tree with text & generic wrappers',
      });
    } finally {
      await mcp.close();
      rmSync(tmp, { recursive: true, force: true });
    }
  }

  // 6. Chrome DevTools MCP + 8. PNG baseline (using same real headless Chrome)
  if (bins.chromeDevtoolsMcp && bins.chromePath) {
    const mcp = McpStdioClient.spawn([
      bins.chromeDevtoolsMcp,
      '--headless',
      '--isolated',
      '--executablePath',
      bins.chromePath,
      '--viewport',
      viewport,
    ]);
    try {
      await mcp.initialize();
      const firstPage = await mcp.callTool('new_page', { url: `${baseUrl}/docs` });
      const pageId = parseChromeDevtoolsPageId(extractToolText(firstPage));

      const cdPages: Partial<Record<FixturePath, PagePayloadMetrics>> = {};
      const pngPages: Partial<Record<FixturePath, PagePayloadMetrics>> = {};

      for (const path of FIXTURE_PAGES) {
        if (path !== '/docs') {
          await mcp.callTool('navigate_page', { pageId, url: `${baseUrl}${path}` });
        }
        const snapText = extractToolText(await mcp.callTool('take_snapshot', { pageId }));
        verifyPage(snapText, baseUrl + path);
        cdPages[path] = {
          bytes: utf8ByteLength(snapText),
          tokens: countTokens(snapText, exact),
        };
        const shot = await mcp.callTool('take_screenshot', { pageId, format: 'png' });
        pngPages[path] = {
          bytes: pngBytes(shot, viewport),
          tokens: null,
        };
      }

      // Post-action on /spa
      await mcp.callTool('navigate_page', { pageId, url: `${baseUrl}/spa` });
      const spaSnap = extractToolText(await mcp.callTool('take_snapshot', { pageId }));
      verifyInitial(spaSnap);
      const searchUid = /uid=([^\s]+)\s+searchbox\s+"Filter hands"/.exec(spaSnap)?.[1] ?? '';
      const btnUid = /uid=([^\s]+)\s+button\s+"Increment Counter"/.exec(spaSnap)?.[1] ?? '';
      await mcp.callTool('fill', { pageId, uid: searchUid, value: 'eco' });
      const clickText = extractToolText(
        await mcp.callTool('click', { pageId, uid: btnUid, includeSnapshot: true }),
      );
      verifyMutation(clickText);
      const postShot = await mcp.callTool('take_screenshot', { pageId, format: 'png' });

      rows.push({
        contender: 'Chrome DevTools MCP (`chrome-devtools-mcp`)',
        mode: 'Full a11y tree (`take_snapshot`)',
        status: 'OK',
        pages: cdPages,
        postActionSpa: {
          bytes: utf8ByteLength(clickText),
          tokens: countTokens(clickText, exact),
          containsLiveEvents1: clickText.includes('Live events: 1'),
          note: 'Full snapshot returned inline via `click(includeSnapshot=true)`',
        },
        note: 'Clean indented Chrome AXTree with `uid=` handles; includes all static text',
      });

      rows.push({
        contender: 'Chrome DevTools MCP (PNG capture)',
        mode: 'PNG bytes only (no model inference)',
        status: 'OK',
        pages: pngPages,
        postActionSpa: {
          bytes: pngBytes(postShot, viewport),
          tokens: null,
          containsLiveEvents1: null,
          note: 'Visual page content was not graded.',
        },
        note: 'PNG dimensions, checksums and scanline data verified. No image-token conversion.',
      });
    } finally {
      await mcp.close();
    }
  }

  // 7. Vercel agent-browser (`-i -c` interactive compact & `-c` full compact + `--delta`)
  if (bins.agentBrowser) {
    const sess = `h2h_b3_${Date.now()}`;
    try {
      const abInteractivePages: Partial<Record<FixturePath, PagePayloadMetrics>> = {};
      const abCompactPages: Partial<Record<FixturePath, PagePayloadMetrics>> = {};

      for (const path of FIXTURE_PAGES) {
        await runAgentBrowser(bins.agentBrowser, sess, ['open', `${baseUrl}${path}`]);
        const ic = await runAgentBrowser(bins.agentBrowser, sess, ['snapshot', '-i', '-c']);
        abInteractivePages[path] = {
          bytes: utf8ByteLength(ic.stdout),
          tokens: countTokens(ic.stdout, exact),
        };
        const comp = await runAgentBrowser(bins.agentBrowser, sess, ['snapshot', '-c']);
        verifyPage(comp.stdout, baseUrl + path);
        abCompactPages[path] = {
          bytes: utf8ByteLength(comp.stdout),
          tokens: countTokens(comp.stdout, exact),
        };
      }

      // Post-action delta on /spa
      await runAgentBrowser(bins.agentBrowser, sess, ['open', `${baseUrl}/spa`]);
      const baseDelta = await runAgentBrowser(bins.agentBrowser, sess, ['snapshot', '-c', '--delta']);
      verifyInitial(baseDelta.stdout);
      const searchRef = /searchbox "Filter hands" \[ref=([^\]]+)\]/.exec(baseDelta.stdout)?.[1] ?? '';
      const btnRef = /button "Increment Counter" \[ref=([^\]]+)\]/.exec(baseDelta.stdout)?.[1] ?? '';
      await runAgentBrowser(bins.agentBrowser, sess, ['fill', `@${searchRef}`, 'eco']);
      await runAgentBrowser(bins.agentBrowser, sess, ['click', `@${btnRef}`]);
      const postDelta = await runAgentBrowser(bins.agentBrowser, sess, ['snapshot', '-c', '--delta']);
      verifyMutation(postDelta.stdout);

      rows.push({
        contender: 'Vercel `agent-browser` (`snapshot -i -c`)',
        mode: 'Interactive compact AXTree',
        status: 'OK',
        pages: abInteractivePages,
        postActionSpa: null,
        note: 'Interactive-only mode (`-i -c`) omits non-interactive status text (`Live events: 1`)',
      });

      rows.push({
        contender: 'Vercel `agent-browser` (`snapshot -c` + `--delta`)',
        mode: 'Text-preserving compact + `--delta`',
        status: 'OK',
        pages: abCompactPages,
        postActionSpa: {
          bytes: utf8ByteLength(postDelta.stdout),
          tokens: countTokens(postDelta.stdout, exact),
          containsLiveEvents1: postDelta.stdout.includes('Live events: 1'),
          note: 'Structural `--delta` preserves status text (`Live events: 1`)',
        },
        note: 'Compact mode keeps visible/status text and trims empty structural wrappers',
      });
    } finally {
      await runAgentBrowser(bins.agentBrowser, sess, ['close']);
    }
  }

  return rows;
}

async function b4Step<T>(label: string, fn: () => T | Promise<T>): Promise<T> {
  try {
    return await fn();
  } catch (cause) {
    throw new Error(`B4 ${label} failed. ${String(cause)}`, { cause });
  }
}

export async function runB4InteractionLatency(
  bins: DiscoveredBinaries,
  baseUrl: string,
  cfg: Pick<CliConfig, 'warmup' | 'rounds'>,
): Promise<B4Row[]> {
  const rows: B4Row[] = [];
  const spaUrl = `${baseUrl}/spa`;

  // 1-3. Sahasra Full: 1-RTT batch, 2-RTT batch+text-diff, 3-RTT act+act+text-diff
  if (bins.sahasraCli && bins.sahasraDaemon && bins.chromePath) {
    const { daemon, mcp } = await b4Step('Sahasra Full setup', async () => {
      const daemon = await SahasraTestDaemon.start(bins);
      const mcp = daemon.spawnMcp();
      return { daemon, mcp };
    });
    try {
      const handId = await b4Step('Sahasra Full setup', async () => {
        await mcp.initialize();
        const created = parseJsonObject(
          extractToolText(
            await mcp.callTool('hand_create', {
              name: 'b4-full',
              engine: 'full',
              url: spaUrl,
            }),
          ),
        );
        return String(created.hand_id ?? '');
      });

      // 1-RTT hand_batch(return_diff=true, include_text=true) — verifies Live events: 1 directly in 1 call!
      const batch1Samples = await runMeasuredRounds('B4 Sahasra Full 1-RTT batch', cfg.warmup, cfg.rounds, async () => {
        await mcp.callTool('hand_navigate', { hand_id: handId, url: spaUrl });
        const snapText = extractSahasraSnapshotText(
          parseJsonObject(
            extractToolText(
              await mcp.callTool('hand_snapshot', { hand_id: handId, include_text: true }),
            ),
          ),
        );
        verifyInitial(snapText);
        const searchRef = parseSahasraHandle(snapText, 'Filter hands');
        const btnRef = parseSahasraHandle(snapText, 'Increment Counter');

        const t0 = nowMs();
        const res = await mcp.callTool('hand_batch', {
          hand_id: handId,
          steps: [
            { action: 'fill', ref: searchRef, text: 'eco' },
            { action: 'click', ref: btnRef },
          ],
          return_diff: true,
          include_text: true,
        });
        const elapsed = nowMs() - t0;
        const resText = extractToolText(res);
        if (res.isError) {
          throw new Error(`hand_batch failed: ${resText}`);
        }
        verifyMutation(resText);
        return elapsed;
      });
      rows.push({
        contender: 'Sahasra `full` (`hand_batch` 1-RTT + text diff)',
        flow: 'hand_batch([fill, click], return_diff=true, include_text=true)',
        roundTrips: 1,
        status: 'OK',
        verifiedMutation: true,
        summaryMs: summarizeSamples(batch1Samples),
        samplesMs: batch1Samples,
        note: 'Single MCP round-trip verifying `Live events: 1` directly inside the compact diff response',
      });

      // 2-RTT hand_batch + hand_snapshot(mode=diff, include_text=true)
      const batch2Samples = await runMeasuredRounds('B4 Sahasra Full 2-RTT batch', cfg.warmup, cfg.rounds, async () => {
        await mcp.callTool('hand_navigate', { hand_id: handId, url: spaUrl });
        const snapText = extractSahasraSnapshotText(
          parseJsonObject(
            extractToolText(
              await mcp.callTool('hand_snapshot', { hand_id: handId, include_text: true }),
            ),
          ),
        );
        verifyInitial(snapText);
        const searchRef = parseSahasraHandle(snapText, 'Filter hands');
        const btnRef = parseSahasraHandle(snapText, 'Increment Counter');

        const t0 = nowMs();
        await mcp.callTool('hand_batch', {
          hand_id: handId,
          steps: [
            { action: 'fill', ref: searchRef, text: 'eco' },
            { action: 'click', ref: btnRef },
          ],
        });
        const diffText = extractToolText(
          await mcp.callTool('hand_snapshot', {
            hand_id: handId,
            mode: 'diff',
            include_text: true,
          }),
        );
        const elapsed = nowMs() - t0;
        verifyMutation(diffText);
        return elapsed;
      });
      rows.push({
        contender: 'Sahasra `full` (2-RTT batch + text diff)',
        flow: 'hand_batch([fill, click]) + hand_snapshot(diff, include_text)',
        roundTrips: 2,
        status: 'OK',
        verifiedMutation: true,
        summaryMs: summarizeSamples(batch2Samples),
        samplesMs: batch2Samples,
        note: 'Verifies `Live events: 1` directly inside the timed snapshot diff response',
      });

      // 3-RTT hand_act(fill) + hand_act(click) + hand_snapshot(diff, include_text)
      const act3Samples = await runMeasuredRounds('B4 Sahasra Full 3-RTT step-by-step', cfg.warmup, cfg.rounds, async () => {
        await mcp.callTool('hand_navigate', { hand_id: handId, url: spaUrl });
        const snapText = extractSahasraSnapshotText(
          parseJsonObject(
            extractToolText(
              await mcp.callTool('hand_snapshot', { hand_id: handId, include_text: true }),
            ),
          ),
        );
        verifyInitial(snapText);
        const searchRef = parseSahasraHandle(snapText, 'Filter hands');
        const btnRef = parseSahasraHandle(snapText, 'Increment Counter');

        const t0 = nowMs();
        await mcp.callTool('hand_act', {
          hand_id: handId,
          action: 'fill',
          ref: searchRef,
          text: 'eco',
        });
        await mcp.callTool('hand_act', {
          hand_id: handId,
          action: 'click',
          ref: btnRef,
        });
        const diffText = extractToolText(
          await mcp.callTool('hand_snapshot', {
            hand_id: handId,
            mode: 'diff',
            include_text: true,
          }),
        );
        const elapsed = nowMs() - t0;
        verifyMutation(diffText);
        return elapsed;
      });
      rows.push({
        contender: 'Sahasra `full` (3-RTT step-by-step)',
        flow: 'hand_act(fill) + hand_act(click) + hand_snapshot(diff, include_text)',
        roundTrips: 3,
        status: 'OK',
        verifiedMutation: true,
        summaryMs: summarizeSamples(act3Samples),
        samplesMs: act3Samples,
        note: 'Unbatched sequential MCP calls for apples-to-apples multi-RTT comparison',
      });

      await b4Step('Sahasra Full hand_close', () => mcp.callTool('hand_close', { hand_id: handId }));
    } finally {
      await mcp.close();
      await daemon.stop();
    }
  }

  // 4. Playwright MCP (2-RTT browser_type + browser_click)
  if (bins.playwrightMcp && bins.chromePath) {
    const { tmp, mcp } = await b4Step('Playwright MCP setup', async () => {
      const tmp = mkdtempSync(join(tmpdir(), 'pw-b4-'));
      const mcp = McpStdioClient.spawn(
        [
          bins.playwrightMcp!,
          '--headless',
          '--isolated',
          '--executable-path',
          bins.chromePath!,
          '--viewport-size',
          viewport,
          '--output-dir',
          tmp,
        ],
        { cwd: tmp },
      );
      return { tmp, mcp };
    });
    try {
      await b4Step('Playwright MCP setup', () => mcp.initialize());
      const samples = await runMeasuredRounds('B4 Playwright MCP', cfg.warmup, cfg.rounds, async () => {
        await mcp.callTool('browser_navigate', { url: spaUrl });
        const snap = resolvePlaywrightSnapshotText(
          extractToolText(await mcp.callTool('browser_snapshot', {})),
          tmp,
        );
        verifyInitial(snap);
        const searchRef = /searchbox "Filter hands" \[ref=([^\]]+)\]/.exec(snap)?.[1] ?? '';
        const btnRef = /button "Increment Counter" \[ref=([^\]]+)\]/.exec(snap)?.[1] ?? '';

        const t0 = nowMs();
        await mcp.callTool('browser_type', { target: searchRef, text: 'eco' });
        const clickRes = await mcp.callTool('browser_click', { target: btnRef });
        const postSnap = resolvePlaywrightSnapshotText(extractToolText(clickRes), tmp);
        const elapsed = nowMs() - t0;
        verifyMutation(postSnap);
        return elapsed;
      });
      await b4Step('Playwright MCP browser_close', () => mcp.callTool('browser_close', {}));
      rows.push({
        contender: 'Playwright MCP (`@playwright/mcp`)',
        flow: 'browser_type + browser_click (auto snapshot)',
        roundTrips: 2,
        status: 'OK',
        verifiedMutation: true,
        summaryMs: summarizeSamples(samples),
        samplesMs: samples,
        note: 'Default Playwright action waits and automatic snapshots',
      });
    } finally {
      await mcp.close();
      rmSync(tmp, { recursive: true, force: true });
    }
  }

  // 5. Chrome DevTools MCP (2-RTT fill + click(includeSnapshot=true))
  if (bins.chromeDevtoolsMcp && bins.chromePath) {
    const mcp = await b4Step('Chrome DevTools MCP setup', async () => {
      return McpStdioClient.spawn([
        bins.chromeDevtoolsMcp!,
        '--headless',
        '--isolated',
        '--executablePath',
        bins.chromePath!,
        '--viewport',
        viewport,
      ]);
    });
    try {
      const pageId = await b4Step('Chrome DevTools MCP setup', async () => {
        await mcp.initialize();
        const pg = await mcp.callTool('new_page', { url: spaUrl });
        return parseChromeDevtoolsPageId(extractToolText(pg));
      });
      const samples = await runMeasuredRounds('B4 Chrome DevTools MCP', cfg.warmup, cfg.rounds, async (i) => {
        if (i > 0) {
          await mcp.callTool('navigate_page', { pageId, url: spaUrl });
        }
        const snap = extractToolText(await mcp.callTool('take_snapshot', { pageId }));
        verifyInitial(snap);
        const searchUid = /uid=([^\s]+)\s+searchbox\s+"Filter hands"/.exec(snap)?.[1] ?? '';
        const btnUid = /uid=([^\s]+)\s+button\s+"Increment Counter"/.exec(snap)?.[1] ?? '';

        const t0 = nowMs();
        await mcp.callTool('fill', { pageId, uid: searchUid, value: 'eco' });
        const clickText = extractToolText(
          await mcp.callTool('click', { pageId, uid: btnUid, includeSnapshot: true }),
        );
        const elapsed = nowMs() - t0;
        verifyMutation(clickText);
        return elapsed;
      });
      rows.push({
        contender: 'Chrome DevTools MCP (`chrome-devtools-mcp`)',
        flow: 'fill + click(includeSnapshot=true)',
        roundTrips: 2,
        status: 'OK',
        verifiedMutation: true,
        summaryMs: summarizeSamples(samples),
        samplesMs: samples,
        note: 'Returns inline full a11y snapshot directly from click tool',
      });
    } finally {
      await mcp.close();
    }
  }

  // 6. Vercel agent-browser (3 CLI calls: fill + click + snapshot -c --delta)
  const agentBrowser = bins.agentBrowser;
  if (agentBrowser) {
    const sess = `h2h_b4_${Date.now()}`;
    try {
      const samples = await runMeasuredRounds('B4 agent-browser', cfg.warmup, cfg.rounds, async () => {
        await runAgentBrowser(agentBrowser, sess, ['open', spaUrl]);
        const base = await runAgentBrowser(agentBrowser, sess, ['snapshot', '-c', '--delta']);
        verifyInitial(base.stdout);
        const searchRef = /searchbox "Filter hands" \[ref=([^\]]+)\]/.exec(base.stdout)?.[1] ?? '';
        const btnRef = /button "Increment Counter" \[ref=([^\]]+)\]/.exec(base.stdout)?.[1] ?? '';

        const t0 = nowMs();
        await runAgentBrowser(agentBrowser, sess, ['fill', `@${searchRef}`, 'eco']);
        await runAgentBrowser(agentBrowser, sess, ['click', `@${btnRef}`]);
        const delta = await runAgentBrowser(agentBrowser, sess, ['snapshot', '-c', '--delta']);
        const elapsed = nowMs() - t0;
        verifyMutation(delta.stdout);
        return elapsed;
      });
      rows.push({
        contender: 'Vercel `agent-browser`',
        flow: 'CLI fill + CLI click + CLI snapshot -c --delta',
        roundTrips: 3,
        status: 'OK',
        verifiedMutation: true,
        summaryMs: summarizeSamples(samples),
        samplesMs: samples,
        note: 'Includes 3 native CLI process spawns communicating with the warm session daemon',
      });
    } finally {
      await runAgentBrowser(agentBrowser, sess, ['close']);
    }
  }

  return rows;
}

async function measureB5Sahasra(
  bins: DiscoveredBinaries, engine: 'full' | 'eco', urls: readonly string[],
): Promise<B5Row> {
  const daemon = await SahasraTestDaemon.start(bins);
  const mcp = daemon.spawnMcp();
  try {
    await mcp.initialize();
    const eco = engine === 'eco' ? await ecoSelection(mcp) : null;
    const storage = eco ? null : new B5StorageProbe();
    const roots = [daemon.pid, mcp.pid];
    const list = async (): Promise<B5Hand[]> => {
      const result = parseJsonObject(extractToolText(await mcp.callTool('hand_list', {})));
      if (!Array.isArray(result.hands)) throw new Error('Missing B5 Hand inventory');
      return result.hands as B5Hand[];
    };

    const ids: string[] = [];
    const create = async (url: string) => {
      const created = parseJsonObject(extractToolText(await mcp.callTool('hand_create', {
        name: `b5-${engine}-${ids.length + 1}`,
        ...(eco?.args ?? { engine }),
        url,
      })));
      eco?.verify(created);
      if (typeof created.hand_id !== 'string' || !created.hand_id || ids.includes(created.hand_id)) {
        throw new Error('Missing or repeated B5 Hand ID');
      }
      ids.push(created.hand_id);
    };
    const verifyLive = async (expectedUrls: readonly string[]) => {
      for (const [index, url] of expectedUrls.entries()) {
        await checkB5Page(`Sahasra ${engine}`, index, expectedUrls.length, async () => {
          const handId = ids[index];
          const snapshot = parseJsonObject(extractToolText(await mcp.callTool('hand_snapshot', {
            hand_id: handId, include_text: true,
          })));
          if (snapshot.hand_id !== handId || snapshot.url !== url) {
            throw new Error(`Unexpected B5 snapshot identity for ${handId} at ${url}`);
          }
          const text = extractSahasraSnapshotText(snapshot);
          if (storage) storage.observe(text, url);
          else verifyB5Fixture(text, url);
        });
      }
      return verifyB5Hands(await list(), ids, expectedUrls);
    };

    await create(urls[0]!);
    await Bun.sleep(engine === 'full' ? 600 : 300);
    const one = await verifyLive(urls.slice(0, 1));
    if (!eco) {
      const pid = one[0]?.pid;
      if (typeof pid !== 'number' || !collectDescendantPids(daemon.pid).includes(pid)) {
        throw new Error('Unverified Full Hand browser host PID at the one-session sample');
      }
    }
    const mem1 = measureProcessTreeRssMb(roots);

    for (const url of urls.slice(1)) await create(url);
    await Bun.sleep(engine === 'full' ? 800 : 300);
    const live = await verifyLive(urls);
    const hostCount = eco ? undefined
      : countHandHosts(ids, live.map(hand => hand.pid), collectDescendantPids(daemon.pid));
    const mem5 = measureProcessTreeRssMb(roots);

    for (const handId of ids) await mcp.callTool('hand_hibernate', { hand_id: handId, reason: 'bench-b5' });
    await Bun.sleep(engine === 'full' ? 900 : 300);
    verifyB5Hands(await list(), ids, urls, 'hibernated');
    const memHib = measureProcessTreeRssMb(roots);
    const reclaimedPct = mem5.totalRssMb > 0
      ? round1(((mem5.totalRssMb - memHib.totalRssMb) / mem5.totalRssMb) * 100)
      : 0;

    for (const handId of ids) await mcp.callTool('hand_close', { hand_id: handId });

    return {
      contender: eco ? `Sahasra \`eco\` (${eco.label})` : 'Sahasra `full` (Chromium Hands)',
      status: 'OK',
      oneSession: {
        rssMb: mem1.totalRssMb, processCount: mem1.processCount,
        ...(eco ? {} : { browserHostCount: 1 }),
      },
      fiveSessions: {
        rssMb: mem5.totalRssMb, processCount: mem5.processCount,
        ...(hostCount === undefined ? {} : { browserHostCount: hostCount }),
      },
      postHibernateFive: { rssMb: memHib.totalRssMb, processCount: memHib.processCount },
      hibernationReclaimedPct: reclaimedPct,
      storageAtLoad: storage?.results(),
      note: eco
        ? 'Five distinct live Hands verified. The fifth fixture serves the same filtered fleet HTML at a dedicated path.'
        : `Five distinct live Hands verified on ${hostCount} daemon-owned Chromium host(s). All five reported hibernated before the final RSS sample.`,
    };
  } finally {
    await mcp.close();
    await daemon.stop();
  }
}

export async function runB5MemoryFootprint(bins: DiscoveredBinaries, baseUrl: string): Promise<B5Row[]> {
  const rows: B5Row[] = [];
  const fixtures = [
    `${baseUrl}/stress`,
    `${baseUrl}/docs`,
    `${baseUrl}/spa`,
    `${baseUrl}/checkout`,
    `${baseUrl}/spa?state=filtered`,
  ];
  const fiveUrls = fixtures.map((fixture, index) => {
    const u = new URL(fixture);
    u.searchParams.set('b5probe', String(index + 1));
    return u.href;
  });

  if (bins.sahasraCli && bins.sahasraDaemon && bins.chromePath) {
    for (const engine of ['full', 'eco'] as const) {
      const urls = engine === 'full'
        ? fiveUrls
        : [...fixtures.slice(0, -1), baseUrl + B5_STATIC_FILTERED_SPA_PATH];
      rows.push(await measureB5Sahasra(bins, engine, urls));
    }
  }

  // Playwright MCP starts with its default tab and requests a new context for each additional tab.
  if (bins.playwrightMcp && bins.chromePath) {
    const tmp = mkdtempSync(join(tmpdir(), 'pw-b5-'));
    const mcp = McpStdioClient.spawn(
      [
        bins.playwrightMcp,
        '--headless',
        '--isolated',
        '--executable-path',
        bins.chromePath,
        '--viewport-size',
        viewport,
        '--output-dir',
        tmp,
      ],
      { cwd: tmp },
    );
    try {
      await mcp.initialize();
      const storage = new B5StorageProbe();
      const tabsTool = (await mcp.listTools()).find(tool => tool.name === 'browser_tabs');
      const canRequestContext = !!b5ToolProperty(tabsTool, 'isolatedContext');
      const canNavigateNewTab = !!b5ToolProperty(tabsTool, 'url');
      const verifyTabs = async (urls: readonly string[]) => {
        const pages = matchB5Pages(playwrightB5Pages(await mcp.callTool('browser_tabs', { action: 'list' })), urls);
        for (const [index, page] of pages.entries()) {
          await checkB5Page('Playwright MCP', index, pages.length, async () => {
            await mcp.callTool('browser_tabs', { action: 'select', index: page.id });
            const snapshot = await mcp.callTool('browser_snapshot', {});
            storage.observe(resolvePlaywrightSnapshotText(extractToolText(snapshot), tmp), page.url);
          });
        }
        return pages;
      };

      await mcp.callTool('browser_navigate', { url: fiveUrls[0] });
      await Bun.sleep(600);
      await verifyTabs(fiveUrls.slice(0, 1));
      const mem1 = measureProcessTreeRssMb([mcp.pid]);

      for (let i = 1; i < fiveUrls.length; i += 1) {
        await mcp.callTool('browser_tabs', {
          action: 'new',
          ...(canNavigateNewTab ? { url: fiveUrls[i] } : {}),
          ...(canRequestContext ? { isolatedContext: `pw-ctx-${i}` } : {}),
        });
        if (!canNavigateNewTab) await mcp.callTool('browser_navigate', { url: fiveUrls[i] });
      }
      await Bun.sleep(800);
      const pages = await verifyTabs(fiveUrls);
      const mem5 = measureProcessTreeRssMb([mcp.pid]);
      await mcp.callTool('browser_close', {});

      rows.push({
        contender: 'Playwright MCP (`@playwright/mcp`, 5 tabs)',
        status: 'OK',
        oneSession: { rssMb: mem1.totalRssMb, processCount: mem1.processCount },
        fiveSessions: { rssMb: mem5.totalRssMb, processCount: mem5.processCount },
        postHibernateFive: null,
        hibernationReclaimedPct: null,
        storageAtLoad: storage.results(),
        note: `Five distinct live tabs verified. ${b5ContextNote(pages, canRequestContext)}. No hibernation sample.`,
      });
    } finally {
      await mcp.close();
      rmSync(tmp, { recursive: true, force: true });
    }
  }

  // Chrome DevTools MCP requests one context per fixture page when supported.
  if (bins.chromeDevtoolsMcp && bins.chromePath) {
    const mcp = McpStdioClient.spawn([
      bins.chromeDevtoolsMcp,
      '--headless',
      '--isolated',
      '--executablePath',
      bins.chromePath,
      '--viewport',
      viewport,
    ]);
    try {
      await mcp.initialize();
      const storage = new B5StorageProbe();
      const newPageTool = (await mcp.listTools()).find(tool => tool.name === 'new_page');
      const canRequestContext = !!b5ToolProperty(newPageTool, 'isolatedContext');
      const openPage = (url: string, i: number) => mcp.callTool('new_page', {
        url,
        ...(canRequestContext ? { isolatedContext: `cd-ctx-${i}` } : {}),
      });
      const verifyPages = async (urls: readonly string[]) => {
        const pages = matchB5Pages(devtoolsB5Pages(await mcp.callTool('list_pages', {})), urls);
        for (const [index, page] of pages.entries()) {
          await checkB5Page('Chrome DevTools MCP', index, pages.length, async () => {
            const snapshot = await mcp.callTool('take_snapshot', { pageId: page.id });
            storage.observe(extractToolText(snapshot), page.url);
          });
        }
        return pages;
      };

      const startupId = devtoolsStartupBlank(devtoolsB5Pages(await mcp.callTool('list_pages', {})));
      await openPage(fiveUrls[0]!, 0);
      if (startupId !== undefined) {
        const current = devtoolsB5Pages(await mcp.callTool('list_pages', {}));
        const [blank] = matchB5Pages(current, ['about:blank', fiveUrls[0]!]);
        if (blank?.id !== startupId) throw new Error('DevTools startup page changed');
        await mcp.callTool('close_page', { pageId: startupId });
      }
      await Bun.sleep(600);
      await verifyPages(fiveUrls.slice(0, 1));
      const mem1 = measureProcessTreeRssMb([mcp.pid]);

      for (let i = 1; i < fiveUrls.length; i += 1) {
        await openPage(fiveUrls[i]!, i);
      }
      await Bun.sleep(800);
      const pages = await verifyPages(fiveUrls);
      const mem5 = measureProcessTreeRssMb([mcp.pid]);

      rows.push({
        contender: 'Chrome DevTools MCP (5 pages)',
        status: 'OK',
        oneSession: { rssMb: mem1.totalRssMb, processCount: mem1.processCount },
        fiveSessions: { rssMb: mem5.totalRssMb, processCount: mem5.processCount },
        postHibernateFive: null,
        hibernationReclaimedPct: null,
        storageAtLoad: storage.results(),
        note: `Five distinct live pages verified. ${b5ContextNote(pages, canRequestContext)}. No hibernation sample.`,
      });
    } finally {
      await mcp.close();
    }
  }

  // Vercel agent-browser uses five named --session instances.
  if (bins.agentBrowser) {
    const storage = new B5StorageProbe();
    const prefix = `h2h_b5_${Date.now()}`;
    const sessions = fiveUrls.map((_, idx) => `${prefix}_${idx + 1}`);
    const openSession = (i: number) => runAgentBrowser(bins.agentBrowser!, sessions[i]!, ['open', fiveUrls[i]!]);
    const verifySession = (i: number, total: number) => checkB5Page('agent-browser', i, total, async () => {
      const session = sessions[i]!;
      const url = fiveUrls[i]!;
      const currentUrl = await runAgentBrowser(bins.agentBrowser!, session, ['get', 'url']);
      if (currentUrl.stdout.trim() !== url) throw new Error(`Unexpected B5 page in session ${session}`);
      const snap = await runAgentBrowser(bins.agentBrowser!, session, ['snapshot', '-c']);
      storage.observe(snap.stdout, url);
      const info = await runAgentBrowser(bins.agentBrowser!, session, ['session', 'info', '--json']);
      return sessionPid(info.stdout, session);
    });
    try {
      await openSession(0);
      await Bun.sleep(600);
      const mem1 = measureProcessTreeRssMb([await verifySession(0, 1)]);

      for (let i = 1; i < fiveUrls.length; i += 1) {
        await openSession(i);
      }
      await Bun.sleep(800);
      const roots: number[] = [];
      for (const i of sessions.keys()) roots.push(await verifySession(i, sessions.length));
      const mem5 = measureProcessTreeRssMb(roots);

      rows.push({
        contender: 'Vercel `agent-browser` (5 `--session` instances)',
        status: 'OK',
        oneSession: { rssMb: mem1.totalRssMb, processCount: mem1.processCount },
        fiveSessions: { rssMb: mem5.totalRssMb, processCount: mem5.processCount },
        postHibernateFive: null,
        hibernationReclaimedPct: null,
        storageAtLoad: storage.results(),
        note: `Five live session pages verified. RSS includes ${new Set(roots).size} distinct reported session process roots and their descendants. No hibernation sample.`,
      });
    } finally {
      for (const s of sessions) {
        await runAgentBrowser(bins.agentBrowser, s, ['close']);
      }
    }
  }

  // 6. CUA Driver
  rows.push({
    contender: 'CUA Driver (`cua-driver`)',
    status: 'SKIP',
    oneSession: null,
    fiveSessions: null,
    postHibernateFive: null,
    hibernationReclaimedPct: null,
    note: 'Desktop control and peak desktop RSS are outside this browser-only comparison',
  });

  return rows;
}

function formatMarkdownReport(report: HeadToHeadReport): string {
  const m = report.metadata;
  const lines: string[] = [];

  lines.push(`# Sahasra Head-to-Head Browser Automation Benchmark (\`${m.versions.sahasra}\` @ \`${m.gitSha}\`)`);
  lines.push('');
  lines.push(`> [!IMPORTANT]`);
  lines.push(`> **§4.1 Iron Rule Compliance**: ${report.ironRuleNotice}`);
  lines.push('');
  lines.push('## Test Environment & Reproducibility Stamp');
  lines.push('');
  lines.push('| Field | Recorded Value |');
  lines.push('| :--- | :--- |');
  lines.push(`| **Timestamp (UTC)** | \`${m.timestamp}\` |`);
  lines.push(`| **Git SHA** | \`${m.gitSha}\`${m.gitDirty ? ' (dirty working tree)' : ''} |`);
  lines.push(`| **Host OS & Arch** | \`${m.os}\` |`);
  lines.push(`| **CPU / RAM** | ${m.cpuModel} (${m.cpuCores} logical cores) · ${m.totalMemoryGb} GiB RAM |`);
  lines.push(`| **Runtime / Viewport** | Bun \`${m.bunVersion}\` · \`${m.viewport}\` headless Chrome |`);
  lines.push(`| **B2/B4 warmup / measured rounds** | ${m.blocks} × (${m.warmup} warmup + ${m.rounds} measured), ${m.blocks * m.rounds} samples per row |`);
  lines.push(`| **Text tokenizer** | \`${m.tokenizerLabel}\` |`);
  lines.push(`| **Fixture Origin** | Deterministic offline \`Bun.serve\` on \`127.0.0.1:0\` (zero external network jitter) |`);
  lines.push('');
  lines.push('### Measured Contender Binary Versions (Direct Local Binaries — Zero `npx` Overhead)');
  lines.push('');
  lines.push('| Contender | Detected Version |');
  lines.push('| :--- | :--- |');
  for (const [k, v] of Object.entries(m.versions)) {
    lines.push(`| \`${k}\` | \`${v}\` |`);
  }
  lines.push('');

  // B1
  if (report.b1SchemaTax.length > 0) {
    lines.push('## B1 — MCP Tool-Schema Context Tax (`tools/list`)');
    lines.push('');
    lines.push(
      'Single initialization and tools/list call per profile. Token counts apply to serialized tool definitions. Clients decide which tools to include in context.',
    );
    lines.push('');
    lines.push('| Contender | Transport | Tools | Schema Bytes | Tokens | Init + List (ms) | Notes |');
    lines.push('| :--- | :--- | ---: | ---: | ---: | ---: | :--- |');
    for (const r of report.b1SchemaTax) {
      lines.push(
        `| ${r.contender} | ${r.transport} | ${formatNum(r.toolCount, 0)} | ${formatNum(r.schemaBytes, 0)} | ${formatNum(r.estimatedTokens, 0)} | ${formatNum(r.initAndListMs, 1)} | ${r.note} |`,
      );
    }
    lines.push('');
  }

  // B2
  if (report.b2ColdStart.length > 0) {
    lines.push('## B2 — Cold Start + First Readable Snapshot Latency (`/docs`)');
    lines.push('');
    lines.push(
      'Fresh process or Hand to first readable `/docs` snapshot. The PNG row includes MCP startup, browser launch, navigation and capture. Boot may benefit from warm OS caches.',
    );
    lines.push('');
    lines.push('| Contender | Measured Scope | P50 (ms) | P95 (ms) | Mean (ms) | Min–Max (ms) | Notes |');
    lines.push('| :--- | :--- | ---: | ---: | ---: | ---: | :--- |');
    for (const r of report.b2ColdStart) {
      const s = r.summaryMs;
      const minMax = s ? `${formatNum(s.min, 1)}–${formatNum(s.max, 1)}` : 'N/A';
      lines.push(
        `| ${r.contender} | ${r.scope} | ${formatNum(s?.p50, 1)} | ${formatNum(s?.p95, 1)} | ${formatNum(s?.mean, 1)} | ${minMax} | ${r.note} |`,
      );
    }
    lines.push('');
  }

  // B3
  if (report.b3SnapshotTokens.length > 0) {
    lines.push('## B3 — Snapshot Payload & Token Efficiency Across 4 Offline Fixtures');
    lines.push('');
    lines.push(
      'Measured across `/docs` (static docs), `/spa` (interactive fleet console), `/checkout` (multi-step form), `/stress` (high-DOM catalog), plus the post-interaction state update on `/spa` (after filtering `"eco"` and clicking `Increment Counter`).',
    );
    lines.push('');
    lines.push(
      '| Contender | Mode | `/docs` tok (bytes) | `/spa` tok (bytes) | `/checkout` tok (bytes) | `/stress` tok (bytes) | Post-Action `/spa` tok (`Live events: 1`?) |',
    );
    lines.push('| :--- | :--- | ---: | ---: | ---: | ---: | ---: |');
    for (const r of report.b3SnapshotTokens) {
      const cell = (p: FixturePath): string => {
        const val = r.pages[p];
        if (!val) {
          return 'N/A';
        }
        return `${formatNum(val.tokens, 0)} (${formatNum(val.bytes, 0)} B)`;
      };
      const post = r.postActionSpa
        ? `${formatNum(r.postActionSpa.tokens, 0)} (${formatNum(r.postActionSpa.bytes, 0)} B) · ${r.postActionSpa.containsLiveEvents1 === null ? 'N/A' : r.postActionSpa.containsLiveEvents1 ? 'YES' : 'NO'}`
        : 'N/A';
      lines.push(
        `| ${r.contender} | ${r.mode} | ${cell('/docs')} | ${cell('/spa')} | ${cell('/checkout')} | ${cell('/stress')} | ${post} |`,
      );
    }
    lines.push('');
    lines.push('> [!NOTE]');
    lines.push(
      '> One capture per page and representation. PNG counts are bytes only. Compact snapshots can omit status text. Use include_text to observe non-interactive changes.',
    );
    lines.push('');
  }

  // B4
  if (report.b4InteractionLatency.length > 0) {
    lines.push('## B4 — Multi-Step Interaction E2E Latency (`/spa`)');
    lines.push('');
    lines.push(
      'Measures warm-page interaction latency for a 2-step user workflow (`fill "Filter hands" = "eco"` -> `click "Increment Counter"` -> observe updated state) with the filter value, counter (0 to 1) and visible rows (8 to 4) checked every round.',
    );
    lines.push('');
    lines.push('| Contender | Flow | RTTs | Both changes verified | P50 (ms) | P95 (ms) | Mean (ms) | Notes |');
    lines.push('| :--- | :--- | ---: | :---: | ---: | ---: | ---: | :--- |');
    for (const r of report.b4InteractionLatency) {
      const s = r.summaryMs;
      lines.push(
        `| ${r.contender} | \`${r.flow}\` | ${r.roundTrips} | ${r.verifiedMutation ? 'PASS' : 'FAIL'} | ${formatNum(s?.p50, 1)} | ${formatNum(s?.p95, 1)} | ${formatNum(s?.mean, 1)} | ${r.note} |`,
      );
    }
    lines.push('');
  }

  // B5
  if (report.b5MemoryFootprint.length > 0) {
    lines.push('## B5 — Real OS Process-Tree RSS Memory (1 vs 5 Concurrent Sessions + Hibernation)');
    lines.push('');
    lines.push(
      'One sample per configuration, summing RSS of owned MCP servers, daemons and descendants via ps (MiB). Includes shared pages in each process. Contexts, daemons and static HTTP sessions differ in isolation and functionality.',
    );
    lines.push('');
    lines.push(
      '| Contender | 1 Session RSS (procs) | 5 Concurrent Sessions RSS (procs) | Post-Hibernate 5 RSS (procs) | Reclaimed | Notes |',
    );
    lines.push('| :--- | ---: | ---: | ---: | ---: | :--- |');
    for (const r of report.b5MemoryFootprint) {
      const fmtMem = (pt: MemoryPoint | null): string =>
        pt ? `${formatNum(pt.rssMb, 1)} MiB (${pt.processCount})` : 'N/A';
      const evidence = r.storageAtLoad ? ` ${b5StorageNote(r.storageAtLoad)}` : '';
      const rec =
        r.hibernationReclaimedPct !== null ? `${formatNum(r.hibernationReclaimedPct, 1)}%` : 'N/A';
      lines.push(
        `| ${r.contender} | ${fmtMem(r.oneSession)} | ${fmtMem(r.fiveSessions)} | ${fmtMem(r.postHibernateFive)} | ${rec} | ${r.note}${evidence} |`,
      );
    }
    lines.push('');
  }

  lines.push('## Reproduction');
  lines.push('');
  lines.push('```bash');
  lines.push(
    `bun run benchmarks/head-to-head/runner.ts --suites ${m.suites.join(',')} --warmup ${m.warmup} --rounds ${m.rounds} --blocks ${m.blocks} --tokenizer ${m.tokenizer} --output benchmarks/results/local/head-to-head`,
  );
  lines.push('```');
  lines.push('');

  return lines.join('\n');
}

async function main(): Promise<void> {
  const cfg = parseCliArgs(process.argv.slice(2));
  const repoRoot = process.cwd();
  const bins = discoverBinaries(repoRoot);
  chromeExecutable = bins.chromePath ?? undefined;

  const server = startFixtureServer({ enableB5StorageProbe: cfg.suites.has('B5') });
  process.stderr.write(`[h2h] Fixture server listening at ${server.url}\n`);
  process.stderr.write(`[h2h] Suites: ${[...cfg.suites].join(', ')} (warmup=${cfg.warmup}, rounds=${cfg.rounds}, blocks=${cfg.blocks})\n`);

  try {
    if ([...cfg.suites].some(suite => suite !== 'B1')) viewport = await verifyViewports(bins, server.url);
    const metadata = collectMetadata(repoRoot, bins, cfg);
    const run = comparisonProgress(metadata, cfg.outputPrefix);
    const b1SchemaTax = await run('B1', 'MCP Tool-Schema Context Tax',
      () => runB1SchemaTax(bins, cfg.exact));
    const b2ColdStart = await run('B2', 'Cold Start + First Readable Snapshot',
      () => runTimedBlocks(cfg, () => runB2ColdStart(bins, server.url, cfg)));
    const b3SnapshotTokens = await run('B3', 'Snapshot Payload & Token Efficiency',
      () => runB3SnapshotTokens(bins, server.url, cfg.exact));
    const b4InteractionLatency = await run('B4', 'Multi-Step Interaction E2E Latency',
      () => runTimedBlocks(cfg, () => runB4InteractionLatency(bins, server.url, cfg)));
    const b5MemoryFootprint = await run('B5', 'Real OS Process-Tree RSS Memory',
      () => runB5MemoryFootprint(bins, server.url));

    const report: HeadToHeadReport = {
      schemaVersion: '1.1.0',
      ironRuleNotice:
        `Live local binaries and loopback fixtures. Results apply to the recorded host, versions and command options only. ${cfg.exact ? 'Text counts use tiktoken.' : 'Text token counts are offline estimates.'} Each contender runs sequentially. No LLM or desktop interaction was timed.`,
      metadata,
      b1SchemaTax,
      b2ColdStart,
      b3SnapshotTokens,
      b4InteractionLatency,
      b5MemoryFootprint,
    };

    const md = formatMarkdownReport(report);
    if (cfg.outputPrefix) {
      const jsonPath = `${cfg.outputPrefix}.json`;
      const mdPath = `${cfg.outputPrefix}.md`;
      mkdirSync(dirname(resolve(repoRoot, jsonPath)), { recursive: true });
      writeFileSync(resolve(repoRoot, jsonPath), `${JSON.stringify(report, null, 2)}\n`, 'utf8');
      writeFileSync(resolve(repoRoot, mdPath), `${md}\n`, 'utf8');
      process.stderr.write(`[h2h] Wrote ${jsonPath} and ${mdPath}\n`);
    } else {
      process.stdout.write(md);
    }
  } finally {
    server.stop();
  }
}

if (import.meta.main) {
  main().catch((err) => {
    process.stderr.write(`[h2h] Fatal error: ${err instanceof Error ? err.stack ?? err.message : String(err)}\n`);
    process.exit(1);
  });
}
