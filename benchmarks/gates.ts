/**
 * Sahasra Benchmark Verification Gates (BG-01 through BG-07).
 *
 * Encodes all seven acceptance gates, metric thresholds, units, doc anchors,
 * and release milestone bindings from `docs/04-project-plan-and-roadmap.md`
 * Section 4.2 and Section 4.3.
 */

export type GateId =
  | 'BG-01'
  | 'BG-02'
  | 'BG-03'
  | 'BG-04'
  | 'BG-05'
  | 'BG-06'
  | 'BG-07';

export const ALL_GATE_IDS: readonly GateId[] = [
  'BG-01',
  'BG-02',
  'BG-03',
  'BG-04',
  'BG-05',
  'BG-06',
  'BG-07',
] as const;

export type ReleaseMilestone =
  | 'v0.1.0-alpha'
  | 'v0.2.0-mvp'
  | 'v0.3.0-beta'
  | 'v0.4.0-rc'
  | 'v0.5.0';

export type GateStatus = 'PASS' | 'WARN' | 'FAIL' | 'SKIP';

export type MetricComparator = 'lte' | 'gte' | 'eq' | 'lt' | 'gt';

export interface MetricThreshold {
  metric: string;
  label: string;
  unit: string;
  comparator: MetricComparator;
  target: number;
  warnTarget?: number;
  description: string;
}

export interface BenchmarkGateDefinition {
  id: GateId;
  name: string;
  subtitle: string;
  description: string;
  docRef: string;
  bindingMilestones: readonly ReleaseMilestone[];
  primaryMilestone: ReleaseMilestone;
  thresholds: readonly MetricThreshold[];
}

export interface MeasuredMetric {
  metric: string;
  value: number;
  unit: string;
  samples?: number;
  p50?: number;
  p95?: number;
  p99?: number;
  note?: string;
}

export interface MetricEvaluation {
  metric: string;
  label: string;
  unit: string;
  comparator: MetricComparator;
  target: number;
  warnTarget?: number;
  measured: number | null;
  status: GateStatus;
  message: string;
}

export interface GateEvaluationResult {
  gateId: GateId;
  name: string;
  primaryMilestone: ReleaseMilestone;
  status: GateStatus;
  checks: MetricEvaluation[];
  metrics: Record<string, MeasuredMetric>;
  notes: string[];
  durationMs: number;
}

export interface EvaluateGateOptions {
  notes?: readonly string[];
  durationMs?: number;
}

const GATES_DOC_REF =
  'docs/04-project-plan-and-roadmap.md#42-七大基准测试计划与验收门禁';

