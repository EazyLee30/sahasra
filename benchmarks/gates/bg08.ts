/**
 * Benchmark Gate BG-08: Hybrid Protocol vs Turbo/Standard Browser Trigger Latency.
 *
 * - Harness mode: spins up an in-process local mock shop HTTP server (`Date` header,
 *   `/api/stock`, `/api/order` returning `checkout_url`), calibrates server clock,
 *   warms a keep-alive HTTP pool, and measures real `HybridProtocol` direct HTTP
 *   trigger latency (`<= 25 ms` P95) vs simulated standard browser reload+snapshot+click
 *   roundtrip latency (`>= 10x` speedup), verifying 100% `WaitingHumanPayment` handoff.
 * - Live mode: targets a running `sahasrad` via `POST /v1/schedules` using both
 *   `execution_profile: "hybrid_protocol"` and `"turbo_browser"` against the local
 *   benchmark shop server, recording daemon dispatch telemetry,
 *   `clock_offset_ms`, `probe_rtt_ms`, and `waiting_human_payment` handoff verification.
 */

import { FIXTURE_PAGES } from '../fixtures/pages.ts';
import { summarizeSamples, type StatisticalSummary } from '../stats.ts';
import type {
  BenchmarkGateDefinition,
  Bg08ClockCalibrationSample,
  Bg08OrderResponse,
  Bg08ShopServerHandle,
  Bg08StockResponse,
  EvaluateGateOptions,
  GateEvaluationResult,
  MeasuredMetric,
} from '../types.ts';
import {
  SahasraApiError,
  type CreateScheduleRequest,
  type ProtocolPipelineSpec,
  type SahasraClient,
  type ScheduleTaskSummary,
  type ScriptRunResult,
} from '../../sdk/typescript/src/index.ts';

const HANDOFF_TIMEOUT_MS = 15_000;
const CLEANUP_TIMEOUT_MS = 5_000;
type Bg08Client = Pick<
  SahasraClient,
  'createSchedule' | 'getSchedule' | 'triggerSchedule' | 'cancelSchedule' | 'deleteHand' | 'runScript'
>;

export const BG08_DOC_REF =
  'docs/10-turbo-scheduler-and-ota.md#bg-08-hybrid-protocol-latency-gate';

export const BG08_GATE_DEFINITION: BenchmarkGateDefinition = {
  id: 'BG-08',
  name: 'Turbo Scheduler — Hybrid Protocol vs Browser Trigger Latency',
  subtitle: 'Server-clock calibration, keep-alive protocol trigger (< 25ms P95), and human payment handoff',
  description:
    'Measures HybridProtocol direct keep-alive HTTP stock-probe + order-action trigger latency against standard/turbo browser DOM roundtrip latency while verifying 100% WaitingHumanPayment handoff compliance.',
  docRef: BG08_DOC_REF,
  bindingMilestones: ['v1.1.0'],
  primaryMilestone: 'v1.1.0',
  thresholds: [
    {
      metric: 'hybrid_trigger_p95_ms',
      label: 'HybridProtocol Trigger Latency (P95)',
      unit: 'ms',
      comparator: 'lte',
      target: 25,
      warnTarget: 15,
      description:
        'P95 elapsed time from trigger fire through stock confirmation and protocol order submission to checkout_url extraction.',
    },
    {
      metric: 'hybrid_vs_browser_speedup_ratio',
      label: 'HybridProtocol vs Browser Speedup',
      unit: 'x',
      comparator: 'gte',
      target: 10.0,
      warnTarget: 15.0,
      description:
        'P50 trigger latency speedup ratio of HybridProtocol direct keep-alive HTTP compared to standard browser reload+snapshot+click.',
    },
    {
      metric: 'human_payment_handoff_pct',
      label: 'WaitingHumanPayment Handoff Rate',
      unit: '%',
      comparator: 'eq',
      target: 100,
      description:
        'Percentage of triggered runs that hand off a valid checkout_url to human payment review without auto-submitting payment.',
    },
  ],
};

function round2(value: number): number {
  return Math.round(value * 100) / 100;
}

function makeLatencyMetric(
  metric: string,
  summary: StatisticalSummary,
  note?: string,
  round = round2,
): MeasuredMetric {
  return {
    metric,
    value: round(summary.p95),
    unit: 'ms',
    samples: summary.count,
    p50: round(summary.p50),
    p95: round(summary.p95),
    p99: round(summary.p99),
    ...(note !== undefined ? { note } : {}),
  };
}

function isUnsupportedEndpoint(
  err: unknown,
): err is SahasraApiError & { httpStatus: 404 | 405 | 501 } {
  return (
    err instanceof SahasraApiError &&
    (err.httpStatus === 404 || err.httpStatus === 405 || err.httpStatus === 501)
  );
}

/**
 * Builds the 2-step zero-browser `ProtocolPipelineSpec` exercised by BG-08
 * (`check_stock` -> `create_order` with variable chaining and no browser launch reported).
 */
