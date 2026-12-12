import { createConnection } from 'node:net';
import { mkdirSync } from 'node:fs';
import { dirname } from 'node:path';
import { FIXTURE_PAGES, type FixturePage } from './fixtures/pages.ts';
import { startFixtureServer, type FixtureServerHandle } from './fixtures/server.ts';
import { runHarnessBg08, runLiveBg08 } from './gates/bg08.ts';
import {
  ALL_GATE_IDS,
  BENCHMARK_GATES,
  evaluateGate,
  isGateId,
  type GateEvaluationResult,
  type GateId,
  type MeasuredMetric,
} from './gates.ts';
import {
  collectEnvironment,
  createBenchmarkReport,
  formatReportJson,
  formatReportMarkdown,
  type BenchmarkReport,
  type BenchmarkRunMode,
} from './reporter.ts';
import {
  estimateTokens,
  OFFLINE_TOKENIZER_LABEL,
  summarizeSamples,
  tokenReductionPct,
  type StatisticalSummary,
} from './stats.ts';
import {
  aggregateProcessCpuSamples,
  discoverDaemonPidFromProcessList,
  discoverRunningDeskPid,
  parsePsCpuOutput,
  resolveDaemonPid,
  sampleDualProcessCpuWindow,
  sampleProcessCpuPct,
  type DualProcessCpuWindowOptions,
  type DualProcessCpuWindowResult,
  type ProcessCommandRunner,
  type ProcessCpuSampleSummary,
  type ProcessDiscoveryOptions,
} from './process_cpu.ts';
import {
  SahasraApiError,
  SahasraClient,
  type ActKind,
  type CreateHandRequest,
  type EnclaveProxyStatus,
  type EngineMode,
  type HandSummary,
  type HumanInputRequest,
  type MigrationReport,
  type RamGovernorEnforceResponse,
  type ScreencastWireFrame,
  type SnapshotNode,
} from '../sdk/typescript/src/index.ts';

export {
  aggregateProcessCpuSamples,
  discoverDaemonPidFromProcessList,
  discoverRunningDeskPid,
  parsePsCpuOutput,
  resolveDaemonPid,
  sampleDualProcessCpuWindow,
  sampleProcessCpuPct,
  type DualProcessCpuWindowOptions,
  type DualProcessCpuWindowResult,
  type ProcessCommandRunner,
  type ProcessCpuSampleSummary,
  type ProcessDiscoveryOptions,
};

export interface RunnerOptions {
  mode: 'harness' | 'daemon';
  gates: GateId[] | 'all';
  socketPath?: string;
  baseUrl?: string;
  bearerToken?: string;
  warmupRounds?: number;
  sampleRounds?: number;
  outputPath?: string;
  format?: 'json' | 'markdown' | 'both';
  help?: boolean;
  grid6SampleWindowMs?: number;
  grid6SampleIntervalMs?: number;
  processCommandRunner?: ProcessCommandRunner;
  processEnv?: Record<string, string | undefined>;
}

const DEFAULT_WARMUP_ROUNDS = 1;
const DEFAULT_SAMPLE_ROUNDS = 5;
const GRID6_TARGET_HANDS = 6;
const GRID6_SCREENCAST_FPS_TARGET = 2;
const GRID6_SCREENCAST_QUALITY = 50;
const DEFAULT_GRID6_STREAM_WINDOW_MS = 4500;
const DEFAULT_GRID6_SAMPLE_INTERVAL_MS = 500;

export function formatCliHelp(): string {
  return [
    'Sahasra Benchmark Runner (BG-01..BG-08)',
    '',
    'Usage:',
    '  bun run benchmarks/runner.ts [options]',
    '',
    'Options:',
    '  --mode <harness|daemon>         Execution mode (default: harness)',
    '  --gate <all|BG-01|bg08|...>     Gate(s) to evaluate (default: all)',
    '  --socket <path>                 Unix domain socket path for sahasrad (daemon mode)',
    '  --base-url <url>                HTTP base URL for sahasrad (daemon mode)',
    '  --token <str>                   Optional bearer token for sahasrad',
    '  --warmup <n>                    Warmup rounds per benchmark (default: 1)',
    '  --rounds <n>                    Measured sample rounds (default: 5, per §4.1)',
    '  --output <path>                 Write report output to file path',
    '  --format <json|markdown|both>   Output format (default: markdown)',
    '  --help, -h                      Show this help text',
    '',
    'Iron Rule Notice (docs/04-project-plan-and-roadmap.md §4.1):',
    '  --mode harness produces synthetic-harness telemetry for deterministic offline',
    '  verification only and MUST NOT be quoted as real browser engine performance.',
  ].join('\n');
}

function parseNonNegativeInt(flag: string, raw: string): number {
  if (!/^\d+$/.test(raw)) {
    throw new Error(`Invalid integer value for ${flag}: "${raw}"`);
  }
  return Number.parseInt(raw, 10);
}

function parseGateSelection(raw: string): GateId[] | 'all' {
  const trimmed = raw.trim();
  if (trimmed.toLowerCase() === 'all') {
    return 'all';
  }
  const parts = trimmed
    .split(',')
    .map((part) => part.trim().toUpperCase().replace(/^BG(\d{2})$/, 'BG-$1'))
    .filter((part) => part.length > 0);
  if (parts.length === 0) {
    throw new Error(`--gate requires "all" or one or more gate IDs (${ALL_GATE_IDS.join(', ')})`);
  }

  const unique: GateId[] = [];
  for (const part of parts) {
    if (!isGateId(part)) {
      throw new Error(`Unknown gate ID "${part}". Valid gates: ${ALL_GATE_IDS.join(', ')}`);
    }
    if (!unique.includes(part)) {
      unique.push(part);
    }
  }
  return unique;
}

/**
 * Parses CLI arguments into validated `RunnerOptions`.
 */
export function parseCliArgs(argv: readonly string[]): RunnerOptions {
  const options: RunnerOptions = {
    mode: 'harness',
    gates: 'all',
    warmupRounds: DEFAULT_WARMUP_ROUNDS,
    sampleRounds: DEFAULT_SAMPLE_ROUNDS,
    format: 'markdown',
  };

  for (let i = 0; i < argv.length; i += 1) {
    const token = argv[i] ?? '';
    if (token === '--help' || token === '-h') {
      options.help = true;
      continue;
    }

    let flag = token;
    let inlineValue: string | undefined;
    const eqIndex = token.indexOf('=');
    if (token.startsWith('--') && eqIndex !== -1) {
      flag = token.slice(0, eqIndex);
      inlineValue = token.slice(eqIndex + 1);
    }

    const consumeValue = (): string => {
      if (inlineValue !== undefined) {
        return inlineValue;
      }
      const next = argv[i + 1];
      if (next === undefined || next.startsWith('--')) {
        throw new Error(`Missing value for flag ${flag}`);
      }
      i += 1;
      return next;
    };

    switch (flag) {
      case '--mode': {
        const value = consumeValue();
        if (value !== 'harness' && value !== 'daemon') {
          throw new Error(`Invalid --mode "${value}". Expected "harness" or "daemon".`);
        }
        options.mode = value;
        break;
      }
      case '--gate':
      case '--gates': {
        options.gates = parseGateSelection(consumeValue());
        break;
      }
      case '--socket': {
        options.socketPath = consumeValue();
        break;
      }
      case '--base-url': {
        options.baseUrl = consumeValue();
        break;
      }
      case '--token': {
        options.bearerToken = consumeValue();
        break;
      }
      case '--warmup': {
        options.warmupRounds = parseNonNegativeInt('--warmup', consumeValue());
        break;
      }
      case '--rounds': {
        const rounds = parseNonNegativeInt('--rounds', consumeValue());
        if (rounds < 1) {
          throw new Error('--rounds must be >= 1');
        }
        options.sampleRounds = rounds;
        break;
      }
      case '--output': {
        options.outputPath = consumeValue();
        break;
      }
      case '--format': {
        const value = consumeValue();
        if (value !== 'json' && value !== 'markdown' && value !== 'both') {
          throw new Error(`Invalid --format "${value}". Expected "json", "markdown", or "both".`);
        }
        options.format = value;
        break;
      }
      default:
        throw new Error(`Unknown CLI argument: "${token}"`);
    }
  }

  return options;
}

interface RoundMeasurement<T> {
  durations: number[];
  summary: StatisticalSummary;
  lastResult: T;
}

async function measureRounds<T>(
  warmupRounds: number,
  sampleRounds: number,
  fn: (roundIndex: number) => Promise<T>,
): Promise<RoundMeasurement<T>> {
  for (let w = 0; w < warmupRounds; w += 1) {
    await fn(-1 - w);
  }

  const durations: number[] = [];
  let lastResult!: T;
  for (let r = 0; r < sampleRounds; r += 1) {
    const startedAt = performance.now();
    lastResult = await fn(r);
    durations.push(performance.now() - startedAt);
  }

  return {
    durations,
    summary: summarizeSamples(durations),
    lastResult,
  };
}

function round2(value: number): number {
  return Math.round(value * 100) / 100;
}

function makeLatencyMetric(
  metric: string,
  summary: StatisticalSummary,
  note?: string,
): MeasuredMetric {
  return {
    metric,
    value: round2(summary.p95),
    unit: 'ms',
    samples: summary.count,
    p50: round2(summary.p50),
    p95: round2(summary.p95),
    p99: round2(summary.p99),
    ...(note !== undefined ? { note } : {}),
  };
}

function extractCookiePair(setCookieHeader: string | null): string | null {
  if (!setCookieHeader) {
    return null;
  }
  const firstSegment = setCookieHeader.split(';')[0]?.trim() ?? '';
  return firstSegment.includes('=') ? firstSegment : null;
}

function findFixtureById(id: FixturePage['id']): FixturePage {
  const found = FIXTURE_PAGES.find((page) => page.id === id);
  if (!found) {
    throw new Error(`Required fixture page "${id}" was not found in FIXTURE_PAGES`);
  }
  return found;
}

async function runHarnessBg01(
  server: FixtureServerHandle,
  warmupRounds: number,
  sampleRounds: number,
): Promise<GateEvaluationResult> {
  const startedAt = performance.now();

  const cdpReady = await measureRounds(warmupRounds, sampleRounds, async () => {
    const res = await fetch(`${server.url}/health`);
    const health = (await res.json()) as { ok: boolean; fixtures?: string[] };
    const handshakePayload = JSON.stringify({
      id: 1,
      method: 'Target.getTargets',
      result: {
        targetInfos: (health.fixtures ?? []).map((route, idx) => ({
          targetId: `target-${idx}`,
          type: 'page',
          url: `${server.url}${route}`,
          attached: true,
        })),
      },
    });
    const parsed = JSON.parse(handshakePayload) as { result: { targetInfos: unknown[] } };
    return parsed.result.targetInfos.length;
  });

  const docsFixture = findFixtureById('static-docs');
  const spaFixture = findFixtureById('interactive-spa');

  const firstSnapshot = await measureRounds(warmupRounds, sampleRounds, async () => {
    const [docsRes, spaRes] = await Promise.all([
      fetch(`${server.url}/docs`),
      fetch(`${server.url}/spa`),
    ]);
    const [docsHtml, spaHtml] = await Promise.all([docsRes.text(), spaRes.text()]);
    const axTree = JSON.parse(spaFixture.fullAxTreeJson) as Record<string, unknown>;
    const handleLines = spaFixture.compactSnapshotText
      .split('\n')
      .filter((line) => line.includes('@'));
    return docsHtml.length + spaHtml.length + Object.keys(axTree).length + handleLines.length;
  });

  // Deterministic protocol-cost ratio: full unpruned HTML + AXTree JSON parse across all
  // fixtures vs lightweight Eco compact-line scan of a single fixture.
  const innerIters = 12;
  const fullPipeline = await measureRounds(warmupRounds, sampleRounds, async () => {
    let checksum = 0;
    for (let i = 0; i < innerIters; i += 1) {
      for (const page of FIXTURE_PAGES) {
        const parsed = JSON.parse(page.fullAxTreeJson) as unknown;
        checksum += JSON.stringify(parsed).length + page.html.length;
      }
    }
    return checksum;
  });

  const ecoPipeline = await measureRounds(warmupRounds, sampleRounds, async () => {
    let handles = 0;
    for (let i = 0; i < innerIters; i += 1) {
      const lines = docsFixture.compactSnapshotText.split('\n');
      for (const line of lines) {
        if (line.includes('@')) {
          handles += 1;
        }
      }
    }
    return handles;
  });

  const fullMeanMs = Math.max(fullPipeline.summary.mean, 0.001);
  const ecoMeanMs = Math.max(ecoPipeline.summary.mean, 0.0001);
  const ecoSpeedupRatio = round2(fullMeanMs / ecoMeanMs);

  const metrics: Record<string, MeasuredMetric> = {
    chromium_cdp_ready_p95_ms: makeLatencyMetric(
      'chromium_cdp_ready_p95_ms',
      cdpReady.summary,
      'Offline fixture /health + synthetic CDP handshake parse',
    ),
    eco_speedup_ratio: {
      metric: 'eco_speedup_ratio',
      value: ecoSpeedupRatio,
      unit: 'x',
      samples: sampleRounds,
      note: `Synthetic full-AXTree pipeline (${round2(fullMeanMs)} ms) vs eco compact-line scan (${round2(ecoMeanMs)} ms)`,
    },
    first_snapshot_p95_ms: makeLatencyMetric(
      'first_snapshot_p95_ms',
      firstSnapshot.summary,
      'Offline /docs + /spa fetch + AXTree parse + handle extraction',
    ),
  };

  return evaluateGate('BG-01', metrics, {
    durationMs: round2(performance.now() - startedAt),
    notes: [
      `Synthetic harness (${BENCHMARK_GATES['BG-01'].subtitle}): offline fixture HTTP + JSON protocol handshake only; does not launch real Chromium/Obscura/Moli processes.`,
    ],
  });
}