export const BENCHMARK_GATES: Readonly<Record<GateId, BenchmarkGateDefinition>> =
  {
    'BG-01': {
      id: 'BG-01',
      name: 'Cold Start Latency',
      subtitle: 'Chromium Full vs Eco Engine spawn & first snapshot latency',
      description:
        'Measures subprocess cold-start handshake latency (T_cdp_ready), first interactive compact snapshot latency (T_first_snapshot), and Eco-vs-Full engine speedup ratio across serial cold runs.',
      docRef: GATES_DOC_REF,
      bindingMilestones: [
        'v0.1.0-alpha',
        'v0.2.0-mvp',
        'v0.3.0-beta',
        'v0.4.0-rc',
        'v0.5.0',
      ],
      primaryMilestone: 'v0.4.0-rc',
      thresholds: [
        {
          metric: 'chromium_cdp_ready_p95_ms',
          label: 'Chromium CDP Ready (P95)',
          unit: 'ms',
          comparator: 'lte',
          target: 1500,
          warnTarget: 1200,
          description:
            'P95 time from Chromium subprocess spawn until first successful CDP/driver control handshake.',
        },
        {
          metric: 'eco_speedup_ratio',
          label: 'Eco Engine Speedup Ratio',
          unit: 'x',
          comparator: 'gte',
          target: 3.0,
          warnTarget: 3.5,
          description:
            'P50 T_cdp_ready speedup ratio of at least one integrated Eco engine compared to Chromium Full.',
        },
        {
          metric: 'first_snapshot_p95_ms',
          label: 'First Compact Snapshot (P95)',
          unit: 'ms',
          comparator: 'lte',
          target: 2500,
          warnTarget: 2000,
          description:
            'P95 total time from cold launch through local fixture navigation to first valid @hN:eM compact snapshot.',
        },
      ],
    },
    'BG-02': {
      id: 'BG-02',
      name: 'Concurrent Hand Memory & RAM Governor',
      subtitle: '6 / 12 / 24 concurrent Hand RSS budget enforcement & OOM prevention',
      description:
        'Tracks full process-tree physical RSS per Hand, Eco-to-Full steady-state memory ratio, RAM Governor admission/eviction response latency, peak budget overshoot tolerance, and zero OOM kills.',
      docRef: GATES_DOC_REF,
      bindingMilestones: [
        'v0.1.0-alpha',
        'v0.2.0-mvp',
        'v0.3.0-beta',
        'v0.4.0-rc',
        'v0.5.0',
      ],
      primaryMilestone: 'v0.4.0-rc',
      thresholds: [
        {
          metric: 'single_hand_delta_rss_mb',
          label: 'Single Hand Marginal RSS',
          unit: 'MiB',
          comparator: 'lte',
          target: 350,
          warnTarget: 250,
          description:
            'Marginal full process-tree physical RSS delta added per active Browser Hand.',
        },
        {
          metric: 'governor_overshoot_pct',
          label: 'RAM Governor Peak Overshoot',
          unit: '%',
          comparator: 'lte',
          target: 15,
          warnTarget: 10,
          description:
            'Peak aggregate RSS overshoot above configured max_memory_mb budget during 24-task admission surge.',
        },
        {
          metric: 'governor_response_ms',
          label: 'RAM Governor Intervention Latency',
          unit: 'ms',
          comparator: 'lte',
          target: 5000,
          warnTarget: 3000,
          description:
            'Elapsed time from budget watermark crossing until RAM Governor blocks new spawns or evicts idle Hands.',
        },
        {
          metric: 'eco_to_full_rss_ratio_pct',
          label: 'Eco vs Full Steady-State RSS Ratio',
          unit: '%',
          comparator: 'lte',
          target: 35,
          warnTarget: 30,
          description:
            'Steady-state marginal RSS of an Eco Engine Hand as a percentage of a Chromium Full Hand.',
        },
        {
          metric: 'oom_kills',
          label: 'OOM Kill Count',
          unit: 'count',
          comparator: 'eq',
          target: 0,
          description:
            'Total OS out-of-memory kills across concurrent Hand scaling and budget stress runs.',
        },
      ],
    },
    'BG-03': {
      id: 'BG-03',
      name: 'Session Resume — Hibernation & Wake Cycle',
      subtitle: 'Zero-residual child hibernation and checkpoint wake fidelity',
      description:
        'Verifies that hibernated Hands leave zero residual browser child processes or child RSS while restoring URL, cookies (including HttpOnly), and localStorage within wake latency targets.',
      docRef: GATES_DOC_REF,
      bindingMilestones: ['v0.4.0-rc', 'v0.5.0'],
      primaryMilestone: 'v0.4.0-rc',
      thresholds: [
        {
          metric: 'hibernated_child_processes',
          label: 'Hibernated Child Process Count',
          unit: 'count',
          comparator: 'eq',
          target: 0,
          description:
            'Remaining browser subprocesses after hibernation completes and settles.',
        },
        {
          metric: 'hibernated_child_rss_mb',
          label: 'Hibernated Child Residual RSS',
          unit: 'MiB',
          comparator: 'eq',
          target: 0,
          description:
            'Residual physical RSS held by hibernated browser child processes (excludes KB-scale daemon metadata).',
        },
        {
          metric: 'resume_full_p95_ms',
          label: 'Full Engine Resume Latency (P95)',
          unit: 'ms',
          comparator: 'lte',
          target: 2500,
          warnTarget: 2000,
          description:
            'P95 time from resume command until a hibernated Full Engine Hand produces an interactive snapshot.',
        },
        {
          metric: 'resume_eco_p95_ms',
          label: 'Eco Engine Resume Latency (P95)',
          unit: 'ms',
          comparator: 'lte',
          target: 800,
          warnTarget: 600,
          description:
            'P95 time from resume command until a hibernated Eco Engine Hand produces an interactive snapshot.',
        },
        {
          metric: 'cookie_url_recovery_pct',
          label: 'Cookie & URL Recovery Rate',
          unit: '%',
          comparator: 'eq',
          target: 100,
          description:
            'Percentage of URLs and cookies (including HttpOnly session cookies) accurately restored on wake.',
        },
        {
          metric: 'local_storage_recovery_pct',
          label: 'localStorage Recovery Rate',
          unit: '%',
          comparator: 'eq',
          target: 100,
          description:
            'Percentage of origin-scoped localStorage key/value pairs accurately restored on wake.',
        },
      ],
    },
    'BG-04': {
      id: 'BG-04',
      name: 'AXTree Token Compression & Delta Diff',
      subtitle: 'Compact @hN:eM snapshot token reduction and lossless interactive recall',
      description:
        'Benchmarks token savings of Sahasra Compact Snapshot vs full unpruned AXTree JSON and raw HTML, incremental Delta Diff savings after page mutation, and recall of target interactive handles.',
      docRef: GATES_DOC_REF,
      bindingMilestones: [
        'v0.1.0-alpha',
        'v0.2.0-mvp',
        'v0.3.0-beta',
        'v0.4.0-rc',
        'v0.5.0',
      ],
      primaryMilestone: 'v0.4.0-rc',
      thresholds: [
        {
          metric: 'axtree_token_reduction_pct',
          label: 'Token Reduction vs Full AXTree',
          unit: '%',
          comparator: 'gte',
          target: 60,
          warnTarget: 65,
          description:
            'Mean token reduction of Sahasra Compact Snapshot compared to full unpruned browser AXTree JSON.',
        },
        {
          metric: 'raw_html_token_reduction_pct',
          label: 'Token Reduction vs Raw HTML',
          unit: '%',
          comparator: 'gte',
          target: 85,
          warnTarget: 88,
          description:
            'Mean token reduction of Sahasra Compact Snapshot compared to raw uncompressed HTML.',
        },
        {
          metric: 'delta_diff_reduction_pct',
          label: 'Delta Diff Reduction vs Compact Snapshot',
          unit: '%',
          comparator: 'gte',
          target: 70,
          warnTarget: 75,
          description:
            'Token reduction of incremental --diff snapshot compared to a full Compact Snapshot after local DOM mutation.',
        },
        {
          metric: 'interactive_recall_pct',
          label: 'Interactive Element Recall',
          unit: '%',
          comparator: 'gte',
          target: 98,
          warnTarget: 99,
          description:
            'Percentage of required interactive target handles preserved in Compact Snapshot without over-pruning.',
        },
      ],
    },
    'BG-05': {
      id: 'BG-05',
      name: 'Zero-restart Takeover Frame Rate & Pause/Resume Latency',
      subtitle: 'Swarm Grid streaming, Focus Takeover TTFF/FPS, and input round-trip latency',
      description:
        'Validates same-engine zero-restart takeover responsiveness (TTFF), Focus mode streaming framerate, local input round-trip time, and 6-Hand thumbnail monitoring CPU overhead in sahasra-desk.',
      docRef: GATES_DOC_REF,
      bindingMilestones: ['v0.2.0-mvp', 'v0.3.0-beta', 'v0.4.0-rc', 'v0.5.0'],
      primaryMilestone: 'v0.2.0-mvp',
      thresholds: [
        {
          metric: 'takeover_ttff_p95_ms',
          label: 'Takeover Time-To-First-Frame (P95)',
          unit: 'ms',
          comparator: 'lte',
          target: 400,
          warnTarget: 300,
          description:
            'P95 elapsed time from takeover command until first rendered interactive frame in Control Deck.',
        },
        {
          metric: 'focus_measured_fps',
          label: 'Focus Takeover Measured FPS',
          unit: 'fps',
          comparator: 'gte',
          target: 20,
          warnTarget: 24,
          description:
            'Sustained interactive frame rate during Focus mode human takeover.',
        },
        {
          metric: 'input_rtt_p95_ms',
          label: 'Input Round-Trip Latency (P95)',
          unit: 'ms',
          comparator: 'lte',
          target: 120,
          warnTarget: 80,
          description:
            'P95 end-to-end local loopback latency from key/mouse dispatch to page receipt and frame reflection.',
        },
        {
          metric: 'grid6_desk_cpu_pct',
          label: '6-Hand Grid Desk CPU Usage',
          unit: '%',
          comparator: 'lte',
          target: 25,
          warnTarget: 20,
          description:
            'Total sahasra-desk CPU consumption while rendering 6 concurrent Swarm Grid thumbnail streams.',
        },
      ],
    },
    'BG-06': {
      id: 'BG-06',
      name: 'Engine Migration Fidelity Matrix (Eco <-> Full)',
      subtitle: 'Cross-engine state fidelity and honest unsupported-state warnings',
      description:
        'Evaluates bidirectional Eco <-> Full migration across static docs, modern SPAs, authenticated sessions, and IndexedDB/ServiceWorker-heavy apps while enforcing explicit non-migratable state warnings.',
      docRef: GATES_DOC_REF,
      bindingMilestones: ['v0.4.0-rc', 'v0.5.0'],
      primaryMilestone: 'v0.4.0-rc',
      thresholds: [
        {
          metric: 'static_migration_success_pct',
          label: 'Static Page Migration Success',
          unit: '%',
          comparator: 'gte',
          target: 98,
          warnTarget: 99,
          description:
            'Success rate migrating URL, scroll context, and base cookies on static documentation pages.',
        },
        {
          metric: 'spa_route_fidelity_pct',
          label: 'SPA Route & Storage Fidelity',
          unit: '%',
          comparator: 'gte',
          target: 90,
          warnTarget: 95,
          description:
            'Post-migration route/query consistency and storage preservation rate on modern SPAs.',
        },
        {
          metric: 'auth_session_retention_pct',
          label: 'Authenticated Session Retention',
          unit: '%',
          comparator: 'gte',
          target: 85,
          warnTarget: 90,
          description:
            'Percentage of authenticated sessions retaining logged-in state across Eco <-> Full migration.',
        },
        {
          metric: 'indexeddb_warning_emitted_pct',
          label: 'IndexedDB/SW Warning Emission Rate',
          unit: '%',
          comparator: 'eq',
          target: 100,
          description:
            'Rate at which MigrationReport explicitly warns about non-migratable IndexedDB/ServiceWorker state rather than silently dropping data.',
        },
      ],
    },
    'BG-07': {
      id: 'BG-07',
      name: 'Proxy Enclave Leak Detection, Fail-Closed & Audit Overhead',
      subtitle: 'Fail-closed upstream cutover, DNS/WebRTC leak prevention, and audit latency',
      description:
        'Verifies zero direct-egress leakage on upstream proxy failure, zero local plaintext DNS queries, zero non-proxied WebRTC ICE candidates, strict-isolation shared cache bypass, and bounded audit logging overhead.',
      docRef: GATES_DOC_REF,
      bindingMilestones: ['v0.5.0'],
      primaryMilestone: 'v0.5.0',
      thresholds: [
        {
          metric: 'fail_closed_block_rate_pct',
          label: 'Fail-Closed Block Rate',
          unit: '%',
          comparator: 'eq',
          target: 100,
          description:
            'Percentage of requests immediately blocked with an explicit error when the upstream proxy dies.',
        },
        {
          metric: 'fail_closed_escaped_bytes',
          label: 'Fail-Closed Escaped Direct Bytes',
          unit: 'bytes',
          comparator: 'eq',
          target: 0,
          description:
            'Direct egress bytes escaping to the default host route after upstream proxy termination.',
        },
        {
          metric: 'dns_leak_queries',
          label: 'Local Plaintext DNS Leak Queries',
          unit: 'count',
          comparator: 'eq',
          target: 0,
          description:
            'Target-domain DNS queries observed on the host default resolver instead of remote proxy resolution.',
        },
        {
          metric: 'webrtc_non_proxied_candidates',
          label: 'WebRTC Non-Proxied ICE Candidates',
          unit: 'count',
          comparator: 'eq',
          target: 0,
          description:
            'Non-proxied host/srflx UDP ICE candidates exposed by WebRTC enumeration inside a proxied Enclave.',
        },
        {
          metric: 'strict_isolation_shared_cache_hit_pct',
          label: 'Strict-Isolation Shared Cache Hit Rate',
          unit: '%',
          comparator: 'eq',
          target: 0,
          description:
            'Shared disk asset cache hit percentage when enclave strict_isolation = true (must be 0%).',
        },
        {
          metric: 'audit_overhead_p95_ms',
          label: 'Audit Pipeline Overhead (P95)',
          unit: 'ms',
          comparator: 'lte',
          target: 5,
          warnTarget: 3,
          description:
            'P95 per-request latency overhead added by domain policy check and structured audit record logging.',
        },
      ],
    },
  };