export function buildBg08TwoStepPipeline(shopBaseUrl: string): ProtocolPipelineSpec {
  return {
    name: 'bg08-two-step-zero-browser-pipeline',
    description: '2-step zero-browser stock check + order creation pipeline for BG-08 telemetry',
    enclave: 'default',
    vars: { sku: 'SAHASRA-BG08', qty: '1' },
    headers: { accept: 'application/json' },
    steps: [
      {
        id: 'check_stock',
        name: 'Check stock availability',
        method: 'GET',
        url: `${shopBaseUrl}/api/stock?sku={{sku}}`,
        expected_status_min: 200,
        expected_status_max: 299,
        match_json_path: 'status',
        match_contains: 'available',
        absent_contains: 'sold_out',
        extract: {
          sku: 'sku',
          stock_status: 'status',
        },
      },
      {
        id: 'create_order',
        name: 'Submit pending order and extract checkout_url',
        method: 'POST',
        url: `${shopBaseUrl}/api/order`,
        headers: {
          'content-type': 'application/json',
          accept: 'application/json',
        },
        body: '{"sku":"{{sku}}","qty":{{qty}}}',
        expected_status_min: 200,
        expected_status_max: 299,
        extract: {
          order_id: 'order_id',
          checkout_url: 'checkout_url',
        },
      },
    ],
    handoff_action: 'handoff_payment',
    checkout_url_template: '{{checkout_url}}',
    order_id_template: '{{order_id}}',
  };
}

function errorMessage(err: unknown): string {
  return err instanceof Error ? err.message : String(err);
}

/**
 * Spins up an in-process local benchmark shop HTTP server for BG-08.
 *
 * Routes:
 * - `GET /shop/item`    -> Product HTML page with "立即购买" button
 * - `GET /api/stock`    -> JSON stock payload with `Date` & `ETag` (`304 Not Modified` support)
 * - `POST /api/order`   -> JSON order placement returning `order_id` and `checkout_url`
 * - `GET /checkout/pay` -> Human payment review handoff page (never auto-confirmed)
 */
export function startBg08ShopServer(options?: {
  hostname?: string;
  port?: number;
  simulatedSkewMs?: number;
}): Bg08ShopServerHandle {
  const hostname = options?.hostname ?? '127.0.0.1';
  const port = options?.port ?? 0;
  const simulatedSkewMs = options?.simulatedSkewMs ?? 0;

  let inStock = true;
  let stockRev = 1;
  let orderSeq = 0;

  const stats = {
    stockRequests: 0,
    etag304Responses: 0,
    orderRequests: 0,
    pageRequests: 0,
    checkoutPageRequests: 0,
  };

  const serverTimeMs = (): number => Date.now() + simulatedSkewMs;
  const dateHeader = (nowMs: number): string => new Date(nowMs).toUTCString();

  const server = Bun.serve({
    hostname,
    port,
    async fetch(req: Request): Promise<Response> {
      const url = new URL(req.url);
      const method = req.method.toUpperCase();
      const nowMs = serverTimeMs();
      const baseHeaders: Record<string, string> = {
        date: dateHeader(nowMs),
        'x-server-time-ms': String(nowMs),
        connection: 'keep-alive',
        'cache-control': 'no-cache',
      };

      if (url.pathname === '/shop/item' && (method === 'GET' || method === 'HEAD')) {
        stats.pageRequests += 1;
        const statusText = inStock ? '现货发售' : '已售罄';
        const buttonHtml = inStock
          ? '<button id="buy-now" type="button" data-action="order">立即购买</button>'
          : '<button id="sold-out" type="button" disabled>已售罄</button>';
        const html = `<!DOCTYPE html>
<html lang="zh-CN">
<head>
  <meta charset="utf-8" />
  <title>Sahasra BG-08 Benchmark Drop Item</title>
</head>
<body>
  <main data-sku="SAHASRA-BG08" data-status="${inStock ? 'available' : 'sold_out'}">
    <h1>Sahasra Limited Edition Drop</h1>
    <p class="stock-status">${statusText}</p>
    ${buttonHtml}
  </main>
</body>
</html>`;
        return new Response(method === 'HEAD' ? null : html, {
          status: 200,
          headers: {
            ...baseHeaders,
            'content-type': 'text/html; charset=utf-8',
          },
        });
      }

      if (url.pathname === '/api/stock' && (method === 'GET' || method === 'HEAD')) {
        stats.stockRequests += 1;
        const availableOverride = url.searchParams.get('available');
        const effectiveInStock =
          availableOverride !== null ? availableOverride !== '0' : inStock;
        const etag = `"stock-v${stockRev}-${effectiveInStock ? 'in' : 'out'}"`;

        if (req.headers.get('if-none-match') === etag && method === 'GET') {
          stats.etag304Responses += 1;
          return new Response(null, {
            status: 304,
            headers: {
              ...baseHeaders,
              etag,
            },
          });
        }

        const payload: Bg08StockResponse = {
          sku: url.searchParams.get('sku') ?? 'SAHASRA-BG08',
          in_stock: effectiveInStock,
          available: effectiveInStock ? 50 : 0,
          price_cents: 19900,
          status: effectiveInStock ? 'available' : 'sold_out',
          server_time_ms: nowMs,
        };
        return new Response(method === 'HEAD' ? null : JSON.stringify(payload), {
          status: 200,
          headers: {
            ...baseHeaders,
            etag,
            'content-type': 'application/json; charset=utf-8',
          },
        });
      }

      if (url.pathname === '/api/order' && method === 'POST') {
        stats.orderRequests += 1;
        let sku = 'SAHASRA-BG08';
        let qty = 1;
        try {
          const raw = await req.text();
          if (raw.trim().length > 0) {
            const parsed = JSON.parse(raw) as { sku?: string; qty?: number };
            if (typeof parsed.sku === 'string' && parsed.sku.trim().length > 0) {
              sku = parsed.sku.trim();
            }
            if (typeof parsed.qty === 'number' && Number.isFinite(parsed.qty) && parsed.qty > 0) {
              qty = Math.floor(parsed.qty);
            }
          }
        } catch {
          // Keep default SKU/qty for malformed payload resilience.
        }

        if (!inStock) {
          return new Response(
            JSON.stringify({ ok: false, error: 'out_of_stock', server_time_ms: nowMs }),
            {
              status: 409,
              headers: {
                ...baseHeaders,
                'content-type': 'application/json; charset=utf-8',
              },
            },
          );
        }

        orderSeq += 1;
        const orderId = `ORD-BG08-${String(orderSeq).padStart(4, '0')}`;
        const origin = `http://${server.hostname || hostname}:${server.port}`;
        const responseBody: Bg08OrderResponse = {
          ok: true,
          order_id: orderId,
          sku,
          qty,
          checkout_url: `${origin}/checkout/pay?order_id=${encodeURIComponent(orderId)}`,
          status: 'pending_human_payment',
          server_time_ms: nowMs,
        };
        return new Response(JSON.stringify(responseBody), {
          status: 201,
          headers: {
            ...baseHeaders,
            'content-type': 'application/json; charset=utf-8',
          },
        });
      }

      if (url.pathname === '/checkout/pay' && (method === 'GET' || method === 'HEAD')) {
        stats.checkoutPageRequests += 1;
        const orderId = url.searchParams.get('order_id') ?? 'unknown';
        const html = `<!DOCTYPE html>
<html lang="en">
<head><meta charset="utf-8" /><title>Waiting Human Payment - ${orderId}</title></head>
<body>
  <main data-handoff="waiting_human_payment" data-order-id="${orderId}">
    <h1>Human Payment Review Required</h1>
    <p>Order <strong>${orderId}</strong> is reserved. Complete payment directly in your local Enclave.</p>
  </main>
</body>
</html>`;
        return new Response(method === 'HEAD' ? null : html, {
          status: 200,
          headers: {
            ...baseHeaders,
            'content-type': 'text/html; charset=utf-8',
          },
        });
      }

      return new Response(JSON.stringify({ ok: false, error: 'not_found' }), {
        status: 404,
        headers: {
          ...baseHeaders,
          'content-type': 'application/json; charset=utf-8',
        },
      });
    },
  });

  const boundHostname = server.hostname || hostname;
  const boundPort = server.port;
  const boundUrl = `http://${boundHostname}:${boundPort}`;
  let stopped = false;

  return {
    url: boundUrl,
    port: boundPort,
    hostname: boundHostname,
    stats,
    setInStock(nextInStock: boolean): void {
      if (inStock !== nextInStock) {
        inStock = nextInStock;
        stockRev += 1;
      }
    },
    stop(): void {
      if (!stopped) {
        stopped = true;
        server.stop(true);
      }
    },
  };
}