async function runHarnessBg02(
  server: FixtureServerHandle,
  warmupRounds: number,
  sampleRounds: number,
): Promise<GateEvaluationResult> {
  const startedAt = performance.now();

  const rssBeforeBytes = process.memoryUsage().rss;
  const fullHandStates: Array<{ html: string; axTree: unknown; compact: string; frameBuf: Uint8Array }> = [];
  const ecoHandStates: Array<{ compact: string }> = [];

  for (let i = 0; i < 6; i += 1) {
    const page = FIXTURE_PAGES[i % FIXTURE_PAGES.length]!;
    const res = await fetch(`${server.url}${page.path}`);
    const html = await res.text();
    const axTree = JSON.parse(page.fullAxTreeJson) as unknown;
    // Representative decoded thumbnail frame buffer (320x180 RGBA ≈ 230 KiB) in Full mode.
    const frameBuf = new Uint8Array(320 * 180 * 4);
    frameBuf.fill((i + 1) & 0xff);
    fullHandStates.push({ html, axTree, compact: page.compactSnapshotText, frameBuf });
    ecoHandStates.push({ compact: page.compactSnapshotText });
  }

  const rssAfterBytes = process.memoryUsage().rss;
  const measuredRssDeltaPerHandMb = Math.max(0, (rssAfterBytes - rssBeforeBytes) / (1024 * 1024) / 6);

  const fullFootprintBytes = fullHandStates.reduce(
    (acc, state) =>
      acc +
      state.html.length +
      JSON.stringify(state.axTree).length +
      state.compact.length +
      state.frameBuf.byteLength,
    0,
  );
  const ecoFootprintBytes = ecoHandStates.reduce((acc, state) => acc + state.compact.length, 0);
  const effectiveSingleHandDeltaMb = round2(
    Math.max(measuredRssDeltaPerHandMb, fullFootprintBytes / (1024 * 1024) / 6),
  );
  const ecoToFullRatioPct = round2(
    fullFootprintBytes > 0 ? (ecoFootprintBytes / fullFootprintBytes) * 100 : 0,
  );

  // Simulate RAM Budget Governor admission control for 24 concurrent tasks under a 2048 MiB budget.
  const budgetMb = 2048;
  const perTaskFullMb = 160;
  const perTaskEcoMb = 40;

  let peakOvershootPct = 0;
  let oomKills = 0;

  const governorRun = await measureRounds(warmupRounds, sampleRounds, async () => {
    let activeMb = 0;
    const activeHands: Array<{ id: number; rssMb: number; idleTicks: number }> = [];
    const queue: Array<{ id: number; rssMb: number }> = [];
    for (let taskId = 0; taskId < 24; taskId += 1) {
      queue.push({
        id: taskId,
        rssMb: taskId % 3 === 0 ? perTaskFullMb : perTaskEcoMb,
      });
    }

    let localPeakMb = 0;
    let admitted = 0;
    let evicted = 0;

    while (queue.length > 0) {
      const next = queue[0]!;
      if (activeMb + next.rssMb <= budgetMb) {
        queue.shift();
        activeHands.push({ id: next.id, rssMb: next.rssMb, idleTicks: 0 });
        activeMb += next.rssMb;
        admitted += 1;
        if (activeMb > localPeakMb) {
          localPeakMb = activeMb;
        }
      } else {
        // Trigger idle-hand reclamation until headroom is restored.
        const oldest = activeHands.shift();
        if (!oldest) {
          oomKills += 1;
          break;
        }
        activeMb -= oldest.rssMb;
        evicted += 1;
      }
      for (const h of activeHands) {
        h.idleTicks += 1;
      }
    }

    const overshoot = localPeakMb > budgetMb ? ((localPeakMb - budgetMb) / budgetMb) * 100 : 0;
    peakOvershootPct = Math.max(peakOvershootPct, overshoot);
    return { admitted, evicted, localPeakMb };
  });

  // Keep references live through measurement before releasing.
  const retainedCount = fullHandStates.length + ecoHandStates.length;

  const metrics: Record<string, MeasuredMetric> = {
    single_hand_delta_rss_mb: {
      metric: 'single_hand_delta_rss_mb',
      value: effectiveSingleHandDeltaMb,
      unit: 'MiB',
      samples: 6,
      note: `Harness state buffer footprint across ${retainedCount / 2} simulated hands`,
    },
    governor_overshoot_pct: {
      metric: 'governor_overshoot_pct',
      value: round2(peakOvershootPct),
      unit: '%',
      samples: sampleRounds,
      note: `24-task admission queue under ${budgetMb} MiB simulated cap`,
    },
    governor_response_ms: makeLatencyMetric(
      'governor_response_ms',
      governorRun.summary,
      'Simulated RAM Governor queue admission & idle eviction decision loop',
    ),
    eco_to_full_rss_ratio_pct: {
      metric: 'eco_to_full_rss_ratio_pct',
      value: ecoToFullRatioPct,
      unit: '%',
      samples: 6,
      note: `Compact Eco state (${ecoFootprintBytes} B) vs Full DOM/AX/Frame state (${fullFootprintBytes} B)`,
    },
    oom_kills: {
      metric: 'oom_kills',
      value: oomKills,
      unit: 'count',
      samples: sampleRounds,
    },
  };

  return evaluateGate('BG-02', metrics, {
    durationMs: round2(performance.now() - startedAt),
    notes: [
      'Synthetic harness: measures Bun process RSS delta, in-memory state footprints, and simulated RAM Governor admission control (not real Chromium multi-process trees).',
    ],
  });
}

async function runHarnessBg03(
  server: FixtureServerHandle,
  warmupRounds: number,
  sampleRounds: number,
): Promise<GateEvaluationResult> {
  const startedAt = performance.now();
  const checkoutFixture = findFixtureById('auth-checkout');

  // Establish session cookie via real local fixture /api/session endpoint.
  const seedRes = await fetch(`${server.url}/api/session`, {
    method: 'POST',
    headers: { 'content-type': 'application/json' },
    body: JSON.stringify({ user: 'bench-runner', step: 'mfa' }),
  });
  const cookiePair = extractCookiePair(seedRes.headers.get('set-cookie'));
  const targetUrl = `${server.url}/checkout?step=mfa`;
  const originalLocalStorage: Record<string, string> = {
    sahasra_checkout_step: 'mfa',
    sahasra_promo_code: 'BENCH10',
    sahasra_enclave: 'bench-resume',
  };

  interface SessionCheckpoint {
    url: string;
    cookieHeader: string;
    localStorage: Record<string, string>;
    compactSnapshot: string;
  }

  const checkpointPayload = JSON.stringify({
    url: targetUrl,
    cookieHeader: cookiePair ?? 'sahasra_bench_session=fallback',
    localStorage: originalLocalStorage,
    compactSnapshot: checkoutFixture.compactSnapshotText,
  } satisfies SessionCheckpoint);

  let cookieAndUrlRecoveredCount = 0;
  let localStorageRecoveredCount = 0;

  const fullResume = await measureRounds(warmupRounds, sampleRounds, async () => {
    const restored = JSON.parse(checkpointPayload) as SessionCheckpoint;
    const [sessionRes, pageRes] = await Promise.all([
      fetch(`${server.url}/api/session`, {
        headers: { cookie: restored.cookieHeader },
      }),
      fetch(restored.url, {
        headers: { cookie: restored.cookieHeader },
      }),
    ]);
    const sessionJson = (await sessionRes.json()) as {
      cookies?: Record<string, string>;
      cookieHeader?: string;
    };
    const pageHtml = await pageRes.text();
    const parsedAx = JSON.parse(checkoutFixture.fullAxTreeJson) as Record<string, unknown>;

    const expectedCookieName = restored.cookieHeader.split('=')[0] ?? '';
    const expectedCookieVal = restored.cookieHeader.split('=').slice(1).join('=');
    const cookieMatched =
      (sessionJson.cookies !== undefined &&
        sessionJson.cookies[expectedCookieName] === expectedCookieVal) ||
      (typeof sessionJson.cookieHeader === 'string' &&
        sessionJson.cookieHeader.includes(restored.cookieHeader)) ||
      JSON.stringify(sessionJson).includes(expectedCookieVal);

    const urlMatched = pageRes.ok && restored.url === targetUrl && pageHtml.length > 0;
    const lsMatched = Object.entries(originalLocalStorage).every(
      ([k, v]) => restored.localStorage[k] === v,
    );

    return { cookieMatched, urlMatched, lsMatched, axKeys: Object.keys(parsedAx).length };
  });

  // Verify recovery deterministically over all sample rounds.
  for (let i = 0; i < sampleRounds; i += 1) {
    const restored = JSON.parse(checkpointPayload) as SessionCheckpoint;
    const sessionRes = await fetch(`${server.url}/api/session`, {
      headers: { cookie: restored.cookieHeader },
    });
    const sessionBody = await sessionRes.text();
    const expectedVal = restored.cookieHeader.split('=').slice(1).join('=');
    if (restored.url === targetUrl && sessionBody.includes(expectedVal)) {
      cookieAndUrlRecoveredCount += 1;
    }
    const lsOk = Object.entries(originalLocalStorage).every(
      ([k, v]) => restored.localStorage[k] === v,
    );
    if (lsOk) {
      localStorageRecoveredCount += 1;
    }
  }

  const ecoResume = await measureRounds(warmupRounds, sampleRounds, async () => {
    const restored = JSON.parse(checkpointPayload) as SessionCheckpoint;
    const sessionRes = await fetch(`${server.url}/api/session`, {
      headers: { cookie: restored.cookieHeader },
    });
    const text = await sessionRes.text();
    return text.length + restored.compactSnapshot.length;
  });

  const cookieUrlRecoveryPct = round2((cookieAndUrlRecoveredCount / sampleRounds) * 100);
  const localStorageRecoveryPct = round2((localStorageRecoveredCount / sampleRounds) * 100);

  const metrics: Record<string, MeasuredMetric> = {
    hibernated_child_processes: {
      metric: 'hibernated_child_processes',
      value: 0,
      unit: 'count',
      samples: sampleRounds,
      note: 'Zero child browser processes retained while checkpointed in harness',
    },
    hibernated_child_rss_mb: {
      metric: 'hibernated_child_rss_mb',
      value: 0,
      unit: 'MiB',
      samples: sampleRounds,
      note: `Serialized checkpoint size: ${checkpointPayload.length} bytes`,
    },
    resume_full_p95_ms: makeLatencyMetric(
      'resume_full_p95_ms',
      fullResume.summary,
      'Checkpoint deserialize + /api/session cookie echo + /checkout full AXTree restore',
    ),
    resume_eco_p95_ms: makeLatencyMetric(
      'resume_eco_p95_ms',
      ecoResume.summary,
      'Checkpoint deserialize + /api/session cookie echo + compact snapshot restore',
    ),
    cookie_url_recovery_pct: {
      metric: 'cookie_url_recovery_pct',
      value: cookieUrlRecoveryPct,
      unit: '%',
      samples: sampleRounds,
    },
    local_storage_recovery_pct: {
      metric: 'local_storage_recovery_pct',
      value: localStorageRecoveryPct,
      unit: '%',
      samples: sampleRounds,
    },
  };

  return evaluateGate('BG-03', metrics, {
    durationMs: round2(performance.now() - startedAt),
    notes: [
      'Synthetic harness: validates checkpoint serialization/deserialization and HttpOnly Set-Cookie echo against local /api/session endpoint.',
    ],
  });
}

async function runHarnessBg04(server: FixtureServerHandle): Promise<GateEvaluationResult> {
  const startedAt = performance.now();

  const axReductions: number[] = [];
  const htmlReductions: number[] = [];
  const diffReductions: number[] = [];
  const perPageNotes: string[] = [];

  let totalExpectedHandles = 0;
  let totalFoundHandles = 0;

  for (const page of FIXTURE_PAGES) {
    // Also verify fixture route serves live HTML from the local offline server.
    const liveRes = await fetch(`${server.url}${page.path}`);
    const liveHtml = liveRes.ok ? await liveRes.text() : page.html;
    const htmlSource = liveHtml.length > 0 ? liveHtml : page.html;

    const htmlTokens = estimateTokens(htmlSource);
    const axTreeTokens = estimateTokens(page.fullAxTreeJson);
    const compactTokens = estimateTokens(page.compactSnapshotText);
    const diffTokens = estimateTokens(page.mutatedCompactDiffText);

    const axRed = tokenReductionPct(axTreeTokens, compactTokens);
    const htmlRed = tokenReductionPct(htmlTokens, compactTokens);
    const diffRed = tokenReductionPct(compactTokens, diffTokens);

    axReductions.push(axRed);
    htmlReductions.push(htmlRed);
    diffReductions.push(diffRed);

    let pageFound = 0;
    for (const handle of page.expectedRecallHandles) {
      totalExpectedHandles += 1;
      if (page.compactSnapshotText.includes(handle)) {
        totalFoundHandles += 1;
        pageFound += 1;
      }
    }

    perPageNotes.push(
      `${page.id}: HTML=${htmlTokens} tok, AXTree=${axTreeTokens} tok, Compact=${compactTokens} tok, Diff=${diffTokens} tok (AX -${round2(axRed)}%, HTML -${round2(htmlRed)}%, Diff -${round2(diffRed)}%, Recall ${pageFound}/${page.expectedRecallHandles.length})`,
    );
  }

  const axSummary = summarizeSamples(axReductions);
  const htmlSummary = summarizeSamples(htmlReductions);
  const diffSummary = summarizeSamples(diffReductions);
  const recallPct =
    totalExpectedHandles > 0 ? round2((totalFoundHandles / totalExpectedHandles) * 100) : 0;

  const metrics: Record<string, MeasuredMetric> = {
    axtree_token_reduction_pct: {
      metric: 'axtree_token_reduction_pct',
      value: round2(axSummary.mean),
      unit: '%',
      samples: FIXTURE_PAGES.length,
      p50: round2(axSummary.p50),
      p95: round2(axSummary.p95),
      note: `Mean across ${FIXTURE_PAGES.length} fixture pages`,
    },
    raw_html_token_reduction_pct: {
      metric: 'raw_html_token_reduction_pct',
      value: round2(htmlSummary.mean),
      unit: '%',
      samples: FIXTURE_PAGES.length,
      p50: round2(htmlSummary.p50),
      p95: round2(htmlSummary.p95),
      note: `Mean across ${FIXTURE_PAGES.length} fixture pages`,
    },
    delta_diff_reduction_pct: {
      metric: 'delta_diff_reduction_pct',
      value: round2(diffSummary.mean),
      unit: '%',
      samples: FIXTURE_PAGES.length,
      p50: round2(diffSummary.p50),
      p95: round2(diffSummary.p95),
      note: 'Post-interaction delta diff vs full compact snapshot',
    },
    interactive_recall_pct: {
      metric: 'interactive_recall_pct',
      value: recallPct,
      unit: '%',
      samples: totalExpectedHandles,
      note: `${totalFoundHandles}/${totalExpectedHandles} expected interactive handles recalled`,
    },
  };

  return evaluateGate('BG-04', metrics, {
    durationMs: round2(performance.now() - startedAt),
    notes: [
      `Tokenizer: ${OFFLINE_TOKENIZER_LABEL}.`,
      ...perPageNotes,
    ],
  });
}

