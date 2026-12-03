/**
 * Shared TypeScript domain and report types for Sahasra Benchmark Gates (BG-01..BG-08).
 */

export type GateId =
  | 'BG-01'
  | 'BG-02'
  | 'BG-03'
  | 'BG-04'
  | 'BG-05'
  | 'BG-06'
  | 'BG-07'
  | 'BG-08';

export type ReleaseMilestone =
  | 'v0.1.0-alpha'
  | 'v0.2.0-mvp'
  | 'v0.3.0-beta'
  | 'v0.4.0-rc'
  | 'v0.5.0'
  | 'v1.0.0'
  | 'v1.0.1'
  | 'v1.0.2'
  | 'v1.1.0';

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

export type BenchmarkRunMode = 'synthetic-harness' | 'live-daemon';

export interface BenchmarkEnvironment {
  os: string;
  arch: string;
  bunVersion: string;
  cpuCount: number;
  totalMemoryMb: number;
}

export interface BenchmarkReportSummary {
  total: number;
  passed: number;
  warned: number;
  failed: number;
  skipped: number;
  overallStatus: GateStatus;
}

export interface BenchmarkReport {
  schemaVersion: 1;
  mode: BenchmarkRunMode;
  disclaimer: string;
  gitSha: string;
  measuredAt: string;
  environment: BenchmarkEnvironment;
  summary: BenchmarkReportSummary;
  gates: GateEvaluationResult[];
}

export interface Bg08StockResponse {
  sku: string;
  in_stock: boolean;
  available: number;
  price_cents: number;
  status: 'available' | 'sold_out';
  server_time_ms: number;
}

export interface Bg08OrderResponse {
  ok: boolean;
  order_id: string;
  sku: string;
  qty: number;
  checkout_url: string;
  status: 'pending_human_payment';
  server_time_ms: number;
}

export interface Bg08ClockCalibrationSample {
  clockOffsetMs: number;
  probeRttMs: number;
  serverDateHeader: string;
  samples: number;
}

export interface Bg08ShopServerHandle {
  readonly url: string;
  readonly port: number;
  readonly hostname: string;
  readonly stats: {
    stockRequests: number;
    etag304Responses: number;
    orderRequests: number;
    pageRequests: number;
    checkoutPageRequests: number;
  };
  setInStock(inStock: boolean): void;
  stop(): void;
}