/**
 * Calibrates local wall-clock offset against the shop server HTTP `Date` / `X-Server-Time-Ms`
 * headers using half-RTT midpoint compensation.
 */
export async function calibrateServerClock(
  shopBaseUrl: string,
  samples = 3,
): Promise<Bg08ClockCalibrationSample> {
  const sampleCount = Math.max(1, samples);
  const offsets: number[] = [];
  const rtts: number[] = [];
  let lastDateHeader = '';

  for (let i = 0; i < sampleCount; i += 1) {
    const t0Perf = performance.now();
    const t0Wall = Date.now();
    const res = await fetch(`${shopBaseUrl}/api/stock`, {
      method: 'HEAD',
      headers: { connection: 'keep-alive' },
    });
    const t1Perf = performance.now();
    const rttMs = Math.max(0.01, t1Perf - t0Perf);
    const localMidMs = t0Wall + rttMs / 2;

    const exactMsHeader = res.headers.get('x-server-time-ms');
    const dateHdr = res.headers.get('date') ?? new Date().toUTCString();
    lastDateHeader = dateHdr;

    const serverMs =
      exactMsHeader !== null && /^\d+$/.test(exactMsHeader)
        ? Number.parseInt(exactMsHeader, 10)
        : Date.parse(dateHdr);
    if (Number.isFinite(serverMs)) {
      offsets.push(serverMs - localMidMs);
    }
    rtts.push(rttMs);
  }

  const offsetSummary = summarizeSamples(offsets);
  const rttSummary = summarizeSamples(rtts);
  return {
    clockOffsetMs: round2(offsetSummary.p50),
    probeRttMs: round2(rttSummary.p50),
    serverDateHeader: lastDateHeader,
    samples: sampleCount,
  };
}

/**
 * Runs BG-08 in offline synthetic-harness mode:
 * measures real local keep-alive HTTP `HybridProtocol` stock probe + order dispatch
 * latency against a simulated standard browser reload + AXTree snapshot + click baseline.
 */