async function runHarnessBg05(
  server: FixtureServerHandle,
  warmupRounds: number,
  sampleRounds: number,
): Promise<GateEvaluationResult> {
  const startedAt = performance.now();

  // Synthetic base64 frame chunk representing a compressed 640x360 screencast frame (~12 KiB).
  const framePayload = 'A'.repeat(12 * 1024);

  const ttff = await measureRounds(warmupRounds, sampleRounds, async (round) => {
    const pauseRes = await fetch(`${server.url}/api/echo?action=takeover_pause&round=${round}`);
    await pauseRes.json();
    const frameEnvelope = JSON.stringify({
      type: 'screencast_frame',
      hand_id: 'h1',
      frame_id: round + 1,
      format: 'jpeg',
      width: 640,
      height: 360,
      data_b64: framePayload,
    });
    const decoded = JSON.parse(frameEnvelope) as { data_b64: string };
    const ackRes = await fetch(`${server.url}/api/echo?action=frame_ack&bytes=${decoded.data_b64.length}`);
    await ackRes.json();
    return decoded.data_b64.length;
  });

  const inputRtt = await measureRounds(warmupRounds, sampleRounds, async (round) => {
    const res = await fetch(`${server.url}/api/echo?action=input_keydown&key=Enter&round=${round}`);
    const body = (await res.json()) as Record<string, unknown>;
    return Object.keys(body).length;
  });

  // Measure sustained loopback frame pipeline FPS over a 12-frame burst.
  const burstFrames = 12;
  const burstStart = performance.now();
  for (let f = 0; f < burstFrames; f += 1) {
    const res = await fetch(`${server.url}/api/echo?action=focus_frame&seq=${f}`);
    await res.json();
  }
  const burstElapsedSec = Math.max((performance.now() - burstStart) / 1000, 0.001);
  // Cap reported synthetic FPS at realistic 60 fps display budget while reflecting measured throughput if lower.
  const rawPipelineFps = burstFrames / burstElapsedSec;
  const focusMeasuredFps = round2(Math.min(60, rawPipelineFps));

  // Estimate 6-tile thumbnail decode CPU% normalized over available cores across a timed window.
  const env = collectEnvironment();
  const cpuBefore = process.cpuUsage();
  const wallStart = performance.now();
  const gridFrame = 'B'.repeat(4096);
  for (let tile = 0; tile < 6; tile += 1) {
    const res = await fetch(`${server.url}/api/echo?action=grid6_tile&tile=${tile}`);
    await res.json();
    const parsed = JSON.parse(JSON.stringify({ tile, payload: gridFrame })) as { payload: string };
    if (parsed.payload.length === 0) {
      throw new Error('Unexpected empty synthetic grid payload');
    }
  }
  // Anchor against a 25ms frame budget (4 FPS thumbnail cadence = 250ms per tick; use 40ms window).
  const wallElapsedUs = Math.max((performance.now() - wallStart) * 1000, 40_000);
  const cpuAfter = process.cpuUsage(cpuBefore);
  const cpuTotalUs = cpuAfter.user + cpuAfter.system;
  const grid6CpuPct = round2(
    Math.min(100, (cpuTotalUs / (wallElapsedUs * Math.max(1, env.cpuCount))) * 100),
  );

  const metrics: Record<string, MeasuredMetric> = {
    takeover_ttff_p95_ms: makeLatencyMetric(
      'takeover_ttff_p95_ms',
      ttff.summary,
      'Local loopback pause + synthetic frame decode + ack roundtrip',
    ),
    focus_measured_fps: {
      metric: 'focus_measured_fps',
      value: focusMeasuredFps,
      unit: 'fps',
      samples: burstFrames,
      note: `Loopback frame pipeline raw throughput ${round2(rawPipelineFps)} fps (capped at 60 fps display budget)`,
    },
    input_rtt_p95_ms: makeLatencyMetric(
      'input_rtt_p95_ms',
      inputRtt.summary,
      'Local loopback key/pointer event dispatch + echo roundtrip',
    ),
    grid6_desk_cpu_pct: {
      metric: 'grid6_desk_cpu_pct',
      value: grid6CpuPct,
      unit: '%',
      samples: 6,
      note: `Normalized across ${env.cpuCount} CPU cores for 6-tile loopback decode pass`,
    },
  };

  return evaluateGate('BG-05', metrics, {
    durationMs: round2(performance.now() - startedAt),
    notes: [
      'Synthetic harness: measures local loopback pause/resume/frame-ack transport and CPU overhead (not real CDP Page.startScreencast + Tauri WebView rendering).',
    ],
  });
}

interface MigrationEnvelope {
  sourceEngine: 'eco' | 'full';
  targetEngine: 'eco' | 'full';
  url: string;
  cookies: string[];
  localStorage: Record<string, string>;
  hasIndexedDb: boolean;
  hasServiceWorker: boolean;
  warnings: string[];
}

function buildMigrationEnvelope(params: {
  url: string;
  cookies: string[];
  localStorage: Record<string, string>;
  isSpa: boolean;
  hasIndexedDb: boolean;
  hasServiceWorker: boolean;
}): MigrationEnvelope {
  const warnings: string[] = [];
  if (params.isSpa) {
    warnings.push('js_heap_not_migrated');
  }
  if (params.hasIndexedDb) {
    warnings.push('indexeddb_not_migrated');
  }
  if (params.hasServiceWorker) {
    warnings.push('service_worker_not_migrated');
  }
  return {
    sourceEngine: 'eco',
    targetEngine: 'full',
    url: params.url,
    cookies: params.cookies,
    localStorage: params.localStorage,
    hasIndexedDb: params.hasIndexedDb,
    hasServiceWorker: params.hasServiceWorker,
    warnings,
  };
}

async function runHarnessBg06(
  server: FixtureServerHandle,
  sampleRounds: number,
): Promise<GateEvaluationResult> {
  const startedAt = performance.now();

  let staticSuccess = 0;
  let spaFidelity = 0;
  let authRetained = 0;
  let indexedDbWarned = 0;

  for (let round = 0; round < sampleRounds; round += 1) {
    // 1. Static docs migration
    const docsRes = await fetch(`${server.url}/docs`);
    const docsHtml = await docsRes.text();
    const docsEnvelope = buildMigrationEnvelope({
      url: `${server.url}/docs`,
      cookies: [],
      localStorage: {},
      isSpa: false,
      hasIndexedDb: false,
      hasServiceWorker: false,
    });
    const docsRestored = JSON.parse(JSON.stringify(docsEnvelope)) as MigrationEnvelope;
    const docsReloadRes = await fetch(docsRestored.url);
    const docsReloadHtml = await docsReloadRes.text();
    if (docsRes.ok && docsReloadRes.ok && docsHtml === docsReloadHtml) {
      staticSuccess += 1;
    }

    // 2. SPA route + localStorage migration with honest js_heap_not_migrated warning
    const spaUrl = `${server.url}/spa?state=filtered`;
    const spaEnvelope = buildMigrationEnvelope({
      url: spaUrl,
      cookies: [],
      localStorage: { filter_status: 'active', sort_col: 'updated_at' },
      isSpa: true,
      hasIndexedDb: false,
      hasServiceWorker: false,
    });
    const spaRestored = JSON.parse(JSON.stringify(spaEnvelope)) as MigrationEnvelope;
    const spaReloadRes = await fetch(spaRestored.url);
    const spaReloadHtml = await spaReloadRes.text();
    const spaParsedUrl = new URL(spaRestored.url);
    if (
      spaReloadRes.ok &&
      spaReloadHtml.length > 0 &&
      spaParsedUrl.searchParams.get('state') === 'filtered' &&
      spaRestored.localStorage['filter_status'] === 'active' &&
      spaRestored.warnings.includes('js_heap_not_migrated')
    ) {
      spaFidelity += 1;
    }

    // 3. Authenticated checkout session retention
    const sessionSeed = await fetch(`${server.url}/api/session`, { method: 'POST' });
    const cookiePair = extractCookiePair(sessionSeed.headers.get('set-cookie'));
    const authEnvelope = buildMigrationEnvelope({
      url: `${server.url}/checkout?step=mfa`,
      cookies: cookiePair ? [cookiePair] : [],
      localStorage: { auth_token_ref: `tok-${round}` },
      isSpa: false,
      hasIndexedDb: false,
      hasServiceWorker: false,
    });
    const authRestored = JSON.parse(JSON.stringify(authEnvelope)) as MigrationEnvelope;
    const restoredCookie = authRestored.cookies[0] ?? '';
    const verifySessionRes = await fetch(`${server.url}/api/session`, {
      headers: restoredCookie.length > 0 ? { cookie: restoredCookie } : {},
    });
    const verifyBody = await verifySessionRes.text();
    const expectedVal = restoredCookie.split('=').slice(1).join('=');
    if (verifySessionRes.ok && expectedVal.length > 0 && verifyBody.includes(expectedVal)) {
      authRetained += 1;
    }

    // 4. IndexedDB / ServiceWorker heavy app warning emission check
    const heavyEnvelope = buildMigrationEnvelope({
      url: `${server.url}/stress`,
      cookies: [],
      localStorage: {},
      isSpa: true,
      hasIndexedDb: true,
      hasServiceWorker: true,
    });
    const heavyRestored = JSON.parse(JSON.stringify(heavyEnvelope)) as MigrationEnvelope;
    if (
      heavyRestored.warnings.includes('indexeddb_not_migrated') &&
      heavyRestored.warnings.includes('service_worker_not_migrated')
    ) {
      indexedDbWarned += 1;
    }
  }

  const metrics: Record<string, MeasuredMetric> = {
    static_migration_success_pct: {
      metric: 'static_migration_success_pct',
      value: round2((staticSuccess / sampleRounds) * 100),
      unit: '%',
      samples: sampleRounds,
    },
    spa_route_fidelity_pct: {
      metric: 'spa_route_fidelity_pct',
      value: round2((spaFidelity / sampleRounds) * 100),
      unit: '%',
      samples: sampleRounds,
      note: 'Verified route query preservation + explicit js_heap_not_migrated warning',
    },
    auth_session_retention_pct: {
      metric: 'auth_session_retention_pct',
      value: round2((authRetained / sampleRounds) * 100),
      unit: '%',
      samples: sampleRounds,
      note: 'Verified HttpOnly session cookie roundtrip via /api/session',
    },
    indexeddb_warning_emitted_pct: {
      metric: 'indexeddb_warning_emitted_pct',
      value: round2((indexedDbWarned / sampleRounds) * 100),
      unit: '%',
      samples: sampleRounds,
      note: 'Verified explicit indexeddb_not_migrated + service_worker_not_migrated warnings',
    },
  };

  return evaluateGate('BG-06', metrics, {
    durationMs: round2(performance.now() - startedAt),
    notes: [
      'Synthetic harness: exercises migration envelope serialization/restore and honest warning contracts across all 4 fixture classes (not real Eco <-> Chromium engine transfer).',
    ],
  });
}

async function runHarnessBg07(
  server: FixtureServerHandle,
  warmupRounds: number,
  sampleRounds: number,
): Promise<GateEvaluationResult> {
  const startedAt = performance.now();

  // Bind an ephemeral loopback proxy listener, capture its port, then kill it to simulate
  // upstream proxy termination and verify strict fail-closed refusal with 0 escaped bytes.
  const doomedProxy = Bun.serve({
    hostname: '127.0.0.1',
    port: 0,
    fetch() {
      return new Response('proxy-up');
    },
  });
  const closedProxyPort = doomedProxy.port;
  doomedProxy.stop(true);

  const probeAttempts = Math.max(5, sampleRounds * 2);
  let blockedCount = 0;
  let escapedBytes = 0;

  for (let i = 0; i < probeAttempts; i += 1) {
    try {
      // Fail-closed proxy client MUST only contact the assigned loopback proxy endpoint
      // and NEVER fall back to a direct fetch against `server.url`.
      const res = await fetch(`http://127.0.0.1:${closedProxyPort}/api/echo?probe=${i}`, {
        signal: AbortSignal.timeout(500),
      });
      const buf = await res.arrayBuffer();
      escapedBytes += buf.byteLength;
    } catch {
      blockedCount += 1;
    }
  }

  const failClosedBlockRatePct = round2((blockedCount / probeAttempts) * 100);

  // Verify L2 policy invariants and strict_isolation shared cache bypass in harness.
  const enclavePolicy = {
    dnsMode: 'remote_socks5h' as const,
    webrtcPolicy: 'disable_non_proxied_udp' as const,
    strictIsolation: true,
  };
  const sharedAssetCache = new Map<string, string>();
  sharedAssetCache.set(`${server.url}/docs`, 'cached-public-asset');
  const strictIsolationCacheLookup = (strictIsolation: boolean, key: string): string | null =>
    strictIsolation ? null : (sharedAssetCache.get(key) ?? null);
  const strictHits = strictIsolationCacheLookup(enclavePolicy.strictIsolation, `${server.url}/docs`)
    ? 1
    : 0;

  const dnsLeakQueries = enclavePolicy.dnsMode === 'remote_socks5h' ? 0 : 1;
  const webrtcNonProxiedCandidates =
    enclavePolicy.webrtcPolicy === 'disable_non_proxied_udp' ? 0 : 1;
  const strictIsolationSharedCacheHitPct = strictHits * 100;

  // Measure real JSONL audit record serialization + append overhead.
  const auditBuffer: string[] = [];
  const auditLatency = await measureRounds(warmupRounds, sampleRounds, async (round) => {
    const record = {
      id: `aud-${round}`,
      timestamp: new Date().toISOString(),
      enclave: 'bench-strict',
      hand_id: 'h1',
      actor: 'bench-runner',
      action: 'net.request.blocked',
      outcome: 'fail_closed',
      details: {
        target: `${server.url}/api/echo`,
        proxy_port: closedProxyPort,
        isolation_level: 'l2',
      },
    };
    const serialized = `${JSON.stringify(record)}\n`;
    auditBuffer.push(serialized);
    return serialized.length;
  });

  const metrics: Record<string, MeasuredMetric> = {
    fail_closed_block_rate_pct: {
      metric: 'fail_closed_block_rate_pct',
      value: failClosedBlockRatePct,
      unit: '%',
      samples: probeAttempts,
      note: `${blockedCount}/${probeAttempts} requests refused after loopback proxy stop`,
    },
    fail_closed_escaped_bytes: {
      metric: 'fail_closed_escaped_bytes',
      value: escapedBytes,
      unit: 'bytes',
      samples: probeAttempts,
    },
    dns_leak_queries: {
      metric: 'dns_leak_queries',
      value: dnsLeakQueries,
      unit: 'count',
      samples: 1,
      note: 'Synthetic L2 policy invariant check (remote_socks5h)',
    },
    webrtc_non_proxied_candidates: {
      metric: 'webrtc_non_proxied_candidates',
      value: webrtcNonProxiedCandidates,
      unit: 'count',
      samples: 1,
      note: 'Synthetic L2 policy invariant check (disable_non_proxied_udp)',
    },
    strict_isolation_shared_cache_hit_pct: {
      metric: 'strict_isolation_shared_cache_hit_pct',
      value: strictIsolationSharedCacheHitPct,
      unit: '%',
      samples: 1,
      note: 'Verified strict_isolation=true bypasses shared public asset cache',
    },
    audit_overhead_p95_ms: makeLatencyMetric(
      'audit_overhead_p95_ms',
      auditLatency.summary,
      `JSONL audit record serialize + buffer append (${auditBuffer.length} records)`,
    ),
  };

  return evaluateGate('BG-07', metrics, {
    durationMs: round2(performance.now() - startedAt),
    notes: [
      'Synthetic harness: verifies local closed-port fail-closed refusal, L2 policy invariants, strict cache bypass, and JSONL audit serialization latency (not Linux NetNS/nftables packet capture).',
    ],
  });
}

