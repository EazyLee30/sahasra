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
  ALL_GATE_IDS,
  BENCHMARK_GATES,
  evaluateGate,
  evaluateMetricThreshold,
  GATE_LIST,
  isGateId,
  type MetricThreshold,
} from '../gates.ts';
import {
  collectEnvironment,
  createBenchmarkReport,
  formatReportJson,
  formatReportMarkdown,
  IRON_RULE_DISCLAIMERS,
} from '../reporter.ts';
import { formatCliHelp, parseCliArgs, runBenchmarks } from '../runner.ts';
import {
  estimateTokens,
  OFFLINE_TOKENIZER_LABEL,
  percentile,
  summarizeSamples,
  tokenReductionPct,
} from '../stats.ts';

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
  test('defines all 7 gates BG-01..BG-07 with exact milestones and thresholds from §4.2/§4.3', () => {
    expect(ALL_GATE_IDS).toEqual(['BG-01', 'BG-02', 'BG-03', 'BG-04', 'BG-05', 'BG-06', 'BG-07']);
    expect(GATE_LIST).toHaveLength(7);

    for (const id of ALL_GATE_IDS) {
      expect(isGateId(id)).toBe(true);
      const gate = BENCHMARK_GATES[id];
      expect(gate.id).toBe(id);
      expect(gate.docRef).toContain('docs/04-project-plan-and-roadmap.md');
      expect(gate.thresholds.length).toBeGreaterThan(0);
      expect(gate.bindingMilestones).toContain(gate.primaryMilestone);
    }

    expect(isGateId('BG-00')).toBe(false);
    expect(isGateId('BG-08')).toBe(false);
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

    expect(parseCliArgs(['--help']).help).toBe(true);
    expect(formatCliHelp()).toContain('Iron Rule Notice');

    expect(() => parseCliArgs(['--mode', 'invalid'])).toThrow();
    expect(() => parseCliArgs(['--gate', 'BG-99'])).toThrow();
    expect(() => parseCliArgs(['--rounds', '0'])).toThrow();
    expect(() => parseCliArgs(['--format', 'yaml'])).toThrow();
    expect(() => parseCliArgs(['--unknown-flag'])).toThrow();
    expect(() => parseCliArgs(['--token'])).toThrow();
  });

  test('end-to-end harness mode runs all 7 gates BG-01..BG-07 and writes JSON + Markdown reports', async () => {
    const outDir = mkdtempSync(join(tmpdir(), 'sahasra-bench-out-'));
    const outPrefix = join(outDir, 'harness-report');

    try {
      const report = await runBenchmarks({
        mode: 'harness',
        gates: 'all',
        warmupRounds: 1,
        sampleRounds: 2,
        outputPath: outPrefix,
        format: 'both',
      });

      expect(report.schemaVersion).toBe(1);
      expect(report.mode).toBe('synthetic-harness');
      expect(report.disclaimer).toBe(IRON_RULE_DISCLAIMERS['synthetic-harness']);
      expect(report.gates).toHaveLength(7);
      expect(report.gates.map((g) => g.gateId)).toEqual([...ALL_GATE_IDS]);
      expect(report.summary.failed).toBe(0);
      expect(report.summary.passed).toBe(7);
      expect(report.summary.overallStatus).toBe('PASS');

      // Check real measured BG-04 fixture compression ratios
      const bg04 = report.gates.find((g) => g.gateId === 'BG-04');
      expect(bg04).toBeDefined();
      expect(bg04?.metrics['axtree_token_reduction_pct']?.value).toBeGreaterThanOrEqual(60);
      expect(bg04?.metrics['raw_html_token_reduction_pct']?.value).toBeGreaterThanOrEqual(85);
      expect(bg04?.metrics['delta_diff_reduction_pct']?.value).toBeGreaterThanOrEqual(70);
      expect(bg04?.metrics['interactive_recall_pct']?.value).toBe(100);

      // Verify both JSON and Markdown files were written cleanly
      const jsonFile = `${outPrefix}.json`;
      const mdFile = `${outPrefix}.md`;
      expect(existsSync(jsonFile)).toBe(true);
      expect(existsSync(mdFile)).toBe(true);

      const parsedJson = JSON.parse(readFileSync(jsonFile, 'utf8')) as typeof report;
      expect(parsedJson.mode).toBe('synthetic-harness');
      expect(parsedJson.gates).toHaveLength(7);

      const mdContent = readFileSync(mdFile, 'utf8');
      expect(mdContent).toContain('> [!CAUTION]');
      expect(mdContent).toContain('BG-07');
    } finally {
      rmSync(outDir, { recursive: true, force: true });
    }
  });

  test('end-to-end daemon mode integrates with SahasraClient against a live mock HTTP sahasrad', async () => {
    const daemonToken = 'daemon-bench-token-01';
    const activeHands = new Map<string, { url: string; rev: number; state: string }>();
    let handSeq = 0;
    let authSeenCount = 0;

    const mockDaemon = Bun.serve({
      hostname: '127.0.0.1',
      port: 0,
      async fetch(req) {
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
      const report = await runBenchmarks({
        mode: 'daemon',
        gates: 'all',
        baseUrl: `http://127.0.0.1:${mockDaemon.port}`,
        bearerToken: daemonToken,
        warmupRounds: 1,
        sampleRounds: 2,
      });

      expect(report.mode).toBe('live-daemon');
      expect(report.disclaimer).toBe(IRON_RULE_DISCLAIMERS['live-daemon']);
      expect(report.gates).toHaveLength(7);
      expect(report.summary.failed).toBe(0);
      expect(report.summary.passed).toBe(5);
      expect(report.summary.skipped).toBe(2);
      expect(report.summary.overallStatus).toBe('PASS');

      // BG-03 and BG-06 gracefully SKIP in MVP daemon mode
      expect(report.gates.find((g) => g.gateId === 'BG-03')?.status).toBe('SKIP');
      expect(report.gates.find((g) => g.gateId === 'BG-06')?.status).toBe('SKIP');

      // All temporary Hands created during daemon probe were cleaned up
      expect(activeHands.size).toBe(0);
      expect(authSeenCount).toBeGreaterThan(10);
    } finally {
      mockDaemon.stop(true);
    }
  });
});