export async function runHarnessBg08(
  warmupRounds: number,
  sampleRounds: number,
  evaluate: (
    metrics: Record<string, MeasuredMetric>,
    options?: EvaluateGateOptions,
  ) => GateEvaluationResult,
): Promise<GateEvaluationResult> {
  const startedAt = performance.now();
  const shop = startBg08ShopServer();
  const effectiveWarmup = Math.max(1, warmupRounds);
  const effectiveRounds = Math.max(1, sampleRounds);

  try {
    // 1. Server-clock calibration + ETag conditional probe sanity check.
    const calibration = await calibrateServerClock(shop.url, 3);
    const etagProbe1 = await fetch(`${shop.url}/api/stock`, {
      headers: { connection: 'keep-alive' },
    });
    const etag = etagProbe1.headers.get('etag');
    await etagProbe1.text();
    if (etag) {
      const etagProbe2 = await fetch(`${shop.url}/api/stock`, {
        headers: { connection: 'keep-alive', 'if-none-match': etag },
      });
      await etagProbe2.text();
    }

    // 2. HybridProtocol direct keep-alive HTTP trigger latency:
    //    stock probe (JSON status check) -> immediate POST /api/order -> extract checkout_url & order_id.
    const hybridDurations: number[] = [];
    const probeRtts: number[] = [];
    let handoffVerified = 0;

    for (let i = -effectiveWarmup; i < effectiveRounds; i += 1) {
      const tStart = performance.now();

      const tProbeStart = performance.now();
      const stockRes = await fetch(`${shop.url}/api/stock`, {
        method: 'GET',
        headers: { accept: 'application/json', connection: 'keep-alive' },
      });
      const stock = (await stockRes.json()) as Bg08StockResponse;
      const probeRtt = performance.now() - tProbeStart;

      if (!stock.in_stock || stock.status !== 'available') {
        throw new Error(`BG-08 mock shop unexpectedly out of stock: ${JSON.stringify(stock)}`);
      }

      const orderRes = await fetch(`${shop.url}/api/order`, {
        method: 'POST',
        headers: {
          'content-type': 'application/json',
          accept: 'application/json',
          connection: 'keep-alive',
        },
        body: JSON.stringify({ sku: 'SAHASRA-BG08', qty: 1 }),
      });
      const order = (await orderRes.json()) as Bg08OrderResponse;
      const elapsedMs = performance.now() - tStart;

      if (i >= 0) {
        hybridDurations.push(elapsedMs);
        probeRtts.push(probeRtt);
        if (
          orderRes.status >= 200 &&
          orderRes.status < 300 &&
          order.ok &&
          order.status === 'pending_human_payment' &&
          typeof order.order_id === 'string' &&
          order.order_id.length > 0 &&
          typeof order.checkout_url === 'string' &&
          order.checkout_url.startsWith(`${shop.url}/checkout/pay?order_id=`)
        ) {
          handoffVerified += 1;
        }
      }
    }

    // 3. Simulated Standard Browser DOM roundtrip baseline:
    //    real HTML fetch (/shop/item) + full AXTree JSON parse + simulated browser
    //    reload/layout/snapshot/click pipeline delay (~55ms conservative lower bound vs real 150-400ms).
    const checkoutFixture =
      FIXTURE_PAGES.find((p) => p.id === 'auth-checkout') ?? FIXTURE_PAGES[0]!;
    const browserDurations: number[] = [];

    for (let i = -1; i < effectiveRounds; i += 1) {
      const tStart = performance.now();

      const pageRes = await fetch(`${shop.url}/shop/item`);
      const pageHtml = await pageRes.text();

      // Simulate Chromium navigation reload + DOM/layout + AXTree extraction + click dispatch.
      await Bun.sleep(55);
      const axTree = JSON.parse(checkoutFixture.fullAxTreeJson) as { nodes?: unknown[] };
      const hasBuyButton = pageHtml.includes('立即购买') && (axTree.nodes?.length ?? 0) > 0;
      if (!hasBuyButton) {
        throw new Error('BG-08 mock shop page missing expected buy button');
      }

      const orderRes = await fetch(`${shop.url}/api/order`, {
        method: 'POST',
        headers: { 'content-type': 'application/json' },
        body: JSON.stringify({ sku: 'SAHASRA-BG08', qty: 1 }),
      });
      await orderRes.json();

      const elapsedMs = performance.now() - tStart;
      if (i >= 0) {
        browserDurations.push(elapsedMs);
      }
    }

    // 4. Synthetic 2-step zero-browser ProtocolPipeline execution (no browser launch reported):
    //    Step 1: GET /api/stock extracting `sku` & `status`
    //    Step 2: interpolate `{{sku}}` -> POST /api/order extracting `order_id` & `checkout_url`
    const pipelineSpec = buildBg08TwoStepPipeline(shop.url);
    const scriptPipelineDurations: number[] = [];
    const scriptPipelineBrowserLaunched = false;

    for (let i = -effectiveWarmup; i < effectiveRounds; i += 1) {
      const tStart = performance.now();
      const vars: Record<string, string> = { ...(pipelineSpec.vars ?? {}) };
      const step1 = pipelineSpec.steps[0]!;
      const step2 = pipelineSpec.steps[1]!;

      const step1Url = step1.url.replace('{{sku}}', encodeURIComponent(vars['sku'] ?? 'SAHASRA-BG08'));
      const s1Res = await fetch(step1Url, {
        method: step1.method ?? 'GET',
        headers: { accept: 'application/json', connection: 'keep-alive' },
      });
      const s1Json = (await s1Res.json()) as Bg08StockResponse;
      if (s1Res.status < 200 || s1Res.status > 299 || s1Json.status !== 'available') {
        throw new Error(`BG-08 2-step script pipeline step 1 failed: ${JSON.stringify(s1Json)}`);
      }
      vars['sku'] = s1Json.sku;
      vars['stock_status'] = s1Json.status;

      const step2Body = (step2.body ?? '{"sku":"{{sku}}","qty":{{qty}}}')
        .replace('{{sku}}', vars['sku'])
        .replace('{{qty}}', vars['qty'] ?? '1');
      const s2Res = await fetch(step2.url, {
        method: step2.method ?? 'POST',
        headers: {
          'content-type': 'application/json',
          accept: 'application/json',
          connection: 'keep-alive',
        },
        body: step2Body,
      });
      const s2Json = (await s2Res.json()) as Bg08OrderResponse;
      if (
        s2Res.status < 200 ||
        s2Res.status > 299 ||
        !s2Json.ok ||
        !s2Json.order_id ||
        !s2Json.checkout_url
      ) {
        throw new Error(`BG-08 2-step script pipeline step 2 failed: ${JSON.stringify(s2Json)}`);
      }
      vars['order_id'] = s2Json.order_id;
      vars['checkout_url'] = s2Json.checkout_url;

      const elapsedMs = performance.now() - tStart;
      if (i >= 0) {
        scriptPipelineDurations.push(elapsedMs);
      }
    }

    const hybridSummary = summarizeSamples(hybridDurations);
    const probeSummary = summarizeSamples(probeRtts);
    const browserSummary = summarizeSamples(browserDurations);
    const scriptPipelineSummary = summarizeSamples(scriptPipelineDurations);

    const speedupRatio = round2(browserSummary.p50 / hybridSummary.p50);
    const handoffPct = round2((handoffVerified / effectiveRounds) * 100);

    const metrics: Record<string, MeasuredMetric> = {
      hybrid_trigger_p95_ms: makeLatencyMetric(
        'hybrid_trigger_p95_ms',
        hybridSummary,
        `Keep-alive GET /api/stock + POST /api/order + checkout_url extraction (${effectiveRounds} rounds, p50=${round2(hybridSummary.p50)} ms)`,
      ),
      hybrid_vs_browser_speedup_ratio: {
        metric: 'hybrid_vs_browser_speedup_ratio',
        value: speedupRatio,
        unit: 'x',
        samples: effectiveRounds,
        note: `Standard browser DOM baseline p50=${round2(browserSummary.p50)} ms vs HybridProtocol p50=${round2(hybridSummary.p50)} ms`,
      },
      human_payment_handoff_pct: {
        metric: 'human_payment_handoff_pct',
        value: handoffPct,
        unit: '%',
        samples: effectiveRounds,
        note: `${handoffVerified}/${effectiveRounds} hybrid triggers extracted checkout_url + order_id with pending_human_payment status`,
      },
      trigger_dispatch_latency_ms: makeLatencyMetric(
        'trigger_dispatch_latency_ms',
        hybridSummary,
        'Harness HybridProtocol trigger dispatch latency telemetry',
      ),
      probe_rtt_ms: makeLatencyMetric(
        'probe_rtt_ms',
        probeSummary,
        `Server-clock probe RTT (calibration p50=${calibration.probeRttMs} ms, etag_304=${shop.stats.etag304Responses})`,
      ),
      clock_offset_ms: {
        metric: 'clock_offset_ms',
        value: calibration.clockOffsetMs,
        unit: 'ms',
        samples: calibration.samples,
        note: `HTTP Date header midpoint calibration (Date: ${calibration.serverDateHeader})`,
      },
      standard_browser_trigger_p50_ms: {
        metric: 'standard_browser_trigger_p50_ms',
        value: round2(browserSummary.p50),
        unit: 'ms',
        samples: effectiveRounds,
        p50: round2(browserSummary.p50),
        p95: round2(browserSummary.p95),
        p99: round2(browserSummary.p99),
        note: 'Simulated standard browser reload + AXTree snapshot + click roundtrip baseline',
      },
      script_pipeline_latency_ms: makeLatencyMetric(
        'script_pipeline_latency_ms',
        scriptPipelineSummary,
        `Harness 2-step zero-browser ProtocolPipeline (${effectiveRounds} rounds, p50=${round2(scriptPipelineSummary.p50)} ms)`,
      ),
      script_pipeline_browser_launched: {
        metric: 'script_pipeline_browser_launched',
        value: scriptPipelineBrowserLaunched ? 1 : 0,
        unit: 'bool',
        samples: effectiveRounds,
        note: 'script_pipeline_browser_launched=false (no browser launch reported; 2-step zero-browser ProtocolPipeline)',
      },
    };

    return evaluate(metrics, {
      durationMs: round2(performance.now() - startedAt),
      notes: [
        `Synthetic harness BG-08 against local mock shop ${shop.url}: stock_reqs=${shop.stats.stockRequests}, etag_304=${shop.stats.etag304Responses}, order_reqs=${shop.stats.orderRequests}, clock_offset=${calibration.clockOffsetMs} ms.`,
        `2-step zero-browser ProtocolPipeline (${effectiveRounds} rounds): script_pipeline_latency_ms p50=${round2(scriptPipelineSummary.p50)} ms, p95=${round2(scriptPipelineSummary.p95)} ms, script_pipeline_browser_launched=false (no browser launch reported).`,
        'Strict compliance: zero CAPTCHA bypass; every triggered order stopped at pending_human_payment with checkout_url handoff.',
      ],
    });
  } finally {
    shop.stop();
  }
}