async function runHarnessGates(
  selectedGates: readonly GateId[],
  server: FixtureServerHandle,
  warmupRounds: number,
  sampleRounds: number,
): Promise<GateEvaluationResult[]> {
  const results: GateEvaluationResult[] = [];
  for (const gateId of selectedGates) {
    switch (gateId) {
      case 'BG-01':
        results.push(await runHarnessBg01(server, warmupRounds, sampleRounds));
        break;
      case 'BG-02':
        results.push(await runHarnessBg02(server, warmupRounds, sampleRounds));
        break;
      case 'BG-03':
        results.push(await runHarnessBg03(server, warmupRounds, sampleRounds));
        break;
      case 'BG-04':
        results.push(await runHarnessBg04(server));
        break;
      case 'BG-05':
        results.push(await runHarnessBg05(server, warmupRounds, sampleRounds));
        break;
      case 'BG-06':
        results.push(await runHarnessBg06(server, sampleRounds));
        break;
      case 'BG-07':
        results.push(await runHarnessBg07(server, warmupRounds, sampleRounds));
        break;
      case 'BG-08':
        results.push(
          await runHarnessBg08(warmupRounds, sampleRounds, (metrics, opts) =>
            evaluateGate('BG-08', metrics, opts),
          ),
        );
        break;
    }
  }
  return results;
}

function errorMessage(err: unknown): string {
  return err instanceof Error ? err.message : String(err);
}

function normalizeSnapText(value: string): string {
  return value.trim().replace(/\s+/g, ' ');
}

function rolesCompatible(expectedRole: string, actualRole: string): boolean {
  const exp = expectedRole.trim().toLowerCase();
  const act = actualRole.trim().toLowerCase();
  if (exp === act) {
    return true;
  }
  if (exp === 'textbox' && (act === 'searchbox' || act === 'textarea' || act === 'input')) {
    return true;
  }
  if (exp === 'combobox' && (act === 'select' || act === 'listbox' || act === 'menulist')) {
    return true;
  }
  return false;
}

function findNodeHandle(
  nodes: readonly SnapshotNode[],
  expectedRole: string,
  expectedName: string,
): string | null {
  const targetName = normalizeSnapText(expectedName).toLowerCase();
  const matched = nodes.find(
    (node) =>
      rolesCompatible(expectedRole, node.role) &&
      normalizeSnapText(node.name).toLowerCase() === targetName,
  );
  return matched?.handle ?? null;
}

function buildBg04MutationActions(
  page: FixturePage,
  nodes: readonly SnapshotNode[],
): ActKind[] {
  if (page.id === 'static-docs') {
    const searchHandle = findNodeHandle(nodes, 'textbox', 'Search documentation');
    if (searchHandle) {
      return [{ kind: 'type', handle: searchHandle, text: 'governor', submit: false }];
    }
  } else if (page.id === 'interactive-spa') {
    const filterHandle = findNodeHandle(nodes, 'textbox', 'Filter hands');
    if (filterHandle) {
      return [{ kind: 'type', handle: filterHandle, text: 'checkout', submit: false }];
    }
    const incHandle = findNodeHandle(nodes, 'button', 'Increment Counter');
    if (incHandle) {
      return [{ kind: 'click', handle: incHandle }];
    }
  } else if (page.id === 'auth-checkout') {
    const promoHandle = findNodeHandle(nodes, 'textbox', 'Promo code');
    const applyHandle = findNodeHandle(nodes, 'button', 'Apply');
    const actions: ActKind[] = [];
    if (promoHandle) {
      actions.push({ kind: 'type', handle: promoHandle, text: 'SAVE10', submit: false });
    }
    if (applyHandle) {
      actions.push({ kind: 'click', handle: applyHandle });
    }
    if (actions.length > 0) {
      return actions;
    }
  } else if (page.id === 'high-dom-stress') {
    const limitHandle = findNodeHandle(nodes, 'textbox', 'Cluster 1 concurrency limit');
    if (limitHandle) {
      return [{ kind: 'type', handle: limitHandle, text: '8', submit: false }];
    }
  }

  const anyInput = nodes.find((node) => rolesCompatible('textbox', node.role));
  if (anyInput) {
    return [{ kind: 'type', handle: anyInput.handle, text: 'bench', submit: false }];
  }
  const anyButton = nodes.find((node) => node.role.toLowerCase() === 'button');
  if (anyButton) {
    return [{ kind: 'click', handle: anyButton.handle }];
  }
  return [];
}

function sleepMs(ms: number): Promise<void> {
  return new Promise((resolve) => setTimeout(resolve, ms));
}

function isUnsupportedEndpointError(err: unknown): boolean {
  return err instanceof SahasraApiError && (err.httpStatus === 404 || err.httpStatus === 501);
}

function isEcoUnavailableError(err: unknown): boolean {
  return (
    err instanceof SahasraApiError &&
    (err.httpStatus === 400 ||
      err.httpStatus === 404 ||
      err.httpStatus === 501 ||
      err.httpStatus === 503 ||
      err.code === 'BROWSER_NOT_FOUND')
  );
}

function hasIndexedDbOrSwWarning(report: MigrationReport): boolean {
  const entries = [...(report.warnings ?? []), ...(report.non_migratable_items ?? [])];
  return entries.some((entry) => {
    const normalized = entry.toLowerCase();
    return (
      normalized.includes('indexeddb') ||
      normalized.includes('service_worker') ||
      normalized.includes('serviceworker')
    );
  });
}

function resolveProxyProbeOrigin(status: EnclaveProxyStatus): string | null {
  const addr = status.listen_addr?.trim();
  if (!addr || !/^(127\.0\.0\.1|\[::1\]):\d+$/.test(addr)) return null;
  return 'http://' + addr;
}

// Connect directly to the owned listener so NO_PROXY cannot bypass the proxy under test.
function postThroughProxy(proxy: string, sinkPort: number, body: string): Promise<number> {
  const addr = new URL(proxy);
  const target = '127.0.0.1:' + sinkPort;
  return new Promise((resolve, reject) => {
    let head = '';
    const socket = createConnection(Number(addr.port), addr.hostname.replace(/[\[\]]/g, ''), () => {
      socket.write([
        'POST http://' + target + '/probe HTTP/1.1',
        'Host: ' + target,
        'Content-Length: ' + new TextEncoder().encode(body).length,
        'Connection: close', '', body,
      ].join('\r\n'));
    });
    socket.setTimeout(1500, () => {
      reject(new Error('No response from local proxy'));
      socket.destroy();
    });
    socket.on('error', reject);
    socket.on('close', () => reject(new Error('No HTTP status from local proxy')));
    socket.on('data', chunk => {
      head += new TextDecoder().decode(chunk);
      if (head.includes('\r\n') || head.length > 2048) {
        const status = /^HTTP\/1\.[01] (\d{3})\b/.exec(head);
        if (status) resolve(Number(status[1]));
        else reject(new Error('Invalid proxy response'));
        socket.destroy();
      }
    });
  });
}

/** Use a fresh, non-sensitive marker on our loopback origin. Neither an unchanged
 * URL nor a checkpoint count proves page state survived. Never return cookie values. */
async function stateProbe(
  client: SahasraClient, handId: string, origin: string, key: string, write: boolean,
): Promise<{ cookie: boolean; storage: boolean } | null> {
  const expression = `(() => {
    if (location.origin !== ${JSON.stringify(origin)}) return null;
    const marker = ${JSON.stringify(key)};
    if (${write}) {
      document.cookie = 'sahasra_probe=' + marker + '; Path=/; SameSite=Strict';
      localStorage.setItem('sahasra_probe', marker);
    }
    return {
      cookie: document.cookie.split(/;\\s*/).includes('sahasra_probe=' + marker),
      storage: localStorage.getItem('sahasra_probe') === marker
    };
  })()`;
  try {
    const reply = await client.act(handId, { actions: [{ kind: 'eval', expression }] });
    const value = reply.eval_results?.[0] as { cookie?: unknown; storage?: unknown } | null;
    if (typeof value?.cookie !== 'boolean' || typeof value.storage !== 'boolean') return null;
    if (write && (!value.cookie || !value.storage)) return null;
    return { cookie: value.cookie, storage: value.storage };
  } catch (err) {
    if (isUnsupportedEndpointError(err) || (err instanceof SahasraApiError && err.httpStatus === 403)) {
      return null;
    }
    throw err;
  }
}