export const GATE_LIST: readonly BenchmarkGateDefinition[] = ALL_GATE_IDS.map(
  (id) => BENCHMARK_GATES[id],
);

const GATE_ID_SET: ReadonlySet<string> = new Set<string>(ALL_GATE_IDS);

export function isGateId(value: string): value is GateId {
  return GATE_ID_SET.has(value);
}

function comparatorSymbol(comparator: MetricComparator): string {
  switch (comparator) {
    case 'lte':
      return '<=';
    case 'gte':
      return '>=';
    case 'eq':
      return '==';
    case 'lt':
      return '<';
    case 'gt':
      return '>';
  }
}

function satisfiesComparator(
  comparator: MetricComparator,
  value: number,
  bound: number,
): boolean {
  switch (comparator) {
    case 'lte':
      return value <= bound;
    case 'gte':
      return value >= bound;
    case 'eq':
      return value === bound;
    case 'lt':
      return value < bound;
    case 'gt':
      return value > bound;
  }
}

function formatNumber(value: number): string {
  if (Number.isInteger(value)) {
    return String(value);
  }
  return Number(value.toFixed(2)).toString();
}

export function evaluateMetricThreshold(
  threshold: MetricThreshold,
  measured: number | null | undefined,
): MetricEvaluation {
  const sym = comparatorSymbol(threshold.comparator);
  const unitSuffix = threshold.unit ? ` ${threshold.unit}` : '';
  const base = {
    metric: threshold.metric,
    label: threshold.label,
    unit: threshold.unit,
    comparator: threshold.comparator,
    target: threshold.target,
    ...(threshold.warnTarget !== undefined
      ? { warnTarget: threshold.warnTarget }
      : {}),
  };

  if (measured === null || measured === undefined || !Number.isFinite(measured)) {
    return {
      ...base,
      measured: null,
      status: 'SKIP',
      message: `Skipped: no finite measurement for ${threshold.metric} (target ${sym} ${formatNumber(threshold.target)}${unitSuffix}).`,
    };
  }

  const passesTarget = satisfiesComparator(
    threshold.comparator,
    measured,
    threshold.target,
  );
  if (!passesTarget) {
    return {
      ...base,
      measured,
      status: 'FAIL',
      message: `FAIL: measured ${formatNumber(measured)}${unitSuffix}, required ${sym} ${formatNumber(threshold.target)}${unitSuffix}.`,
    };
  }

  if (
    threshold.warnTarget !== undefined &&
    !satisfiesComparator(threshold.comparator, measured, threshold.warnTarget)
  ) {
    return {
      ...base,
      measured,
      status: 'WARN',
      message: `WARN: measured ${formatNumber(measured)}${unitSuffix} meets hard target (${sym} ${formatNumber(threshold.target)}${unitSuffix}) but crosses warning threshold (${sym} ${formatNumber(threshold.warnTarget)}${unitSuffix}).`,
    };
  }

  return {
    ...base,
    measured,
    status: 'PASS',
    message: `PASS: measured ${formatNumber(measured)}${unitSuffix} meets target (${sym} ${formatNumber(threshold.target)}${unitSuffix}).`,
  };
}