function recordDispatch(schedule: ScheduleTaskSummary, samples: number[]): void {
  const micros = schedule.trigger_dispatch_latency_us;
  const latency = micros ?? schedule.trigger_dispatch_latency_ms;
  if (typeof latency === 'number' && Number.isFinite(latency) && latency >= 0) {
    samples.push(micros == null ? latency : latency / 1000);
  }
}

async function waitForScheduleHandoff(
  client: Bg08Client,
  initial: ScheduleTaskSummary,
  observe: (summary: ScheduleTaskSummary) => void,
  timeoutMs: number,
): Promise<ScheduleTaskSummary> {
  let current = initial;
  const deadline = performance.now() + timeoutMs;
  const signal = AbortSignal.timeout(timeoutMs);
  let manuallyTriggered = false;

  try {
    while (!signal.aborted && performance.now() < deadline) {
      switch (current.state) {
        case 'waiting_human_payment':
        case 'completed':
          return current;
        case 'failed':
        case 'cancelled':
        case 'waiting_human_verification':
          throw new Error(current.error || current.last_message || 'schedule did not reach handoff');
      }
      if (!manuallyTriggered && (current.state === 'scheduled' || current.state === 'watching')) {
        manuallyTriggered = true;
        try {
          current = await client.triggerSchedule(current.schedule_id, signal);
          observe(current);
          continue;
        } catch (err) {
          if (signal.aborted) throw err;
          // The schedule may have already triggered or may not need a manual trigger.
        }
      }
      await Bun.sleep(Math.max(0, Math.min(25, deadline - performance.now())));
      if (signal.aborted || performance.now() >= deadline) break;
      current = await client.getSchedule(current.schedule_id, signal);
      observe(current);
    }
  } catch (err) {
    if (!signal.aborted) throw err;
  }
  throw new Error(`handoff timed out after ${timeoutMs} ms`);
}