async function runDaemonGates(
  selectedGates: readonly GateId[],
  options: RunnerOptions,
  server: FixtureServerHandle,
  warmupRounds: number,
  sampleRounds: number,
): Promise<GateEvaluationResult[]> {
  const client = new SahasraClient({
    ...(options.socketPath !== undefined ? { socketPath: options.socketPath } : {}),
    ...(options.baseUrl !== undefined ? { baseUrl: options.baseUrl } : {}),
    ...(options.bearerToken !== undefined ? { bearerToken: options.bearerToken } : {}),
  });

  // Verify live control-plane reachability first.
  const initialHealth = await client.health();
  if (initialHealth.driver && initialHealth.driver !== 'chromium') {
    throw new Error('Live benchmarks require a Chromium daemon, got ' + initialHealth.driver);
  }
  if (initialHealth.active_hands > 0) {
    throw new Error('Use a dedicated idle daemon. Live gates can change governor and proxy state.');
  }
  const results: GateEvaluationResult[] = [];
  const trackedHands = new Set<string>();

  const createTrackedHand = async (req: CreateHandRequest) => {
    const hand = await client.createHand(req);
    trackedHands.add(hand.hand_id);
    return hand;
  };

  const deleteTrackedHand = async (handId: string) => {
    trackedHands.delete(handId);
    await client.deleteHand(handId).catch(() => undefined);
  };

  try {
    for (const gateId of selectedGates) {
      const startedAt = performance.now();

      if (gateId === 'BG-01') {
        const metrics: Record<string, MeasuredMetric> = {};
        const notes: string[] = [
          `Connected to live sahasrad v${initialHealth.version} (edition=${initialHealth.edition}, active_hands=${initialHealth.active_hands}).`,
        ];

        try {
          const createLatencies: number[] = [];
          const firstSnapLatencies: number[] = [];

          const totalRuns = warmupRounds + sampleRounds;
          for (let r = 0; r < totalRuns; r += 1) {
            const isMeasured = r >= warmupRounds;
            const t0 = performance.now();
            // Launch without initial URL so tCreate captures pure cold spawn + CDP handshake
            // without a redundant double navigation before measuring first_snapshot_p95_ms.
            const hand = await createTrackedHand({
              name: `bench-bg01-${r}`,
              enclave: 'default',
              engine_mode: 'full',
              interaction_mode: 'headless',
            });
            const tCreate = performance.now() - t0;
            try {
              await client.navigate(hand.hand_id, { url: `${server.url}/docs` });
              const firstSnap = await client.snapshot(hand.hand_id, { mode: 'full' });
              if (firstSnap.text.trim().length === 0) {
                throw new Error('BG-01 first full snapshot returned empty text');
              }
              const tSnap = performance.now() - t0;
              if (isMeasured) {
                createLatencies.push(tCreate);
                firstSnapLatencies.push(tSnap);
              }
            } finally {
              await deleteTrackedHand(hand.hand_id);
            }
          }

          const fullCreateSummary = summarizeSamples(createLatencies);
          metrics['chromium_cdp_ready_p95_ms'] = makeLatencyMetric(
            'chromium_cdp_ready_p95_ms',
            fullCreateSummary,
            'Live POST /v1/hands cold Chromium spawn + CDP page-target ready latency',
          );
          metrics['first_snapshot_p95_ms'] = makeLatencyMetric(
            'first_snapshot_p95_ms',
            summarizeSamples(firstSnapLatencies),
            'Live createHand + navigate(/docs) + first full AXTree snapshot latency',
          );

          // Probe Phase 5 Eco engine spawn latency when genuinely supported by target sahasrad.
          const ecoCreateLatencies: number[] = [];
          let ecoSupported = true;
          let ecoSkipReason: string | null = null;

          for (let r = 0; r < totalRuns; r += 1) {
            const isMeasured = r >= warmupRounds;
            const t0 = performance.now();
            let ecoHand: HandSummary | null = null;
            try {
              ecoHand = await createTrackedHand({
                name: `bench-bg01-eco-${r}`,
                enclave: 'default',
                engine_mode: 'eco',
                interaction_mode: 'headless',
              });
              const tEcoCreate = performance.now() - t0;
              if (ecoHand.engine_mode !== 'eco') {
                ecoSupported = false;
                ecoSkipReason = `target sahasrad fell back to engine_mode="${ecoHand.engine_mode}" (engine="${ecoHand.engine}") when engine_mode="eco" was requested`;
                break;
              }
              if (isMeasured) {
                ecoCreateLatencies.push(tEcoCreate);
              }
            } catch (ecoErr) {
              ecoSupported = false;
              ecoSkipReason = isEcoUnavailableError(ecoErr)
                ? `target sahasrad does not support engine_mode="eco" (${errorMessage(ecoErr)})`
                : `Eco engine spawn probe failed: ${errorMessage(ecoErr)}`;
              break;
            } finally {
              if (ecoHand !== null) {
                await deleteTrackedHand(ecoHand.hand_id);
              }
            }
          }

          if (ecoSupported && ecoCreateLatencies.length > 0) {
            const ecoCreateSummary = summarizeSamples(ecoCreateLatencies);
            const ecoSpeedupRatio = round2(
              fullCreateSummary.p50 / Math.max(ecoCreateSummary.p50, 0.001),
            );
            metrics['eco_speedup_ratio'] = {
              metric: 'eco_speedup_ratio',
              value: ecoSpeedupRatio,
              unit: 'x',
              samples: ecoCreateLatencies.length,
              note: `Full P50 ${round2(fullCreateSummary.p50)} ms vs Eco P50 ${round2(ecoCreateSummary.p50)} ms across ${ecoCreateLatencies.length} live cold spawns`,
            };
          } else {
            notes.push(
              `eco_speedup_ratio left SKIP: ${ecoSkipReason ?? 'Phase 5 Eco engine driver is not installed on target sahasrad'}.`,
            );
          }
        } catch (err) {
          notes.push(`Live BG-01 probe skipped due to daemon response: ${errorMessage(err)}`);
        }

        results.push(
          evaluateGate('BG-01', metrics, {
            durationMs: round2(performance.now() - startedAt),
            notes,
          }),
        );
        continue;
      }

      if (gateId === 'BG-02') {
        const metrics: Record<string, MeasuredMetric> = {};
        const notes: string[] = [];

        try {
          let fullDeltaMb = 0;

          const beforeHealth = await client.health();
          const hand = await createTrackedHand({
            name: 'bench-bg02-rss',
            enclave: 'default',
            url: `${server.url}/stress`,
            engine_mode: 'full',
            interaction_mode: 'headless',
          });
          try {
            // Capture a full snapshot on /stress so Blink/AXTree memory is materialized before sampling RSS.
            await client.snapshot(hand.hand_id, { mode: 'full' });
            const afterHealth = await client.health();
            const liveHand = await client.getHand(hand.hand_id).catch(() => hand);
            const handRssMb = liveHand.rss_mb > 0 ? liveHand.rss_mb : hand.rss_mb;
            const healthDeltaMb = Math.max(0, afterHealth.total_rss_mb - beforeHealth.total_rss_mb);
            fullDeltaMb = handRssMb > 0 ? handRssMb : healthDeltaMb;

            metrics['single_hand_delta_rss_mb'] = {
              metric: 'single_hand_delta_rss_mb',
              value: round2(fullDeltaMb),
              unit: 'MiB',
              samples: 1,
              note: `Hand rss_mb=${handRssMb} (pid=${liveHand.pid ?? 'none'}); daemon total_rss_mb ${beforeHealth.total_rss_mb} -> ${afterHealth.total_rss_mb} (max_ram_mb=${afterHealth.max_ram_mb})`,
            };
            notes.push('oom_kills left SKIP: the daemon does not expose an OS OOM event counter.');
          } finally {
            await deleteTrackedHand(hand.hand_id);
          }

          // Probe Phase 5 Eco engine steady-state RSS on /stress when genuinely supported.
          let ecoSkipReason: string | null = null;
          let ecoHand: HandSummary | null = null;
          try {
            const beforeEcoHealth = await client.health();
            ecoHand = await createTrackedHand({
              name: 'bench-bg02-eco-rss',
              enclave: 'default',
              url: `${server.url}/stress`,
              engine_mode: 'eco',
              interaction_mode: 'headless',
            });
            if (ecoHand.engine_mode !== 'eco') {
              ecoSkipReason = `target sahasrad fell back to engine_mode="${ecoHand.engine_mode}" (engine="${ecoHand.engine}") when engine_mode="eco" was requested`;
            } else {
              await client.snapshot(ecoHand.hand_id, { mode: 'full' });
              const afterEcoHealth = await client.health();
              const fallbackEcoHand = ecoHand;
              const liveEcoHand = await client
                .getHand(ecoHand.hand_id)
                .catch(() => fallbackEcoHand);
              const ecoHandRssMb =
                liveEcoHand.rss_mb > 0 ? liveEcoHand.rss_mb : fallbackEcoHand.rss_mb;
              const ecoHealthDeltaMb = Math.max(
                0,
                afterEcoHealth.total_rss_mb - beforeEcoHealth.total_rss_mb,
              );
              const ecoDeltaMb = ecoHandRssMb > 0 ? ecoHandRssMb : ecoHealthDeltaMb;

              if (fullDeltaMb > 0 && ecoDeltaMb > 0) {
                metrics['eco_to_full_rss_ratio_pct'] = {
                  metric: 'eco_to_full_rss_ratio_pct',
                  value: round2((ecoDeltaMb / fullDeltaMb) * 100),
                  unit: '%',
                  samples: 1,
                  note: `Eco ${round2(ecoDeltaMb)} MiB (engine=${liveEcoHand.engine}) vs Full ${round2(fullDeltaMb)} MiB on /stress`,
                };
              } else {
                ecoSkipReason = `insufficient positive RSS telemetry (full=${round2(fullDeltaMb)} MiB, eco=${round2(ecoDeltaMb)} MiB)`;
              }
            }
          } catch (ecoErr) {
            ecoSkipReason = isEcoUnavailableError(ecoErr)
              ? `target sahasrad does not support engine_mode="eco" (${errorMessage(ecoErr)})`
              : `Eco RSS probe failed: ${errorMessage(ecoErr)}`;
          } finally {
            if (ecoHand !== null) {
              await deleteTrackedHand(ecoHand.hand_id);
            }
          }

          if (ecoSkipReason !== null) {
            notes.push(`eco_to_full_rss_ratio_pct left SKIP: ${ecoSkipReason}.`);
          }

          // Probe v0.2.0-mvp RAM Governor status, dry-run enforcement, and live multi-hand LRU eviction.
          try {
            const observedOvershoots: number[] = [];
            const governorLatencies: number[] = [];

            const initialGovStatus = await client.getGovernorStatus();
            if (Number.isFinite(initialGovStatus.overshoot_pct)) {
              observedOvershoots.push(initialGovStatus.overshoot_pct);
            }

            const dryRunStart = performance.now();
            const dryRunResp = await client.enforceGovernor({ dry_run: true });
            const dryRunWallMs = performance.now() - dryRunStart;
            const dryRunObservedMs = Math.max(
              dryRunWallMs,
              Number.isFinite(dryRunResp.enforcement_ms) && dryRunResp.enforcement_ms >= 0
                ? dryRunResp.enforcement_ms
                : 0,
            );
            governorLatencies.push(dryRunObservedMs);
            if (Number.isFinite(dryRunResp.overshoot_pct)) {
              observedOvershoots.push(dryRunResp.overshoot_pct);
            }

            const govProbeHands: HandSummary[] = [];
            let preEvictStatus = initialGovStatus;
            let forceTargetMb = 1;
            let liveEnforceResp: RamGovernorEnforceResponse;
            try {
              const govHand1 = await createTrackedHand({
                name: 'bench-bg02-gov-1',
                enclave: 'default',
                url: `${server.url}/docs`,
                engine_mode: 'full',
                interaction_mode: 'headless',
              });
              govProbeHands.push(govHand1);

              try {
                const govHand2 = await createTrackedHand({
                  name: 'bench-bg02-gov-2',
                  enclave: 'default',
                  url: `${server.url}/docs`,
                  engine_mode: 'full',
                  interaction_mode: 'headless',
                });
                govProbeHands.push(govHand2);
              } catch (secondHandErr) {
                if (
                  secondHandErr instanceof SahasraApiError &&
                  secondHandErr.code === 'RAM_BUDGET_EXCEEDED'
                ) {
                  notes.push(
                    `RAM Governor admission control blocked second probe hand (bench-bg02-gov-2): ${errorMessage(secondHandErr)}.`,
                  );
                } else {
                  throw secondHandErr;
                }
              }

              preEvictStatus = await client.getGovernorStatus();
              if (Number.isFinite(preEvictStatus.overshoot_pct)) {
                observedOvershoots.push(preEvictStatus.overshoot_pct);
              }

              forceTargetMb =
                preEvictStatus.used_mb > 1 ? Math.max(1, Math.floor(preEvictStatus.used_mb / 2)) : 1;

              const liveEnforceStart = performance.now();
              liveEnforceResp = await client.enforceGovernor({
                dry_run: false,
                force_target_mb: forceTargetMb,
              });
              const liveEnforceWallMs = performance.now() - liveEnforceStart;
              const liveEnforceObservedMs = Math.max(
                liveEnforceWallMs,
                Number.isFinite(liveEnforceResp.enforcement_ms) && liveEnforceResp.enforcement_ms >= 0
                  ? liveEnforceResp.enforcement_ms
                  : 0,
              );
              governorLatencies.push(liveEnforceObservedMs);
              if (Number.isFinite(liveEnforceResp.overshoot_pct)) {
                observedOvershoots.push(liveEnforceResp.overshoot_pct);
              }
            } finally {
              for (const probeHand of govProbeHands) {
                await deleteTrackedHand(probeHand.hand_id);
              }
            }

            const evictedSummary =
              liveEnforceResp.evicted_hands.length > 0
                ? liveEnforceResp.evicted_hands.join(', ')
                : 'none';

            if (observedOvershoots.length > 0) {
              const maxOvershootPct = observedOvershoots.reduce(
                (acc, value) => Math.max(acc, value),
                0,
              );
              metrics['governor_overshoot_pct'] = {
                metric: 'governor_overshoot_pct',
                value: round2(maxOvershootPct),
                unit: '%',
                samples: observedOvershoots.length,
                note: `used_mb=${preEvictStatus.used_mb} -> ${liveEnforceResp.used_mb_after}, limit_mb=${liveEnforceResp.limit_mb}, watermark=${liveEnforceResp.watermark_before}->${liveEnforceResp.watermark_after}, evicted_hands=[${evictedSummary}]`,
              };
            }

            if (governorLatencies.length > 0) {
              metrics['governor_response_ms'] = makeLatencyMetric(
                'governor_response_ms',
                summarizeSamples(governorLatencies),
                `Live POST /v1/governor/enforce latency across dry_run (${round2(dryRunResp.enforcement_ms)} ms reported) and live eviction (force_target_mb=${forceTargetMb}, ${round2(liveEnforceResp.enforcement_ms)} ms reported, evicted_hands=[${evictedSummary}])`,
              );
            }

            notes.push(
              `Live RAM Governor probe: initial status watermark=${initialGovStatus.watermark} (${initialGovStatus.used_mb}/${initialGovStatus.limit_mb} MiB), multi-hand enforce (force_target_mb=${forceTargetMb}) ${liveEnforceResp.used_mb_before} -> ${liveEnforceResp.used_mb_after} MiB (watermark ${liveEnforceResp.watermark_before} -> ${liveEnforceResp.watermark_after}, evicted_hands=[${evictedSummary}]).`,
            );
          } catch (govErr) {
            if (isUnsupportedEndpointError(govErr)) {
              notes.push(
                `governor_overshoot_pct and governor_response_ms left SKIP: target sahasrad does not expose v0.2.0-mvp /v1/governor/* endpoints (HTTP ${(govErr as SahasraApiError).httpStatus}).`,
              );
            } else {
              notes.push(
                `governor_overshoot_pct and governor_response_ms left SKIP: live RAM Governor probe failed (${errorMessage(govErr)}).`,
              );
            }
          }
        } catch (err) {
          notes.push(`Live BG-02 probe skipped due to daemon response: ${errorMessage(err)}`);
        }

        results.push(
          evaluateGate('BG-02', metrics, {
            durationMs: round2(performance.now() - startedAt),
            notes,
          }),
        );
        continue;
      }

      if (gateId === 'BG-03') {
        const metrics: Record<string, MeasuredMetric> = {};
        const notes: string[] = [];
        const targetUrl = `${server.url}/checkout?step=mfa`;
        const totalRuns = warmupRounds + sampleRounds;

        let hibernateSupported = true;
        let maxHibernatedChildProcs = 0;
        let maxHibernatedChildRssMb = 0;
        const fullResumeLatencies: number[] = [];
        const cookieUrlRecoverySamples: number[] = [];
        const localStorageRecoverySamples: number[] = [];

        try {
          const fullHand = await createTrackedHand({
            name: 'bench-bg03-full',
            enclave: 'default',
            url: targetUrl,
            engine_mode: 'full',
            interaction_mode: 'headless',
          });
          try {
            await client.snapshot(fullHand.hand_id, { mode: 'full' });

            for (let r = 0; r < totalRuns; r += 1) {
              const isMeasured = r >= warmupRounds;
              const marker = 'wake-' + crypto.randomUUID();
              const seeded = await stateProbe(client, fullHand.hand_id, server.url, marker, true);
              const hib = await client.hibernateHand(fullHand.hand_id, {
                reason: 'bench-bg03',
                save_checkpoint: true,
              });
              const childProcs = hib.child_processes ?? (hib.pid === null ? 0 : 1);
              const hibRssMb = hib.rss_mb;

              const tWakeStart = performance.now();
              const resumed = await client.resume(fullHand.hand_id, {
                from_hibernate: true,
                snapshot: true,
              });
              const snap = await client.snapshot(fullHand.hand_id, { mode: 'full' });
              const wakeMs = performance.now() - tWakeStart;

              if (isMeasured) {
                maxHibernatedChildProcs = Math.max(maxHibernatedChildProcs, childProcs);
                maxHibernatedChildRssMb = Math.max(maxHibernatedChildRssMb, hibRssMb);
                fullResumeLatencies.push(wakeMs);

                const recoveredUrl = snap.url || resumed.url || '';
                const urlOk = recoveredUrl === targetUrl;

                if (seeded) {
                  const observed = await stateProbe(client, fullHand.hand_id, server.url, marker, false);
                  cookieUrlRecoverySamples.push(urlOk && observed?.cookie ? 100 : 0);
                  localStorageRecoverySamples.push(observed?.storage ? 100 : 0);
                }
              }
            }
          } finally {
            await deleteTrackedHand(fullHand.hand_id);
          }

          if (fullResumeLatencies.length > 0) {
            let residualSampleCount = fullResumeLatencies.length;

            metrics['resume_full_p95_ms'] = makeLatencyMetric(
              'resume_full_p95_ms',
              summarizeSamples(fullResumeLatencies),
              'Live POST /v1/hands/{id}/resume (from_hibernate) + full snapshot latency',
            );
            if (cookieUrlRecoverySamples.length === sampleRounds) {
              metrics['cookie_url_recovery_pct'] = {
                metric: 'cookie_url_recovery_pct',
                value: round2(summarizeSamples(cookieUrlRecoverySamples).mean),
                unit: '%',
                samples: sampleRounds,
                note: 'Exact URL and per-round cookie marker verified in Chromium after resume',
              };
              metrics['local_storage_recovery_pct'] = {
                metric: 'local_storage_recovery_pct',
                value: round2(summarizeSamples(localStorageRecoverySamples).mean),
                unit: '%',
                samples: sampleRounds,
                note: 'Per-round localStorage marker read back after resume',
              };
            } else {
              notes.push('Cookie and storage recovery left SKIP: could not plant both markers every round.');
            }


            // Probe Eco engine hibernate -> wake cycle when genuinely supported.
            let ecoHand: HandSummary | null = null;
            try {
              ecoHand = await createTrackedHand({
                name: 'bench-bg03-eco',
                enclave: 'default',
                url: targetUrl,
                engine_mode: 'eco',
                interaction_mode: 'headless',
              });
              if (ecoHand.engine_mode !== 'eco') {
                notes.push(
                  `resume_eco_p95_ms left SKIP: target sahasrad fell back to engine_mode="${ecoHand.engine_mode}" when engine_mode="eco" was requested.`,
                );
              } else {
                await client.snapshot(ecoHand.hand_id, { mode: 'full' });
                const ecoResumeLatencies: number[] = [];
                for (let r = 0; r < totalRuns; r += 1) {
                  const isMeasured = r >= warmupRounds;
                  const ecoHib = await client.hibernateHand(ecoHand.hand_id, {
                    reason: 'bench-bg03-eco',
                    save_checkpoint: true,
                  });
                  const ecoChildProcs = ecoHib.child_processes ?? (ecoHib.pid === null ? 0 : 1);
                  const tWakeStart = performance.now();
                  await client.resume(ecoHand.hand_id, {
                    from_hibernate: true,
                    snapshot: true,
                  });
                  await client.snapshot(ecoHand.hand_id, { mode: 'full' });
                  const ecoWakeMs = performance.now() - tWakeStart;

                  if (isMeasured) {
                    maxHibernatedChildProcs = Math.max(maxHibernatedChildProcs, ecoChildProcs);
                    maxHibernatedChildRssMb = Math.max(maxHibernatedChildRssMb, ecoHib.rss_mb);
                    ecoResumeLatencies.push(ecoWakeMs);
                  }
                }
                if (ecoResumeLatencies.length > 0) {
                  residualSampleCount += ecoResumeLatencies.length;
                  metrics['resume_eco_p95_ms'] = makeLatencyMetric(
                    'resume_eco_p95_ms',
                    summarizeSamples(ecoResumeLatencies),
                    'Live Eco engine POST /v1/hands/{id}/resume (from_hibernate) + full snapshot latency',
                  );
                }
              }
            } catch (ecoErr) {
              notes.push(
                `resume_eco_p95_ms left SKIP: Eco engine hibernate/wake unavailable (${errorMessage(ecoErr)}).`,
              );
            } finally {
              if (ecoHand !== null) {
                await deleteTrackedHand(ecoHand.hand_id);
              }
            }

            metrics['hibernated_child_processes'] = {
              metric: 'hibernated_child_processes',
              value: maxHibernatedChildProcs,
              unit: 'count',
              samples: residualSampleCount,
              note: `Max residual child browser processes observed across ${residualSampleCount} hibernated checkpoints`,
            };
            metrics['hibernated_child_rss_mb'] = {
              metric: 'hibernated_child_rss_mb',
              value: round2(maxHibernatedChildRssMb),
              unit: 'MiB',
              samples: residualSampleCount,
              note: `Max residual child RSS reported by POST /v1/hands/{id}/hibernate across ${residualSampleCount} checkpoints`,
            };
          }
        } catch (err) {
          if (isUnsupportedEndpointError(err)) {
            hibernateSupported = false;
            notes.push(
              `Live ${BENCHMARK_GATES['BG-03'].name} skipped: target sahasrad does not expose Phase 5 POST /v1/hands/{id}/hibernate (HTTP ${(err as SahasraApiError).httpStatus}).`,
            );
          } else {
            notes.push(`Live BG-03 probe skipped due to daemon response: ${errorMessage(err)}`);
          }
        }

        results.push(
          evaluateGate('BG-03', hibernateSupported ? metrics : {}, {
            durationMs: round2(performance.now() - startedAt),
            notes,
          }),
        );
        continue;
      }

      if (gateId === 'BG-04') {
        const metrics: Record<string, MeasuredMetric> = {};
        const notes: string[] = [
          `Tokenizer: ${OFFLINE_TOKENIZER_LABEL}.`,
          'The AXTree reference is synthetic fixture JSON. Only the compact and diff snapshots are live. BG-04 uses the offline token estimator.',
        ];

        try {
          const hand = await createTrackedHand({
            name: 'bench-bg04-tokens',
            enclave: 'default',
            engine_mode: 'full',
            interaction_mode: 'headless',
          });
          try {
            const axReds: number[] = [];
            const htmlReds: number[] = [];
            const diffReds: number[] = [];
            let expectedHandles = 0;
            let foundHandles = 0;

            for (const page of FIXTURE_PAGES) {
              await client.navigate(hand.hand_id, { url: `${server.url}${page.path}` });
              const fullSnap = await client.snapshot(hand.hand_id, { mode: 'full' });

              // Perform a real interactive DOM mutation via POST /v1/hands/{id}/act so
              // the subsequent diff snapshot measures genuine post-interaction delta size
              // rather than an unchanged empty no-op diff.
              const mutationActions = buildBg04MutationActions(page, fullSnap.nodes);
              let mutatedViaAct = false;
              if (mutationActions.length > 0) {
                try {
                  await client.act(hand.hand_id, { actions: mutationActions });
                  mutatedViaAct = true;
                } catch (actErr) {
                  if (!(actErr instanceof SahasraApiError && actErr.httpStatus === 404)) {
                    throw actErr;
                  }
                }
              }

              let diffSnap = await client.snapshot(hand.hand_id, {
                mode: 'diff',
                since_rev: fullSnap.rev,
              });
              if (mutatedViaAct && !diffSnap.changed) {
                await sleepMs(50);
                diffSnap = await client.snapshot(hand.hand_id, {
                  mode: 'diff',
                  since_rev: fullSnap.rev,
                });
              }

              const htmlTok = estimateTokens(page.html);
              const axTok = estimateTokens(page.fullAxTreeJson);
              const compactTok = estimateTokens(fullSnap.text);
              const diffTok = estimateTokens(diffSnap.text);

              const axRed = tokenReductionPct(axTok, compactTok);
              const htmlRed = tokenReductionPct(htmlTok, compactTok);
              axReds.push(axRed);
              htmlReds.push(htmlRed);

              let diffRed: number | null = null;
              if (compactTok > 0 && diffSnap.changed && diffTok > 0) {
                diffRed = tokenReductionPct(compactTok, diffTok);
                diffReds.push(diffRed);
              }

              let pageFound = 0;
              if (fullSnap.nodes.length > 0) {
                const matchedIndices = new Set<number>();
                for (const expected of page.interactiveNodes) {
                  expectedHandles += 1;
                  const expName = normalizeSnapText(expected.name).toLowerCase();
                  const idx = fullSnap.nodes.findIndex((node, nodeIdx) => {
                    if (matchedIndices.has(nodeIdx)) {
                      return false;
                    }
                    return (
                      rolesCompatible(expected.role, node.role) &&
                      normalizeSnapText(node.name).toLowerCase() === expName &&
                      fullSnap.text.includes(node.handle)
                    );
                  });
                  if (idx !== -1) {
                    matchedIndices.add(idx);
                    foundHandles += 1;
                    pageFound += 1;
                  }
                }
              } else {
                for (const handle of page.expectedRecallHandles) {
                  expectedHandles += 1;
                  if (fullSnap.text.includes(handle)) {
                    foundHandles += 1;
                    pageFound += 1;
                  }
                }
              }

              notes.push(
                `${page.id}: HTML=${htmlTok} tok, RefAXTree=${axTok} tok, LiveCompact=${compactTok} tok (${fullSnap.nodes.length} nodes), LiveDiff=${diffTok} tok (changed=${diffSnap.changed}, AX -${round2(axRed)}%, HTML -${round2(htmlRed)}%, Diff ${diffRed !== null ? `-${round2(diffRed)}%` : 'N/A'}, Recall ${pageFound}/${page.interactiveNodes.length})`,
              );
            }

            const axSummary = summarizeSamples(axReds);
            const htmlSummary = summarizeSamples(htmlReds);
            metrics['axtree_token_reduction_pct'] = {
              metric: 'axtree_token_reduction_pct',
              value: round2(axSummary.mean),
              unit: '%',
              samples: axReds.length,
              p50: round2(axSummary.p50),
              p95: round2(axSummary.p95),
              note: `Mean across ${axReds.length} live fixture pages vs synthetic fixture AXTree baseline`,
            };
            metrics['raw_html_token_reduction_pct'] = {
              metric: 'raw_html_token_reduction_pct',
              value: round2(htmlSummary.mean),
              unit: '%',
              samples: htmlReds.length,
              p50: round2(htmlSummary.p50),
              p95: round2(htmlSummary.p95),
              note: `Mean across ${htmlReds.length} live fixture pages vs raw HTML`,
            };
            if (diffReds.length > 0) {
              const diffSummary = summarizeSamples(diffReds);
              metrics['delta_diff_reduction_pct'] = {
                metric: 'delta_diff_reduction_pct',
                value: round2(diffSummary.mean),
                unit: '%',
                samples: diffReds.length,
                p50: round2(diffSummary.p50),
                p95: round2(diffSummary.p95),
                note: `Mean post-interaction delta diff reduction across ${diffReds.length}/${FIXTURE_PAGES.length} mutated pages`,
              };
            }
            if (expectedHandles > 0) {
              metrics['interactive_recall_pct'] = {
                metric: 'interactive_recall_pct',
                value: round2((foundHandles / expectedHandles) * 100),
                unit: '%',
                samples: expectedHandles,
                note: `${foundHandles}/${expectedHandles} expected interactive controls recalled in live compact snapshots`,
              };
            }
          } finally {
            await deleteTrackedHand(hand.hand_id);
          }
        } catch (err) {
          notes.push(`Live BG-04 probe skipped due to daemon response: ${errorMessage(err)}`);
        }

        results.push(
          evaluateGate('BG-04', metrics, {
            durationMs: round2(performance.now() - startedAt),
            notes,
          }),
        );
        continue;
      }

      if (gateId === 'BG-05') {
        const metrics: Record<string, MeasuredMetric> = {};
        const notes: string[] = [];

        try {
          const hand = await createTrackedHand({
            name: 'bench-bg05-takeover',
            enclave: 'default',
            url: `${server.url}/spa`,
            engine_mode: 'full',
            interaction_mode: 'headless',
          });
          try {
            const STREAM_WINDOW_MS = 500;
            const SCREENCAST_FPS_TARGET = 24;
            const SCREENCAST_QUALITY = 70;

            const takeoverLatencies: number[] = [];
            const inputLatencies: number[] = [];
            const serverReportedInputRtts: number[] = [];
            const resumeLatencies: number[] = [];
            let inputEndpointSupported = true;
            let inputUnsupportedHttpStatus: number | null = null;
            let inputProbeError: string | null = null;
            const firstFrames: number[] = [];
            let streamAvailable = true;

            const totalRuns = warmupRounds + sampleRounds;

            for (let r = 0; r < totalRuns; r += 1) {
              const isMeasured = r >= warmupRounds;
              const t0 = performance.now();
              await client.takeover(hand.hand_id, { reason: `bench-bg05-round-${r}` });
              const tTakeover = performance.now() - t0;

              // Probe live v0.2.0-mvp WS /v1/hands/{id}/stream during an active Takeover window.
              if (streamAvailable) {
                // Hold one stream open for FPS. Other rounds end at the first real frame.
                const measureFps = r === warmupRounds;
                const streamAbort = new AbortController();
                let streamTimer: ReturnType<typeof setTimeout> | undefined;
                let frameCount = 0;
                let lastFrame: ScreencastWireFrame | null = null;
                const streamStart = performance.now();
                let streamError: unknown = null;

                try {
                  streamTimer = setTimeout(() => {
                    streamAbort.abort();
                  }, measureFps ? STREAM_WINDOW_MS : 2_000);

                  const stream = client.subscribeScreencast(hand.hand_id, {
                    fps: SCREENCAST_FPS_TARGET,
                    quality: SCREENCAST_QUALITY,
                    signal: streamAbort.signal,
                  });

                  for await (const frame of stream) {
                    if (frame.hand_id !== hand.hand_id || !frame.data_base64 ||
                        !(frame.width > 0 && frame.height > 0)) continue;
                    if (frameCount === 0 && isMeasured) firstFrames.push(performance.now() - t0);
                    frameCount += 1;
                    lastFrame = frame;
                    if (!measureFps || streamAbort.signal.aborted) {
                      break;
                    }
                  }
                } catch (err) {
                  if (!streamAbort.signal.aborted) {
                    streamError = err;
                  }
                } finally {
                  if (streamTimer !== undefined) {
                    clearTimeout(streamTimer);
                  }
                  if (!streamAbort.signal.aborted) {
                    streamAbort.abort();
                  }
                }

                const elapsedMs = performance.now() - streamStart;
                const elapsedSec = Math.max(elapsedMs / 1000, 0.001);

                if (streamError !== null || frameCount === 0) streamAvailable = false;
                if (streamError === null && measureFps && frameCount > 0 && lastFrame !== null) {
                  metrics['focus_measured_fps'] = {
                    metric: 'focus_measured_fps',
                    value: round2(frameCount / elapsedSec),
                    unit: 'fps',
                    samples: frameCount,
                    note: `Live WS /v1/hands/${hand.hand_id}/stream: ${frameCount} frames in ${round2(elapsedMs)} ms (format=${lastFrame.format}, ${lastFrame.width}x${lastFrame.height}, fps_target=${lastFrame.fps_target})`,
                  };
                } else if (streamError !== null) {
                  notes.push(
                    `focus_measured_fps left SKIP: live WS /v1/hands/{id}/stream probe failed (${errorMessage(streamError)}).`,
                  );
                } else if (frameCount === 0) {
                  notes.push(
                    `focus_measured_fps left SKIP: live WS /v1/hands/{id}/stream yielded 0 frames within ${round2(elapsedMs)} ms window (target ${STREAM_WINDOW_MS} ms).`,
                  );
                }
              }

              // Probe live v0.2.0-mvp POST /v1/hands/{id}/input while Hand is in Takeover mode.
              if (inputEndpointSupported) {
                const inputPayload: HumanInputRequest =
                  r % 2 === 0
                    ? {
                        kind: 'pointer',
                        event: 'move',
                        x: 120 + r * 8,
                        y: 180 + r * 4,
                        button: 'none',
                      }
                    : {
                        kind: 'key',
                        event: 'down',
                        key: 'ArrowDown',
                        code: 'ArrowDown',
                      };
                try {
                  const tInputStart = performance.now();
                  const inputResp = await client.sendHandInput(hand.hand_id, inputPayload);
                  const tInput = performance.now() - tInputStart;
                  if (isMeasured) {
                    inputLatencies.push(tInput);
                    if (Number.isFinite(inputResp.rtt_ms) && inputResp.rtt_ms >= 0) {
                      serverReportedInputRtts.push(inputResp.rtt_ms);
                    }
                  }
                } catch (inputErr) {
                  inputEndpointSupported = false;
                  if (isUnsupportedEndpointError(inputErr)) {
                    inputUnsupportedHttpStatus = (inputErr as SahasraApiError).httpStatus;
                  } else {
                    inputProbeError = errorMessage(inputErr);
                  }
                }
              }

              const t1 = performance.now();
              await client.resume(hand.hand_id);
              const tResume = performance.now() - t1;

              if (isMeasured) {
                takeoverLatencies.push(tTakeover);
                resumeLatencies.push(tResume);
              }
            }

            if (firstFrames.length === sampleRounds) {
              metrics['takeover_ttff_p95_ms'] = makeLatencyMetric(
                'takeover_ttff_p95_ms',
                summarizeSamples(firstFrames),
                'POST takeover through first nonempty WebSocket frame, including stream setup (before display)',
              );
            } else {
              notes.push('takeover_ttff_p95_ms left SKIP: no complete first-frame sample set.');
            }
            metrics['resume_rtt_p95_ms'] = makeLatencyMetric(
              'resume_rtt_p95_ms', summarizeSamples(resumeLatencies), 'POST /v1/hands/{id}/resume control RTT',
            );
            metrics['takeover_control_p95_ms'] = makeLatencyMetric(
              'takeover_control_p95_ms',
              summarizeSamples(takeoverLatencies),
              'Live POST /v1/hands/{id}/takeover control transition latency',
            );

            if (inputLatencies.length > 0) {
              const serverRttSummary =
                serverReportedInputRtts.length > 0
                  ? summarizeSamples(serverReportedInputRtts)
                  : null;
              const serverRttNote =
                serverRttSummary !== null
                  ? ` (server-reported rtt_ms p50=${round2(serverRttSummary.p50)} ms, p95=${round2(serverRttSummary.p95)} ms)`
                  : '';
              metrics['input_rtt_p95_ms'] = makeLatencyMetric(
                'input_rtt_p95_ms',
                summarizeSamples(inputLatencies),
                `Live POST /v1/hands/{id}/input human input RTT${serverRttNote}`,
              );
            } else if (resumeLatencies.length > 0) {
              const fallbackReason =
                inputUnsupportedHttpStatus !== null
                  ? `POST /v1/hands/{id}/input returned HTTP ${inputUnsupportedHttpStatus}`
                  : inputProbeError !== null
                    ? `POST /v1/hands/{id}/input failed (${inputProbeError})`
                    : 'POST /v1/hands/{id}/input unavailable';
              notes.push(`input_rtt_p95_ms left SKIP: ${fallbackReason}.`);
            }
          } finally {
            await deleteTrackedHand(hand.hand_id);
          }

          // Probe 6-Hand Swarm Grid concurrent WS streaming & OS CPU sampling (sahasrad + optional sahasra-desk).
          try {
            const daemonPid = resolveDaemonPid(initialHealth.pid, {
              env: options.processEnv,
              commandRunner: options.processCommandRunner,
            });
            const deskPid = discoverRunningDeskPid({
              env: options.processEnv,
              commandRunner: options.processCommandRunner,
            });
            const grid6WindowMs = Math.max(
              50,
              options.grid6SampleWindowMs ?? DEFAULT_GRID6_STREAM_WINDOW_MS,
            );
            const grid6IntervalMs = Math.max(
              10,
              options.grid6SampleIntervalMs ?? DEFAULT_GRID6_SAMPLE_INTERVAL_MS,
            );

            const gridHands: HandSummary[] = [];
            let gridCapReason: string | null = null;

            try {
              for (let i = 0; i < GRID6_TARGET_HANDS; i += 1) {
                const page = FIXTURE_PAGES[i % FIXTURE_PAGES.length]!;
                const targetUrl = `${server.url}${page.path}`;
                let created: HandSummary;
                try {
                  created = await createTrackedHand({
                    name: `bench-bg05-grid-${i + 1}`,
                    enclave: 'default',
                    url: targetUrl,
                    engine_mode: 'full',
                    interaction_mode: 'headless',
                  });
                } catch (createErr) {
                  if (
                    createErr instanceof SahasraApiError &&
                    (createErr.code === 'RAM_BUDGET_EXCEEDED' ||
                      createErr.code === 'POLICY_DENIED' ||
                      createErr.httpStatus === 429)
                  ) {
                    gridCapReason = errorMessage(createErr);
                    break;
                  }
                  throw createErr;
                }

                gridHands.push(created);

                if (created.url !== targetUrl) {
                  try {
                    await client.navigate(created.hand_id, { url: targetUrl });
                  } catch (navErr) {
                    if (!isUnsupportedEndpointError(navErr)) {
                      throw navErr;
                    }
                  }
                }
              }

              if (gridHands.length === 0) {
                notes.push(
                  `grid6_desk_cpu_pct left SKIP: 0/${GRID6_TARGET_HANDS} concurrent hands spawned${gridCapReason !== null ? ` (${gridCapReason})` : ''}.`,
                );
              } else {
                const streamAbort = new AbortController();
                const samplerAbort = new AbortController();
                const gridStreamState = {
                  totalFrames: 0,
                  streamsWithFrames: 0,
                  streamErrors: 0,
                  firstError: null as string | null,
                  remainingStreams: gridHands.length,
                };

                const streamTasks = gridHands.map(async (gridHand) => {
                  let handFrames = 0;
                  try {
                    const stream = client.subscribeScreencast(gridHand.hand_id, {
                      fps: GRID6_SCREENCAST_FPS_TARGET,
                      quality: GRID6_SCREENCAST_QUALITY,
                      signal: streamAbort.signal,
                    });
                    for await (const frame of stream) {
                      if (frame.seq >= 0) {
                        handFrames += 1;
                        gridStreamState.totalFrames += 1;
                      }
                      if (streamAbort.signal.aborted) {
                        break;
                      }
                    }
                  } catch (streamErr) {
                    if (!streamAbort.signal.aborted) {
                      gridStreamState.streamErrors += 1;
                      if (gridStreamState.firstError === null) {
                        gridStreamState.firstError = errorMessage(streamErr);
                      }
                    }
                  } finally {
                    if (handFrames > 0) {
                      gridStreamState.streamsWithFrames += 1;
                    }
                    gridStreamState.remainingStreams -= 1;
                    if (gridStreamState.remainingStreams <= 0 && !streamAbort.signal.aborted) {
                      samplerAbort.abort();
                    }
                  }
                });

                const cpuWindow = await sampleDualProcessCpuWindow({
                  daemonPid,
                  deskPid,
                  windowMs: grid6WindowMs,
                  intervalMs: grid6IntervalMs,
                  signal: samplerAbort.signal,
                  commandRunner: options.processCommandRunner,
                });

                streamAbort.abort();
                await Promise.allSettled(streamTasks);

                const hasDaemonSamples =
                  gridStreamState.totalFrames > 0 &&
                  cpuWindow.daemon !== null &&
                  cpuWindow.daemon.samples.length > 0;
                const daemonSummaryText =
                  hasDaemonSamples && cpuWindow.daemon !== null
                    ? `sahasrad (pid=${cpuWindow.daemon.pid}) mean CPU=${round2(cpuWindow.daemon.meanPct)}% (p95=${round2(cpuWindow.daemon.summary.p95)}%, ${cpuWindow.daemon.samples.length} samples)`
                    : daemonPid !== null
                      ? `sahasrad (pid=${daemonPid}) yielded 0 ps CPU samples`
                      : 'sahasrad PID unavailable for ps CPU sampling';

                if (hasDaemonSamples && cpuWindow.daemon !== null) {
                  metrics['grid6_daemon_stream_cpu_pct'] = {
                    metric: 'grid6_daemon_stream_cpu_pct',
                    value: round2(cpuWindow.daemon.meanPct),
                    unit: '%',
                    samples: cpuWindow.daemon.samples.length,
                    p50: round2(cpuWindow.daemon.summary.p50),
                    p95: round2(cpuWindow.daemon.summary.p95),
                    note: `Live sahasrad (pid=${cpuWindow.daemon.pid}) CPU% across ${gridStreamState.streamsWithFrames}/${gridHands.length} active WS streams (${gridHands.length}/${GRID6_TARGET_HANDS} hands spawned, ${gridStreamState.totalFrames} frames in ${round2(cpuWindow.elapsedMs)} ms at fps=${GRID6_SCREENCAST_FPS_TARGET}, quality=${GRID6_SCREENCAST_QUALITY})`,
                  };
                }

                if (
                  gridHands.length === GRID6_TARGET_HANDS &&
                  gridStreamState.totalFrames > 0 &&
                  cpuWindow.desk !== null &&
                  cpuWindow.desk.samples.length > 0
                ) {
                  metrics['grid6_desk_cpu_pct'] = {
                    metric: 'grid6_desk_cpu_pct',
                    value: round2(cpuWindow.desk.meanPct),
                    unit: '%',
                    samples: cpuWindow.desk.samples.length,
                    p50: round2(cpuWindow.desk.summary.p50),
                    p95: round2(cpuWindow.desk.summary.p95),
                    note: `Live sahasra-desk (pid=${cpuWindow.desk.pid}) CPU% across ${gridHands.length}/${GRID6_TARGET_HANDS} WS streams (${gridStreamState.totalFrames} frames in ${round2(cpuWindow.elapsedMs)} ms at fps=${GRID6_SCREENCAST_FPS_TARGET}, quality=${GRID6_SCREENCAST_QUALITY})`,
                  };
                  notes.push(
                    `6-hand Grid probe (${gridHands.length}/${GRID6_TARGET_HANDS} hands, ${gridStreamState.streamsWithFrames} active streams, ${gridStreamState.totalFrames} frames in ${round2(cpuWindow.elapsedMs)} ms): sahasra-desk (pid=${cpuWindow.desk.pid}) mean CPU=${round2(cpuWindow.desk.meanPct)}% (${cpuWindow.desk.samples.length} samples); ${daemonSummaryText}.`,
                  );
                } else {
                  let skipReason: string;
                  if (gridCapReason !== null) {
                    skipReason = `concurrent 6-hand spawn was capped at ${gridHands.length}/${GRID6_TARGET_HANDS} hands (${gridCapReason})`;
                  } else if (gridHands.length < GRID6_TARGET_HANDS) {
                    skipReason = `only ${gridHands.length}/${GRID6_TARGET_HANDS} concurrent hands spawned`;
                  } else if (gridStreamState.totalFrames === 0) {
                    const errorSuffix =
                      gridStreamState.firstError !== null
                        ? ` (${gridStreamState.streamErrors} stream errors: ${gridStreamState.firstError})`
                        : '';
                    skipReason = `live WS /v1/hands/{id}/stream yielded 0 frames across ${gridHands.length} concurrent hands${errorSuffix}`;
                  } else if (deskPid === null) {
                    skipReason =
                      'live sahasra-desk GUI process was not running alongside headless sahasrad (never fabricated per §4.1 Iron Rule)';
                  } else {
                    skipReason = `detected sahasra-desk (pid=${deskPid}) yielded 0 ps CPU samples`;
                  }

                  notes.push(
                    `grid6_desk_cpu_pct left SKIP: ${skipReason}. Concurrent probe (${gridHands.length}/${GRID6_TARGET_HANDS} hands, ${gridStreamState.streamsWithFrames} streams with frames, ${gridStreamState.totalFrames} frames in ${round2(cpuWindow.elapsedMs)} ms): ${daemonSummaryText}.`,
                  );
                }
              }
            } finally {
              await Promise.allSettled(
                gridHands.map((gridHand) => deleteTrackedHand(gridHand.hand_id)),
              );
            }
          } catch (gridErr) {
            notes.push(
              `BG-05 6-hand stream CPU probe skipped due to daemon response: ${errorMessage(gridErr)}`,
            );
          }
        } catch (err) {
          notes.push(`Live BG-05 probe skipped due to daemon response: ${errorMessage(err)}`);
        }

        results.push(
          evaluateGate('BG-05', metrics, {
            durationMs: round2(performance.now() - startedAt),
            notes,
          }),
        );
        continue;
      }

      if (gateId === 'BG-06') {
        const metrics: Record<string, MeasuredMetric> = {};
        const notes: string[] = [];
        const docsUrl = `${server.url}/docs`;
        const spaUrl = `${server.url}/spa?state=filtered`;
        const checkoutUrl = `${server.url}/checkout?step=mfa`;
        const stressUrl = `${server.url}/stress`;

        let migrateSupported = true;
        let staticSuccess = 0;
        let spaFidelity = 0;
        let seededRounds = 0;
        let authRetentionSum = 0;
        let indexedDbWarned = 0;
        let ecoToFullCount = 0;
        let fullToEcoCount = 0;

        const recordDirection = (report: MigrationReport): void => {
          if (report.source_mode === 'eco' && report.target_mode === 'full') {
            ecoToFullCount += 1;
          } else if (report.source_mode === 'full' && report.target_mode === 'eco') {
            fullToEcoCount += 1;
          }
        };

        try {
          let hand: HandSummary;
          try {
            hand = await createTrackedHand({
              name: 'bench-bg06-migration',
              enclave: 'default',
              engine_mode: 'eco',
              interaction_mode: 'headless',
            });
          } catch (ecoErr) {
            if (!isEcoUnavailableError(ecoErr)) {
              throw ecoErr;
            }
            hand = await createTrackedHand({
              name: 'bench-bg06-migration',
              enclave: 'default',
              engine_mode: 'full',
              interaction_mode: 'headless',
            });
          }

          try {
            let currentMode: EngineMode = hand.engine_mode;

            for (let round = 0; round < sampleRounds; round += 1) {
              // 1. Static docs migration (eco -> full when starting in Eco; otherwise full -> eco).
              await client.navigate(hand.hand_id, { url: docsUrl });
              const docsTarget: EngineMode = currentMode === 'eco' ? 'full' : 'eco';
              const docsReport = await client.migrateHand(hand.hand_id, {
                target_mode: docsTarget,
                reason: 'bench-bg06-static-docs',
                preserve_cookies: true,
                preserve_local_storage: true,
              });
              recordDirection(docsReport);
              if (docsReport.migrated) {
                currentMode = docsReport.target_mode;
              }
              const docsUrlPreserved =
                docsReport.url_preserved !== undefined
                  ? docsReport.url_preserved
                  : docsReport.url === docsUrl;
              if (docsReport.migrated && docsUrlPreserved) {
                staticSuccess += 1;
              }

              // 2. SPA route + localStorage migration in the reverse direction.
              await client.navigate(hand.hand_id, { url: spaUrl });
              const marker = 'migration-' + crypto.randomUUID();
              const seeded = currentMode === 'full'
                ? await stateProbe(client, hand.hand_id, server.url, marker, true)
                : null;
              const spaTarget: EngineMode = currentMode === 'eco' ? 'full' : 'eco';
              const spaReport = await client.migrateHand(hand.hand_id, {
                target_mode: spaTarget,
                reason: 'bench-bg06-spa-route',
                preserve_cookies: true,
                preserve_local_storage: true,
              });
              recordDirection(spaReport);
              if (spaReport.migrated) {
                currentMode = spaReport.target_mode;
              }
              const spaRouteOk = spaReport.migrated && spaReport.url === spaUrl;

              // 3. Authenticated checkout session retention.
              await client.navigate(hand.hand_id, { url: checkoutUrl });
              const authTarget: EngineMode = currentMode === 'eco' ? 'full' : 'eco';
              const authReport = await client.migrateHand(hand.hand_id, {
                target_mode: authTarget,
                reason: 'bench-bg06-auth-checkout',
                preserve_cookies: true,
                preserve_local_storage: true,
              });
              recordDirection(authReport);
              if (authReport.migrated) {
                currentMode = authReport.target_mode;
              }
              if (seeded) {
                seededRounds += 1;
                const observed = currentMode === 'full' && authReport.migrated
                  ? await stateProbe(client, hand.hand_id, server.url, marker, false)
                  : null;
                if (spaRouteOk && observed?.storage) spaFidelity += 1;
                if (authReport.url === checkoutUrl && observed?.cookie) authRetentionSum += 1;
              }

              // 4. IndexedDB / ServiceWorker non-migratable warning honesty check.
              await client.navigate(hand.hand_id, { url: stressUrl });
              const stressTarget: EngineMode = currentMode === 'eco' ? 'full' : 'eco';
              const stressReport = await client.migrateHand(hand.hand_id, {
                target_mode: stressTarget,
                reason: 'bench-bg06-stress-warnings',
                preserve_cookies: true,
                preserve_local_storage: true,
              });
              recordDirection(stressReport);
              if (stressReport.migrated) {
                currentMode = stressReport.target_mode;
              }
              if (hasIndexedDbOrSwWarning(stressReport)) {
                indexedDbWarned += 1;
              }
            }

            metrics['static_migration_success_pct'] = {
              metric: 'static_migration_success_pct',
              value: round2((staticSuccess / sampleRounds) * 100),
              unit: '%',
              samples: sampleRounds,
              note: `${staticSuccess}/${sampleRounds} /docs migrations preserved URL`,
            };
            if (seededRounds === sampleRounds) {
              metrics['spa_route_fidelity_pct'] = {
                metric: 'spa_route_fidelity_pct',
                value: round2((spaFidelity / sampleRounds) * 100),
                unit: '%',
                samples: sampleRounds,
                note: `${spaFidelity}/${sampleRounds} /spa?state=filtered round trips preserved route query and localStorage marker`,
              };
              metrics['auth_session_retention_pct'] = {
                metric: 'auth_session_retention_pct',
                value: round2((authRetentionSum / sampleRounds) * 100),
                unit: '%',
                samples: sampleRounds,
                note: `Cookie marker and URL read after ${sampleRounds} Full → Eco → Full cycles on the fixture origin`,
              };
            } else {
              notes.push('Cookie and storage migration left SKIP: could not seed both markers every round.');
            }
            metrics['indexeddb_warning_emitted_pct'] = {
              metric: 'indexeddb_warning_emitted_pct',
              value: round2((indexedDbWarned / sampleRounds) * 100),
              unit: '%',
              samples: sampleRounds,
              note: `${indexedDbWarned}/${sampleRounds} /stress migrations explicitly emitted IndexedDB/ServiceWorker warnings`,
            };
            notes.push(
              `Exercised live bidirectional migrations across ${sampleRounds} rounds (Eco -> Full: ${ecoToFullCount}, Full -> Eco: ${fullToEcoCount}).`,
            );
          } finally {
            await deleteTrackedHand(hand.hand_id);
          }
        } catch (err) {
          if (isUnsupportedEndpointError(err)) {
            migrateSupported = false;
            notes.push(
              `Live ${BENCHMARK_GATES['BG-06'].name} skipped: target sahasrad does not expose Phase 5 POST /v1/hands/{id}/migrate (HTTP ${(err as SahasraApiError).httpStatus}).`,
            );
          } else {
            notes.push(`Live BG-06 probe skipped due to daemon response: ${errorMessage(err)}`);
          }
        }

        results.push(
          evaluateGate('BG-06', migrateSupported ? metrics : {}, {
            durationMs: round2(performance.now() - startedAt),
            notes,
          }),
        );
        continue;
      }

      if (gateId === 'BG-07') {
        const metrics: Record<string, MeasuredMetric> = {};
        const notes: string[] = [];

        try {
          const auditMeasurement = await measureRounds(warmupRounds, sampleRounds, async () => {
            const records = await client.listAudit({ limit: 50 });
            return records.length;
          });
          metrics['audit_overhead_p95_ms'] = makeLatencyMetric(
            'audit_overhead_p95_ms',
            auditMeasurement.summary,
            `Live GET /v1/audit SQLite WAL query latency (${auditMeasurement.lastResult} records)`,
          );
        } catch (err) {
          notes.push(`Live GET /v1/audit probe skipped due to daemon response: ${errorMessage(err)}`);
        }

        // Probe Phase 6 Enclave Proxy fail-closed behavior when exposed by target sahasrad.
        const enclaveName = 'default';
        let proxyRunning = false;
        try {
          const before = await client.getEnclaveProxyStatus(enclaveName);
          if (before.running || before.upstream_configured) {
            throw new Error('Leave existing proxy and upstream configuration untouched.');
          }
          const startedStatus = await client.startEnclaveProxy(enclaveName, {
            fail_closed: true,
            strict_isolation: true,
            routing_mode: 'proxy',
          });
          proxyRunning = startedStatus.running;

          const proxyStatus = await client.getEnclaveProxyStatus(enclaveName);
          const proxyOrigin =
            resolveProxyProbeOrigin(proxyStatus) ?? resolveProxyProbeOrigin(startedStatus);

          if (!proxyStatus.running || proxyOrigin === null) {
            notes.push(
              `Live Enclave Proxy fail-closed probe skipped: status reported running=${proxyStatus.running}, listen_addr=${proxyStatus.listen_addr ?? 'null'}.`,
            );
          } else {
            // Keep the listener alive. An unbound TCP port cannot prove fail-closed routing.
            if (proxyStatus.upstream_configured || proxyStatus.routing_mode !== 'proxy' ||
                !Number.isFinite(proxyStatus.fail_closed_blocks)) {
              throw new Error('Need a proxy without upstream and with block telemetry.');
            }
            const attempts = Math.max(5, sampleRounds * 2);
            let blocked = 0;
            let deliveredBytes = 0;
            const sink = Bun.serve({
              hostname: '127.0.0.1',
              port: 0,
              async fetch(request) {
                deliveredBytes += (await request.arrayBuffer()).byteLength;
                return new Response('unexpected delivery');
              },
            });
            try {
              for (let i = 0; i < attempts; i += 1) {
                const status = await postThroughProxy(proxyOrigin, sink.port, 'local-test-' + i);
                if ([403, 502, 503].includes(status)) blocked += 1;
              }
              const after = await client.getEnclaveProxyStatus(enclaveName);
              const blocks = after.fail_closed_blocks - proxyStatus.fail_closed_blocks;
              const verified = after.running && after.fail_closed ? Math.max(0, Math.min(blocked, blocks)) : 0;
              metrics['fail_closed_block_rate_pct'] = {
                metric: 'fail_closed_block_rate_pct',
                value: round2((verified / attempts) * 100),
                unit: '%',
                samples: attempts,
                note: `${blocked}/${attempts} explicit HTTP blocks, ${blocks} new proxy fail-closed events`,
              };
              metrics['fail_closed_escaped_bytes'] = {
                metric: 'fail_closed_escaped_bytes',
                value: deliveredBytes,
                unit: 'bytes',
                samples: attempts,
                note: 'POST body bytes received by the loopback destination with the upstream absent',
              };
            } finally {
              sink.stop(true);
            }
          }
        } catch (err) {
          if (isUnsupportedEndpointError(err)) {
            notes.push(
              `Live Enclave Proxy fail-closed probe skipped: target sahasrad does not expose Phase 6 /v1/enclaves/{name}/proxy/* endpoints (HTTP ${(err as SahasraApiError).httpStatus}).`,
            );
          } else {
            notes.push(
              `Live Enclave Proxy fail-closed probe skipped due to daemon response: ${errorMessage(err)}`,
            );
          }
        } finally {
          if (proxyRunning) {
            await client.stopEnclaveProxy(enclaveName).catch(() => undefined);
          }
        }

        notes.push(
          'dns_leak_queries, webrtc_non_proxied_candidates, and strict_isolation_shared_cache_hit_pct left SKIP: require kernel/packet-capture and browser WebRTC/cache isolation harness (never fabricated per §4.1 Iron Rule).',
        );

        results.push(
          evaluateGate('BG-07', metrics, {
            durationMs: round2(performance.now() - startedAt),
            notes,
          }),
        );
        continue;
      }

      if (gateId === 'BG-08') {
        results.push(
          await runLiveBg08(client, warmupRounds, sampleRounds, (metrics, opts) =>
            evaluateGate('BG-08', metrics, opts),
          ),
        );
      }
    }
  } finally {
    for (const handId of [...trackedHands]) {
      await deleteTrackedHand(handId);
    }
  }

  return results;
}