function normalizeMetricsMap(
  metrics: Readonly<Record<string, MeasuredMetric>> | readonly MeasuredMetric[],
): Record<string, MeasuredMetric> {
  const result: Record<string, MeasuredMetric> = {};
  if (Array.isArray(metrics)) {
    for (const item of metrics) {
      result[item.metric] = { ...item };
    }
    return result;
  }

  const record = metrics as Readonly<Record<string, MeasuredMetric>>;
  for (const [key, item] of Object.entries(record)) {
    if (item !== undefined) {
      result[key] = { ...item };
    }
  }
  return result;
}

export function evaluateGate(
  gateId: GateId,
  metrics: Readonly<Record<string, MeasuredMetric>> | readonly MeasuredMetric[],
  options?: EvaluateGateOptions,
): GateEvaluationResult {
  const gate = BENCHMARK_GATES[gateId];
  const metricMap = normalizeMetricsMap(metrics);

  const checks: MetricEvaluation[] = gate.thresholds.map((threshold) => {
    const entry = metricMap[threshold.metric];
    return evaluateMetricThreshold(threshold, entry?.value);
  });

  let status: GateStatus;
  if (checks.some((check) => check.status === 'FAIL')) {
    status = 'FAIL';
  } else if (
    checks.length === 0 ||
    checks.every((check) => check.status === 'SKIP')
  ) {
    status = 'SKIP';
  } else if (checks.some((check) => check.status === 'WARN')) {
    status = 'WARN';
  } else {
    status = 'PASS';
  }

  return {
    gateId: gate.id,
    name: gate.name,
    primaryMilestone: gate.primaryMilestone,
    status,
    checks,
    metrics: metricMap,
    notes: options?.notes ? [...options.notes] : [],
    durationMs: options?.durationMs ?? 0,
  };
}