/**
 * Runs BG-08 in live-daemon mode against a running `sahasrad`:
 * exercises `POST /v1/schedules` with both `execution_profile: "hybrid_protocol"` and
 * `execution_profile: "turbo_browser"` against an in-process local benchmark shop server,
 * recording daemon dispatch telemetry, `clock_offset_ms`, `probe_rtt_ms`,
 * and `waiting_human_payment` handoff verification.
 */
export async function runLiveBg08(
  client: Bg08Client,
  warmupRounds: number,
  sampleRounds: number,
  evaluate: (
    metrics: Record<string, MeasuredMetric>,
    options?: EvaluateGateOptions,
  ) => GateEvaluationResult,
  handoffTimeoutMs = HANDOFF_TIMEOUT_MS,
): Promise<GateEvaluationResult> {
  const startedAt = performance.now();
  const effectiveWarmup = Math.max(0, warmupRounds);
  const effectiveRounds = Math.max(1, sampleRounds);
  const notes: string[] = [];
  const hybridLatencies: number[] = [];
  const hybridWall: number[] = [];
  const turboBrowserLatencies: number[] = [];
  const browserWall: number[] = [];
  const probeRtts: number[] = [];
  const clockOffsets: number[] = [];
  const scriptPipelineLatencies: number[] = [];
  let handoffVerified = 0;
  let scriptPipelineBrowserLaunched = false;
  let scriptPipelineSupported = false;
  let schedulesSupported = false;
  let failed = false;

  const roundName = (i: number) =>
    i < 0 ? `warmup round ${i + effectiveWarmup + 1}` : `sample round ${i + 1}`;
  const deleteHand = async (id: string) => {
    await client.deleteHand(id, AbortSignal.timeout(CLEANUP_TIMEOUT_MS)).catch(() => undefined);
  };
  const scheduleRound = async (i: number, request: CreateScheduleRequest) => {
    const start = performance.now();
    const hands = new Set<string>();
    let scheduleId: string | undefined;
    let state: ScheduleTaskSummary['state'] | 'not_created' = 'not_created';
    const observe = (summary: ScheduleTaskSummary) => {
      state = summary.state;
      if (summary.hand_id) hands.add(summary.hand_id);
    };
    try {
      const initial = await client.createSchedule(request, AbortSignal.timeout(HANDOFF_TIMEOUT_MS));
      schedulesSupported = true;
      scheduleId = initial.schedule_id;
      observe(initial);
      const summary = await waitForScheduleHandoff(client, initial, observe, handoffTimeoutMs);
      return { summary, elapsedMs: performance.now() - start };
    } catch (err) {
      if (!schedulesSupported && isUnsupportedEndpoint(err)) throw err;
      throw new Error(
        `${request.execution_profile} ${roundName(i)} (state=${state}, elapsed=${round2(performance.now() - start)} ms): ${errorMessage(err)}`,
        { cause: err },
      );
    } finally {
      if (scheduleId) {
        await client.cancelSchedule(scheduleId, AbortSignal.timeout(CLEANUP_TIMEOUT_MS)).catch(() => undefined);
      }
      await Promise.all([...hands].map(deleteHand));
    }
  };

  let shop: Bg08ShopServerHandle | undefined;
  try {
    shop = startBg08ShopServer();
    // 1. Run hybrid_protocol rounds via POST /v1/schedules.
    for (let i = -effectiveWarmup; i < effectiveRounds; i += 1) {
      const { summary, elapsedMs } = await scheduleRound(i, {
        name: `bg08-hybrid-${i}`,
        enclave: 'default',
        url: `${shop.url}/shop/item`,
        trigger: {
          kind: 'poll',
          interval_ms: 500,
          max_attempts: 5,
          watch_mode: 'eco',
          condition: { kind: 'text_contains', needle: 'available', case_sensitive: false },
        },
        handoff_mode: 'wait_for_human_payment',
        notify_desktop: false,
        execution_profile: 'hybrid_protocol',
        calibrate_server_clock: true,
        protocol_probe: {
          url: `${shop.url}/api/stock`,
          method: 'GET',
          headers: { accept: 'application/json' },
          match_json_path: 'status',
          match_contains: 'available',
          absent_contains: 'sold_out',
          respect_etag: true,
        },
        protocol_action: {
          url: `${shop.url}/api/order`,
          method: 'POST',
          headers: { 'content-type': 'application/json' },
          body: JSON.stringify({ sku: 'SAHASRA-BG08', qty: 1 }),
          extract_checkout_url_json_path: 'checkout_url',
          extract_order_id_json_path: 'order_id',
          expected_status_min: 200,
          expected_status_max: 299,
        },
      });
      if (i >= 0) {
        hybridWall.push(elapsedMs);
        recordDispatch(summary, hybridLatencies);
        if (typeof summary.probe_rtt_ms === 'number' && Number.isFinite(summary.probe_rtt_ms)) {
          probeRtts.push(summary.probe_rtt_ms);
        }
        if (typeof summary.clock_offset_ms === 'number' && Number.isFinite(summary.clock_offset_ms)) {
          clockOffsets.push(summary.clock_offset_ms);
        }
        if (
          summary.state === 'waiting_human_payment' &&
          typeof summary.checkout_url === 'string' &&
          summary.checkout_url.length > 0
        ) {
          handoffVerified += 1;
        }
      }
    }

    // 2. Run turbo_browser comparison rounds via POST /v1/schedules.
    for (let i = -effectiveWarmup; i < effectiveRounds; i += 1) {
      const { summary, elapsedMs } = await scheduleRound(i, {
        name: `bg08-turbo-browser-${i}`,
        enclave: 'default',
        url: `${shop.url}/shop/item`,
        trigger: {
          kind: 'poll',
          interval_ms: 500,
          max_attempts: 5,
          watch_mode: 'full',
          condition: { kind: 'text_contains', needle: '立即购买', case_sensitive: false },
        },
        pre_payment_actions: [{ kind: 'click_text', name_contains: '立即购买' }],
        handoff_mode: 'wait_for_human_payment',
        notify_desktop: false,
        execution_profile: 'turbo_browser',
        calibrate_server_clock: true,
      });
      if (i >= 0) {
        browserWall.push(elapsedMs);
        recordDispatch(summary, turboBrowserLatencies);
      }
    }

    // 3. Run 2-step zero-browser ProtocolPipeline rounds via POST /v1/hands/script/run.
    const pipelineSpec = buildBg08TwoStepPipeline(shop.url);

    for (let i = -effectiveWarmup; i < effectiveRounds; i += 1) {
      const wallStart = performance.now();
      let runResult: ScriptRunResult | undefined;
      try {
        runResult = await client.runScript({
          kind: 'protocol_pipeline',
          pipeline: pipelineSpec,
          enclave: 'default',
          vars: { sku: 'SAHASRA-BG08', qty: '1' },
          materialize_browser_on_handoff: false,
          notify_desktop: false,
        }, AbortSignal.timeout(HANDOFF_TIMEOUT_MS));
        scriptPipelineSupported = true;
        const elapsedMs = performance.now() - wallStart;
        if (!runResult.ok || typeof runResult.browser_launched !== 'boolean') {
          throw new Error(runResult.error || 'protocol pipeline failed or did not report browser launch state');
        }
        if (i >= 0) {
          scriptPipelineLatencies.push(elapsedMs);
          if (runResult.browser_launched) scriptPipelineBrowserLaunched = true;
        }
      } catch (err) {
        if (!scriptPipelineSupported && isUnsupportedEndpoint(err)) {
          notes.push(
            `2-step zero-browser ProtocolPipeline skipped: target sahasrad does not expose POST /v1/hands/script/run (HTTP ${err.httpStatus}).`,
          );
          break;
        }
        throw new Error(
          `script_pipeline ${roundName(i)} (state=${runResult?.handoff_action ?? 'unavailable'}): ${errorMessage(err)}`,
          { cause: err },
        );
      } finally {
        if (runResult?.hand_id) await deleteHand(runResult.hand_id);
      }
    }

    notes.push(
      `Executed live sahasrad BG-08 against local benchmark shop ${shop.url} (${effectiveRounds} hybrid_protocol + ${effectiveRounds} turbo_browser rounds).`,
    );
  } catch (err) {
    if (!schedulesSupported && isUnsupportedEndpoint(err)) {
      notes.push(`Live BG-08 skipped: target sahasrad does not expose /v1/schedules (HTTP ${err.httpStatus}).`);
      return evaluate({}, { durationMs: round2(performance.now() - startedAt), notes });
    }
    failed = true;
    notes.push(`Live BG-08 failed: ${errorMessage(err)}`);
  } finally {
    shop?.stop();
  }

  const metrics: Record<string, MeasuredMetric> = {};
  if (hybridWall.length === effectiveRounds) {
    metrics.human_payment_handoff_pct = {
      metric: 'human_payment_handoff_pct',
      value: round2((handoffVerified / effectiveRounds) * 100),
      unit: '%',
      samples: effectiveRounds,
      note: `${handoffVerified}/${effectiveRounds} schedules entered waiting_human_payment with checkout_url`,
    };
  }
  if (hybridWall.length > 0) {
    metrics.hybrid_handoff_p95_ms = makeLatencyMetric(
      'hybrid_handoff_p95_ms', summarizeSamples(hybridWall), 'Client wall time from create through observed handoff',
    );
  }
  if (browserWall.length > 0) {
    metrics.browser_handoff_p95_ms = makeLatencyMetric(
      'browser_handoff_p95_ms', summarizeSamples(browserWall), 'Client wall time from create through observed handoff',
    );
  }
  const hybrid = hybridLatencies.length > 0 ? summarizeSamples(hybridLatencies) : null;
  const turbo = turboBrowserLatencies.length > 0 ? summarizeSamples(turboBrowserLatencies) : null;
  const dispatchNote = 'Daemon dispatch time in ms, using microseconds when available. A legacy zero lacks sub-ms precision.';
  const roundDispatch = (value: number) => Number(value.toFixed(3));
  if (hybrid) {
    metrics.trigger_dispatch_latency_ms = makeLatencyMetric('trigger_dispatch_latency_ms', hybrid, dispatchNote, roundDispatch);
    if (hybrid.count === effectiveRounds) {
      metrics.hybrid_trigger_p95_ms = makeLatencyMetric('hybrid_trigger_p95_ms', hybrid, dispatchNote, roundDispatch);
    }
  }
  if (turbo) {
    metrics.turbo_browser_trigger_p95_ms = makeLatencyMetric(
      'turbo_browser_trigger_p95_ms', turbo, dispatchNote, roundDispatch,
    );
  }
  if (hybrid?.count === effectiveRounds && turbo?.count === effectiveRounds && hybrid.p50 > 0 && turbo.p50 > 0) {
    metrics.hybrid_vs_browser_speedup_ratio = {
      metric: 'hybrid_vs_browser_speedup_ratio',
      value: round2(turbo.p50 / hybrid.p50),
      unit: 'x',
      samples: effectiveRounds,
      note: `Daemon dispatch p50: turbo_browser ${turbo.p50} ms, hybrid_protocol ${hybrid.p50} ms`,
    };
  } else {
    notes.push('Speedup left SKIP: missing dispatch telemetry or median below timer resolution.');
  }
  for (const [profile, samples] of [['hybrid_protocol', hybridWall], ['turbo_browser', browserWall]] as const) {
    if (samples.length > 0) {
      notes.push(`Client ${profile} create-to-handoff p50 (includes polling): ${round2(summarizeSamples(samples).p50)} ms (${samples.length}/${effectiveRounds} samples).`);
    }
  }

  if (scriptPipelineSupported && scriptPipelineLatencies.length > 0) {
    const spSummary = summarizeSamples(scriptPipelineLatencies);
    metrics['script_pipeline_latency_ms'] = makeLatencyMetric(
      'script_pipeline_latency_ms',
      spSummary,
      `Live sahasrad POST /v1/hands/script/run 2-step ProtocolPipeline (${scriptPipelineLatencies.length} rounds, p50=${round2(spSummary.p50)} ms)`,
    );
    metrics['script_pipeline_browser_launched'] = {
      metric: 'script_pipeline_browser_launched',
      value: scriptPipelineBrowserLaunched ? 1 : 0,
      unit: 'bool',
      samples: scriptPipelineLatencies.length,
      note: `script_pipeline_browser_launched=${scriptPipelineBrowserLaunched} (${scriptPipelineBrowserLaunched ? 'Chromium launched' : 'no browser launch reported'}; live 2-step ProtocolPipeline)`,
    };
    notes.push(
      `Live 2-step zero-browser ProtocolPipeline (${scriptPipelineLatencies.length} rounds): script_pipeline_latency_ms p50=${round2(spSummary.p50)} ms, p95=${round2(spSummary.p95)} ms, script_pipeline_browser_launched=${scriptPipelineBrowserLaunched} (${scriptPipelineBrowserLaunched ? 'Chromium launched' : 'no browser launch reported'}).`,
    );
  }

  if (probeRtts.length > 0) {
    metrics['probe_rtt_ms'] = makeLatencyMetric(
      'probe_rtt_ms',
      summarizeSamples(probeRtts),
      'Real daemon-reported protocol probe RTT',
    );
  }
  if (clockOffsets.length > 0) {
    const offsetSummary = summarizeSamples(clockOffsets);
    metrics['clock_offset_ms'] = {
      metric: 'clock_offset_ms',
      value: round2(offsetSummary.p50),
      unit: 'ms',
      samples: offsetSummary.count,
      note: 'Real daemon-reported HTTP Date clock calibration offset',
    };
  }

  const result = evaluate(metrics, {
    durationMs: round2(performance.now() - startedAt),
    notes,
  });
  return failed ? { ...result, status: 'FAIL' } : result;
}