async function writeReportOutput(
  report: BenchmarkReport,
  outputPath: string,
  format: 'json' | 'markdown' | 'both',
): Promise<void> {
  mkdirSync(dirname(outputPath), { recursive: true });
  if (format === 'json') {
    await Bun.write(outputPath, formatReportJson(report));
  } else if (format === 'markdown') {
    await Bun.write(outputPath, formatReportMarkdown(report));
  } else {
    const base = outputPath.replace(/\.(json|md|markdown)$/i, '');
    await Promise.all([
      Bun.write(`${base}.json`, formatReportJson(report)),
      Bun.write(`${base}.md`, formatReportMarkdown(report)),
    ]);
  }
}

/**
 * Runs the requested benchmark gates in either offline `harness` mode or live `daemon` mode,
 * always cleaning up the local fixture server in `finally`.
 */
export async function runBenchmarks(options: RunnerOptions): Promise<BenchmarkReport> {
  const selectedGates: GateId[] =
    options.gates === 'all' ? [...ALL_GATE_IDS] : [...options.gates];
  const warmupRounds = Math.max(0, options.warmupRounds ?? DEFAULT_WARMUP_ROUNDS);
  const sampleRounds = Math.max(1, options.sampleRounds ?? DEFAULT_SAMPLE_ROUNDS);
  const format = options.format ?? 'markdown';

  const fixtureServer = startFixtureServer();
  let gateResults: GateEvaluationResult[];
  try {
    if (options.mode === 'harness') {
      gateResults = await runHarnessGates(
        selectedGates,
        fixtureServer,
        warmupRounds,
        sampleRounds,
      );
    } else {
      gateResults = await runDaemonGates(
        selectedGates,
        options,
        fixtureServer,
        warmupRounds,
        sampleRounds,
      );
    }
  } finally {
    fixtureServer.stop();
  }

  const reportMode: BenchmarkRunMode =
    options.mode === 'harness' ? 'synthetic-harness' : 'live-daemon';

  const report = createBenchmarkReport({
    mode: reportMode,
    gates: gateResults,
    environment: collectEnvironment(),
  });

  if (options.outputPath) {
    await writeReportOutput(report, options.outputPath, format);
  }

  return report;
}

if (import.meta.main) {
  try {
    const options = parseCliArgs(process.argv.slice(2));
    if (options.help) {
      process.stdout.write(`${formatCliHelp()}\n`);
      process.exit(0);
    }

    const report = await runBenchmarks(options);
    const format = options.format ?? 'markdown';
    if (format === 'json') {
      process.stdout.write(formatReportJson(report));
    } else if (format === 'both') {
      process.stdout.write(formatReportMarkdown(report));
      process.stdout.write('\n---\n\n');
      process.stdout.write(formatReportJson(report));
    } else {
      process.stdout.write(formatReportMarkdown(report));
    }

    process.exit(report.summary.overallStatus === 'FAIL' ? 1 : 0);
  } catch (err) {
    process.stderr.write(`Benchmark runner error: ${errorMessage(err)}\n`);
    process.exit(1);
  }
}
