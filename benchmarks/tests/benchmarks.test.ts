import { ecoSelection, runMeasuredRounds, runTimedBlocks } from '../head-to-head/runner.ts';
import { countHandHosts, countTokens, pngBytes, readViewport, sessionPid, verifyInitial, verifyMutation, verifyPage } from '../head-to-head/validation.ts';
import { extractImageBytes, McpStdioClient } from '../head-to-head/mcp_client.ts';
import { afterAll, beforeAll, describe, expect, test } from 'bun:test';
import { existsSync, mkdtempSync, readFileSync, rmSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import {
  FIXTURE_PAGES,
  getFixtureByPath,
  getFixturePage,
  renderCheckoutStepHtml,
  renderSpaStateHtml,
} from '../fixtures/pages.ts';
import { startFixtureServer, type FixtureServerHandle } from '../fixtures/server.ts';
import {
  buildBg08TwoStepPipeline,
  calibrateServerClock,
  runLiveBg08,
  startBg08ShopServer,
} from '../gates/bg08.ts';
import {
  ALL_GATE_IDS,
  BENCHMARK_GATES,
  evaluateGate,
  evaluateMetricThreshold,
  GATE_LIST,
  isGateId,
  type GateEvaluationResult,
  type MetricThreshold,
} from '../gates.ts';
import {
  collectEnvironment,
  createBenchmarkReport,
  formatReportJson,
  formatReportMarkdown,
  IRON_RULE_DISCLAIMERS,
} from '../reporter.ts';
import {
  aggregateProcessCpuSamples,
  discoverDaemonPidFromProcessList,
  discoverRunningDeskPid,
  formatCliHelp,
  parseCliArgs,
  parsePsCpuOutput,
  resolveDaemonPid,
  runBenchmarks,
  sampleDualProcessCpuWindow,
  sampleProcessCpuPct,
  type ProcessCommandRunner,
} from '../runner.ts';
import {
  estimateTokens,
  OFFLINE_TOKENIZER_LABEL,
  percentile,
  summarizeSamples,
  tokenReductionPct,
} from '../stats.ts';
import { SahasraApiError, type CreateScheduleRequest, type ScheduleTaskSummary } from '../../sdk/typescript/src/index.ts';

describe('Benchmark Fixture Server & Pages', () => {
  let server: FixtureServerHandle;

  beforeAll(() => {
    server = startFixtureServer();
  });

  afterAll(() => {
    server.stop();
    // Idempotent second stop should not throw
    server.stop();
  });

  test('fixture registry exports all 4 pages with valid AXTree JSON, compact snapshots, and 100% handle recall', () => {
    expect(FIXTURE_PAGES).toHaveLength(4);
    expect(FIXTURE_PAGES.map((p) => p.id)).toEqual([
      'static-docs',
      'interactive-spa',
      'auth-checkout',
      'high-dom-stress',
    ]);

    for (const page of FIXTURE_PAGES) {
      expect(getFixturePage(page.id)).toBe(page);
      expect(getFixtureByPath(page.path)).toBe(page);
      expect(getFixtureByPath(`${page.path}?foo=bar`)).toBe(page);

      const parsedAx = JSON.parse(page.fullAxTreeJson) as { nodes?: unknown[] };
      expect(Array.isArray(parsedAx.nodes)).toBe(true);
      expect((parsedAx.nodes ?? []).length).toBeGreaterThan(20);
      expect(page.compactSnapshotText.length).toBeGreaterThan(0);
      expect(page.mutatedCompactDiffText.length).toBeGreaterThan(0);
      expect(page.expectedRecallHandles.length).toBeGreaterThan(0);

      for (const handle of page.expectedRecallHandles) {
        expect(page.compactSnapshotText).toContain(handle);
      }
    }

    expect(getFixtureByPath('/unknown')).toBeUndefined();

    // Stress page must contain 400+ decorative wrappers and ~36 controls
    const stressPage = getFixturePage('high-dom-stress');
    expect(stressPage.interactiveNodes).toHaveLength(36);
    const wrapperMatches = stressPage.html.match(/<(div|span)\b/g) ?? [];
    expect(wrapperMatches.length).toBeGreaterThanOrEqual(400);
  });

  test('serves /, /health, /docs, /spa, /spa?state=filtered, /checkout, /checkout?step=mfa, /stress', async () => {
    expect(server.hostname).toBe('127.0.0.1');
    expect(server.port).toBeGreaterThan(0);
    expect(server.url).toBe(`http://127.0.0.1:${server.port}`);

    // GET /
    const indexRes = await fetch(`${server.url}/`);
    expect(indexRes.status).toBe(200);
    expect(indexRes.headers.get('content-type')).toContain('text/html');
    const indexHtml = await indexRes.text();
    expect(indexHtml).toContain('/docs');
    expect(indexHtml).toContain('/spa');
    expect(indexHtml).toContain('/checkout');
    expect(indexHtml).toContain('/stress');

    // GET /health
    const healthRes = await fetch(`${server.url}/health`);
    expect(healthRes.status).toBe(200);
    const healthJson = (await healthRes.json()) as { ok: boolean; fixtures: string[] };
    expect(healthJson.ok).toBe(true);
    expect(healthJson.fixtures).toEqual([
      'static-docs',
      'interactive-spa',
      'auth-checkout',
      'high-dom-stress',
    ]);

    // GET /docs
    const docsRes = await fetch(`${server.url}/docs`);
    expect(docsRes.status).toBe(200);
    expect(docsRes.headers.get('content-type')).toContain('text/html');
    expect(await docsRes.text()).toContain('data-fixture-id="static-docs"');

    // GET /spa & /spa?state=filtered
    const spaRes = await fetch(`${server.url}/spa`);
    expect(spaRes.status).toBe(200);
    expect(await spaRes.text()).toContain('data-spa-state="default"');

    const spaFilteredRes = await fetch(`${server.url}/spa?state=filtered`);
    expect(spaFilteredRes.status).toBe(200);
    const spaFilteredHtml = await spaFilteredRes.text();
    expect(spaFilteredHtml).toContain('data-spa-state="filtered"');
    expect(spaFilteredHtml).toContain('data-filter-active="true"');
    expect(renderSpaStateHtml('filtered')).toContain('Filtered view active');

    // GET /checkout & /checkout?step=mfa & /checkout?step=auth
    const checkoutDefaultRes = await fetch(`${server.url}/checkout`);
    expect(checkoutDefaultRes.status).toBe(200);
    const checkoutDefaultHtml = await checkoutDefaultRes.text();
    expect(checkoutDefaultHtml).toContain('data-checkout-step="confirm"');
    expect(checkoutDefaultHtml).toContain('[supervised-guard]');

    const checkoutMfaRes = await fetch(`${server.url}/checkout?step=mfa`);
    expect(checkoutMfaRes.status).toBe(200);
    const checkoutMfaHtml = await checkoutMfaRes.text();
    expect(checkoutMfaHtml).toContain('data-checkout-step="mfa"');
    expect(checkoutMfaHtml).toContain('One-time MFA code');
    expect(renderCheckoutStepHtml('auth')).toContain('data-checkout-step="auth"');

    // GET /stress
    const stressRes = await fetch(`${server.url}/stress`);
    expect(stressRes.status).toBe(200);
    expect(await stressRes.text()).toContain('data-fixture-id="high-dom-stress"');
  });

  test('serves /api/session (Set-Cookie + cookie echo), /api/echo, and 404 JSON', async () => {
    // POST /api/session issues HttpOnly Set-Cookie
    const postSessionRes = await fetch(`${server.url}/api/session`, {
      method: 'POST',
      headers: { 'content-type': 'application/json' },
      body: JSON.stringify({ sessionId: 'bench_tok_42' }),
    });
    expect(postSessionRes.status).toBe(200);
    const setCookie = postSessionRes.headers.get('set-cookie') ?? '';
    expect(setCookie).toContain('sahasra_bench_session=bench_tok_42');
    expect(setCookie).toContain('HttpOnly');
    expect(setCookie).toContain('Path=/');

    const postBody = (await postSessionRes.json()) as {
      ok: boolean;
      sessionId: string;
      hasSessionCookie: boolean;
    };
    expect(postBody.ok).toBe(true);
    expect(postBody.sessionId).toBe('bench_tok_42');
    expect(postBody.hasSessionCookie).toBe(false);

    // GET /api/session echoes received Cookie header
    const getSessionRes = await fetch(`${server.url}/api/session`, {
      headers: { cookie: 'sahasra_bench_session=bench_tok_42; extra=yes' },
    });
    expect(getSessionRes.status).toBe(200);
    const getBody = (await getSessionRes.json()) as {
      ok: boolean;
      hasSessionCookie: boolean;
      cookies: Record<string, string>;
    };
    expect(getBody.ok).toBe(true);
    expect(getBody.hasSessionCookie).toBe(true);
    expect(getBody.cookies['sahasra_bench_session']).toBe('bench_tok_42');
    expect(getBody.cookies['extra']).toBe('yes');

    // GET /api/echo
    const echoRes = await fetch(`${server.url}/api/echo?probe=bg07`, {
      headers: { 'x-bench-trace': 'trace-123' },
    });
    expect(echoRes.status).toBe(200);
    const echoBody = (await echoRes.json()) as {
      ok: boolean;
      method: string;
      path: string;
      query: Record<string, string>;
      headers: Record<string, string>;
      timestamp: string;
    };
    expect(echoBody.ok).toBe(true);
    expect(echoBody.method).toBe('GET');
    expect(echoBody.path).toBe('/api/echo');
    expect(echoBody.query['probe']).toBe('bg07');
    expect(echoBody.headers['x-bench-trace']).toBe('trace-123');
    expect(typeof echoBody.timestamp).toBe('string');

    // 404 route
    const notFoundRes = await fetch(`${server.url}/does-not-exist`);
    expect(notFoundRes.status).toBe(404);
    expect(await notFoundRes.json()).toEqual({ ok: false, error: 'not_found' });
  });
});

describe('Statistical & Token Utilities (benchmarks/stats.ts)', () => {
  test('percentile handles empty, single, unsorted, clamping, and R-7 linear interpolation', () => {
    expect(percentile([], 50)).toBe(0);
    expect(percentile([Number.NaN, Number.POSITIVE_INFINITY], 95)).toBe(0);
    expect(percentile([42], 95)).toBe(42);

    const unsorted = [50, 10, 40, 20, 30];
    const copy = [...unsorted];
    expect(percentile(unsorted, 0)).toBe(10);
    expect(percentile(unsorted, -15)).toBe(10);
    expect(percentile(unsorted, 50)).toBe(30);
    expect(percentile(unsorted, 95)).toBeCloseTo(48, 6);
    expect(percentile(unsorted, 99)).toBeCloseTo(49.6, 6);
    expect(percentile(unsorted, 100)).toBe(50);
    expect(percentile(unsorted, 150)).toBe(50);
    // Must not mutate input
    expect(unsorted).toEqual(copy);
  });

  test('summarizeSamples computes min/max/mean/p50/p95/p99/stddev and handles edge inputs', () => {
    expect(summarizeSamples([])).toEqual({
      count: 0,
      min: 0,
      max: 0,
      mean: 0,
      p50: 0,
      p95: 0,
      p99: 0,
      stddev: 0,
    });

    expect(summarizeSamples([Number.NaN, Number.NEGATIVE_INFINITY])).toEqual({
      count: 0,
      min: 0,
      max: 0,
      mean: 0,
      p50: 0,
      p95: 0,
      p99: 0,
      stddev: 0,
    });

    const summary = summarizeSamples([30, 10, 50, Number.NaN, 20, 40]);
    expect(summary.count).toBe(5);
    expect(summary.min).toBe(10);
    expect(summary.max).toBe(50);
    expect(summary.mean).toBe(30);
    expect(summary.p50).toBe(30);
    expect(summary.p95).toBeCloseTo(48, 6);
    expect(summary.p99).toBeCloseTo(49.6, 6);
    expect(summary.stddev).toBeCloseTo(Math.sqrt(200), 6);
  });

  test('tokenReductionPct and estimateTokens handle edge cases and real fixtures deterministically', () => {
    expect(tokenReductionPct(1000, 150)).toBeCloseTo(85, 6);
    expect(tokenReductionPct(0, 10)).toBe(0);
    expect(tokenReductionPct(-100, 10)).toBe(0);
    expect(tokenReductionPct(Number.NaN, 10)).toBe(0);
    expect(tokenReductionPct(100, 150)).toBeCloseTo(-50, 6);

    expect(estimateTokens('')).toBe(0);
    expect(estimateTokens('    ')).toBe(0);
    expect(estimateTokens('hello world')).toBe(2);
    expect(estimateTokens('千手浏览器')).toBe(5);
    expect(OFFLINE_TOKENIZER_LABEL).toContain('o200k_base');

    const stress = getFixturePage('high-dom-stress');
    const htmlTok = estimateTokens(stress.html);
    const axTok = estimateTokens(stress.fullAxTreeJson);
    const compactTok = estimateTokens(stress.compactSnapshotText);
    const diffTok = estimateTokens(stress.mutatedCompactDiffText);

    expect(htmlTok).toBeGreaterThan(compactTok * 5);
    expect(axTok).toBeGreaterThan(compactTok * 5);
    expect(compactTok).toBeGreaterThan(diffTok * 3);
  });
});

describe('Benchmark Gate Definitions & Evaluator (benchmarks/gates.ts)', () => {
  test('defines all 8 gates BG-01..BG-08 with exact milestones and thresholds', () => {
    expect(ALL_GATE_IDS).toEqual([
      'BG-01',
      'BG-02',
      'BG-03',
      'BG-04',
      'BG-05',
      'BG-06',
      'BG-07',
      'BG-08',
    ]);
    expect(GATE_LIST).toHaveLength(8);

    for (const id of ALL_GATE_IDS) {
      expect(isGateId(id)).toBe(true);
      const gate = BENCHMARK_GATES[id];
      expect(gate.id).toBe(id);
      if (id === 'BG-08') {
        expect(gate.docRef).toContain('docs/10-turbo-scheduler-and-ota.md');
      } else {
        expect(gate.docRef).toContain('docs/04-project-plan-and-roadmap.md');
      }
      expect(gate.thresholds.length).toBeGreaterThan(0);
      expect(gate.bindingMilestones).toContain(gate.primaryMilestone);
    }

    expect(isGateId('BG-00')).toBe(false);
    expect(isGateId('BG-08')).toBe(true);
    expect(isGateId('BG-09')).toBe(false);
    expect(isGateId('bg-01')).toBe(false);

    expect(BENCHMARK_GATES['BG-01'].primaryMilestone).toBe('v0.4.0-rc');
    expect(BENCHMARK_GATES['BG-01'].bindingMilestones).toContain('v0.1.0-alpha');
    expect(BENCHMARK_GATES['BG-02'].primaryMilestone).toBe('v0.4.0-rc');
    expect(BENCHMARK_GATES['BG-03'].bindingMilestones).toEqual(['v0.4.0-rc', 'v0.5.0']);
    expect(BENCHMARK_GATES['BG-04'].primaryMilestone).toBe('v0.4.0-rc');
    expect(BENCHMARK_GATES['BG-05'].primaryMilestone).toBe('v0.2.0-mvp');
    expect(BENCHMARK_GATES['BG-06'].bindingMilestones).toEqual(['v0.4.0-rc', 'v0.5.0']);
    expect(BENCHMARK_GATES['BG-07'].bindingMilestones).toEqual(['v0.5.0']);
    expect(BENCHMARK_GATES['BG-07'].primaryMilestone).toBe('v0.5.0');
    expect(BENCHMARK_GATES['BG-08'].bindingMilestones).toEqual(['v1.1.0']);
    expect(BENCHMARK_GATES['BG-08'].primaryMilestone).toBe('v1.1.0');
  });

  test('evaluateMetricThreshold enforces PASS, WARN, FAIL, SKIP across lte, gte, eq, lt, gt comparators', () => {
    const lteThreshold: MetricThreshold = {
      metric: 'latency_ms',
      label: 'Latency',
      unit: 'ms',
      comparator: 'lte',
      target: 1500,
      warnTarget: 1200,
      description: 'test lte',
    };
    expect(evaluateMetricThreshold(lteThreshold, 900).status).toBe('PASS');
    expect(evaluateMetricThreshold(lteThreshold, 1200).status).toBe('PASS');
    expect(evaluateMetricThreshold(lteThreshold, 1350).status).toBe('WARN');
    expect(evaluateMetricThreshold(lteThreshold, 1500).status).toBe('WARN');
    expect(evaluateMetricThreshold(lteThreshold, 1501).status).toBe('FAIL');
    expect(evaluateMetricThreshold(lteThreshold, null).status).toBe('SKIP');
    expect(evaluateMetricThreshold(lteThreshold, undefined).status).toBe('SKIP');
    expect(evaluateMetricThreshold(lteThreshold, Number.NaN).status).toBe('SKIP');

    const gteThreshold: MetricThreshold = {
      metric: 'reduction_pct',
      label: 'Reduction',
      unit: '%',
      comparator: 'gte',
      target: 60,
      warnTarget: 65,
      description: 'test gte',
    };
    expect(evaluateMetricThreshold(gteThreshold, 70).status).toBe('PASS');
    expect(evaluateMetricThreshold(gteThreshold, 65).status).toBe('PASS');
    expect(evaluateMetricThreshold(gteThreshold, 62).status).toBe('WARN');
    expect(evaluateMetricThreshold(gteThreshold, 60).status).toBe('WARN');
    expect(evaluateMetricThreshold(gteThreshold, 59.9).status).toBe('FAIL');

    const eqThreshold: MetricThreshold = {
      metric: 'oom_kills',
      label: 'OOM Kills',
      unit: 'count',
      comparator: 'eq',
      target: 0,
      description: 'test eq',
    };
    expect(evaluateMetricThreshold(eqThreshold, 0).status).toBe('PASS');
    expect(evaluateMetricThreshold(eqThreshold, 1).status).toBe('FAIL');

    const ltThreshold: MetricThreshold = {
      metric: 'err_rate',
      label: 'Err Rate',
      unit: '%',
      comparator: 'lt',
      target: 1,
      description: 'test lt',
    };
    expect(evaluateMetricThreshold(ltThreshold, 0.5).status).toBe('PASS');
    expect(evaluateMetricThreshold(ltThreshold, 1).status).toBe('FAIL');

    const gtThreshold: MetricThreshold = {
      metric: 'fps',
      label: 'FPS',
      unit: 'fps',
      comparator: 'gt',
      target: 20,
      description: 'test gt',
    };
    expect(evaluateMetricThreshold(gtThreshold, 25).status).toBe('PASS');
    expect(evaluateMetricThreshold(gtThreshold, 20).status).toBe('FAIL');
  });

  test('evaluateGate aggregates check statuses with FAIL > WARN > PASS and all-SKIP -> SKIP', () => {
    // All missing -> SKIP
    const skipped = evaluateGate('BG-03', {}, { notes: ['not implemented'], durationMs: 1.5 });
    expect(skipped.status).toBe('SKIP');
    expect(skipped.notes).toEqual(['not implemented']);
    expect(skipped.durationMs).toBe(1.5);

    // Partial PASS + SKIP -> PASS (also tests array input form)
    const partialPass = evaluateGate('BG-01', [
      { metric: 'chromium_cdp_ready_p95_ms', value: 800, unit: 'ms' },
    ]);
    expect(partialPass.status).toBe('PASS');

    // WARN beats PASS & SKIP
    const warned = evaluateGate('BG-01', {
      chromium_cdp_ready_p95_ms: { metric: 'chromium_cdp_ready_p95_ms', value: 1350, unit: 'ms' },
      eco_speedup_ratio: { metric: 'eco_speedup_ratio', value: 4.2, unit: 'x' },
    });
    expect(warned.status).toBe('WARN');

    // FAIL beats WARN & PASS
    const failed = evaluateGate('BG-01', {
      chromium_cdp_ready_p95_ms: { metric: 'chromium_cdp_ready_p95_ms', value: 1350, unit: 'ms' },
      eco_speedup_ratio: { metric: 'eco_speedup_ratio', value: 1.5, unit: 'x' },
    });
    expect(failed.status).toBe('FAIL');
  });
});

describe('Benchmark Reporter (benchmarks/reporter.ts)', () => {
  test('generates valid schema v1 JSON and GitHub-flavored Markdown with Iron Rule disclaimers', () => {
    const env = collectEnvironment();
    expect(env.cpuCount).toBeGreaterThanOrEqual(1);
    expect(env.totalMemoryMb).toBeGreaterThan(0);
    expect(env.bunVersion.length).toBeGreaterThan(0);

    const gates = [
      evaluateGate('BG-01', {
        chromium_cdp_ready_p95_ms: { metric: 'chromium_cdp_ready_p95_ms', value: 500, unit: 'ms' },
        eco_speedup_ratio: { metric: 'eco_speedup_ratio', value: 5.0, unit: 'x' },
        first_snapshot_p95_ms: { metric: 'first_snapshot_p95_ms', value: 750, unit: 'ms' },
      }),
      evaluateGate('BG-05', {
        takeover_ttff_p95_ms: { metric: 'takeover_ttff_p95_ms', value: 350, unit: 'ms' },
      }),
      evaluateGate('BG-03', {}),
    ];

    const syntheticReport = createBenchmarkReport({
      mode: 'synthetic-harness',
      gates,
      gitSha: 'abc123def456',
      measuredAt: '2026-12-01T15:00:00.000Z',
    });

    expect(syntheticReport.schemaVersion).toBe(1);
    expect(syntheticReport.mode).toBe('synthetic-harness');
    expect(syntheticReport.disclaimer).toBe(IRON_RULE_DISCLAIMERS['synthetic-harness']);
    expect(syntheticReport.disclaimer).toContain('§4.1');
    expect(syntheticReport.disclaimer).toContain('synthetic-harness');
    expect(syntheticReport.disclaimer).toContain('MUST NOT');
    expect(syntheticReport.summary).toEqual({
      total: 3,
      passed: 1,
      warned: 1,
      failed: 0,
      skipped: 1,
      overallStatus: 'WARN',
    });

    const jsonText = formatReportJson(syntheticReport);
    expect(JSON.parse(jsonText)).toEqual(syntheticReport);

    const md = formatReportMarkdown(syntheticReport);
    expect(md).toContain('> [!CAUTION]');
    expect(md).toContain(IRON_RULE_DISCLAIMERS['synthetic-harness']);
    expect(md).toContain('## Run Metadata');
    expect(md).toContain('## Gate Summary');
    expect(md).toContain('| Gate | Name | Primary Milestone | Status | Checks (P/W/F/S) | Duration (ms) |');
    expect(md).toContain('| `BG-01` |');
    expect(md).toContain('| `BG-05` |');
    expect(md).toContain('| `BG-03` |');
    expect(md).toContain('## Per-Gate Details');

    const daemonReport = createBenchmarkReport({
      mode: 'live-daemon',
      gates: [gates[0]!],
    });
    expect(daemonReport.disclaimer).toBe(IRON_RULE_DISCLAIMERS['live-daemon']);
    expect(daemonReport.disclaimer).toContain('live-daemon');
    expect(daemonReport.disclaimer).toContain('sahasrad');
    expect(daemonReport.summary.overallStatus).toBe('PASS');

    const daemonMd = formatReportMarkdown(daemonReport);
    expect(daemonMd).toContain('> [!IMPORTANT]');
    expect(daemonMd).toContain(IRON_RULE_DISCLAIMERS['live-daemon']);
  });
});

// Preserve the metric when the test's temporary JSON is removed. Use the
// same hard-failure semantics as the CLI and report every warning separately.
function harnessFindings(gates: readonly GateEvaluationResult[], status: 'FAIL' | 'WARN') {
  return gates.flatMap(gate => gate.checks
    .filter(check => check.status === status)
    .map(({ metric, measured, comparator, target, warnTarget }) => ({
      gate: gate.gateId, metric, measured, comparator, target, warnTarget,
    })));
}

// These two HTTP fixtures test daemon compatibility and gate routing. Their invented
// timings must stay independent of OS scheduling. Scope the clock to each mock call.
async function runMockDaemon(
  options: Parameters<typeof runBenchmarks>[0],
  elapsed: () => number,
) {
  const now = Object.getOwnPropertyDescriptor(performance, 'now');
  Object.defineProperty(performance, 'now', { configurable: true, value: elapsed });
  try {
    return await runBenchmarks(options);
  } finally {
    if (now) Object.defineProperty(performance, 'now', now);
    else Reflect.deleteProperty(performance, 'now');
  }
}

describe('Benchmark Runner CLI & End-to-End Execution (benchmarks/runner.ts)', () => {
  test('parseCliArgs parses all supported flags, defaults, inline = syntax, and rejects invalid args', () => {
    expect(parseCliArgs([])).toEqual({
      mode: 'harness',
      gates: 'all',
      warmupRounds: 1,
      sampleRounds: 5,
      format: 'markdown',
    });

    const parsed = parseCliArgs([
      '--mode',
      'daemon',
      '--gate',
      'bg-01,BG-04,bg-01',
      '--socket=/tmp/sahasrad.sock',
      '--base-url',
      'http://127.0.0.1:8787',
      '--token',
      'secret',
      '--warmup',
      '0',
      '--rounds',
      '3',
      '--output',
      '/tmp/bench-out',
      '--format',
      'both',
    ]);
    expect(parsed).toEqual({
      mode: 'daemon',
      gates: ['BG-01', 'BG-04'],
      socketPath: '/tmp/sahasrad.sock',
      baseUrl: 'http://127.0.0.1:8787',
      bearerToken: 'secret',
      warmupRounds: 0,
      sampleRounds: 3,
      outputPath: '/tmp/bench-out',
      format: 'both',
    });

    expect(parseCliArgs(['--gate', 'bg08']).gates).toEqual(['BG-08']);
    expect(parseCliArgs(['--gate', 'bg01,bg08,BG-08']).gates).toEqual(['BG-01', 'BG-08']);
    expect(parseCliArgs(['--help']).help).toBe(true);
    expect(formatCliHelp()).toContain('Iron Rule Notice');

    expect(() => parseCliArgs(['--mode', 'invalid'])).toThrow();
    expect(() => parseCliArgs(['--gate', 'BG-99'])).toThrow();
    expect(() => parseCliArgs(['--rounds', '0'])).toThrow();
    expect(() => parseCliArgs(['--format', 'yaml'])).toThrow();
    expect(() => parseCliArgs(['--unknown-flag'])).toThrow();
    expect(() => parseCliArgs(['--token'])).toThrow();
  });

  test('BG-08 speedup distinguishes warnings from hard failures in the harness report', () => {
    const metric = 'hybrid_vs_browser_speedup_ratio';
    for (const [value, status] of [[9.94, 'FAIL'], [10, 'WARN'], [13.02, 'WARN'], [15, 'PASS']] as const) {
      const gate = evaluateGate('BG-08', [
        { metric, value, unit: 'x' },
        { metric: 'hybrid_trigger_p95_ms', value: 4, unit: 'ms' },
        { metric: 'human_payment_handoff_pct', value: 100, unit: '%' },
      ]);
      expect(gate.status).toBe(status);
      const report = createBenchmarkReport({ mode: 'synthetic-harness', gates: [gate] });
      expect(report.summary.overallStatus).toBe(status);
      const finding = { gate: 'BG-08', metric, measured: value, comparator: 'gte', target: 10, warnTarget: 15 };
      expect(harnessFindings([gate], 'FAIL')).toEqual(status === 'FAIL' ? [finding] : []);
      expect(harnessFindings([gate], 'WARN')).toEqual(status === 'WARN' ? [finding] : []);
    }
  });

  test('end-to-end harness mode runs all 8 gates BG-01..BG-08 and writes JSON + Markdown reports', async () => {
    const outDir = mkdtempSync(join(tmpdir(), 'sahasra-bench-out-'));
    const outPrefix = join(outDir, 'harness-report');

    try {
      const report = await runBenchmarks({
        mode: 'harness',
        gates: 'all',
        warmupRounds: 1,
        // With 21 observations the R-7 median and P95 are observations
        // 11 and 20. A single scheduling stall no longer dominates both.
        sampleRounds: 21,
        outputPath: outPrefix,
        format: 'both',
      });

      expect(report.schemaVersion).toBe(1);
      expect(report.mode).toBe('synthetic-harness');
      expect(report.disclaimer).toBe(IRON_RULE_DISCLAIMERS['synthetic-harness']);
      expect(report.gates).toHaveLength(8);
      expect(report.gates.map((g) => g.gateId)).toEqual([...ALL_GATE_IDS]);
      const warnings = harnessFindings(report.gates, 'WARN');
      if (warnings.length) console.warn('Synthetic benchmark warnings', warnings);
      expect(harnessFindings(report.gates, 'FAIL')).toEqual([]);
      const skipped = report.gates.flatMap(g => g.checks
        .filter(c => c.status === 'SKIP').map(c => [g.gateId, c.metric]));
      expect(skipped).toEqual([['BG-05', 'grid6_desk_cpu_pct']]);
      const warned = new Set(warnings.map(w => w.gate)).size;
      expect(report.summary).toEqual({
        total: 8, passed: 8 - warned, warned, failed: 0, skipped: 0,
        overallStatus: warned ? 'WARN' : 'PASS',
      });

      const bg05 = report.gates.find((g) => g.gateId === 'BG-05')!;
      expect(bg05.metrics['grid6_desk_cpu_pct']).toBeUndefined();
      expect(bg05.metrics['synthetic_grid6_loopback_cpu_pct']?.value).toBeGreaterThanOrEqual(0);
      expect(bg05.checks.find((c) => c.metric === 'grid6_desk_cpu_pct')?.status).toBe('SKIP');

      // Check real measured BG-04 fixture compression ratios
      const bg04 = report.gates.find((g) => g.gateId === 'BG-04');
      expect(bg04).toBeDefined();
      expect(bg04?.metrics['axtree_token_reduction_pct']?.value).toBeGreaterThanOrEqual(60);
      expect(bg04?.metrics['raw_html_token_reduction_pct']?.value).toBeGreaterThanOrEqual(85);
      expect(bg04?.metrics['delta_diff_reduction_pct']?.value).toBeGreaterThanOrEqual(70);
      expect(bg04?.metrics['interactive_recall_pct']?.value).toBe(100);

      // Check BG-08 HybridProtocol trigger latency, speedup & 2-step zero-browser Script Pipeline telemetry
      const bg08 = report.gates.find((g) => g.gateId === 'BG-08');
      expect(bg08).toBeDefined();
      expect(bg08?.status).toBe(warnings.some(w => w.gate === 'BG-08') ? 'WARN' : 'PASS');
      expect(bg08?.metrics['hybrid_vs_browser_speedup_ratio']?.samples).toBe(21);
      expect(bg08?.metrics['script_pipeline_latency_ms']?.samples).toBe(21);
      expect(bg08?.metrics['hybrid_trigger_p95_ms']?.value).toBeLessThanOrEqual(25);
      expect(bg08?.metrics['hybrid_vs_browser_speedup_ratio']?.value).toBeGreaterThanOrEqual(10);
      expect(bg08?.metrics['human_payment_handoff_pct']?.value).toBe(100);
      expect(bg08?.metrics['script_pipeline_latency_ms']?.value).toBeGreaterThan(0);
      expect(bg08?.metrics['script_pipeline_latency_ms']?.value).toBeLessThanOrEqual(25);
      expect(bg08?.metrics['script_pipeline_browser_launched']?.value).toBe(0);
      expect(bg08?.metrics['script_pipeline_browser_launched']?.note).toContain('false');
      expect(bg08?.metrics['script_pipeline_browser_launched']?.note).toContain('no browser launch reported');
      expect(
        bg08?.notes.some(
          (n) =>
            n.includes('script_pipeline_latency_ms') &&
            n.includes('script_pipeline_browser_launched=false'),
        ),
      ).toBe(true);

      // Verify both JSON and Markdown files were written cleanly
      const jsonFile = `${outPrefix}.json`;
      const mdFile = `${outPrefix}.md`;
      expect(existsSync(jsonFile)).toBe(true);
      expect(existsSync(mdFile)).toBe(true);

      const parsedJson = JSON.parse(readFileSync(jsonFile, 'utf8')) as typeof report;
      expect(parsedJson.mode).toBe('synthetic-harness');
      expect(parsedJson.gates).toHaveLength(8);
      expect(parsedJson.summary).toEqual(report.summary);

      const mdContent = readFileSync(mdFile, 'utf8');
      expect(mdContent).toContain('> [!CAUTION]');
      expect(mdContent).toContain('BG-07');
      expect(mdContent).toContain('BG-08');
    } finally {
      rmSync(outDir, { recursive: true, force: true });
    }
  }, 20_000);

  test('end-to-end daemon mode integrates with SahasraClient against a live mock HTTP sahasrad', async () => {
    let elapsed = 0;
    const daemonToken = 'daemon-bench-token-01';
    const activeHands = new Map<string, { url: string; rev: number; state: string }>();
    let handSeq = 0;
    let authSeenCount = 0;

    const mockDaemon = Bun.serve({
      hostname: '127.0.0.1',
      port: 0,
      async fetch(req) {
        elapsed += 1;
        const url = new URL(req.url);
        if (req.headers.get('authorization') === `Bearer ${daemonToken}`) {
          authSeenCount += 1;
        }

        const wrap = <T>(data: T, status = 200) =>
          new Response(
            JSON.stringify({
              ok: true,
              data,
              error: null,
              meta: { request_id: 'req_mock_daemon' },
            }),
            { status, headers: { 'content-type': 'application/json' } },
          );

        if (req.method === 'GET' && url.pathname === '/v1/health') {
          return wrap({
            status: 'ok',
            version: '0.1.0-mock',
            pid: 9999,
            uptime_secs: 42,
            edition: 'community',
            active_hands: activeHands.size,
            total_rss_mb: 120 + activeHands.size * 140,
            max_ram_mb: 2048,
            socket_path: '/tmp/mock-sahasrad.sock',
          });
        }

        if (req.method === 'POST' && url.pathname === '/v1/hands') {
          const body = (await req.json()) as { name: string; enclave?: string; url?: string };
          handSeq += 1;
          const handId = `h${handSeq}`;
          activeHands.set(handId, { url: body.url ?? 'about:blank', rev: 1, state: 'running' });
          return wrap(
            {
              hand_id: handId,
              name: body.name,
              enclave: body.enclave ?? 'default',
              kind: 'browser',
              engine_mode: 'full',
              engine: 'chromium',
              interaction_mode: 'headless',
              state: 'running',
              url: body.url ?? 'about:blank',
              title: 'Fixture Page',
              rss_mb: 140,
              pid: 10000 + handSeq,
              snapshot_rev: 1,
              created_at: '2026-12-01T15:00:00.000Z',
              updated_at: '2026-12-01T15:00:00.000Z',
            },
            201,
          );
        }

        if (req.method === 'POST' && url.pathname.endsWith('/navigate')) {
          const handId = url.pathname.slice('/v1/hands/'.length, -'/navigate'.length);
          const body = (await req.json()) as { url: string };
          const hand = activeHands.get(handId);
          if (hand) {
            hand.url = body.url;
            hand.rev += 1;
          }
          return wrap({
            hand_id: handId,
            applied: 1,
            url: body.url,
            snapshot_rev: hand?.rev ?? 2,
          });
        }

        if (req.method === 'POST' && url.pathname.endsWith('/snapshot')) {
          const handId = url.pathname.slice('/v1/hands/'.length, -'/snapshot'.length);
          const body = (await req.json()) as { mode?: 'full' | 'diff' };
          const hand = activeHands.get(handId);
          const pagePath = hand ? new URL(hand.url).pathname : '/docs';
          const fixture = getFixtureByPath(pagePath) ?? getFixturePage('static-docs');
          const isDiff = body.mode === 'diff';
          return wrap({
            hand_id: handId,
            rev: hand?.rev ?? 2,
            url: hand?.url ?? 'http://127.0.0.1/docs',
            title: fixture.title,
            changed: true,
            mode: isDiff ? 'diff' : 'full',
            nodes: fixture.interactiveNodes.map((n) => ({
              handle: n.handle,
              role: n.role,
              name: n.name,
              value: n.value ?? null,
              focusable: n.focusable,
            })),
            removed_handles: [],
            text: isDiff ? fixture.mutatedCompactDiffText : fixture.compactSnapshotText,
          });
        }

        if (req.method === 'POST' && url.pathname.endsWith('/takeover')) {
          const handId = url.pathname.slice('/v1/hands/'.length, -'/takeover'.length);
          const hand = activeHands.get(handId);
          if (hand) {
            hand.state = 'paused';
          }
          return wrap({
            hand_id: handId,
            name: handId,
            enclave: 'default',
            kind: 'browser',
            engine_mode: 'full',
            engine: 'chromium',
            interaction_mode: 'takeover',
            state: 'paused',
            url: hand?.url ?? null,
            title: 'Takeover',
            rss_mb: 145,
            pid: 10001,
            snapshot_rev: hand?.rev ?? 1,
            created_at: '2026-12-01T15:00:00.000Z',
            updated_at: '2026-12-01T15:00:00.000Z',
          });
        }

        if (req.method === 'POST' && url.pathname.endsWith('/resume')) {
          const handId = url.pathname.slice('/v1/hands/'.length, -'/resume'.length);
          const hand = activeHands.get(handId);
          if (hand) {
            hand.state = 'running';
          }
          return wrap({
            hand_id: handId,
            name: handId,
            enclave: 'default',
            kind: 'browser',
            engine_mode: 'full',
            engine: 'chromium',
            interaction_mode: 'headless',
            state: 'running',
            url: hand?.url ?? null,
            title: 'Resumed',
            rss_mb: 145,
            pid: 10001,
            snapshot_rev: (hand?.rev ?? 1) + 1,
            created_at: '2026-12-01T15:00:00.000Z',
            updated_at: '2026-12-01T15:00:00.000Z',
          });
        }

        if (req.method === 'DELETE' && url.pathname.startsWith('/v1/hands/')) {
          const handId = url.pathname.slice('/v1/hands/'.length);
          activeHands.delete(handId);
          return wrap({
            hand_id: handId,
            state: 'closed',
            closed: true,
            freed_rss_mb: 140,
          });
        }

        if (req.method === 'GET' && url.pathname === '/v1/audit') {
          return wrap([
            {
              id: '019381a4-7b2c-7e11-9a10-4f88c2100a01',
              timestamp: '2026-12-01T15:00:00.000Z',
              enclave: 'default',
              hand_id: 'h1',
              actor: 'bench-runner',
              action: 'hand.create',
              outcome: 'ok',
              metadata: {},
            },
          ]);
        }

        return new Response(
          JSON.stringify({
            ok: false,
            data: null,
            error: { code: 'HAND_NOT_FOUND', message: 'not found', retryable: false },
          }),
          { status: 404, headers: { 'content-type': 'application/json' } },
        );
      },
    });

    try {
      const report = await runMockDaemon({
        mode: 'daemon',
        gates: 'all',
        baseUrl: `http://127.0.0.1:${mockDaemon.port}`,
        bearerToken: daemonToken,
        warmupRounds: 1,
        sampleRounds: 2,
      }, () => elapsed);

      expect(report.mode).toBe('live-daemon');
      expect(report.disclaimer).toBe(IRON_RULE_DISCLAIMERS['live-daemon']);
      expect(report.gates).toHaveLength(8);
      expect(report.summary.failed).toBe(0);
      expect(report.summary.passed).toBe(4);
      expect(report.summary.skipped).toBe(4);
      expect(report.summary.overallStatus).toBe('PASS');

      // BG-03, BG-06, and BG-08 gracefully SKIP in legacy MVP daemon mode
      expect(report.gates.find((g) => g.gateId === 'BG-03')?.status).toBe('SKIP');
      expect(report.gates.find((g) => g.gateId === 'BG-06')?.status).toBe('SKIP');
      expect(report.gates.find((g) => g.gateId === 'BG-08')?.status).toBe('SKIP');

      // BG-01 and BG-02 gracefully SKIP Eco & missing v0.2.0 Governor metrics on HTTP 404
      const bg01Mvp = report.gates.find((g) => g.gateId === 'BG-01');
      expect(bg01Mvp?.status).toBe('PASS');
      expect(bg01Mvp?.checks.find((c) => c.metric === 'eco_speedup_ratio')?.status).toBe('SKIP');
      const bg02Mvp = report.gates.find((g) => g.gateId === 'BG-02');
      expect(bg02Mvp?.status).toBe('PASS');
      expect(bg02Mvp?.checks.find((c) => c.metric === 'eco_to_full_rss_ratio_pct')?.status).toBe(
        'SKIP',
      );
      expect(bg02Mvp?.metrics['governor_overshoot_pct']).toBeUndefined();
      expect(bg02Mvp?.metrics['governor_response_ms']).toBeUndefined();
      expect(bg02Mvp?.checks.find((c) => c.metric === 'governor_overshoot_pct')?.status).toBe(
        'SKIP',
      );
      expect(bg02Mvp?.checks.find((c) => c.metric === 'governor_response_ms')?.status).toBe('SKIP');

      // BG-05 skips unavailable WS and input measurements. Resume is a different operation.
      const bg05Mvp = report.gates.find((g) => g.gateId === 'BG-05');
      expect(bg05Mvp?.status).toBe('SKIP');
      expect(bg05Mvp?.metrics['focus_measured_fps']).toBeUndefined();
      expect(bg05Mvp?.checks.find((c) => c.metric === 'focus_measured_fps')?.status).toBe('SKIP');
      expect(bg05Mvp?.checks.find((c) => c.metric === 'grid6_desk_cpu_pct')?.status).toBe('SKIP');
      expect(bg05Mvp?.metrics['input_rtt_p95_ms']).toBeUndefined();
      expect(bg05Mvp?.metrics['takeover_ttff_p95_ms']).toBeUndefined();
      expect(bg05Mvp?.metrics['resume_rtt_p95_ms']?.value).toBeGreaterThanOrEqual(0);

      // BG-07 gracefully skips fail-closed when proxy endpoints return 404 while still measuring /v1/audit
      const bg07Mvp = report.gates.find((g) => g.gateId === 'BG-07');
      expect(bg07Mvp?.status).toBe('PASS');
      expect(bg07Mvp?.metrics['audit_overhead_p95_ms']?.value).toBeGreaterThanOrEqual(0);
      expect(bg07Mvp?.metrics['fail_closed_block_rate_pct']).toBeUndefined();
      expect(bg07Mvp?.metrics['fail_closed_escaped_bytes']).toBeUndefined();
      expect(
        bg07Mvp?.checks.find((c) => c.metric === 'fail_closed_block_rate_pct')?.status,
      ).toBe('SKIP');
      expect(
        bg07Mvp?.checks.find((c) => c.metric === 'fail_closed_escaped_bytes')?.status,
      ).toBe('SKIP');

      // All temporary Hands created during daemon probe were cleaned up
      expect(activeHands.size).toBe(0);
      expect(authSeenCount).toBeGreaterThan(10);
    } finally {
      mockDaemon.stop(true);
    }
  });

  test('end-to-end daemon mode runs all 7 gates BG-01..BG-07 against a Phase 4–6 mock with partial telemetry', async () => {
    let elapsed = 0;
    const daemonToken = 'daemon-phase456-token-02';
    interface MockHandState {
      handId: string;
      name: string;
      enclave: string;
      engineMode: 'full' | 'eco';
      engine: 'chromium' | 'lightpanda';
      interactionMode: 'headless' | 'takeover';
      state: 'running' | 'paused' | 'hibernated';
      url: string;
      rssMb: number;
      pid: number | null;
      rev: number;
    }

    const activeHands = new Map<string, MockHandState>();
    const activeProxies = new Map<string, { server: BunServer; port: number; listenAddr: string }>();

    let handSeq = 0;
    let authSeenCount = 0;
    let fullHandsCreated = 0;
    let ecoHandsCreated = 0;
    let hibernateCount = 0;
    let resumeFromHibernateCount = 0;
    let migrateEcoToFullCount = 0;
    let migrateFullToEcoCount = 0;
    let proxyStartCount = 0;
    let proxyStatusCount = 0;
    let proxyStopCount = 0;
    let proxyLiveProbeCount = 0;

    const toHandSummary = (hand: MockHandState) => ({
      hand_id: hand.handId,
      name: hand.name,
      enclave: hand.enclave,
      kind: 'browser' as const,
      engine_mode: hand.engineMode,
      engine: hand.engine,
      interaction_mode: hand.interactionMode,
      state: hand.state,
      url: hand.url,
      title: 'Fixture Page',
      rss_mb: hand.rssMb,
      pid: hand.pid,
      snapshot_rev: hand.rev,
      created_at: '2026-12-01T15:00:00.000Z',
      updated_at: '2026-12-01T15:00:00.000Z',
    });

    const mockDaemon = Bun.serve({
      hostname: '127.0.0.1',
      port: 0,
      async fetch(req) {
        elapsed += 1;
        const url = new URL(req.url);
        if (req.headers.get('authorization') === `Bearer ${daemonToken}`) {
          authSeenCount += 1;
        }

        const wrap = <T>(data: T, status = 200) =>
          new Response(
            JSON.stringify({
              ok: true,
              data,
              error: null,
              meta: { request_id: 'req_mock_phase456' },
            }),
            { status, headers: { 'content-type': 'application/json' } },
          );

        if (req.method === 'GET' && url.pathname === '/v1/health') {
          let handsRss = 0;
          for (const h of activeHands.values()) {
            handsRss += h.rssMb;
          }
          return wrap({
            status: 'ok',
            version: '0.5.0-mock',
            pid: 9999,
            uptime_secs: 120,
            edition: 'community',
            active_hands: activeHands.size,
            total_rss_mb: 120 + handsRss,
            max_ram_mb: 2048,
            socket_path: '/tmp/mock-sahasrad-phase456.sock',
          });
        }

        if (req.method === 'POST' && url.pathname === '/v1/hands') {
          const body = (await req.json()) as {
            name: string;
            enclave?: string;
            url?: string;
            engine_mode?: 'full' | 'eco';
            engine?: 'chromium' | 'lightpanda';
          };
          const engineMode: 'full' | 'eco' = body.engine_mode === 'eco' ? 'eco' : 'full';
          if (engineMode === 'full') {
            fullHandsCreated += 1;
            elapsed += 22;
          } else {
            ecoHandsCreated += 1;
            elapsed += 1;
          }

          handSeq += 1;
          const handId = `h${handSeq}`;
          const hand: MockHandState = {
            handId,
            name: body.name,
            enclave: body.enclave ?? 'default',
            engineMode,
            engine: engineMode === 'eco' ? 'lightpanda' : 'chromium',
            interactionMode: 'headless',
            state: 'running',
            url: body.url ?? 'about:blank',
            rssMb: engineMode === 'eco' ? 32 : 160,
            pid: 20000 + handSeq,
            rev: 1,
          };
          activeHands.set(handId, hand);
          return wrap(toHandSummary(hand), 201);
        }

        if (
          req.method === 'GET' &&
          url.pathname.startsWith('/v1/hands/') &&
          !url.pathname.slice('/v1/hands/'.length).includes('/')
        ) {
          const handId = url.pathname.slice('/v1/hands/'.length);
          const hand = activeHands.get(handId);
          if (hand) {
            return wrap(toHandSummary(hand));
          }
        }

        if (req.method === 'POST' && url.pathname.endsWith('/navigate')) {
          const handId = url.pathname.slice('/v1/hands/'.length, -'/navigate'.length);
          const body = (await req.json()) as { url: string };
          const hand = activeHands.get(handId);
          if (hand) {
            hand.url = body.url;
            hand.rev += 1;
          }
          return wrap({
            hand_id: handId,
            applied: 1,
            url: body.url,
            snapshot_rev: hand?.rev ?? 2,
          });
        }

        if (req.method === 'POST' && url.pathname.endsWith('/act')) {
          const handId = url.pathname.slice('/v1/hands/'.length, -'/act'.length);
          const body = (await req.json()) as { actions?: unknown[] };
          const hand = activeHands.get(handId);
          if (hand) {
            hand.rev += 1;
          }
          return wrap({
            hand_id: handId,
            applied: body.actions?.length ?? 0,
            snapshot_rev: hand?.rev ?? 2,
          });
        }

        if (req.method === 'POST' && url.pathname.endsWith('/snapshot')) {
          const handId = url.pathname.slice('/v1/hands/'.length, -'/snapshot'.length);
          const body = (await req.json()) as { mode?: 'full' | 'diff' };
          const hand = activeHands.get(handId);
          const pagePath =
            hand && hand.url.startsWith('http') ? new URL(hand.url).pathname : '/docs';
          const fixture = getFixtureByPath(pagePath) ?? getFixturePage('static-docs');
          const isDiff = body.mode === 'diff';
          return wrap({
            hand_id: handId,
            rev: hand?.rev ?? 2,
            url: hand?.url ?? 'http://127.0.0.1/docs',
            title: fixture.title,
            changed: true,
            mode: isDiff ? 'diff' : 'full',
            nodes: fixture.interactiveNodes.map((n) => ({
              handle: n.handle,
              role: n.role,
              name: n.name,
              value: n.value ?? null,
              focusable: n.focusable,
            })),
            removed_handles: [],
            text: isDiff ? fixture.mutatedCompactDiffText : fixture.compactSnapshotText,
          });
        }

        if (req.method === 'POST' && url.pathname.endsWith('/hibernate')) {
          const handId = url.pathname.slice('/v1/hands/'.length, -'/hibernate'.length);
          const hand = activeHands.get(handId);
          hibernateCount += 1;
          const previousState = hand?.state ?? 'running';
          const freedRssMb = hand?.rssMb ?? 160;
          if (hand) {
            hand.state = 'hibernated';
            hand.rssMb = 0;
            hand.pid = null;
          }
          const origin =
            hand && hand.url.startsWith('http') ? new URL(hand.url).origin : 'http://127.0.0.1';
          const domain =
            hand && hand.url.startsWith('http') ? new URL(hand.url).hostname : '127.0.0.1';
          return wrap({
            hand_id: handId,
            state: 'hibernated',
            previous_state: previousState,
            rss_mb: 0,
            pid: null,
            child_processes: 0,
            freed_rss_mb: freedRssMb,
            checkpoint_saved: true,
            checkpoint_path: `/tmp/checkpoints/${handId}.json`,
            checkpoint: {
              schema_version: 1,
              hand_id: handId,
              name: hand?.name ?? handId,
              enclave: hand?.enclave ?? 'default',
              engine_mode: hand?.engineMode ?? 'full',
              engine: hand?.engine ?? 'chromium',
              url: hand?.url ?? null,
              title: 'Fixture Page',
              snapshot_rev: hand?.rev ?? 1,
              cookies_manifest: [
                {
                  domain,
                  name: 'sahasra_bench_session',
                  path: '/',
                  secure: false,
                  http_only: true,
                  expires_at: null,
                },
                {
                  domain,
                  name: 'sahasra_csrf',
                  path: '/',
                  secure: false,
                  http_only: false,
                  expires_at: null,
                },
              ],
              storage_manifest: [
                {
                  origin,
                  local_storage_keys: ['sahasra_checkout_step', 'sahasra_promo_code', 'enclave'],
                  session_storage_keys: ['mfa_nonce'],
                },
              ],
              metadata: { reason: 'bench-bg03' },
              hibernated_at: '2026-12-01T15:01:00.000Z',
            },
            url: hand?.url ?? null,
            title: 'Fixture Page',
            engine_mode: hand?.engineMode ?? 'full',
            engine: hand?.engine ?? 'chromium',
            hibernated_at: '2026-12-01T15:01:00.000Z',
          });
        }

        if (req.method === 'POST' && url.pathname.endsWith('/migrate')) {
          const handId = url.pathname.slice('/v1/hands/'.length, -'/migrate'.length);
          const body = (await req.json()) as {
            target_mode: 'full' | 'eco';
            target_engine?: 'chromium' | 'lightpanda';
          };
          const hand = activeHands.get(handId);
          const sourceMode: 'full' | 'eco' = hand?.engineMode ?? 'eco';
          const sourceEngine: 'chromium' | 'lightpanda' =
            hand?.engine ?? (sourceMode === 'eco' ? 'lightpanda' : 'chromium');
          const targetMode: 'full' | 'eco' = body.target_mode;
          const targetEngine: 'chromium' | 'lightpanda' =
            body.target_engine ?? (targetMode === 'eco' ? 'lightpanda' : 'chromium');

          if (sourceMode === 'eco' && targetMode === 'full') {
            migrateEcoToFullCount += 1;
          } else if (sourceMode === 'full' && targetMode === 'eco') {
            migrateFullToEcoCount += 1;
          }

          if (hand) {
            hand.engineMode = targetMode;
            hand.engine = targetEngine;
            hand.rssMb = targetMode === 'eco' ? 32 : 160;
            hand.rev += 1;
          }

          const currentUrl = hand?.url ?? 'http://127.0.0.1/docs';
          const pathname = currentUrl.startsWith('http') ? new URL(currentUrl).pathname : '/docs';
          const warnings: string[] = [];
          const nonMigratable: string[] = [];
          if (pathname === '/spa') {
            warnings.push('js_heap_not_migrated');
          } else if (pathname === '/stress') {
            warnings.push(
              'js_heap_not_migrated',
              'indexeddb_not_migrated',
              'service_worker_not_migrated',
            );
            nonMigratable.push('indexeddb_not_migrated', 'service_worker_not_migrated');
          }

          return wrap({
            hand_id: handId,
            source_mode: sourceMode,
            target_mode: targetMode,
            source_engine: sourceEngine,
            target_engine: targetEngine,
            migrated: true,
            url: currentUrl,
            url_preserved: true,
            cookies_migrated: 2,
            cookies_total: 2,
            local_storage_keys_migrated: 3,
            local_storage_keys_total: 3,
            runtime_rehydrated: true,
            warnings,
            non_migratable_items: nonMigratable,
            elapsed_ms: 4.2,
            ...(hand ? { hand: toHandSummary(hand) } : {}),
            migrated_at: '2026-12-01T15:02:00.000Z',
          });
        }

        if (req.method === 'POST' && url.pathname.endsWith('/takeover')) {
          const handId = url.pathname.slice('/v1/hands/'.length, -'/takeover'.length);
          const hand = activeHands.get(handId);
          if (hand) {
            hand.state = 'paused';
            hand.interactionMode = 'takeover';
          }
          return wrap(
            hand
              ? toHandSummary(hand)
              : {
                  hand_id: handId,
                  name: handId,
                  enclave: 'default',
                  kind: 'browser',
                  engine_mode: 'full',
                  engine: 'chromium',
                  interaction_mode: 'takeover',
                  state: 'paused',
                  url: null,
                  title: 'Takeover',
                  rss_mb: 160,
                  pid: 20001,
                  snapshot_rev: 1,
                  created_at: '2026-12-01T15:00:00.000Z',
                  updated_at: '2026-12-01T15:00:00.000Z',
                },
          );
        }

        if (req.method === 'POST' && url.pathname.endsWith('/resume')) {
          const handId = url.pathname.slice('/v1/hands/'.length, -'/resume'.length);
          const body = (await req.json().catch(() => ({}))) as { from_hibernate?: boolean };
          const hand = activeHands.get(handId);
          const wasHibernated = hand?.state === 'hibernated' || body.from_hibernate === true;
          const previousState = hand?.state ?? (wasHibernated ? 'hibernated' : 'paused');
          if (wasHibernated) {
            resumeFromHibernateCount += 1;
          }
          if (hand) {
            hand.state = 'running';
            hand.interactionMode = 'headless';
            hand.rssMb = hand.engineMode === 'eco' ? 32 : 160;
            hand.pid = 21000 + handSeq;
            hand.rev += 1;
          }
          return wrap({
            ...(hand
              ? toHandSummary(hand)
              : {
                  hand_id: handId,
                  name: handId,
                  enclave: 'default',
                  kind: 'browser',
                  engine_mode: 'full',
                  engine: 'chromium',
                  interaction_mode: 'headless',
                  state: 'running',
                  url: null,
                  title: 'Resumed',
                  rss_mb: 160,
                  pid: 21001,
                  snapshot_rev: 2,
                  created_at: '2026-12-01T15:00:00.000Z',
                  updated_at: '2026-12-01T15:00:00.000Z',
                }),
            previous_state: previousState,
            restored_from_checkpoint: wasHibernated,
            ...(wasHibernated
              ? {
                  cookies_restored: 2,
                  cookies_expected: 2,
                  local_storage_restored: 3,
                  local_storage_expected: 3,
                  cookie_url_recovery_pct: 100,
                  local_storage_recovery_pct: 100,
                }
              : {}),
          });
        }

        if (req.method === 'DELETE' && url.pathname.startsWith('/v1/hands/')) {
          const handId = url.pathname.slice('/v1/hands/'.length);
          const hand = activeHands.get(handId);
          activeHands.delete(handId);
          return wrap({
            hand_id: handId,
            state: 'closed',
            closed: true,
            freed_rss_mb: hand?.rssMb ?? 160,
          });
        }

        const proxyMatch = /^\/v1\/enclaves\/([^/]+)\/proxy\/(start|stop|status)$/.exec(
          url.pathname,
        );
        if (proxyMatch) {
          const enclave = decodeURIComponent(proxyMatch[1] ?? 'default');
          const action = proxyMatch[2];

          if (req.method === 'POST' && action === 'start') {
            proxyStartCount += 1;
            const existing = activeProxies.get(enclave);
            if (existing) {
              existing.server.stop(true);
              activeProxies.delete(enclave);
            }
            const proxyServer = Bun.serve({
              hostname: '127.0.0.1',
              port: 0,
              fetch() {
                proxyLiveProbeCount += 1;
                return new Response('blocked', { status: 502 });
              },
            });
            const port = proxyServer.port;
            const listenAddr = `127.0.0.1:${port}`;
            activeProxies.set(enclave, { server: proxyServer, port, listenAddr });
            return wrap({
              enclave,
              running: true,
              listen_addr: listenAddr,
              port,
              proxy_url: `http://${listenAddr}`,
              routing_mode: 'proxy',
              isolation_level: 'l2',
              fail_closed: true,
              upstream_endpoint: null,
              upstream_healthy: true,
              dns_mode: 'remote_socks5h',
              webrtc_policy: 'disable_non_proxied_udp',
              strict_isolation: true,
              stats: {
                allowed_requests: proxyLiveProbeCount,
                blocked_requests: 0,
                fail_closed_blocks: 0,
                active_tunnels: 0,
              },
              started_at: '2026-12-01T15:03:00.000Z',
              stopped_at: null,
            });
          }

          if (req.method === 'GET' && action === 'status') {
            proxyStatusCount += 1;
            const active = activeProxies.get(enclave);
            return wrap({
              enclave,
              running: Boolean(active),
              fail_closed_blocks: proxyLiveProbeCount,
              upstream_configured: false,
              listen_addr: active?.listenAddr ?? null,
              port: active?.port ?? null,
              proxy_url: active ? `http://${active.listenAddr}` : null,
              routing_mode: 'proxy',
              isolation_level: 'l2',
              fail_closed: true,
              upstream_endpoint: null,
              upstream_healthy: Boolean(active),
              dns_mode: 'remote_socks5h',
              webrtc_policy: 'disable_non_proxied_udp',
              strict_isolation: true,
              stats: {
                allowed_requests: proxyLiveProbeCount,
                blocked_requests: 0,
                fail_closed_blocks: 0,
                active_tunnels: 0,
              },
              started_at: active ? '2026-12-01T15:03:00.000Z' : null,
              stopped_at: active ? null : '2026-12-01T15:03:05.000Z',
            });
          }

          if (req.method === 'POST' && action === 'stop') {
            proxyStopCount += 1;
            const active = activeProxies.get(enclave);
            if (active) {
              active.server.stop(true);
              activeProxies.delete(enclave);
            }
            return wrap({
              enclave,
              running: false,
              listen_addr: null,
              port: null,
              proxy_url: null,
              routing_mode: 'proxy',
              isolation_level: 'l2',
              fail_closed: true,
              upstream_endpoint: null,
              upstream_healthy: false,
              dns_mode: 'remote_socks5h',
              webrtc_policy: 'disable_non_proxied_udp',
              strict_isolation: true,
              stats: {
                allowed_requests: proxyLiveProbeCount,
                blocked_requests: 0,
                fail_closed_blocks: 0,
                active_tunnels: 0,
              },
              started_at: null,
              stopped_at: '2026-12-01T15:03:05.000Z',
            });
          }
        }

        if (req.method === 'GET' && url.pathname === '/v1/audit') {
          return wrap([
            {
              id: '019381a4-7b2c-7e11-9a10-4f88c2100a02',
              timestamp: '2026-12-01T15:03:00.000Z',
              enclave: 'default',
              hand_id: 'h1',
              actor: 'bench-runner',
              action: 'enclave.proxy.start',
              outcome: 'ok',
              metadata: {},
            },
          ]);
        }

        return new Response(
          JSON.stringify({
            ok: false,
            data: null,
            error: { code: 'HAND_NOT_FOUND', message: 'not found', retryable: false },
          }),
          { status: 404, headers: { 'content-type': 'application/json' } },
        );
      },
    });

    try {
      const report = await runMockDaemon({
        mode: 'daemon',
        gates: ['BG-01', 'BG-02', 'BG-03', 'BG-04', 'BG-05', 'BG-06', 'BG-07'],
        baseUrl: `http://127.0.0.1:${mockDaemon.port}`,
        bearerToken: daemonToken,
        warmupRounds: 1,
        sampleRounds: 2,
      }, () => elapsed);

      expect(report.mode).toBe('live-daemon');
      expect(report.disclaimer).toBe(IRON_RULE_DISCLAIMERS['live-daemon']);
      expect(report.gates).toHaveLength(7);
      expect(report.summary.skipped).toBe(1);
      expect(report.summary.failed).toBe(0);
      expect(report.summary.warned).toBe(0);
      expect(report.summary.passed).toBe(6);
      expect(report.summary.overallStatus).toBe('PASS');

      // BG-01 uses the fixture durations for the two engine modes.
      const bg01 = report.gates.find((g) => g.gateId === 'BG-01');
      expect(bg01?.status).toBe('PASS');
      expect(bg01?.metrics['chromium_cdp_ready_p95_ms']?.value).toBeGreaterThan(0);
      expect(bg01?.metrics['first_snapshot_p95_ms']?.value).toBeGreaterThan(0);
      expect(bg01?.metrics['eco_speedup_ratio']?.value).toBe(11.5);

      // BG-02: Full (160 MiB) vs Eco (32 MiB) -> 20% <= 35%
      const bg02 = report.gates.find((g) => g.gateId === 'BG-02');
      expect(bg02?.status).toBe('PASS');
      expect(bg02?.metrics['single_hand_delta_rss_mb']?.value).toBe(160);
      expect(bg02?.metrics['eco_to_full_rss_ratio_pct']?.value).toBe(20);
      expect(bg02?.metrics['oom_kills']).toBeUndefined();

      // BG-03: Zero-residual hibernate + checkpoint wake telemetry (Full + Eco)
      const bg03 = report.gates.find((g) => g.gateId === 'BG-03');
      expect(bg03?.status).toBe('PASS');
      expect(bg03?.metrics['hibernated_child_processes']?.value).toBe(0);
      expect(bg03?.metrics['hibernated_child_rss_mb']?.value).toBe(0);
      expect(bg03?.metrics['resume_full_p95_ms']?.value).toBeGreaterThan(0);
      expect(bg03?.metrics['resume_eco_p95_ms']?.value).toBeGreaterThan(0);
      // This mock reports 100% recovery but never returns actual probe results.
      expect(bg03?.metrics['cookie_url_recovery_pct']).toBeUndefined();
      expect(bg03?.metrics['local_storage_recovery_pct']).toBeUndefined();

      // BG-04 & BG-05: Token compression & takeover responsiveness
      expect(report.gates.find((g) => g.gateId === 'BG-04')?.status).toBe('PASS');
      expect(report.gates.find((g) => g.gateId === 'BG-05')?.status).toBe('SKIP');

      // BG-06: Bidirectional Eco <-> Full migration matrix & IndexedDB/SW warning honesty
      const bg06 = report.gates.find((g) => g.gateId === 'BG-06');
      expect(bg06?.status).toBe('PASS');
      expect(bg06?.metrics['static_migration_success_pct']?.value).toBe(100);
      expect(bg06?.metrics['spa_route_fidelity_pct']).toBeUndefined();
      expect(bg06?.metrics['auth_session_retention_pct']).toBeUndefined();
      expect(bg06?.metrics['indexeddb_warning_emitted_pct']?.value).toBe(100);
      expect(migrateEcoToFullCount).toBeGreaterThanOrEqual(2);
      expect(migrateFullToEcoCount).toBeGreaterThanOrEqual(2);

      // BG-07: Active loopback proxy returns explicit blocks with matching counters + /v1/audit
      const bg07 = report.gates.find((g) => g.gateId === 'BG-07');
      expect(bg07?.status).toBe('PASS');
      expect(bg07?.metrics['fail_closed_block_rate_pct']?.value).toBe(100);
      expect(bg07?.metrics['fail_closed_escaped_bytes']?.value).toBe(0);
      expect(bg07?.metrics['audit_overhead_p95_ms']?.value).toBeGreaterThanOrEqual(0);
      // Kernel/packet-capture metrics remain honestly SKIPped (Iron Rule §4.1)
      expect(bg07?.checks.find((c) => c.metric === 'dns_leak_queries')?.status).toBe('SKIP');
      expect(bg07?.checks.find((c) => c.metric === 'webrtc_non_proxied_candidates')?.status).toBe(
        'SKIP',
      );
      expect(
        bg07?.checks.find((c) => c.metric === 'strict_isolation_shared_cache_hit_pct')?.status,
      ).toBe('SKIP');

      // Verify full lifecycle hygiene & exercise counts
      expect(activeHands.size).toBe(0);
      expect(activeProxies.size).toBe(0);
      expect(fullHandsCreated).toBeGreaterThanOrEqual(5);
      expect(ecoHandsCreated).toBeGreaterThanOrEqual(5);
      expect(hibernateCount).toBeGreaterThanOrEqual(6);
      expect(resumeFromHibernateCount).toBeGreaterThanOrEqual(6);
      expect(proxyStartCount).toBe(1);
      expect(proxyStatusCount).toBeGreaterThanOrEqual(1);
      expect(proxyStopCount).toBe(1);
      expect(proxyLiveProbeCount).toBeGreaterThanOrEqual(1);
      expect(authSeenCount).toBeGreaterThan(25);
    } finally {
      for (const active of activeProxies.values()) {
        active.server.stop(true);
      }
      activeProxies.clear();
      mockDaemon.stop(true);
    }
  });

  test('end-to-end daemon mode measures v0.2.0-mvp BG-02 RAM Governor multi-hand eviction and BG-05 live Screencast WS FPS + /input RTT', async () => {
    const daemonToken = 'daemon-v02-token-03';
    const LIMIT_MB = 2048;

    interface MockV02Hand {
      handId: string;
      name: string;
      enclave: string;
      state: 'running' | 'paused' | 'hibernated';
      interactionMode: 'headless' | 'takeover';
      url: string;
      rssMb: number;
      pid: number | null;
      rev: number;
    }

    interface StreamWsState {
      handId: string;
      fpsTarget: number;
      seq: number;
      timer?: ReturnType<typeof setInterval>;
    }

    const activeHands = new Map<string, MockV02Hand>();
    const openTimers = new Set<ReturnType<typeof setInterval>>();
    let handSeq = 0;

    let govStatusCalls = 0;
    const govEnforceCalls: Array<{
      dry_run?: boolean;
      force_target_mb?: number;
      evicted_hands: string[];
    }> = [];
    const observedInputs: Array<{ handId: string; kind: string; event: string }> = [];
    const observedStreams: Array<{
      handId: string;
      fps: string | null;
      quality: string | null;
      auth: string | null;
    }> = [];
    let streamClosedCount = 0;

    const toHandSummary = (hand: MockV02Hand) => ({
      hand_id: hand.handId,
      name: hand.name,
      enclave: hand.enclave,
      kind: 'browser' as const,
      engine_mode: 'full' as const,
      engine: 'chromium' as const,
      interaction_mode: hand.interactionMode,
      state: hand.state,
      url: hand.url,
      title: 'Fixture Page',
      rss_mb: hand.rssMb,
      pid: hand.pid,
      snapshot_rev: hand.rev,
      created_at: '2026-12-02T12:00:00.000Z',
      updated_at: '2026-12-02T12:00:00.000Z',
    });

    const computeGovernorSnapshot = () => {
      let usedMb = 0;
      let runningCount = 0;
      let hibernatedCount = 0;
      const runningIds: string[] = [];
      for (const h of activeHands.values()) {
        if (h.state === 'hibernated') {
          hibernatedCount += 1;
        } else {
          runningCount += 1;
          usedMb += h.rssMb;
          runningIds.push(h.handId);
        }
      }
      const utilizationPct = Number(((usedMb / LIMIT_MB) * 100).toFixed(2));
      const overshootPct = runningCount >= 2 ? 3.5 : 0;
      const watermark: 'normal' | 'warn' | 'critical' =
        runningCount >= 2 ? 'critical' : runningCount === 1 ? 'warn' : 'normal';
      return {
        watermark,
        used_mb: usedMb,
        limit_mb: LIMIT_MB,
        utilization_pct: utilizationPct,
        overshoot_pct: overshootPct,
        active_hands: runningCount,
        hibernated_hands: hibernatedCount,
        recommended_evictions: runningIds.slice(0, Math.max(0, runningIds.length - 1)),
      };
    };

    const handleHttpV02 = async (req: Request, url: URL): Promise<Response> => {
      const wrap = <T>(data: T, status = 200) =>
        new Response(
          JSON.stringify({
            ok: true,
            data,
            error: null,
            meta: { request_id: 'req_mock_v02' },
          }),
          { status, headers: { 'content-type': 'application/json' } },
        );

      if (req.method === 'GET' && url.pathname === '/v1/health') {
        const gov = computeGovernorSnapshot();
        return wrap({
          status: 'ok',
          version: '0.2.0-mvp-mock',
          pid: 9999,
          uptime_secs: 60,
          edition: 'community',
          active_hands: gov.active_hands,
          total_rss_mb: 120 + gov.used_mb,
          max_ram_mb: LIMIT_MB,
          socket_path: '/tmp/mock-v02.sock',
        });
      }

      if (req.method === 'POST' && url.pathname === '/v1/hands') {
        const body = (await req.json()) as {
          name: string;
          enclave?: string;
          url?: string;
          engine_mode?: 'full' | 'eco';
        };
        handSeq += 1;
        const handId = `h${handSeq}`;
        const hand: MockV02Hand = {
          handId,
          name: body.name,
          enclave: body.enclave ?? 'default',
          state: 'running',
          interactionMode: 'headless',
          url: body.url ?? 'about:blank',
          rssMb: 160,
          pid: 30000 + handSeq,
          rev: 1,
        };
        activeHands.set(handId, hand);
        return wrap(toHandSummary(hand), 201);
      }

      if (
        req.method === 'GET' &&
        url.pathname.startsWith('/v1/hands/') &&
        !url.pathname.slice('/v1/hands/'.length).includes('/')
      ) {
        const handId = url.pathname.slice('/v1/hands/'.length);
        const hand = activeHands.get(handId);
        if (hand) {
          return wrap(toHandSummary(hand));
        }
      }

      if (req.method === 'POST' && url.pathname.endsWith('/snapshot')) {
        const handId = url.pathname.slice('/v1/hands/'.length, -'/snapshot'.length);
        const hand = activeHands.get(handId);
        const fixture = getFixturePage('high-dom-stress');
        return wrap({
          hand_id: handId,
          rev: hand?.rev ?? 1,
          url: hand?.url ?? 'http://127.0.0.1/stress',
          title: fixture.title,
          changed: true,
          mode: 'full',
          nodes: fixture.interactiveNodes.map((n) => ({
            handle: n.handle,
            role: n.role,
            name: n.name,
            value: n.value ?? null,
            focusable: n.focusable,
          })),
          removed_handles: [],
          text: fixture.compactSnapshotText,
        });
      }

      if (req.method === 'POST' && url.pathname.endsWith('/takeover')) {
        const handId = url.pathname.slice('/v1/hands/'.length, -'/takeover'.length);
        const hand = activeHands.get(handId);
        if (hand) {
          hand.state = 'paused';
          hand.interactionMode = 'takeover';
        }
        return wrap(
          hand
            ? toHandSummary(hand)
            : {
                hand_id: handId,
                name: handId,
                enclave: 'default',
                kind: 'browser',
                engine_mode: 'full',
                engine: 'chromium',
                interaction_mode: 'takeover',
                state: 'paused',
                url: null,
                title: 'Takeover',
                rss_mb: 160,
                pid: 30001,
                snapshot_rev: 1,
                created_at: '2026-12-02T12:00:00.000Z',
                updated_at: '2026-12-02T12:00:00.000Z',
              },
        );
      }

      if (req.method === 'POST' && url.pathname.endsWith('/input')) {
        const handId = url.pathname.slice('/v1/hands/'.length, -'/input'.length);
        const body = (await req.json()) as { kind: 'pointer' | 'key'; event: string };
        observedInputs.push({ handId, kind: body.kind, event: body.event });
        return wrap({
          hand_id: handId,
          accepted: true,
          kind: body.kind,
          rtt_ms: body.kind === 'pointer' ? 2.6 : 1.9,
        });
      }

      if (req.method === 'POST' && url.pathname.endsWith('/resume')) {
        const handId = url.pathname.slice('/v1/hands/'.length, -'/resume'.length);
        const hand = activeHands.get(handId);
        if (hand) {
          hand.state = 'running';
          hand.interactionMode = 'headless';
          hand.rev += 1;
        }
        return wrap(
          hand
            ? toHandSummary(hand)
            : {
                hand_id: handId,
                name: handId,
                enclave: 'default',
                kind: 'browser',
                engine_mode: 'full',
                engine: 'chromium',
                interaction_mode: 'headless',
                state: 'running',
                url: null,
                title: 'Resumed',
                rss_mb: 160,
                pid: 30001,
                snapshot_rev: 2,
                created_at: '2026-12-02T12:00:00.000Z',
                updated_at: '2026-12-02T12:00:00.000Z',
              },
        );
      }

      if (req.method === 'DELETE' && url.pathname.startsWith('/v1/hands/')) {
        const handId = url.pathname.slice('/v1/hands/'.length);
        const hand = activeHands.get(handId);
        activeHands.delete(handId);
        return wrap({
          hand_id: handId,
          state: 'closed',
          closed: true,
          freed_rss_mb: hand?.rssMb ?? 0,
        });
      }

      if (req.method === 'GET' && url.pathname === '/v1/governor/status') {
        govStatusCalls += 1;
        return wrap(computeGovernorSnapshot());
      }

      if (req.method === 'POST' && url.pathname === '/v1/governor/enforce') {
        const body = (await req.json().catch(() => ({}))) as {
          dry_run?: boolean;
          force_target_mb?: number;
        };
        const dryRun = body.dry_run === true;
        const before = computeGovernorSnapshot();
        const targetMb = body.force_target_mb ?? LIMIT_MB;
        const evictedHands: string[] = [];

        if (dryRun) {
          if (before.used_mb > targetMb) {
            evictedHands.push(...before.recommended_evictions);
          }
        } else {
          let remainingMb = before.used_mb;
          for (const h of activeHands.values()) {
            if (h.state === 'hibernated') {
              continue;
            }
            if (remainingMb <= targetMb) {
              break;
            }
            remainingMb -= h.rssMb;
            h.state = 'hibernated';
            h.rssMb = 0;
            h.pid = null;
            evictedHands.push(h.handId);
          }
        }

        const after = computeGovernorSnapshot();
        govEnforceCalls.push({
          dry_run: body.dry_run,
          force_target_mb: body.force_target_mb,
          evicted_hands: evictedHands,
        });

        return wrap({
          watermark_before: before.watermark,
          watermark_after: dryRun ? before.watermark : after.watermark,
          used_mb_before: before.used_mb,
          used_mb_after: dryRun ? before.used_mb : after.used_mb,
          limit_mb: LIMIT_MB,
          overshoot_pct: dryRun ? before.overshoot_pct : after.overshoot_pct,
          evicted_hands: evictedHands,
          enforcement_ms: dryRun ? 3.2 : 14.5,
          dry_run: dryRun,
        });
      }

      return new Response(
        JSON.stringify({
          ok: false,
          data: null,
          error: { code: 'HAND_NOT_FOUND', message: `not found: ${url.pathname}`, retryable: false },
        }),
        { status: 404, headers: { 'content-type': 'application/json' } },
      );
    };

    const mockDaemon = Bun.serve<StreamWsState>({
      hostname: '127.0.0.1',
      port: 0,
      fetch(req, srv) {
        const url = new URL(req.url);

        if (
          req.method === 'GET' &&
          url.pathname.startsWith('/v1/hands/') &&
          url.pathname.endsWith('/stream')
        ) {
          const handId = decodeURIComponent(
            url.pathname.slice('/v1/hands/'.length, -'/stream'.length),
          );
          const fpsParam = url.searchParams.get('fps');
          const qualityParam = url.searchParams.get('quality');
          observedStreams.push({
            handId,
            fps: fpsParam,
            quality: qualityParam,
            auth: req.headers.get('authorization'),
          });
          const fpsNum = Number(fpsParam ?? '24');
          const upgraded = srv.upgrade<StreamWsState>(req, {
            data: {
              handId,
              fpsTarget: Number.isFinite(fpsNum) ? fpsNum : 24,
              seq: 0,
            },
          });
          if (upgraded) {
            return undefined;
          }
          return new Response('upgrade failed', { status: 400 });
        }

        return handleHttpV02(req, url);
      },
      websocket: {
        open(ws) {
          const emitFrame = () => {
            ws.data.seq += 1;
            ws.send(
              JSON.stringify({
                hand_id: ws.data.handId,
                seq: ws.data.seq,
                format: 'jpeg',
                data_base64: btoa(`live-frame-${ws.data.seq}`),
                width: 1280,
                height: 720,
                timestamp_ms: Date.now(),
                fps_target: ws.data.fpsTarget,
              }),
            );
          };
          emitFrame();
          const timer = setInterval(emitFrame, 28);
          ws.data.timer = timer;
          openTimers.add(timer);
        },
        close(ws) {
          streamClosedCount += 1;
          if (ws.data.timer !== undefined) {
            clearInterval(ws.data.timer);
            openTimers.delete(ws.data.timer);
            ws.data.timer = undefined;
          }
        },
      },
    });

    try {
      const report = await runBenchmarks({
        mode: 'daemon',
        gates: ['BG-02', 'BG-05'],
        baseUrl: `http://127.0.0.1:${mockDaemon.port}`,
        bearerToken: daemonToken,
        warmupRounds: 1,
        sampleRounds: 2,
        grid6SampleWindowMs: 400,
        grid6SampleIntervalMs: 100,
        processEnv: {},
        processCommandRunner: (command, args) => {
          if (command === 'ps' && args.includes('9999')) {
            return '  8.4\n';
          }
          return null;
        },
      });

      expect(report.mode).toBe('live-daemon');
      expect(report.gates).toHaveLength(2);
      expect(report.summary.failed).toBe(0);
      expect(report.summary.passed).toBe(2);
      expect(report.summary.overallStatus).toBe('PASS');

      // BG-02: RAM Governor status + dry-run + real multi-hand LRU eviction
      const bg02 = report.gates.find((g) => g.gateId === 'BG-02');
      expect(bg02?.status).toBe('PASS');
      expect(bg02?.metrics['governor_overshoot_pct']?.value).toBe(3.5);
      expect(bg02?.metrics['governor_overshoot_pct']?.unit).toBe('%');
      expect(bg02?.metrics['governor_overshoot_pct']?.note).toContain('evicted_hands=[');
      expect(bg02?.checks.find((c) => c.metric === 'governor_overshoot_pct')?.status).toBe('PASS');

      expect(bg02?.metrics['governor_response_ms']?.value).toBeGreaterThanOrEqual(13.9);
      expect(bg02?.metrics['governor_response_ms']?.value).toBeLessThan(5000);
      expect(bg02?.metrics['governor_response_ms']?.note).toContain('3.2 ms reported');
      expect(bg02?.metrics['governor_response_ms']?.note).toContain('14.5 ms reported');
      expect(bg02?.metrics['governor_response_ms']?.samples).toBe(2);
      expect(bg02?.checks.find((c) => c.metric === 'governor_response_ms')?.status).toBe('PASS');

      expect(govStatusCalls).toBeGreaterThanOrEqual(2);
      expect(govEnforceCalls).toHaveLength(2);
      expect(govEnforceCalls[0]?.dry_run).toBe(true);
      expect(govEnforceCalls[1]?.dry_run).toBe(false);
      expect(govEnforceCalls[1]?.force_target_mb).toBe(160);
      expect(govEnforceCalls[1]?.evicted_hands.length).toBeGreaterThanOrEqual(1);

      // BG-05: Live WS /v1/hands/{id}/stream FPS + POST /v1/hands/{id}/input RTT
      const bg05 = report.gates.find((g) => g.gateId === 'BG-05');
      expect(bg05?.status).toBe('PASS');
      expect(bg05?.metrics['takeover_ttff_p95_ms']?.value).toBeGreaterThanOrEqual(0);
      expect(bg05?.metrics['focus_measured_fps']?.value).toBeGreaterThanOrEqual(20);
      expect(bg05?.metrics['focus_measured_fps']?.samples).toBeGreaterThanOrEqual(8);
      expect(bg05?.metrics['focus_measured_fps']?.note).toContain('/stream');
      expect(bg05?.metrics['focus_measured_fps']?.note).toContain('1280x720');
      expect(bg05?.checks.find((c) => c.metric === 'focus_measured_fps')?.status).toBe('PASS');

      expect(bg05?.metrics['input_rtt_p95_ms']?.value).toBeGreaterThanOrEqual(0);
      expect(bg05?.metrics['input_rtt_p95_ms']?.note).toContain('POST /v1/hands/{id}/input');
      expect(bg05?.metrics['input_rtt_p95_ms']?.note).toContain('server-reported rtt_ms');
      expect(bg05?.metrics['input_rtt_p95_ms']?.note).not.toContain('/resume');
      expect(bg05?.checks.find((c) => c.metric === 'input_rtt_p95_ms')?.status).toBe('PASS');

      // grid6_desk_cpu_pct remains honestly SKIP per §4.1 Iron Rule while 6-stream sahasrad CPU% is recorded
      expect(bg05?.metrics['grid6_desk_cpu_pct']).toBeUndefined();
      expect(bg05?.checks.find((c) => c.metric === 'grid6_desk_cpu_pct')?.status).toBe('SKIP');
      expect(bg05?.metrics['grid6_daemon_stream_cpu_pct']?.value).toBe(8.4);
      expect(bg05?.metrics['grid6_daemon_stream_cpu_pct']?.unit).toBe('%');
      expect(bg05?.metrics['grid6_daemon_stream_cpu_pct']?.samples).toBeGreaterThanOrEqual(2);
      expect(bg05?.metrics['grid6_daemon_stream_cpu_pct']?.note).toContain('pid=9999');
      expect(
        bg05?.notes.some(
          (n) =>
            n.includes('grid6_desk_cpu_pct left SKIP') &&
            n.includes('sahasra-desk') &&
            n.includes('sahasrad (pid=9999)'),
        ),
      ).toBe(true);

      // Verify WS query params (3 Focus streams + 6 Grid thumbnail streams), Bearer auth, input payload variety, and cleanup
      expect(observedStreams).toHaveLength(9);
      expect(observedStreams[0]?.fps).toBe('24');
      expect(observedStreams[0]?.quality).toBe('70');
      expect(observedStreams[0]?.auth).toBe(`Bearer ${daemonToken}`);
      for (const gridStream of observedStreams.slice(3)) {
        expect(gridStream.fps).toBe('2');
        expect(gridStream.quality).toBe('50');
        expect(gridStream.auth).toBe(`Bearer ${daemonToken}`);
      }
      expect(observedInputs.length).toBe(3);
      expect(observedInputs.some((i) => i.kind === 'pointer')).toBe(true);
      expect(observedInputs.some((i) => i.kind === 'key')).toBe(true);
      expect(activeHands.size).toBe(0);

      await Bun.sleep(30);
      expect(streamClosedCount).toBeGreaterThanOrEqual(9);
    } finally {
      for (const timer of openTimers) {
        clearInterval(timer);
      }
      openTimers.clear();
      mockDaemon.stop(true);
    }
  });

  test('end-to-end daemon mode degrades BG-02 governor & BG-05 stream/input to SKIP on HTTP 404 and 0-frame WS', async () => {
    let streamMode: '404' | 'zero_frames' = '404';
    let inputAttempts = 0;
    let govStatusAttempts = 0;
    let handSeq = 0;
    const activeHands = new Set<string>();

    const handleHttpDegrade = async (req: Request, url: URL): Promise<Response> => {
      const wrap = <T>(data: T, status = 200) =>
        new Response(
          JSON.stringify({
            ok: true,
            data,
            error: null,
            meta: { request_id: 'req_mock_degrade' },
          }),
          { status, headers: { 'content-type': 'application/json' } },
        );

      if (req.method === 'GET' && url.pathname === '/v1/health') {
        return wrap({
          status: 'ok',
          version: '0.1.0-legacy',
          pid: 9999,
          uptime_secs: 15,
          edition: 'community',
          active_hands: activeHands.size,
          total_rss_mb: 120 + activeHands.size * 150,
          max_ram_mb: 2048,
          socket_path: '/tmp/mock-legacy.sock',
        });
      }

      if (req.method === 'POST' && url.pathname === '/v1/hands') {
        const body = (await req.json()) as { name: string; url?: string };
        handSeq += 1;
        const handId = `hl${handSeq}`;
        activeHands.add(handId);
        return wrap(
          {
            hand_id: handId,
            name: body.name,
            enclave: 'default',
            kind: 'browser',
            engine_mode: 'full',
            engine: 'chromium',
            interaction_mode: 'headless',
            state: 'running',
            url: body.url ?? 'about:blank',
            title: 'Legacy Page',
            rss_mb: 150,
            pid: 40000 + handSeq,
            snapshot_rev: 1,
            created_at: '2026-12-02T12:00:00.000Z',
            updated_at: '2026-12-02T12:00:00.000Z',
          },
          201,
        );
      }

      if (
        req.method === 'GET' &&
        url.pathname.startsWith('/v1/hands/') &&
        !url.pathname.slice('/v1/hands/'.length).includes('/')
      ) {
        const handId = url.pathname.slice('/v1/hands/'.length);
        return wrap({
          hand_id: handId,
          name: handId,
          enclave: 'default',
          kind: 'browser',
          engine_mode: 'full',
          engine: 'chromium',
          interaction_mode: 'headless',
          state: 'running',
          url: 'http://127.0.0.1/stress',
          title: 'Legacy Page',
          rss_mb: 150,
          pid: 40001,
          snapshot_rev: 1,
          created_at: '2026-12-02T12:00:00.000Z',
          updated_at: '2026-12-02T12:00:00.000Z',
        });
      }

      if (req.method === 'POST' && url.pathname.endsWith('/snapshot')) {
        const handId = url.pathname.slice('/v1/hands/'.length, -'/snapshot'.length);
        const fixture = getFixturePage('high-dom-stress');
        return wrap({
          hand_id: handId,
          rev: 1,
          url: 'http://127.0.0.1/stress',
          title: fixture.title,
          changed: true,
          mode: 'full',
          nodes: [],
          removed_handles: [],
          text: fixture.compactSnapshotText,
        });
      }

      if (req.method === 'POST' && url.pathname.endsWith('/takeover')) {
        const handId = url.pathname.slice('/v1/hands/'.length, -'/takeover'.length);
        return wrap({
          hand_id: handId,
          name: handId,
          enclave: 'default',
          kind: 'browser',
          engine_mode: 'full',
          engine: 'chromium',
          interaction_mode: 'takeover',
          state: 'paused',
          url: 'http://127.0.0.1/spa',
          title: 'Takeover',
          rss_mb: 150,
          pid: 40001,
          snapshot_rev: 1,
          created_at: '2026-12-02T12:00:00.000Z',
          updated_at: '2026-12-02T12:00:00.000Z',
        });
      }

      if (req.method === 'POST' && url.pathname.endsWith('/resume')) {
        const handId = url.pathname.slice('/v1/hands/'.length, -'/resume'.length);
        return wrap({
          hand_id: handId,
          name: handId,
          enclave: 'default',
          kind: 'browser',
          engine_mode: 'full',
          engine: 'chromium',
          interaction_mode: 'headless',
          state: 'running',
          url: 'http://127.0.0.1/spa',
          title: 'Resumed',
          rss_mb: 150,
          pid: 40001,
          snapshot_rev: 2,
          created_at: '2026-12-02T12:00:00.000Z',
          updated_at: '2026-12-02T12:00:00.000Z',
        });
      }

      if (req.method === 'DELETE' && url.pathname.startsWith('/v1/hands/')) {
        const handId = url.pathname.slice('/v1/hands/'.length);
        activeHands.delete(handId);
        return wrap({ hand_id: handId, state: 'closed', closed: true, freed_rss_mb: 150 });
      }

      if (req.method === 'POST' && url.pathname.endsWith('/input')) {
        inputAttempts += 1;
      }
      if (url.pathname.startsWith('/v1/governor/')) {
        govStatusAttempts += 1;
      }

      return new Response(
        JSON.stringify({
          ok: false,
          data: null,
          error: { code: 'HAND_NOT_FOUND', message: `not implemented: ${url.pathname}`, retryable: false },
        }),
        { status: 404, headers: { 'content-type': 'application/json' } },
      );
    };

    const mockDaemon = Bun.serve({
      hostname: '127.0.0.1',
      port: 0,
      fetch(req, srv) {
        const url = new URL(req.url);

        if (
          req.method === 'GET' &&
          url.pathname.startsWith('/v1/hands/') &&
          url.pathname.endsWith('/stream')
        ) {
          if (streamMode === 'zero_frames') {
            if (srv.upgrade(req)) {
              return undefined;
            }
          }
          return new Response(
            JSON.stringify({
              ok: false,
              data: null,
              error: { code: 'HAND_NOT_FOUND', message: 'stream not supported', retryable: false },
            }),
            { status: 404, headers: { 'content-type': 'application/json' } },
          );
        }

        return handleHttpDegrade(req, url);
      },
      websocket: {
        open() {
          // Intentionally emit 0 frames in zero_frames mode to test §4.1 Iron Rule SKIP behavior.
        },
      },
    });

    try {
      // Sub-case 1: /v1/governor/*, /input, and /stream all return HTTP 404
      streamMode = '404';
      const report404 = await runBenchmarks({
        mode: 'daemon',
        gates: ['BG-02', 'BG-05'],
        baseUrl: `http://127.0.0.1:${mockDaemon.port}`,
        warmupRounds: 1,
        sampleRounds: 2,
        processEnv: {},
        processCommandRunner: () => null,
      });

      const bg02 = report404.gates.find((g) => g.gateId === 'BG-02');
      expect(bg02?.status).toBe('PASS');
      expect(bg02?.metrics['single_hand_delta_rss_mb']?.value).toBe(150);
      expect(bg02?.metrics['governor_overshoot_pct']).toBeUndefined();
      expect(bg02?.metrics['governor_response_ms']).toBeUndefined();
      expect(bg02?.checks.find((c) => c.metric === 'governor_overshoot_pct')?.status).toBe('SKIP');
      expect(bg02?.checks.find((c) => c.metric === 'governor_response_ms')?.status).toBe('SKIP');
      expect(bg02?.notes.some((n) => n.includes('/v1/governor/*') && n.includes('404'))).toBe(true);
      expect(govStatusAttempts).toBe(1);

      const bg05 = report404.gates.find((g) => g.gateId === 'BG-05');
      expect(bg05?.status).toBe('SKIP');
      expect(bg05?.metrics['focus_measured_fps']).toBeUndefined();
      expect(bg05?.checks.find((c) => c.metric === 'focus_measured_fps')?.status).toBe('SKIP');
      expect(bg05?.notes.some((n) => n.includes('focus_measured_fps left SKIP'))).toBe(true);
      expect(bg05?.metrics['input_rtt_p95_ms']).toBeUndefined();
      expect(bg05?.metrics['takeover_ttff_p95_ms']).toBeUndefined();
      expect(bg05?.notes.some(n => n.includes('input returned HTTP 404'))).toBe(true);
      // After the first 404 on /input, probing is disabled for remaining rounds.
      expect(inputAttempts).toBe(1);
      expect(activeHands.size).toBe(0);

      // Sub-case 2: /stream upgrades cleanly to WS but emits 0 frames during the 500ms window
      streamMode = 'zero_frames';
      const reportZeroFrames = await runBenchmarks({
        mode: 'daemon',
        gates: ['BG-05'],
        baseUrl: `http://127.0.0.1:${mockDaemon.port}`,
        warmupRounds: 0,
        sampleRounds: 1,
        grid6SampleWindowMs: 250,
        grid6SampleIntervalMs: 80,
        processEnv: {},
        processCommandRunner: () => null,
      });

      const bg05Zero = reportZeroFrames.gates.find((g) => g.gateId === 'BG-05');
      expect(bg05Zero?.status).toBe('SKIP');
      expect(bg05Zero?.metrics['focus_measured_fps']).toBeUndefined();
      expect(bg05Zero?.checks.find((c) => c.metric === 'focus_measured_fps')?.status).toBe('SKIP');
      expect(bg05Zero?.metrics['grid6_desk_cpu_pct']).toBeUndefined();
      expect(bg05Zero?.checks.find((c) => c.metric === 'grid6_desk_cpu_pct')?.status).toBe('SKIP');
      expect(bg05Zero?.metrics['grid6_daemon_stream_cpu_pct']).toBeUndefined();
      expect(bg05Zero?.notes.some((n) => n.includes('yielded 0 frames'))).toBe(true);
      expect(activeHands.size).toBe(0);
    } finally {
      mockDaemon.stop(true);
    }
  });
});

describe('BG-05 Process CPU Sampling & 6-Hand Grid Probe', () => {
  test('parsePsCpuOutput and sampleProcessCpuPct handle macOS/Linux formats and invalid inputs cleanly', () => {
    expect(parsePsCpuOutput(' 0.0\n')).toBe(0);
    expect(parsePsCpuOutput(' 12.4\n')).toBe(12.4);
    expect(parsePsCpuOutput(' 42.7 \n')).toBe(42.7);
    expect(parsePsCpuOutput('118.5\n')).toBe(118.5);
    expect(parsePsCpuOutput('%CPU\n 15.2\n')).toBe(15.2);
    expect(parsePsCpuOutput('  CPU \r\n  3.25 \r\n')).toBe(3.25);
    expect(parsePsCpuOutput('14,5\n')).toBe(14.5);

    expect(parsePsCpuOutput('')).toBeNull();
    expect(parsePsCpuOutput('   \n\t ')).toBeNull();
    expect(parsePsCpuOutput('%CPU\n')).toBeNull();
    expect(parsePsCpuOutput('NaN')).toBeNull();
    expect(parsePsCpuOutput('Infinity')).toBeNull();
    expect(parsePsCpuOutput('-4.2\n')).toBeNull();
    expect(parsePsCpuOutput('ps: illegal option\n')).toBeNull();

    const calls: Array<{ command: string; args: readonly string[] }> = [];
    const runner: ProcessCommandRunner = (command, args) => {
      calls.push({ command, args });
      return ' 19.8 \n';
    };
    expect(sampleProcessCpuPct(4321, runner)).toBe(19.8);
    expect(calls).toEqual([{ command: 'ps', args: ['-o', '%cpu=', '-p', '4321'] }]);

    expect(sampleProcessCpuPct(0, runner)).toBeNull();
    expect(sampleProcessCpuPct(-7, runner)).toBeNull();
    expect(sampleProcessCpuPct(1.5, runner)).toBeNull();
    expect(sampleProcessCpuPct(Number.NaN, runner)).toBeNull();
    expect(sampleProcessCpuPct(4321, () => null)).toBeNull();
  });

  test('discoverRunningDeskPid, discoverDaemonPidFromProcessList, and resolveDaemonPid obey precedence rules', () => {
    const pgrepCalls: string[] = [];
    const deskRunner: ProcessCommandRunner = (command, args) => {
      pgrepCalls.push(`${command} ${args.join(' ')}`);
      if (command === 'pgrep' && args[0] === '-x' && args[1] === 'sahasra-desk') {
        return ' 8123 \n 8124 \n';
      }
      if (command === 'pgrep' && args[0] === '-x' && args[1] === 'sahasrad') {
        return '9001\n';
      }
      return null;
    };

    // SAHASRA_BENCH_DESK_PID short-circuits without calling pgrep
    expect(
      discoverRunningDeskPid({
        env: { SAHASRA_BENCH_DESK_PID: ' 55123 ' },
        commandRunner: deskRunner,
      }),
    ).toBe(55123);
    expect(pgrepCalls).toHaveLength(0);

    // Invalid env falls back to pgrep -x sahasra-desk
    expect(
      discoverRunningDeskPid({
        env: { SAHASRA_BENCH_DESK_PID: 'not-a-pid' },
        commandRunner: deskRunner,
      }),
    ).toBe(8123);
    expect(pgrepCalls).toEqual(['pgrep -x sahasra-desk']);

    // Falls back to "Sahasra Desk" on macOS bundle binary name if sahasra-desk misses
    const bundleCalls: string[] = [];
    const bundleRunner: ProcessCommandRunner = (command, args) => {
      bundleCalls.push(`${command} ${args.join(' ')}`);
      if (command === 'pgrep' && args[0] === '-x' && args[1] === 'Sahasra Desk') {
        return '6042\n';
      }
      return null;
    };
    expect(discoverRunningDeskPid({ env: {}, commandRunner: bundleRunner })).toBe(6042);
    expect(bundleCalls).toEqual(['pgrep -x sahasra-desk', 'pgrep -x Sahasra Desk']);
    expect(discoverRunningDeskPid({ env: {}, commandRunner: () => null })).toBeNull();

    // Daemon PID discovery & resolution order: SAHASRA_BENCH_DAEMON_PID > healthPid > pgrep sahasrad
    expect(discoverDaemonPidFromProcessList(deskRunner)).toBe(9001);
    expect(
      resolveDaemonPid(4200, {
        env: { SAHASRA_BENCH_DAEMON_PID: '7771' },
        commandRunner: deskRunner,
      }),
    ).toBe(7771);
    expect(resolveDaemonPid(4200, { env: {}, commandRunner: deskRunner })).toBe(4200);
    expect(resolveDaemonPid(0, { env: {}, commandRunner: deskRunner })).toBe(9001);
    expect(resolveDaemonPid(null, { env: {}, commandRunner: () => null })).toBeNull();
  });

  test('sampleDualProcessCpuWindow aggregates CPU samples and evaluateGate(BG-05) yields 0 FAIL whether desk is sampled or SKIP', async () => {
    const daemonOutputs = [' 12.0\n', ' 18.0\n', ' 24.0\n'];
    const deskOutputs = [' 10.5\n', ' 14.5\n', ' 20.0\n'];
    let daemonIdx = 0;
    let deskIdx = 0;

    const runner: ProcessCommandRunner = (command, args) => {
      if (command !== 'ps') {
        return null;
      }
      const pidArg = args[args.length - 1];
      if (pidArg === '9001') {
        const out = daemonOutputs[daemonIdx] ?? null;
        daemonIdx += 1;
        return out;
      }
      if (pidArg === '9002') {
        const out = deskOutputs[deskIdx] ?? null;
        deskIdx += 1;
        return out;
      }
      return null;
    };

    const cpuWindow = await sampleDualProcessCpuWindow({
      daemonPid: 9001,
      deskPid: 9002,
      windowMs: 300,
      intervalMs: 100,
      commandRunner: runner,
      sleep: async () => {},
    });

    expect(cpuWindow.ticks).toBe(3);
    expect(cpuWindow.daemon?.pid).toBe(9001);
    expect(cpuWindow.daemon?.samples).toEqual([12, 18, 24]);
    expect(cpuWindow.daemon?.meanPct).toBe(18);
    expect(cpuWindow.desk?.pid).toBe(9002);
    expect(cpuWindow.desk?.samples).toEqual([10.5, 14.5, 20]);
    expect(cpuWindow.desk?.meanPct).toBe(15);
    expect(cpuWindow.desk?.summary.p50).toBe(14.5);
    expect(cpuWindow.desk?.summary.p95).toBeCloseTo(19.45, 6);

    expect(aggregateProcessCpuSamples(9001, [])).toBeNull();

    const baseMetrics = {
      takeover_ttff_p95_ms: { metric: 'takeover_ttff_p95_ms', value: 120, unit: 'ms' },
      focus_measured_fps: { metric: 'focus_measured_fps', value: 24, unit: 'fps' },
      input_rtt_p95_ms: { metric: 'input_rtt_p95_ms', value: 25, unit: 'ms' },
      grid6_daemon_stream_cpu_pct: {
        metric: 'grid6_daemon_stream_cpu_pct',
        value: Number(cpuWindow.daemon!.meanPct.toFixed(2)),
        unit: '%',
        samples: cpuWindow.daemon!.samples.length,
      },
    };

    // Case 1: grid6_desk_cpu_pct sampled and present alongside extra daemon CPU metric -> PASS, 0 FAIL
    const withDesk = evaluateGate('BG-05', {
      ...baseMetrics,
      grid6_desk_cpu_pct: {
        metric: 'grid6_desk_cpu_pct',
        value: Number(cpuWindow.desk!.meanPct.toFixed(2)),
        unit: '%',
        samples: cpuWindow.desk!.samples.length,
      },
    });
    expect(withDesk.status).toBe('PASS');
    expect(withDesk.checks.filter((c) => c.status === 'FAIL')).toHaveLength(0);
    expect(withDesk.checks.find((c) => c.metric === 'grid6_desk_cpu_pct')?.status).toBe('PASS');
    expect(withDesk.metrics['grid6_daemon_stream_cpu_pct']?.value).toBe(18);

    // Case 2: grid6_desk_cpu_pct honestly SKIP while daemon CPU metric is present -> PASS, 0 FAIL
    const withoutDesk = evaluateGate('BG-05', baseMetrics);
    expect(withoutDesk.status).toBe('PASS');
    expect(withoutDesk.checks.filter((c) => c.status === 'FAIL')).toHaveLength(0);
    expect(withoutDesk.checks.find((c) => c.metric === 'grid6_desk_cpu_pct')?.status).toBe('SKIP');
    expect(withoutDesk.metrics['grid6_daemon_stream_cpu_pct']?.value).toBe(18);
  });

  test('BG-05 keeps PID-only measurements separate from rendering and counts matching streams', async () => {
    interface MockGridHand {
      handId: string;
      name: string;
      url: string;
    }
    interface GridWsData {
      handId: string;
      fpsTarget: number;
      seq: number;
      timer?: ReturnType<typeof setInterval>;
    }

    let maxConcurrentHands = 8;
    let partial = false;
    const activeHands = new Map<string, MockGridHand>();
    const openTimers = new Set<ReturnType<typeof setInterval>>();
    const streamSubscriptions: Array<{ handId: string; fps: string | null; quality: string | null }> =
      [];
    let handSeq = 0;

    const mockDaemon = Bun.serve<GridWsData>({
      hostname: '127.0.0.1',
      port: 0,
      async fetch(req, srv) {
        const url = new URL(req.url);
        const wrap = <T>(data: T, status = 200) =>
          new Response(
            JSON.stringify({
              ok: true,
              data,
              error: null,
              meta: { request_id: 'req_mock_grid6' },
            }),
            { status, headers: { 'content-type': 'application/json' } },
          );

        if (
          req.method === 'GET' &&
          url.pathname.startsWith('/v1/hands/') &&
          url.pathname.endsWith('/stream')
        ) {
          const handId = decodeURIComponent(
            url.pathname.slice('/v1/hands/'.length, -'/stream'.length),
          );
          const fpsParam = url.searchParams.get('fps');
          const qualityParam = url.searchParams.get('quality');
          streamSubscriptions.push({ handId, fps: fpsParam, quality: qualityParam });
          const fpsNum = Number(fpsParam ?? '2');
          const upgraded = srv.upgrade<GridWsData>(req, {
            data: {
              handId,
              fpsTarget: Number.isFinite(fpsNum) ? fpsNum : 2,
              seq: 0,
            },
          });
          if (upgraded) {
            return undefined;
          }
          return new Response('upgrade failed', { status: 400 });
        }

        if (req.method === 'GET' && url.pathname === '/v1/health') {
          return wrap({
            status: 'ok',
            version: '1.3.0-mock',
            pid: 9999,
            uptime_secs: 90,
            edition: 'community',
            active_hands: activeHands.size,
            total_rss_mb: 120 + activeHands.size * 120,
            max_ram_mb: 4096,
            socket_path: '/tmp/mock-grid6.sock',
          });
        }

        if (req.method === 'POST' && url.pathname === '/v1/hands') {
          if (activeHands.size >= maxConcurrentHands) {
            return new Response(
              JSON.stringify({
                ok: false,
                data: null,
                error: {
                  code: 'RAM_BUDGET_EXCEEDED',
                  message: `max_concurrent_hands (${maxConcurrentHands}) reached`,
                  retryable: true,
                },
              }),
              { status: 429, headers: { 'content-type': 'application/json' } },
            );
          }
          const body = (await req.json()) as { name: string; url?: string };
          handSeq += 1;
          const handId = `hg${handSeq}`;
          const hand: MockGridHand = {
            handId,
            name: body.name,
            url: body.url ?? 'about:blank',
          };
          activeHands.set(handId, hand);
          return wrap(
            {
              hand_id: handId,
              name: hand.name,
              enclave: 'default',
              kind: 'browser',
              engine_mode: 'full',
              engine: 'chromium',
              interaction_mode: 'headless',
              state: 'running',
              url: hand.url,
              title: 'Fixture Page',
              rss_mb: 120,
              pid: 50000 + handSeq,
              snapshot_rev: 1,
              created_at: '2026-12-05T10:00:00.000Z',
              updated_at: '2026-12-05T10:00:00.000Z',
            },
            201,
          );
        }

        if (req.method === 'POST' && url.pathname.endsWith('/navigate')) {
          const handId = url.pathname.slice('/v1/hands/'.length, -'/navigate'.length);
          const body = (await req.json()) as { url: string };
          const hand = activeHands.get(handId);
          if (hand) {
            hand.url = body.url;
          }
          return wrap({
            hand_id: handId,
            applied: 1,
            url: body.url,
            snapshot_rev: 2,
          });
        }

        if (req.method === 'POST' && url.pathname.endsWith('/takeover')) {
          const handId = url.pathname.slice('/v1/hands/'.length, -'/takeover'.length);
          return wrap({
            hand_id: handId,
            name: handId,
            enclave: 'default',
            kind: 'browser',
            engine_mode: 'full',
            engine: 'chromium',
            interaction_mode: 'takeover',
            state: 'paused',
            url: activeHands.get(handId)?.url ?? null,
            title: 'Takeover',
            rss_mb: 120,
            pid: 50001,
            snapshot_rev: 1,
            created_at: '2026-12-05T10:00:00.000Z',
            updated_at: '2026-12-05T10:00:00.000Z',
          });
        }

        if (req.method === 'POST' && url.pathname.endsWith('/input')) {
          const handId = url.pathname.slice('/v1/hands/'.length, -'/input'.length);
          const body = (await req.json()) as { kind: 'pointer' | 'key' };
          return wrap({ hand_id: handId, accepted: true, kind: body.kind, rtt_ms: 2.1 });
        }

        if (req.method === 'POST' && url.pathname.endsWith('/resume')) {
          const handId = url.pathname.slice('/v1/hands/'.length, -'/resume'.length);
          return wrap({
            hand_id: handId,
            name: handId,
            enclave: 'default',
            kind: 'browser',
            engine_mode: 'full',
            engine: 'chromium',
            interaction_mode: 'headless',
            state: 'running',
            url: activeHands.get(handId)?.url ?? null,
            title: 'Resumed',
            rss_mb: 120,
            pid: 50001,
            snapshot_rev: 2,
            created_at: '2026-12-05T10:00:00.000Z',
            updated_at: '2026-12-05T10:00:00.000Z',
          });
        }

        if (req.method === 'DELETE' && url.pathname.startsWith('/v1/hands/')) {
          const handId = url.pathname.slice('/v1/hands/'.length);
          activeHands.delete(handId);
          return wrap({ hand_id: handId, state: 'closed', closed: true, freed_rss_mb: 120 });
        }

        return new Response(
          JSON.stringify({
            ok: false,
            data: null,
            error: { code: 'HAND_NOT_FOUND', message: `not found: ${url.pathname}`, retryable: false },
          }),
          { status: 404, headers: { 'content-type': 'application/json' } },
        );
      },
      websocket: {
        open(ws) {
          const gridIndex = streamSubscriptions.findIndex((s) => s.handId === ws.data.handId) - 1;
          // Keep the focus stream and one grid feed valid. Mix wrong Hand,
          // empty payload, invalid dimensions, silence and early closure.
          if (partial && gridIndex === 4) return;
          if (partial && gridIndex === 5) { ws.close(); return; }
          const emitFrame = () => {
            ws.data.seq += 1;
            ws.send(
              JSON.stringify({
                hand_id: partial && gridIndex === 1 ? 'unrelated' : ws.data.handId,
                seq: ws.data.seq,
                format: 'jpeg',
                data_base64: partial && gridIndex === 2 ? '' : btoa(`grid-frame-${ws.data.seq}`),
                width: partial && gridIndex === 3 ? 0 : 640,
                height: 360,
                timestamp_ms: Date.now(),
                fps_target: ws.data.fpsTarget,
              }),
            );
          };
          emitFrame();
          const timer = setInterval(emitFrame, 20);
          ws.data.timer = timer;
          openTimers.add(timer);
        },
        close(ws) {
          if (ws.data.timer !== undefined) {
            clearInterval(ws.data.timer);
            openTimers.delete(ws.data.timer);
            ws.data.timer = undefined;
          }
        },
      },
    });

    const mockRunner: ProcessCommandRunner = (command, args) => {
      if (command === 'pgrep' && args[0] === '-x' && args[1] === 'sahasra-desk') {
        return '7777\n';
      }
      if (command === 'ps' && args[args.length - 1] === '9999') {
        return ' 11.2\n';
      }
      if (command === 'ps' && args[args.length - 1] === '7777') {
        return ' 16.4\n';
      }
      return null;
    };

    try {
      // Discovery by process name does not establish which grid a window displays.
      const reportWithDesk = await runBenchmarks({
        mode: 'daemon',
        gates: ['BG-05'],
        baseUrl: `http://127.0.0.1:${mockDaemon.port}`,
        warmupRounds: 0,
        sampleRounds: 1,
        grid6SampleWindowMs: 350,
        grid6SampleIntervalMs: 80,
        processEnv: {},
        processCommandRunner: mockRunner,
      });

      const bg05WithDesk = reportWithDesk.gates[0]!;
      expect(bg05WithDesk.status).toBe('PASS');
      expect(bg05WithDesk.checks.filter((c) => c.status === 'FAIL')).toHaveLength(0);
      expect(bg05WithDesk.metrics['grid6_desk_cpu_pct']).toBeUndefined();
      expect(bg05WithDesk.checks.find((c) => c.metric === 'grid6_desk_cpu_pct')?.status).toBe('SKIP');
      expect(bg05WithDesk.metrics['desk_candidate_cpu_pct']).toMatchObject({ value: 16.4, unit: '%' });
      expect(bg05WithDesk.metrics['desk_candidate_cpu_pct']?.samples).toBeGreaterThanOrEqual(2);
      expect(bg05WithDesk.metrics['desk_candidate_cpu_pct']?.note).toContain('pid=7777');
      expect(bg05WithDesk.metrics['grid6_daemon_stream_cpu_pct']?.value).toBe(11.2);
      expect(bg05WithDesk.metrics['grid6_streams_with_frames']?.value).toBe(6);
      expect(bg05WithDesk.notes.some((n) => n.includes('6/6') && n.includes('rendering unverified'))).toBe(true);
      expect(activeHands.size).toBe(0);

      const gridStreams = streamSubscriptions.slice(1);
      expect(gridStreams).toHaveLength(6);
      expect(new Set(gridStreams.map((s) => s.handId)).size).toBe(6);
      for (const s of gridStreams) {
        expect(s.fps).toBe('2');
        expect(s.quality).toBe('50');
      }

      // The explicit override can name an idle process or the daemon itself.
      partial = true;
      for (const deskPid of ['7777', '9999']) {
        streamSubscriptions.length = 0;
        const report = await runBenchmarks({
          mode: 'daemon', gates: ['BG-05'], baseUrl: `http://127.0.0.1:${mockDaemon.port}`,
          warmupRounds: 0, sampleRounds: 1,
          grid6SampleWindowMs: 300, grid6SampleIntervalMs: 80,
          processEnv: { SAHASRA_BENCH_DESK_PID: deskPid }, processCommandRunner: mockRunner,
        });
        const gate = report.gates[0]!;
        expect(gate.metrics['grid6_desk_cpu_pct']).toBeUndefined();
        expect(gate.checks.find(c => c.metric === 'grid6_desk_cpu_pct')?.status).toBe('SKIP');
        expect(gate.metrics['desk_candidate_cpu_pct']?.value).toBe(deskPid === '7777' ? 16.4 : undefined);
        expect(gate.metrics['grid6_streams_with_frames']?.value).toBe(1);
        expect(gate.metrics['grid6_daemon_stream_cpu_pct']?.note).toContain('1/6');
        expect(gate.notes.some(n => n.includes('1/6') && n.includes('early close'))).toBe(true);
        expect(activeHands.size).toBe(0);
      }
      partial = false;

      // An edition cap must preserve the actual number of Hands.
      streamSubscriptions.length = 0;
      maxConcurrentHands = 3;
      const reportCapped = await runBenchmarks({
        mode: 'daemon',
        gates: ['BG-05'],
        baseUrl: `http://127.0.0.1:${mockDaemon.port}`,
        warmupRounds: 0,
        sampleRounds: 1,
        grid6SampleWindowMs: 300,
        grid6SampleIntervalMs: 80,
        processEnv: {},
        processCommandRunner: mockRunner,
      });

      const bg05Capped = reportCapped.gates[0]!;
      expect(bg05Capped.status).toBe('PASS');
      expect(bg05Capped.checks.filter((c) => c.status === 'FAIL')).toHaveLength(0);
      expect(bg05Capped.metrics['grid6_desk_cpu_pct']).toBeUndefined();
      expect(bg05Capped.checks.find((c) => c.metric === 'grid6_desk_cpu_pct')?.status).toBe('SKIP');
      expect(bg05Capped.metrics['grid6_daemon_stream_cpu_pct']?.value).toBe(11.2);
      expect(bg05Capped.metrics['grid6_daemon_stream_cpu_pct']?.note).toContain('3/6 hands');
      expect(
        bg05Capped.notes.some(
          (n) => n.includes('grid6_desk_cpu_pct left SKIP') && n.includes('3/6'),
        ),
      ).toBe(true);
      expect(activeHands.size).toBe(0);
    } finally {
      for (const timer of openTimers) {
        clearInterval(timer);
      }
      openTimers.clear();
      mockDaemon.stop(true);
    }
  });
});

function bg08Schedule(
  req: CreateScheduleRequest,
  state: ScheduleTaskSummary['state'] = 'waiting_human_payment',
): ScheduleTaskSummary {
  return {
    schedule_id: req.name,
    name: req.name,
    enclave: 'default',
    url: req.url,
    state,
    trigger: req.trigger,
    handoff_mode: 'wait_for_human_payment',
    hand_id: `hand-${req.name}`,
    checkout_url: `${req.url}#checkout`,
    trigger_dispatch_latency_us: req.execution_profile === 'hybrid_protocol' ? 420 : 68_500,
    attempts: 1,
    notify_desktop: false,
    created_at: '2026-12-03T08:00:00Z',
    updated_at: '2026-12-03T08:00:00Z',
  };
}

function mockBg08Client(overrides: Partial<Parameters<typeof runLiveBg08>[0]> = {}) {
  const cancelled: string[] = [];
  const deleted: string[] = [];
  const client: Parameters<typeof runLiveBg08>[0] = {
    async createSchedule(req) { return bg08Schedule(req); },
    async getSchedule() { throw new Error('unexpected schedule poll'); },
    async triggerSchedule() { throw new Error('unexpected schedule trigger'); },
    async cancelSchedule(id) {
      cancelled.push(id);
      return { cancelled: true, schedule_id: id };
    },
    async deleteHand(id) {
      deleted.push(id);
      return { hand_id: id, closed: true };
    },
    async runScript() {
      throw new SahasraApiError({ code: 'HAND_NOT_FOUND', message: 'missing endpoint', httpStatus: 404 });
    },
    ...overrides,
  };
  return { client, cancelled, deleted };
}

const evaluateBg08: Parameters<typeof runLiveBg08>[3] =
  (metrics, opts) => evaluateGate('BG-08', metrics, opts);

describe('BG-08 Hybrid Protocol vs Turbo Browser Latency Gate (benchmarks/gates/bg08.ts)', () => {
  test('BG-08 mock skips a daemon without the schedules endpoint', async () => {
    const { client, cancelled, deleted } = mockBg08Client({
      async createSchedule() {
        throw new SahasraApiError({ code: 'HAND_NOT_FOUND', message: 'missing endpoint', httpStatus: 404 });
      },
    });
    const result = await runLiveBg08(client, 1, 1, evaluateBg08);
    expect(result.status).toBe('SKIP');
    expect(result.metrics).toEqual({});
    expect(result.notes.join('\n')).toContain('does not expose /v1/schedules (HTTP 404)');
    expect(cancelled).toEqual([]);
    expect(deleted).toEqual([]);
  });

  test('BG-08 mock fails a failed warmup and cleans up every observed Hand', async () => {
    let pending: ScheduleTaskSummary | undefined;
    const { client, cancelled, deleted } = mockBg08Client({
      async createSchedule(req) {
        pending = bg08Schedule(req, 'executing');
        return pending;
      },
      async getSchedule() {
        if (!pending) throw new Error('missing mock schedule');
        return { ...pending, state: 'failed', hand_id: 'failed-hand', error: 'fixture action failed' };
      },
    });
    const result = await runLiveBg08(client, 1, 1, evaluateBg08);
    expect(result.status).toBe('FAIL');
    expect(result.notes.join('\n')).toContain('hybrid_protocol warmup round 1 (state=failed,');
    expect(result.notes.join('\n')).toContain('fixture action failed');
    expect(result.metrics).toEqual({});
    expect(cancelled).toEqual(['bg08-hybrid--1']);
    expect(deleted.sort()).toEqual(['failed-hand', 'hand-bg08-hybrid--1']);
  });

  test('BG-08 mock fails a cancelled browser sample and retains earlier measurements in the report', async () => {
    const { client, cancelled, deleted } = mockBg08Client({
      async createSchedule(req) {
        return req.name === 'bg08-turbo-browser-1'
          ? { ...bg08Schedule(req, 'cancelled'), trigger_dispatch_latency_us: 1 }
          : bg08Schedule(req);
      },
    });
    const result = await runLiveBg08(client, 0, 2, evaluateBg08);
    expect(result.status).toBe('FAIL');
    expect(result.notes.join('\n')).toContain('turbo_browser sample round 2 (state=cancelled,');
    expect(result.metrics['hybrid_trigger_p95_ms']?.samples).toBe(2);
    expect(result.metrics['browser_handoff_p95_ms']?.samples).toBe(1);
    expect(result.metrics['turbo_browser_trigger_p95_ms']?.value).toBe(68.5);
    expect(result.metrics['turbo_browser_trigger_p95_ms']?.samples).toBe(1);
    expect(result.metrics['hybrid_vs_browser_speedup_ratio']).toBeUndefined();
    expect(cancelled).toHaveLength(4);
    expect(deleted).toContain('hand-bg08-turbo-browser-1');

    const report = createBenchmarkReport({
      mode: 'live-daemon',
      gates: [evaluateGate('BG-01', {}), result],
    });
    expect(report.summary.failed).toBe(1);
    expect(report.gates).toHaveLength(2);
    expect(formatReportMarkdown(report)).toContain('turbo_browser sample round 2 (state=cancelled,');
  });

  test('BG-08 mock aborts an in-flight poll at the handoff deadline', async () => {
    let aborted = false;
    const { client, cancelled, deleted } = mockBg08Client({
      async createSchedule(req) { return bg08Schedule(req, 'executing'); },
      async getSchedule(_id, signal) {
        if (!(signal instanceof AbortSignal)) throw new Error('poll needs a deadline signal');
        return new Promise<ScheduleTaskSummary>((_resolve, reject) => {
          const onAbort = () => {
            aborted = true;
            reject(signal.reason);
          };
          if (signal.aborted) onAbort();
          else signal.addEventListener('abort', onAbort, { once: true });
        });
      },
    });
    const result = await runLiveBg08(client, 0, 1, evaluateBg08, 200);
    expect(aborted).toBe(true);
    expect(result.status).toBe('FAIL');
    expect(result.notes.join('\n')).toContain('hybrid_protocol sample round 1 (state=executing,');
    expect(result.notes.join('\n')).toContain('handoff timed out after 200 ms');
    expect(result.metrics).toEqual({});
    expect(cancelled).toEqual(['bg08-hybrid-0']);
    expect(deleted).toEqual(['hand-bg08-hybrid-0']);
  });

  test('BG-08 mock treats a later schedules 404 as a failure', async () => {
    const { client, cancelled } = mockBg08Client({
      async createSchedule(req) {
        if (req.execution_profile === 'turbo_browser') {
          throw new SahasraApiError({ code: 'HAND_NOT_FOUND', message: 'profile unavailable', httpStatus: 404 });
        }
        return bg08Schedule(req);
      },
    });
    const result = await runLiveBg08(client, 0, 1, evaluateBg08);
    expect(result.status).toBe('FAIL');
    expect(result.notes.join('\n')).toContain('turbo_browser sample round 1 (state=not_created,');
    expect(result.metrics['hybrid_trigger_p95_ms']?.samples).toBe(1);
    expect(result.metrics['browser_handoff_p95_ms']).toBeUndefined();
    expect(cancelled).toEqual(['bg08-hybrid-0']);
  });

  test('mock shop server exposes RFC Date header, ETag 304, /api/stock, /api/order checkout_url, and clock calibration', async () => {
    const shop = startBg08ShopServer({ simulatedSkewMs: 120 });
    try {
      const cal = await calibrateServerClock(shop.url, 3);
      expect(cal.samples).toBe(3);
      expect(cal.probeRttMs).toBeGreaterThan(0);
      expect(cal.serverDateHeader.length).toBeGreaterThan(0);
      // Simulated +120ms skew should reflect as positive clock offset
      expect(cal.clockOffsetMs).toBeGreaterThan(60);
      expect(cal.clockOffsetMs).toBeLessThan(220);

      // ETag conditional request returns 304
      const s1 = await fetch(`${shop.url}/api/stock`);
      expect(s1.status).toBe(200);
      const etag = s1.headers.get('etag');
      expect(etag).toBeTruthy();
      const body1 = (await s1.json()) as { in_stock: boolean; status: string };
      expect(body1.in_stock).toBe(true);
      expect(body1.status).toBe('available');

      const s2 = await fetch(`${shop.url}/api/stock`, {
        headers: { 'if-none-match': etag! },
      });
      expect(s2.status).toBe(304);
      expect(shop.stats.etag304Responses).toBe(1);

      // POST /api/order returns checkout_url & pending_human_payment
      const o1 = await fetch(`${shop.url}/api/order`, {
        method: 'POST',
        headers: { 'content-type': 'application/json' },
        body: JSON.stringify({ sku: 'SAHASRA-BG08', qty: 1 }),
      });
      expect(o1.status).toBe(201);
      const orderJson = (await o1.json()) as {
        ok: boolean;
        order_id: string;
        checkout_url: string;
        status: string;
      };
      expect(orderJson.ok).toBe(true);
      expect(orderJson.status).toBe('pending_human_payment');
      expect(orderJson.checkout_url).toContain('/checkout/pay?order_id=');

      // Checkout handoff page renders human payment review notice
      const payRes = await fetch(orderJson.checkout_url);
      expect(payRes.status).toBe(200);
      expect(await payRes.text()).toContain('waiting_human_payment');

      // Out-of-stock state rejects order with HTTP 409
      shop.setInStock(false);
      const o2 = await fetch(`${shop.url}/api/order`, {
        method: 'POST',
        headers: { 'content-type': 'application/json' },
        body: JSON.stringify({ sku: 'SAHASRA-BG08', qty: 1 }),
      });
      expect(o2.status).toBe(409);
    } finally {
      shop.stop();
    }
  });

  test('BG-08 live-daemon mode exercises hybrid_protocol, turbo_browser, and 2-step zero-browser ProtocolPipeline (/v1/hands/script/run)', async () => {
    const activeSchedules = new Map<string, Record<string, unknown>>();
    const observedProfiles: string[] = [];
    let schedSeq = 0;
    let scriptRunCount = 0;
    let supportScriptRunEndpoint = true;
    let hybridDispatchMs: number | undefined = 0;
    let hybridDispatchUs: number | undefined = 3;
    let browserDispatchUs: number | undefined = 68_543;

    const mockDaemon = Bun.serve({
      hostname: '127.0.0.1',
      port: 0,
      async fetch(req) {
        const url = new URL(req.url);
        const wrap = <T>(data: T, status = 200) =>
          new Response(
            JSON.stringify({
              ok: true,
              data,
              error: null,
              meta: { request_id: 'req_bg08_live' },
            }),
            { status, headers: { 'content-type': 'application/json' } },
          );

        if (req.method === 'GET' && url.pathname === '/v1/health') {
          return wrap({
            status: 'ok',
            version: '1.2.0-mock',
            pid: 9999,
            uptime_secs: 10,
            edition: 'community',
            active_hands: 0,
            total_rss_mb: 90,
            max_ram_mb: 2048,
            socket_path: '/tmp/mock-bg08.sock',
          });
        }

        if (req.method === 'POST' && url.pathname === '/v1/hands/script/run') {
          if (!supportScriptRunEndpoint) {
            return new Response(
              JSON.stringify({
                ok: false,
                data: null,
                error: {
                  code: 'HAND_NOT_FOUND',
                  message: 'script engine not implemented on legacy daemon',
                  retryable: false,
                },
              }),
              { status: 404, headers: { 'content-type': 'application/json' } },
            );
          }

          scriptRunCount += 1;
          const body = (await req.json()) as {
            kind?: string;
            enclave?: string;
            vars?: Record<string, string>;
            materialize_browser_on_handoff?: boolean;
            pipeline?: {
              steps?: Array<{ id: string; method?: string; url: string; body?: string }>;
            };
          };
          const steps = body.pipeline?.steps ?? [];
          expect(steps).toHaveLength(2);
          const skuVar = body.vars?.['sku'] ?? 'SAHASRA-BG08';
          const qtyVar = body.vars?.['qty'] ?? '1';

          const t0 = performance.now();
          const s1Url = steps[0]!.url.replace('{{sku}}', encodeURIComponent(skuVar));
          const s1Start = performance.now();
          const s1Res = await fetch(s1Url);
          const s1Json = (await s1Res.json()) as { sku: string; status: string };
          const s1Ms = Math.max(0.1, Number((performance.now() - s1Start).toFixed(2)));

          const s2Body = (steps[1]!.body ?? '{"sku":"{{sku}}","qty":{{qty}}}')
            .replace('{{sku}}', s1Json.sku)
            .replace('{{qty}}', qtyVar);
          const s2Start = performance.now();
          const s2Res = await fetch(steps[1]!.url, {
            method: steps[1]!.method ?? 'POST',
            headers: { 'content-type': 'application/json' },
            body: s2Body,
          });
          const s2Json = (await s2Res.json()) as { order_id: string; checkout_url: string };
          const s2Ms = Math.max(0.1, Number((performance.now() - s2Start).toFixed(2)));
          const totalLatencyMs = Math.max(0.2, Number((performance.now() - t0).toFixed(2)));

          return wrap({
            run_id: `srun_bg08_${scriptRunCount}`,
            script_name: null,
            kind: body.kind ?? 'protocol_pipeline',
            enclave: body.enclave ?? 'default',
            ok: true,
            browser_launched: body.materialize_browser_on_handoff === true,
            hand_id: null,
            takeover_token: null,
            handoff_action: 'handoff_payment',
            checkout_url: s2Json.checkout_url,
            order_id: s2Json.order_id,
            extracted_vars: {
              sku: s1Json.sku,
              stock_status: s1Json.status,
              order_id: s2Json.order_id,
              checkout_url: s2Json.checkout_url,
            },
            steps: [
              {
                step_id: steps[0]!.id,
                method: steps[0]!.method ?? 'GET',
                url: s1Url,
                status_code: s1Res.status,
                ok: s1Res.ok,
                latency_ms: s1Ms,
                extracted_keys: ['sku', 'stock_status'],
              },
              {
                step_id: steps[1]!.id,
                method: steps[1]!.method ?? 'POST',
                url: steps[1]!.url,
                status_code: s2Res.status,
                ok: s2Res.ok,
                latency_ms: s2Ms,
                extracted_keys: ['order_id', 'checkout_url'],
              },
            ],
            stdout: null,
            stderr: null,
            exit_code: 0,
            total_latency_ms: totalLatencyMs,
            error: null,
          });
        }

        if (req.method === 'POST' && url.pathname === '/v1/schedules') {
          const body = (await req.json()) as {
            name: string;
            enclave?: string;
            url: string;
            trigger: unknown;
            execution_profile?: string;
            calibrate_server_clock?: boolean;
            protocol_probe?: { url: string };
            protocol_action?: { url: string; body?: string };
          };
          schedSeq += 1;
          const scheduleId = `sched_bg08_${schedSeq}`;
          const profile = body.execution_profile ?? 'standard_browser';
          observedProfiles.push(profile);

          let checkoutUrl = `${body.url}#checkout`;
          let orderId: string | null = null;
          let probeRttMs: number | null = null;

          // Actually hit the benchmark shop server in hybrid_protocol mode to verify end-to-end loopback!
          if (profile === 'hybrid_protocol' && body.protocol_probe && body.protocol_action) {
            const p0 = performance.now();
            const probeRes = await fetch(body.protocol_probe.url);
            await probeRes.text();
            probeRttMs = Math.max(0.1, Number((performance.now() - p0).toFixed(2)));

            const actRes = await fetch(body.protocol_action.url, {
              method: 'POST',
              headers: { 'content-type': 'application/json' },
              body: body.protocol_action.body ?? '{"sku":"SAHASRA-BG08","qty":1}',
            });
            const actJson = (await actRes.json()) as { checkout_url: string; order_id: string };
            checkoutUrl = actJson.checkout_url;
            orderId = actJson.order_id;
          }

          const record: Record<string, unknown> = {
            schedule_id: scheduleId,
            name: body.name,
            enclave: body.enclave ?? 'default',
            url: body.url,
            state: 'waiting_human_payment',
            trigger: body.trigger,
            handoff_mode: 'wait_for_human_payment',
            hand_id: `h_bg08_${schedSeq}`,
            attempts: 1,
            notify_desktop: false,
            execution_profile: profile,
            clock_offset_ms: body.calibrate_server_clock ? -2.4 : null,
            probe_rtt_ms: probeRttMs,
            trigger_dispatch_latency_ms: profile === 'hybrid_protocol' ? hybridDispatchMs : 68,
            trigger_dispatch_latency_us: profile === 'hybrid_protocol' ? hybridDispatchUs : browserDispatchUs,
            checkout_url: checkoutUrl,
            order_id: orderId,
            persisted: true,
            created_at: '2026-12-03T08:00:00Z',
            updated_at: '2026-12-03T08:00:01Z',
          };
          activeSchedules.set(scheduleId, record);
          return wrap(record, 201);
        }

        if (req.method === 'GET' && url.pathname.startsWith('/v1/schedules/')) {
          const id = decodeURIComponent(url.pathname.slice('/v1/schedules/'.length));
          const record = activeSchedules.get(id);
          if (record) {
            return wrap(record);
          }
        }

        if (req.method === 'DELETE' && url.pathname.startsWith('/v1/schedules/')) {
          const id = decodeURIComponent(url.pathname.slice('/v1/schedules/'.length));
          activeSchedules.delete(id);
          return wrap({ cancelled: true, schedule_id: id });
        }

        return new Response(
          JSON.stringify({
            ok: false,
            data: null,
            error: { code: 'HAND_NOT_FOUND', message: `not found: ${url.pathname}`, retryable: false },
          }),
          { status: 404, headers: { 'content-type': 'application/json' } },
        );
      },
    });

    try {
      // 1. Live daemon supporting POST /v1/hands/script/run
      const report = await runBenchmarks({
        mode: 'daemon',
        gates: ['BG-08'],
        baseUrl: `http://127.0.0.1:${mockDaemon.port}`,
        warmupRounds: 1,
        sampleRounds: 2,
      });

      expect(report.mode).toBe('live-daemon');
      expect(report.gates).toHaveLength(1);
      const bg08 = report.gates[0]!;
      expect(bg08.gateId).toBe('BG-08');
      expect(bg08.status).toBe('PASS');
      expect(bg08.metrics['hybrid_trigger_p95_ms']?.value).toBe(0.003);
      expect(bg08.metrics['trigger_dispatch_latency_ms']?.value).toBe(0.003);
      expect(bg08.metrics['turbo_browser_trigger_p95_ms']?.value).toBe(68.543);
      expect(bg08.metrics['hybrid_vs_browser_speedup_ratio']?.value).toBe(22_847.67);
      expect(bg08.metrics['human_payment_handoff_pct']?.value).toBe(100);
      expect(bg08.metrics['clock_offset_ms']?.value).toBe(-2.4);
      expect(bg08.metrics['probe_rtt_ms']?.value).toBeGreaterThan(0);

      // Wave F 2-step zero-browser ProtocolPipeline telemetry
      expect(scriptRunCount).toBe(3); // 1 warmup + 2 measured rounds
      expect(bg08.metrics['script_pipeline_latency_ms']?.value).toBeGreaterThan(0);
      expect(bg08.metrics['script_pipeline_latency_ms']?.samples).toBe(2);
      expect(bg08.metrics['script_pipeline_browser_launched']?.value).toBe(0);
      expect(bg08.metrics['script_pipeline_browser_launched']?.note).toContain(
        'script_pipeline_browser_launched=false',
      );
      expect(bg08.metrics['script_pipeline_browser_launched']?.note).toContain('no browser launch reported');
      expect(
        bg08.notes.some(
          (n) =>
            n.includes('script_pipeline_latency_ms') &&
            n.includes('script_pipeline_browser_launched=false'),
        ),
      ).toBe(true);

      expect(observedProfiles).toContain('hybrid_protocol');
      expect(observedProfiles).toContain('turbo_browser');
      expect(activeSchedules.size).toBe(0);

      // Verify helper builds clean 2-step spec
      const helperSpec = buildBg08TwoStepPipeline('http://127.0.0.1:9999');
      expect(helperSpec.steps.map((s) => s.id)).toEqual(['check_stock', 'create_order']);

      // 2. Graceful degradation when legacy daemon returns HTTP 404 on /v1/hands/script/run
      supportScriptRunEndpoint = false;
      hybridDispatchUs = undefined;
      browserDispatchUs = undefined;
      const legacyReport = await runBenchmarks({
        mode: 'daemon',
        gates: ['BG-08'],
        baseUrl: `http://127.0.0.1:${mockDaemon.port}`,
        warmupRounds: 0,
        sampleRounds: 1,
      });
      const legacyBg08 = legacyReport.gates[0]!;
      expect(legacyBg08.status).toBe('PASS');
      expect(legacyBg08.metrics['hybrid_trigger_p95_ms']?.value).toBe(0);
      expect(legacyBg08.metrics['turbo_browser_trigger_p95_ms']?.value).toBe(68);
      expect(legacyBg08.metrics['hybrid_vs_browser_speedup_ratio']).toBeUndefined();
      expect(legacyBg08.metrics['hybrid_handoff_p95_ms']?.value).toBeGreaterThan(0);
      expect(legacyBg08.metrics['script_pipeline_latency_ms']).toBeUndefined();
      expect(legacyBg08.metrics['script_pipeline_browser_launched']).toBeUndefined();
      expect(
        legacyBg08.notes.some((n) => n.includes('/v1/hands/script/run') && n.includes('HTTP 404')),
      ).toBe(true);

      // A handoff without an observed dispatch must not substitute client time.
      hybridDispatchMs = undefined;
      const missingReport = await runBenchmarks({
        mode: 'daemon',
        gates: ['BG-08'],
        baseUrl: `http://127.0.0.1:${mockDaemon.port}`,
        warmupRounds: 0,
        sampleRounds: 1,
      });
      const missingBg08 = missingReport.gates[0]!;
      expect(missingBg08.metrics['hybrid_trigger_p95_ms']).toBeUndefined();
      expect(missingBg08.metrics['hybrid_vs_browser_speedup_ratio']).toBeUndefined();
      expect(missingBg08.metrics['hybrid_handoff_p95_ms']).toBeDefined();
    } finally {
      mockDaemon.stop(true);
    }
  });
});

describe('Head-to-head live measurement guards', () => {
  test('timed blocks preserve sample order and recompute statistics across all rounds', async () => {
    const samples = [[2, 1], [31, 4], [5, 3]];
    const run = async () => [{
      contender: 'browser', scope: 'cold', status: 'OK' as const, note: '',
      samplesMs: samples.shift() ?? [], summaryMs: null,
    }];
    const rows = await runTimedBlocks({ blocks: 3, rounds: 2 }, run);
    expect(rows[0]?.samplesMs).toEqual([2, 1, 31, 4, 5, 3]);
    expect(rows[0]?.summaryMs).toMatchObject({ count: 6, min: 1, p50: 3.5, max: 31 });
    expect(samples).toHaveLength(0);
  });

  test('rejects changes in contenders, partial timings and unverified outcomes', async () => {
    const cfg = { rounds: 1, blocks: 2 };
    const row = {
      contender: 'browser', flow: 'warm', roundTrips: 1, status: 'OK' as const,
      verifiedMutation: true, samplesMs: [4], note: '', summaryMs: null,
    };
    let i = 0;
    await expect(runTimedBlocks(cfg, async () => [{ ...row, contender: String(i++) }]))
      .rejects.toThrow('Contenders changed');
    await expect(runTimedBlocks(cfg, async () => [{ ...row, verifiedMutation: false }]))
      .rejects.toThrow('Incomplete');
    for (const samplesMs of [[], [NaN], [-1], [0, 1]]) {
      await expect(runTimedBlocks(cfg, async () => [{ ...row, samplesMs }]))
        .rejects.toThrow('Incomplete');
    }
  });

  test('reports measured host sharing only for live, distinct Hands owned by the test', () => {
    const ids = ['a', 'b', 'c', 'd', 'e'];
    const live = [22, 23, 24, 25, 26, 27];
    expect(countHandHosts(ids, [22, 22, 22, 22, 22], live)).toBe(1);
    expect(countHandHosts(ids, [22, 23, 24, 25, 26], live)).toBe(5);
    expect(countHandHosts(ids, [22, 22, 22, 23, 23], live)).toBe(2);
    for (const invalid of [27.1, undefined, '22', 42, 0]) {
      expect(() => countHandHosts(ids, [22, 22, 22, 22, invalid], live)).toThrow('PID');
    }
    expect(() => countHandHosts([...ids.slice(1), 'e'], live.slice(0, 5), live)).toThrow('distinct');
    expect(() => countHandHosts(ids, live, live)).toThrow('distinct');
  });

  test('only label native Eco on an explicit driver request and confirmation', async () => {
    const mcp = (properties: Record<string, unknown>) => ({
      async listTools() { return [{ name: 'hand_create', inputSchema: { properties } }]; },
    });
    const old = await ecoSelection(mcp({}));
    expect(old.args).toEqual({ engine: 'eco' });
    expect(old.label).toContain('unverified');
    const created = { hand_id: 'h1', engine_mode: 'eco', engine: 'lightpanda' };
    old.verify(created);
    const current = await ecoSelection(mcp({ driver: { enum: ['native_http_eco', 'lightpanda'] } }));
    expect(current.args).toEqual({ engine: 'eco', driver: 'native_http_eco' });
    current.verify({ ...created, engine: 'native_http_eco' });
    expect(() => current.verify(created)).toThrow('native HTTP Eco');
    expect(() => current.verify({ ...created, engine_mode: 'full' })).toThrow('Eco Hand');
    expect(() => old.verify({ ...created, hand_id: '' })).toThrow('Eco Hand');
    await expect(ecoSelection(mcp({ driver: { enum: ['lightpanda'] } }))).rejects.toThrow('advertise');
    await expect(ecoSelection({ async listTools() { return []; } })).rejects.toThrow('hand_create');
  });

  test('requires the right page and both state changes in timed responses', () => {
    verifyPage('Search documentation', 'http://127.0.0.1/docs');
    expect(() => verifyPage('Sahasra', 'http://127.0.0.1/docs')).toThrow();
    verifyInitial('Showing 8 of 8 hands. Live events: 0');
    verifyMutation('Showing 4 of 8 hands (filter=eco). Live events: 1');
    expect(() => verifyMutation('Showing 4 of 8 hands. Live events: 1')).toThrow();
    expect(() => verifyMutation('Showing 4 of 8 hands (filter=full). Live events: 1')).toThrow();
    expect(() => verifyMutation('Showing 4 of 8 hands (filter=ecology). Live events: 1')).toThrow();
    expect(() => verifyInitial('Showing 4 of 8 hands. Live events: 1')).toThrow();
    expect(() => verifyMutation('Showing 8 of 8 hands (filter=eco). Live events: 1')).toThrow();
    expect(() => verifyMutation('Showing 4 of 8 hands (filter=eco). Live events: 10')).toThrow();
    expect(countTokens('Example text', false)).toBeGreaterThan(0);
  });

  test('matches displayed viewport and measures decoded PNG bytes exactly', () => {
    const data = 'iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mNk+A8AAQUBAScY42YAAAAASUVORK5CYII=';
    const image = { content: [{ type: 'image', mimeType: 'image/png', data }] };
    expect(readViewport('heading "Viewport 1280x713"')).toBe('1280x713');
    expect(() => readViewport('Viewport 0x0')).toThrow();
    expect(extractImageBytes(image)).toBe(68);
    expect(pngBytes(image, '1x1')).toBe(68);
    const payload = atob(data);
    const checkPng = (raw: string) => pngBytes({
      content: [{ type: 'image', mimeType: 'image/png', data: btoa(raw) }],
    }, '1x1');
    expect(() => checkPng(payload.slice(0, 33))).toThrow('Incomplete PNG');
    expect(() => checkPng(payload.slice(0, -12))).toThrow('Incomplete PNG');
    expect(() => checkPng(payload.slice(0, 33) + payload.slice(-12))).toThrow('Incomplete PNG');
    expect(() => checkPng(payload.slice(0, 41) + '\0' + payload.slice(42))).toThrow('Invalid PNG chunk IDAT');
    expect(() => checkPng(payload + 'garbage')).toThrow('Incomplete PNG');
    expect(() => pngBytes(image, '1280x713')).toThrow();
    expect(() => pngBytes({ content: [] }, '1x1')).toThrow();
    expect(() => pngBytes({ content: [{ type: 'image', mimeType: 'image/png', data: 'QQ==' }] }, '1x1')).toThrow();
  });

  test('requires the owned active session PID for RSS', () => {
    const session = { active: true, pid: 145, runtime: { browserLaunched: true, session: 'ours' } };
    const json = JSON.stringify({ data: session });
    expect(sessionPid(json, 'ours')).toBe(145);
    expect(() => sessionPid(json, 'other')).toThrow();
    session.active = false;
    expect(() => sessionPid(JSON.stringify({ data: session }), 'ours')).toThrow();
  });

  test('an interrupted comparison identifies the block, variant and sample without retrying', async () => {
    let calls = 0;
    const fail = () => runMeasuredRounds('PNG', 1, 3, async i => {
      calls++;
      if (i === 2) throw new Error('deadline');
      return 10;
    });
    await expect(runTimedBlocks({ blocks: 4, rounds: 3 }, async () => {
      await fail();
      return [];
    })).rejects.toThrow(/block 1\/4.*PNG failed at sample 2\/3.*deadline/);
    expect(calls).toBe(3);
    await expect(runMeasuredRounds('PNG', 1, 3, async () => {
      throw new Error('unavailable');
    })).rejects.toThrow(/PNG failed at warmup 1\/1.*unavailable/);
  });

  test('MCP timeouts identify the tool and omit the call arguments', async () => {
    const mcp = McpStdioClient.spawn(['bun', '-e', 'await Bun.sleep(60000)']);
    try {
      const error = await mcp.callTool('take_snapshot', { value: 'sensitive-example' }, 20)
        .then(() => 'unexpected success', (reason: unknown) => String(reason));
      expect(error).toContain('take_snapshot');
      expect(error).toContain('timed out');
      expect(error).not.toContain('sensitive-example');
      expect(error).not.toContain('stderr=');
    } finally {
      await mcp.close();
    }
  });

  test('MCP tool-level errors cannot count as successful samples', async () => {
    const mcp = McpStdioClient.spawn(['bun', '-e',
      'for await(const line of console) {const {id}=JSON.parse(line); console.log(JSON.stringify({jsonrpc:"2.0",id,result:{isError:true,content:[{type:"text",text:"unavailable"}]}}))}',
    ]);
    try {
      await expect(mcp.callTool('example', {}, 1500)).rejects.toThrow(/unavailable/);
    } finally {
      await mcp.close();
    }
  });
});
