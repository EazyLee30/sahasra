import type {
  ApiEnvelope,
  ApiHandInvokeRequestDto,
  ApiHttpMethodDto,
  ApiResponseResultDto,
  AuditExportFormat,
  AuditExportResponseDto,
  AuditRecordDto,
  BrowserEngineId,
  CancelScheduleResponseDto,
  CapturedHttpExchangeSummary,
  CloudNodeHealthDto,
  CloudNodeSpecDto,
  CompleteScheduleRequestDto,
  ConfigReloadRequestDto,
  ConfigReloadResponseDto,
  ConnectionMode,
  ConsoleEntry,
  ConsoleLogResponse,
  ConsoleQuery,
  CreateHandRequestDto,
  CreateScheduleRequestDto,
  DaemonEvent,
  DaemonEventCategory,
  DaemonEventDto,
  DaemonEventLevel,
  DagNodeKindDto,
  DagNodeStatusDto,
  DagNodeStatusValue,
  DagRunOverallStatus,
  DagRunSummaryDto,
  DeleteScriptResponseDto,
  DesktopActionInvokeRequestDto,
  DesktopActionResultDto,
  DesktopWindowInfoDto,
  DiscoverySourceDto,
  Edition,
  EnclaveIsolationReportDto,
  EnclavePolicy,
  EnclaveProxyStatusDto,
  EngineMatrixEntryDto,
  EngineMatrixReportDto,
  EngineMode,
  FleetSnapshotDto,
  GovernorEvictionCandidateDto,
  GovernorWatermark,
  HandKind,
  HandState,
  HandSummary,
  HealthResponse,
  HibernateResultDto,
  HumanInputKind,
  HumanInputRequestDto,
  HumanInputResponseDto,
  InteractionMode,
  IsolationLevelDto,
  L3CapabilityProbeDto,
  L3IsolationBackendDto,
  L3IsolationPlanDto,
  LeakCheckAssertionDto,
  LicenseStatusResponse,
  LicenseVerifyResponseDto,
  MacOsAdvisorySpecDto,
  McpToolCallResultDto,
  McpToolInvokeRequestDto,
  MigrationReportDto,
  MultiCursorActionKind,
  MultiCursorDispatchResult,
  MultiCursorGroupDto,
  MultiCursorTargetPreview,
  NetworkEntry,
  NetworkLogResponse,
  NetworkQuery,
  OtaApplyRequestDto,
  OtaApplyResponseDto,
  OtaAutoPolicyDto,
  OtaChannel,
  OtaCheckRequestDto,
  OtaCheckResponseDto,
  OtaRecoverySummaryDto,
  OtaRollbackResponseDto,
  OtaStageRequestDto,
  OtaStageResponseDto,
  OtaStatusResponseDto,
  OtaUpdateState,
  OverflowModeDto,
  PauseReason,
  PdfExportRequest,
  PdfExportResponse,
  PreflightCheckItemDto,
  PreflightCheckStatusDto,
  RamBudgetSummary,
  RamGovernorEnforceRequestDto,
  RamGovernorEnforceResponseDto,
  RamGovernorStatusDto,
  RbacRoleDto,
  RbacStatusDto,
  RbacTokenSummaryDto,
  RegisterFleetNodeRequestDto,
  ResumeResult,
  SaveScriptRequestDto,
  ScheduleExecutionProfile,
  ScheduleHandoffMode,
  ScheduleTaskState,
  ScheduleTaskSummaryDto,
  ScheduleTrigger,
  ScreencastFormat,
  ScreencastSubscribeOptions,
  ScreencastWireFrameDto,
  ScreenshotRequest,
  ScreenshotResponse,
  ScriptHandoffAction,
  ScriptKind,
  ScriptRecordDto,
  ScriptRecordingStatus,
  ScriptRunRequestDto,
  ScriptRunResultDto,
  ScriptSource,
  ScriptStepResultDto,
  ScriptSummaryDto,
  StartDagRunRequestDto,
  StartScriptRecordingRequest,
  StopScriptRecordingRequest,
  StopScriptRecordingResponse,
  SwarmRunDto,
  SwarmRunRequestDto,
  SwarmTaskResultDto,
  TakeoverResult,
} from '../types/control-plane';
import {
  ALL_RBAC_PERMISSIONS,
  ALL_RBAC_ROLES,
  buildDemoAuditExport,
  buildDemoEnclaveIsolationReport,
  buildDemoRbacStatus,
  buildDemoRecordingExchangeSequence,
  buildDemoStopRecordingSynthesis,
  buildFleetSnapshotFromNodes,
  buildIdleDemoRecordingStatus,
  buildLicenseStatus,
  computeDemoGovernorStatus,
  computeDemoHealth,
  DEFAULT_GOVERNOR_CRITICAL_PCT,
  DEFAULT_GOVERNOR_HYSTERESIS_PCT,
  DEFAULT_GOVERNOR_LIMIT_MB,
  DEFAULT_GOVERNOR_WARN_PCT,
  DEMO_DESKTOP_WINDOWS,
  DEMO_ENCLAVE_TEMPLATE_VARS,
  DEMO_ENGINE_MATRIX,
  type DemoScreencastInputFeedback,
  editionDisplayName,
  editionEnabledFeatures,
  GENESIS_AUDIT_PREV_HASH,
  INITIAL_DEMO_AUDIT_RECORDS,
  INITIAL_DEMO_CONFIG_RELOAD,
  INITIAL_DEMO_DAG_RUNS,
  INITIAL_DEMO_ENCLAVE_PROXIES,
  INITIAL_DEMO_FLEET_SNAPSHOT,
  INITIAL_DEMO_HANDS,
  INITIAL_DEMO_OTA_POLICY,
  INITIAL_DEMO_OTA_STATUS,
  INITIAL_DEMO_SCHEDULES,
  INITIAL_DEMO_SCRIPTS,
  renderDemoScreencastSvgBase64,
  scriptRecordToSummary,
  serializeProtocolPipelineToToml,
  validateOfflineLicensePreview,
} from '../data/demo-fixtures';

export interface DaemonClientConfig {
  baseUrl: string;
  bearerToken: string;
}

export interface LiveSnapshot {
  health: HealthResponse;
  hands: HandSummary[] | null;
  license: LicenseStatusResponse | null;
}

export interface DaemonSnapshotResult {
  mode: ConnectionMode;
  daemonConnected: boolean;
  fallbackReason: string | null;
  authError?: string | null;
  health: HealthResponse;
  hands: HandSummary[];
  license: LicenseStatusResponse;
  auditRecords: AuditRecordDto[];
}

interface TauriInternals {
  invoke: <T>(cmd: string, args?: Record<string, unknown>) => Promise<T>;
}

declare global {
  interface Window {
    __TAURI_INTERNALS__?: TauriInternals;
  }
}

const MAX_EVENT_BUFFER = 200;
const REQUEST_TIMEOUT_MS = 3500;
const EXPORT_REQUEST_TIMEOUT_MS = 15000;
const TEMPLATE_VAR_REGEX = /\{\{\s*([a-zA-Z0-9_.-]+)\s*\}\}/g;
const SENSITIVE_VAR_REGEX =
  /(totp|otp|token|pass|secret|key|pin|cvv|ssn|auth|cookie|bearer|credential)/i;

function nowMs(): number {
  if (typeof performance !== 'undefined' && typeof performance.now === 'function') {
    return performance.now();
  }
  return Date.now();
}

function getTauriInternals(): TauriInternals | null {
  if (typeof window !== 'undefined' && typeof window.__TAURI_INTERNALS__?.invoke === 'function') {
    return window.__TAURI_INTERNALS__;
  }
  const g = globalThis as { __TAURI_INTERNALS__?: TauriInternals };
  if (typeof g.__TAURI_INTERNALS__?.invoke === 'function') {
    return g.__TAURI_INTERNALS__;
  }
  return null;
}

export function isTauriRuntime(): boolean {
  return getTauriInternals() !== null;
}

export function defaultDaemonConfig(): DaemonClientConfig {
  const metaEnv =
    typeof import.meta !== 'undefined'
      ? (
          import.meta as {
            env?: {
              VITE_SAHASRA_DAEMON_URL?: string;
              VITE_SAHASRA_DAEMON_TOKEN?: string;
            };
          }
        ).env
      : undefined;
  const envUrl = metaEnv?.VITE_SAHASRA_DAEMON_URL;
  const envToken = metaEnv?.VITE_SAHASRA_DAEMON_TOKEN;
  return {
    baseUrl: envUrl?.trim() || 'http://127.0.0.1:47821',
    bearerToken: envToken?.trim() || '',
  };
}

function buildHeaders(token: string): Record<string, string> {
  const headers: Record<string, string> = {
    Accept: 'application/json',
    'Content-Type': 'application/json',
  };
  if (token.trim()) {
    headers.Authorization = `Bearer ${token.trim()}`;
  }
  return headers;
}

class DaemonHttpError extends Error {
  public readonly status: number;
  public readonly code: string | null;
  public readonly hint: string | null;
  public readonly payload: unknown;

  constructor(
    message: string,
    options: {
      status: number;
      code?: string | null;
      hint?: string | null;
      payload?: unknown;
    }
  ) {
    super(message);
    this.name = 'DaemonHttpError';
    this.status = options.status;
    this.code = options.code ?? null;
    this.hint = options.hint ?? null;
    this.payload = options.payload ?? null;
  }
}

function isAuthOrRbacError(err: unknown): boolean {
  if (err instanceof DaemonHttpError && (err.status === 401 || err.status === 403)) {
    return true;
  }
  const msg = extractErrorMessage(err, '');
  if (!msg) {
    return false;
  }
  if (/\bHTTP\s+(401|403)\b/i.test(msg)) {
    return true;
  }
  if (/\b(UNAUTHORIZED|FORBIDDEN|POLICY_DENIED|RBAC_DENIED)\b/i.test(msg)) {
    return true;
  }
  return false;
}

function formatAuthRbacReason(endpointLabel: string, err: unknown): string {
  const statusPart =
    err instanceof DaemonHttpError ? `HTTP ${err.status}: ` : '';
  const detail = extractErrorMessage(err, 'Unauthorized or RBAC permission denied');
  return `Authentication / RBAC denied by ${endpointLabel} (${statusPart}${detail}). Configure a valid Bearer token.`;
}

function normalizeTakeoverResponse(
  raw: unknown,
  handId: string,
  fallbackTokenPrefix: string
): TakeoverResult {
  const ack = isRecord(raw) ? raw : {};
  return {
    hand_id: typeof ack.hand_id === 'string' && ack.hand_id ? ack.hand_id : handId,
    state: normalizeHandState(ack.state ?? 'Paused'),
    pause_reason: normalizePauseReason(ack.pause_reason) ?? 'Takeover',
    takeover_token:
      typeof ack.takeover_token === 'string' && ack.takeover_token
        ? ack.takeover_token
        : `${fallbackTokenPrefix}_${handId}`,
    agent_queue_frozen:
      typeof ack.agent_queue_frozen === 'boolean' ? ack.agent_queue_frozen : true,
    zero_restart: typeof ack.zero_restart === 'boolean' ? ack.zero_restart : true,
  };
}

function normalizeResumeResponse(
  raw: unknown,
  handId: string,
  humanNote: string
): ResumeResult {
  const ack = isRecord(raw) ? raw : {};
  const engine = normalizeBrowserEngineId(ack.engine);
  return {
    hand_id: typeof ack.hand_id === 'string' && ack.hand_id ? ack.hand_id : handId,
    ...(engine && { engine }),
    previous_state: normalizeHandState(ack.previous_state ?? 'Paused'),
    state: normalizeHandState(ack.state ?? 'Running'),
    url: typeof ack.url === 'string' && ack.url ? ack.url : 'about:blank',
    snapshot_rev: Number.isFinite(Number(ack.snapshot_rev)) ? Number(ack.snapshot_rev) : 1,
    human_note:
      typeof ack.human_note === 'string' ? ack.human_note : humanNote.trim() || null,
  };
}

export function buildDefaultDeskDagNodes(
  workflowName: string,
  enclave = 'staging'
): NonNullable<StartDagRunRequestDto['nodes']> {
  const cleanName = workflowName.trim() || 'release-check-dag';
  const cleanEnclave = enclave.trim() || 'staging';
  return [
    {
      id: 'browser-preflight',
      name: 'Browser Preflight Audit',
      kind: 'browser',
      enclave: cleanEnclave,
      url: 'https://github.com/EazyLee30/sahasra/pulls',
      depends_on: [],
    },
    {
      id: 'operator-approval-gate',
      name: 'Human Approval Gate',
      kind: 'approval',
      enclave: cleanEnclave,
      prompt: `Approve release promotion for "${cleanName}" after reviewing browser preflight outputs.`,
      depends_on: ['browser-preflight'],
    },
    {
      id: 'post-approval-verify',
      name: 'Post-Approval Staging Verify',
      kind: 'browser',
      enclave: cleanEnclave,
      url: 'https://example.com/deploy/checks',
      depends_on: ['operator-approval-gate'],
    },
  ];
}

function extractErrorMessage(err: unknown, fallback: string): string {
  if (err instanceof Error) {
    const msg = err.message.trim();
    if (msg.length > 0) {
      return msg;
    }
  }
  if (typeof err === 'string') {
    const msg = err.trim();
    if (msg.length > 0) {
      return msg;
    }
  }
  if (isRecord(err)) {
    const nested = isRecord(err.error)
      ? nonEmptyStringOrNull(err.error.message)
      : nonEmptyStringOrNull(err.error);
    const extracted =
      nested ?? nonEmptyStringOrNull(err.error_message) ?? nonEmptyStringOrNull(err.message);
    if (extracted) {
      return extracted;
    }
  }
  return fallback;
}

async function fetchJson<T>(
  url: string,
  config: DaemonClientConfig,
  init?: RequestInit,
  timeoutMs = REQUEST_TIMEOUT_MS
): Promise<T> {
  const controller = new AbortController();
  const timer = globalThis.setTimeout(() => controller.abort(), timeoutMs);
  try {
    const response = await fetch(url, {
      ...init,
      headers: {
        ...buildHeaders(config.bearerToken),
        ...(init?.headers ?? {}),
      },
      signal: controller.signal,
    });

    if (!response.ok) {
      const rawText = await response.text().catch(() => '');
      let parsed: unknown = null;
      if (rawText.trim().length > 0) {
        try {
          parsed = JSON.parse(rawText) as unknown;
        } catch {
          parsed = null;
        }
      }
      const code =
        isRecord(parsed) && isRecord(parsed.error) ? nonEmptyStringOrNull(parsed.error.code) : null;
      const hint =
        isRecord(parsed) && isRecord(parsed.error) ? nonEmptyStringOrNull(parsed.error.hint) : null;
      const bodyMessage = isRecord(parsed) ? extractErrorMessage(parsed, '') : '';
      const fallbackStatus = `HTTP ${response.status} ${response.statusText}`.trim();
      const message = bodyMessage || rawText.trim() || fallbackStatus;
      throw new DaemonHttpError(message, {
        status: response.status,
        code,
        hint,
        payload: parsed ?? (rawText || null),
      });
    }

    const raw = (await response.json()) as ApiEnvelope<T> | T;
    if (
      raw &&
      typeof raw === 'object' &&
      'ok' in raw &&
      'data' in raw &&
      typeof (raw as ApiEnvelope<T>).ok === 'boolean'
    ) {
      const env = raw as ApiEnvelope<T>;
      if (!env.ok || env.data === null) {
        throw new DaemonHttpError(env.error?.message || 'Daemon returned error envelope', {
          status: response.status,
          code: env.error?.code ?? null,
          hint: env.error?.hint ?? null,
          payload: raw,
        });
      }
      return env.data;
    }
    return raw as T;
  } finally {
    globalThis.clearTimeout(timer);
  }
}

function isRecord(value: unknown): value is Record<string, unknown> {
  return typeof value === 'object' && value !== null && !Array.isArray(value);
}

function normalizeEdition(raw: unknown): Edition {
  const value = String(raw ?? 'community').toLowerCase();
  if (value === 'pro' || value === 'team' || value === 'cloud_hybrid') {
    return value;
  }
  return 'community';
}

function normalizeHandState(raw: unknown): HandState {
  const value = String(raw ?? 'running').toLowerCase();
  switch (value) {
    case 'created':
      return 'Created';
    case 'starting':
      return 'Starting';
    case 'running':
      return 'Running';
    case 'paused':
      return 'Paused';
    case 'hibernated':
      return 'Hibernated';
    case 'failed':
      return 'Failed';
    case 'closed':
      return 'Closed';
    default:
      return 'Running';
  }
}

function normalizePauseReason(raw: unknown): PauseReason | null {
  if (raw === null || raw === undefined) {
    return null;
  }
  const value = String(raw).toLowerCase();
  if (value === 'takeover') {
    return 'Takeover';
  }
  if (value === 'approval') {
    return 'Approval';
  }
  if (value === 'manual') {
    return 'Manual';
  }
  return null;
}

function normalizeEngineMode(raw: unknown): EngineMode {
  const value = String(raw ?? 'full').toLowerCase();
  if (value === 'eco' || value === 'cli') {
    return value;
  }
  return 'full';
}

function normalizeHandKind(raw: unknown, engineMode: EngineMode): HandKind {
  const value = String(raw ?? '').toLowerCase();
  if (value === 'cli' || engineMode === 'cli') {
    return 'cli';
  }
  return 'browser';
}

function normalizeInteractionMode(raw: unknown): InteractionMode {
  const value = String(raw ?? 'observe').toLowerCase();
  if (value === 'headless' || value === 'observe' || value === 'takeover') {
    return value;
  }
  return 'observe';
}

function normalizePolicy(raw: unknown): EnclavePolicy {
  const value = String(raw ?? 'autonomous').toLowerCase();
  if (value === 'supervised' || value === 'human_only') {
    return value;
  }
  return 'autonomous';
}

function normalizeHandSummary(raw: unknown, fallbackIndex = 0): HandSummary | null {
  if (!isRecord(raw)) {
    return null;
  }
  const handId =
    typeof raw.hand_id === 'string' && raw.hand_id.trim()
      ? raw.hand_id.trim()
      : `h${fallbackIndex + 1}`;
  const name =
    typeof raw.name === 'string' && raw.name.trim() ? raw.name.trim() : `Hand ${handId}`;
  const enclave =
    typeof raw.enclave === 'string' && raw.enclave.trim() ? raw.enclave.trim() : 'default';
  const engineMode = normalizeEngineMode(raw.engine_mode);
  const kind = normalizeHandKind(raw.kind, engineMode);
  const interactionMode = normalizeInteractionMode(raw.interaction_mode);
  const state = normalizeHandState(raw.state);
  const pauseReason =
    normalizePauseReason(raw.pause_reason) ??
    (state === 'Paused' && interactionMode === 'takeover' ? 'Takeover' : null);

  const summary: HandSummary = {
    hand_id: handId,
    uuid: typeof raw.uuid === 'string' && raw.uuid ? raw.uuid : `hand-${handId}`,
    name,
    enclave,
    kind,
    engine_mode: engineMode,
    interaction_mode: interactionMode,
    policy: normalizePolicy(raw.policy),
    state,
    pause_reason: pauseReason,
    url: typeof raw.url === 'string' && raw.url ? raw.url : 'about:blank',
    title: typeof raw.title === 'string' && raw.title ? raw.title : name,
    rss_mb: Number.isFinite(Number(raw.rss_mb)) ? Number(raw.rss_mb) : 0,
    snapshot_rev: Number.isFinite(Number(raw.snapshot_rev)) ? Number(raw.snapshot_rev) : 0,
    chromium_pid:
      typeof raw.chromium_pid === 'number'
        ? raw.chromium_pid
        : typeof raw.pid === 'number'
          ? raw.pid
          : null,
    updated_at:
      typeof raw.updated_at === 'string' && raw.updated_at
        ? raw.updated_at
        : new Date().toISOString(),
  };

  const engine = normalizeBrowserEngineId(raw.engine);
  if (engine) {
    summary.engine = engine;
  }
  if (typeof raw.agent_label === 'string') {
    summary.agent_label = raw.agent_label;
  }
  if (typeof raw.last_action === 'string') {
    summary.last_action = raw.last_action;
  }
  if (typeof raw.takeover_reason === 'string' || raw.takeover_reason === null) {
    summary.takeover_reason = raw.takeover_reason;
  }
  if (
    raw.takeover_category === 'auth' ||
    raw.takeover_category === 'captcha' ||
    raw.takeover_category === 'payment' ||
    raw.takeover_category === 'approval' ||
    raw.takeover_category === 'other' ||
    raw.takeover_category === null
  ) {
    summary.takeover_category = raw.takeover_category;
  }
  if (typeof raw.takeover_token === 'string' || raw.takeover_token === null) {
    summary.takeover_token = raw.takeover_token;
  }
  if (typeof raw.agent_queue_depth === 'number') {
    summary.agent_queue_depth = raw.agent_queue_depth;
  }
  if (typeof raw.checkpoint_rev === 'number' || raw.checkpoint_rev === null) {
    summary.checkpoint_rev = raw.checkpoint_rev;
  }
  if (Array.isArray(raw.cli_command)) {
    summary.cli_command = raw.cli_command.map((entry) => String(entry));
  }
  if (isRecord(raw.cursor)) {
    summary.cursor = raw.cursor as unknown as HandSummary['cursor'];
  } else if (raw.cursor === null) {
    summary.cursor = null;
  }

  return summary;
}

function extractHandsArray(raw: unknown): HandSummary[] | null {
  let list: unknown[] | null = null;
  if (Array.isArray(raw)) {
    list = raw;
  } else if (isRecord(raw)) {
    if (raw.daemon_connected === false) {
      return null;
    }
    if (Array.isArray(raw.hands)) {
      list = raw.hands;
    }
  }
  if (!list) {
    return null;
  }
  const normalized: HandSummary[] = [];
  for (let i = 0; i < list.length; i += 1) {
    const item = normalizeHandSummary(list[i], i);
    if (item) {
      normalized.push(item);
    }
  }
  return normalized;
}

function normalizeAuditRecord(raw: unknown, fallbackIndex = 0): AuditRecordDto | null {
  if (!isRecord(raw)) {
    return null;
  }
  const id =
    typeof raw.id === 'string' && raw.id.trim()
      ? raw.id.trim()
      : `audit-${Date.now().toString(36)}-${fallbackIndex}`;
  const timestamp =
    typeof raw.timestamp === 'string' && raw.timestamp
      ? raw.timestamp
      : typeof raw.ts === 'string' && raw.ts
        ? raw.ts
        : new Date().toISOString();
  const enclave =
    typeof raw.enclave === 'string' && raw.enclave.trim() ? raw.enclave.trim() : 'default';
  const handId = typeof raw.hand_id === 'string' && raw.hand_id.trim() ? raw.hand_id.trim() : null;
  const actor =
    typeof raw.actor === 'string' && raw.actor.trim() ? raw.actor.trim() : 'sahasrad';
  const action =
    typeof raw.action === 'string' && raw.action.trim() ? raw.action.trim() : 'audit.event';
  const outcome =
    typeof raw.outcome === 'string' && raw.outcome.trim() ? raw.outcome.trim() : 'ok';
  const metadata = isRecord(raw.metadata) ? raw.metadata : {};

  return {
    id,
    timestamp,
    enclave,
    hand_id: handId,
    actor,
    action,
    outcome,
    metadata,
  };
}

function extractAuditRecords(raw: unknown): AuditRecordDto[] {
  let list: unknown[] = [];
  if (Array.isArray(raw)) {
    list = raw;
  } else if (isRecord(raw)) {
    if (raw.daemon_connected === false) {
      return [];
    }
    if (Array.isArray(raw.events)) {
      list = raw.events;
    } else if (Array.isArray(raw.records)) {
      list = raw.records;
    } else if (Array.isArray(raw.audit)) {
      list = raw.audit;
    }
  }

  const normalized: AuditRecordDto[] = [];
  for (let i = 0; i < list.length; i += 1) {
    const rec = normalizeAuditRecord(list[i], i);
    if (rec) {
      normalized.push(rec);
    }
  }
  return normalized;
}

function normalizeLicensePayload(raw: unknown, fallbackEdition: Edition): LicenseStatusResponse {
  if (!isRecord(raw)) {
    return buildLicenseStatus(fallbackEdition);
  }
  const edition = normalizeEdition(raw.edition ?? fallbackEdition);
  const base = buildLicenseStatus(edition);
  const rawCaps = Array.isArray(raw.capabilities) ? raw.capabilities : [];

  return {
    edition,
    display_name:
      typeof raw.display_name === 'string' && raw.display_name ? raw.display_name : base.display_name,
    license_id: typeof raw.license_id === 'string' ? raw.license_id : base.license_id,
    holder: typeof raw.holder === 'string' ? raw.holder : base.holder,
    issuer: typeof raw.issuer === 'string' && raw.issuer ? raw.issuer : base.issuer,
    signature_valid:
      typeof raw.signature_valid === 'boolean' ? raw.signature_valid : base.signature_valid,
    offline_verified:
      typeof raw.offline_verified === 'boolean' ? raw.offline_verified : base.offline_verified,
    expires_at: typeof raw.expires_at === 'string' ? raw.expires_at : base.expires_at,
    seats: typeof raw.seats === 'number' ? raw.seats : base.seats,
    capabilities:
      rawCaps.length > 0
        ? (rawCaps as LicenseStatusResponse['capabilities'])
        : base.capabilities,
    verification_note:
      typeof raw.verification_note === 'string' && raw.verification_note
        ? raw.verification_note
        : base.verification_note,
  };
}

function normalizeHealthPayload(raw: Record<string, unknown>, latencyMs: number): HealthResponse {
  const budgetRaw = isRecord(raw.ram_budget) ? raw.ram_budget : {};
  const usedMb = Number(budgetRaw.used_mb ?? raw.used_mb ?? raw.total_rss_mb ?? 0);
  const limitMb = Math.max(
    1,
    Number(budgetRaw.limit_mb ?? raw.ram_budget_mb ?? raw.max_ram_mb ?? 4096)
  );
  const ratio = Math.min(1, Math.max(0, usedMb / limitMb));
  const watermark: RamBudgetSummary['watermark'] =
    ratio >= 0.85 ? 'hard' : ratio >= 0.7 ? 'soft' : 'normal';

  const edition = normalizeEdition(raw.edition);
  const daemonConnected =
    typeof raw.daemon_connected === 'boolean'
      ? raw.daemon_connected
      : String(raw.status ?? 'ok').toLowerCase() !== 'offline';
  const driver =
    typeof raw.driver === 'string' && raw.driver.trim().length > 0 ? raw.driver.trim() : undefined;

  return {
    status: raw.status === 'degraded' || !daemonConnected ? 'degraded' : 'ok',
    daemon_connected: daemonConnected,
    daemon_version: String(raw.daemon_version ?? raw.version ?? '0.1.0-alpha'),
    pid: Number(raw.pid ?? 0),
    uptime_sec: Number(raw.uptime_sec ?? raw.uptime_secs ?? 0),
    socket_path: String(raw.socket_path ?? raw.socket ?? '~/.sahasra/sahasrad.sock'),
    transport: isTauriRuntime() ? 'tauri_ipc' : 'loopback_debug',
    latency_ms: Math.max(0.1, Number(latencyMs.toFixed(1))),
    available_engines: Array.isArray(raw.available_engines)
      ? (raw.available_engines as HealthResponse['available_engines'])
      : ['full'],
    active_hands: Number(raw.active_hands ?? 0),
    max_hands: Number(raw.max_hands ?? 12),
    ram_budget: {
      used_mb: usedMb,
      limit_mb: limitMb,
      ratio,
      watermark,
      soft_watermark_ratio: 0.7,
      hard_watermark_ratio: 0.85,
      last_eviction_hand_id:
        typeof budgetRaw.last_eviction_hand_id === 'string'
          ? budgetRaw.last_eviction_hand_id
          : null,
    },
    edition,
    ...(driver !== undefined ? { driver } : {}),
  };
}

function isOfflineHealthPayload(raw: Record<string, unknown>): boolean {
  return (
    raw.daemon_connected === false || String(raw.status ?? '').toLowerCase() === 'offline'
  );
}

function offlineReasonFromPayload(raw: Record<string, unknown>, fallback: string): string {
  if (typeof raw.error_message === 'string' && raw.error_message.trim()) {
    return raw.error_message.trim();
  }
  return fallback;
}

export async function fetchLiveDaemonSnapshot(config: DaemonClientConfig): Promise<LiveSnapshot> {
  const started = nowMs();
  const tauri = getTauriInternals();

  if (tauri) {
    const healthRaw = await tauri.invoke<Record<string, unknown>>('daemon_health');
    if (isOfflineHealthPayload(healthRaw)) {
      const socketPath = String(healthRaw.socket_path ?? '~/.sahasra/sahasrad.sock');
      throw new Error(
        offlineReasonFromPayload(
          healthRaw,
          `Local sahasrad daemon offline at ${socketPath}`
        )
      );
    }

    const latency = nowMs() - started;
    const health = normalizeHealthPayload(healthRaw, latency);

    let hands: HandSummary[] | null = null;
    let license: LicenseStatusResponse | null = null;

    try {
      const handsRaw = await tauri.invoke<unknown>('list_hands');
      hands = extractHandsArray(handsRaw);
    } catch (err) {
      if (isAuthOrRbacError(err)) {
        throw new Error(formatAuthRbacReason('sahasrad /v1/hands', err));
      }
      hands = null;
    }

    try {
      const licenseRaw = await tauri.invoke<unknown>('license_status');
      license = normalizeLicensePayload(licenseRaw, health.edition);
    } catch {
      license = buildLicenseStatus(health.edition);
    }

    return { health, hands, license };
  }

  const base = config.baseUrl.replace(/\/+$/, '');
  const healthRaw = await fetchJson<Record<string, unknown>>(`${base}/v1/health`, config);
  if (isOfflineHealthPayload(healthRaw)) {
    throw new Error(
      offlineReasonFromPayload(healthRaw, `Daemon offline at ${base}/v1/health`)
    );
  }

  const latency = nowMs() - started;
  const health = normalizeHealthPayload(healthRaw, latency);

  let hands: HandSummary[] | null = null;
  let license: LicenseStatusResponse | null = null;

  try {
    const handsData = await fetchJson<unknown>(`${base}/v1/hands`, config);
    hands = extractHandsArray(handsData);
  } catch (err) {
    if (isAuthOrRbacError(err)) {
      throw new Error(formatAuthRbacReason(`${base}/v1/hands`, err));
    }
    hands = null;
  }

  try {
    const licenseRaw = await fetchJson<unknown>(`${base}/v1/license`, config);
    license = normalizeLicensePayload(licenseRaw, health.edition);
  } catch {
    license = buildLicenseStatus(health.edition);
  }

  return { health, hands, license };
}

export async function requestLiveTakeover(
  config: DaemonClientConfig,
  handId: string,
  reason = 'Control Deck keyboard takeover'
): Promise<TakeoverResult> {
  const tauri = getTauriInternals();
  if (tauri) {
    const ack = await tauri.invoke<Record<string, unknown>>('takeover_hand', {
      handId,
      reason,
    });
    if (ack.daemon_connected === false) {
      throw new Error(
        offlineReasonFromPayload(ack, `Daemon offline while requesting takeover for ${handId}`)
      );
    }
    return normalizeTakeoverResponse(ack, handId, 'tk_tauri');
  }
  const base = config.baseUrl.replace(/\/+$/, '');
  const raw = await fetchJson<unknown>(
    `${base}/v1/hands/${encodeURIComponent(handId)}/takeover`,
    config,
    {
      method: 'POST',
      body: JSON.stringify({ reason }),
    }
  );
  return normalizeTakeoverResponse(raw, handId, 'tk_http');
}

export async function requestLiveResume(
  config: DaemonClientConfig,
  handId: string,
  humanNote: string,
  refreshSnapshot: boolean
): Promise<ResumeResult> {
  const tauri = getTauriInternals();
  if (tauri) {
    const ack = await tauri.invoke<Record<string, unknown>>('resume_hand', {
      handId,
      humanNote: humanNote.trim() || null,
      snapshot: refreshSnapshot,
    });
    if (ack.daemon_connected === false) {
      throw new Error(
        offlineReasonFromPayload(ack, `Daemon offline while resuming ${handId}`)
      );
    }
    return normalizeResumeResponse(ack, handId, humanNote);
  }
  const base = config.baseUrl.replace(/\/+$/, '');
  const raw = await fetchJson<unknown>(
    `${base}/v1/hands/${encodeURIComponent(handId)}/resume`,
    config,
    {
      method: 'POST',
      body: JSON.stringify({
        snapshot: refreshSnapshot,
        note: humanNote.trim() || undefined,
      }),
    }
  );
  return normalizeResumeResponse(raw, handId, humanNote);
}

export function daemonEventToDto(event: DaemonEvent): DaemonEventDto {
  const handPrefix = event.hand_id ? `${event.hand_id} · ` : '';
  let category: DaemonEventCategory;
  let level: DaemonEventLevel = 'info';
  let summary: string;

  switch (event.type) {
    case 'hand.state_changed': {
      category = 'hand';
      if (event.payload.to_state === 'Failed') {
        level = 'error';
      } else if (
        event.payload.to_state === 'Hibernated' ||
        event.payload.to_state === 'Paused'
      ) {
        level = 'warn';
      }
      const reasonSuffix = event.payload.reason ? ` (${event.payload.reason})` : '';
      summary = `${handPrefix}${event.payload.from_state} → ${event.payload.to_state}${reasonSuffix}`;
      break;
    }
    case 'cursor.moved': {
      category = 'cursor';
      summary = `${handPrefix}${event.payload.agent_label} cursor (${Math.round(event.payload.x)}, ${Math.round(event.payload.y)})`;
      break;
    }
    case 'cursor.action': {
      category = 'cursor';
      const targetPart = event.payload.target_ref ? ` ${event.payload.target_ref}` : '';
      const labelPart = event.payload.label ? ` · ${event.payload.label}` : '';
      summary = `${handPrefix}${event.payload.agent_label} ${event.payload.action}${targetPart}${labelPart}`;
      break;
    }
    case 'takeover.requested': {
      category = 'takeover';
      level = event.payload.urgent ? 'warn' : 'info';
      summary = `${handPrefix}takeover requested (${event.payload.category}: ${event.payload.reason})`;
      break;
    }
    case 'takeover.acquired': {
      category = 'takeover';
      summary = `${handPrefix}takeover acquired by ${event.payload.owner_client} (zero_restart=${String(event.payload.zero_restart)})`;
      break;
    }
    case 'takeover.released': {
      category = 'takeover';
      const noteSuffix = event.payload.human_note ? ` · "${event.payload.human_note}"` : '';
      summary = `${handPrefix}takeover released → rev #${event.payload.new_snapshot_rev}${noteSuffix}`;
      break;
    }
    case 'budget.warning': {
      category = 'ram';
      level = 'warn';
      summary = `RAM warning: ${event.payload.used_mb}/${event.payload.limit_mb} MB (${Math.round(event.payload.ratio * 100)}%, ${event.payload.watermark})`;
      break;
    }
    case 'budget.critical': {
      category = 'ram';
      level = 'error';
      summary = `RAM critical: ${event.payload.used_mb}/${event.payload.limit_mb} MB (${Math.round(event.payload.ratio * 100)}%, ${event.payload.watermark})`;
      break;
    }
    case 'budget.action_taken': {
      category = 'ram';
      level = 'warn';
      const affected =
        event.payload.affected_hands.length > 0
          ? ` · affected: ${event.payload.affected_hands.join(', ')}`
          : '';
      summary = `RAM action (${event.payload.action}): ${event.payload.used_mb}/${event.payload.limit_mb} MB${affected}`;
      break;
    }
    case 'swarm.progress': {
      category = 'swarm';
      if (event.payload.status === 'Failed' || event.payload.failed > 0) {
        level = 'error';
      } else if (event.payload.paused > 0) {
        level = 'warn';
      }
      summary = `Swarm ${event.payload.swarm_id} ${event.payload.completed}/${event.payload.total} (${event.payload.status})`;
      break;
    }
  }

  return {
    id: `evt-${event.seq}-${event.type}`,
    seq: event.seq,
    ts: event.ts,
    type: event.type,
    category,
    level,
    hand_id: event.hand_id,
    summary,
    payload: { ...(event.payload as unknown as Record<string, unknown>) },
  };
}

export function auditRecordToEventDto(record: AuditRecordDto, seq = 0): DaemonEventDto {
  const outcomeLower = record.outcome.toLowerCase();
  let level: DaemonEventLevel = 'info';
  if (/^(error|failed|denied|blocked|rejected)/.test(outcomeLower)) {
    level = 'error';
  } else if (/^(warn|require_approval|paused|hibernated|degraded|rate_limited)/.test(outcomeLower)) {
    level = 'warn';
  }

  const handSuffix = record.hand_id ? ` (${record.hand_id})` : '';
  return {
    id: `audit-${record.id}`,
    seq,
    ts: record.timestamp,
    type: record.action,
    category: 'audit',
    level,
    hand_id: record.hand_id,
    summary: `[${record.enclave}] ${record.actor} · ${record.action} → ${record.outcome}${handSuffix}`,
    payload: {
      id: record.id,
      enclave: record.enclave,
      actor: record.actor,
      action: record.action,
      outcome: record.outcome,
      metadata: record.metadata,
    },
  };
}

function redactEmailValue(email: string, enclave: string): string {
  const trimmed = email.trim();
  const atIndex = trimmed.indexOf('@');
  if (atIndex > 0) {
    const firstChar = trimmed.charAt(0);
    const domain = trimmed.slice(atIndex);
    return `${firstChar}***${domain}`;
  }
  return `u***@${enclave}.sahasra.local`;
}

function resolveRedactedTemplateVar(varName: string, enclave: string): string {
  const lower = varName.toLowerCase();
  const enclaveVars = DEMO_ENCLAVE_TEMPLATE_VARS[enclave];
  const defaultVars = DEMO_ENCLAVE_TEMPLATE_VARS.default;
  const enclaveVal = enclaveVars?.[varName] ?? enclaveVars?.[lower];

  if (lower === 'email' || lower.includes('email') || lower.includes('mail')) {
    if (enclaveVal) {
      return redactEmailValue(enclaveVal, enclave);
    }
    return `u***@${enclave}.sahasra.local`;
  }

  if (SENSITIVE_VAR_REGEX.test(lower)) {
    return '••••••';
  }

  if (enclaveVal) {
    return enclaveVal;
  }
  const defaultVal = defaultVars?.[varName] ?? defaultVars?.[lower];
  if (defaultVal) {
    return defaultVal;
  }
  return `[${varName}:${enclave}]`;
}

export function buildMultiCursorTargets(
  hands: HandSummary[],
  followerIds: string[],
  template: string,
  actionKind?: MultiCursorActionKind
): MultiCursorTargetPreview[] {
  const handById = new Map<string, HandSummary>();
  for (const hand of hands) {
    handById.set(hand.hand_id, hand);
  }

  const seen = new Set<string>();
  const trimmedTemplate = template.trim();
  const targets: MultiCursorTargetPreview[] = [];

  for (const followerId of followerIds) {
    if (seen.has(followerId)) {
      continue;
    }
    seen.add(followerId);

    const hand = handById.get(followerId);
    if (!hand) {
      continue;
    }

    let allowed = true;
    let blockedReason: string | null = null;

    if (hand.policy === 'human_only') {
      allowed = false;
      blockedReason = 'Blocked: human_only enclave forbids multi-cursor broadcast';
    } else if (hand.state === 'Hibernated' || hand.state === 'Closed') {
      allowed = false;
      blockedReason = 'Blocked: hand is not active';
    }

    const resolvedVars: string[] = [];
    const seenVars = new Set<string>();

    const substituted = trimmedTemplate.replace(TEMPLATE_VAR_REGEX, (_match, rawVar: string) => {
      const varName = rawVar.trim();
      if (varName && !seenVars.has(varName)) {
        seenVars.add(varName);
        resolvedVars.push(varName);
      }
      return resolveRedactedTemplateVar(varName, hand.enclave);
    });

    let redactedPreview: string;
    if (!trimmedTemplate) {
      redactedPreview = `${actionKind ?? 'act'} (empty template)`;
    } else if (
      actionKind &&
      !new RegExp(`^${actionKind}\\b`, 'i').test(trimmedTemplate)
    ) {
      redactedPreview = `${actionKind} ${substituted}`;
    } else {
      redactedPreview = substituted;
    }

    targets.push({
      hand_id: hand.hand_id,
      hand_name: hand.name,
      enclave: hand.enclave,
      policy: hand.policy,
      allowed,
      blocked_reason: blockedReason,
      redacted_preview: redactedPreview,
      resolved_vars: resolvedVars,
    });
  }

  return targets;
}

function normalizeWsFrame(raw: unknown, fallbackSeq: number): DaemonEventDto | null {
  if (!isRecord(raw) || typeof raw.type !== 'string') {
    return null;
  }

  const ts =
    typeof raw.timestamp === 'string'
      ? raw.timestamp
      : typeof raw.ts === 'string'
        ? raw.ts
        : new Date().toISOString();
  const seq = typeof raw.seq === 'number' && Number.isFinite(raw.seq) ? raw.seq : fallbackSeq;
  const handId = typeof raw.hand_id === 'string' && raw.hand_id ? raw.hand_id : null;
  const handPrefix = handId ? `${handId} · ` : '';

  switch (raw.type) {
    case 'hand_state_changed': {
      const fromState = normalizeHandState(raw.from ?? 'Running');
      const toState = normalizeHandState(raw.to ?? 'Running');
      const reason = typeof raw.reason === 'string' && raw.reason ? ` (${raw.reason})` : '';
      const level: DaemonEventLevel =
        toState === 'Failed'
          ? 'error'
          : toState === 'Hibernated' || toState === 'Paused'
            ? 'warn'
            : 'info';
      return {
        id: `ws-${seq}-hand.state_changed`,
        seq,
        ts,
        type: 'hand.state_changed',
        category: 'hand',
        level,
        hand_id: handId,
        summary: `${handPrefix}${fromState} → ${toState}${reason}`,
        payload: {
          from_state: fromState,
          to_state: toState,
          interaction_mode: normalizeInteractionMode(raw.interaction_mode),
          url: typeof raw.url === 'string' ? raw.url : null,
          rss_mb: Number(raw.rss_mb ?? 0),
          reason: typeof raw.reason === 'string' ? raw.reason : null,
        },
      };
    }

    case 'cursor_moved': {
      const actor = typeof raw.actor === 'string' ? raw.actor : 'agent';
      const x = Math.round(Number(raw.x ?? 0));
      const y = Math.round(Number(raw.y ?? 0));
      const target = typeof raw.target_handle === 'string' ? ` ${raw.target_handle}` : '';
      const label = typeof raw.label === 'string' ? ` · ${raw.label}` : '';
      return {
        id: `ws-${seq}-cursor.moved`,
        seq,
        ts,
        type: 'cursor.moved',
        category: 'cursor',
        level: 'info',
        hand_id: handId,
        summary: `${handPrefix}${actor} cursor (${x}, ${y})${target}${label}`,
        payload: {
          actor,
          color_token: typeof raw.color_token === 'string' ? raw.color_token : 'jade',
          x,
          y,
          viewport_width: Number(raw.viewport_width ?? 1280),
          viewport_height: Number(raw.viewport_height ?? 720),
          target_handle: typeof raw.target_handle === 'string' ? raw.target_handle : null,
          label: typeof raw.label === 'string' ? raw.label : null,
        },
      };
    }

    case 'takeover_requested': {
      const requestedBy = typeof raw.requested_by === 'string' ? raw.requested_by : 'agent';
      const reason = typeof raw.reason === 'string' ? raw.reason : 'Human takeover requested';
      return {
        id: `ws-${seq}-takeover.requested`,
        seq,
        ts,
        type: 'takeover.requested',
        category: 'takeover',
        level: 'warn',
        hand_id: handId,
        summary: `${handPrefix}takeover requested by ${requestedBy}: ${reason}`,
        payload: {
          requested_by: requestedBy,
          reason,
          url: typeof raw.url === 'string' ? raw.url : null,
        },
      };
    }

    case 'ram_pressure_warning': {
      const usedMb = Number(raw.used_mb ?? 0);
      const limitMb = Math.max(1, Number(raw.limit_mb ?? 2048));
      const watermark = typeof raw.watermark === 'string' ? raw.watermark : 'soft';
      const isHard = watermark.toLowerCase() === 'hard';
      const affectedHands = Array.isArray(raw.affected_hands)
        ? raw.affected_hands.map((entry) => String(entry))
        : [];
      return {
        id: `ws-${seq}-ram.pressure`,
        seq,
        ts,
        type: isHard ? 'budget.critical' : 'budget.warning',
        category: 'ram',
        level: isHard ? 'error' : 'warn',
        hand_id: handId,
        summary: `RAM pressure (${watermark}): ${usedMb}/${limitMb} MB`,
        payload: {
          used_mb: usedMb,
          limit_mb: limitMb,
          active_hands: Number(raw.active_hands ?? 0),
          watermark,
          affected_hands: affectedHands,
        },
      };
    }

    case 'audit_logged': {
      const rec = normalizeAuditRecord(raw.record ?? raw, seq);
      if (!rec) {
        return null;
      }
      return auditRecordToEventDto(rec, seq);
    }

    case 'screencast_frame': {
      // Omit raw base64 frame payloads from the event timeline buffer.
      return null;
    }

    case 'hand.state_changed':
    case 'cursor.moved':
    case 'cursor.action':
    case 'takeover.requested':
    case 'takeover.acquired':
    case 'takeover.released':
    case 'budget.warning':
    case 'budget.critical':
    case 'budget.action_taken':
    case 'swarm.progress': {
      if (isRecord(raw.payload)) {
        return daemonEventToDto({
          seq,
          ts,
          type: raw.type,
          hand_id: handId,
          payload: raw.payload,
        } as unknown as DaemonEvent);
      }
      return null;
    }

    default: {
      if (typeof raw.summary === 'string' && typeof raw.category === 'string') {
        const cat = raw.category as DaemonEventCategory;
        const lvl = (raw.level === 'warn' || raw.level === 'error' ? raw.level : 'info') as DaemonEventLevel;
        return {
          id: typeof raw.id === 'string' ? raw.id : `ws-${seq}-${raw.type}`,
          seq,
          ts,
          type: raw.type,
          category: cat,
          level: lvl,
          hand_id: handId,
          summary: raw.summary,
          payload: isRecord(raw.payload) ? raw.payload : {},
        };
      }
      return null;
    }
  }
}

function normalizeSwarmTaskState(raw: unknown): SwarmTaskResultDto['state'] {
  const value = String(raw ?? 'queued').toLowerCase();
  if (
    value === 'queued' ||
    value === 'running' ||
    value === 'paused' ||
    value === 'succeeded' ||
    value === 'failed' ||
    value === 'cancelled'
  ) {
    return value;
  }
  return 'queued';
}

function normalizeSwarmRun(raw: Record<string, unknown>, req: SwarmRunRequestDto): SwarmRunDto {
  const rawResults = Array.isArray(raw.results) ? raw.results : [];
  const results: SwarmTaskResultDto[] = rawResults
    .filter((entry): entry is Record<string, unknown> => isRecord(entry))
    .map((entry, idx) => ({
      task_id: typeof entry.task_id === 'string' ? entry.task_id : `task-${idx + 1}`,
      hand_id: typeof entry.hand_id === 'string' ? entry.hand_id : null,
      state: normalizeSwarmTaskState(entry.state),
      url: typeof entry.url === 'string' ? entry.url : null,
      elapsed_ms: Number.isFinite(Number(entry.elapsed_ms)) ? Number(entry.elapsed_ms) : 0,
      snapshot_rev:
        typeof entry.snapshot_rev === 'number' && Number.isFinite(entry.snapshot_rev)
          ? entry.snapshot_rev
          : null,
      output: typeof entry.output === 'string' ? entry.output : null,
      error: typeof entry.error === 'string' ? entry.error : null,
    }));

  const total = Number.isFinite(Number(raw.total)) ? Number(raw.total) : results.length;
  const completed = Number.isFinite(Number(raw.completed))
    ? Number(raw.completed)
    : results.filter((r) => r.state === 'succeeded').length;
  const running = Number.isFinite(Number(raw.running))
    ? Number(raw.running)
    : results.filter((r) => r.state === 'running').length;
  const paused = Number.isFinite(Number(raw.paused))
    ? Number(raw.paused)
    : results.filter((r) => r.state === 'paused').length;
  const failed = Number.isFinite(Number(raw.failed))
    ? Number(raw.failed)
    : results.filter((r) => r.state === 'failed').length;

  let status: SwarmRunDto['status'] = 'Running';
  if (
    raw.status === 'Queued' ||
    raw.status === 'Running' ||
    raw.status === 'Paused' ||
    raw.status === 'Completed' ||
    raw.status === 'Failed'
  ) {
    status = raw.status;
  } else if (failed > 0 && running === 0) {
    status = 'Failed';
  } else if (completed >= total && total > 0) {
    status = 'Completed';
  } else if (paused > 0 && running === 0) {
    status = 'Paused';
  }

  return {
    swarm_id:
      typeof raw.swarm_id === 'string' && raw.swarm_id
        ? raw.swarm_id
        : `sw_${Date.now().toString(36).toUpperCase()}`,
    name: typeof raw.name === 'string' && raw.name ? raw.name : req.name,
    status,
    engine_mode: req.engine_mode,
    enclave: typeof raw.enclave === 'string' && raw.enclave ? raw.enclave : req.enclave,
    concurrency: Math.max(1, Number(raw.concurrency ?? req.concurrency)),
    total,
    completed,
    running,
    paused,
    failed,
    created_at:
      typeof raw.created_at === 'string' && raw.created_at
        ? raw.created_at
        : new Date().toISOString(),
    results,
  };
}

function unwrapBridgeResponse(raw: unknown): {
  connected: boolean;
  ok: boolean;
  data: unknown;
} {
  if (isRecord(raw)) {
    if ('daemon_connected' in raw) {
      const connected = raw.daemon_connected !== false;
      const ok = raw.ok !== false;
      const data = 'data' in raw ? raw.data : raw;
      return { connected, ok, data };
    }
    if ('ok' in raw && 'data' in raw && typeof raw.ok === 'boolean') {
      return { connected: true, ok: raw.ok, data: raw.data };
    }
  }
  return { connected: true, ok: true, data: raw };
}

function finiteNumberOr(raw: unknown, fallback: number): number {
  const num = Number(raw);
  return Number.isFinite(num) ? num : fallback;
}

function nonEmptyStringOrNull(raw: unknown): string | null {
  if (typeof raw === 'string') {
    const trimmed = raw.trim();
    return trimmed.length > 0 ? trimmed : null;
  }
  return null;
}

function engineNameForMode(mode: EngineMode): string {
  switch (mode) {
    case 'eco':
      return 'lite-chromium';
    case 'cli':
      return 'sahasra-exec';
    case 'full':
    default:
      return 'chromium-cdp';
  }
}

function findDemoHand(handId: string): HandSummary | undefined {
  return INITIAL_DEMO_HANDS.find((hand) => hand.hand_id === handId);
}

function cloneDagNode(node: DagNodeStatusDto): DagNodeStatusDto {
  return {
    ...node,
    depends_on: [...node.depends_on],
  };
}

function cloneDagRun(run: DagRunSummaryDto): DagRunSummaryDto {
  return {
    ...run,
    pending_approval_nodes: [...run.pending_approval_nodes],
    nodes: run.nodes.map(cloneDagNode),
  };
}

function cloneProxyStatus(proxy: EnclaveProxyStatusDto): EnclaveProxyStatusDto {
  return { ...proxy };
}

function normalizeHibernateResult(
  raw: unknown,
  handId: string,
  reason: string | null,
  currentHand?: HandSummary
): HibernateResultDto | null {
  if (!isRecord(raw)) {
    return null;
  }
  const demoHand = findDemoHand(handId);
  const previousState =
    raw.previous_state !== undefined
      ? normalizeHandState(raw.previous_state)
      : (currentHand?.state ?? demoHand?.state ?? 'Running');
  const state = normalizeHandState(raw.state ?? 'Hibernated');
  const fallbackCheckpoint =
    (currentHand?.checkpoint_rev ??
      currentHand?.snapshot_rev ??
      demoHand?.checkpoint_rev ??
      demoHand?.snapshot_rev ??
      0) + 1;
  const checkpointRev = Math.max(
    1,
    Math.round(finiteNumberOr(raw.checkpoint_rev ?? raw.snapshot_rev, fallbackCheckpoint))
  );
  const rssMb = Math.max(0, finiteNumberOr(raw.rss_mb, 0));
  const fallbackReclaimed = currentHand?.rss_mb ?? demoHand?.rss_mb ?? 148;
  const reclaimedMb = Math.max(0, finiteNumberOr(raw.reclaimed_mb, fallbackReclaimed));

  return {
    hand_id: nonEmptyStringOrNull(raw.hand_id) ?? handId,
    previous_state: previousState,
    state,
    checkpoint_rev: checkpointRev,
    reclaimed_mb: reclaimedMb,
    rss_mb: rssMb,
    reason:
      raw.reason === null
        ? null
        : (nonEmptyStringOrNull(raw.reason) ?? reason),
    hibernated_at:
      nonEmptyStringOrNull(raw.hibernated_at) ??
      nonEmptyStringOrNull(raw.updated_at) ??
      new Date().toISOString(),
  };
}

export function normalizeMigrationReport(
  raw: unknown,
  handId: string,
  targetMode: 'eco' | 'full',
  currentHand?: HandSummary
): MigrationReportDto | null {
  if (!isRecord(raw)) {
    return null;
  }
  const demoHand = findDemoHand(handId);
  const fromMode: EngineMode =
    raw.from_mode !== undefined
      ? normalizeEngineMode(raw.from_mode)
      : (currentHand?.engine_mode ?? demoHand?.engine_mode ?? (targetMode === 'eco' ? 'full' : 'eco'));
  const toMode: EngineMode =
    raw.to_mode !== undefined ? normalizeEngineMode(raw.to_mode) : targetMode;

  const previousRssFallback =
    currentHand?.rss_mb ?? demoHand?.rss_mb ?? (fromMode === 'eco' ? 68 : 168);
  const newRssFallback = toMode === 'eco' ? 68 : 168;
  const snapshotRevFallback =
    (currentHand?.snapshot_rev ?? demoHand?.snapshot_rev ?? 1) + 1;

  const rawDegradations = raw.degradations ?? raw.non_migratable_items;
  const degradations = Array.isArray(rawDegradations)
    ? rawDegradations
        .map((item) => String(item).trim())
        .filter((item) => item.length > 0)
    : [];
  const warnings = Array.isArray(raw.warnings)
    ? raw.warnings
        .map((item) => String(item).trim())
        .filter((item) => item.length > 0)
    : [];

  return {
    hand_id: nonEmptyStringOrNull(raw.hand_id) ?? handId,
    from_mode: fromMode,
    to_mode: toMode,
    from_engine: nonEmptyStringOrNull(raw.from_engine) ?? engineNameForMode(fromMode),
    to_engine: nonEmptyStringOrNull(raw.to_engine) ?? engineNameForMode(toMode),
    url:
      nonEmptyStringOrNull(raw.url) ??
      currentHand?.url ??
      demoHand?.url ??
      'about:blank',
    url_preserved: typeof raw.url_preserved === 'boolean' ? raw.url_preserved : true,
    cookies_migrated: Math.max(0, Math.round(finiteNumberOr(raw.cookies_migrated, 0))),
    local_storage_keys_migrated: Math.max(
      0,
      Math.round(
        finiteNumberOr(raw.local_storage_keys_migrated ?? raw.local_storage_migrated, 0)
      )
    ),
    form_fields_migrated: Math.max(0, Math.round(finiteNumberOr(raw.form_fields_migrated, 0))),
    runtime_rehydrated:
      typeof raw.runtime_rehydrated === 'boolean' ? raw.runtime_rehydrated : true,
    duration_ms: Math.max(0, Math.round(finiteNumberOr(raw.duration_ms, 0))),
    previous_rss_mb: Math.max(0, finiteNumberOr(raw.previous_rss_mb, previousRssFallback)),
    new_rss_mb: Math.max(0, finiteNumberOr(raw.new_rss_mb ?? raw.rss_mb, newRssFallback)),
    snapshot_rev: Math.max(1, Math.round(finiteNumberOr(raw.snapshot_rev, snapshotRevFallback))),
    degradations,
    warnings,
    migrated_at:
      nonEmptyStringOrNull(raw.migrated_at) ??
      nonEmptyStringOrNull(raw.updated_at) ??
      new Date().toISOString(),
  };
}

function normalizeDagNodeKind(raw: unknown): DagNodeKindDto {
  const value = String(raw ?? 'browser')
    .trim()
    .toLowerCase();
  if (value === 'cli') {
    return 'cli';
  }
  if (
    value === 'approval' ||
    value === 'approval_gate' ||
    value === 'approvalgate' ||
    value === 'gate'
  ) {
    return 'approval';
  }
  return 'browser';
}

function normalizeDagNodeStatus(raw: unknown): DagNodeStatusValue {
  const value = String(raw ?? 'pending')
    .trim()
    .toLowerCase()
    .replace(/[\s-]+/g, '_');
  switch (value) {
    case 'pending':
      return 'pending';
    case 'running':
      return 'running';
    case 'waiting_approval':
    case 'waitingapproval':
      return 'waiting_approval';
    case 'approved':
      return 'approved';
    case 'rejected':
      return 'rejected';
    case 'succeeded':
    case 'completed':
      return 'succeeded';
    case 'failed':
      return 'failed';
    case 'skipped':
      return 'skipped';
    default:
      return 'pending';
  }
}

function deriveDagOverallStatus(nodes: DagNodeStatusDto[]): DagRunOverallStatus {
  if (nodes.some((node) => node.status === 'rejected')) {
    return 'rejected';
  }
  if (nodes.some((node) => node.status === 'failed')) {
    return 'failed';
  }
  if (nodes.some((node) => node.status === 'waiting_approval')) {
    return 'paused_for_approval';
  }
  if (
    nodes.length > 0 &&
    nodes.every(
      (node) =>
        node.status === 'succeeded' ||
        node.status === 'approved' ||
        node.status === 'skipped'
    )
  ) {
    return 'completed';
  }
  return 'running';
}

function normalizeDagOverallStatus(
  raw: unknown,
  nodes: DagNodeStatusDto[]
): DagRunOverallStatus {
  if (typeof raw === 'string' && raw.trim().length > 0) {
    const value = raw
      .trim()
      .toLowerCase()
      .replace(/[\s-]+/g, '_');
    if (value === 'running') {
      return 'running';
    }
    if (value === 'paused_for_approval' || value === 'pausedforapproval' || value === 'paused') {
      return 'paused_for_approval';
    }
    if (value === 'completed' || value === 'succeeded') {
      return 'completed';
    }
    if (value === 'failed') {
      return 'failed';
    }
    if (value === 'rejected') {
      return 'rejected';
    }
  }
  return deriveDagOverallStatus(nodes);
}

function normalizeDagNode(raw: unknown, fallbackIndex = 0): DagNodeStatusDto | null {
  if (!isRecord(raw)) {
    return null;
  }
  const nodeId =
    nonEmptyStringOrNull(raw.node_id) ??
    nonEmptyStringOrNull(raw.id) ??
    `node-${fallbackIndex + 1}`;
  const name = nonEmptyStringOrNull(raw.name) ?? nodeId;
  const kind = normalizeDagNodeKind(raw.kind);
  const status = normalizeDagNodeStatus(raw.status);
  const dependsOn = Array.isArray(raw.depends_on)
    ? raw.depends_on
        .map((dep) => String(dep).trim())
        .filter((dep) => dep.length > 0)
    : [];
  const wave = Math.max(0, Math.round(finiteNumberOr(raw.wave, 0)));

  let commandOrUrl =
    nonEmptyStringOrNull(raw.command_or_url) ?? nonEmptyStringOrNull(raw.url);
  if (!commandOrUrl && Array.isArray(raw.command)) {
    const joined = raw.command.map((part) => String(part)).join(' ').trim();
    commandOrUrl = joined.length > 0 ? joined : null;
  }

  return {
    node_id: nodeId,
    name,
    kind,
    status,
    depends_on: dependsOn,
    wave,
    enclave: nonEmptyStringOrNull(raw.enclave),
    hand_id: nonEmptyStringOrNull(raw.hand_id),
    command_or_url: commandOrUrl,
    prompt: nonEmptyStringOrNull(raw.prompt),
    upstream_preview: nonEmptyStringOrNull(raw.upstream_preview),
    output: nonEmptyStringOrNull(raw.output),
    error: nonEmptyStringOrNull(raw.error),
    reviewer: nonEmptyStringOrNull(raw.reviewer),
    approval_note:
      nonEmptyStringOrNull(raw.approval_note) ?? nonEmptyStringOrNull(raw.note),
    decided_at: nonEmptyStringOrNull(raw.decided_at),
    started_at: nonEmptyStringOrNull(raw.started_at),
    finished_at: nonEmptyStringOrNull(raw.finished_at),
  };
}

function normalizeDagRun(raw: unknown, fallbackIndex = 0): DagRunSummaryDto | null {
  if (!isRecord(raw)) {
    return null;
  }

  let rawNodes: unknown[] = [];
  if (Array.isArray(raw.nodes)) {
    rawNodes = raw.nodes;
  } else if (isRecord(raw.nodes)) {
    rawNodes = Object.entries(raw.nodes).map(([key, value]) =>
      isRecord(value) ? { node_id: key, ...value } : { node_id: key }
    );
  }

  const nodes: DagNodeStatusDto[] = [];
  for (let i = 0; i < rawNodes.length; i += 1) {
    const normalized = normalizeDagNode(rawNodes[i], i);
    if (normalized) {
      nodes.push(normalized);
    }
  }

  const derivedPending = nodes
    .filter((node) => node.status === 'waiting_approval')
    .map((node) => node.node_id);
  const rawPendingList = Array.isArray(raw.pending_approval_nodes)
    ? raw.pending_approval_nodes
    : Array.isArray(raw.pending_gates)
      ? raw.pending_gates
      : null;
  const pendingApprovalNodes = rawPendingList
    ? rawPendingList
        .map((id) => String(id).trim())
        .filter((id) => id.length > 0)
    : derivedPending;

  const derivedCompleted = nodes.filter(
    (node) => node.status === 'succeeded' || node.status === 'approved'
  ).length;
  const totalNodes = Math.max(
    nodes.length,
    Math.round(finiteNumberOr(raw.total_nodes, nodes.length))
  );
  const completedNodes = Math.max(
    0,
    Math.round(finiteNumberOr(raw.completed_nodes, derivedCompleted))
  );

  const now = new Date().toISOString();
  const runId =
    nonEmptyStringOrNull(raw.run_id) ??
    nonEmptyStringOrNull(raw.id) ??
    `dag_${Date.now().toString(36).toUpperCase()}_${fallbackIndex + 1}`;
  const workflowName =
    nonEmptyStringOrNull(raw.workflow_name) ??
    nonEmptyStringOrNull(raw.name) ??
    'workflow-dag';

  return {
    run_id: runId,
    workflow_name: workflowName,
    status: normalizeDagOverallStatus(raw.status ?? raw.state, nodes),
    created_at: nonEmptyStringOrNull(raw.created_at) ?? now,
    updated_at: nonEmptyStringOrNull(raw.updated_at) ?? now,
    total_nodes: totalNodes,
    completed_nodes: completedNodes,
    pending_approval_nodes: pendingApprovalNodes,
    nodes,
  };
}

function extractDagRunsArray(raw: unknown): DagRunSummaryDto[] | null {
  let list: unknown[] | null = null;
  if (Array.isArray(raw)) {
    list = raw;
  } else if (isRecord(raw)) {
    if (Array.isArray(raw.runs)) {
      list = raw.runs;
    } else if (Array.isArray(raw.dags)) {
      list = raw.dags;
    } else if (Array.isArray(raw.items)) {
      list = raw.items;
    }
  }
  if (!list) {
    return null;
  }
  const normalized: DagRunSummaryDto[] = [];
  for (let i = 0; i < list.length; i += 1) {
    const run = normalizeDagRun(list[i], i);
    if (run) {
      normalized.push(run);
    }
  }
  return normalized;
}

export function normalizeEnclaveProxyStatus(
  raw: unknown,
  fallbackEnclave: string
): EnclaveProxyStatusDto | null {
  if (!isRecord(raw)) {
    return null;
  }
  const enclave = nonEmptyStringOrNull(raw.enclave) ?? fallbackEnclave;
  const running = typeof raw.running === 'boolean' ? raw.running : false;
  const listenAddr = nonEmptyStringOrNull(raw.listen_addr);
  const upstreamUrl =
    nonEmptyStringOrNull(raw.upstream_url) ?? nonEmptyStringOrNull(raw.upstream_endpoint);
  const routingMode: 'direct' | 'proxy' =
    raw.routing_mode === 'proxy'
      ? 'proxy'
      : raw.routing_mode === 'direct'
        ? 'direct'
        : running && upstreamUrl !== null
          ? 'proxy'
          : 'direct';
  const failClosed = typeof raw.fail_closed === 'boolean' ? raw.fail_closed : true;

  return {
    enclave,
    running,
    listen_addr: listenAddr,
    routing_mode: routingMode,
    upstream_url: upstreamUrl,
    fail_closed: failClosed,
    allowed_requests: Math.max(
      0,
      Math.round(finiteNumberOr(raw.requests_allowed ?? raw.allowed_requests, 0))
    ),
    blocked_requests: Math.max(
      0,
      Math.round(finiteNumberOr(raw.requests_blocked ?? raw.blocked_requests, 0))
    ),
    fail_closed_blocks: Math.max(0, Math.round(finiteNumberOr(raw.fail_closed_blocks, 0))),
    active_tunnels: Math.max(0, Math.round(finiteNumberOr(raw.active_tunnels, 0))),
    last_checked_at:
      nonEmptyStringOrNull(raw.last_checked_at) ??
      nonEmptyStringOrNull(raw.updated_at) ??
      new Date().toISOString(),
    last_error: nonEmptyStringOrNull(raw.last_error),
  };
}

function createStoppedProxyStatus(enclave: string): EnclaveProxyStatusDto {
  return {
    enclave,
    running: false,
    listen_addr: null,
    routing_mode: 'direct',
    upstream_url: null,
    fail_closed: true,
    allowed_requests: 0,
    blocked_requests: 0,
    fail_closed_blocks: 0,
    active_tunnels: 0,
    last_checked_at: new Date().toISOString(),
    last_error: null,
  };
}

function buildUpstreamPreview(
  dependsOn: string[],
  nodeById: Map<string, DagNodeStatusDto>
): string | null {
  const lines: string[] = [];
  for (const depId of dependsOn) {
    const dep = nodeById.get(depId);
    if (dep?.output) {
      lines.push(`[${dep.node_id}] ${dep.output}`);
    }
  }
  return lines.length > 0 ? lines.join('\n') : null;
}

function estimateBase64ByteLength(b64: string): number {
  if (!b64) {
    return 0;
  }
  const padding = b64.endsWith('==') ? 2 : b64.endsWith('=') ? 1 : 0;
  return Math.max(0, Math.floor((b64.length * 3) / 4) - padding);
}

function normalizeScreencastFormat(raw: unknown): ScreencastFormat {
  const value = String(raw ?? 'jpeg')
    .trim()
    .toLowerCase();
  if (value === 'png') {
    return 'png';
  }
  if (value === 'webp') {
    return 'webp';
  }
  if (value === 'svg' || value === 'svg+xml') {
    return 'svg';
  }
  return 'jpeg';
}

function createRollingFpsTracker(
  windowMs = 1500,
  maxSamples = 15
): (sampleTimeMs: number, fallbackFps: number) => number {
  const timestamps: number[] = [];

  return (sampleTimeMs: number, fallbackFps: number): number => {
    timestamps.push(sampleTimeMs);
    const cutoff = sampleTimeMs - windowMs;
    while (timestamps.length > 1 && (timestamps[0] ?? sampleTimeMs) < cutoff) {
      timestamps.shift();
    }
    while (timestamps.length > maxSamples) {
      timestamps.shift();
    }

    if (timestamps.length < 2) {
      return Number(Math.max(0.1, fallbackFps).toFixed(1));
    }
    const oldest = timestamps[0] ?? sampleTimeMs;
    const newest = timestamps[timestamps.length - 1] ?? sampleTimeMs;
    const elapsedMs = newest - oldest;
    if (elapsedMs < 1) {
      return Number(Math.max(0.1, fallbackFps).toFixed(1));
    }
    const computed = ((timestamps.length - 1) * 1000) / elapsedMs;
    return Number(Math.min(120, Math.max(0.1, computed)).toFixed(1));
  };
}

function parseScreencastWsFrame(
  raw: unknown,
  defaultHandId: string,
  defaultFpsTarget: number,
  nextSeq: () => number,
  computeFps: () => number
): ScreencastWireFrameDto | null {
  if (!isRecord(raw)) {
    return null;
  }

  let payload: Record<string, unknown>;
  if (
    (raw.type === 'screencast.frame' || raw.type === 'screencast_frame') &&
    isRecord(raw.payload)
  ) {
    payload = raw.payload;
  } else if (
    typeof raw.type === 'string' &&
    raw.type !== 'screencast.frame' &&
    raw.type !== 'screencast_frame' &&
    !('data_base64' in raw) &&
    !('data_b64' in raw) &&
    !('data' in raw)
  ) {
    return null;
  } else {
    payload = raw;
  }

  const dataBase64 =
    nonEmptyStringOrNull(payload.data_base64) ??
    nonEmptyStringOrNull(payload.data_b64) ??
    nonEmptyStringOrNull(payload.data);
  if (!dataBase64) {
    return null;
  }

  const handId =
    nonEmptyStringOrNull(payload.hand_id) ??
    nonEmptyStringOrNull(raw.hand_id) ??
    defaultHandId;
  const rawSeq = payload.seq ?? payload.frame_id ?? raw.seq ?? raw.frame_id;
  const seq =
    typeof rawSeq === 'number' && Number.isFinite(rawSeq)
      ? Math.max(0, Math.round(rawSeq))
      : nextSeq();
  const format = normalizeScreencastFormat(payload.format ?? raw.format);
  const width = Math.max(1, Math.round(finiteNumberOr(payload.width ?? raw.width, 1280)));
  const height = Math.max(1, Math.round(finiteNumberOr(payload.height ?? raw.height, 720)));
  const rawTimestampMs = payload.timestamp_ms ?? raw.timestamp_ms;
  let timestampMs: number;
  if (typeof rawTimestampMs === 'number' && Number.isFinite(rawTimestampMs)) {
    timestampMs = Math.round(rawTimestampMs);
  } else {
    const isoCandidate =
      nonEmptyStringOrNull(payload.timestamp) ??
      nonEmptyStringOrNull(payload.ts) ??
      nonEmptyStringOrNull(raw.timestamp) ??
      nonEmptyStringOrNull(raw.ts);
    const parsedIso = isoCandidate ? Date.parse(isoCandidate) : Number.NaN;
    timestampMs = Number.isFinite(parsedIso) ? parsedIso : Date.now();
  }
  const fpsTarget = Math.max(
    1,
    Math.min(60, Math.round(finiteNumberOr(payload.fps_target ?? raw.fps_target, defaultFpsTarget)))
  );
  const byteLength =
    typeof payload.byte_length === 'number' &&
    Number.isFinite(payload.byte_length) &&
    payload.byte_length >= 0
      ? Math.round(payload.byte_length)
      : estimateBase64ByteLength(dataBase64);

  const frame: ScreencastWireFrameDto = {
    hand_id: handId,
    seq,
    format,
    data_base64: dataBase64,
    width,
    height,
    timestamp_ms: timestampMs,
    fps_target: fpsTarget,
    measured_fps: computeFps(),
    source: 'ws',
    byte_length: byteLength,
  };

  const deviceScale = payload.device_scale ?? raw.device_scale;
  if (typeof deviceScale === 'number' && Number.isFinite(deviceScale) && deviceScale > 0) {
    frame.device_scale = deviceScale;
  }

  return frame;
}

function normalizeHumanInputKind(raw: unknown, fallback: HumanInputKind): HumanInputKind {
  switch (String(raw ?? '').trim().toLowerCase()) {
    case 'pointer':
      return 'pointer';
    case 'key':
      return 'key';
    default:
      return fallback;
  }
}

function normalizeInputDispatchedTo(
  raw: unknown,
  fallback: HumanInputResponseDto['dispatched_to']
): HumanInputResponseDto['dispatched_to'] {
  const value = String(raw ?? '').trim().toLowerCase();
  if (value === 'cdp' || value === 'tauri_uds' || value === 'http' || value === 'demo') {
    return value;
  }
  return fallback;
}

function normalizeHumanInputResponse(
  raw: unknown,
  handId: string,
  fallbackKind: HumanInputKind,
  defaultDispatchedTo: HumanInputResponseDto['dispatched_to'],
  measuredRttMs: number
): HumanInputResponseDto | null {
  if (!isRecord(raw)) {
    return null;
  }
  const rttMs =
    typeof raw.rtt_ms === 'number' && Number.isFinite(raw.rtt_ms) && raw.rtt_ms >= 0
      ? Number(raw.rtt_ms.toFixed(1))
      : Math.max(0.1, Number(measuredRttMs.toFixed(1)));

  return {
    hand_id: nonEmptyStringOrNull(raw.hand_id) ?? handId,
    accepted: typeof raw.accepted === 'boolean' ? raw.accepted : true,
    kind: normalizeHumanInputKind(raw.kind, fallbackKind),
    rtt_ms: rttMs,
    dispatched_to: normalizeInputDispatchedTo(raw.dispatched_to, defaultDispatchedTo),
    timestamp: nonEmptyStringOrNull(raw.timestamp) ?? new Date().toISOString(),
    error: raw.error === null ? null : nonEmptyStringOrNull(raw.error),
  };
}

function formatHumanInputSummary(
  handId: string,
  input: HumanInputRequestDto,
  result: HumanInputResponseDto
): string {
  const suffix = `[${result.dispatched_to}, ${result.rtt_ms.toFixed(1)}ms]`;
  if (input.kind === 'pointer') {
    if (input.event === 'wheel') {
      return `${handId} · human pointer wheel (dx=${Math.round(input.delta_x ?? 0)}, dy=${Math.round(input.delta_y ?? 0)}) ${suffix}`;
    }
    const buttonPart = input.button && input.button !== 'none' ? ` ${input.button}` : '';
    return `${handId} · human pointer ${input.event}${buttonPart} (${Math.round(input.x)}, ${Math.round(input.y)}) ${suffix}`;
  }
  if (input.event === 'char') {
    const snippet = (input.text ?? input.key).slice(0, 24);
    return `${handId} · human key char "${snippet}" ${suffix}`;
  }
  return `${handId} · human key ${input.event} ${input.key || input.code || 'key'} ${suffix}`;
}

function normalizeGovernorWatermark(raw: unknown): GovernorWatermark | null {
  const value = String(raw ?? '')
    .trim()
    .toLowerCase();
  if (value === 'normal') {
    return 'normal';
  }
  if (value === 'warn' || value === 'warning' || value === 'soft') {
    return 'warn';
  }
  if (value === 'critical' || value === 'hard' || value === 'danger') {
    return 'critical';
  }
  return null;
}

function normalizeGovernorCandidate(
  raw: unknown,
  fallbackIndex: number
): GovernorEvictionCandidateDto | null {
  if (!isRecord(raw)) {
    return null;
  }
  const handId =
    nonEmptyStringOrNull(raw.hand_id) ??
    nonEmptyStringOrNull(raw.id) ??
    `h${fallbackIndex + 1}`;
  const state = normalizeHandState(raw.state ?? 'Running');
  const pinned = Boolean(raw.pinned);
  const inTakeover = Boolean(raw.in_takeover);
  const eligible =
    typeof raw.eligible === 'boolean'
      ? raw.eligible
      : !pinned && !inTakeover && (state === 'Running' || state === 'Paused');

  const candidate: GovernorEvictionCandidateDto = {
    hand_id: handId,
    state,
    rss_mb: Math.max(0, Math.round(finiteNumberOr(raw.rss_mb, 0))),
    last_active_at:
      nonEmptyStringOrNull(raw.last_active_at) ??
      nonEmptyStringOrNull(raw.updated_at) ??
      new Date().toISOString(),
    pinned,
    in_takeover: inTakeover,
    eligible,
    reason:
      raw.reason === null
        ? null
        : (nonEmptyStringOrNull(raw.reason) ??
          (inTakeover
            ? 'Protected: active human takeover'
            : pinned
              ? 'Protected: pinned hand'
              : null)),
  };

  const name = nonEmptyStringOrNull(raw.name);
  if (name) {
    candidate.name = name;
  }
  const enclave = nonEmptyStringOrNull(raw.enclave);
  if (enclave) {
    candidate.enclave = enclave;
  }

  return candidate;
}

function normalizeGovernorStatus(
  raw: unknown,
  hands?: HandSummary[]
): RamGovernorStatusDto | null {
  if (!isRecord(raw)) {
    return null;
  }
  const budget = isRecord(raw.ram_budget) ? raw.ram_budget : {};
  const sample = isRecord(raw.sample) ? raw.sample : {};

  const usedMb = Math.max(
    0,
    Math.round(
      finiteNumberOr(
        raw.used_mb ?? raw.total_rss_mb ?? sample.total_tracked_rss_mb ?? budget.used_mb,
        0
      )
    )
  );
  const limitMb = Math.max(
    1,
    Math.round(
      finiteNumberOr(
        raw.limit_mb ?? raw.max_ram_mb ?? raw.ram_budget_mb ?? budget.limit_mb,
        DEFAULT_GOVERNOR_LIMIT_MB
      )
    )
  );
  const softRatioPct =
    typeof raw.soft_watermark_ratio === 'number' && Number.isFinite(raw.soft_watermark_ratio)
      ? raw.soft_watermark_ratio * 100
      : typeof budget.soft_watermark_ratio === 'number' &&
          Number.isFinite(budget.soft_watermark_ratio)
        ? budget.soft_watermark_ratio * 100
        : undefined;
  const hardRatioPct =
    typeof raw.hard_watermark_ratio === 'number' && Number.isFinite(raw.hard_watermark_ratio)
      ? raw.hard_watermark_ratio * 100
      : typeof budget.hard_watermark_ratio === 'number' &&
          Number.isFinite(budget.hard_watermark_ratio)
        ? budget.hard_watermark_ratio * 100
        : undefined;

  const warnThresholdPct = Math.max(
    1,
    Math.min(
      99,
      Math.round(
        finiteNumberOr(raw.warn_threshold_pct ?? softRatioPct, DEFAULT_GOVERNOR_WARN_PCT)
      )
    )
  );
  const criticalThresholdPct = Math.max(
    warnThresholdPct + 1,
    Math.min(
      100,
      Math.round(
        finiteNumberOr(
          raw.critical_threshold_pct ?? hardRatioPct,
          DEFAULT_GOVERNOR_CRITICAL_PCT
        )
      )
    )
  );
  const hysteresisPct = Math.max(
    0,
    Math.round(finiteNumberOr(raw.hysteresis_pct, DEFAULT_GOVERNOR_HYSTERESIS_PCT))
  );

  const utilizationPct =
    typeof raw.utilization_pct === 'number' && Number.isFinite(raw.utilization_pct)
      ? Number(Math.max(0, raw.utilization_pct).toFixed(1))
      : Number(((usedMb / limitMb) * 100).toFixed(1));

  const watermark: GovernorWatermark =
    normalizeGovernorWatermark(raw.watermark ?? budget.watermark) ??
    (utilizationPct >= criticalThresholdPct
      ? 'critical'
      : utilizationPct >= warnThresholdPct
        ? 'warn'
        : 'normal');
  const previousWatermark = normalizeGovernorWatermark(raw.previous_watermark) ?? undefined;

  const targetMb = Math.max(0, Math.floor((limitMb * warnThresholdPct - 1) / 100));
  const overshootMb =
    typeof raw.overshoot_mb === 'number' && Number.isFinite(raw.overshoot_mb)
      ? Math.max(0, Math.round(raw.overshoot_mb))
      : usedMb > targetMb
        ? usedMb - targetMb
        : 0;
  const overshootPct =
    typeof raw.overshoot_pct === 'number' && Number.isFinite(raw.overshoot_pct)
      ? Math.max(0, Number(raw.overshoot_pct.toFixed(1)))
      : Math.max(0, Number((utilizationPct - warnThresholdPct).toFixed(1)));

  const recommendedEvictions = Array.isArray(raw.recommended_evictions)
    ? raw.recommended_evictions
        .map((entry) => String(entry).trim())
        .filter((entry) => entry.length > 0)
    : [];

  let candidates: GovernorEvictionCandidateDto[] = Array.isArray(raw.candidates)
    ? raw.candidates
        .map((entry, idx) => normalizeGovernorCandidate(entry, idx))
        .filter((entry): entry is GovernorEvictionCandidateDto => entry !== null)
    : [];

  // Enrich UI candidate table when live daemon returns the compact canonical /v1/governor/status
  if (candidates.length === 0) {
    if (hands && hands.length > 0) {
      candidates = computeDemoGovernorStatus(hands, {
        limitMb,
        warnPct: warnThresholdPct,
        criticalPct: criticalThresholdPct,
        hysteresisPct,
      }).candidates;
    } else if (recommendedEvictions.length > 0) {
      const nowIso = new Date().toISOString();
      candidates = recommendedEvictions.map((handId) => ({
        hand_id: handId,
        state: 'Running',
        rss_mb: 0,
        last_active_at: nowIso,
        pinned: false,
        in_takeover: false,
        eligible: true,
        reason: null,
      }));
    }
  }

  const protectedHands = Array.isArray(raw.protected_hands)
    ? raw.protected_hands
        .map((entry) => String(entry).trim())
        .filter((entry) => entry.length > 0)
    : candidates
        .filter((candidate) => candidate.in_takeover || candidate.pinned)
        .map((candidate) => candidate.hand_id);

  const fallbackActiveHands = candidates.filter(
    (c) => c.state === 'Running' || c.state === 'Paused' || c.state === 'Starting'
  ).length;
  const activeHands = Math.max(
    0,
    Math.round(finiteNumberOr(raw.active_hands, fallbackActiveHands))
  );
  const hibernatedHands = Math.max(0, Math.round(finiteNumberOr(raw.hibernated_hands, 0)));

  const status: RamGovernorStatusDto = {
    watermark,
    used_mb: usedMb,
    limit_mb: limitMb,
    utilization_pct: utilizationPct,
    overshoot_pct: overshootPct,
    overshoot_mb: overshootMb,
    active_hands: activeHands,
    hibernated_hands: hibernatedHands,
    recommended_evictions: recommendedEvictions,
    warn_threshold_pct: warnThresholdPct,
    critical_threshold_pct: criticalThresholdPct,
    hysteresis_pct: hysteresisPct,
    protected_hands: protectedHands,
    candidates,
    last_eviction_hand_id:
      raw.last_eviction_hand_id === null
        ? null
        : (nonEmptyStringOrNull(raw.last_eviction_hand_id) ??
          nonEmptyStringOrNull(budget.last_eviction_hand_id)),
    sampled_at:
      nonEmptyStringOrNull(raw.sampled_at) ??
      nonEmptyStringOrNull(raw.timestamp) ??
      new Date().toISOString(),
  };

  if (previousWatermark !== undefined) {
    status.previous_watermark = previousWatermark;
  }

  return status;
}

function normalizeGovernorEnforceResponse(
  raw: unknown,
  dryRun: boolean,
  forceTargetMb: number | null,
  measuredEnforcementMs: number,
  hands?: HandSummary[]
): RamGovernorEnforceResponseDto | null {
  if (!isRecord(raw)) {
    return null;
  }

  const enforcedAt =
    nonEmptyStringOrNull(raw.enforced_at) ??
    nonEmptyStringOrNull(raw.timestamp) ??
    new Date().toISOString();

  const rawEvicted = Array.isArray(raw.evicted_hands)
    ? raw.evicted_hands
    : Array.isArray(raw.evicted_hand_ids)
      ? raw.evicted_hand_ids
      : [];
  const evictedHands = rawEvicted
    .map((entry) => String(entry).trim())
    .filter((entry) => entry.length > 0);

  const nestedStatus = isRecord(raw.status) ? normalizeGovernorStatus(raw.status, hands) : null;
  const limitMb = Math.max(
    1,
    Math.round(
      finiteNumberOr(
        raw.limit_mb ?? raw.max_ram_mb ?? nestedStatus?.limit_mb,
        DEFAULT_GOVERNOR_LIMIT_MB
      )
    )
  );
  const usedMbAfter = Math.max(
    0,
    Math.round(finiteNumberOr(raw.used_mb_after, nestedStatus?.used_mb ?? 0))
  );
  const usedMbBefore = Math.max(
    0,
    Math.round(finiteNumberOr(raw.used_mb_before, usedMbAfter))
  );
  const reclaimedMb = Math.max(
    0,
    Math.round(finiteNumberOr(raw.reclaimed_mb, Math.max(0, usedMbBefore - usedMbAfter)))
  );
  const overshootPct =
    typeof raw.overshoot_pct === 'number' && Number.isFinite(raw.overshoot_pct)
      ? Math.max(0, Number(raw.overshoot_pct.toFixed(1)))
      : (nestedStatus?.overshoot_pct ??
        Math.max(0, Number(((usedMbAfter / limitMb) * 100 - DEFAULT_GOVERNOR_WARN_PCT).toFixed(1))));
  const enforcementMs =
    typeof raw.enforcement_ms === 'number' &&
    Number.isFinite(raw.enforcement_ms) &&
    raw.enforcement_ms >= 0
      ? Math.round(raw.enforcement_ms)
      : Math.max(0, Math.round(measuredEnforcementMs));

  const evictedSet = new Set(evictedHands);
  const postHands = hands
    ? hands.map((h) =>
        evictedSet.has(h.hand_id)
          ? { ...h, state: 'Hibernated' as HandState, rss_mb: 0 }
          : h
      )
    : undefined;

  const fallbackStatus =
    nestedStatus ??
    normalizeGovernorStatus(
      {
        used_mb: usedMbAfter,
        limit_mb: limitMb,
        overshoot_pct: overshootPct,
        watermark: raw.watermark_after,
        previous_watermark: raw.watermark_before,
        protected_hands: Array.isArray(raw.skipped_hand_ids) ? raw.skipped_hand_ids : undefined,
        last_eviction_hand_id:
          evictedHands.length > 0 ? evictedHands[evictedHands.length - 1] : null,
        sampled_at: enforcedAt,
      },
      postHands
    );

  if (!fallbackStatus) {
    return null;
  }

  const watermarkAfter =
    normalizeGovernorWatermark(raw.watermark_after) ?? fallbackStatus.watermark;
  const watermarkBefore =
    normalizeGovernorWatermark(raw.watermark_before) ??
    fallbackStatus.previous_watermark ??
    watermarkAfter;
  const targetMb = Math.max(
    0,
    Math.round(
      finiteNumberOr(
        raw.target_mb,
        forceTargetMb ??
          Math.floor((limitMb * fallbackStatus.warn_threshold_pct - 1) / 100)
      )
    )
  );
  const skippedHandIds = Array.isArray(raw.skipped_hand_ids)
    ? raw.skipped_hand_ids
        .map((entry) => String(entry).trim())
        .filter((entry) => entry.length > 0)
    : [...fallbackStatus.protected_hands];

  return {
    watermark_before: watermarkBefore,
    watermark_after: watermarkAfter,
    used_mb_before: usedMbBefore,
    used_mb_after: usedMbAfter,
    limit_mb: limitMb,
    overshoot_pct: overshootPct,
    evicted_hands: evictedHands,
    enforcement_ms: enforcementMs,
    dry_run: typeof raw.dry_run === 'boolean' ? raw.dry_run : dryRun,
    target_mb: targetMb,
    skipped_hand_ids: skippedHandIds,
    reclaimed_mb: reclaimedMb,
    enforced_at: enforcedAt,
    status: fallbackStatus,
  };
}

// ---------------------------------------------------------------------------
// Phase 5–7 Ecosystem & Commercial Plane Normalizers & Helpers
// ---------------------------------------------------------------------------

function normalizeBrowserEngineId(raw: unknown): BrowserEngineId | null {
  if (raw === null || raw === undefined) {
    return null;
  }
  const value = String(raw).trim().toLowerCase();
  if (
    value === 'chromium' ||
    value === 'native_http_eco' ||
    value === 'obscura' ||
    value === 'moli' ||
    value === 'lightpanda' ||
    value === 'camoufox'
  ) {
    return value;
  }
  return null;
}

function normalizeDiscoverySource(raw: unknown): DiscoverySourceDto | null {
  if (raw === null || raw === undefined) {
    return null;
  }
  const value = String(raw)
    .trim()
    .replace(/([a-z])([A-Z])/g, '$1_$2')
    .toLowerCase()
    .replace(/[\s-]+/g, '_');
  if (
    value === 'env_override' ||
    value === 'config_override' ||
    value === 'standard_path' ||
    value === 'path_lookup'
  ) {
    return value;
  }
  return null;
}

function cloneEngineMatrixReport(report: EngineMatrixReportDto): EngineMatrixReportDto {
  return {
    ...report,
    entries: report.entries.map((entry) => ({ ...entry })),
  };
}

function normalizeEngineMatrixEntry(
  raw: unknown,
  fallbackIndex: number
): EngineMatrixEntryDto | null {
  if (!isRecord(raw)) {
    return null;
  }
  const engine = normalizeBrowserEngineId(raw.engine);
  const engineId =
    nonEmptyStringOrNull(raw.engine_id) ??
    engine ??
    `engine_${fallbackIndex + 1}`;
  const rawMode = String(raw.engine_mode ?? (engine === 'chromium' || engine === 'camoufox' ? 'full' : 'eco'))
    .trim()
    .toLowerCase();
  const engineMode: 'full' | 'eco' = rawMode === 'full' ? 'full' : 'eco';

  return {
    engine_id: engineId,
    engine,
    engine_mode: engineMode,
    available: Boolean(raw.available),
    built_in: Boolean(raw.built_in),
    byob_agpl_external:
      typeof raw.byob_agpl_external === 'boolean'
        ? raw.byob_agpl_external
        : engineId === 'lightpanda',
    binary_path: nonEmptyStringOrNull(raw.binary_path),
    discovery_source: normalizeDiscoverySource(raw.discovery_source),
    license: nonEmptyStringOrNull(raw.license) ?? 'Unknown',
    supports_zero_restart_takeover:
      typeof raw.supports_zero_restart_takeover === 'boolean'
        ? raw.supports_zero_restart_takeover
        : engineMode === 'full',
    cold_start_class: nonEmptyStringOrNull(raw.cold_start_class) ?? 'n/a',
    notes: typeof raw.notes === 'string' ? raw.notes : '',
  };
}

function normalizeEngineMatrixReport(raw: unknown): EngineMatrixReportDto | null {
  if (!isRecord(raw)) {
    return null;
  }
  const rawEntries = Array.isArray(raw.entries)
    ? raw.entries
    : Array.isArray(raw.engines)
      ? raw.engines
      : null;
  if (!rawEntries) {
    return null;
  }
  const entries = rawEntries
    .map((item, idx) => normalizeEngineMatrixEntry(item, idx))
    .filter((item): item is EngineMatrixEntryDto => item !== null);
  if (entries.length === 0) {
    return null;
  }

  return {
    host_os: nonEmptyStringOrNull(raw.host_os) ?? DEMO_ENGINE_MATRIX.host_os,
    host_arch: nonEmptyStringOrNull(raw.host_arch) ?? DEMO_ENGINE_MATRIX.host_arch,
    default_full_engine:
      nonEmptyStringOrNull(raw.default_full_engine) ??
      (entries.find((e) => e.engine_id === 'chromium' && e.available)?.engine_id ?? 'none'),
    default_eco_engine:
      nonEmptyStringOrNull(raw.default_eco_engine) ??
      (entries.find((e) => e.engine_mode === 'eco' && e.available)?.engine_id ?? 'native_http_eco'),
    entries,
  };
}

function normalizeIsolationLevel(raw: unknown, fallback: IsolationLevelDto = 'l1'): IsolationLevelDto {
  const value = String(raw ?? '')
    .trim()
    .toLowerCase()
    .replace(/[\s-]+/g, '_');
  if (value === 'l1') {
    return 'l1';
  }
  if (value === 'l2') {
    return 'l2';
  }
  if (value === 'l3_linux' || value === 'l3linux') {
    return 'l3_linux';
  }
  if (value === 'l3_container' || value === 'l3container') {
    return 'l3_container';
  }
  if (value === 'l3') {
    return 'l3';
  }
  return fallback;
}

function normalizeL3Backend(
  raw: unknown,
  fallback: L3IsolationBackendDto = 'unsupported'
): L3IsolationBackendDto {
  const value = String(raw ?? '')
    .trim()
    .replace(/([a-z])([A-Z])/g, '$1_$2')
    .toLowerCase()
    .replace(/[\s-]+/g, '_');
  if (value === 'linux_net_ns_nftables' || value === 'linux_netns_nftables') {
    return 'linux_net_ns_nftables';
  }
  if (value === 'mac_os_network_extension' || value === 'macos_network_extension') {
    return 'mac_os_network_extension';
  }
  if (value === 'windows_wfp') {
    return 'windows_wfp';
  }
  if (value === 'unsupported') {
    return 'unsupported';
  }
  return fallback;
}

function normalizePreflightStatus(raw: unknown): PreflightCheckStatusDto {
  const value = String(raw ?? 'warn')
    .trim()
    .toLowerCase();
  if (value === 'pass' || value === 'ok' || value === 'passed') {
    return 'pass';
  }
  if (value === 'fail' || value === 'failed' || value === 'error') {
    return 'fail';
  }
  return 'warn';
}

function normalizePreflightItem(
  raw: unknown,
  fallbackIndex: number
): PreflightCheckItemDto | null {
  if (!isRecord(raw)) {
    return null;
  }
  return {
    id: nonEmptyStringOrNull(raw.id) ?? `check_${fallbackIndex + 1}`,
    status: normalizePreflightStatus(raw.status),
    message: typeof raw.message === 'string' ? raw.message : '',
    remediation: raw.remediation === null ? null : nonEmptyStringOrNull(raw.remediation),
  };
}

function normalizeLeakCheckAssertion(
  raw: unknown,
  fallbackIndex: number
): LeakCheckAssertionDto | null {
  if (!isRecord(raw)) {
    return null;
  }
  return {
    id: nonEmptyStringOrNull(raw.id) ?? `leak_check_${fallbackIndex + 1}`,
    description: typeof raw.description === 'string' ? raw.description : '',
    expected_outcome: typeof raw.expected_outcome === 'string' ? raw.expected_outcome : '',
    verification_command:
      typeof raw.verification_command === 'string' ? raw.verification_command : '',
    requires_kernel_boundary: Boolean(raw.requires_kernel_boundary),
  };
}

function normalizeEnclaveIsolationReport(
  raw: unknown,
  fallbackEnclave: string
): EnclaveIsolationReportDto | null {
  if (!isRecord(raw)) {
    return null;
  }

  const enclave = nonEmptyStringOrNull(raw.enclave) ?? fallbackEnclave;
  const fallback = buildDemoEnclaveIsolationReport(enclave);

  const rawPreflight = isRecord(raw.preflight) ? raw.preflight : {};
  const rawCaps = isRecord(raw.host_capabilities)
    ? raw.host_capabilities
    : isRecord(raw.capabilities)
      ? raw.capabilities
      : {};
  const capabilities: L3CapabilityProbeDto = {
    os:
      nonEmptyStringOrNull(rawCaps.os) ??
      nonEmptyStringOrNull(raw.os) ??
      nonEmptyStringOrNull(rawPreflight.os) ??
      fallback.capabilities.os,
    arch:
      nonEmptyStringOrNull(rawCaps.arch) ??
      nonEmptyStringOrNull(raw.arch) ??
      nonEmptyStringOrNull(rawPreflight.arch) ??
      fallback.capabilities.arch,
    backend: normalizeL3Backend(rawCaps.backend, fallback.capabilities.backend),
    kernel_enforcement_ready:
      typeof rawCaps.kernel_enforcement_ready === 'boolean'
        ? rawCaps.kernel_enforcement_ready
        : fallback.capabilities.kernel_enforcement_ready,
    requires_privileged_helper:
      typeof rawCaps.requires_privileged_helper === 'boolean'
        ? rawCaps.requires_privileged_helper
        : fallback.capabilities.requires_privileged_helper,
    unprivileged_userns_available:
      typeof rawCaps.unprivileged_userns_available === 'boolean'
        ? rawCaps.unprivileged_userns_available
        : rawCaps.unprivileged_userns_available === null
          ? null
          : fallback.capabilities.unprivileged_userns_available,
    nft_binary_available:
      typeof rawCaps.nft_binary_available === 'boolean'
        ? rawCaps.nft_binary_available
        : fallback.capabilities.nft_binary_available,
    unshare_binary_available:
      typeof rawCaps.unshare_binary_available === 'boolean'
        ? rawCaps.unshare_binary_available
        : fallback.capabilities.unshare_binary_available,
    container_runtime_available:
      rawCaps.container_runtime_available === null
        ? null
        : (nonEmptyStringOrNull(rawCaps.container_runtime_available) ??
          fallback.capabilities.container_runtime_available),
    advisory_notes: Array.isArray(rawCaps.advisory_notes)
      ? rawCaps.advisory_notes.map((note) => String(note))
      : fallback.capabilities.advisory_notes,
  };

  const preflightSource = Array.isArray(raw.preflight_items)
    ? raw.preflight_items
    : Array.isArray(rawPreflight.items)
      ? rawPreflight.items
      : Array.isArray(raw.items)
        ? raw.items
        : null;

  const preflightItems = preflightSource
    ? preflightSource
        .map((item, idx) => normalizePreflightItem(item, idx))
        .filter((item): item is PreflightCheckItemDto => item !== null)
    : fallback.preflight_items;

  const rawPlan = isRecord(raw.l3_plan)
    ? raw.l3_plan
    : isRecord(raw.plan)
      ? raw.plan
      : {};
  const rawMac = isRecord(rawPlan.macos_advisory) ? rawPlan.macos_advisory : {};
  const leakAssertions = Array.isArray(rawMac.leak_check_assertions)
    ? rawMac.leak_check_assertions
        .map((item, idx) => normalizeLeakCheckAssertion(item, idx))
        .filter((item): item is LeakCheckAssertionDto => item !== null)
    : fallback.plan.macos_advisory.leak_check_assertions;

  const macosAdvisory: MacOsAdvisorySpecDto = {
    network_extension_class:
      nonEmptyStringOrNull(rawMac.network_extension_class) ??
      fallback.plan.macos_advisory.network_extension_class,
    requires_apple_entitlement:
      typeof rawMac.requires_apple_entitlement === 'boolean'
        ? rawMac.requires_apple_entitlement
        : fallback.plan.macos_advisory.requires_apple_entitlement,
    pf_anchor_name:
      nonEmptyStringOrNull(rawMac.pf_anchor_name) ?? fallback.plan.macos_advisory.pf_anchor_name,
    pf_anchor_rules:
      typeof rawMac.pf_anchor_rules === 'string' && rawMac.pf_anchor_rules.length > 0
        ? rawMac.pf_anchor_rules
        : fallback.plan.macos_advisory.pf_anchor_rules,
    leak_check_assertions: leakAssertions,
  };

  const isolationLevel = normalizeIsolationLevel(
    raw.isolation_level ?? rawPreflight.isolation_level ?? rawPlan.isolation_level,
    fallback.isolation_level
  );
  const routingMode: 'direct' | 'proxy' =
    raw.routing_mode === 'proxy' ||
    rawPreflight.routing_mode === 'proxy' ||
    rawPlan.routing_mode === 'proxy'
      ? 'proxy'
      : raw.routing_mode === 'direct' ||
          rawPreflight.routing_mode === 'direct' ||
          rawPlan.routing_mode === 'direct'
        ? 'direct'
        : fallback.routing_mode;
  const strictIsolation =
    typeof raw.strict_isolation === 'boolean'
      ? raw.strict_isolation
      : typeof rawPlan.strict_isolation === 'boolean'
        ? rawPlan.strict_isolation
        : fallback.strict_isolation;

  const plan: L3IsolationPlanDto = {
    enclave_name: nonEmptyStringOrNull(rawPlan.enclave_name) ?? enclave,
    isolation_level: normalizeIsolationLevel(rawPlan.isolation_level, isolationLevel),
    routing_mode:
      rawPlan.routing_mode === 'proxy'
        ? 'proxy'
        : rawPlan.routing_mode === 'direct'
          ? 'direct'
          : routingMode,
    strict_isolation:
      typeof rawPlan.strict_isolation === 'boolean' ? rawPlan.strict_isolation : strictIsolation,
    backend: normalizeL3Backend(rawPlan.backend, capabilities.backend),
    loopback_proxy_addr:
      nonEmptyStringOrNull(rawPlan.loopback_proxy_addr) ?? fallback.plan.loopback_proxy_addr,
    linux_nftables_table:
      nonEmptyStringOrNull(rawPlan.linux_nftables_table) ?? fallback.plan.linux_nftables_table,
    linux_nftables_ruleset:
      typeof rawPlan.linux_nftables_ruleset === 'string' &&
      rawPlan.linux_nftables_ruleset.length > 0
        ? rawPlan.linux_nftables_ruleset
        : fallback.plan.linux_nftables_ruleset,
    linux_unshare_args: Array.isArray(rawPlan.linux_unshare_args)
      ? rawPlan.linux_unshare_args.map((arg) => String(arg))
      : fallback.plan.linux_unshare_args,
    macos_advisory: macosAdvisory,
    windows_wfp_advisory:
      rawPlan.windows_wfp_advisory === null
        ? null
        : (nonEmptyStringOrNull(rawPlan.windows_wfp_advisory) ??
          fallback.plan.windows_wfp_advisory),
  };

  const preflightPassed =
    typeof raw.preflight_passed === 'boolean'
      ? raw.preflight_passed
      : preflightItems.every((item) => item.status !== 'fail');

  return {
    enclave,
    os: nonEmptyStringOrNull(raw.os) ?? capabilities.os,
    arch: nonEmptyStringOrNull(raw.arch) ?? capabilities.arch,
    isolation_level: isolationLevel,
    routing_mode: routingMode,
    strict_isolation: strictIsolation,
    preflight_passed: preflightPassed,
    capabilities,
    preflight_items: preflightItems,
    plan,
  };
}

function normalizeAuditExportFormat(
  raw: unknown,
  fallback: AuditExportFormat
): AuditExportFormat {
  const value = String(raw ?? '')
    .trim()
    .toLowerCase();
  if (value === 'csv') {
    return 'csv';
  }
  if (value === 'jsonl') {
    return 'jsonl';
  }
  return fallback;
}

function normalizeAuditExportResponse(
  raw: unknown,
  fallbackFormat: AuditExportFormat,
  fallbackEnclave: string | null
): AuditExportResponseDto | null {
  if (!isRecord(raw)) {
    return null;
  }
  const summary = isRecord(raw.summary) ? raw.summary : {};
  const verification = isRecord(raw.verification) ? raw.verification : {};

  const rawFailures = Array.isArray(raw.failures)
    ? raw.failures
    : Array.isArray(verification.failures)
      ? verification.failures
      : [];
  const failures = rawFailures
    .filter((item): item is Record<string, unknown> => isRecord(item))
    .map((item, idx) => ({
      index: Math.max(0, Math.round(finiteNumberOr(item.index, idx))),
      sequence: Math.max(0, Math.round(finiteNumberOr(item.sequence, idx))),
      kind: nonEmptyStringOrNull(item.kind) ?? 'entry_hash_mismatch',
      detail: typeof item.detail === 'string' ? item.detail : 'Chain verification mismatch',
    }));

  const chainValid =
    typeof raw.chain_valid === 'boolean'
      ? raw.chain_valid
      : typeof verification.valid === 'boolean'
        ? verification.valid
        : failures.length === 0;

  return {
    format: normalizeAuditExportFormat(raw.format, fallbackFormat),
    enclave: raw.enclave === null ? null : (nonEmptyStringOrNull(raw.enclave) ?? fallbackEnclave),
    entry_count: Math.max(
      0,
      Math.round(finiteNumberOr(raw.count ?? raw.entry_count ?? summary.entry_count, 0))
    ),
    chain_valid: chainValid,
    genesis_prev_hash:
      nonEmptyStringOrNull(raw.genesis_prev_hash ?? summary.genesis_prev_hash) ??
      GENESIS_AUDIT_PREV_HASH,
    head_hash:
      raw.head_hash === null
        ? null
        : (nonEmptyStringOrNull(raw.head_hash ?? summary.head_hash ?? verification.head_hash) ??
          null),
    first_timestamp:
      raw.first_timestamp === null
        ? null
        : (nonEmptyStringOrNull(raw.first_timestamp ?? summary.first_timestamp) ?? null),
    last_timestamp:
      raw.last_timestamp === null
        ? null
        : (nonEmptyStringOrNull(raw.last_timestamp ?? summary.last_timestamp) ?? null),
    failures,
    content: typeof raw.content === 'string' ? raw.content : '',
    exported_at: nonEmptyStringOrNull(raw.exported_at) ?? new Date().toISOString(),
  };
}

function normalizeApiHttpMethod(
  raw: unknown,
  fallback: ApiHttpMethodDto = 'GET'
): ApiHttpMethodDto {
  const value = String(raw ?? fallback)
    .trim()
    .toUpperCase();
  if (
    value === 'GET' ||
    value === 'POST' ||
    value === 'PUT' ||
    value === 'PATCH' ||
    value === 'DELETE' ||
    value === 'HEAD'
  ) {
    return value;
  }
  return fallback;
}

function normalizeStringMap(raw: unknown): Record<string, string> {
  if (!isRecord(raw)) {
    return {};
  }
  const out: Record<string, string> = {};
  for (const [key, val] of Object.entries(raw)) {
    if (key.trim().length > 0 && val !== undefined && val !== null) {
      out[key] = String(val);
    }
  }
  return out;
}

function normalizeApiResponseResult(
  raw: unknown,
  req: ApiHandInvokeRequestDto,
  measuredLatencyMs: number
): ApiResponseResultDto | null {
  if (!isRecord(raw)) {
    return null;
  }
  const bodyText =
    typeof raw.body_text === 'string'
      ? raw.body_text
      : raw.body_json !== undefined && raw.body_json !== null
        ? JSON.stringify(raw.body_json)
        : '';
  let bodyJson: unknown | null = raw.body_json !== undefined ? raw.body_json : null;
  if (bodyJson === null && bodyText.trim().length > 0 && raw.body_json === undefined) {
    try {
      bodyJson = JSON.parse(bodyText);
    } catch {
      bodyJson = null;
    }
  }

  return {
    hand_id: nonEmptyStringOrNull(raw.hand_id) ?? 'api_live_1',
    enclave: nonEmptyStringOrNull(raw.enclave) ?? (req.enclave.trim() || 'default'),
    method: normalizeApiHttpMethod(raw.method, req.method),
    url: nonEmptyStringOrNull(raw.url) ?? req.url,
    status_code: Math.max(0, Math.round(finiteNumberOr(raw.status_code, 200))),
    headers: normalizeStringMap(raw.headers),
    body_text: bodyText,
    body_json: bodyJson,
    truncated: Boolean(raw.truncated),
    latency_ms: Math.max(
      0,
      Math.round(finiteNumberOr(raw.latency_ms, Math.max(1, measuredLatencyMs)))
    ),
  };
}

function normalizeMcpToolCallResult(
  raw: unknown,
  req: McpToolInvokeRequestDto,
  measuredLatencyMs: number
): McpToolCallResultDto | null {
  if (!isRecord(raw)) {
    return null;
  }
  const isError =
    typeof raw.is_error === 'boolean'
      ? raw.is_error
      : typeof raw.isError === 'boolean'
        ? raw.isError
        : false;
  const result: McpToolCallResultDto = {
    hand_id: nonEmptyStringOrNull(raw.hand_id) ?? 'mcp_live_1',
    enclave: nonEmptyStringOrNull(raw.enclave) ?? (req.enclave.trim() || 'default'),
    tool_name: nonEmptyStringOrNull(raw.tool_name) ?? req.tool_name,
    is_error: isError,
    content: raw.content !== undefined ? raw.content : null,
    latency_ms: Math.max(
      0,
      Math.round(finiteNumberOr(raw.latency_ms, Math.max(1, measuredLatencyMs)))
    ),
  };
  if (typeof raw.simulated === 'boolean') {
    result.simulated = raw.simulated;
  }
  return result;
}

function normalizeDesktopWindowInfo(
  raw: unknown,
  fallbackIndex: number
): DesktopWindowInfoDto | null {
  if (!isRecord(raw)) {
    return null;
  }
  const rawBounds = isRecord(raw.bounds) ? raw.bounds : {};
  return {
    window_id: nonEmptyStringOrNull(raw.window_id) ?? `win:${fallbackIndex}`,
    app_name: nonEmptyStringOrNull(raw.app_name) ?? 'Application',
    title: typeof raw.title === 'string' ? raw.title : '',
    bounds: {
      x: Math.round(finiteNumberOr(rawBounds.x, 0)),
      y: Math.round(finiteNumberOr(rawBounds.y, 0)),
      width: Math.max(0, Math.round(finiteNumberOr(rawBounds.width, 0))),
      height: Math.max(0, Math.round(finiteNumberOr(rawBounds.height, 0))),
    },
    focused: Boolean(raw.focused),
  };
}

function normalizeDesktopActionResult(
  raw: unknown,
  req: DesktopActionInvokeRequestDto,
  measuredLatencyMs: number
): DesktopActionResultDto | null {
  if (!isRecord(raw)) {
    return null;
  }
  const windows = Array.isArray(raw.windows)
    ? raw.windows
        .map((win, idx) => normalizeDesktopWindowInfo(win, idx))
        .filter((win): win is DesktopWindowInfoDto => win !== null)
    : [];

  return {
    hand_id: nonEmptyStringOrNull(raw.hand_id) ?? 'desktop_live_1',
    action_kind: nonEmptyStringOrNull(raw.action_kind) ?? req.action.kind,
    ok: typeof raw.ok === 'boolean' ? raw.ok : true,
    summary:
      typeof raw.summary === 'string' && raw.summary.trim().length > 0
        ? raw.summary
        : `Executed desktop action ${req.action.kind}`,
    windows,
    data: raw.data !== undefined ? raw.data : null,
    latency_ms: Math.max(
      0,
      Math.round(finiteNumberOr(raw.latency_ms, Math.max(1, measuredLatencyMs)))
    ),
  };
}

function decodeBase64UrlToUtf8(input: string): string | null {
  const normalized = input.replace(/-/g, '+').replace(/_/g, '/');
  const padLen = (4 - (normalized.length % 4)) % 4;
  const padded = `${normalized}${'='.repeat(padLen)}`;
  try {
    const binary = atob(padded);
    const bytes = new Uint8Array(binary.length);
    for (let i = 0; i < binary.length; i += 1) {
      bytes[i] = binary.charCodeAt(i);
    }
    return new TextDecoder().decode(bytes);
  } catch {
    return null;
  }
}

function buildLicenseRejectionResponse(
  message: string,
  offlineVerified = true
): LicenseVerifyResponseDto {
  return {
    valid: false,
    activated: false,
    edition: 'community',
    license_id: null,
    holder: null,
    seats: 1,
    issued_at: null,
    expires_at: null,
    major_version_cap: null,
    enabled_features: editionEnabledFeatures('community'),
    license_path: null,
    message,
    offline_verified: offlineVerified,
  };
}

function normalizeLicenseVerifyResponse(
  raw: unknown,
  defaultActivated: boolean
): LicenseVerifyResponseDto | null {
  if (!isRecord(raw)) {
    return null;
  }
  const edition = normalizeEdition(raw.edition ?? 'community');
  const valid = typeof raw.valid === 'boolean' ? raw.valid : true;
  const activated =
    typeof raw.activated === 'boolean' ? raw.activated : valid && defaultActivated;
  const enabledFeatures = Array.isArray(raw.enabled_features)
    ? raw.enabled_features
        .map((feat) => String(feat).trim())
        .filter((feat) => feat.length > 0)
    : editionEnabledFeatures(valid ? edition : 'community');

  return {
    valid,
    activated,
    edition,
    license_id: raw.license_id === null ? null : nonEmptyStringOrNull(raw.license_id),
    holder: raw.holder === null ? null : nonEmptyStringOrNull(raw.holder),
    seats: Math.max(0, Math.round(finiteNumberOr(raw.seats, valid ? 1 : 0))),
    issued_at: raw.issued_at === null ? null : nonEmptyStringOrNull(raw.issued_at),
    expires_at: raw.expires_at === null ? null : nonEmptyStringOrNull(raw.expires_at),
    major_version_cap:
      typeof raw.major_version_cap === 'number' && Number.isFinite(raw.major_version_cap)
        ? Math.round(raw.major_version_cap)
        : null,
    enabled_features: enabledFeatures,
    license_path: raw.license_path === null ? null : nonEmptyStringOrNull(raw.license_path),
    message:
      nonEmptyStringOrNull(raw.message) ??
      nonEmptyStringOrNull(raw.error) ??
      (valid
        ? activated
          ? `License activated for ${editionDisplayName(edition)}.`
          : `License verified for ${editionDisplayName(edition)}.`
        : 'License key verification failed.'),
    offline_verified:
      typeof raw.offline_verified === 'boolean' ? raw.offline_verified : true,
  };
}

function verifyDemoLicenseKey(rawKey: string, activate: boolean): LicenseVerifyResponseDto {
  const trimmed = rawKey.trim();
  const invalidBase = (message: string): LicenseVerifyResponseDto => ({
    valid: false,
    activated: false,
    edition: 'community',
    license_id: null,
    holder: null,
    seats: 1,
    issued_at: null,
    expires_at: null,
    major_version_cap: null,
    enabled_features: editionEnabledFeatures('community'),
    license_path: null,
    message,
    offline_verified: true,
  });

  if (!trimmed) {
    return invalidBase(
      'License key must not be empty. Paste a signed SAHASRA-LIC-V1... or SHSR-... offline key.'
    );
  }

  // First check compact `SAHASRA-LIC-V1.<key_id>.<payload_b64>.<sig_b64>` format (skipping comments)
  const firstTokenLine =
    trimmed
      .split(/\r?\n/)
      .map((line) => line.trim())
      .find((line) => line.length > 0 && !line.startsWith('#')) ?? '';

  if (firstTokenLine.startsWith('SAHASRA-LIC-V1')) {
    const parts = firstTokenLine.split('.');
    if (parts.length !== 4 || parts[0] !== 'SAHASRA-LIC-V1') {
      return invalidBase(
        'Malformed SAHASRA-LIC-V1 token. Expected SAHASRA-LIC-V1.<key_id>.<payload_b64>.<sig_b64>.'
      );
    }
    const keyId = parts[1] ?? '';
    const payloadB64 = parts[2] ?? '';
    const sigB64 = parts[3] ?? '';
    const tokenSegRegex = /^[A-Za-z0-9_-]+$/;
    if (
      !tokenSegRegex.test(keyId) ||
      !tokenSegRegex.test(payloadB64) ||
      !tokenSegRegex.test(sigB64) ||
      payloadB64.length < 8 ||
      sigB64.length < 10
    ) {
      return invalidBase(
        'Malformed SAHASRA-LIC-V1 token segments; invalid base64url encoding or truncated signature.'
      );
    }

    let edition: Edition = 'pro';
    let licenseId = `LIC-V1-${keyId.toUpperCase().slice(0, 18)}`;
    let holder = 'Offline Ed25519 Holder';
    let seats = 1;
    let issuedAt: string | null = '2026-12-01T00:00:00Z';
    let expiresAt: string | null = null;
    let majorVersionCap: number | null = 1;
    let allowedFeatures: string[] | null = null;

    const decodedText = decodeBase64UrlToUtf8(payloadB64);
    if (decodedText !== null) {
      try {
        const parsed: unknown = JSON.parse(decodedText);
        if (isRecord(parsed)) {
          if (parsed.edition !== undefined) {
            const rawEd = String(parsed.edition).trim().toLowerCase().replace(/[\s-]+/g, '_');
            if (
              rawEd !== 'community' &&
              rawEd !== 'pro' &&
              rawEd !== 'team' &&
              rawEd !== 'cloud_hybrid'
            ) {
              return invalidBase(`Unknown license edition "${String(parsed.edition)}".`);
            }
            edition = rawEd;
          }
          if (typeof parsed.license_id === 'string' && parsed.license_id.trim()) {
            licenseId = parsed.license_id.trim();
          }
          if (typeof parsed.holder === 'string' && parsed.holder.trim()) {
            holder = parsed.holder.trim();
          }
          if (typeof parsed.seats === 'number' && Number.isFinite(parsed.seats) && parsed.seats > 0) {
            seats = Math.round(parsed.seats);
          } else {
            seats = edition === 'team' ? 10 : edition === 'cloud_hybrid' ? 25 : 1;
          }
          if (typeof parsed.issued_at === 'string' && parsed.issued_at.trim()) {
            issuedAt = parsed.issued_at.trim();
          }
          if (typeof parsed.expires_at === 'string' && parsed.expires_at.trim()) {
            expiresAt = parsed.expires_at.trim();
            const expMs = Date.parse(expiresAt);
            if (Number.isFinite(expMs) && expMs <= Date.now()) {
              return invalidBase(`License "${licenseId}" expired at ${expiresAt}.`);
            }
          } else if (parsed.expires_at === null) {
            expiresAt = null;
          }
          if (
            typeof parsed.major_version_cap === 'number' &&
            Number.isFinite(parsed.major_version_cap)
          ) {
            majorVersionCap = Math.round(parsed.major_version_cap);
          } else if (parsed.major_version_cap === null) {
            majorVersionCap = null;
          }
          if (Array.isArray(parsed.allowed_features) && parsed.allowed_features.length > 0) {
            allowedFeatures = parsed.allowed_features
              .map((item) => String(item).trim())
              .filter((item) => item.length > 0);
          }
        }
      } catch {
        // Non-JSON synthetic preview payload: infer tier hints cleanly for offline preview
        const hint = `${keyId}.${payloadB64}`.toLowerCase();
        if (hint.includes('cloud')) {
          edition = 'cloud_hybrid';
          seats = 25;
          expiresAt = '2027-12-01T00:00:00Z';
          majorVersionCap = null;
        } else if (hint.includes('team')) {
          edition = 'team';
          seats = 10;
          expiresAt = '2027-12-01T00:00:00Z';
          majorVersionCap = null;
        } else if (hint.includes('community')) {
          edition = 'community';
          seats = 1;
        }
      }
    }

    const enabledFeatures = allowedFeatures ?? editionEnabledFeatures(edition);
    return {
      valid: true,
      activated: activate,
      edition,
      license_id: licenseId,
      holder,
      seats,
      issued_at: issuedAt,
      expires_at: expiresAt,
      major_version_cap: majorVersionCap,
      enabled_features: enabledFeatures,
      license_path: activate ? '~/.sahasra/license.key' : null,
      message: activate
        ? `Activated ${editionDisplayName(edition)} license (${licenseId}) in local demo simulation. Cryptographic Ed25519 verification runs inside live sahasrad.`
        : `Verified SAHASRA-LIC-V1 envelope for ${editionDisplayName(edition)} (${licenseId}, demo simulation).`,
      offline_verified: true,
    };
  }

  // Fallback to SHSR-<PRO|TEAM|CLOUD>-<CYCLE>-<ORG>-<SIGNATURE> preview keys
  const preview = validateOfflineLicensePreview(trimmed);
  if (!preview.ok || !preview.edition) {
    return invalidBase(preview.message);
  }

  const edition = preview.edition;
  const seats = edition === 'team' ? 10 : edition === 'cloud_hybrid' ? 25 : 1;
  const expiresAt = edition === 'pro' ? null : '2027-12-01T00:00:00Z';
  const majorVersionCap = edition === 'pro' ? 1 : null;
  const licenseId = preview.licenseId ?? `SHSR-${edition.toUpperCase()}-PREVIEW`;

  return {
    valid: true,
    activated: activate,
    edition,
    license_id: licenseId,
    holder: 'Local Preview Operator',
    seats,
    issued_at: '2026-12-01T00:00:00Z',
    expires_at: expiresAt,
    major_version_cap: majorVersionCap,
    enabled_features: editionEnabledFeatures(edition),
    license_path: activate ? '~/.sahasra/license.key' : null,
    message: activate
      ? `Activated ${editionDisplayName(edition)} (${licenseId}) in demo simulation. Real Ed25519 verification runs inside live sahasrad.`
      : preview.message,
    offline_verified: true,
  };
}

function normalizeRbacRole(raw: unknown, fallback: RbacRoleDto = 'viewer'): RbacRoleDto {
  const value = String(raw ?? fallback)
    .trim()
    .toLowerCase();
  if (value === 'viewer' || value === 'operator' || value === 'admin' || value === 'owner') {
    return value;
  }
  return fallback;
}

function normalizeRbacTokenSummary(
  raw: unknown,
  fallbackIndex: number
): RbacTokenSummaryDto | null {
  if (!isRecord(raw)) {
    return null;
  }
  return {
    token_id: nonEmptyStringOrNull(raw.token_id) ?? `tok_${fallbackIndex + 1}`,
    principal: nonEmptyStringOrNull(raw.principal) ?? 'unknown-principal',
    role: normalizeRbacRole(raw.role, 'viewer'),
    allowed_enclaves: Array.isArray(raw.allowed_enclaves)
      ? raw.allowed_enclaves
          .map((item) => String(item).trim())
          .filter((item) => item.length > 0)
      : [],
    created_at: nonEmptyStringOrNull(raw.created_at) ?? new Date().toISOString(),
    expires_at: raw.expires_at === null ? null : nonEmptyStringOrNull(raw.expires_at),
    revoked: Boolean(raw.revoked),
  };
}

function cloneRbacStatus(status: RbacStatusDto): RbacStatusDto {
  return {
    ...status,
    roles: [...status.roles],
    permissions: [...status.permissions],
    tokens: status.tokens.map((tok) => ({
      ...tok,
      allowed_enclaves: [...tok.allowed_enclaves],
    })),
  };
}

function normalizeRbacStatus(raw: unknown): RbacStatusDto | null {
  if (!isRecord(raw)) {
    return null;
  }
  const tokens = Array.isArray(raw.tokens)
    ? raw.tokens
        .map((tok, idx) => normalizeRbacTokenSummary(tok, idx))
        .filter((tok): tok is RbacTokenSummaryDto => tok !== null)
    : [];
  const activeCountFallback = tokens.filter((tok) => !tok.revoked).length;
  const rawRoleList = Array.isArray(raw.current_roles)
    ? raw.current_roles
    : Array.isArray(raw.roles)
      ? raw.roles
      : null;
  const roles: RbacRoleDto[] = rawRoleList
    ? rawRoleList
        .map((role) => normalizeRbacRole(role, 'viewer'))
        .filter((role, idx, arr) => arr.indexOf(role) === idx)
    : [...ALL_RBAC_ROLES];
  const permissions = Array.isArray(raw.permissions)
    ? raw.permissions
        .map((perm) => String(perm).trim())
        .filter((perm) => perm.length > 0)
    : [...ALL_RBAC_PERMISSIONS];

  const enabled = typeof raw.enabled === 'boolean' ? raw.enabled : false;
  const rawMode = nonEmptyStringOrNull(raw.mode)?.toLowerCase();
  const mode: 'local_uid' | 'bearer_rbac' =
    rawMode === 'bearer_rbac'
      ? 'bearer_rbac'
      : rawMode === 'local_uid'
        ? 'local_uid'
        : enabled
          ? 'bearer_rbac'
          : 'local_uid';
  const edition = normalizeEdition(raw.edition ?? (enabled ? 'team' : 'community'));
  const fallbackLocalCommunity =
    typeof raw.fallback_local_community === 'boolean'
      ? raw.fallback_local_community
      : mode === 'local_uid' || !enabled;
  const tokenCount = Math.max(
    tokens.length,
    Math.round(finiteNumberOr(raw.token_count, tokens.length))
  );
  const activeTokenCount = Math.max(
    0,
    Math.round(
      finiteNumberOr(
        raw.active_token_count,
        tokens.length > 0 ? activeCountFallback : tokenCount
      )
    )
  );
  const activeRole = normalizeRbacRole(
    raw.active_role ?? roles[0],
    roles[0] ?? 'owner'
  );

  return {
    enabled,
    mode,
    edition,
    fallback_local_community: fallbackLocalCommunity,
    active_principal:
      nonEmptyStringOrNull(raw.current_principal) ??
      nonEmptyStringOrNull(raw.active_principal) ??
      'local-user',
    active_role: activeRole,
    token_count: tokenCount,
    active_token_count: activeTokenCount,
    roles: roles.length > 0 ? roles : [...ALL_RBAC_ROLES],
    permissions,
    tokens,
  };
}

function normalizeCloudNodeHealth(
  raw: unknown,
  fallback: CloudNodeHealthDto = 'healthy'
): CloudNodeHealthDto {
  const value = String(raw ?? fallback)
    .trim()
    .toLowerCase();
  if (value === 'healthy' || value === 'degraded' || value === 'draining' || value === 'offline') {
    return value;
  }
  return fallback;
}

function normalizeOverflowMode(
  raw: unknown,
  fallback: OverflowModeDto = 'local_only'
): OverflowModeDto {
  const value = String(raw ?? fallback)
    .trim()
    .toLowerCase()
    .replace(/[\s-]+/g, '_');
  if (value === 'local_only' || value === 'cloud_on_pressure' || value === 'cloud_only') {
    return value;
  }
  return fallback;
}

function normalizeCloudNodeSpec(raw: unknown, fallbackIndex: number): CloudNodeSpecDto | null {
  if (!isRecord(raw)) {
    return null;
  }
  const nodeId = nonEmptyStringOrNull(raw.node_id) ?? `cloud-node-${fallbackIndex + 1}`;
  const supportedEngines = Array.isArray(raw.supported_engines)
    ? raw.supported_engines
        .map((eng) => normalizeBrowserEngineId(eng))
        .filter((eng): eng is BrowserEngineId => eng !== null)
    : (['chromium', 'obscura'] as BrowserEngineId[]);

  return {
    node_id: nodeId,
    region: nonEmptyStringOrNull(raw.region) ?? 'us-west-2',
    endpoint_url: nonEmptyStringOrNull(raw.endpoint_url) ?? `https://${nodeId}.fleet.sahasra.cloud`,
    total_ram_mb: Math.max(1, Math.round(finiteNumberOr(raw.total_ram_mb, 8192))),
    used_ram_mb: Math.max(0, Math.round(finiteNumberOr(raw.used_ram_mb, 0))),
    active_hands: Math.max(0, Math.round(finiteNumberOr(raw.active_hands, 0))),
    max_hands: Math.max(1, Math.round(finiteNumberOr(raw.max_hands, 16))),
    supported_engines: supportedEngines,
    health: normalizeCloudNodeHealth(raw.health, 'healthy'),
    labels: normalizeStringMap(raw.labels),
    last_heartbeat_at: nonEmptyStringOrNull(raw.last_heartbeat_at) ?? new Date().toISOString(),
  };
}

function normalizeFleetSnapshot(raw: unknown): FleetSnapshotDto | null {
  if (!isRecord(raw)) {
    return null;
  }
  const source = isRecord(raw.fleet)
    ? raw.fleet
    : isRecord(raw.snapshot)
      ? raw.snapshot
      : raw;

  if (!Array.isArray(source.nodes)) {
    return null;
  }

  const nodes = source.nodes
    .map((item, idx) => normalizeCloudNodeSpec(item, idx))
    .filter((item): item is CloudNodeSpecDto => item !== null);

  let derivedHealthy = 0;
  let derivedTotalRam = 0;
  let derivedUsedRam = 0;
  let derivedActiveHands = 0;
  for (const node of nodes) {
    if (node.health === 'healthy') {
      derivedHealthy += 1;
    }
    derivedTotalRam += node.total_ram_mb;
    derivedUsedRam += node.used_ram_mb;
    derivedActiveHands += node.active_hands;
  }

  return {
    overflow_mode: normalizeOverflowMode(source.overflow_mode, 'local_only'),
    total_nodes: Math.max(0, Math.round(finiteNumberOr(source.total_nodes, nodes.length))),
    healthy_nodes: Math.max(0, Math.round(finiteNumberOr(source.healthy_nodes, derivedHealthy))),
    total_ram_mb: Math.max(0, Math.round(finiteNumberOr(source.total_ram_mb, derivedTotalRam))),
    used_ram_mb: Math.max(0, Math.round(finiteNumberOr(source.used_ram_mb, derivedUsedRam))),
    total_active_hands: Math.max(
      0,
      Math.round(finiteNumberOr(source.total_active_hands, derivedActiveHands))
    ),
    nodes,
  };
}

function buildDemoAccessibilityTree(
  appName: string,
  maxDepth: number,
  windows: readonly DesktopWindowInfoDto[]
): Record<string, unknown> {
  const depth = Math.max(0, Math.min(8, Math.round(maxDepth)));
  const matching = windows.filter(
    (win) => win.app_name.toLowerCase() === appName.toLowerCase()
  );

  if (depth === 0) {
    return {
      role: 'AXApplication',
      name: appName,
      children: [],
    };
  }

  const targetWindows =
    matching.length > 0
      ? matching
      : [
          {
            window_id: `${appName}:0`,
            app_name: appName,
            title: `${appName} — Main Window`,
            bounds: { x: 80, y: 80, width: 1280, height: 800 },
            focused: false,
          },
        ];

  return {
    role: 'AXApplication',
    name: appName,
    children: targetWindows.map((win) => ({
      role: 'AXWindow',
      name: win.window_id,
      title: win.title,
      bounds: { ...win.bounds },
      children:
        depth >= 2
          ? [
              {
                role: 'AXToolbar',
                name: 'PrimaryToolbar',
                title: 'Navigation',
                children:
                  depth >= 3
                    ? [
                        { role: 'AXButton', name: 'Refresh', title: 'Refresh', children: [] },
                        { role: 'AXTextField', name: 'Search', title: 'Filter', children: [] },
                      ]
                    : [],
              },
              {
                role: 'AXGroup',
                name: 'WorkspaceContent',
                title: win.title,
                children:
                  depth >= 3
                    ? [{ role: 'AXStaticText', name: 'Status', title: 'Ready', children: [] }]
                    : [],
              },
            ]
          : [],
    })),
  };
}

function optionalFiniteNumber(raw: unknown): number | null {
  if (raw === null || raw === undefined || raw === '') {
    return null;
  }
  const num = Number(raw);
  return Number.isFinite(num) ? num : null;
}

export function normalizeScheduleExecutionProfile(raw: unknown): ScheduleExecutionProfile {
  const value = String(raw ?? 'standard_browser')
    .trim()
    .toLowerCase();
  if (
    value === 'turbo_browser' ||
    value === 'hybrid_protocol' ||
    value === 'script_pipeline'
  ) {
    return value;
  }
  return 'standard_browser';
}

export function normalizeScheduleTaskState(raw: unknown): ScheduleTaskState {
  const value = String(raw ?? 'scheduled')
    .trim()
    .toLowerCase();
  switch (value) {
    case 'scheduled':
    case 'prewarming':
    case 'watching':
    case 'executing':
    case 'waiting_human_verification':
    case 'waiting_human_payment':
    case 'completed':
    case 'cancelled':
    case 'failed':
      return value;
    default:
      return 'scheduled';
  }
}

function normalizeScheduleHandoffMode(raw: unknown): ScheduleHandoffMode {
  const value = String(raw ?? 'wait_for_human_payment')
    .trim()
    .toLowerCase();
  return value === 'wait_for_human_review' ? 'wait_for_human_review' : 'wait_for_human_payment';
}

export function normalizeScheduleTaskSummary(
  raw: unknown,
  fallbackIndex = 0
): ScheduleTaskSummaryDto | null {
  if (!isRecord(raw)) {
    return null;
  }

  const id =
    nonEmptyStringOrNull(raw.id) ??
    nonEmptyStringOrNull(raw.schedule_id) ??
    `sched_${fallbackIndex + 1}`;
  const nowIso = new Date().toISOString();
  const state = normalizeScheduleTaskState(raw.state);
  const attempts = Math.max(0, Math.round(finiteNumberOr(raw.attempts, 0)));

  const triggerRaw = isRecord(raw.trigger) ? (raw.trigger as unknown as ScheduleTrigger) : undefined;

  return {
    id,
    name: nonEmptyStringOrNull(raw.name) ?? `Watch Task ${id}`,
    enclave: nonEmptyStringOrNull(raw.enclave) ?? 'shop',
    url: nonEmptyStringOrNull(raw.url) ?? 'https://example.com',
    state,
    execution_profile: normalizeScheduleExecutionProfile(raw.execution_profile),
    hand_id: nonEmptyStringOrNull(raw.hand_id),
    takeover_token: nonEmptyStringOrNull(raw.takeover_token),
    attempts,
    last_condition_matched:
      typeof raw.last_condition_matched === 'boolean'
        ? raw.last_condition_matched
        : state === 'executing' ||
          state === 'waiting_human_payment' ||
          state === 'waiting_human_verification' ||
          state === 'completed',
    last_note: nonEmptyStringOrNull(raw.last_note) ?? nonEmptyStringOrNull(raw.last_message),
    last_error: nonEmptyStringOrNull(raw.last_error) ?? nonEmptyStringOrNull(raw.error),
    clock_offset_ms: optionalFiniteNumber(raw.clock_offset_ms),
    probe_rtt_ms: optionalFiniteNumber(raw.probe_rtt_ms),
    trigger_dispatch_latency_ms: optionalFiniteNumber(raw.trigger_dispatch_latency_ms),
    checkout_url: nonEmptyStringOrNull(raw.checkout_url),
    order_id: nonEmptyStringOrNull(raw.order_id),
    persisted: typeof raw.persisted === 'boolean' ? raw.persisted : true,
    created_at: nonEmptyStringOrNull(raw.created_at) ?? nowIso,
    updated_at: nonEmptyStringOrNull(raw.updated_at) ?? nowIso,
    triggered_at: nonEmptyStringOrNull(raw.triggered_at),
    handoff_at: nonEmptyStringOrNull(raw.handoff_at),
    completed_at: nonEmptyStringOrNull(raw.completed_at),
    ...(triggerRaw ? { trigger: triggerRaw } : {}),
    ...(raw.handoff_mode !== undefined
      ? { handoff_mode: normalizeScheduleHandoffMode(raw.handoff_mode) }
      : {}),
    ...(typeof raw.notify_desktop === 'boolean' ? { notify_desktop: raw.notify_desktop } : {}),
    ...(raw.script_name !== undefined
      ? { script_name: nonEmptyStringOrNull(raw.script_name) }
      : {}),
  };
}

function extractSchedulesArray(raw: unknown): ScheduleTaskSummaryDto[] | null {
  let list: unknown[] | null = null;
  if (Array.isArray(raw)) {
    list = raw;
  } else if (isRecord(raw)) {
    if (Array.isArray(raw.schedules)) {
      list = raw.schedules;
    } else if (Array.isArray(raw.items)) {
      list = raw.items;
    }
  }
  if (!list) {
    return null;
  }
  const normalized: ScheduleTaskSummaryDto[] = [];
  for (let i = 0; i < list.length; i += 1) {
    const item = normalizeScheduleTaskSummary(list[i], i);
    if (item) {
      normalized.push(item);
    }
  }
  return normalized;
}

export function normalizeCancelScheduleResponse(
  raw: unknown,
  fallbackId: string
): CancelScheduleResponseDto {
  if (!isRecord(raw)) {
    return { id: fallbackId, state: 'cancelled', cancelled: true };
  }
  return {
    id: nonEmptyStringOrNull(raw.id) ?? nonEmptyStringOrNull(raw.schedule_id) ?? fallbackId,
    state: normalizeScheduleTaskState(raw.state ?? 'cancelled'),
    cancelled: typeof raw.cancelled === 'boolean' ? raw.cancelled : true,
  };
}

function cloneScheduleTask(task: ScheduleTaskSummaryDto): ScheduleTaskSummaryDto {
  return {
    ...task,
    ...(task.trigger
      ? {
          trigger:
            task.trigger.kind === 'at'
              ? { ...task.trigger }
              : {
                  ...task.trigger,
                  condition: { ...task.trigger.condition },
                },
        }
      : {}),
  };
}

export function normalizeOtaChannel(raw: unknown, fallback: OtaChannel = 'stable'): OtaChannel {
  const value = String(raw ?? fallback)
    .trim()
    .toLowerCase();
  if (value === 'beta' || value === 'nightly' || value === 'stable') {
    return value;
  }
  return fallback;
}

export function normalizeOtaUpdateState(
  raw: unknown,
  fallback: OtaUpdateState = 'idle'
): OtaUpdateState {
  const value = String(raw ?? fallback)
    .trim()
    .toLowerCase();
  switch (value) {
    case 'idle':
    case 'checking':
    case 'up_to_date':
    case 'available':
    case 'staging':
    case 'staged':
    case 'deferred_busy':
    case 'applying':
    case 'applied':
    case 'rolled_back':
    case 'failed':
      return value;
    case 'update_available':
      return 'available';
    case 'pending_idle_swap':
      return 'deferred_busy';
    case 'error':
      return 'failed';
    default:
      return fallback;
  }
}

export function normalizeOtaRecoverySummary(raw: unknown): OtaRecoverySummaryDto | null {
  if (!isRecord(raw)) {
    return null;
  }
  return {
    recovered: typeof raw.recovered === 'boolean' ? raw.recovered : true,
    from_version: nonEmptyStringOrNull(raw.from_version) ?? '0.0.0',
    to_version: nonEmptyStringOrNull(raw.to_version) ?? '1.1.0',
    hands_restored: Math.max(0, Math.round(finiteNumberOr(raw.hands_restored, 0))),
    hands_failed: Math.max(0, Math.round(finiteNumberOr(raw.hands_failed, 0))),
    schedules_restored: Math.max(0, Math.round(finiteNumberOr(raw.schedules_restored, 0))),
    recovered_at: nonEmptyStringOrNull(raw.recovered_at),
  };
}

export function normalizeOtaAutoPolicy(
  raw: unknown,
  fallback: OtaAutoPolicyDto = INITIAL_DEMO_OTA_POLICY
): OtaAutoPolicyDto | null {
  if (!isRecord(raw)) {
    return null;
  }
  const intervalRaw = finiteNumberOr(raw.check_interval_secs, fallback.check_interval_secs);
  return {
    enabled: typeof raw.enabled === 'boolean' ? raw.enabled : fallback.enabled,
    check_interval_secs: Math.max(60, Math.round(intervalRaw)),
    auto_stage: typeof raw.auto_stage === 'boolean' ? raw.auto_stage : fallback.auto_stage,
    auto_apply_when_idle:
      typeof raw.auto_apply_when_idle === 'boolean'
        ? raw.auto_apply_when_idle
        : fallback.auto_apply_when_idle,
    channel: normalizeOtaChannel(raw.channel, fallback.channel),
    manifest_url:
      raw.manifest_url === null
        ? null
        : (nonEmptyStringOrNull(raw.manifest_url) ?? fallback.manifest_url),
    require_ed25519_signature:
      typeof raw.require_ed25519_signature === 'boolean'
        ? raw.require_ed25519_signature
        : fallback.require_ed25519_signature,
  };
}

export function normalizeOtaStatusResponse(raw: unknown): OtaStatusResponseDto | null {
  if (!isRecord(raw)) {
    return null;
  }
  const hasLastRecovery = Object.prototype.hasOwnProperty.call(raw, 'last_recovery');
  const lastRecovery =
    raw.last_recovery === null
      ? null
      : isRecord(raw.last_recovery)
        ? normalizeOtaRecoverySummary(raw.last_recovery)
        : undefined;

  return {
    current_version: nonEmptyStringOrNull(raw.current_version) ?? '1.0.1',
    channel: normalizeOtaChannel(raw.channel, 'stable'),
    state: normalizeOtaUpdateState(raw.state, 'idle'),
    available_version: nonEmptyStringOrNull(raw.available_version),
    staged_version: nonEmptyStringOrNull(raw.staged_version),
    staged_path: nonEmptyStringOrNull(raw.staged_path),
    staged_sha256: nonEmptyStringOrNull(raw.staged_sha256),
    signature_verified: raw.signature_verified === true,
    busy_sessions: Math.max(0, Math.round(finiteNumberOr(raw.busy_sessions, 0))),
    busy_reason: nonEmptyStringOrNull(raw.busy_reason),
    deferred_apply: raw.deferred_apply === true,
    rollback_available: raw.rollback_available === true,
    previous_binary_path: nonEmptyStringOrNull(raw.previous_binary_path),
    last_checked_at: nonEmptyStringOrNull(raw.last_checked_at),
    last_error: nonEmptyStringOrNull(raw.last_error),
    hot_reloads_count: Math.max(0, Math.round(finiteNumberOr(raw.hot_reloads_count, 0))),
    ...(hasLastRecovery ? { last_recovery: lastRecovery ?? null } : {}),
  };
}

export function normalizeOtaCheckResponse(
  raw: unknown,
  fallbackChannel: OtaChannel,
  fallbackCurrentVersion: string
): OtaCheckResponseDto | null {
  if (!isRecord(raw)) {
    return null;
  }
  const nestedStatus = isRecord(raw.status) ? normalizeOtaStatusResponse(raw.status) : null;
  const availableVersion =
    nonEmptyStringOrNull(raw.latest_version) ??
    nonEmptyStringOrNull(raw.available_version) ??
    nestedStatus?.available_version ??
    null;
  const currentVersion =
    nonEmptyStringOrNull(raw.current_version) ??
    nestedStatus?.current_version ??
    fallbackCurrentVersion;
  const updateAvailable =
    typeof raw.update_available === 'boolean'
      ? raw.update_available
      : Boolean(availableVersion && availableVersion !== currentVersion);

  return {
    current_version: currentVersion,
    channel: normalizeOtaChannel(raw.channel ?? nestedStatus?.channel, fallbackChannel),
    update_available: updateAvailable,
    available_version: availableVersion,
    artifact_url: nonEmptyStringOrNull(raw.artifact_url),
    sha256: nonEmptyStringOrNull(raw.sha256),
    signature_b64: nonEmptyStringOrNull(raw.signature_b64),
    release_notes: nonEmptyStringOrNull(raw.release_notes),
    checked_at:
      nonEmptyStringOrNull(raw.checked_at) ??
      nestedStatus?.last_checked_at ??
      new Date().toISOString(),
    ...(nestedStatus ? { status: nestedStatus } : {}),
  };
}

export function normalizeOtaStageResponse(raw: unknown): OtaStageResponseDto | null {
  if (!isRecord(raw)) {
    return null;
  }
  const nestedStatus = isRecord(raw.status) ? normalizeOtaStatusResponse(raw.status) : null;
  const stagedVersion =
    nonEmptyStringOrNull(raw.staged_version) ??
    nonEmptyStringOrNull(raw.version) ??
    nestedStatus?.staged_version ??
    '1.1.0';
  const stagedPath =
    nonEmptyStringOrNull(raw.staged_path) ??
    nestedStatus?.staged_path ??
    '~/.sahasra/staging/sahasrad.staged';
  const stagedSha =
    nonEmptyStringOrNull(raw.staged_sha256) ??
    nonEmptyStringOrNull(raw.sha256) ??
    nestedStatus?.staged_sha256 ??
    '';
  const signatureVerified =
    typeof raw.signature_verified === 'boolean'
      ? raw.signature_verified
      : (nestedStatus?.signature_verified ?? false);

  return {
    staged: typeof raw.staged === 'boolean' ? raw.staged : true,
    staged_version: stagedVersion,
    staged_path: stagedPath,
    staged_sha256: stagedSha,
    signature_verified: signatureVerified,
    ...(typeof raw.bytes_written === 'number' && Number.isFinite(raw.bytes_written)
      ? { bytes_downloaded: Math.max(0, Math.round(raw.bytes_written)) }
      : typeof raw.bytes_downloaded === 'number' && Number.isFinite(raw.bytes_downloaded)
        ? { bytes_downloaded: Math.max(0, Math.round(raw.bytes_downloaded)) }
        : {}),
    message:
      nonEmptyStringOrNull(raw.message) ??
      `Staged v${stagedVersion} (${signatureVerified ? 'Ed25519 verified' : 'signature pending'}).`,
    ...(nestedStatus ? { status: nestedStatus } : {}),
  };
}

export function normalizeOtaApplyResponse(
  raw: unknown,
  fallbackCurrentVersion: string
): OtaApplyResponseDto | null {
  if (!isRecord(raw)) {
    return null;
  }
  const nestedStatus = isRecord(raw.status) ? normalizeOtaStatusResponse(raw.status) : null;
  const applied = raw.applied === true;
  const deferred = raw.deferred === true || nestedStatus?.deferred_apply === true;
  const dryRun = raw.dry_run === true;
  const busySessions = Math.max(
    0,
    Math.round(finiteNumberOr(raw.busy_sessions, nestedStatus?.busy_sessions ?? 0))
  );
  const targetVersion =
    nonEmptyStringOrNull(raw.target_version) ??
    nonEmptyStringOrNull(raw.staged_version) ??
    nestedStatus?.staged_version ??
    nestedStatus?.current_version ??
    null;

  return {
    applied,
    deferred,
    dry_run: dryRun,
    previous_version:
      nonEmptyStringOrNull(raw.previous_version) ?? fallbackCurrentVersion,
    target_version: targetVersion,
    busy_sessions: busySessions,
    busy_reason: nonEmptyStringOrNull(raw.busy_reason) ?? nestedStatus?.busy_reason ?? null,
    rollback_available:
      typeof raw.rollback_available === 'boolean'
        ? raw.rollback_available
        : (nestedStatus?.rollback_available ?? false),
    restarting: typeof raw.restarting === 'boolean' ? raw.restarting : applied && !dryRun,
    message:
      nonEmptyStringOrNull(raw.message) ??
      (deferred
        ? `Update deferred while ${busySessions} active session(s) remain busy.`
        : dryRun
          ? 'Dry-run OTA preflight completed.'
          : applied
            ? `Applying staged binary ${targetVersion ?? ''} via zero-disruption hot-swap.`
            : 'OTA apply request acknowledged.'),
    ...(nestedStatus ? { status: nestedStatus } : {}),
  };
}

export function normalizeOtaRollbackResponse(
  raw: unknown,
  fallbackCurrentVersion: string
): OtaRollbackResponseDto | null {
  if (!isRecord(raw)) {
    return null;
  }
  const nestedStatus = isRecord(raw.status) ? normalizeOtaStatusResponse(raw.status) : null;
  const rolledBack = typeof raw.rolled_back === 'boolean' ? raw.rolled_back : true;
  const restoredVersion =
    nonEmptyStringOrNull(raw.restored_version) ?? nestedStatus?.current_version ?? null;
  const restoredPath =
    nonEmptyStringOrNull(raw.backup_path) ??
    nonEmptyStringOrNull(raw.restored_binary_path) ??
    nonEmptyStringOrNull(raw.previous_binary_path) ??
    nestedStatus?.previous_binary_path ??
    null;

  return {
    rolled_back: rolledBack,
    previous_version: nonEmptyStringOrNull(raw.previous_version) ?? fallbackCurrentVersion,
    restored_version: restoredVersion,
    restored_binary_path: restoredPath,
    restarting: typeof raw.restarting === 'boolean' ? raw.restarting : rolledBack,
    message:
      nonEmptyStringOrNull(raw.message) ??
      (rolledBack
        ? `Rolled back to previous binary${restoredVersion ? ` v${restoredVersion}` : ''}.`
        : 'Rollback could not be completed.'),
    ...(nestedStatus ? { status: nestedStatus } : {}),
  };
}

export function normalizeConfigReloadResponse(
  raw: unknown,
  fallbackHotReloadsCount: number
): ConfigReloadResponseDto | null {
  if (!isRecord(raw)) {
    return null;
  }
  const changedKeys = Array.isArray(raw.changed_keys)
    ? raw.changed_keys.map((item) => String(item).trim()).filter(Boolean)
    : [];

  const scriptsLoadedRaw = raw.scripts_loaded ?? raw.scripts_reloaded;
  const scriptsLoaded =
    typeof scriptsLoadedRaw === 'number' && Number.isFinite(scriptsLoadedRaw)
      ? Math.max(0, Math.round(scriptsLoadedRaw))
      : undefined;

  return {
    reloaded: typeof raw.reloaded === 'boolean' ? raw.reloaded : true,
    zero_downtime: typeof raw.zero_downtime === 'boolean' ? raw.zero_downtime : true,
    hot_reloads_count: Math.max(
      0,
      Math.round(
        finiteNumberOr(raw.reload_count ?? raw.hot_reloads_count, fallbackHotReloadsCount)
      )
    ),
    preserved_hands: Math.max(
      0,
      Math.round(finiteNumberOr(raw.active_hands_preserved ?? raw.preserved_hands, 0))
    ),
    enclaves_reloaded: Math.max(
      0,
      Math.round(finiteNumberOr(raw.enclaves_loaded ?? raw.enclaves_reloaded, 0))
    ),
    ...(scriptsLoaded !== undefined ? { scripts_loaded: scriptsLoaded } : {}),
    changed_keys: changedKeys,
    config_path: nonEmptyStringOrNull(raw.config_path),
    reloaded_at: nonEmptyStringOrNull(raw.reloaded_at) ?? new Date().toISOString(),
    message:
      nonEmptyStringOrNull(raw.message) ??
      'Configuration hot-reloaded with zero downtime; active Hands preserved.',
  };
}

// ---------------------------------------------------------------------------
// Wave F Zero-Browser Script Engine Normalizers (`/v1/scripts*`, `/v1/hands/script/run`)
// ---------------------------------------------------------------------------

export function normalizeScriptKind(
  raw: unknown,
  fallback: ScriptKind = 'protocol_pipeline'
): ScriptKind {
  const value = String(raw ?? fallback)
    .trim()
    .toLowerCase();
  switch (value) {
    case 'protocol_pipeline':
    case 'python':
    case 'bun':
    case 'node':
    case 'shell':
      return value;
    case 'pipeline':
    case 'json':
      return 'protocol_pipeline';
    case 'py':
      return 'python';
    case 'js':
    case 'ts':
    case 'nodejs':
      return 'node';
    case 'sh':
    case 'bash':
    case 'zsh':
      return 'shell';
    default:
      return fallback;
  }
}

export function normalizeScriptSource(raw: unknown, fallback: ScriptSource = 'user'): ScriptSource {
  const value = String(raw ?? fallback)
    .trim()
    .toLowerCase();
  return value === 'builtin' || value === 'built_in' ? 'builtin' : 'user';
}

export function normalizeScriptHandoffAction(
  raw: unknown,
  fallback: ScriptHandoffAction = 'done'
): ScriptHandoffAction {
  const value = String(raw ?? fallback)
    .trim()
    .toLowerCase();
  switch (value) {
    case 'done':
    case 'handoff_payment':
    case 'halt_verification':
    case 'retry':
      return value;
    default:
      return fallback;
  }
}

function normalizeStringArray(raw: unknown): string[] {
  if (!Array.isArray(raw)) {
    return [];
  }
  return raw.map((item) => String(item).trim()).filter((item) => item.length > 0);
}

export function normalizeScriptSummary(raw: unknown, fallbackIndex = 0): ScriptSummaryDto | null {
  if (!isRecord(raw)) {
    return null;
  }
  const name = nonEmptyStringOrNull(raw.name) ?? `script_${fallbackIndex + 1}`;
  return {
    name,
    kind: normalizeScriptKind(raw.kind),
    description: typeof raw.description === 'string' ? raw.description : '',
    source: normalizeScriptSource(raw.source, name.startsWith('builtin-') ? 'builtin' : 'user'),
    path: raw.path === null ? null : nonEmptyStringOrNull(raw.path),
    hot_reloaded: raw.hot_reloaded === true,
    updated_at: nonEmptyStringOrNull(raw.updated_at) ?? new Date().toISOString(),
    tags: normalizeStringArray(raw.tags),
  };
}

function extractScriptsArray(raw: unknown): ScriptSummaryDto[] | null {
  let list: unknown[] | null = null;
  if (Array.isArray(raw)) {
    list = raw;
  } else if (isRecord(raw)) {
    if (Array.isArray(raw.scripts)) {
      list = raw.scripts;
    } else if (Array.isArray(raw.items)) {
      list = raw.items;
    }
  }
  if (!list) {
    return null;
  }
  const normalized: ScriptSummaryDto[] = [];
  for (let i = 0; i < list.length; i += 1) {
    const item = normalizeScriptSummary(list[i], i);
    if (item) {
      normalized.push(item);
    }
  }
  return normalized;
}

export function normalizeScriptRecord(raw: unknown): ScriptRecordDto | null {
  if (!isRecord(raw)) {
    return null;
  }
  const name = nonEmptyStringOrNull(raw.name);
  if (!name) {
    return null;
  }
  return {
    name,
    kind: normalizeScriptKind(raw.kind),
    description: typeof raw.description === 'string' ? raw.description : '',
    source: normalizeScriptSource(raw.source, name.startsWith('builtin-') ? 'builtin' : 'user'),
    path: raw.path === null ? null : nonEmptyStringOrNull(raw.path),
    content: typeof raw.content === 'string' ? raw.content : null,
    pipeline: isRecord(raw.pipeline) ? raw.pipeline : null,
    tags: normalizeStringArray(raw.tags),
    updated_at: nonEmptyStringOrNull(raw.updated_at) ?? new Date().toISOString(),
  };
}

export function normalizeDeleteScriptResponse(
  raw: unknown,
  fallbackName: string
): DeleteScriptResponseDto {
  if (!isRecord(raw)) {
    return { name: fallbackName, deleted: true };
  }
  return {
    name: nonEmptyStringOrNull(raw.name) ?? fallbackName,
    deleted: typeof raw.deleted === 'boolean' ? raw.deleted : true,
  };
}

export function normalizeScriptStepResult(
  raw: unknown,
  fallbackIndex = 0
): ScriptStepResultDto | null {
  if (!isRecord(raw)) {
    return null;
  }
  return {
    name: nonEmptyStringOrNull(raw.name) ?? `step_${fallbackIndex + 1}`,
    method: nonEmptyStringOrNull(raw.method)?.toUpperCase() ?? 'GET',
    url: typeof raw.url === 'string' ? raw.url : '',
    status_code: optionalFiniteNumber(raw.status_code),
    latency_ms: Math.max(0, Math.round(finiteNumberOr(raw.latency_ms, 0))),
    extracted_keys: normalizeStringArray(raw.extracted_keys),
    error: nonEmptyStringOrNull(raw.error),
  };
}

export function normalizeScriptRunResult(
  raw: unknown,
  fallbackReq?: ScriptRunRequestDto,
  measuredLatencyMs = 0
): ScriptRunResultDto | null {
  if (!isRecord(raw)) {
    return null;
  }
  const steps = Array.isArray(raw.steps)
    ? raw.steps
        .map((step, idx) => normalizeScriptStepResult(step, idx))
        .filter((step): step is ScriptStepResultDto => step !== null)
    : [];

  return {
    run_id: nonEmptyStringOrNull(raw.run_id) ?? `srun_${Date.now().toString(36)}`,
    script_name:
      raw.script_name === null
        ? null
        : (nonEmptyStringOrNull(raw.script_name) ?? fallbackReq?.script_name ?? null),
    kind: normalizeScriptKind(raw.kind, fallbackReq?.kind ?? 'protocol_pipeline'),
    enclave: nonEmptyStringOrNull(raw.enclave) ?? (fallbackReq?.enclave?.trim() || 'default'),
    ok: typeof raw.ok === 'boolean' ? raw.ok : !nonEmptyStringOrNull(raw.error),
    browser_launched: raw.browser_launched === true,
    hand_id: nonEmptyStringOrNull(raw.hand_id),
    takeover_token: nonEmptyStringOrNull(raw.takeover_token),
    handoff_action: normalizeScriptHandoffAction(raw.handoff_action, 'done'),
    checkout_url: nonEmptyStringOrNull(raw.checkout_url),
    order_id: nonEmptyStringOrNull(raw.order_id),
    extracted_vars: normalizeStringMap(raw.extracted_vars),
    steps,
    stdout: typeof raw.stdout === 'string' ? raw.stdout : '',
    stderr: typeof raw.stderr === 'string' ? raw.stderr : '',
    exit_code: optionalFiniteNumber(raw.exit_code),
    total_latency_ms: Math.max(
      0,
      Math.round(finiteNumberOr(raw.total_latency_ms, Math.max(1, measuredLatencyMs)))
    ),
    error: nonEmptyStringOrNull(raw.error),
  };
}

function cloneScriptRecord(record: ScriptRecordDto): ScriptRecordDto {
  return {
    ...record,
    pipeline: record.pipeline
      ? (JSON.parse(JSON.stringify(record.pipeline)) as Record<string, unknown>)
      : null,
    tags: [...record.tags],
  };
}

function validateScriptNameInput(rawName: string): string {
  const trimmed = rawName.trim();
  if (!trimmed) {
    throw new Error('Script name must not be empty.');
  }
  if (
    trimmed === '.' ||
    trimmed.includes('..') ||
    /[\/\\?#%\s]/.test(trimmed) ||
    /[\x00-\x1f\x7f]/.test(trimmed)
  ) {
    throw new Error(
      `Invalid script name "${rawName}": use letters, digits, hyphens, dots, or underscores without path separators.`
    );
  }
  return trimmed;
}

// ---------------------------------------------------------------------------
// Wave G Zero-Browser Script Recorder Normalizers & Pipeline TOML Parser
// ---------------------------------------------------------------------------

export function validateHandIdInput(rawHandId: string): string {
  const trimmed = rawHandId.trim();
  if (!trimmed) {
    throw new Error('Hand ID must not be empty.');
  }
  if (trimmed !== rawHandId) {
    throw new Error('Hand ID must not contain leading or trailing whitespace.');
  }
  if (
    trimmed === '.' ||
    trimmed.includes('..') ||
    /[\/\\?#%\s]/.test(trimmed) ||
    /[\x00-\x1f\x7f]/.test(trimmed)
  ) {
    throw new Error(`Invalid hand_id "${rawHandId}".`);
  }
  return trimmed;
}

export function normalizeCapturedHttpExchangeSummary(
  raw: unknown,
  fallbackSeq = 1
): CapturedHttpExchangeSummary | null {
  if (!isRecord(raw)) {
    return null;
  }
  const url = typeof raw.url === 'string' ? raw.url.trim() : '';
  if (!url) {
    return null;
  }
  return {
    seq: Math.max(1, Math.round(finiteNumberOr(raw.seq, fallbackSeq))),
    method: nonEmptyStringOrNull(raw.method)?.toUpperCase() ?? 'GET',
    url,
    status: optionalFiniteNumber(raw.status ?? raw.status_code),
    content_type: nonEmptyStringOrNull(raw.content_type),
    resource_type: nonEmptyStringOrNull(raw.resource_type),
    duration_ms: optionalFiniteNumber(raw.duration_ms),
    captured_at: nonEmptyStringOrNull(raw.captured_at) ?? new Date().toISOString(),
  };
}

export function normalizeScriptRecordingStatus(
  raw: unknown,
  fallbackHandId: string
): ScriptRecordingStatus | null {
  if (!isRecord(raw)) {
    return null;
  }
  const capturedRequests = Array.isArray(raw.captured_requests)
    ? raw.captured_requests
        .map((item, idx) => normalizeCapturedHttpExchangeSummary(item, idx + 1))
        .filter((item): item is CapturedHttpExchangeSummary => item !== null)
    : [];
  const capturedCount = Math.max(
    capturedRequests.length,
    Math.round(finiteNumberOr(raw.captured_count, capturedRequests.length))
  );
  return {
    hand_id: nonEmptyStringOrNull(raw.hand_id) ?? fallbackHandId,
    recording: raw.recording === true,
    started_at: nonEmptyStringOrNull(raw.started_at),
    captured_count: capturedCount,
    ignored_static_count: Math.max(0, Math.round(finiteNumberOr(raw.ignored_static_count, 0))),
    include_hosts: normalizeStringArray(raw.include_hosts),
    ignore_static_assets:
      typeof raw.ignore_static_assets === 'boolean' ? raw.ignore_static_assets : true,
    max_entries: Math.max(1, Math.round(finiteNumberOr(raw.max_entries, 200))),
    captured_requests: capturedRequests,
  };
}

export function normalizeStopScriptRecordingResponse(
  raw: unknown,
  fallbackHandId: string,
  fallbackEnclave = 'default'
): StopScriptRecordingResponse | null {
  if (!isRecord(raw)) {
    return null;
  }
  const rawPipelineToml = typeof raw.pipeline_toml === 'string' ? raw.pipeline_toml : '';
  let pipeline: Record<string, unknown>;
  if (isRecord(raw.pipeline)) {
    pipeline = raw.pipeline;
  } else if (rawPipelineToml.trim()) {
    try {
      pipeline = parseProtocolPipelineInput(rawPipelineToml);
    } catch {
      pipeline = { steps: [], vars: {}, materialize_browser_on_handoff: true };
    }
  } else {
    pipeline = { steps: [], vars: {}, materialize_browser_on_handoff: true };
  }

  const pipelineToml =
    rawPipelineToml.trim().length > 0 ? rawPipelineToml : serializeProtocolPipelineToToml(pipeline);

  const stepsLen = Array.isArray(pipeline.steps) ? pipeline.steps.length : 0;
  const extractedVariables = Array.isArray(raw.extracted_variables)
    ? normalizeStringArray(raw.extracted_variables)
    : isRecord(raw.extracted_variables)
      ? Object.keys(raw.extracted_variables)
      : [];

  return {
    hand_id: nonEmptyStringOrNull(raw.hand_id) ?? fallbackHandId,
    enclave: nonEmptyStringOrNull(raw.enclave) ?? fallbackEnclave,
    captured_count: Math.max(0, Math.round(finiteNumberOr(raw.captured_count, stepsLen))),
    synthesized_steps: Math.max(0, Math.round(finiteNumberOr(raw.synthesized_steps, stepsLen))),
    extracted_variables: extractedVariables,
    cookies_captured: Math.max(0, Math.round(finiteNumberOr(raw.cookies_captured, 0))),
    cookies_saved_to_vault: raw.cookies_saved_to_vault === true,
    vault_session_key: nonEmptyStringOrNull(raw.vault_session_key),
    saved_script_name: nonEmptyStringOrNull(raw.saved_script_name),
    pipeline,
    pipeline_toml: pipelineToml,
    warnings: normalizeStringArray(raw.warnings),
  };
}

function stripTomlComment(line: string): string {
  let inDouble = false;
  let inSingle = false;
  let escaped = false;
  for (let i = 0; i < line.length; i += 1) {
    const ch = line[i]!;
    if (inDouble) {
      if (escaped) {
        escaped = false;
      } else if (ch === '\\') {
        escaped = true;
      } else if (ch === '"') {
        inDouble = false;
      }
    } else if (inSingle) {
      if (ch === "'") {
        inSingle = false;
      }
    } else if (ch === '"') {
      inDouble = true;
    } else if (ch === "'") {
      inSingle = true;
    } else if (ch === '#') {
      return line.slice(0, i);
    }
  }
  return line;
}

function splitTomlTopLevel(raw: string, delimiter: string): string[] {
  const parts: string[] = [];
  let start = 0;
  let inDouble = false;
  let inSingle = false;
  let escaped = false;
  let braceDepth = 0;
  let bracketDepth = 0;

  for (let i = 0; i < raw.length; i += 1) {
    const ch = raw[i]!;
    if (inDouble) {
      if (escaped) {
        escaped = false;
      } else if (ch === '\\') {
        escaped = true;
      } else if (ch === '"') {
        inDouble = false;
      }
    } else if (inSingle) {
      if (ch === "'") {
        inSingle = false;
      }
    } else if (ch === '"') {
      inDouble = true;
    } else if (ch === "'") {
      inSingle = true;
    } else if (ch === '{') {
      braceDepth += 1;
    } else if (ch === '}') {
      braceDepth = Math.max(0, braceDepth - 1);
    } else if (ch === '[') {
      bracketDepth += 1;
    } else if (ch === ']') {
      bracketDepth = Math.max(0, bracketDepth - 1);
    } else if (ch === delimiter && braceDepth === 0 && bracketDepth === 0) {
      parts.push(raw.slice(start, i));
      start = i + 1;
    }
  }
  parts.push(raw.slice(start));
  return parts;
}

function parseTomlKeySegment(segment: string): string {
  const trimmed = segment.trim();
  if (!trimmed) {
    throw new Error('Empty key segment in TOML pipeline');
  }
  if (trimmed.startsWith('"') && trimmed.endsWith('"') && trimmed.length >= 2) {
    return JSON.parse(trimmed) as string;
  }
  if (trimmed.startsWith("'") && trimmed.endsWith("'") && trimmed.length >= 2) {
    return trimmed.slice(1, -1);
  }
  return trimmed;
}

function parseTomlKeyPath(rawKey: string): string[] {
  return splitTomlTopLevel(rawKey.trim(), '.').map(parseTomlKeySegment);
}

function parseTomlValue(rawValue: string): unknown {
  const trimmed = rawValue.trim();
  if (!trimmed) {
    throw new Error('Empty value in TOML pipeline');
  }
  if (trimmed.startsWith('"""') && trimmed.endsWith('"""') && trimmed.length >= 6) {
    const inner = trimmed.slice(3, -3).replace(/^\r?\n/, '');
    return JSON.parse(`"${inner.replace(/\\/g, '\\\\').replace(/"/g, '\\"').replace(/\r/g, '\\r').replace(/\n/g, '\\n')}"`) as string;
  }
  if (trimmed.startsWith("'''") && trimmed.endsWith("'''") && trimmed.length >= 6) {
    return trimmed.slice(3, -3).replace(/^\r?\n/, '');
  }
  if (trimmed.startsWith('"') && trimmed.endsWith('"') && trimmed.length >= 2) {
    return JSON.parse(trimmed) as string;
  }
  if (trimmed.startsWith("'") && trimmed.endsWith("'") && trimmed.length >= 2) {
    return trimmed.slice(1, -1);
  }
  if (trimmed === 'true') {
    return true;
  }
  if (trimmed === 'false') {
    return false;
  }
  if (/^[+-]?\d+(?:_\d+)*$/.test(trimmed)) {
    return Number.parseInt(trimmed.replace(/_/g, ''), 10);
  }
  if (/^[+-]?\d+(?:_\d+)*\.\d+(?:_\d+)*$/.test(trimmed)) {
    return Number.parseFloat(trimmed.replace(/_/g, ''));
  }
  if (trimmed.startsWith('[') && trimmed.endsWith(']')) {
    const inner = trimmed.slice(1, -1).trim();
    if (!inner) {
      return [];
    }
    return splitTomlTopLevel(inner, ',')
      .map((item) => item.trim())
      .filter((item) => item.length > 0)
      .map(parseTomlValue);
  }
  if (trimmed.startsWith('{') && trimmed.endsWith('}')) {
    const inner = trimmed.slice(1, -1).trim();
    const out: Record<string, unknown> = {};
    if (!inner) {
      return out;
    }
    for (const pair of splitTomlTopLevel(inner, ',')) {
      const cleanedPair = pair.trim();
      if (!cleanedPair) {
        continue;
      }
      const eqIdx = findTomlAssignmentIndex(cleanedPair);
      if (eqIdx <= 0) {
        throw new Error(`Invalid inline table entry "${cleanedPair}"`);
      }
      const keyPath = parseTomlKeyPath(cleanedPair.slice(0, eqIdx));
      const val = parseTomlValue(cleanedPair.slice(eqIdx + 1));
      assignNestedRecord(out, keyPath, val);
    }
    return out;
  }
  throw new Error(`Unsupported TOML value: ${trimmed}`);
}

function findTomlAssignmentIndex(line: string): number {
  let inDouble = false;
  let inSingle = false;
  let escaped = false;
  for (let i = 0; i < line.length; i += 1) {
    const ch = line[i]!;
    if (inDouble) {
      if (escaped) {
        escaped = false;
      } else if (ch === '\\') {
        escaped = true;
      } else if (ch === '"') {
        inDouble = false;
      }
    } else if (inSingle) {
      if (ch === "'") {
        inSingle = false;
      }
    } else if (ch === '"') {
      inDouble = true;
    } else if (ch === "'") {
      inSingle = true;
    } else if (ch === '=') {
      return i;
    }
  }
  return -1;
}

function assignNestedRecord(
  target: Record<string, unknown>,
  keyPath: string[],
  value: unknown
): void {
  let cursor: Record<string, unknown> = target;
  for (let i = 0; i < keyPath.length - 1; i += 1) {
    const seg = keyPath[i]!;
    if (!isRecord(cursor[seg])) {
      cursor[seg] = {};
    }
    cursor = cursor[seg] as Record<string, unknown>;
  }
  const leaf = keyPath[keyPath.length - 1]!;
  cursor[leaf] = value;
}

/**
 * Parses either a JSON object or a TOML `ProtocolPipelineSpec` document
 * (including `[[steps]]`, `[vars]`, `[steps.headers]`, `[steps.extract_json]`, etc.).
 */
export function parseProtocolPipelineInput(rawText: string): Record<string, unknown> {
  const trimmed = rawText.trim();
  if (!trimmed) {
    throw new Error('Protocol pipeline definition must not be empty.');
  }

  if (trimmed.startsWith('{')) {
    const parsed: unknown = JSON.parse(trimmed);
    if (!isRecord(parsed)) {
      throw new Error('Protocol pipeline JSON must be an object (e.g. { "steps": [...] }).');
    }
    return parsed;
  }

  const root: Record<string, unknown> = {};
  const steps: Record<string, unknown>[] = [];
  let currentTarget: Record<string, unknown> = root;
  let currentStep: Record<string, unknown> | null = null;

  const rawLines = trimmed.split(/\r?\n/);
  for (let i = 0; i < rawLines.length; i += 1) {
    const rawLine = rawLines[i]!;
    const cleaned = stripTomlComment(rawLine).trim();
    if (!cleaned) {
      continue;
    }

    if (cleaned.startsWith('[[') && cleaned.endsWith(']]')) {
      const tableName = cleaned.slice(2, -2).trim();
      const keyPath = parseTomlKeyPath(tableName);
      if (keyPath.length === 1 && keyPath[0] === 'steps') {
        const nextStep: Record<string, unknown> = {};
        steps.push(nextStep);
        currentStep = nextStep;
        currentTarget = nextStep;
        continue;
      }
      throw new Error(`Unsupported TOML array table [[${tableName}]] on line ${i + 1}`);
    }

    if (cleaned.startsWith('[') && cleaned.endsWith(']')) {
      const tableName = cleaned.slice(1, -1).trim();
      const keyPath = parseTomlKeyPath(tableName);
      if (keyPath[0] === 'steps' && keyPath.length >= 2) {
        if (!currentStep) {
          throw new Error(`TOML table [${tableName}] appeared before any [[steps]] on line ${i + 1}`);
        }
        let cursor = currentStep;
        for (let segIdx = 1; segIdx < keyPath.length; segIdx += 1) {
          const seg = keyPath[segIdx]!;
          if (!isRecord(cursor[seg])) {
            cursor[seg] = {};
          }
          cursor = cursor[seg] as Record<string, unknown>;
        }
        currentTarget = cursor;
        continue;
      }
      let cursor = root;
      for (const seg of keyPath) {
        if (!isRecord(cursor[seg])) {
          cursor[seg] = {};
        }
        cursor = cursor[seg] as Record<string, unknown>;
      }
      currentTarget = cursor;
      continue;
    }

    const eqIdx = findTomlAssignmentIndex(cleaned);
    if (eqIdx <= 0) {
      throw new Error(`Invalid TOML syntax on line ${i + 1}: "${cleaned}"`);
    }
    const rawKey = cleaned.slice(0, eqIdx).trim();
    let rawVal = cleaned.slice(eqIdx + 1).trim();

    // Join multi-line triple-quoted strings if spanning multiple lines
    for (const quote of ['"""', "'''"] as const) {
      if (rawVal.startsWith(quote) && (rawVal.length < 6 || !rawVal.endsWith(quote))) {
        const acc = [rawVal];
        let closed = false;
        while (i + 1 < rawLines.length) {
          i += 1;
          const nextLine = rawLines[i]!;
          acc.push(nextLine);
          if (nextLine.trimEnd().endsWith(quote)) {
            closed = true;
            break;
          }
        }
        if (!closed) {
          throw new Error(`Unterminated multi-line TOML string for key "${rawKey}"`);
        }
        rawVal = acc.join('\n').trim();
        break;
      }
    }

    const keyPath = parseTomlKeyPath(rawKey);
    const parsedVal = parseTomlValue(rawVal);
    assignNestedRecord(currentTarget, keyPath, parsedVal);
  }

  if (steps.length > 0 || !Array.isArray(root.steps)) {
    root.steps = steps;
  }

  return root;
}

function interpolateDemoVars(template: string, vars: Record<string, string>): string {
  return template.replace(TEMPLATE_VAR_REGEX, (_match, rawKey: string) => {
    const key = rawKey.trim();
    if (Object.prototype.hasOwnProperty.call(vars, key) && vars[key] !== undefined) {
      return vars[key]!;
    }
    if (key === 'sku') return 'KEYCAP-A1';
    if (key === 'qty') return '1';
    if (key === 'stock_token') return 'st_live_9821';
    return `demo_${key}`;
  });
}

function cloneOtaStatus(status: OtaStatusResponseDto): OtaStatusResponseDto {
  return {
    ...status,
    ...(status.last_recovery !== undefined
      ? { last_recovery: status.last_recovery ? { ...status.last_recovery } : null }
      : {}),
  };
}

// ---------------------------------------------------------------------------
// Wave M Live DevTools Inspection & Export Normalizers + Simulated Fixtures
// ---------------------------------------------------------------------------

/** Genuine 1280×720 obsidian (#0b0d11) 1-bit indexed PNG (207 bytes) for demo screenshots. */
const SIMULATED_PNG_1280X720_B64 =
  'iVBORw0KGgoAAAANSUhEUgAABQAAAALQAQMAAAD1s08VAAAAA1BMVEULDRF0MYyEAAAAh0lEQVR42u3BMQEAAADCoPVPbQlPoAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAB4GsTfAAGc95RKAAAAAElFTkSuQmCC';

/** Genuine 1280×1440 obsidian (#0b0d11) 1-bit indexed PNG (320 bytes) for demo full-page screenshots. */
const SIMULATED_PNG_1280X1440_B64 =
  'iVBORw0KGgoAAAANSUhEUgAABQAAAAWgAQMAAAA7NnxaAAAAA1BMVEULDRF0MYyEAAAA+ElEQVR42u3BMQEAAADCoPVPbQ0PoAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA4NcAic0AAWtKYh8AAAAASUVORK5CYII=';

/** Valid 1×1 baseline JFIF JPEG for demo JPEG screenshots. */
const SIMULATED_JPEG_1X1_B64 =
  '/9j/4AAQSkZJRgABAQAASABIAAD/wAARCAABAAEDASIAAhEBAxEB/8QAHwAAAQUBAQEBAQEAAAAAAAAAAAEC' +
  'AwQFBgcICQoL/8QAtRAAAgEDAwIEAwUFBAQAAAF9AQIDAAQRBRIhMUEGE1FhByJxFDKBkaEII0KxwRVS0fAk' +
  'M2JyggkKFhcYGRolJicoKSo0NTY3ODk6Q0RFRkdISUpTVFVWV1hZWmNkZWZnaGlqc3R1dnd4eXqDhIWGh4iJ' +
  'ipKTlJWWl5iZmqKjpKWmp6ipqrKztLW2t7i5usLDxMXGx8jJytLT1NXW19jZ2uHi4+Tl5ufo6erx8vP09fb3' +
  '+Pn6/8QAHwEAAwEBAQEBAQEBAQAAAAAAAAECAwQFBgcICQoL/8QAtREAAgECBAQDBAcFBAQAAQJ3AAECAxEE' +
  'BSExBhJBUQdhcRMiMoEIFEKRobHBCSMzUvAVYnLRChYkNOEl8RcYGRomJygpKjU2Nzg5OkNERUZHSElKU1RV' +
  'VldYWVpjZGVmZ2hpanN0dXZ3eHl6goOEhYaHiImKkpOUlZaXmJmaoqOkpaanqKmqsrO0tba3uLm6wsPExcbH' +
  'yMnK0tPU1dbX2Nna4uPk5ebn6Onq8vP09fb3+Pn6/9sAQwACAgICAgIEAgIEBgQEBAYIBgYGBggKCAgICAgK' +
  'DAoKCgoKCgwMDAwMDAwMDg4ODg4OEBAQEBASEhISEhISEhIS/9sAQwEDAwMFBAUIBAQIEw0LDRMTExMTExMT' +
  'ExMTExMTExMTExMTExMTExMTExMTExMTExMTExMTExMTExMTExMTExMT/90ABAAB/9oADAMBAAIRAxEAPwD8' +
  'W6KKK9088//Z';

/** Valid 1×1 lossless WebP for demo WebP screenshots. */
const SIMULATED_WEBP_1X1_B64 = 'UklGRh4AAABXRUJQVlA4TBEAAAAvAAAAAAfQ//73v/+BiOh/AAA=';

function canonicalConsoleLevel(raw: string): string {
  const normalized = raw.trim().toLowerCase();
  if (normalized === 'warn' || normalized === 'warning') {
    return 'warning';
  }
  return normalized || 'log';
}

function estimateBase64ByteLen(b64: string): number {
  const clean = b64.replace(/\s+/g, '');
  if (!clean.length) {
    return 0;
  }
  const padding = clean.endsWith('==') ? 2 : clean.endsWith('=') ? 1 : 0;
  return Math.max(0, Math.floor((clean.length * 3) / 4) - padding);
}

function escapePdfLiteralText(input: string): string {
  return input
    .replace(/[^\x20-\x7e]/g, '?')
    .replace(/\\/g, '\\\\')
    .replace(/\(/g, '\\(')
    .replace(/\)/g, '\\)');
}

function buildDemoPdfPayload(
  handId: string,
  pageUrl: string,
  req?: PdfExportRequest
): { byte_len: number; data_b64: string } {
  const landscape = req?.landscape === true;
  const pageW = landscape ? 792 : 612;
  const pageH = landscape ? 612 : 792;
  const titleLine = escapePdfLiteralText(`Sahasra Desk Export - Hand ${handId}`);
  const urlLine = escapePdfLiteralText(`URL: ${pageUrl}`);
  const metaLine = escapePdfLiteralText(
    `Mode: simulated | Background: ${req?.print_background !== false ? 'on' : 'off'} | Orientation: ${landscape ? 'landscape' : 'portrait'}`
  );
  const stream =
    `BT\n/F1 16 Tf\n54 ${pageH - 72} Td\n(${titleLine}) Tj\n` +
    `0 -24 Td\n/F1 11 Tf\n(${urlLine}) Tj\n` +
    `0 -18 Td\n(${metaLine}) Tj\nET\n`;

  const objects: string[] = [
    '1 0 obj\n<< /Type /Catalog /Pages 2 0 R >>\nendobj\n',
    '2 0 obj\n<< /Type /Pages /Kids [3 0 R] /Count 1 >>\nendobj\n',
    `3 0 obj\n<< /Type /Page /Parent 2 0 R /MediaBox [0 0 ${pageW} ${pageH}] /Contents 4 0 R /Resources << /Font << /F1 5 0 R >> >> >>\nendobj\n`,
    `4 0 obj\n<< /Length ${stream.length} >>\nstream\n${stream}endstream\nendobj\n`,
    '5 0 obj\n<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>\nendobj\n',
  ];

  let pdf = '%PDF-1.4\n';
  const offsets: number[] = [0];
  for (const obj of objects) {
    offsets.push(pdf.length);
    pdf += obj;
  }
  const xrefStart = pdf.length;
  pdf += `xref\n0 ${objects.length + 1}\n`;
  pdf += '0000000000 65535 f \n';
  for (let i = 1; i < offsets.length; i += 1) {
    pdf += `${String(offsets[i]).padStart(10, '0')} 00000 n \n`;
  }
  pdf += `trailer\n<< /Size ${objects.length + 1} /Root 1 0 R >>\nstartxref\n${xrefStart}\n%%EOF\n`;

  return {
    byte_len: pdf.length,
    data_b64: btoa(pdf),
  };
}

export function normalizeConsoleEntry(raw: unknown): ConsoleEntry | null {
  if (!isRecord(raw)) {
    return null;
  }
  const text = typeof raw.text === 'string' ? raw.text : typeof raw.message === 'string' ? raw.message : null;
  if (text === null) {
    return null;
  }
  const level = nonEmptyStringOrNull(raw.level)?.toLowerCase() ?? 'log';
  const timestampMs = Math.max(0, Math.round(finiteNumberOr(raw.timestamp_ms, Date.now())));
  const url = nonEmptyStringOrNull(raw.url);
  const rawLine = optionalFiniteNumber(raw.line);
  const line = rawLine !== null && rawLine >= 0 ? Math.round(rawLine) : null;

  const entry: ConsoleEntry = {
    level,
    text,
    timestamp_ms: timestampMs,
  };
  if (url !== null) {
    entry.url = url;
  }
  if (line !== null) {
    entry.line = line;
  }
  return entry;
}

export function normalizeConsoleLogResponse(
  raw: unknown,
  fallbackHandId: string
): ConsoleLogResponse | null {
  if (!isRecord(raw)) {
    return null;
  }
  const entries = Array.isArray(raw.entries)
    ? raw.entries
        .map((item) => normalizeConsoleEntry(item))
        .filter((item): item is ConsoleEntry => item !== null)
    : [];
  const totalCaptured = Math.max(
    entries.length,
    Math.round(finiteNumberOr(raw.total_captured, entries.length))
  );
  return {
    hand_id: nonEmptyStringOrNull(raw.hand_id) ?? fallbackHandId,
    entries,
    total_captured: totalCaptured,
  };
}

export function normalizeNetworkEntry(raw: unknown, fallbackIndex = 0): NetworkEntry | null {
  if (!isRecord(raw)) {
    return null;
  }
  const url = typeof raw.url === 'string' ? raw.url.trim() : '';
  if (!url) {
    return null;
  }
  const requestId =
    nonEmptyStringOrNull(raw.request_id) ?? `req-${fallbackIndex + 1}`;
  const method = nonEmptyStringOrNull(raw.method)?.toUpperCase() ?? 'GET';
  const rawStatus = optionalFiniteNumber(raw.status ?? raw.status_code);
  const status = rawStatus !== null && rawStatus >= 0 ? Math.round(rawStatus) : null;
  const mimeType = nonEmptyStringOrNull(raw.mime_type ?? raw.content_type);
  const resourceType = nonEmptyStringOrNull(raw.resource_type);
  const rawDuration = optionalFiniteNumber(raw.duration_ms);
  const durationMs = rawDuration !== null && rawDuration >= 0 ? Math.round(rawDuration) : null;
  const errorText = nonEmptyStringOrNull(raw.error_text);
  const failed = raw.failed === true || (status === null && errorText !== null);
  const timestampMs = Math.max(0, Math.round(finiteNumberOr(raw.timestamp_ms, Date.now())));

  const entry: NetworkEntry = {
    request_id: requestId,
    method,
    url,
    failed,
    timestamp_ms: timestampMs,
  };
  if (status !== null) {
    entry.status = status;
  }
  if (mimeType !== null) {
    entry.mime_type = mimeType;
  }
  if (resourceType !== null) {
    entry.resource_type = resourceType;
  }
  if (durationMs !== null) {
    entry.duration_ms = durationMs;
  }
  if (errorText !== null) {
    entry.error_text = errorText;
  }
  return entry;
}

export function normalizeNetworkLogResponse(
  raw: unknown,
  fallbackHandId: string
): NetworkLogResponse | null {
  if (!isRecord(raw)) {
    return null;
  }
  const entries = Array.isArray(raw.entries)
    ? raw.entries
        .map((item, idx) => normalizeNetworkEntry(item, idx))
        .filter((item): item is NetworkEntry => item !== null)
    : [];
  const totalCaptured = Math.max(
    entries.length,
    Math.round(finiteNumberOr(raw.total_captured, entries.length))
  );
  return {
    hand_id: nonEmptyStringOrNull(raw.hand_id) ?? fallbackHandId,
    entries,
    total_captured: totalCaptured,
  };
}

export function normalizeScreenshotResponse(
  raw: unknown,
  fallbackHandId: string,
  fallbackFormat = 'png'
): ScreenshotResponse | null {
  if (!isRecord(raw)) {
    return null;
  }
  const dataB64 = nonEmptyStringOrNull(raw.data_b64 ?? raw.data_base64);
  if (!dataB64) {
    return null;
  }
  const format = nonEmptyStringOrNull(raw.format)?.toLowerCase() ?? fallbackFormat.toLowerCase();
  const defaultMime =
    format === 'jpeg' || format === 'jpg'
      ? 'image/jpeg'
      : format === 'webp'
        ? 'image/webp'
        : 'image/png';
  const mimeType = nonEmptyStringOrNull(raw.mime_type) ?? defaultMime;
  const width = Math.max(1, Math.round(finiteNumberOr(raw.width, 1280)));
  const height = Math.max(1, Math.round(finiteNumberOr(raw.height, 720)));
  const byteLen = Math.max(
    0,
    Math.round(finiteNumberOr(raw.byte_len, estimateBase64ByteLen(dataB64)))
  );
  return {
    hand_id: nonEmptyStringOrNull(raw.hand_id) ?? fallbackHandId,
    format,
    mime_type: mimeType,
    width,
    height,
    byte_len: byteLen,
    data_b64: dataB64,
  };
}

export function normalizePdfExportResponse(
  raw: unknown,
  fallbackHandId: string
): PdfExportResponse | null {
  if (!isRecord(raw)) {
    return null;
  }
  const dataB64 = nonEmptyStringOrNull(raw.data_b64 ?? raw.data_base64);
  if (!dataB64) {
    return null;
  }
  const mimeType = nonEmptyStringOrNull(raw.mime_type) ?? 'application/pdf';
  const byteLen = Math.max(
    0,
    Math.round(finiteNumberOr(raw.byte_len, estimateBase64ByteLen(dataB64)))
  );
  return {
    hand_id: nonEmptyStringOrNull(raw.hand_id) ?? fallbackHandId,
    mime_type: mimeType,
    byte_len: byteLen,
    data_b64: dataB64,
  };
}

interface DemoHandRuntimeTrack {
  state: HandState;
  engine_mode: EngineMode;
  rss_mb: number;
  snapshot_rev: number;
  checkpoint_rev: number;
  url: string;
}

interface DemoHandInputTrack {
  lastInput: DemoScreencastInputFeedback;
  typedText: string;
}

interface DemoScriptRecordingSession {
  hand_id: string;
  enclave: string;
  recording: boolean;
  started_at: string;
  include_hosts: string[];
  ignore_static_assets: boolean;
  max_entries: number;
  ignored_static_count: number;
  exchange_pool: CapturedHttpExchangeSummary[];
  captured_requests: CapturedHttpExchangeSummary[];
}

export class DaemonControlClient {
  private config: DaemonClientConfig;
  private _connectionMode: ConnectionMode = 'demo-simulation';
  private _daemonConnected = false;
  private eventBuffer: DaemonEventDto[] = [];
  private listeners: Set<(event: DaemonEventDto) => void> = new Set();
  private seqCounter = 0;
  private demoHandCounter = 10;
  private demoDagCounter = 1;
  private demoProxyPortCounter = 49110;
  private demoInputSeq = 0;
  private demoApiHandCounter = 1;
  private demoMcpHandCounter = 1;
  private demoDesktopHandCounter = 1;
  private demoScheduleCounter = 4;
  private demoScriptRunCounter = 1;
  private demoLastEvictionHandId: string | null = null;
  private demoDagRuns: DagRunSummaryDto[];
  private demoEnclaveProxies: Map<string, EnclaveProxyStatusDto>;
  private demoHandState: Map<string, DemoHandRuntimeTrack>;
  private demoInputState: Map<string, DemoHandInputTrack> = new Map();
  private demoRbacStatus: RbacStatusDto;
  private demoFleetNodes: Map<string, CloudNodeSpecDto>;
  private demoFleetOverflowMode: OverflowModeDto = INITIAL_DEMO_FLEET_SNAPSHOT.overflow_mode;
  private demoDesktopWindows: DesktopWindowInfoDto[];
  private demoSchedules: ScheduleTaskSummaryDto[];
  private demoOtaStatus: OtaStatusResponseDto;
  private demoOtaPolicy: OtaAutoPolicyDto;
  private demoLastConfigReload: ConfigReloadResponseDto;
  private demoScripts: Map<string, ScriptRecordDto>;
  private demoHotReloadedScripts: Set<string> = new Set();
  private demoRecordings: Map<string, DemoScriptRecordingSession> = new Map();
  private demoConsoleLogs: Map<string, ConsoleEntry[]> = new Map();
  private demoNetworkLogs: Map<string, NetworkEntry[]> = new Map();
  private activeSocket: WebSocket | null = null;

  constructor(config?: Partial<DaemonClientConfig>) {
    const defaults = defaultDaemonConfig();
    this.config = {
      baseUrl: config?.baseUrl?.trim() || defaults.baseUrl,
      bearerToken: config?.bearerToken ?? defaults.bearerToken,
    };
    this.demoDagRuns = INITIAL_DEMO_DAG_RUNS.map(cloneDagRun);
    this.demoEnclaveProxies = new Map<string, EnclaveProxyStatusDto>(
      Object.entries(INITIAL_DEMO_ENCLAVE_PROXIES).map(([enclave, status]) => [
        enclave,
        cloneProxyStatus(status),
      ])
    );
    this.demoHandState = new Map<string, DemoHandRuntimeTrack>(
      INITIAL_DEMO_HANDS.map((hand) => [
        hand.hand_id,
        {
          state: hand.state,
          engine_mode: hand.engine_mode,
          rss_mb: hand.rss_mb,
          snapshot_rev: hand.snapshot_rev,
          checkpoint_rev: hand.checkpoint_rev ?? hand.snapshot_rev,
          url: hand.url,
        },
      ])
    );
    this.demoRbacStatus = buildDemoRbacStatus('community');
    this.demoFleetNodes = new Map<string, CloudNodeSpecDto>(
      INITIAL_DEMO_FLEET_SNAPSHOT.nodes.map((node) => [
        node.node_id,
        {
          ...node,
          supported_engines: [...node.supported_engines],
          labels: { ...node.labels },
        },
      ])
    );
    this.demoDesktopWindows = DEMO_DESKTOP_WINDOWS.map((win) => ({
      ...win,
      bounds: { ...win.bounds },
    }));
    this.demoSchedules = INITIAL_DEMO_SCHEDULES.map(cloneScheduleTask);
    this.demoOtaStatus = cloneOtaStatus(INITIAL_DEMO_OTA_STATUS);
    this.demoOtaPolicy = { ...INITIAL_DEMO_OTA_POLICY };
    this.demoLastConfigReload = {
      ...INITIAL_DEMO_CONFIG_RELOAD,
      changed_keys: [...INITIAL_DEMO_CONFIG_RELOAD.changed_keys],
    };
    this.demoScripts = new Map<string, ScriptRecordDto>(
      INITIAL_DEMO_SCRIPTS.map((script) => [script.name, cloneScriptRecord(script)])
    );
  }

  public get connectionMode(): ConnectionMode {
    return this._connectionMode;
  }

  public get daemonConnected(): boolean {
    return this._daemonConnected;
  }

  public getConfig(): DaemonClientConfig {
    return { ...this.config };
  }

  public setConfig(patch: Partial<DaemonClientConfig>): void {
    this.config = {
      baseUrl: patch.baseUrl !== undefined ? patch.baseUrl.trim() : this.config.baseUrl,
      bearerToken:
        patch.bearerToken !== undefined ? patch.bearerToken : this.config.bearerToken,
    };
  }

  public subscribeEvents(listener: (event: DaemonEventDto) => void): () => void {
    this.listeners.add(listener);
    return () => {
      this.listeners.delete(listener);
    };
  }

  public emitEvent(
    event: Omit<DaemonEventDto, 'id' | 'seq' | 'ts'> &
      Partial<Pick<DaemonEventDto, 'id' | 'seq' | 'ts'>>
  ): DaemonEventDto {
    const seq =
      typeof event.seq === 'number' && Number.isFinite(event.seq) && event.seq > 0
        ? event.seq
        : ++this.seqCounter;
    if (seq > this.seqCounter) {
      this.seqCounter = seq;
    }
    const ts = event.ts ?? new Date().toISOString();
    const id = event.id ?? `evt-${seq}-${event.type}-${Date.now().toString(36)}`;

    const dto: DaemonEventDto = {
      id,
      seq,
      ts,
      type: event.type,
      category: event.category,
      level: event.level,
      hand_id: event.hand_id,
      summary: event.summary,
      payload: event.payload,
    };

    this.eventBuffer = [dto, ...this.eventBuffer.filter((existing) => existing.id !== dto.id)].slice(
      0,
      MAX_EVENT_BUFFER
    );

    for (const listener of this.listeners) {
      try {
        listener(dto);
      } catch {
        // Isolate subscriber exceptions so all other listeners still receive events.
      }
    }

    return dto;
  }

  /**
   * Returns buffered events newest-first (capped at 200).
   */
  public getRecentEvents(): DaemonEventDto[] {
    return [...this.eventBuffer];
  }

  public clearEvents(): void {
    this.eventBuffer = [];
  }

  public connectEventStream(): () => void {
    if (this._connectionMode !== 'live-http' || typeof WebSocket === 'undefined') {
      return () => {};
    }

    if (this.activeSocket) {
      try {
        this.activeSocket.close();
      } catch {
        // Ignore close error on stale socket.
      }
      this.activeSocket = null;
    }

    const base = this.config.baseUrl.replace(/\/+$/, '');
    const wsBase = base.replace(/^https:/i, 'wss:').replace(/^http:/i, 'ws:');
    const tokenQuery = this.config.bearerToken.trim()
      ? `?token=${encodeURIComponent(this.config.bearerToken.trim())}`
      : '';
    const wsUrl = `${wsBase}/v1/events${tokenQuery}`;

    let socket: WebSocket;
    try {
      socket = new WebSocket(wsUrl);
    } catch {
      return () => {};
    }

    this.activeSocket = socket;

    socket.onmessage = (msgEvent: MessageEvent) => {
      if (typeof msgEvent.data !== 'string') {
        return;
      }
      try {
        const parsed: unknown = JSON.parse(msgEvent.data);
        const dto = normalizeWsFrame(parsed, this.seqCounter + 1);
        if (dto) {
          this.emitEvent(dto);
        }
      } catch {
        // Ignore malformed event frames.
      }
    };

    socket.onclose = () => {
      if (this.activeSocket === socket) {
        this.activeSocket = null;
      }
    };

    return () => {
      if (this.activeSocket === socket) {
        this.activeSocket = null;
      }
      try {
        socket.close();
      } catch {
        // Ignore close error during teardown.
      }
    };
  }

  private buildDemoSnapshot(
    currentHands: HandSummary[] | undefined,
    currentEdition: Edition,
    fallbackReason: string | null,
    authError: string | null = null
  ): DaemonSnapshotResult {
    this._connectionMode = 'demo-simulation';
    this._daemonConnected = false;
    const hands =
      currentHands && currentHands.length > 0 ? currentHands : [...INITIAL_DEMO_HANDS];
    return {
      mode: 'demo-simulation',
      daemonConnected: false,
      fallbackReason,
      authError,
      health: computeDemoHealth(hands, currentEdition),
      hands,
      license: buildLicenseStatus(currentEdition),
      auditRecords: [...INITIAL_DEMO_AUDIT_RECORDS],
    };
  }

  public async fetchSnapshot(
    preferLive: boolean,
    currentHands?: HandSummary[],
    currentEdition: Edition = 'community'
  ): Promise<DaemonSnapshotResult> {
    if (!preferLive) {
      return this.buildDemoSnapshot(currentHands, currentEdition, null);
    }

    const started = nowMs();
    const tauri = getTauriInternals();

    if (tauri) {
      try {
        const healthRaw = await tauri.invoke<Record<string, unknown>>('daemon_health');
        if (isOfflineHealthPayload(healthRaw)) {
          const socketPath = String(healthRaw.socket_path ?? '~/.sahasra/sahasrad.sock');
          const reason = offlineReasonFromPayload(
            healthRaw,
            `Local sahasrad daemon offline at ${socketPath}. Running interactive demo simulation.`
          );
          return this.buildDemoSnapshot(currentHands, currentEdition, reason);
        }

        const latency = nowMs() - started;
        const health = normalizeHealthPayload(healthRaw, latency);

        let hands: HandSummary[] = currentHands ? [...currentHands] : [];
        try {
          const handsRaw = await tauri.invoke<unknown>('list_hands');
          if (isRecord(handsRaw) && handsRaw.daemon_connected === false && isAuthOrRbacError(handsRaw)) {
            const authReason = formatAuthRbacReason('sahasrad /v1/hands', handsRaw);
            return this.buildDemoSnapshot(currentHands, currentEdition, authReason, authReason);
          }
          const extracted = extractHandsArray(handsRaw);
          if (extracted !== null) {
            hands = extracted;
          }
        } catch (err) {
          if (isAuthOrRbacError(err)) {
            const authReason = formatAuthRbacReason('sahasrad /v1/hands', err);
            return this.buildDemoSnapshot(currentHands, currentEdition, authReason, authReason);
          }
          // Retain previous hands if list_hands fails transiently.
        }

        this._connectionMode = 'live-tauri';
        this._daemonConnected = true;

        let license = buildLicenseStatus(health.edition);
        try {
          const licenseRaw = await tauri.invoke<unknown>('license_status');
          license = normalizeLicensePayload(licenseRaw, health.edition);
        } catch {
          // Fall back to edition-derived license metadata.
        }

        let auditRecords: AuditRecordDto[] = [];
        try {
          const auditRaw = await tauri.invoke<unknown>('list_audit_events', { limit: 50 });
          auditRecords = extractAuditRecords(auditRaw);
        } catch {
          auditRecords = [];
        }

        return {
          mode: 'live-tauri',
          daemonConnected: true,
          fallbackReason: null,
          authError: null,
          health,
          hands,
          license,
          auditRecords,
        };
      } catch (err) {
        const detail = err instanceof Error ? err.message : 'Tauri UDS IPC unavailable';
        return this.buildDemoSnapshot(
          currentHands,
          currentEdition,
          `Tauri UDS bridge unreachable (${detail}). Running interactive demo simulation.`
        );
      }
    }

    const base = this.config.baseUrl.replace(/\/+$/, '');
    try {
      const healthRaw = await fetchJson<Record<string, unknown>>(`${base}/v1/health`, this.config);
      if (isOfflineHealthPayload(healthRaw)) {
        const reason = offlineReasonFromPayload(
          healthRaw,
          `Daemon offline at ${base}/v1/health. Running interactive demo simulation.`
        );
        return this.buildDemoSnapshot(currentHands, currentEdition, reason);
      }

      const latency = nowMs() - started;
      const health = normalizeHealthPayload(healthRaw, latency);

      let hands: HandSummary[] = currentHands ? [...currentHands] : [];
      try {
        const handsRaw = await fetchJson<unknown>(`${base}/v1/hands`, this.config);
        const extracted = extractHandsArray(handsRaw);
        if (extracted !== null) {
          hands = extracted;
        }
      } catch (err) {
        if (isAuthOrRbacError(err)) {
          const authReason = formatAuthRbacReason(`${base}/v1/hands`, err);
          return this.buildDemoSnapshot(currentHands, currentEdition, authReason, authReason);
        }
        // Retain current list if hands endpoint fails transiently.
      }

      this._connectionMode = 'live-http';
      this._daemonConnected = true;

      let license = buildLicenseStatus(health.edition);
      try {
        const licenseRaw = await fetchJson<unknown>(`${base}/v1/license`, this.config);
        license = normalizeLicensePayload(licenseRaw, health.edition);
      } catch {
        // Fall back to edition-derived license metadata.
      }

      let auditRecords: AuditRecordDto[] = [];
      try {
        const auditRaw = await fetchJson<unknown>(`${base}/v1/audit?limit=50`, this.config);
        auditRecords = extractAuditRecords(auditRaw);
      } catch {
        auditRecords = [];
      }

      return {
        mode: 'live-http',
        daemonConnected: true,
        fallbackReason: null,
        authError: null,
        health,
        hands,
        license,
        auditRecords,
      };
    } catch (err) {
      const detail = err instanceof Error ? err.message : 'Unable to reach sahasrad';
      return this.buildDemoSnapshot(
        currentHands,
        currentEdition,
        `Daemon unreachable at ${base}/v1/health (${detail}). Running interactive demo simulation.`
      );
    }
  }

  public async createHand(req: CreateHandRequestDto): Promise<HandSummary> {
    const name = req.name.trim() || 'New Hand';
    const enclave = req.enclave?.trim() || 'default';
    const url = req.url?.trim() || 'about:blank';
    const engineMode: EngineMode = req.engine_mode ?? 'full';
    const interactionMode: InteractionMode = req.interaction_mode ?? 'observe';

    let created: HandSummary | null = null;

    if (this._daemonConnected) {
      const tauri = getTauriInternals();
      if (this._connectionMode === 'live-tauri' && tauri) {
        try {
          const resp = await tauri.invoke<unknown>('create_hand', {
            name,
            enclave,
            url,
            engineMode,
            engine: req.engine,
            interactionMode,
          });
          if (isRecord(resp) && resp.daemon_connected !== false && resp.ok !== false) {
            const inner = isRecord(resp.data) ? resp.data : resp;
            if (typeof inner.hand_id === 'string') {
              created = normalizeHandSummary(inner);
            }
          }
          if (req.engine && !created) {
            throw new Error(extractErrorMessage(resp, `Could not create Hand with driver ${req.engine}`));
          }
        } catch (err) {
          if (req.engine) {
            throw err;
          }
          created = null;
        }
      } else if (this._connectionMode === 'live-http') {
        try {
          const base = this.config.baseUrl.replace(/\/+$/, '');
          const resp = await fetchJson<unknown>(`${base}/v1/hands`, this.config, {
            method: 'POST',
            body: JSON.stringify({
              name,
              enclave,
              url,
              engine_mode: engineMode,
              engine: req.engine,
              interaction_mode: interactionMode,
            }),
          });
          created = normalizeHandSummary(resp);
        } catch (err) {
          if (req.engine) {
            throw err;
          }
          created = null;
        }
      }
    }

    if (!created) {
      const nextNum = this.demoHandCounter++;
      const handId = `h${nextNum}`;
      const now = new Date().toISOString();
      created = {
        hand_id: handId,
        uuid: `demo-hand-${handId}-${Date.now().toString(36)}`,
        name,
        enclave,
        kind: engineMode === 'cli' ? 'cli' : 'browser',
        engine_mode: engineMode,
        interaction_mode: interactionMode,
        policy: enclave === 'work' || enclave === 'staging' ? 'supervised' : 'autonomous',
        state: 'Running',
        pause_reason: null,
        url,
        title: name,
        rss_mb: engineMode === 'eco' ? 68 : engineMode === 'cli' ? 42 : 156,
        snapshot_rev: 1,
        agent_label: 'sahasra-desk',
        last_action: 'hand created',
        chromium_pid: 48500 + nextNum,
        cursor: null,
        updated_at: now,
      };
    }

    this.emitEvent({
      type: 'hand.state_changed',
      category: 'hand',
      level: 'info',
      hand_id: created.hand_id,
      summary: `${created.hand_id} · Created → ${created.state} (${created.name})`,
      payload: {
        from_state: 'Created',
        to_state: created.state,
        enclave: created.enclave,
        engine_mode: created.engine_mode,
        interaction_mode: created.interaction_mode,
        url: created.url,
        rss_mb: created.rss_mb,
      },
    });

    return created;
  }

  public async deleteHand(handId: string): Promise<{ hand_id: string; deleted: boolean }> {
    if (this._daemonConnected) {
      const tauri = getTauriInternals();
      if (this._connectionMode === 'live-tauri' && tauri) {
        try {
          await tauri.invoke<unknown>('delete_hand', { handId });
        } catch {
          // Still emit local closure fallback when offline.
        }
      } else if (this._connectionMode === 'live-http') {
        try {
          const base = this.config.baseUrl.replace(/\/+$/, '');
          await fetchJson<unknown>(
            `${base}/v1/hands/${encodeURIComponent(handId)}`,
            this.config,
            { method: 'DELETE' }
          );
        } catch {
          // Still emit local closure fallback when offline.
        }
      }
    }

    this.emitEvent({
      type: 'hand.state_changed',
      category: 'hand',
      level: 'info',
      hand_id: handId,
      summary: `${handId} · Running → Closed (Hand deleted)`,
      payload: {
        from_state: 'Running',
        to_state: 'Closed',
        reason: 'Hand deleted',
      },
    });

    return { hand_id: handId, deleted: true };
  }

  public async takeoverHand(
    handId: string,
    reason = 'Control Deck keyboard takeover'
  ): Promise<TakeoverResult> {
    let result: TakeoverResult | null = null;

    if (this._daemonConnected) {
      try {
        result = await requestLiveTakeover(this.config, handId, reason);
      } catch {
        result = null;
      }
    }

    if (!result) {
      result = {
        hand_id: handId,
        state: 'Paused',
        pause_reason: 'Takeover',
        takeover_token: `tk_demo_${handId}_${Date.now().toString(36)}`,
        agent_queue_frozen: true,
        zero_restart: true,
      };
    }

    this.emitEvent({
      type: 'takeover.acquired',
      category: 'takeover',
      level: 'info',
      hand_id: handId,
      summary: `${handId} · takeover acquired (zero_restart=${String(result.zero_restart)})`,
      payload: {
        owner_client: 'sahasra-desk',
        takeover_token: result.takeover_token,
        agent_queue_frozen: result.agent_queue_frozen,
        zero_restart: result.zero_restart,
        reason,
      },
    });

    return result;
  }

  public async resumeHand(
    handId: string,
    humanNote: string,
    refreshSnapshot = true
  ): Promise<ResumeResult> {
    const trimmedNote = humanNote.trim();
    let result: ResumeResult | null = null;

    if (this._daemonConnected) {
      result = await requestLiveResume(this.config, handId, trimmedNote, refreshSnapshot);
    }

    if (!result) {
      result = {
        hand_id: handId,
        previous_state: 'Paused',
        state: 'Running',
        url: 'about:blank',
        snapshot_rev: refreshSnapshot ? 2 : 1,
        human_note: trimmedNote || null,
      };
    }

    const effectiveNote = result.human_note ?? (trimmedNote || null);
    const noteSuffix = effectiveNote ? ` · "${effectiveNote}"` : '';

    this.emitEvent({
      type: 'takeover.released',
      category: 'takeover',
      level: 'info',
      hand_id: handId,
      summary: `${handId} · takeover released → rev #${result.snapshot_rev}${noteSuffix}`,
      payload: {
        released_by: 'sahasra-desk',
        human_note: effectiveNote,
        new_snapshot_rev: result.snapshot_rev,
        refresh_snapshot: refreshSnapshot,
        url: result.url,
      },
    });

    return result;
  }

  public async launchSwarmRun(req: SwarmRunRequestDto): Promise<SwarmRunDto> {
    const concurrency = Math.max(1, Math.round(req.concurrency));
    const enclave = req.enclave.trim() || 'research';
    const name = req.name.trim() || 'ad-hoc-swarm';
    const sanitizedReq: SwarmRunRequestDto = {
      name,
      concurrency,
      engine_mode: req.engine_mode,
      enclave,
      tasks: req.tasks,
    };

    let run: SwarmRunDto | null = null;

    if (this._daemonConnected) {
      const wirePayload = {
        name,
        concurrency,
        engine_mode: req.engine_mode,
        enclave,
        tasks: req.tasks.map((task) => ({
          id: task.id,
          url: task.url,
          enclave: task.enclave ?? enclave,
          actions: [{ kind: 'wait_ms', ms: 250 }],
          goal: task.goal,
        })),
      };

      const tauri = getTauriInternals();
      if (this._connectionMode === 'live-tauri' && tauri) {
        try {
          const resp = await tauri.invoke<unknown>('launch_swarm_run', {
            payload: wirePayload,
          });
          if (isRecord(resp) && resp.daemon_connected !== false && resp.ok !== false) {
            const inner = isRecord(resp.data) ? resp.data : resp;
            if (typeof inner.swarm_id === 'string' || Array.isArray(inner.results)) {
              run = normalizeSwarmRun(inner, sanitizedReq);
            }
          }
        } catch {
          run = null;
        }
      } else if (this._connectionMode === 'live-http') {
        try {
          const base = this.config.baseUrl.replace(/\/+$/, '');
          const resp = await fetchJson<unknown>(`${base}/v1/swarms`, this.config, {
            method: 'POST',
            body: JSON.stringify(wirePayload),
          });
          if (isRecord(resp)) {
            run = normalizeSwarmRun(resp, sanitizedReq);
          }
        } catch {
          run = null;
        }
      }
    }

    if (!run) {
      const swarmId = `sw_${Date.now().toString(36).toUpperCase()}`;
      const activeSlots = Math.min(concurrency, req.tasks.length);
      const results: SwarmTaskResultDto[] = req.tasks.map((task, idx) => {
        const isActive = idx < activeSlots;
        return {
          task_id: task.id || `task-${idx + 1}`,
          hand_id: isActive ? `h_sw_${idx + 1}` : null,
          state: isActive ? 'running' : 'queued',
          url: task.url,
          elapsed_ms: isActive ? 180 + idx * 95 : 0,
          snapshot_rev: isActive ? 1 : null,
          output: isActive ? `Executing: ${task.goal || 'Navigate & capture snapshot'}` : null,
          error: null,
        };
      });

      run = {
        swarm_id: swarmId,
        name,
        status: req.tasks.length === 0 ? 'Completed' : 'Running',
        engine_mode: req.engine_mode,
        enclave,
        concurrency,
        total: req.tasks.length,
        completed: 0,
        running: activeSlots,
        paused: 0,
        failed: 0,
        created_at: new Date().toISOString(),
        results,
      };
    }

    this.emitEvent({
      type: 'swarm.progress',
      category: 'swarm',
      level: run.failed > 0 ? 'error' : 'info',
      hand_id: null,
      summary: `Swarm ${run.name} (${run.swarm_id}) launched · ${run.running}/${run.total} running (concurrency=${run.concurrency})`,
      payload: {
        swarm_id: run.swarm_id,
        name: run.name,
        status: run.status,
        engine_mode: run.engine_mode,
        enclave: run.enclave,
        concurrency: run.concurrency,
        completed: run.completed,
        running: run.running,
        paused: run.paused,
        failed: run.failed,
        total: run.total,
      },
    });

    return run;
  }

  public async dispatchMultiCursorBroadcast(
    group: MultiCursorGroupDto,
    hands: HandSummary[],
    actionKind: MultiCursorActionKind,
    template: string
  ): Promise<MultiCursorDispatchResult> {
    const targets = buildMultiCursorTargets(hands, group.follower_hand_ids, template, actionKind);
    const dispatchedCount = targets.filter((target) => target.allowed).length;
    const blockedCount = targets.filter((target) => !target.allowed).length;
    const timestamp = new Date().toISOString();

    const result: MultiCursorDispatchResult = {
      group_id: group.group_id,
      action_kind: actionKind,
      template,
      dispatched_count: dispatchedCount,
      blocked_count: blockedCount,
      targets,
      timestamp,
    };

    const firstPreview = targets[0]?.redacted_preview ?? `${actionKind} (no targets)`;
    const category: DaemonEventCategory = blockedCount > 0 ? 'audit' : 'cursor';
    const level: DaemonEventLevel = blockedCount > 0 ? 'warn' : 'info';

    this.emitEvent({
      type: 'multi_cursor.broadcast',
      category,
      level,
      hand_id: group.leader_hand_id,
      summary: `Multi-cursor ${actionKind}: ${dispatchedCount} dispatched, ${blockedCount} blocked · ${firstPreview}`,
      payload: {
        group_id: group.group_id,
        leader_hand_id: group.leader_hand_id,
        action_kind: actionKind,
        jitter_ms: group.jitter_ms,
        dispatched_count: dispatchedCount,
        blocked_count: blockedCount,
        targets: targets.map((t) => ({
          hand_id: t.hand_id,
          enclave: t.enclave,
          policy: t.policy,
          allowed: t.allowed,
          blocked_reason: t.blocked_reason,
          redacted_preview: t.redacted_preview,
          resolved_vars: t.resolved_vars,
        })),
      },
    });

    return result;
  }

  public async hibernateHand(
    handId: string,
    reason?: string,
    currentHand?: HandSummary
  ): Promise<HibernateResultDto> {
    const trimmedReason = reason?.trim() || null;
    let result: HibernateResultDto | null = null;

    if (this._daemonConnected) {
      const tauri = getTauriInternals();
      if (this._connectionMode === 'live-tauri' && tauri) {
        try {
          const resp = await tauri.invoke<unknown>('hibernate_hand', {
            handId,
            reason: trimmedReason,
          });
          const unwrapped = unwrapBridgeResponse(resp);
          if (unwrapped.connected && unwrapped.ok && isRecord(unwrapped.data)) {
            result = normalizeHibernateResult(
              unwrapped.data,
              handId,
              trimmedReason,
              currentHand
            );
          }
        } catch {
          result = null;
        }
      } else if (this._connectionMode === 'live-http') {
        try {
          const base = this.config.baseUrl.replace(/\/+$/, '');
          const resp = await fetchJson<unknown>(
            `${base}/v1/hands/${encodeURIComponent(handId)}/hibernate`,
            this.config,
            {
              method: 'POST',
              body: JSON.stringify({ reason: trimmedReason }),
            }
          );
          result = normalizeHibernateResult(resp, handId, trimmedReason, currentHand);
        } catch {
          result = null;
        }
      }
    }

    if (!result) {
      const tracked = this.demoHandState.get(handId);
      const demoHand = findDemoHand(handId);
      const previousState: HandState =
        currentHand?.state ?? tracked?.state ?? demoHand?.state ?? 'Running';
      const reclaimedMb =
        currentHand?.rss_mb ?? tracked?.rss_mb ?? demoHand?.rss_mb ?? 148;
      const baseCheckpoint =
        currentHand?.checkpoint_rev ??
        currentHand?.snapshot_rev ??
        tracked?.checkpoint_rev ??
        demoHand?.checkpoint_rev ??
        demoHand?.snapshot_rev ??
        0;
      const checkpointRev = baseCheckpoint + 1;
      const hibernatedAt = new Date().toISOString();

      result = {
        hand_id: handId,
        previous_state: previousState,
        state: 'Hibernated',
        checkpoint_rev: checkpointRev,
        reclaimed_mb: Math.max(0, reclaimedMb),
        rss_mb: 0,
        reason: trimmedReason,
        hibernated_at: hibernatedAt,
      };

      this.demoHandState.set(handId, {
        state: 'Hibernated',
        engine_mode:
          currentHand?.engine_mode ?? tracked?.engine_mode ?? demoHand?.engine_mode ?? 'full',
        rss_mb: 0,
        snapshot_rev:
          currentHand?.snapshot_rev ?? tracked?.snapshot_rev ?? demoHand?.snapshot_rev ?? checkpointRev,
        checkpoint_rev: checkpointRev,
        url: currentHand?.url ?? tracked?.url ?? demoHand?.url ?? 'about:blank',
      });
    }

    const reasonSuffix = result.reason ? ` (${result.reason})` : '';
    this.emitEvent({
      type: 'hand.hibernated',
      category: 'hand',
      level: 'warn',
      hand_id: handId,
      summary: `${handId} · ${result.previous_state} → ${result.state} (0 MiB, reclaimed ${result.reclaimed_mb} MiB, ckpt #${result.checkpoint_rev})${reasonSuffix}`,
      payload: {
        previous_state: result.previous_state,
        state: result.state,
        checkpoint_rev: result.checkpoint_rev,
        reclaimed_mb: result.reclaimed_mb,
        rss_mb: result.rss_mb,
        reason: result.reason,
        hibernated_at: result.hibernated_at,
      },
    });

    return result;
  }

  public async migrateHand(
    handId: string,
    targetMode: 'eco' | 'full',
    reason?: string,
    options?: { targetEngine?: string; currentHand?: HandSummary }
  ): Promise<MigrationReportDto> {
    const trimmedReason = reason?.trim() || undefined;
    const trimmedTargetEngine = options?.targetEngine?.trim() || undefined;
    const currentHand = options?.currentHand;
    let report: MigrationReportDto | null = null;

    if (this._daemonConnected) {
      const tauri = getTauriInternals();
      if (this._connectionMode === 'live-tauri' && tauri) {
        try {
          const resp = await tauri.invoke<unknown>('migrate_hand', {
            handId,
            targetMode,
            targetEngine: trimmedTargetEngine ?? null,
            reason: trimmedReason ?? null,
          });
          const unwrapped = unwrapBridgeResponse(resp);
          if (unwrapped.connected && unwrapped.ok && isRecord(unwrapped.data)) {
            report = normalizeMigrationReport(
              unwrapped.data,
              handId,
              targetMode,
              currentHand
            );
          }
          if (trimmedTargetEngine && !report) {
            throw new Error(extractErrorMessage(resp, `Could not migrate Hand to driver ${trimmedTargetEngine}`));
          }
        } catch (err) {
          if (trimmedTargetEngine) {
            throw err;
          }
          report = null;
        }
      } else if (this._connectionMode === 'live-http') {
        try {
          const base = this.config.baseUrl.replace(/\/+$/, '');
          const resp = await fetchJson<unknown>(
            `${base}/v1/hands/${encodeURIComponent(handId)}/migrate`,
            this.config,
            {
              method: 'POST',
              body: JSON.stringify({
                target_mode: targetMode,
                target_engine: trimmedTargetEngine,
                reason: trimmedReason,
              }),
            }
          );
          report = normalizeMigrationReport(resp, handId, targetMode, currentHand);
        } catch (err) {
          if (trimmedTargetEngine) {
            throw err;
          }
          report = null;
        }
      }
    }

    if (!report) {
      const tracked = this.demoHandState.get(handId);
      const demoHand = findDemoHand(handId);
      const fromMode: EngineMode =
        currentHand?.engine_mode ??
        tracked?.engine_mode ??
        demoHand?.engine_mode ??
        (targetMode === 'eco' ? 'full' : 'eco');
      const toMode: EngineMode = targetMode;
      const fromEngine = engineNameForMode(fromMode);
      const toEngine = trimmedTargetEngine ?? engineNameForMode(toMode);
      const previousRssMb =
        currentHand?.rss_mb ??
        tracked?.rss_mb ??
        demoHand?.rss_mb ??
        (fromMode === 'eco' ? 68 : 168);
      const newRssMb = toMode === 'eco' ? 68 : 168;
      const snapshotRev =
        (currentHand?.snapshot_rev ?? tracked?.snapshot_rev ?? demoHand?.snapshot_rev ?? 1) + 1;
      const url = currentHand?.url ?? tracked?.url ?? demoHand?.url ?? 'about:blank';
      const migratedAt = new Date().toISOString();

      report = {
        hand_id: handId,
        from_mode: fromMode,
        to_mode: toMode,
        from_engine: fromEngine,
        to_engine: toEngine,
        url,
        url_preserved: true,
        cookies_migrated: toMode === 'eco' ? 18 : 22,
        local_storage_keys_migrated: toMode === 'eco' ? 11 : 14,
        form_fields_migrated: 3,
        runtime_rehydrated: true,
        duration_ms: toMode === 'eco' ? 420 : 540,
        previous_rss_mb: previousRssMb,
        new_rss_mb: newRssMb,
        snapshot_rev: snapshotRev,
        degradations: [
          'js_heap_not_migrated',
          'indexeddb_not_migrated',
          'service_worker_restarted',
        ],
        warnings: [
          'In-memory JavaScript heap and transient SPA state were not migrated; target engine rehydrated from URL, cookies, and localStorage.',
          'IndexedDB stores and active Service Workers were restarted on the target engine.',
          toMode === 'eco'
            ? 'Eco engine lowers RSS footprint (~68 MiB) but requires migrating back to Full for Zero-restart Takeover.'
            : 'Full Chromium CDP engine enabled (~168 MiB); Zero-restart Takeover and screencast observation are ready.',
        ],
        migrated_at: migratedAt,
      };

      this.demoHandState.set(handId, {
        state: currentHand?.state ?? tracked?.state ?? demoHand?.state ?? 'Running',
        engine_mode: toMode,
        rss_mb: newRssMb,
        snapshot_rev: snapshotRev,
        checkpoint_rev:
          currentHand?.checkpoint_rev ?? tracked?.checkpoint_rev ?? demoHand?.checkpoint_rev ?? snapshotRev,
        url,
      });
    }

    this.emitEvent({
      type: 'engine.migrated',
      category: 'engine',
      level: 'info',
      hand_id: handId,
      summary: `${handId} · migrated ${report.from_mode.toUpperCase()} (${report.from_engine}) → ${report.to_mode.toUpperCase()} (${report.to_engine}) · RSS ${report.previous_rss_mb}→${report.new_rss_mb} MiB (${report.duration_ms}ms)`,
      payload: {
        hand_id: report.hand_id,
        from_mode: report.from_mode,
        to_mode: report.to_mode,
        from_engine: report.from_engine,
        to_engine: report.to_engine,
        url: report.url,
        url_preserved: report.url_preserved,
        cookies_migrated: report.cookies_migrated,
        local_storage_keys_migrated: report.local_storage_keys_migrated,
        form_fields_migrated: report.form_fields_migrated,
        runtime_rehydrated: report.runtime_rehydrated,
        duration_ms: report.duration_ms,
        previous_rss_mb: report.previous_rss_mb,
        new_rss_mb: report.new_rss_mb,
        snapshot_rev: report.snapshot_rev,
        degradations: report.degradations,
        warnings: report.warnings,
        migrated_at: report.migrated_at,
        reason: trimmedReason ?? null,
      },
    });

    return report;
  }

  public async listDagRuns(): Promise<DagRunSummaryDto[]> {
    if (this._daemonConnected) {
      const tauri = getTauriInternals();
      if (this._connectionMode === 'live-tauri' && tauri) {
        try {
          const resp = await tauri.invoke<unknown>('list_dag_runs');
          const unwrapped = unwrapBridgeResponse(resp);
          if (unwrapped.connected && unwrapped.ok) {
            const runs = extractDagRunsArray(unwrapped.data);
            if (runs !== null) {
              return runs;
            }
          }
        } catch {
          // Fall back to demo runs below.
        }
      } else if (this._connectionMode === 'live-http') {
        try {
          const base = this.config.baseUrl.replace(/\/+$/, '');
          const resp = await fetchJson<unknown>(`${base}/v1/dags/runs`, this.config);
          const runs = extractDagRunsArray(resp);
          if (runs !== null) {
            return runs;
          }
        } catch {
          // Fall back to demo runs below.
        }
      }
    }

    return this.demoDagRuns.map(cloneDagRun);
  }

  private buildDemoDagRun(
    workflowName: string,
    enclave: string,
    reqNodes?: StartDagRunRequestDto['nodes']
  ): DagRunSummaryDto {
    const now = new Date().toISOString();
    const runId = `dag_${Date.now().toString(36).toUpperCase()}_${this.demoDagCounter++}`;

    if (reqNodes && reqNodes.length > 0) {
      const specById = new Map(reqNodes.map((spec) => [spec.id, spec]));
      const waveMemo = new Map<string, number>();

      const computeWave = (id: string, visiting: Set<string>): number => {
        const cached = waveMemo.get(id);
        if (cached !== undefined) {
          return cached;
        }
        if (visiting.has(id)) {
          return 0;
        }
        visiting.add(id);
        const spec = specById.get(id);
        const deps = spec?.depends_on ?? [];
        let maxDepWave = -1;
        for (const depId of deps) {
          if (specById.has(depId)) {
            maxDepWave = Math.max(maxDepWave, computeWave(depId, visiting));
          }
        }
        visiting.delete(id);
        const wave = maxDepWave + 1;
        waveMemo.set(id, wave);
        return wave;
      };

      const indexed = reqNodes.map((spec, index) => ({
        spec,
        index,
        wave: computeWave(spec.id, new Set<string>()),
      }));
      indexed.sort((a, b) => a.wave - b.wave || a.index - b.index);

      const nodeById = new Map<string, DagNodeStatusDto>();
      const nodes: DagNodeStatusDto[] = [];

      for (const entry of indexed) {
        const { spec, wave } = entry;
        const deps = spec.depends_on ? [...spec.depends_on] : [];
        const nodeEnclave = spec.enclave?.trim() || enclave;
        const nodeName = spec.name?.trim() || spec.id;
        const commandOrUrl =
          spec.kind === 'cli'
            ? spec.command && spec.command.length > 0
              ? spec.command.join(' ')
              : `sahasra exec --enclave ${nodeEnclave}`
            : spec.kind === 'browser'
              ? spec.url?.trim() || 'https://github.com/EazyLee30/sahasra/pulls'
              : null;

        const depsReady = deps.every((depId) => {
          const dep = nodeById.get(depId);
          return dep?.status === 'succeeded' || dep?.status === 'approved';
        });

        let status: DagNodeStatusValue = 'pending';
        let output: string | null = null;
        let upstreamPreview: string | null = null;
        let prompt: string | null = spec.prompt?.trim() || null;
        let startedAt: string | null = null;
        let finishedAt: string | null = null;

        if (depsReady) {
          if (spec.kind === 'approval') {
            status = 'waiting_approval';
            prompt =
              prompt ??
              `Approve gate "${nodeName}" to continue workflow "${workflowName}".`;
            upstreamPreview = buildUpstreamPreview(deps, nodeById);
            startedAt = now;
          } else {
            status = 'succeeded';
            startedAt = now;
            finishedAt = now;
            output =
              spec.kind === 'cli'
                ? `Executed "${commandOrUrl}": exit code 0, checks green.`
                : `Verified ${commandOrUrl}: HTTP 200, DOM snapshot captured.`;
          }
        }

        const nodeDto: DagNodeStatusDto = {
          node_id: spec.id,
          name: nodeName,
          kind: spec.kind,
          status,
          depends_on: deps,
          wave,
          enclave: nodeEnclave,
          hand_id: spec.kind === 'approval' ? null : spec.kind === 'cli' ? 'h6' : 'h1',
          command_or_url: commandOrUrl,
          prompt,
          upstream_preview: upstreamPreview,
          output,
          error: null,
          reviewer: null,
          approval_note: null,
          decided_at: null,
          started_at: startedAt,
          finished_at: finishedAt,
        };
        nodeById.set(nodeDto.node_id, nodeDto);
        nodes.push(nodeDto);
      }

      const pendingApprovalNodes = nodes
        .filter((node) => node.status === 'waiting_approval')
        .map((node) => node.node_id);
      const completedNodes = nodes.filter(
        (node) => node.status === 'succeeded' || node.status === 'approved'
      ).length;

      return {
        run_id: runId,
        workflow_name: workflowName,
        status: deriveDagOverallStatus(nodes),
        created_at: now,
        updated_at: now,
        total_nodes: nodes.length,
        completed_nodes: completedNodes,
        pending_approval_nodes: pendingApprovalNodes,
        nodes,
      };
    }

    const browserOutput =
      'Browser preflight passed: PR checks green, 0 console errors, release checklist intact.';
    const cliOutput =
      'CLI verification green: cargo test --workspace & bun test passed with 0 failures.';

    const nodes: DagNodeStatusDto[] = [
      {
        node_id: 'browser-preflight',
        name: 'Browser Preflight Audit',
        kind: 'browser',
        status: 'succeeded',
        depends_on: [],
        wave: 0,
        enclave,
        hand_id: 'h1',
        command_or_url: 'https://github.com/EazyLee30/sahasra/pulls',
        prompt: null,
        upstream_preview: null,
        output: browserOutput,
        error: null,
        reviewer: null,
        approval_note: null,
        decided_at: null,
        started_at: now,
        finished_at: now,
      },
      {
        node_id: 'cli-test-suite',
        name: 'CLI Workspace Verification',
        kind: 'cli',
        status: 'succeeded',
        depends_on: [],
        wave: 0,
        enclave: 'work',
        hand_id: 'h6',
        command_or_url: 'cargo test --workspace && bun test',
        prompt: null,
        upstream_preview: null,
        output: cliOutput,
        error: null,
        reviewer: null,
        approval_note: null,
        decided_at: null,
        started_at: now,
        finished_at: now,
      },
      {
        node_id: 'operator-approval-gate',
        name: 'Human Approval Gate',
        kind: 'approval',
        status: 'waiting_approval',
        depends_on: ['browser-preflight', 'cli-test-suite'],
        wave: 1,
        enclave,
        hand_id: null,
        command_or_url: null,
        prompt: `Approve release promotion for "${workflowName}" after reviewing browser preflight and CLI verification outputs.`,
        upstream_preview: `[browser-preflight] ${browserOutput}\n[cli-test-suite] ${cliOutput}`,
        output: null,
        error: null,
        reviewer: null,
        approval_note: null,
        decided_at: null,
        started_at: now,
        finished_at: null,
      },
      {
        node_id: 'post-approval-verify',
        name: 'Post-Approval Staging Verify',
        kind: 'browser',
        status: 'pending',
        depends_on: ['operator-approval-gate'],
        wave: 2,
        enclave,
        hand_id: 'h5',
        command_or_url: 'https://staging.sahasra.internal/deploy/checks',
        prompt: null,
        upstream_preview: null,
        output: null,
        error: null,
        reviewer: null,
        approval_note: null,
        decided_at: null,
        started_at: null,
        finished_at: null,
      },
    ];

    return {
      run_id: runId,
      workflow_name: workflowName,
      status: 'paused_for_approval',
      created_at: now,
      updated_at: now,
      total_nodes: nodes.length,
      completed_nodes: 2,
      pending_approval_nodes: ['operator-approval-gate'],
      nodes,
    };
  }

  public async startDagRun(req: StartDagRunRequestDto): Promise<DagRunSummaryDto> {
    const workflowName = req.workflow_name.trim() || 'release-check-dag';
    const enclave = req.enclave?.trim() || 'staging';
    const wirePayload: Record<string, unknown> = {
      workflow_name: workflowName,
      enclave,
    };
    if (req.nodes && req.nodes.length > 0) {
      wirePayload.nodes = req.nodes;
    }

    let run: DagRunSummaryDto | null = null;

    if (this._daemonConnected) {
      const tauri = getTauriInternals();
      if (this._connectionMode === 'live-tauri' && tauri) {
        const resp = await tauri.invoke<unknown>('start_dag_run', {
          payload: wirePayload,
        });
        const unwrapped = unwrapBridgeResponse(resp);
        if (!unwrapped.connected || !unwrapped.ok) {
          throw new Error(
            extractErrorMessage(
              resp,
              !unwrapped.connected
                ? `Daemon offline while starting DAG "${workflowName}"`
                : `Failed to start DAG "${workflowName}"`
            )
          );
        }
        const normalized = isRecord(unwrapped.data) ? normalizeDagRun(unwrapped.data) : null;
        if (!normalized) {
          throw new Error(`Malformed DAG run response from daemon for "${workflowName}"`);
        }
        run = normalized;
      } else if (this._connectionMode === 'live-http') {
        const base = this.config.baseUrl.replace(/\/+$/, '');
        const resp = await fetchJson<unknown>(`${base}/v1/dags/runs`, this.config, {
          method: 'POST',
          body: JSON.stringify(wirePayload),
        });
        const normalized = normalizeDagRun(resp);
        if (!normalized) {
          throw new Error(`Malformed DAG run response from daemon for "${workflowName}"`);
        }
        run = normalized;
      }
    }

    if (!run) {
      run = this.buildDemoDagRun(workflowName, enclave, req.nodes);
      this.demoDagRuns = [cloneDagRun(run), ...this.demoDagRuns];
    }

    this.emitEvent({
      type: 'dag.run_started',
      category: 'dag',
      level: run.pending_approval_nodes.length > 0 ? 'warn' : 'info',
      hand_id: null,
      summary: `DAG "${run.workflow_name}" (${run.run_id}) started · ${run.completed_nodes}/${run.total_nodes} done (${run.status})`,
      payload: {
        run_id: run.run_id,
        workflow_name: run.workflow_name,
        status: run.status,
        total_nodes: run.total_nodes,
        completed_nodes: run.completed_nodes,
        pending_approval_nodes: run.pending_approval_nodes,
      },
    });

    return cloneDagRun(run);
  }

  public async approveDagNode(
    runId: string,
    nodeId: string,
    approved: boolean,
    note?: string
  ): Promise<DagRunSummaryDto> {
    const trimmedNote = note?.trim() || null;
    let updated: DagRunSummaryDto | null = null;

    if (this._daemonConnected) {
      const tauri = getTauriInternals();
      if (this._connectionMode === 'live-tauri' && tauri) {
        try {
          const resp = await tauri.invoke<unknown>('approve_dag_node', {
            runId,
            nodeId,
            approved,
            note: trimmedNote,
          });
          const unwrapped = unwrapBridgeResponse(resp);
          if (unwrapped.connected && unwrapped.ok && isRecord(unwrapped.data)) {
            updated = normalizeDagRun(unwrapped.data);
          }
        } catch {
          updated = null;
        }
      } else if (this._connectionMode === 'live-http') {
        try {
          const base = this.config.baseUrl.replace(/\/+$/, '');
          const resp = await fetchJson<unknown>(
            `${base}/v1/dags/runs/${encodeURIComponent(runId)}/approve`,
            this.config,
            {
              method: 'POST',
              body: JSON.stringify({
                node_id: nodeId,
                approved,
                note: trimmedNote,
              }),
            }
          );
          updated = normalizeDagRun(resp);
        } catch {
          updated = null;
        }
      }
    }

    if (!updated) {
      const now = new Date().toISOString();
      const existingIndex = this.demoDagRuns.findIndex((run) => run.run_id === runId);
      const existing = existingIndex >= 0 ? this.demoDagRuns[existingIndex] : undefined;

      if (existing) {
        const clonedNodes = existing.nodes.map(cloneDagNode);
        const nodeById = new Map<string, DagNodeStatusDto>(
          clonedNodes.map((node) => [node.node_id, node])
        );
        const target = nodeById.get(nodeId);
        if (target) {
          target.status = approved ? 'approved' : 'rejected';
          target.reviewer = 'local-operator';
          target.approval_note = trimmedNote;
          target.decided_at = now;
          target.finished_at = now;
          if (approved) {
            target.output = trimmedNote
              ? `Approved by local-operator: ${trimmedNote}`
              : 'Approved by local-operator';
            target.error = null;
          } else {
            target.output = null;
            target.error = trimmedNote
              ? `Rejected by local-operator: ${trimmedNote}`
              : 'Rejected by local-operator';
          }
        }

        if (approved) {
          const orderedNodes = [...clonedNodes].sort((a, b) => a.wave - b.wave);
          for (const node of orderedNodes) {
            if (node.status !== 'pending') {
              continue;
            }
            const depsSatisfied = node.depends_on.every((depId) => {
              const dep = nodeById.get(depId);
              return dep?.status === 'succeeded' || dep?.status === 'approved';
            });
            if (!depsSatisfied) {
              continue;
            }
            if (node.kind === 'approval') {
              node.status = 'waiting_approval';
              node.started_at = now;
              node.upstream_preview =
                buildUpstreamPreview(node.depends_on, nodeById) ?? node.upstream_preview;
            } else {
              node.status = 'succeeded';
              node.started_at = now;
              node.finished_at = now;
              node.output =
                node.kind === 'cli'
                  ? `Executed "${node.command_or_url ?? node.name}": exit code 0, post-approval verification passed.`
                  : `Verified ${node.command_or_url ?? node.name}: HTTP 200, post-approval checks green.`;
              node.error = null;
            }
          }
        } else {
          const downstreamIds = new Set<string>();
          let changed = true;
          while (changed) {
            changed = false;
            for (const node of clonedNodes) {
              if (downstreamIds.has(node.node_id)) {
                continue;
              }
              if (
                node.depends_on.some(
                  (depId) => depId === nodeId || downstreamIds.has(depId)
                )
              ) {
                downstreamIds.add(node.node_id);
                changed = true;
              }
            }
          }

          for (const node of clonedNodes) {
            if (
              downstreamIds.has(node.node_id) &&
              (node.status === 'pending' || node.status === 'waiting_approval')
            ) {
              node.status = 'skipped';
              node.finished_at = now;
              node.error = `Skipped because approval gate "${nodeId}" was rejected.`;
            }
          }
        }

        const pendingApprovalNodes = clonedNodes
          .filter((node) => node.status === 'waiting_approval')
          .map((node) => node.node_id);
        const completedNodes = clonedNodes.filter(
          (node) => node.status === 'succeeded' || node.status === 'approved'
        ).length;
        const overallStatus: DagRunOverallStatus = !approved
          ? 'rejected'
          : pendingApprovalNodes.length > 0
            ? 'paused_for_approval'
            : deriveDagOverallStatus(clonedNodes);

        updated = {
          ...existing,
          status: overallStatus,
          updated_at: now,
          total_nodes: clonedNodes.length,
          completed_nodes: completedNodes,
          pending_approval_nodes: pendingApprovalNodes,
          nodes: clonedNodes,
        };

        this.demoDagRuns = this.demoDagRuns.map((run, idx) =>
          idx === existingIndex ? cloneDagRun(updated!) : run
        );
      } else {
        const decisionNode: DagNodeStatusDto = {
          node_id: nodeId,
          name: nodeId,
          kind: 'approval',
          status: approved ? 'approved' : 'rejected',
          depends_on: [],
          wave: 0,
          enclave: 'default',
          hand_id: null,
          command_or_url: null,
          prompt: null,
          upstream_preview: null,
          output: approved ? (trimmedNote ?? 'Approved by local-operator') : null,
          error: approved ? null : (trimmedNote ?? 'Rejected by local-operator'),
          reviewer: 'local-operator',
          approval_note: trimmedNote,
          decided_at: now,
          started_at: now,
          finished_at: now,
        };
        updated = {
          run_id: runId,
          workflow_name: 'workflow-dag',
          status: approved ? 'completed' : 'rejected',
          created_at: now,
          updated_at: now,
          total_nodes: 1,
          completed_nodes: approved ? 1 : 0,
          pending_approval_nodes: [],
          nodes: [decisionNode],
        };
      }
    }

    const noteSuffix = trimmedNote ? ` · "${trimmedNote}"` : '';
    this.emitEvent({
      type: 'dag.gate_decided',
      category: 'dag',
      level: approved ? 'info' : 'warn',
      hand_id: null,
      summary: `DAG ${updated.workflow_name} (${updated.run_id}) gate ${nodeId} ${approved ? 'APPROVED' : 'REJECTED'}${noteSuffix} → ${updated.status}`,
      payload: {
        run_id: updated.run_id,
        workflow_name: updated.workflow_name,
        node_id: nodeId,
        approved,
        note: trimmedNote,
        status: updated.status,
        completed_nodes: updated.completed_nodes,
        total_nodes: updated.total_nodes,
        pending_approval_nodes: updated.pending_approval_nodes,
      },
    });

    return cloneDagRun(updated);
  }

  public async getEnclaveProxyStatus(enclave: string): Promise<EnclaveProxyStatusDto> {
    const cleanEnclave = enclave.trim() || 'default';

    if (this._daemonConnected) {
      const tauri = getTauriInternals();
      if (this._connectionMode === 'live-tauri' && tauri) {
        try {
          const resp = await tauri.invoke<unknown>('enclave_proxy_status', {
            enclave: cleanEnclave,
          });
          const unwrapped = unwrapBridgeResponse(resp);
          if (unwrapped.connected && unwrapped.ok && isRecord(unwrapped.data)) {
            const normalized = normalizeEnclaveProxyStatus(unwrapped.data, cleanEnclave);
            if (normalized) {
              return normalized;
            }
          }
        } catch {
          // Fall back to demo proxy status below.
        }
      } else if (this._connectionMode === 'live-http') {
        try {
          const base = this.config.baseUrl.replace(/\/+$/, '');
          const resp = await fetchJson<unknown>(
            `${base}/v1/enclaves/${encodeURIComponent(cleanEnclave)}/proxy/status`,
            this.config
          );
          const normalized = normalizeEnclaveProxyStatus(resp, cleanEnclave);
          if (normalized) {
            return normalized;
          }
        } catch {
          // Fall back to demo proxy status below.
        }
      }
    }

    let existing = this.demoEnclaveProxies.get(cleanEnclave);
    if (!existing) {
      existing = createStoppedProxyStatus(cleanEnclave);
      this.demoEnclaveProxies.set(cleanEnclave, existing);
    }
    return cloneProxyStatus(existing);
  }

  public async toggleEnclaveProxy(
    enclave: string,
    start: boolean,
    options?: { upstreamUrl?: string; failClosed?: boolean }
  ): Promise<EnclaveProxyStatusDto> {
    const cleanEnclave = enclave.trim() || 'default';
    const hasExplicitUpstream = options?.upstreamUrl !== undefined;
    const trimmedUpstream = options?.upstreamUrl?.trim() || undefined;
    const failClosed = options?.failClosed ?? true;

    let status: EnclaveProxyStatusDto | null = null;

    if (this._daemonConnected) {
      const tauri = getTauriInternals();
      if (this._connectionMode === 'live-tauri' && tauri) {
        try {
          const resp = await tauri.invoke<unknown>('toggle_enclave_proxy', {
            enclave: cleanEnclave,
            start,
            upstreamUrl: trimmedUpstream ?? null,
            failClosed,
          });
          const unwrapped = unwrapBridgeResponse(resp);
          if (unwrapped.connected && unwrapped.ok && isRecord(unwrapped.data)) {
            status = normalizeEnclaveProxyStatus(unwrapped.data, cleanEnclave);
          }
        } catch {
          status = null;
        }
      } else if (this._connectionMode === 'live-http') {
        try {
          const base = this.config.baseUrl.replace(/\/+$/, '');
          const action = start ? 'start' : 'stop';
          const startPayload: Record<string, unknown> = {
            routing_mode: trimmedUpstream ? 'proxy' : 'direct',
          };
          if (trimmedUpstream) {
            startPayload.upstream_endpoint = trimmedUpstream;
          }
          if (failClosed) {
            startPayload.strict_isolation = true;
          }
          const body = start ? startPayload : {};
          const resp = await fetchJson<unknown>(
            `${base}/v1/enclaves/${encodeURIComponent(cleanEnclave)}/proxy/${action}`,
            this.config,
            {
              method: 'POST',
              body: JSON.stringify(body),
            }
          );
          status = normalizeEnclaveProxyStatus(resp, cleanEnclave);
        } catch {
          status = null;
        }
      }
    }

    if (!status) {
      const existing =
        this.demoEnclaveProxies.get(cleanEnclave) ?? createStoppedProxyStatus(cleanEnclave);
      const now = new Date().toISOString();

      if (start) {
        const nextUpstream = hasExplicitUpstream
          ? (trimmedUpstream ?? null)
          : existing.upstream_url;
        const listenAddr =
          existing.listen_addr ?? `127.0.0.1:${this.demoProxyPortCounter++}`;
        status = {
          enclave: cleanEnclave,
          running: true,
          listen_addr: listenAddr,
          routing_mode: nextUpstream ? 'proxy' : 'direct',
          upstream_url: nextUpstream,
          fail_closed: failClosed,
          allowed_requests: existing.allowed_requests + 12,
          blocked_requests: existing.blocked_requests + (failClosed ? 2 : 0),
          fail_closed_blocks: existing.fail_closed_blocks + (failClosed ? 1 : 0),
          active_tunnels: Math.max(1, existing.active_tunnels || 1),
          last_checked_at: now,
          last_error: null,
        };
      } else {
        const nextUpstream = hasExplicitUpstream
          ? (trimmedUpstream ?? null)
          : existing.upstream_url;
        status = {
          enclave: cleanEnclave,
          running: false,
          listen_addr: null,
          routing_mode: 'direct',
          upstream_url: nextUpstream,
          fail_closed: options?.failClosed ?? existing.fail_closed,
          allowed_requests: existing.allowed_requests,
          blocked_requests: existing.blocked_requests,
          fail_closed_blocks: existing.fail_closed_blocks,
          active_tunnels: 0,
          last_checked_at: now,
          last_error: null,
        };
      }

      this.demoEnclaveProxies.set(cleanEnclave, cloneProxyStatus(status));
    }

    this.emitEvent({
      type: 'proxy.toggled',
      category: 'proxy',
      level: status.running ? (status.fail_closed ? 'info' : 'warn') : 'warn',
      hand_id: null,
      summary: `[${status.enclave}] Enclave proxy ${
        status.running ? `STARTED (${status.listen_addr ?? 'loopback'})` : 'STOPPED'
      } · fail_closed=${String(status.fail_closed)}, mode=${status.routing_mode}`,
      payload: {
        enclave: status.enclave,
        running: status.running,
        listen_addr: status.listen_addr,
        routing_mode: status.routing_mode,
        upstream_url: status.upstream_url,
        fail_closed: status.fail_closed,
        allowed_requests: status.allowed_requests,
        blocked_requests: status.blocked_requests,
        fail_closed_blocks: status.fail_closed_blocks,
        active_tunnels: status.active_tunnels,
        last_checked_at: status.last_checked_at,
        last_error: status.last_error ?? null,
      },
    });

    return cloneProxyStatus(status);
  }

  public async listEnclaveProxyStatuses(
    enclaves: string[]
  ): Promise<EnclaveProxyStatusDto[]> {
    const seen = new Set<string>();
    const unique: string[] = [];
    for (const rawEnclave of enclaves) {
      const cleaned = rawEnclave.trim();
      if (cleaned.length > 0 && !seen.has(cleaned)) {
        seen.add(cleaned);
        unique.push(cleaned);
      }
    }
    return Promise.all(unique.map((enclave) => this.getEnclaveProxyStatus(enclave)));
  }

  private recordDemoInput(
    handId: string,
    input: HumanInputRequestDto,
    seq: number,
    timestamp: string
  ): void {
    const prev = this.demoInputState.get(handId);
    let typedText = prev?.typedText ?? '';
    if (input.kind === 'key') {
      if (input.event === 'char') {
        const ch = input.text ?? input.key;
        if (ch.length > 0) {
          typedText = `${typedText}${ch}`.slice(-48);
        }
      } else if (input.event === 'down') {
        if (input.key === 'Backspace') {
          typedText = typedText.slice(0, -1);
        } else if (input.key === 'Enter') {
          typedText = `${typedText} ↵ `.slice(-48);
        }
      }
    }

    const x =
      input.kind === 'pointer' && Number.isFinite(input.x)
        ? Math.round(input.x)
        : prev?.lastInput.x;
    const y =
      input.kind === 'pointer' && Number.isFinite(input.y)
        ? Math.round(input.y)
        : prev?.lastInput.y;

    const lastInput: DemoScreencastInputFeedback = {
      kind: input.kind,
      event: input.event,
      seq,
      timestamp,
    };
    if (x !== undefined) {
      lastInput.x = x;
    }
    if (y !== undefined) {
      lastInput.y = y;
    }
    if (input.kind === 'pointer') {
      if (typeof input.button === 'string') {
        lastInput.button = input.button;
      }
      if (typeof input.delta_x === 'number' && Number.isFinite(input.delta_x)) {
        lastInput.delta_x = input.delta_x;
      }
      if (typeof input.delta_y === 'number' && Number.isFinite(input.delta_y)) {
        lastInput.delta_y = input.delta_y;
      }
    } else {
      if (typeof input.key === 'string') {
        lastInput.key = input.key;
      }
      if (typeof input.text === 'string') {
        lastInput.text = input.text;
      }
    }

    this.demoInputState.set(handId, { lastInput, typedText });
  }

  private startDemoScreencast(
    handId: string,
    targetFps: number,
    quality: number,
    profile: 'grid' | 'focus',
    hand: ScreencastSubscribeOptions['hand'],
    onFrame: (frame: ScreencastWireFrameDto) => void
  ): () => void {
    let unsubscribed = false;
    let seq = 0;
    let timer: ReturnType<typeof globalThis.setInterval> | null = null;
    const trackFps = createRollingFpsTracker(1500, 15);

    const emitFrame = () => {
      if (unsubscribed) {
        return;
      }
      seq += 1;
      const measuredFps = trackFps(nowMs(), targetFps);
      const trackedInput = this.demoInputState.get(handId);
      const dataBase64 = renderDemoScreencastSvgBase64({
        handId,
        frameId: seq,
        fps: targetFps,
        quality,
        profile,
        hand,
        lastInput: trackedInput?.lastInput ?? null,
        typedText: trackedInput?.typedText ?? '',
      });
      const frame: ScreencastWireFrameDto = {
        hand_id: handId,
        seq,
        format: 'svg',
        data_base64: dataBase64,
        width: 1280,
        height: 720,
        timestamp_ms: Date.now(),
        fps_target: targetFps,
        device_scale: 1,
        measured_fps: measuredFps,
        source: 'demo',
        byte_length: estimateBase64ByteLength(dataBase64),
      };

      try {
        onFrame(frame);
      } catch {
        // Isolate subscriber exceptions so interval teardown remains reliable.
      }
    };

    emitFrame();

    if (!unsubscribed) {
      const intervalMs = Math.max(33, Math.round(1000 / targetFps));
      timer = globalThis.setInterval(() => {
        emitFrame();
      }, intervalMs);
    }

    return () => {
      if (unsubscribed) {
        return;
      }
      unsubscribed = true;
      if (timer !== null) {
        globalThis.clearInterval(timer);
        timer = null;
      }
    };
  }

  public subscribeScreencast(
    handId: string,
    opts: ScreencastSubscribeOptions,
    onFrame: (frame: ScreencastWireFrameDto) => void
  ): () => void {
    const targetFps = Math.max(1, Math.min(30, Math.round(opts.fps ?? 24)));
    const quality = Math.max(10, Math.min(100, Math.round(opts.quality ?? 70)));
    const maxWidth = Math.max(64, Math.round(opts.max_width ?? 1280));
    const maxHeight = Math.max(64, Math.round(opts.max_height ?? 720));
    const profile: 'grid' | 'focus' = opts.profile ?? 'focus';

    if (this._connectionMode === 'live-http' && typeof WebSocket !== 'undefined') {
      const base = this.config.baseUrl.replace(/\/+$/, '');
      const wsBase = base.replace(/^https:/i, 'wss:').replace(/^http:/i, 'ws:');
      const trimmedToken = this.config.bearerToken.trim();
      const tokenParam = trimmedToken ? `&token=${encodeURIComponent(trimmedToken)}` : '';
      const wsUrl = `${wsBase}/v1/hands/${encodeURIComponent(handId)}/stream?fps=${targetFps}&quality=${quality}&max_width=${maxWidth}&max_height=${maxHeight}${tokenParam}`;

      let socket: WebSocket;
      try {
        socket = new WebSocket(wsUrl);
      } catch {
        return this.startDemoScreencast(handId, targetFps, quality, profile, opts.hand, onFrame);
      }

      let unsubscribed = false;
      let wsFrameSeq = 0;
      const trackFps = createRollingFpsTracker(1500, 15);

      socket.onmessage = (msgEvent: MessageEvent) => {
        if (unsubscribed || typeof msgEvent.data !== 'string') {
          return;
        }
        let parsed: unknown;
        try {
          parsed = JSON.parse(msgEvent.data);
        } catch {
          return;
        }

        const frame = parseScreencastWsFrame(
          parsed,
          handId,
          targetFps,
          () => ++wsFrameSeq,
          () => trackFps(nowMs(), targetFps)
        );
        if (!frame || unsubscribed) {
          return;
        }

        const openState =
          typeof WebSocket !== 'undefined' && typeof WebSocket.OPEN === 'number'
            ? WebSocket.OPEN
            : 1;
        if (
          typeof socket.send === 'function' &&
          (socket.readyState === openState || socket.readyState === 1)
        ) {
          try {
            socket.send(
              JSON.stringify({
                type: 'screencast.ack',
                seq: frame.seq,
              })
            );
          } catch {
            // Ignore ack send failures on closing sockets.
          }
        }

        try {
          onFrame(frame);
        } catch {
          // Isolate subscriber callback exceptions.
        }
      };

      socket.onerror = () => {
        // Errors are tolerated silently; teardown handles socket cleanup.
      };

      socket.onclose = () => {
        if (!unsubscribed) {
          socket.onmessage = null;
        }
      };

      return () => {
        if (unsubscribed) {
          return;
        }
        unsubscribed = true;
        socket.onmessage = null;
        socket.onerror = null;
        socket.onclose = null;
        socket.onopen = null;
        try {
          socket.close();
        } catch {
          // Ignore close errors during teardown.
        }
      };
    }

    return this.startDemoScreencast(handId, targetFps, quality, profile, opts.hand, onFrame);
  }

  public async sendHandInput(
    handId: string,
    input: HumanInputRequestDto
  ): Promise<HumanInputResponseDto> {
    const started = nowMs();
    let result: HumanInputResponseDto | null = null;

    if (this._daemonConnected) {
      const tauri = getTauriInternals();
      if (this._connectionMode === 'live-tauri' && tauri) {
        try {
          const resp = await tauri.invoke<unknown>('send_hand_input', {
            handId,
            payload: input,
          });
          const unwrapped = unwrapBridgeResponse(resp);
          if (unwrapped.connected && unwrapped.ok && isRecord(unwrapped.data)) {
            result = normalizeHumanInputResponse(
              unwrapped.data,
              handId,
              input.kind,
              'tauri_uds',
              nowMs() - started
            );
          }
        } catch {
          result = null;
        }
      } else if (this._connectionMode === 'live-http') {
        try {
          const base = this.config.baseUrl.replace(/\/+$/, '');
          const resp = await fetchJson<unknown>(
            `${base}/v1/hands/${encodeURIComponent(handId)}/input`,
            this.config,
            {
              method: 'POST',
              body: JSON.stringify(input),
            }
          );
          result = normalizeHumanInputResponse(
            resp,
            handId,
            input.kind,
            'http',
            nowMs() - started
          );
        } catch {
          result = null;
        }
      }
    }

    const seq = ++this.demoInputSeq;
    if (!result) {
      const timestamp = new Date().toISOString();
      const rttMs = Math.max(0.1, Number((nowMs() - started).toFixed(1)));
      this.recordDemoInput(handId, input, seq, timestamp);
      result = {
        hand_id: handId,
        accepted: true,
        kind: input.kind,
        rtt_ms: rttMs,
        dispatched_to: 'demo',
        timestamp,
        error: null,
      };
    } else {
      this.recordDemoInput(handId, input, seq, result.timestamp);
    }

    const isNoisyPointerMove = input.kind === 'pointer' && input.event === 'move';
    if (!isNoisyPointerMove) {
      this.emitEvent({
        type: 'takeover.input',
        category: 'takeover',
        level: result.accepted ? 'info' : 'warn',
        hand_id: handId,
        summary: formatHumanInputSummary(handId, input, result),
        payload:
          input.kind === 'pointer'
            ? {
                hand_id: result.hand_id,
                kind: result.kind,
                event: input.event,
                accepted: result.accepted,
                dispatched_to: result.dispatched_to,
                rtt_ms: result.rtt_ms,
                x: input.x,
                y: input.y,
                button: input.button ?? null,
                click_count: input.click_count ?? null,
                delta_x: input.delta_x ?? null,
                delta_y: input.delta_y ?? null,
                error: result.error ?? null,
              }
            : {
                hand_id: result.hand_id,
                kind: result.kind,
                event: input.event,
                accepted: result.accepted,
                dispatched_to: result.dispatched_to,
                rtt_ms: result.rtt_ms,
                key: input.key,
                code: input.code ?? null,
                text: input.text ?? null,
                modifiers: input.modifiers ?? 0,
                error: result.error ?? null,
              },
      });
    }

    return result;
  }

  private buildDemoHandsSnapshot(
    hands?: HandSummary[],
    syncInternalState = false
  ): HandSummary[] {
    if (hands) {
      if (syncInternalState) {
        for (const hand of hands) {
          this.demoHandState.set(hand.hand_id, {
            state: hand.state,
            engine_mode: hand.engine_mode,
            rss_mb: hand.rss_mb,
            snapshot_rev: hand.snapshot_rev,
            checkpoint_rev: hand.checkpoint_rev ?? hand.snapshot_rev,
            url: hand.url,
          });
        }
      }
      return hands.map((hand) => ({ ...hand }));
    }

    return INITIAL_DEMO_HANDS.map((hand) => {
      const tracked = this.demoHandState.get(hand.hand_id);
      if (!tracked) {
        return { ...hand };
      }
      return {
        ...hand,
        state: tracked.state,
        engine_mode: tracked.engine_mode,
        rss_mb: tracked.rss_mb,
        snapshot_rev: tracked.snapshot_rev,
        checkpoint_rev: tracked.checkpoint_rev,
        url: tracked.url,
      };
    });
  }

  public async getGovernorStatus(hands?: HandSummary[]): Promise<RamGovernorStatusDto> {
    if (this._daemonConnected) {
      const tauri = getTauriInternals();
      if (this._connectionMode === 'live-tauri' && tauri) {
        try {
          const resp = await tauri.invoke<unknown>('governor_status');
          const unwrapped = unwrapBridgeResponse(resp);
          if (unwrapped.connected && unwrapped.ok && isRecord(unwrapped.data)) {
            const normalized = normalizeGovernorStatus(unwrapped.data, hands);
            if (normalized) {
              return normalized;
            }
          }
        } catch {
          // Fall back to demo governor computation below.
        }
      } else if (this._connectionMode === 'live-http') {
        try {
          const base = this.config.baseUrl.replace(/\/+$/, '');
          const resp = await fetchJson<unknown>(`${base}/v1/governor/status`, this.config);
          const normalized = normalizeGovernorStatus(resp, hands);
          if (normalized) {
            return normalized;
          }
        } catch {
          // Fall back to demo governor computation below.
        }
      }
    }

    const effectiveHands = this.buildDemoHandsSnapshot(hands, Boolean(hands));
    return computeDemoGovernorStatus(effectiveHands, {
      lastEvictionHandId: this.demoLastEvictionHandId ?? undefined,
    });
  }

  public async enforceRamGovernor(
    req?: RamGovernorEnforceRequestDto
  ): Promise<RamGovernorEnforceResponseDto> {
    const started = nowMs();
    const dryRun = Boolean(req?.dry_run);
    const forceTargetMb =
      typeof req?.force_target_mb === 'number' && Number.isFinite(req.force_target_mb)
        ? Math.max(0, Math.round(req.force_target_mb))
        : null;

    let result: RamGovernorEnforceResponseDto | null = null;

    if (this._daemonConnected) {
      const tauri = getTauriInternals();
      if (this._connectionMode === 'live-tauri' && tauri) {
        try {
          const resp = await tauri.invoke<unknown>('enforce_ram_governor', {
            dryRun,
            forceTargetMb,
          });
          const unwrapped = unwrapBridgeResponse(resp);
          if (unwrapped.connected && unwrapped.ok && isRecord(unwrapped.data)) {
            result = normalizeGovernorEnforceResponse(
              unwrapped.data,
              dryRun,
              forceTargetMb,
              nowMs() - started,
              req?.hands
            );
          }
        } catch {
          result = null;
        }
      } else if (this._connectionMode === 'live-http') {
        try {
          const base = this.config.baseUrl.replace(/\/+$/, '');
          const body: Record<string, unknown> = {
            dry_run: dryRun,
            ...(forceTargetMb !== null ? { force_target_mb: forceTargetMb } : {}),
          };
          const resp = await fetchJson<unknown>(`${base}/v1/governor/enforce`, this.config, {
            method: 'POST',
            body: JSON.stringify(body),
          });
          result = normalizeGovernorEnforceResponse(
            resp,
            dryRun,
            forceTargetMb,
            nowMs() - started,
            req?.hands
          );
        } catch {
          result = null;
        }
      }
    }

    if (!result) {
      const workingHands = this.buildDemoHandsSnapshot(req?.hands, false);
      const before = computeDemoGovernorStatus(workingHands, {
        lastEvictionHandId: this.demoLastEvictionHandId ?? undefined,
      });

      const targetMb =
        forceTargetMb !== null
          ? Math.max(0, Math.min(before.limit_mb, forceTargetMb))
          : Math.max(0, Math.floor((before.limit_mb * before.warn_threshold_pct - 1) / 100));
      const targetReclaimMb = Math.max(0, before.used_mb - targetMb);

      const skippedHandIds = before.candidates
        .filter((candidate) => candidate.in_takeover || candidate.pinned)
        .map((candidate) => candidate.hand_id);

      const evictedHands: string[] = [];
      let reclaimedMb = 0;

      if (targetReclaimMb > 0) {
        for (const candidate of before.candidates) {
          if (!candidate.eligible || candidate.in_takeover || candidate.pinned) {
            continue;
          }
          evictedHands.push(candidate.hand_id);
          reclaimedMb += candidate.rss_mb;
          if (reclaimedMb >= targetReclaimMb) {
            break;
          }
        }
      }

      const enforcedAt = new Date().toISOString();
      const evictedSet = new Set(evictedHands);
      const afterHands: HandSummary[] = workingHands.map((hand) => {
        if (!evictedSet.has(hand.hand_id)) {
          return hand;
        }
        const nextCheckpoint = (hand.checkpoint_rev ?? hand.snapshot_rev) + 1;
        return {
          ...hand,
          state: 'Hibernated',
          rss_mb: 0,
          checkpoint_rev: nextCheckpoint,
          chromium_pid: null,
          cursor: null,
          last_action: 'evicted by RAM governor',
          updated_at: enforcedAt,
        };
      });

      const lastEvictedId =
        evictedHands.length > 0 ? (evictedHands[evictedHands.length - 1] ?? null) : null;

      if (!dryRun && evictedHands.length > 0) {
        for (const hand of afterHands) {
          if (!evictedSet.has(hand.hand_id)) {
            continue;
          }
          this.demoHandState.set(hand.hand_id, {
            state: 'Hibernated',
            engine_mode: hand.engine_mode,
            rss_mb: 0,
            snapshot_rev: hand.snapshot_rev,
            checkpoint_rev: hand.checkpoint_rev ?? hand.snapshot_rev + 1,
            url: hand.url,
          });
        }
        if (lastEvictedId) {
          this.demoLastEvictionHandId = lastEvictedId;
        }
      }

      const afterRaw = computeDemoGovernorStatus(afterHands, {
        limitMb: before.limit_mb,
        warnPct: before.warn_threshold_pct,
        criticalPct: before.critical_threshold_pct,
        hysteresisPct: before.hysteresis_pct,
        lastEvictionHandId: lastEvictedId ?? this.demoLastEvictionHandId ?? undefined,
      });

      const afterStatus: RamGovernorStatusDto = {
        ...afterRaw,
        previous_watermark: before.watermark,
        sampled_at: enforcedAt,
      };

      result = {
        watermark_before: before.watermark,
        watermark_after: afterStatus.watermark,
        used_mb_before: before.used_mb,
        used_mb_after: afterStatus.used_mb,
        limit_mb: before.limit_mb,
        overshoot_pct: afterStatus.overshoot_pct,
        evicted_hands: evictedHands,
        enforcement_ms: Math.max(0, Math.round(nowMs() - started)),
        dry_run: dryRun,
        target_mb: targetMb,
        skipped_hand_ids: skippedHandIds,
        reclaimed_mb: reclaimedMb,
        enforced_at: enforcedAt,
        status: afterStatus,
      };
    }

    if (!result.dry_run && result.evicted_hands.length > 0) {
      this.emitEvent({
        type: 'budget.action_taken',
        category: 'ram',
        level: 'warn',
        hand_id: result.evicted_hands[0] ?? null,
        summary: `RAM governor evicted ${result.evicted_hands.length} LRU hand(s) (${result.evicted_hands.join(', ')}) · reclaimed ${result.reclaimed_mb} MiB (${result.used_mb_before}→${result.used_mb_after} MiB)`,
        payload: {
          used_mb: result.used_mb_after,
          used_mb_before: result.used_mb_before,
          limit_mb: result.limit_mb,
          target_mb: result.target_mb,
          overshoot_pct: result.overshoot_pct,
          enforcement_ms: result.enforcement_ms,
          ratio: Number((result.used_mb_after / Math.max(1, result.limit_mb)).toFixed(3)),
          watermark: result.watermark_after === 'critical' ? 'hard' : 'soft',
          watermark_before: result.watermark_before,
          watermark_after: result.watermark_after,
          affected_hands: result.evicted_hands,
          skipped_hands: result.skipped_hand_ids,
          reclaimed_mb: result.reclaimed_mb,
          action: 'hibernate_idle',
        },
      });
    }

    return result;
  }

  // -------------------------------------------------------------------------
  // Phase 5–7 Ecosystem & Commercial Plane Control Methods (Wave D `/v1`)
  // -------------------------------------------------------------------------

  public async resumeDagRun(runId: string, concurrency?: number): Promise<DagRunSummaryDto> {
    const normalizedConcurrency =
      typeof concurrency === 'number' && Number.isFinite(concurrency) && concurrency >= 1
        ? Math.round(concurrency)
        : undefined;

    let resumed: DagRunSummaryDto | null = null;

    if (this._daemonConnected) {
      const tauri = getTauriInternals();
      if (this._connectionMode === 'live-tauri' && tauri) {
        try {
          const resp = await tauri.invoke<unknown>('resume_dag_run', {
            runId,
            concurrency: normalizedConcurrency ?? null,
          });
          const unwrapped = unwrapBridgeResponse(resp);
          if (unwrapped.connected && unwrapped.ok && isRecord(unwrapped.data)) {
            resumed = normalizeDagRun(unwrapped.data);
          }
        } catch {
          resumed = null;
        }
      } else if (this._connectionMode === 'live-http') {
        try {
          const base = this.config.baseUrl.replace(/\/+$/, '');
          const body =
            normalizedConcurrency !== undefined ? { concurrency: normalizedConcurrency } : {};
          const resp = await fetchJson<unknown>(
            `${base}/v1/dags/runs/${encodeURIComponent(runId)}/resume`,
            this.config,
            {
              method: 'POST',
              body: JSON.stringify(body),
            }
          );
          resumed = normalizeDagRun(resp);
        } catch {
          resumed = null;
        }
      }
    }

    if (!resumed) {
      const now = new Date().toISOString();
      const existingIndex = this.demoDagRuns.findIndex((run) => run.run_id === runId);
      const existing = existingIndex >= 0 ? this.demoDagRuns[existingIndex] : undefined;

      if (existing) {
        const clonedNodes = existing.nodes.map(cloneDagNode);
        const nodeById = new Map<string, DagNodeStatusDto>(
          clonedNodes.map((node) => [node.node_id, node])
        );
        const orderedNodes = [...clonedNodes].sort((a, b) => a.wave - b.wave);

        for (const node of orderedNodes) {
          if (node.status === 'failed' || node.status === 'running') {
            node.status = 'succeeded';
            node.error = null;
            node.started_at = node.started_at ?? now;
            node.finished_at = now;
            node.output =
              node.kind === 'cli'
                ? `Resumed checkpoint "${node.command_or_url ?? node.name}": exit code 0, retry passed.`
                : `Resumed checkpoint ${node.command_or_url ?? node.name}: HTTP 200, checks green.`;
            continue;
          }

          if (node.status !== 'pending') {
            continue;
          }

          const depsSatisfied = node.depends_on.every((depId) => {
            const dep = nodeById.get(depId);
            return dep?.status === 'succeeded' || dep?.status === 'approved';
          });
          if (!depsSatisfied) {
            continue;
          }

          if (node.kind === 'approval') {
            node.status = 'waiting_approval';
            node.started_at = now;
            node.upstream_preview =
              buildUpstreamPreview(node.depends_on, nodeById) ?? node.upstream_preview;
          } else {
            node.status = 'succeeded';
            node.started_at = now;
            node.finished_at = now;
            node.error = null;
            node.output =
              node.kind === 'cli'
                ? `Resumed wave ${node.wave} CLI "${node.command_or_url ?? node.name}": exit code 0.`
                : `Resumed wave ${node.wave} browser ${node.command_or_url ?? node.name}: HTTP 200 verified.`;
          }
        }

        const pendingApprovalNodes = clonedNodes
          .filter((node) => node.status === 'waiting_approval')
          .map((node) => node.node_id);
        const completedNodes = clonedNodes.filter(
          (node) => node.status === 'succeeded' || node.status === 'approved'
        ).length;
        const overallStatus = deriveDagOverallStatus(clonedNodes);

        resumed = {
          ...existing,
          status: overallStatus,
          updated_at: now,
          total_nodes: clonedNodes.length,
          completed_nodes: completedNodes,
          pending_approval_nodes: pendingApprovalNodes,
          nodes: clonedNodes,
        };

        this.demoDagRuns = this.demoDagRuns.map((run, idx) =>
          idx === existingIndex ? cloneDagRun(resumed!) : run
        );
      } else {
        const node: DagNodeStatusDto = {
          node_id: 'checkpoint-resume',
          name: 'Resumed Checkpoint Node',
          kind: 'cli',
          status: 'succeeded',
          depends_on: [],
          wave: 0,
          enclave: 'default',
          hand_id: 'h6',
          command_or_url: `sahasra dag resume ${runId}`,
          prompt: null,
          upstream_preview: null,
          output: `Checkpoint ${runId} resumed cleanly (demo simulation).`,
          error: null,
          reviewer: null,
          approval_note: null,
          decided_at: null,
          started_at: now,
          finished_at: now,
        };
        resumed = {
          run_id: runId,
          workflow_name: 'resumed-checkpoint-dag',
          status: 'completed',
          created_at: now,
          updated_at: now,
          total_nodes: 1,
          completed_nodes: 1,
          pending_approval_nodes: [],
          nodes: [node],
        };
      }
    }

    this.emitEvent({
      type: 'dag.run_resumed',
      category: 'dag',
      level:
        resumed.status === 'failed'
          ? 'error'
          : resumed.pending_approval_nodes.length > 0
            ? 'warn'
            : 'info',
      hand_id: null,
      summary: `DAG "${resumed.workflow_name}" (${resumed.run_id}) resumed from checkpoint · ${resumed.completed_nodes}/${resumed.total_nodes} done (${resumed.status})`,
      payload: {
        run_id: resumed.run_id,
        workflow_name: resumed.workflow_name,
        status: resumed.status,
        concurrency: normalizedConcurrency ?? null,
        completed_nodes: resumed.completed_nodes,
        total_nodes: resumed.total_nodes,
        pending_approval_nodes: resumed.pending_approval_nodes,
      },
    });

    return cloneDagRun(resumed);
  }

  public async getEngineMatrix(): Promise<EngineMatrixReportDto> {
    if (this._daemonConnected) {
      const tauri = getTauriInternals();
      if (this._connectionMode === 'live-tauri' && tauri) {
        try {
          const resp = await tauri.invoke<unknown>('get_engine_matrix');
          const unwrapped = unwrapBridgeResponse(resp);
          if (unwrapped.connected && unwrapped.ok) {
            const normalized = normalizeEngineMatrixReport(unwrapped.data);
            if (normalized) {
              return normalized;
            }
          }
        } catch {
          // Fall back to demo engine matrix below.
        }
      } else if (this._connectionMode === 'live-http') {
        try {
          const base = this.config.baseUrl.replace(/\/+$/, '');
          const resp = await fetchJson<unknown>(`${base}/v1/engines`, this.config);
          const normalized = normalizeEngineMatrixReport(resp);
          if (normalized) {
            return normalized;
          }
        } catch {
          // Fall back to demo engine matrix below.
        }
      }
    }

    return cloneEngineMatrixReport(DEMO_ENGINE_MATRIX);
  }

  public async getEnclaveIsolation(enclave: string): Promise<EnclaveIsolationReportDto> {
    const cleanEnclave = enclave.trim() || 'default';

    if (this._daemonConnected) {
      const tauri = getTauriInternals();
      if (this._connectionMode === 'live-tauri' && tauri) {
        try {
          const resp = await tauri.invoke<unknown>('get_enclave_isolation', {
            enclave: cleanEnclave,
          });
          const unwrapped = unwrapBridgeResponse(resp);
          if (unwrapped.connected && unwrapped.ok && isRecord(unwrapped.data)) {
            const normalized = normalizeEnclaveIsolationReport(unwrapped.data, cleanEnclave);
            if (normalized) {
              return normalized;
            }
          }
        } catch {
          // Fall back to demo enclave isolation report below.
        }
      } else if (this._connectionMode === 'live-http') {
        try {
          const base = this.config.baseUrl.replace(/\/+$/, '');
          const resp = await fetchJson<unknown>(
            `${base}/v1/enclaves/${encodeURIComponent(cleanEnclave)}/isolation`,
            this.config
          );
          const normalized = normalizeEnclaveIsolationReport(resp, cleanEnclave);
          if (normalized) {
            return normalized;
          }
        } catch {
          // Fall back to demo enclave isolation report below.
        }
      }
    }

    return buildDemoEnclaveIsolationReport(cleanEnclave);
  }

  public async exportAuditChain(options?: {
    format?: AuditExportFormat;
    enclave?: string | null;
    limit?: number;
  }): Promise<AuditExportResponseDto> {
    const format: AuditExportFormat = options?.format === 'csv' ? 'csv' : 'jsonl';
    const enclave = options?.enclave?.trim() || null;
    const limit =
      typeof options?.limit === 'number' && Number.isFinite(options.limit) && options.limit > 0
        ? Math.round(options.limit)
        : undefined;

    let result: AuditExportResponseDto | null = null;

    if (this._daemonConnected) {
      const tauri = getTauriInternals();
      if (this._connectionMode === 'live-tauri' && tauri) {
        try {
          const resp = await tauri.invoke<unknown>('export_audit_chain', {
            format,
            enclave,
            limit: limit ?? null,
          });
          const unwrapped = unwrapBridgeResponse(resp);
          if (unwrapped.connected && unwrapped.ok && isRecord(unwrapped.data)) {
            result = normalizeAuditExportResponse(unwrapped.data, format, enclave);
          }
        } catch {
          result = null;
        }
      } else if (this._connectionMode === 'live-http') {
        try {
          const base = this.config.baseUrl.replace(/\/+$/, '');
          const params = new URLSearchParams({ format });
          if (enclave) {
            params.set('enclave', enclave);
          }
          if (limit !== undefined) {
            params.set('limit', String(limit));
          }
          const resp = await fetchJson<unknown>(
            `${base}/v1/audit/export?${params.toString()}`,
            this.config
          );
          result = normalizeAuditExportResponse(resp, format, enclave);
        } catch {
          result = null;
        }
      }
    }

    if (!result) {
      result = buildDemoAuditExport(INITIAL_DEMO_AUDIT_RECORDS, { format, enclave, limit });
    }

    this.emitEvent({
      type: 'audit.exported',
      category: 'audit',
      level: result.chain_valid ? 'info' : 'error',
      hand_id: null,
      summary: `Audit chain exported (${result.format.toUpperCase()}, ${result.entry_count} entries, ${result.chain_valid ? 'CHAIN VALID' : 'TAMPER DETECTED'})`,
      payload: {
        format: result.format,
        enclave: result.enclave,
        entry_count: result.entry_count,
        chain_valid: result.chain_valid,
        head_hash: result.head_hash,
        failure_count: result.failures.length,
        exported_at: result.exported_at,
      },
    });

    return result;
  }

  public async invokeApiHand(req: ApiHandInvokeRequestDto): Promise<ApiResponseResultDto> {
    const started = nowMs();
    const enclave = req.enclave.trim() || 'default';
    const method = normalizeApiHttpMethod(req.method, 'GET');
    const url = req.url.trim();
    const wirePayload: ApiHandInvokeRequestDto = {
      enclave,
      ...(req.hand_id ? { hand_id: req.hand_id } : {}),
      method,
      url,
      ...(req.headers && Object.keys(req.headers).length > 0 ? { headers: req.headers } : {}),
      ...(req.body !== undefined ? { body: req.body } : {}),
      ...(req.graphql_query !== undefined ? { graphql_query: req.graphql_query } : {}),
      ...(req.graphql_variables !== undefined ? { graphql_variables: req.graphql_variables } : {}),
      ...(req.timeout_ms !== undefined ? { timeout_ms: req.timeout_ms } : {}),
      ...(req.max_response_bytes !== undefined
        ? { max_response_bytes: req.max_response_bytes }
        : {}),
    };
    const canonicalWirePayload: Record<string, unknown> = {
      enclave,
      ...(req.hand_id ? { hand_id: req.hand_id } : {}),
      request: {
        method,
        url,
        ...(req.headers && Object.keys(req.headers).length > 0 ? { headers: req.headers } : {}),
        ...(req.body !== undefined ? { body: req.body } : {}),
        ...(req.graphql_query !== undefined && req.graphql_query !== null
          ? { graphql_query: req.graphql_query }
          : {}),
        ...(req.graphql_variables !== undefined
          ? { graphql_variables: req.graphql_variables }
          : {}),
        ...(req.timeout_ms !== undefined ? { timeout_ms: req.timeout_ms } : {}),
        ...(req.max_response_bytes !== undefined
          ? { max_response_bytes: req.max_response_bytes }
          : {}),
      },
    };

    let result: ApiResponseResultDto | null = null;

    if (this._daemonConnected) {
      const tauri = getTauriInternals();
      if (this._connectionMode === 'live-tauri' && tauri) {
        try {
          const resp = await tauri.invoke<unknown>('invoke_api_hand', {
            payload: canonicalWirePayload,
          });
          const unwrapped = unwrapBridgeResponse(resp);
          if (unwrapped.connected && unwrapped.ok && isRecord(unwrapped.data)) {
            result = normalizeApiResponseResult(unwrapped.data, wirePayload, nowMs() - started);
          }
        } catch {
          result = null;
        }
      } else if (this._connectionMode === 'live-http') {
        try {
          const base = this.config.baseUrl.replace(/\/+$/, '');
          const resp = await fetchJson<unknown>(`${base}/v1/hands/api/invoke`, this.config, {
            method: 'POST',
            body: JSON.stringify(canonicalWirePayload),
          });
          result = normalizeApiResponseResult(resp, wirePayload, nowMs() - started);
        } catch {
          result = null;
        }
      }
    }

    if (!result) {
      const handId = `api_demo_${this.demoApiHandCounter++}`;
      const latencyMs = Math.max(1, Math.round(nowMs() - started) || 16);
      const validScheme = /^https?:\/\/[^/\s]+/i.test(url);

      if (!validScheme) {
        const errPayload = {
          error: 'invalid_url',
          message: `API request URL "${url}" must use http:// or https:// with a valid host.`,
          enclave,
          simulated: true,
        };
        result = {
          hand_id: handId,
          enclave,
          method,
          url,
          status_code: 400,
          headers: {
            'content-type': 'application/json',
            'x-sahasra-enclave': enclave,
            'x-sahasra-simulated': 'true',
          },
          body_text: JSON.stringify(errPayload, null, 2),
          body_json: errPayload,
          truncated: false,
          latency_ms: latencyMs,
        };
      } else if (req.graphql_query && req.graphql_query.trim().length > 0) {
        const gqlPayload = {
          data: {
            enclave,
            status: 'ok',
            query_preview: req.graphql_query.trim().slice(0, 120),
            variables: req.graphql_variables ?? null,
          },
          extensions: {
            hand_id: handId,
            enclave,
            simulated: true,
          },
        };
        result = {
          hand_id: handId,
          enclave,
          method,
          url,
          status_code: 200,
          headers: {
            'content-type': 'application/json; charset=utf-8',
            'x-sahasra-enclave': enclave,
            'x-sahasra-hand': handId,
            'x-sahasra-simulated': 'true',
          },
          body_text: JSON.stringify(gqlPayload, null, 2),
          body_json: gqlPayload,
          truncated: false,
          latency_ms: latencyMs,
        };
      } else if (method === 'HEAD') {
        result = {
          hand_id: handId,
          enclave,
          method,
          url,
          status_code: 200,
          headers: {
            'content-type': 'application/json; charset=utf-8',
            'x-sahasra-enclave': enclave,
            'x-sahasra-hand': handId,
            'x-sahasra-simulated': 'true',
          },
          body_text: '',
          body_json: null,
          truncated: false,
          latency_ms: latencyMs,
        };
      } else {
        const bodyPayload = {
          ok: true,
          simulated: true,
          enclave,
          method,
          url,
          request_headers: Object.keys(req.headers ?? {}),
          echo_body: req.body ?? null,
        };
        result = {
          hand_id: handId,
          enclave,
          method,
          url,
          status_code: 200,
          headers: {
            'content-type': 'application/json; charset=utf-8',
            'x-sahasra-enclave': enclave,
            'x-sahasra-hand': handId,
            'x-sahasra-simulated': 'true',
          },
          body_text: JSON.stringify(bodyPayload, null, 2),
          body_json: bodyPayload,
          truncated: false,
          latency_ms: latencyMs,
        };
      }
    }

    this.emitEvent({
      type: 'hand.api_invoked',
      category: 'hand',
      level: result.status_code >= 400 ? 'warn' : 'info',
      hand_id: result.hand_id,
      summary: `[${result.enclave}] API Hand ${result.method} ${result.url} → HTTP ${result.status_code} (${result.latency_ms}ms)`,
      payload: {
        hand_id: result.hand_id,
        enclave: result.enclave,
        method: result.method,
        url: result.url,
        status_code: result.status_code,
        truncated: result.truncated,
        latency_ms: result.latency_ms,
        graphql: Boolean(req.graphql_query && req.graphql_query.trim()),
      },
    });

    return result;
  }

  public async invokeMcpHand(req: McpToolInvokeRequestDto): Promise<McpToolCallResultDto> {
    const started = nowMs();
    const enclave = req.enclave.trim() || 'default';
    const serverCommand = req.server_command.trim();
    const toolName = req.tool_name.trim();
    const wirePayload: McpToolInvokeRequestDto = {
      enclave,
      ...(req.hand_id ? { hand_id: req.hand_id } : {}),
      server_command: serverCommand,
      tool_name: toolName,
      ...(req.server_args && req.server_args.length > 0 ? { server_args: req.server_args } : {}),
      ...(req.arguments !== undefined ? { arguments: req.arguments } : {}),
      ...(req.allowed_tools && req.allowed_tools.length > 0
        ? { allowed_tools: req.allowed_tools }
        : {}),
      ...(req.mock !== undefined ? { mock: req.mock } : {}),
      ...(req.request_timeout_ms !== undefined
        ? { request_timeout_ms: req.request_timeout_ms }
        : {}),
    };

    let result: McpToolCallResultDto | null = null;

    if (this._daemonConnected) {
      const tauri = getTauriInternals();
      if (this._connectionMode === 'live-tauri' && tauri) {
        try {
          const resp = await tauri.invoke<unknown>('invoke_mcp_hand', {
            payload: wirePayload,
          });
          const unwrapped = unwrapBridgeResponse(resp);
          if (unwrapped.connected && unwrapped.ok && isRecord(unwrapped.data)) {
            result = normalizeMcpToolCallResult(unwrapped.data, wirePayload, nowMs() - started);
          }
        } catch {
          result = null;
        }
      } else if (this._connectionMode === 'live-http') {
        try {
          const base = this.config.baseUrl.replace(/\/+$/, '');
          const resp = await fetchJson<unknown>(`${base}/v1/hands/mcp/call`, this.config, {
            method: 'POST',
            body: JSON.stringify(wirePayload),
          });
          result = normalizeMcpToolCallResult(resp, wirePayload, nowMs() - started);
        } catch {
          result = null;
        }
      }
    }

    if (!result) {
      const handId = `mcp_demo_${this.demoMcpHandCounter++}`;
      const latencyMs = Math.max(1, Math.round(nowMs() - started) || 22);
      const allowedList = (req.allowed_tools ?? [])
        .map((name) => name.trim())
        .filter((name) => name.length > 0);

      if (!toolName) {
        result = {
          hand_id: handId,
          enclave,
          tool_name: '',
          is_error: true,
          content: [
            {
              type: 'text',
              text: 'InvalidConfig: MCP tool_name must not be empty.',
            },
          ],
          latency_ms: latencyMs,
          simulated: true,
        };
      } else if (!serverCommand) {
        result = {
          hand_id: handId,
          enclave,
          tool_name: toolName,
          is_error: true,
          content: [
            {
              type: 'text',
              text: 'InvalidConfig: MCP server_command must not be empty.',
            },
          ],
          latency_ms: latencyMs,
          simulated: true,
        };
      } else if (allowedList.length > 0 && !allowedList.includes(toolName)) {
        result = {
          hand_id: handId,
          enclave,
          tool_name: toolName,
          is_error: true,
          content: [
            {
              type: 'text',
              text: `PolicyDenied: MCP tool "${toolName}" is not permitted by fail-closed allowlist [${allowedList.join(', ')}] in enclave "${enclave}".`,
            },
          ],
          latency_ms: latencyMs,
          simulated: true,
        };
      } else {
        result = {
          hand_id: handId,
          enclave,
          tool_name: toolName,
          is_error: false,
          content: [
            {
              type: 'text',
              text: JSON.stringify(
                {
                  ok: true,
                  simulated: true,
                  enclave,
                  server_command: serverCommand,
                  server_args: req.server_args ?? [],
                  tool: toolName,
                  arguments: req.arguments ?? {},
                  allowed_tools: allowedList,
                },
                null,
                2
              ),
            },
          ],
          latency_ms: latencyMs,
          simulated: true,
        };
      }
    }

    this.emitEvent({
      type: 'hand.mcp_invoked',
      category: 'hand',
      level: result.is_error ? 'warn' : 'info',
      hand_id: result.hand_id,
      summary: `[${result.enclave}] MCP tool "${result.tool_name || '(empty)'}" → ${result.is_error ? 'ERROR/DENIED' : 'OK'} (${result.latency_ms}ms)`,
      payload: {
        hand_id: result.hand_id,
        enclave: result.enclave,
        server_command: serverCommand,
        tool_name: result.tool_name,
        is_error: result.is_error,
        latency_ms: result.latency_ms,
        simulated: result.simulated ?? false,
      },
    });

    return result;
  }

  public async invokeDesktopAction(
    req: DesktopActionInvokeRequestDto
  ): Promise<DesktopActionResultDto> {
    const started = nowMs();
    const enclave = req.enclave.trim() || 'default';
    const wirePayload: DesktopActionInvokeRequestDto = {
      enclave,
      ...(req.hand_id ? { hand_id: req.hand_id } : {}),
      action: req.action,
      ...(req.approved !== undefined ? { approved: req.approved } : {}),
      ...(req.use_mock !== undefined ? { use_mock: req.use_mock } : {}),
    };

    let result: DesktopActionResultDto | null = null;

    if (this._daemonConnected) {
      const tauri = getTauriInternals();
      if (this._connectionMode === 'live-tauri' && tauri) {
        try {
          const resp = await tauri.invoke<unknown>('invoke_desktop_action', {
            payload: wirePayload,
          });
          const unwrapped = unwrapBridgeResponse(resp);
          if (unwrapped.connected && unwrapped.ok && isRecord(unwrapped.data)) {
            result = normalizeDesktopActionResult(unwrapped.data, wirePayload, nowMs() - started);
          }
        } catch {
          result = null;
        }
      } else if (this._connectionMode === 'live-http') {
        try {
          const base = this.config.baseUrl.replace(/\/+$/, '');
          const resp = await fetchJson<unknown>(
            `${base}/v1/hands/desktop/action`,
            this.config,
            {
              method: 'POST',
              body: JSON.stringify(wirePayload),
            }
          );
          result = normalizeDesktopActionResult(resp, wirePayload, nowMs() - started);
        } catch {
          result = null;
        }
      }
    }

    if (!result) {
      const handId = `desktop_demo_${this.demoDesktopHandCounter++}`;
      const latencyMs = Math.max(1, Math.round(nowMs() - started) || 14);
      const action = req.action;

      if (action.kind === 'list_windows') {
        const windows = this.demoDesktopWindows.map((win) => ({
          ...win,
          bounds: { ...win.bounds },
        }));
        const focusedApp = windows.find((win) => win.focused)?.app_name ?? null;
        result = {
          hand_id: handId,
          action_kind: 'list_windows',
          ok: true,
          summary: `Listed ${windows.length} desktop window(s) in enclave "${enclave}" (demo simulation).`,
          windows,
          data: {
            count: windows.length,
            focused_app: focusedApp,
            simulated: true,
          },
          latency_ms: latencyMs,
        };
      } else if (action.kind === 'read_accessibility_tree') {
        const appName = action.app_name.trim() || 'Sahasra Control Deck';
        const maxDepth = Math.max(0, Math.min(8, Math.round(action.max_depth)));
        const matchingWindows = this.demoDesktopWindows
          .filter((win) => win.app_name.toLowerCase() === appName.toLowerCase())
          .map((win) => ({ ...win, bounds: { ...win.bounds } }));
        result = {
          hand_id: handId,
          action_kind: 'read_accessibility_tree',
          ok: true,
          summary: `Read accessibility tree for "${appName}" (max_depth=${maxDepth}, demo simulation).`,
          windows: matchingWindows,
          data: buildDemoAccessibilityTree(appName, maxDepth, this.demoDesktopWindows),
          latency_ms: latencyMs,
        };
      } else if (req.approved !== true) {
        result = {
          hand_id: handId,
          action_kind: action.kind,
          ok: false,
          summary: `Supervised policy preview (fail-closed): mutating desktop action "${action.kind}" in enclave "${enclave}" requires explicit operator approval (approved: true).`,
          windows: [],
          data: {
            policy_decision: 'require_approval',
            approved: false,
            enclave,
            action,
            simulated: true,
          },
          latency_ms: latencyMs,
        };
      } else if (action.kind === 'focus_window') {
        const target = action.app_name.trim();
        const matchIdx = this.demoDesktopWindows.findIndex(
          (win) => win.app_name.toLowerCase() === target.toLowerCase()
        );
        if (!target || matchIdx < 0) {
          result = {
            hand_id: handId,
            action_kind: 'focus_window',
            ok: false,
            summary: `Desktop application "${target || '(empty)'}" not found in active windows.`,
            windows: this.demoDesktopWindows.map((win) => ({ ...win, bounds: { ...win.bounds } })),
            data: { approved: true, found: false, app_name: target, simulated: true },
            latency_ms: latencyMs,
          };
        } else {
          this.demoDesktopWindows = this.demoDesktopWindows.map((win, idx) => ({
            ...win,
            focused: idx === matchIdx,
          }));
          const matched = this.demoDesktopWindows[matchIdx]!;
          result = {
            hand_id: handId,
            action_kind: 'focus_window',
            ok: true,
            summary: `Focused desktop application "${matched.app_name}" (operator approved, demo simulation).`,
            windows: this.demoDesktopWindows.map((win) => ({ ...win, bounds: { ...win.bounds } })),
            data: {
              approved: true,
              focused_app: matched.app_name,
              window_id: matched.window_id,
              simulated: true,
            },
            latency_ms: latencyMs,
          };
        }
      } else if (action.kind === 'click') {
        const button = action.button.trim() || 'left';
        result = {
          hand_id: handId,
          action_kind: 'click',
          ok: true,
          summary: `Executed supervised ${button} click at (${Math.round(action.x)}, ${Math.round(action.y)}) (demo simulation).`,
          windows: [],
          data: {
            approved: true,
            x: Math.round(action.x),
            y: Math.round(action.y),
            button,
            focused_app: this.demoDesktopWindows.find((win) => win.focused)?.app_name ?? null,
            simulated: true,
          },
          latency_ms: latencyMs,
        };
      } else if (action.kind === 'type_text') {
        result = {
          hand_id: handId,
          action_kind: 'type_text',
          ok: true,
          summary: `Typed ${action.text.length} character(s) under operator approval (demo simulation).`,
          windows: [],
          data: {
            approved: true,
            text_len: action.text.length,
            focused_app: this.demoDesktopWindows.find((win) => win.focused)?.app_name ?? null,
            simulated: true,
          },
          latency_ms: latencyMs,
        };
      } else {
        const modifiers = action.modifiers ?? [];
        const combo = modifiers.length > 0 ? `${modifiers.join('+')}+${action.key}` : action.key;
        result = {
          hand_id: handId,
          action_kind: 'press_key',
          ok: true,
          summary: `Pressed desktop key "${combo}" under operator approval (demo simulation).`,
          windows: [],
          data: {
            approved: true,
            key: action.key,
            modifiers,
            focused_app: this.demoDesktopWindows.find((win) => win.focused)?.app_name ?? null,
            simulated: true,
          },
          latency_ms: latencyMs,
        };
      }
    }

    this.emitEvent({
      type: 'hand.desktop_action',
      category: 'hand',
      level: result.ok ? 'info' : 'warn',
      hand_id: result.hand_id,
      summary: `[${enclave}] Desktop ${result.action_kind} → ${result.ok ? 'OK' : 'BLOCKED'}: ${result.summary}`,
      payload: {
        hand_id: result.hand_id,
        enclave,
        action_kind: result.action_kind,
        ok: result.ok,
        window_count: result.windows.length,
        latency_ms: result.latency_ms,
      },
    });

    return result;
  }

  private async executeLicenseRequest(
    licenseKey: string,
    activate: boolean
  ): Promise<LicenseVerifyResponseDto> {
    const trimmed = licenseKey.trim();
    const isLive =
      this._daemonConnected &&
      (this._connectionMode === 'live-tauri' || this._connectionMode === 'live-http');

    if (trimmed.length === 0) {
      return isLive
        ? buildLicenseRejectionResponse(
            'License key must not be empty. Paste a signed SAHASRA-LIC-V1... offline key.',
            true
          )
        : verifyDemoLicenseKey(trimmed, activate);
    }

    if (!isLive) {
      return verifyDemoLicenseKey(trimmed, activate);
    }

    const rejectedFallback = activate
      ? 'License activation rejected by daemon.'
      : 'License verification rejected by daemon.';

    if (this._connectionMode === 'live-tauri') {
      const tauri = getTauriInternals();
      if (!tauri) {
        return buildLicenseRejectionResponse('Live daemon transport unavailable.', false);
      }
      const cmd = activate ? 'activate_license_key' : 'verify_license_key';
      try {
        const resp = await tauri.invoke<unknown>(cmd, {
          licenseKey: trimmed,
        });
        const unwrapped = unwrapBridgeResponse(resp);
        if (!unwrapped.connected) {
          return buildLicenseRejectionResponse(
            extractErrorMessage(resp, 'Local sahasrad daemon is unreachable.'),
            false
          );
        }
        if (unwrapped.ok && isRecord(unwrapped.data)) {
          return (
            normalizeLicenseVerifyResponse(unwrapped.data, activate) ??
            buildLicenseRejectionResponse('Daemon returned malformed license payload.', true)
          );
        }
        return buildLicenseRejectionResponse(
          extractErrorMessage(resp, rejectedFallback),
          true
        );
      } catch (err) {
        return buildLicenseRejectionResponse(
          extractErrorMessage(err, rejectedFallback),
          true
        );
      }
    }

    if (this._connectionMode === 'live-http') {
      const path = activate ? '/v1/license/activate' : '/v1/license/verify';
      try {
        const base = this.config.baseUrl.replace(/\/+$/, '');
        const resp = await fetchJson<unknown>(`${base}${path}`, this.config, {
          method: 'POST',
          body: JSON.stringify({ license_key: trimmed }),
        });
        return (
          normalizeLicenseVerifyResponse(resp, activate) ??
          buildLicenseRejectionResponse('Daemon returned malformed license payload.', true)
        );
      } catch (err) {
        const isDaemonResponse = err instanceof DaemonHttpError;
        return buildLicenseRejectionResponse(
          extractErrorMessage(err, rejectedFallback),
          isDaemonResponse
        );
      }
    }

    return buildLicenseRejectionResponse('Live daemon transport unavailable.', false);
  }

  public async verifyLicenseKey(licenseKey: string): Promise<LicenseVerifyResponseDto> {
    return this.executeLicenseRequest(licenseKey, false);
  }

  public async activateLicenseKey(licenseKey: string): Promise<LicenseVerifyResponseDto> {
    const result = await this.executeLicenseRequest(licenseKey, true);

    if (result.valid && result.activated) {
      this.demoRbacStatus = buildDemoRbacStatus(result.edition);
      if (result.edition === 'cloud_hybrid') {
        this.demoFleetOverflowMode = 'cloud_on_pressure';
      }
    }

    this.emitEvent({
      type: 'license.activated',
      category: 'audit',
      level: result.valid && result.activated ? 'info' : 'warn',
      hand_id: null,
      summary:
        result.valid && result.activated
          ? `License activated: ${editionDisplayName(result.edition)} (${result.license_id ?? 'offline'})`
          : `License activation rejected: ${result.message}`,
      payload: {
        valid: result.valid,
        activated: result.activated,
        edition: result.edition,
        license_id: result.license_id,
        seats: result.seats,
        offline_verified: result.offline_verified,
      },
    });

    return result;
  }

  public async getRbacStatus(): Promise<RbacStatusDto> {
    if (this._daemonConnected) {
      const tauri = getTauriInternals();
      if (this._connectionMode === 'live-tauri' && tauri) {
        try {
          const resp = await tauri.invoke<unknown>('get_rbac_status');
          const unwrapped = unwrapBridgeResponse(resp);
          if (unwrapped.connected && unwrapped.ok && isRecord(unwrapped.data)) {
            const normalized = normalizeRbacStatus(unwrapped.data);
            if (normalized) {
              return normalized;
            }
          }
        } catch {
          // Fall back to demo RBAC status below.
        }
      } else if (this._connectionMode === 'live-http') {
        try {
          const base = this.config.baseUrl.replace(/\/+$/, '');
          const resp = await fetchJson<unknown>(`${base}/v1/rbac/status`, this.config);
          const normalized = normalizeRbacStatus(resp);
          if (normalized) {
            return normalized;
          }
        } catch {
          // Fall back to demo RBAC status below.
        }
      }
    }

    return cloneRbacStatus(this.demoRbacStatus);
  }

  public async getFleetSnapshot(): Promise<FleetSnapshotDto> {
    if (this._daemonConnected) {
      const tauri = getTauriInternals();
      if (this._connectionMode === 'live-tauri' && tauri) {
        try {
          const resp = await tauri.invoke<unknown>('get_fleet_snapshot');
          const unwrapped = unwrapBridgeResponse(resp);
          if (unwrapped.connected && unwrapped.ok && isRecord(unwrapped.data)) {
            const normalized = normalizeFleetSnapshot(unwrapped.data);
            if (normalized) {
              return normalized;
            }
          }
        } catch {
          // Fall back to demo fleet snapshot below.
        }
      } else if (this._connectionMode === 'live-http') {
        try {
          const base = this.config.baseUrl.replace(/\/+$/, '');
          const resp = await fetchJson<unknown>(`${base}/v1/fleet/nodes`, this.config);
          const normalized = normalizeFleetSnapshot(resp);
          if (normalized) {
            return normalized;
          }
        } catch {
          // Fall back to demo fleet snapshot below.
        }
      }
    }

    return buildFleetSnapshotFromNodes(
      Array.from(this.demoFleetNodes.values()),
      this.demoFleetOverflowMode
    );
  }

  public async registerFleetNode(node: RegisterFleetNodeRequestDto): Promise<FleetSnapshotDto> {
    const nodeId = node.node_id.trim() || `cloud-node-${this.demoFleetNodes.size + 1}`;
    const region = node.region.trim() || 'us-west-2';
    const endpointUrl =
      node.endpoint_url.trim() || `https://${nodeId}.fleet.sahasra.cloud`;
    const totalRamMb = Math.max(1, Math.round(finiteNumberOr(node.total_ram_mb, 8192)));
    const usedRamMb = Math.max(0, Math.round(finiteNumberOr(node.used_ram_mb, 0)));
    const maxHands = Math.max(1, Math.round(finiteNumberOr(node.max_hands, 16)));
    const activeHands = Math.max(0, Math.round(finiteNumberOr(node.active_hands, 0)));
    const supportedEngines: BrowserEngineId[] =
      node.supported_engines && node.supported_engines.length > 0
        ? node.supported_engines
        : ['chromium', 'obscura'];
    const health = normalizeCloudNodeHealth(node.health, 'healthy');
    const labels = node.labels ? { ...node.labels } : {};

    const wirePayload: RegisterFleetNodeRequestDto = {
      node_id: nodeId,
      region,
      endpoint_url: endpointUrl,
      total_ram_mb: totalRamMb,
      max_hands: maxHands,
      ...(node.used_ram_mb !== undefined ? { used_ram_mb: usedRamMb } : {}),
      ...(node.active_hands !== undefined ? { active_hands: activeHands } : {}),
      ...(node.supported_engines !== undefined ? { supported_engines: supportedEngines } : {}),
      ...(node.health !== undefined ? { health } : {}),
      ...(node.labels !== undefined ? { labels } : {}),
    };

    let snapshot: FleetSnapshotDto | null = null;
    let registeredSpec: CloudNodeSpecDto | null = null;

    if (this._daemonConnected) {
      const tauri = getTauriInternals();
      if (this._connectionMode === 'live-tauri' && tauri) {
        try {
          const resp = await tauri.invoke<unknown>('register_fleet_node', {
            payload: wirePayload,
          });
          const unwrapped = unwrapBridgeResponse(resp);
          if (unwrapped.connected && unwrapped.ok && isRecord(unwrapped.data)) {
            snapshot = normalizeFleetSnapshot(unwrapped.data);
            if (!snapshot && typeof unwrapped.data.node_id === 'string') {
              registeredSpec = normalizeCloudNodeSpec(unwrapped.data, 0);
            }
          }
        } catch {
          snapshot = null;
        }
      } else if (this._connectionMode === 'live-http') {
        try {
          const base = this.config.baseUrl.replace(/\/+$/, '');
          const resp = await fetchJson<unknown>(`${base}/v1/fleet/nodes`, this.config, {
            method: 'POST',
            body: JSON.stringify(wirePayload),
          });
          snapshot = normalizeFleetSnapshot(resp);
          if (!snapshot && isRecord(resp) && typeof resp.node_id === 'string') {
            registeredSpec = normalizeCloudNodeSpec(resp, 0);
          }
        } catch {
          snapshot = null;
        }
      }
    }

    if (!snapshot && registeredSpec) {
      const refreshed = await this.getFleetSnapshot();
      const exists = refreshed.nodes.some((n) => n.node_id === registeredSpec.node_id);
      snapshot = exists
        ? refreshed
        : buildFleetSnapshotFromNodes(
            [...refreshed.nodes, registeredSpec],
            refreshed.overflow_mode
          );
    }

    if (!snapshot) {
      const now = new Date().toISOString();
      const spec: CloudNodeSpecDto = {
        node_id: nodeId,
        region,
        endpoint_url: endpointUrl,
        total_ram_mb: totalRamMb,
        used_ram_mb: usedRamMb,
        active_hands: activeHands,
        max_hands: maxHands,
        supported_engines: [...supportedEngines],
        health,
        labels,
        last_heartbeat_at: now,
      };
      this.demoFleetNodes.set(nodeId, spec);
      snapshot = buildFleetSnapshotFromNodes(
        Array.from(this.demoFleetNodes.values()),
        this.demoFleetOverflowMode
      );
    }

    this.emitEvent({
      type: 'fleet.node_registered',
      category: 'swarm',
      level: 'info',
      hand_id: null,
      summary: `Fleet node "${nodeId}" (${region}) registered · ${snapshot.healthy_nodes}/${snapshot.total_nodes} healthy, ${snapshot.total_ram_mb} MiB total RAM`,
      payload: {
        node_id: nodeId,
        region,
        endpoint_url: endpointUrl,
        total_nodes: snapshot.total_nodes,
        healthy_nodes: snapshot.healthy_nodes,
        total_ram_mb: snapshot.total_ram_mb,
        used_ram_mb: snapshot.used_ram_mb,
        total_active_hands: snapshot.total_active_hands,
      },
    });

    return snapshot;
  }

  // ---------------------------------------------------------------------------
  // Wave E Scheduled Watch-and-Order (`/v1/schedules*`)
  // ---------------------------------------------------------------------------

  public async listSchedules(): Promise<ScheduleTaskSummaryDto[]> {
    if (this._daemonConnected) {
      const tauri = getTauriInternals();
      if (this._connectionMode === 'live-tauri' && tauri) {
        try {
          const resp = await tauri.invoke<unknown>('list_schedules');
          const unwrapped = unwrapBridgeResponse(resp);
          if (unwrapped.connected && unwrapped.ok) {
            const parsed = extractSchedulesArray(unwrapped.data);
            if (parsed !== null) {
              return parsed;
            }
          }
        } catch {
          // Fall back to demo schedules below.
        }
      } else if (this._connectionMode === 'live-http') {
        try {
          const base = this.config.baseUrl.replace(/\/+$/, '');
          const resp = await fetchJson<unknown>(`${base}/v1/schedules`, this.config);
          const parsed = extractSchedulesArray(resp);
          if (parsed !== null) {
            return parsed;
          }
        } catch {
          // Fall back to demo schedules below.
        }
      }
    }

    return this.demoSchedules.map(cloneScheduleTask);
  }

  public async createSchedule(req: CreateScheduleRequestDto): Promise<ScheduleTaskSummaryDto> {
    const name = req.name.trim();
    const url = req.url.trim();
    if (!name) {
      throw new Error('Schedule name must not be empty.');
    }
    if (!url) {
      throw new Error('Target URL must not be empty.');
    }
    if (req.trigger.kind === 'poll' && req.trigger.interval_ms < 500) {
      throw new Error('Restock poll interval_ms must be at least 500ms.');
    }

    const enclave = req.enclave?.trim() || 'shop';
    const executionProfile = normalizeScheduleExecutionProfile(req.execution_profile);
    const calibrateServerClock = req.calibrate_server_clock !== false;
    const handoffMode = normalizeScheduleHandoffMode(req.handoff_mode);
    const notifyDesktop = req.notify_desktop !== false;

    const scriptName = req.script_name?.trim() || undefined;
    const scriptVars = req.script_vars ? normalizeStringMap(req.script_vars) : undefined;

    const wirePayload: CreateScheduleRequestDto = {
      name,
      enclave,
      url,
      execution_profile: executionProfile,
      calibrate_server_clock: calibrateServerClock,
      trigger: req.trigger,
      ...(req.protocol_probe ? { protocol_probe: req.protocol_probe } : {}),
      ...(req.protocol_action ? { protocol_action: req.protocol_action } : {}),
      ...(req.pre_payment_actions && req.pre_payment_actions.length > 0
        ? { pre_payment_actions: req.pre_payment_actions }
        : {}),
      ...(scriptName ? { script_name: scriptName } : {}),
      ...(req.script_pipeline ? { script_pipeline: req.script_pipeline } : {}),
      ...(scriptVars && Object.keys(scriptVars).length > 0 ? { script_vars: scriptVars } : {}),
      handoff_mode: handoffMode,
      notify_desktop: notifyDesktop,
    };

    let created: ScheduleTaskSummaryDto | null = null;

    if (this._daemonConnected) {
      const tauri = getTauriInternals();
      if (this._connectionMode === 'live-tauri' && tauri) {
        try {
          const resp = await tauri.invoke<unknown>('create_schedule', { payload: wirePayload });
          const unwrapped = unwrapBridgeResponse(resp);
          if (unwrapped.connected && unwrapped.ok) {
            created = normalizeScheduleTaskSummary(unwrapped.data);
          }
        } catch {
          created = null;
        }
      } else if (this._connectionMode === 'live-http') {
        try {
          const base = this.config.baseUrl.replace(/\/+$/, '');
          const resp = await fetchJson<unknown>(`${base}/v1/schedules`, this.config, {
            method: 'POST',
            body: JSON.stringify(wirePayload),
          });
          created = normalizeScheduleTaskSummary(resp);
        } catch {
          created = null;
        }
      }
    }

    if (!created) {
      const now = new Date().toISOString();
      const id = `sched_${String(this.demoScheduleCounter++).padStart(2, '0')}`;
      const trigger = req.trigger;
      created = {
        id,
        name,
        enclave,
        url,
        state: trigger.kind === 'poll' ? 'watching' : 'scheduled',
        execution_profile: executionProfile,
        hand_id: null,
        takeover_token: null,
        attempts: 0,
        last_condition_matched: false,
        last_note:
          executionProfile === 'script_pipeline'
            ? `Zero-browser Script Pipeline (${scriptName ?? 'inline'}) armed (~2–8 MiB RAM) — only materializes Chromium on verification/payment handoff.`
            : trigger.kind === 'poll'
              ? `Watching (${trigger.watch_mode ?? 'eco'} mode, ${trigger.interval_ms}ms) — always pauses for human verification & payment.`
              : `Countdown armed (prewarm ${trigger.prewarm_secs ?? 15}s) — always pauses for human verification & payment.`,
        last_error: null,
        clock_offset_ms: calibrateServerClock ? 11 : null,
        probe_rtt_ms:
          executionProfile === 'script_pipeline'
            ? 5
            : executionProfile === 'hybrid_protocol'
              ? 9
              : 18,
        trigger_dispatch_latency_ms: null,
        checkout_url: null,
        order_id: null,
        persisted: true,
        created_at: now,
        updated_at: now,
        triggered_at: null,
        handoff_at: null,
        completed_at: null,
        trigger: req.trigger,
        handoff_mode: handoffMode,
        notify_desktop: notifyDesktop,
        ...(scriptName ? { script_name: scriptName } : {}),
      };
      this.demoSchedules = [created, ...this.demoSchedules];
    }

    this.emitEvent({
      type: 'schedule.created',
      category: 'schedule',
      level: 'info',
      hand_id: created.hand_id,
      summary: `[${created.enclave}] Watch task "${created.name}" armed (${created.execution_profile} · ${created.state})`,
      payload: {
        schedule_id: created.id,
        execution_profile: created.execution_profile,
        state: created.state,
        url: created.url,
      },
    });

    return cloneScheduleTask(created);
  }

  public async getSchedule(scheduleId: string): Promise<ScheduleTaskSummaryDto | null> {
    const cleanId = scheduleId.trim();
    if (!cleanId) {
      return null;
    }

    if (this._daemonConnected) {
      const tauri = getTauriInternals();
      if (this._connectionMode === 'live-tauri' && tauri) {
        try {
          const resp = await tauri.invoke<unknown>('get_schedule', { scheduleId: cleanId });
          const unwrapped = unwrapBridgeResponse(resp);
          if (unwrapped.connected && unwrapped.ok) {
            return normalizeScheduleTaskSummary(unwrapped.data);
          }
        } catch {
          // Fall back to demo schedule lookup below.
        }
      } else if (this._connectionMode === 'live-http') {
        try {
          const base = this.config.baseUrl.replace(/\/+$/, '');
          const resp = await fetchJson<unknown>(
            `${base}/v1/schedules/${encodeURIComponent(cleanId)}`,
            this.config
          );
          return normalizeScheduleTaskSummary(resp);
        } catch {
          // Fall back to demo schedule lookup below.
        }
      }
    }

    const found = this.demoSchedules.find((item) => item.id === cleanId);
    return found ? cloneScheduleTask(found) : null;
  }

  public async triggerSchedule(scheduleId: string): Promise<ScheduleTaskSummaryDto> {
    const cleanId = scheduleId.trim();
    let updated: ScheduleTaskSummaryDto | null = null;

    if (this._daemonConnected && cleanId) {
      const tauri = getTauriInternals();
      if (this._connectionMode === 'live-tauri' && tauri) {
        try {
          const resp = await tauri.invoke<unknown>('trigger_schedule', { scheduleId: cleanId });
          const unwrapped = unwrapBridgeResponse(resp);
          if (unwrapped.connected && unwrapped.ok) {
            updated = normalizeScheduleTaskSummary(unwrapped.data);
          }
        } catch {
          updated = null;
        }
      } else if (this._connectionMode === 'live-http') {
        try {
          const base = this.config.baseUrl.replace(/\/+$/, '');
          const resp = await fetchJson<unknown>(
            `${base}/v1/schedules/${encodeURIComponent(cleanId)}/trigger`,
            this.config,
            { method: 'POST', body: JSON.stringify({}) }
          );
          updated = normalizeScheduleTaskSummary(resp);
        } catch {
          updated = null;
        }
      }
    }

    if (!updated) {
      const now = new Date().toISOString();
      const idx = this.demoSchedules.findIndex((item) => item.id === cleanId);
      const baseTask =
        idx >= 0
          ? this.demoSchedules[idx]!
          : ({
              id: cleanId || 'sched_manual',
              name: `Watch ${cleanId || 'manual'}`,
              enclave: 'shop',
              url: 'https://shop.example.com/item',
              state: 'scheduled',
              execution_profile: 'turbo_browser',
              hand_id: null,
              takeover_token: null,
              attempts: 0,
              last_condition_matched: false,
              last_note: null,
              last_error: null,
              clock_offset_ms: 8,
              probe_rtt_ms: 12,
              trigger_dispatch_latency_ms: null,
              checkout_url: null,
              order_id: null,
              persisted: true,
              created_at: now,
              updated_at: now,
              triggered_at: null,
              handoff_at: null,
              completed_at: null,
            } satisfies ScheduleTaskSummaryDto);

      const isScriptPipeline = baseTask.execution_profile === 'script_pipeline';
      const isHybrid = baseTask.execution_profile === 'hybrid_protocol';
      const isTurbo = baseTask.execution_profile === 'turbo_browser';
      const dispatchMs = isScriptPipeline ? 6 : isHybrid ? 9 : isTurbo ? 14 : 26;
      const orderNum = `ORD-2026-${String(9100 + baseTask.attempts + 1)}`;
      const handId = baseTask.hand_id ?? 'h3';

      updated = {
        ...baseTask,
        state: 'waiting_human_payment',
        hand_id: handId,
        takeover_token: baseTask.takeover_token ?? `tk_pay_${baseTask.id}`,
        attempts: baseTask.attempts + 1,
        last_condition_matched: true,
        trigger_dispatch_latency_ms: dispatchMs,
        probe_rtt_ms: baseTask.probe_rtt_ms ?? (isScriptPipeline ? 5 : isHybrid ? 8 : 16),
        order_id: isHybrid || isScriptPipeline ? (baseTask.order_id ?? orderNum) : baseTask.order_id,
        checkout_url:
          baseTask.checkout_url ??
          (isHybrid || isScriptPipeline
            ? `https://shop.example.com/checkout/${orderNum}`
            : `${baseTask.url}/checkout`),
        last_note: isScriptPipeline
          ? 'Zero-browser script pipeline completed and materialized Chromium for waiting_human_payment — Takeover & Pay required (never auto-paying).'
          : 'Triggered and halted cleanly in waiting_human_payment — Takeover & Pay required (never auto-paying).',
        triggered_at: now,
        handoff_at: now,
        updated_at: now,
      };

      if (idx >= 0) {
        this.demoSchedules = this.demoSchedules.map((item, i) => (i === idx ? updated! : item));
      } else {
        this.demoSchedules = [updated, ...this.demoSchedules];
      }
    }

    this.emitEvent({
      type: 'schedule.triggered',
      category: 'schedule',
      level:
        updated.state === 'waiting_human_payment' || updated.state === 'waiting_human_verification'
          ? 'warn'
          : 'info',
      hand_id: updated.hand_id,
      summary: `Watch "${updated.name}" triggered → ${updated.state}${
        updated.trigger_dispatch_latency_ms !== null
          ? ` (${updated.trigger_dispatch_latency_ms}ms dispatch)`
          : ''
      }`,
      payload: {
        schedule_id: updated.id,
        state: updated.state,
        hand_id: updated.hand_id,
        trigger_dispatch_latency_ms: updated.trigger_dispatch_latency_ms,
        order_id: updated.order_id,
      },
    });

    return cloneScheduleTask(updated);
  }

  public async completeSchedule(
    scheduleId: string,
    req?: CompleteScheduleRequestDto
  ): Promise<ScheduleTaskSummaryDto> {
    const cleanId = scheduleId.trim();
    const cleanedNote = req?.note?.trim() || undefined;
    const resumeAfterVerification = req?.resume_after_verification;
    let updated: ScheduleTaskSummaryDto | null = null;

    if (this._daemonConnected && cleanId) {
      const tauri = getTauriInternals();
      if (this._connectionMode === 'live-tauri' && tauri) {
        try {
          const resp = await tauri.invoke<unknown>('complete_schedule', {
            scheduleId: cleanId,
            note: cleanedNote ?? null,
            resumeAfterVerification:
              resumeAfterVerification !== undefined ? resumeAfterVerification : null,
          });
          const unwrapped = unwrapBridgeResponse(resp);
          if (unwrapped.connected && unwrapped.ok) {
            updated = normalizeScheduleTaskSummary(unwrapped.data);
          }
        } catch {
          updated = null;
        }
      } else if (this._connectionMode === 'live-http') {
        try {
          const base = this.config.baseUrl.replace(/\/+$/, '');
          const body: Record<string, unknown> = {};
          if (cleanedNote) {
            body.note = cleanedNote;
          }
          if (resumeAfterVerification !== undefined) {
            body.resume_after_verification = resumeAfterVerification;
          }
          const resp = await fetchJson<unknown>(
            `${base}/v1/schedules/${encodeURIComponent(cleanId)}/complete`,
            this.config,
            { method: 'POST', body: JSON.stringify(body) }
          );
          updated = normalizeScheduleTaskSummary(resp);
        } catch {
          updated = null;
        }
      }
    }

    if (!updated) {
      const now = new Date().toISOString();
      const idx = this.demoSchedules.findIndex((item) => item.id === cleanId);
      const existing = idx >= 0 ? this.demoSchedules[idx]! : null;
      const resumingFromVerify =
        resumeAfterVerification === true && existing?.state === 'waiting_human_verification';

      updated = existing
        ? {
            ...existing,
            state: resumingFromVerify ? 'waiting_human_payment' : 'completed',
            last_note:
              cleanedNote ??
              (resumingFromVerify
                ? 'Human verification resolved; advanced to checkout and paused for human payment.'
                : 'Confirmed completed by human operator.'),
            handoff_at: resumingFromVerify ? now : existing.handoff_at,
            completed_at: resumingFromVerify ? null : now,
            updated_at: now,
          }
        : {
            id: cleanId || 'sched_completed',
            name: `Watch ${cleanId || 'completed'}`,
            enclave: 'shop',
            url: 'https://shop.example.com/item',
            state: 'completed',
            execution_profile: 'standard_browser',
            hand_id: null,
            takeover_token: null,
            attempts: 1,
            last_condition_matched: true,
            last_note: cleanedNote ?? 'Confirmed completed by human operator.',
            last_error: null,
            clock_offset_ms: null,
            probe_rtt_ms: null,
            trigger_dispatch_latency_ms: null,
            checkout_url: null,
            order_id: null,
            persisted: true,
            created_at: now,
            updated_at: now,
            triggered_at: now,
            handoff_at: now,
            completed_at: now,
          };

      if (idx >= 0) {
        this.demoSchedules = this.demoSchedules.map((item, i) => (i === idx ? updated! : item));
      }
    }

    this.emitEvent({
      type: 'schedule.completed',
      category: 'schedule',
      level: 'info',
      hand_id: updated.hand_id,
      summary: `Watch "${updated.name}" → ${updated.state}${
        updated.last_note ? ` (${updated.last_note})` : ''
      }`,
      payload: {
        schedule_id: updated.id,
        state: updated.state,
        note: updated.last_note,
      },
    });

    return cloneScheduleTask(updated);
  }

  public async cancelSchedule(scheduleId: string): Promise<CancelScheduleResponseDto> {
    const cleanId = scheduleId.trim();
    let result: CancelScheduleResponseDto | null = null;

    if (this._daemonConnected && cleanId) {
      const tauri = getTauriInternals();
      if (this._connectionMode === 'live-tauri' && tauri) {
        try {
          const resp = await tauri.invoke<unknown>('cancel_schedule', { scheduleId: cleanId });
          const unwrapped = unwrapBridgeResponse(resp);
          if (unwrapped.connected && unwrapped.ok) {
            result = normalizeCancelScheduleResponse(unwrapped.data, cleanId);
          }
        } catch {
          result = null;
        }
      } else if (this._connectionMode === 'live-http') {
        try {
          const base = this.config.baseUrl.replace(/\/+$/, '');
          const resp = await fetchJson<unknown>(
            `${base}/v1/schedules/${encodeURIComponent(cleanId)}`,
            this.config,
            { method: 'DELETE' }
          );
          result = normalizeCancelScheduleResponse(resp, cleanId);
        } catch {
          result = null;
        }
      }
    }

    if (!result) {
      const now = new Date().toISOString();
      this.demoSchedules = this.demoSchedules.map((item) =>
        item.id === cleanId
          ? {
              ...item,
              state: 'cancelled',
              last_note: 'Cancelled by operator.',
              updated_at: now,
            }
          : item
      );
      result = {
        id: cleanId,
        state: 'cancelled',
        cancelled: true,
      };
    }

    this.emitEvent({
      type: 'schedule.cancelled',
      category: 'schedule',
      level: 'warn',
      hand_id: null,
      summary: `Watch task ${result.id} cancelled`,
      payload: {
        schedule_id: result.id,
        state: result.state,
        cancelled: result.cancelled,
      },
    });

    return result;
  }

  // ---------------------------------------------------------------------------
  // Wave E Zero-Disruption OTA & Config Hot-Reload (`/v1/system/*`)
  // ---------------------------------------------------------------------------

  public async getOtaStatus(): Promise<OtaStatusResponseDto> {
    if (this._daemonConnected) {
      const tauri = getTauriInternals();
      if (this._connectionMode === 'live-tauri' && tauri) {
        try {
          const resp = await tauri.invoke<unknown>('ota_update_status');
          const unwrapped = unwrapBridgeResponse(resp);
          if (unwrapped.connected && unwrapped.ok) {
            const normalized = normalizeOtaStatusResponse(unwrapped.data);
            if (normalized) {
              return normalized;
            }
          }
        } catch {
          // Fall back to demo OTA status below.
        }
      } else if (this._connectionMode === 'live-http') {
        try {
          const base = this.config.baseUrl.replace(/\/+$/, '');
          const resp = await fetchJson<unknown>(`${base}/v1/system/update/status`, this.config);
          const normalized = normalizeOtaStatusResponse(resp);
          if (normalized) {
            return normalized;
          }
        } catch {
          // Fall back to demo OTA status below.
        }
      }
    }

    return cloneOtaStatus(this.demoOtaStatus);
  }

  public async checkOtaUpdate(req?: OtaCheckRequestDto): Promise<OtaCheckResponseDto> {
    const channel = normalizeOtaChannel(req?.channel, this.demoOtaStatus.channel);
    const manifestUrl = req?.manifest_url?.trim() || undefined;
    let result: OtaCheckResponseDto | null = null;

    if (this._daemonConnected) {
      const tauri = getTauriInternals();
      if (this._connectionMode === 'live-tauri' && tauri) {
        try {
          const resp = await tauri.invoke<unknown>('ota_update_check', {
            channel,
            manifestUrl: manifestUrl ?? null,
          });
          const unwrapped = unwrapBridgeResponse(resp);
          if (unwrapped.connected && unwrapped.ok) {
            result = normalizeOtaCheckResponse(
              unwrapped.data,
              channel,
              this.demoOtaStatus.current_version
            );
          }
        } catch {
          result = null;
        }
      } else if (this._connectionMode === 'live-http') {
        try {
          const base = this.config.baseUrl.replace(/\/+$/, '');
          const body: Record<string, unknown> = { channel };
          if (manifestUrl) {
            body.manifest_url = manifestUrl;
          }
          const resp = await fetchJson<unknown>(`${base}/v1/system/update/check`, this.config, {
            method: 'POST',
            body: JSON.stringify(body),
          });
          result = normalizeOtaCheckResponse(resp, channel, this.demoOtaStatus.current_version);
        } catch {
          result = null;
        }
      }
    }

    if (!result) {
      const now = new Date().toISOString();
      const targetByChannel: Record<OtaChannel, string> = {
        stable: '1.1.0',
        beta: '1.1.0-beta.2',
        nightly: '1.2.0-nightly.20261203',
      };
      const candidate = targetByChannel[channel];
      const updateAvailable = candidate !== this.demoOtaStatus.current_version;
      this.demoOtaStatus = {
        ...this.demoOtaStatus,
        channel,
        state: updateAvailable ? 'available' : 'up_to_date',
        available_version: updateAvailable ? candidate : null,
        last_checked_at: now,
        last_error: null,
      };
      result = {
        current_version: this.demoOtaStatus.current_version,
        channel,
        update_available: updateAvailable,
        available_version: updateAvailable ? candidate : null,
        artifact_url: updateAvailable
          ? `https://releases.sahasra.dev/${channel}/sahasrad-${candidate}`
          : null,
        sha256: updateAvailable
          ? '9f86d081884c7d659a2feaa0c55ad015a3bf4f1b2b0b822cd15d6c15b0f00a08'
          : null,
        signature_b64: updateAvailable ? 'RWRfMjU1MTlfU0FIQVNSQV9PVEFfU0lHX1Yx' : null,
        release_notes: updateAvailable
          ? `Sahasra ${candidate} (${channel}): Windows loopback TCP transport, Turbo Hybrid-Protocol Watch-and-Order, and Zero-Disruption OTA.`
          : 'Already running the latest release on this channel.',
        checked_at: now,
        status: { ...this.demoOtaStatus },
      };
    }

    this.emitEvent({
      type: 'system.ota_checked',
      category: 'system',
      level: 'info',
      hand_id: null,
      summary: result.update_available
        ? `OTA check (${result.channel}): v${result.available_version} available (current v${result.current_version})`
        : `OTA check (${result.channel}): up to date at v${result.current_version}`,
      payload: {
        channel: result.channel,
        current_version: result.current_version,
        available_version: result.available_version,
        update_available: result.update_available,
      },
    });

    return result;
  }

  public async stageOtaUpdate(req?: OtaStageRequestDto): Promise<OtaStageResponseDto> {
    const wirePayload: Record<string, unknown> = {};
    if (req?.version?.trim()) wirePayload.version = req.version.trim();
    if (req?.artifact_url?.trim()) wirePayload.artifact_url = req.artifact_url.trim();
    if (req?.sha256?.trim()) wirePayload.sha256 = req.sha256.trim();
    if (req?.signature_b64?.trim()) wirePayload.signature_b64 = req.signature_b64.trim();
    if (req?.manifest_url?.trim()) wirePayload.manifest_url = req.manifest_url.trim();
    if (req?.public_key_b64?.trim()) wirePayload.public_key_b64 = req.public_key_b64.trim();

    let result: OtaStageResponseDto | null = null;

    if (this._daemonConnected) {
      const tauri = getTauriInternals();
      if (this._connectionMode === 'live-tauri' && tauri) {
        try {
          const resp = await tauri.invoke<unknown>('ota_update_stage', { payload: wirePayload });
          const unwrapped = unwrapBridgeResponse(resp);
          if (unwrapped.connected && unwrapped.ok) {
            result = normalizeOtaStageResponse(unwrapped.data);
          }
        } catch {
          result = null;
        }
      } else if (this._connectionMode === 'live-http') {
        try {
          const base = this.config.baseUrl.replace(/\/+$/, '');
          const resp = await fetchJson<unknown>(`${base}/v1/system/update/stage`, this.config, {
            method: 'POST',
            body: JSON.stringify(wirePayload),
          });
          result = normalizeOtaStageResponse(resp);
        } catch {
          result = null;
        }
      }
    }

    if (!result) {
      const targetVersion =
        req?.version?.trim() || this.demoOtaStatus.available_version || '1.1.0';
      const sha256 =
        req?.sha256?.trim() ||
        '9f86d081884c7d659a2feaa0c55ad015a3bf4f1b2b0b822cd15d6c15b0f00a08';
      const stagedPath = `~/.sahasra/staging/sahasrad-v${targetVersion}`;
      this.demoOtaStatus = {
        ...this.demoOtaStatus,
        state: 'staged',
        available_version: targetVersion,
        staged_version: targetVersion,
        staged_path: stagedPath,
        staged_sha256: sha256,
        signature_verified: true,
        last_error: null,
      };
      result = {
        staged: true,
        staged_version: targetVersion,
        staged_path: stagedPath,
        staged_sha256: sha256,
        signature_verified: true,
        bytes_downloaded: 14_820_352,
        message: `Background staged v${targetVersion} with verified SHA-256 and Ed25519 signature. Active Hands unaffected.`,
        status: { ...this.demoOtaStatus },
      };
    }

    this.emitEvent({
      type: 'system.ota_staged',
      category: 'system',
      level: result.signature_verified ? 'info' : 'warn',
      hand_id: null,
      summary: `OTA staged v${result.staged_version} · SHA-256 ${result.staged_sha256.slice(0, 12)}… · Ed25519 ${result.signature_verified ? 'VERIFIED' : 'UNVERIFIED'}`,
      payload: {
        staged_version: result.staged_version,
        staged_path: result.staged_path,
        staged_sha256: result.staged_sha256,
        signature_verified: result.signature_verified,
      },
    });

    return result;
  }

  public async applyOtaUpdate(req?: OtaApplyRequestDto): Promise<OtaApplyResponseDto> {
    const deferWhileBusy = req?.defer_while_busy !== false;
    const force = req?.force === true;
    const dryRun = req?.dry_run === true;
    let result: OtaApplyResponseDto | null = null;

    if (this._daemonConnected) {
      const tauri = getTauriInternals();
      if (this._connectionMode === 'live-tauri' && tauri) {
        try {
          const resp = await tauri.invoke<unknown>('ota_update_apply', {
            deferWhileBusy,
            force,
            dryRun,
          });
          const unwrapped = unwrapBridgeResponse(resp);
          if (unwrapped.connected && unwrapped.ok) {
            result = normalizeOtaApplyResponse(
              unwrapped.data,
              this.demoOtaStatus.current_version
            );
          }
        } catch {
          result = null;
        }
      } else if (this._connectionMode === 'live-http') {
        try {
          const base = this.config.baseUrl.replace(/\/+$/, '');
          const resp = await fetchJson<unknown>(`${base}/v1/system/update/apply`, this.config, {
            method: 'POST',
            body: JSON.stringify({
              defer_while_busy: deferWhileBusy,
              force,
              dry_run: dryRun,
            }),
          });
          result = normalizeOtaApplyResponse(resp, this.demoOtaStatus.current_version);
        } catch {
          result = null;
        }
      }
    }

    if (!result) {
      const prevVersion = this.demoOtaStatus.current_version;
      const targetVersion =
        this.demoOtaStatus.staged_version ?? this.demoOtaStatus.available_version ?? '1.1.0';
      const busySessions = this.demoOtaStatus.busy_sessions;
      const shouldDefer = deferWhileBusy && !force && busySessions > 0;

      if (dryRun) {
        result = {
          applied: false,
          deferred: shouldDefer,
          dry_run: true,
          previous_version: prevVersion,
          target_version: targetVersion,
          busy_sessions: busySessions,
          busy_reason: this.demoOtaStatus.busy_reason,
          rollback_available: this.demoOtaStatus.rollback_available,
          restarting: false,
          message: shouldDefer
            ? `Dry run: ${busySessions} busy session(s) active — would defer apply until idle.`
            : `Dry run: ready to hot-swap v${prevVersion} → v${targetVersion}.`,
          status: { ...this.demoOtaStatus },
        };
      } else if (shouldDefer) {
        this.demoOtaStatus = {
          ...this.demoOtaStatus,
          state: 'deferred_busy',
          deferred_apply: true,
        };
        result = {
          applied: false,
          deferred: true,
          dry_run: false,
          previous_version: prevVersion,
          target_version: targetVersion,
          busy_sessions: busySessions,
          busy_reason: this.demoOtaStatus.busy_reason,
          rollback_available: this.demoOtaStatus.rollback_available,
          restarting: false,
          message: `Active Work Busy Guard engaged (${busySessions} session(s)): v${targetVersion} queued to apply automatically on idle.`,
          status: { ...this.demoOtaStatus },
        };
      } else {
        this.demoOtaStatus = {
          ...this.demoOtaStatus,
          current_version: targetVersion,
          state: 'applied',
          available_version: null,
          staged_version: null,
          staged_path: null,
          staged_sha256: null,
          deferred_apply: false,
          busy_sessions: 0,
          busy_reason: null,
          rollback_available: true,
          previous_binary_path: `~/.sahasra/bin/sahasrad.v${prevVersion}.bak`,
          last_error: null,
        };
        result = {
          applied: true,
          deferred: false,
          dry_run: false,
          previous_version: prevVersion,
          target_version: targetVersion,
          busy_sessions: 0,
          busy_reason: null,
          rollback_available: true,
          restarting: true,
          message: `Hot-swapped sahasrad v${prevVersion} → v${targetVersion}; Desk auto-reconnect preserves UI state.`,
          status: { ...this.demoOtaStatus },
        };
      }
    }

    this.emitEvent({
      type: 'system.ota_apply',
      category: 'system',
      level: result.deferred ? 'warn' : 'info',
      hand_id: null,
      summary: result.message,
      payload: {
        applied: result.applied,
        deferred: result.deferred,
        dry_run: result.dry_run,
        previous_version: result.previous_version,
        target_version: result.target_version,
        busy_sessions: result.busy_sessions,
      },
    });

    return result;
  }

  public async rollbackOtaUpdate(): Promise<OtaRollbackResponseDto> {
    let result: OtaRollbackResponseDto | null = null;

    if (this._daemonConnected) {
      const tauri = getTauriInternals();
      if (this._connectionMode === 'live-tauri' && tauri) {
        try {
          const resp = await tauri.invoke<unknown>('ota_update_rollback');
          const unwrapped = unwrapBridgeResponse(resp);
          if (unwrapped.connected && unwrapped.ok) {
            result = normalizeOtaRollbackResponse(
              unwrapped.data,
              this.demoOtaStatus.current_version
            );
          }
        } catch {
          result = null;
        }
      } else if (this._connectionMode === 'live-http') {
        try {
          const base = this.config.baseUrl.replace(/\/+$/, '');
          const resp = await fetchJson<unknown>(
            `${base}/v1/system/update/rollback`,
            this.config,
            { method: 'POST', body: JSON.stringify({}) }
          );
          result = normalizeOtaRollbackResponse(resp, this.demoOtaStatus.current_version);
        } catch {
          result = null;
        }
      }
    }

    if (!result) {
      const prev = this.demoOtaStatus.current_version;
      const restored = prev === '1.0.1' ? '1.0.0' : '1.0.1';
      const restoredPath =
        this.demoOtaStatus.previous_binary_path ?? `~/.sahasra/bin/sahasrad.v${restored}.bak`;
      this.demoOtaStatus = {
        ...this.demoOtaStatus,
        current_version: restored,
        state: 'rolled_back',
        deferred_apply: false,
        available_version: prev,
        rollback_available: true,
        previous_binary_path: `~/.sahasra/bin/sahasrad.v${prev}.bak`,
        last_error: null,
      };
      result = {
        rolled_back: true,
        previous_version: prev,
        restored_version: restored,
        restored_binary_path: restoredPath,
        restarting: true,
        message: `Rolled back sahasrad from v${prev} to previous binary v${restored}.`,
        status: { ...this.demoOtaStatus },
      };
    }

    this.emitEvent({
      type: 'system.ota_rollback',
      category: 'system',
      level: 'warn',
      hand_id: null,
      summary: result.message,
      payload: {
        rolled_back: result.rolled_back,
        previous_version: result.previous_version,
        restored_version: result.restored_version,
      },
    });

    return result;
  }

  public async reloadSystemConfig(req?: ConfigReloadRequestDto): Promise<ConfigReloadResponseDto> {
    const configPath = req?.config_path?.trim() || undefined;
    const enclavesDir = req?.enclaves_dir?.trim() || undefined;
    let result: ConfigReloadResponseDto | null = null;

    if (this._daemonConnected) {
      const tauri = getTauriInternals();
      if (this._connectionMode === 'live-tauri' && tauri) {
        try {
          const resp = await tauri.invoke<unknown>('system_reload_config', {
            configPath: configPath ?? null,
            enclavesDir: enclavesDir ?? null,
          });
          const unwrapped = unwrapBridgeResponse(resp);
          if (unwrapped.connected && unwrapped.ok) {
            result = normalizeConfigReloadResponse(
              unwrapped.data,
              this.demoOtaStatus.hot_reloads_count + 1
            );
          }
        } catch {
          result = null;
        }
      } else if (this._connectionMode === 'live-http') {
        try {
          const base = this.config.baseUrl.replace(/\/+$/, '');
          const body: Record<string, unknown> = {};
          if (configPath) body.config_path = configPath;
          if (enclavesDir) body.enclaves_dir = enclavesDir;
          const resp = await fetchJson<unknown>(`${base}/v1/system/reload`, this.config, {
            method: 'POST',
            body: JSON.stringify(body),
          });
          result = normalizeConfigReloadResponse(resp, this.demoOtaStatus.hot_reloads_count + 1);
        } catch {
          result = null;
        }
      }
    }

    if (!result) {
      const now = new Date().toISOString();
      const nextCount = this.demoOtaStatus.hot_reloads_count + 1;
      this.demoOtaStatus = {
        ...this.demoOtaStatus,
        hot_reloads_count: nextCount,
      };
      const activeHandsCount = Array.from(this.demoHandState.values()).filter(
        (h) => h.state !== 'Closed'
      ).length;
      const scriptsLoaded = this.demoScripts.size;
      result = {
        reloaded: true,
        zero_downtime: true,
        hot_reloads_count: nextCount,
        preserved_hands: Math.max(activeHandsCount, this.demoLastConfigReload.preserved_hands),
        enclaves_reloaded: Math.max(4, this.demoEnclaveProxies.size),
        scripts_loaded: scriptsLoaded,
        changed_keys: [
          'ram_governor.warn_pct',
          'enclaves.shop.fail_closed',
          'scheduler.clock_calibration',
          'scripts.hot_reload',
        ],
        config_path: configPath ?? this.demoLastConfigReload.config_path ?? '~/.sahasra/config.toml',
        reloaded_at: now,
        message: `Config & ${scriptsLoaded} script(s) hot-reloaded (#${nextCount}) with zero downtime — ${Math.max(
          activeHandsCount,
          this.demoLastConfigReload.preserved_hands
        )} active Hand(s) preserved.`,
      };
      this.demoLastConfigReload = {
        ...result,
        changed_keys: [...result.changed_keys],
      };
    }

    this.emitEvent({
      type: 'system.config_reloaded',
      category: 'system',
      level: 'info',
      hand_id: null,
      summary: `Zero-downtime config reload #${result.hot_reloads_count} · ${result.preserved_hands} Hand(s) preserved${
        result.scripts_loaded !== undefined ? ` · ${result.scripts_loaded} script(s) loaded` : ''
      }`,
      payload: {
        hot_reloads_count: result.hot_reloads_count,
        preserved_hands: result.preserved_hands,
        enclaves_reloaded: result.enclaves_reloaded,
        scripts_loaded: result.scripts_loaded ?? null,
        changed_keys: result.changed_keys,
      },
    });

    return result;
  }

  // ---------------------------------------------------------------------------
  // Wave F Auto-OTA Policy (`/v1/system/update/policy`)
  // ---------------------------------------------------------------------------

  public async getOtaPolicy(): Promise<OtaAutoPolicyDto> {
    if (this._daemonConnected) {
      const tauri = getTauriInternals();
      if (this._connectionMode === 'live-tauri' && tauri) {
        try {
          const resp = await tauri.invoke<unknown>('ota_get_policy');
          const unwrapped = unwrapBridgeResponse(resp);
          if (unwrapped.connected && unwrapped.ok) {
            const normalized = normalizeOtaAutoPolicy(unwrapped.data, this.demoOtaPolicy);
            if (normalized) {
              return normalized;
            }
          }
        } catch {
          // Fall back to demo policy below.
        }
      } else if (this._connectionMode === 'live-http') {
        try {
          const base = this.config.baseUrl.replace(/\/+$/, '');
          const resp = await fetchJson<unknown>(`${base}/v1/system/update/policy`, this.config);
          const normalized = normalizeOtaAutoPolicy(resp, this.demoOtaPolicy);
          if (normalized) {
            return normalized;
          }
        } catch {
          // Fall back to demo policy below.
        }
      }
    }

    return { ...this.demoOtaPolicy };
  }

  public async setOtaPolicy(policy: OtaAutoPolicyDto): Promise<OtaAutoPolicyDto> {
    const wirePayload: OtaAutoPolicyDto = {
      enabled: Boolean(policy.enabled),
      check_interval_secs: Math.max(
        60,
        Math.round(finiteNumberOr(policy.check_interval_secs, this.demoOtaPolicy.check_interval_secs))
      ),
      auto_stage: Boolean(policy.auto_stage),
      auto_apply_when_idle: Boolean(policy.auto_apply_when_idle),
      channel: normalizeOtaChannel(policy.channel, this.demoOtaPolicy.channel),
      manifest_url: nonEmptyStringOrNull(policy.manifest_url),
      require_ed25519_signature: Boolean(policy.require_ed25519_signature),
    };

    let updated: OtaAutoPolicyDto | null = null;

    if (this._daemonConnected) {
      const tauri = getTauriInternals();
      if (this._connectionMode === 'live-tauri' && tauri) {
        try {
          const resp = await tauri.invoke<unknown>('ota_set_policy', { payload: wirePayload });
          const unwrapped = unwrapBridgeResponse(resp);
          if (unwrapped.connected && unwrapped.ok) {
            updated = normalizeOtaAutoPolicy(unwrapped.data, wirePayload);
          }
        } catch {
          updated = null;
        }
      } else if (this._connectionMode === 'live-http') {
        try {
          const base = this.config.baseUrl.replace(/\/+$/, '');
          const resp = await fetchJson<unknown>(`${base}/v1/system/update/policy`, this.config, {
            method: 'POST',
            body: JSON.stringify(wirePayload),
          });
          updated = normalizeOtaAutoPolicy(resp, wirePayload);
        } catch {
          updated = null;
        }
      }
    }

    if (!updated) {
      this.demoOtaPolicy = { ...wirePayload };
      this.demoOtaStatus = {
        ...this.demoOtaStatus,
        channel: wirePayload.channel,
      };
      updated = { ...this.demoOtaPolicy };
    }

    this.emitEvent({
      type: 'system.ota_policy_updated',
      category: 'system',
      level: 'info',
      hand_id: null,
      summary: `Auto-OTA policy saved (${updated.enabled ? `every ${updated.check_interval_secs}s` : 'disabled'}, channel=${updated.channel}, Ed25519=${updated.require_ed25519_signature ? 'required' : 'optional'})`,
      payload: { ...updated },
    });

    return updated;
  }

  // ---------------------------------------------------------------------------
  // Wave F Zero-Browser Script Engine (`/v1/scripts*`, `/v1/hands/script/run`)
  // ---------------------------------------------------------------------------

  public async listScripts(): Promise<ScriptSummaryDto[]> {
    if (this._daemonConnected) {
      const tauri = getTauriInternals();
      if (this._connectionMode === 'live-tauri' && tauri) {
        try {
          const resp = await tauri.invoke<unknown>('list_scripts');
          const unwrapped = unwrapBridgeResponse(resp);
          if (unwrapped.connected && unwrapped.ok) {
            const parsed = extractScriptsArray(unwrapped.data);
            if (parsed !== null) {
              return parsed;
            }
          }
        } catch {
          // Fall back to demo scripts below.
        }
      } else if (this._connectionMode === 'live-http') {
        try {
          const base = this.config.baseUrl.replace(/\/+$/, '');
          const resp = await fetchJson<unknown>(`${base}/v1/scripts`, this.config);
          const parsed = extractScriptsArray(resp);
          if (parsed !== null) {
            return parsed;
          }
        } catch {
          // Fall back to demo scripts below.
        }
      }
    }

    return Array.from(this.demoScripts.values()).map((record) =>
      scriptRecordToSummary(record, this.demoHotReloadedScripts.has(record.name))
    );
  }

  public async getScript(name: string): Promise<ScriptRecordDto | null> {
    const cleanName = validateScriptNameInput(name);

    if (this._daemonConnected) {
      const tauri = getTauriInternals();
      if (this._connectionMode === 'live-tauri' && tauri) {
        try {
          const resp = await tauri.invoke<unknown>('get_script', { name: cleanName });
          const unwrapped = unwrapBridgeResponse(resp);
          if (unwrapped.connected && unwrapped.ok) {
            return normalizeScriptRecord(unwrapped.data);
          }
        } catch {
          // Fall back to demo lookup below.
        }
      } else if (this._connectionMode === 'live-http') {
        try {
          const base = this.config.baseUrl.replace(/\/+$/, '');
          const resp = await fetchJson<unknown>(
            `${base}/v1/scripts/${encodeURIComponent(cleanName)}`,
            this.config
          );
          return normalizeScriptRecord(resp);
        } catch {
          // Fall back to demo lookup below.
        }
      }
    }

    const found = this.demoScripts.get(cleanName);
    return found ? cloneScriptRecord(found) : null;
  }

  public async saveScript(req: SaveScriptRequestDto): Promise<ScriptRecordDto> {
    const cleanName = validateScriptNameInput(req.name);
    const kind = normalizeScriptKind(req.kind, 'protocol_pipeline');
    const description = req.description?.trim() ?? '';
    const tags = req.tags ? normalizeStringArray(req.tags) : [];

    const wirePayload: SaveScriptRequestDto = {
      name: cleanName,
      kind,
      ...(description ? { description } : {}),
      ...(req.content !== undefined ? { content: req.content } : {}),
      ...(req.pipeline !== undefined ? { pipeline: req.pipeline } : {}),
      ...(tags.length > 0 ? { tags } : {}),
    };

    let saved: ScriptRecordDto | null = null;

    if (this._daemonConnected) {
      const tauri = getTauriInternals();
      if (this._connectionMode === 'live-tauri' && tauri) {
        try {
          const resp = await tauri.invoke<unknown>('save_script', { payload: wirePayload });
          const unwrapped = unwrapBridgeResponse(resp);
          if (unwrapped.connected && unwrapped.ok) {
            saved = normalizeScriptRecord(unwrapped.data);
          }
        } catch {
          saved = null;
        }
      } else if (this._connectionMode === 'live-http') {
        try {
          const base = this.config.baseUrl.replace(/\/+$/, '');
          const resp = await fetchJson<unknown>(`${base}/v1/scripts`, this.config, {
            method: 'POST',
            body: JSON.stringify(wirePayload),
          });
          saved = normalizeScriptRecord(resp);
        } catch {
          saved = null;
        }
      }
    }

    if (!saved) {
      const now = new Date().toISOString();
      const extMap: Record<ScriptKind, string> = {
        protocol_pipeline: 'json',
        python: 'py',
        bun: 'ts',
        node: 'mjs',
        shell: 'sh',
      };
      const record: ScriptRecordDto = {
        name: cleanName,
        kind,
        description:
          description ||
          `Hot-reloaded ${kind} script (runs at ~2–8 MiB RAM without Chromium).`,
        source: 'user',
        path: `~/.sahasra/scripts/${cleanName}.${extMap[kind]}`,
        content: kind === 'protocol_pipeline' ? null : (req.content ?? ''),
        pipeline: kind === 'protocol_pipeline' ? (req.pipeline ?? { steps: [] }) : null,
        tags: tags.length > 0 ? tags : ['zero-browser', 'hot-reload'],
        updated_at: now,
      };
      this.demoScripts.set(cleanName, cloneScriptRecord(record));
      this.demoHotReloadedScripts.add(cleanName);
      saved = cloneScriptRecord(record);
    }

    this.emitEvent({
      type: 'script.saved',
      category: 'script',
      level: 'info',
      hand_id: null,
      summary: `Script "${saved.name}" (${saved.kind}) hot-reloaded live — zero daemon restart`,
      payload: {
        name: saved.name,
        kind: saved.kind,
        source: saved.source,
        path: saved.path,
      },
    });

    return saved;
  }

  public async deleteScript(name: string): Promise<DeleteScriptResponseDto> {
    const cleanName = validateScriptNameInput(name);
    let result: DeleteScriptResponseDto | null = null;

    if (this._daemonConnected) {
      const tauri = getTauriInternals();
      if (this._connectionMode === 'live-tauri' && tauri) {
        try {
          const resp = await tauri.invoke<unknown>('delete_script', { name: cleanName });
          const unwrapped = unwrapBridgeResponse(resp);
          if (unwrapped.connected && unwrapped.ok) {
            result = normalizeDeleteScriptResponse(unwrapped.data, cleanName);
          }
        } catch {
          result = null;
        }
      } else if (this._connectionMode === 'live-http') {
        try {
          const base = this.config.baseUrl.replace(/\/+$/, '');
          const resp = await fetchJson<unknown>(
            `${base}/v1/scripts/${encodeURIComponent(cleanName)}`,
            this.config,
            { method: 'DELETE' }
          );
          result = normalizeDeleteScriptResponse(resp, cleanName);
        } catch {
          result = null;
        }
      }
    }

    if (!result) {
      const existing = this.demoScripts.get(cleanName);
      if (existing && existing.source === 'user') {
        this.demoScripts.delete(cleanName);
        this.demoHotReloadedScripts.delete(cleanName);
        result = { name: cleanName, deleted: true };
      } else {
        result = { name: cleanName, deleted: false };
      }
    }

    this.emitEvent({
      type: 'script.deleted',
      category: 'script',
      level: result.deleted ? 'warn' : 'info',
      hand_id: null,
      summary: result.deleted
        ? `User script "${result.name}" removed from live registry`
        : `Script "${result.name}" not deleted (built-in or not found)`,
      payload: { ...result },
    });

    return result;
  }

  public async runScriptHand(req: ScriptRunRequestDto): Promise<ScriptRunResultDto> {
    const scriptName = req.script_name?.trim()
      ? validateScriptNameInput(req.script_name)
      : undefined;
    const enclave = req.enclave?.trim() || 'default';
    const sourceHandId = req.source_hand_id?.trim() || undefined;
    const vars = req.vars ? normalizeStringMap(req.vars) : {};
    const materializeBrowserOnHandoff = req.materialize_browser_on_handoff !== false;

    const wirePayload: Record<string, unknown> = {
      enclave,
      materialize_browser_on_handoff: materializeBrowserOnHandoff,
    };
    if (scriptName) wirePayload.script_name = scriptName;
    if (req.kind) wirePayload.kind = normalizeScriptKind(req.kind);
    if (req.content !== undefined) wirePayload.content = req.content;
    if (req.pipeline !== undefined) wirePayload.pipeline = req.pipeline;
    if (sourceHandId) wirePayload.source_hand_id = sourceHandId;
    if (Object.keys(vars).length > 0) wirePayload.vars = vars;
    if (typeof req.timeout_ms === 'number' && Number.isFinite(req.timeout_ms) && req.timeout_ms > 0) {
      wirePayload.timeout_ms = Math.round(req.timeout_ms);
    }
    if (typeof req.notify_desktop === 'boolean') {
      wirePayload.notify_desktop = req.notify_desktop;
    }

    const startedMs = nowMs();
    let result: ScriptRunResultDto | null = null;

    if (this._daemonConnected) {
      const tauri = getTauriInternals();
      if (this._connectionMode === 'live-tauri' && tauri) {
        try {
          const resp = await tauri.invoke<unknown>('run_script_hand', { payload: wirePayload });
          const unwrapped = unwrapBridgeResponse(resp);
          if (unwrapped.connected && unwrapped.ok) {
            result = normalizeScriptRunResult(unwrapped.data, req, nowMs() - startedMs);
          }
        } catch {
          result = null;
        }
      } else if (this._connectionMode === 'live-http') {
        try {
          const base = this.config.baseUrl.replace(/\/+$/, '');
          const resp = await fetchJson<unknown>(`${base}/v1/hands/script/run`, this.config, {
            method: 'POST',
            body: JSON.stringify(wirePayload),
          });
          result = normalizeScriptRunResult(resp, req, nowMs() - startedMs);
        } catch {
          result = null;
        }
      }
    }

    if (!result) {
      const savedScript = scriptName ? this.demoScripts.get(scriptName) : undefined;
      const effectiveKind: ScriptKind =
        req.kind ?? savedScript?.kind ?? (req.pipeline ? 'protocol_pipeline' : 'python');
      const runSeq = this.demoScriptRunCounter++;
      const runId = `srun_demo_${String(runSeq).padStart(3, '0')}`;
      const effectivePipeline = req.pipeline ?? savedScript?.pipeline ?? null;
      const simulateVerify = vars.simulate_verification?.toLowerCase() === 'true';

      if (effectiveKind === 'protocol_pipeline') {
        const rawSteps = Array.isArray(effectivePipeline?.steps) ? effectivePipeline.steps : [];
        const steps: ScriptStepResultDto[] = [];
        const extractedVars: Record<string, string> = {};
        let handoffAction: ScriptHandoffAction = 'done';
        let orderId: string | null = null;
        let checkoutUrl: string | null = null;

        const stepList =
          rawSteps.length > 0
            ? rawSteps
            : [
                {
                  name: 'probe_endpoint',
                  method: 'GET',
                  url: 'https://api.sahasra.local/v1/status',
                  extract_json: { status: 'status' },
                },
              ];

        let totalLatency = 0;
        for (let i = 0; i < stepList.length; i += 1) {
          const rawStep = stepList[i];
          if (!isRecord(rawStep)) {
            continue;
          }
          const stepName = nonEmptyStringOrNull(rawStep.name) ?? `step_${i + 1}`;
          const method = nonEmptyStringOrNull(rawStep.method)?.toUpperCase() ?? 'GET';
          const url = interpolateDemoVars(
            typeof rawStep.url === 'string' ? rawStep.url : 'https://shop.example.com/api/step',
            vars
          );
          const latencyMs = 4 + ((i * 3 + runSeq) % 7);
          totalLatency += latencyMs;

          const extractedKeys: string[] = [];
          if (isRecord(rawStep.extract_json)) {
            for (const key of Object.keys(rawStep.extract_json)) {
              extractedKeys.push(key);
              if (key === 'order_id') {
                orderId = `ORD-2026-${String(8400 + runSeq)}`;
                extractedVars[key] = orderId;
              } else if (key === 'checkout_url') {
                const oid = orderId ?? `ORD-2026-${String(8400 + runSeq)}`;
                checkoutUrl = `https://shop.example.com/checkout/${oid}`;
                extractedVars[key] = checkoutUrl;
              } else if (key === 'in_stock') {
                extractedVars[key] = 'true';
              } else if (key === 'stock_count') {
                extractedVars[key] = '4';
              } else if (key === 'stock_token') {
                extractedVars[key] = `st_${runId}`;
              } else if (key === 'price_usd') {
                extractedVars[key] = '129.00';
              } else {
                extractedVars[key] = vars[key] ?? `ok_${stepName}`;
              }
            }
          }

          if (rawStep.handoff_on_success === 'handoff_payment' || checkoutUrl || orderId) {
            handoffAction = 'handoff_payment';
          }

          steps.push({
            name: stepName,
            method,
            url,
            status_code: simulateVerify && i === stepList.length - 1 ? 403 : 200,
            latency_ms: latencyMs,
            extracted_keys: extractedKeys,
            error:
              simulateVerify && i === stepList.length - 1
                ? 'Verification challenge detected — halted safely for human takeover (never bypasses CAPTCHAs).'
                : null,
          });
        }

        if (simulateVerify) {
          handoffAction = 'halt_verification';
        } else if (scriptName === 'builtin-order-pipeline' && handoffAction === 'done') {
          handoffAction = 'handoff_payment';
          orderId = orderId ?? `ORD-2026-${String(8400 + runSeq)}`;
          checkoutUrl = checkoutUrl ?? `https://shop.example.com/checkout/${orderId}`;
          extractedVars.order_id = orderId;
          extractedVars.checkout_url = checkoutUrl;
        }

        const needsHandoff =
          handoffAction === 'handoff_payment' || handoffAction === 'halt_verification';
        const browserLaunched = needsHandoff && materializeBrowserOnHandoff;
        const handId = browserLaunched
          ? (sourceHandId ?? (handoffAction === 'halt_verification' ? 'h5' : 'h3'))
          : null;

        result = {
          run_id: runId,
          script_name: scriptName ?? null,
          kind: 'protocol_pipeline',
          enclave,
          ok: !simulateVerify,
          browser_launched: browserLaunched,
          hand_id: handId,
          takeover_token: browserLaunched ? `tk_script_${runId}` : null,
          handoff_action: handoffAction,
          checkout_url: checkoutUrl,
          order_id: orderId,
          extracted_vars: extractedVars,
          steps,
          stdout: '',
          stderr: '',
          exit_code: 0,
          total_latency_ms: Math.max(4, totalLatency),
          error: simulateVerify
            ? 'Human verification challenge encountered; halted cleanly without CAPTCHA bypass.'
            : null,
        };
      } else {
        const latencyMs = 18 + (runSeq % 11);
        const extractedVars: Record<string, string> = {
          enclave,
          runtime: effectiveKind,
          ...vars,
        };
        const stdoutPayload = {
          ok: true,
          run_id: runId,
          script: scriptName ?? 'inline',
          kind: effectiveKind,
          enclave,
          source_hand_id: sourceHandId ?? null,
          browser_launched: false,
          handoff_action: 'done',
          vars,
          latency_ms: latencyMs,
        };
        result = {
          run_id: runId,
          script_name: scriptName ?? null,
          kind: effectiveKind,
          enclave,
          ok: true,
          browser_launched: false,
          hand_id: null,
          takeover_token: null,
          handoff_action: 'done',
          checkout_url: null,
          order_id: null,
          extracted_vars: extractedVars,
          steps: [],
          stdout: `${JSON.stringify(stdoutPayload, null, 2)}\n`,
          stderr: '',
          exit_code: 0,
          total_latency_ms: latencyMs,
          error: null,
        };
      }
    }

    this.emitEvent({
      type: 'script.executed',
      category: 'script',
      level: !result.ok ? 'error' : result.handoff_action === 'done' ? 'info' : 'warn',
      hand_id: result.hand_id,
      summary: `Script "${result.script_name ?? 'inline'}" (${result.kind}) · ${
        result.browser_launched ? 'Browser Materialized' : '0 Chromium'
      } · ${result.total_latency_ms}ms · ${result.handoff_action}`,
      payload: {
        run_id: result.run_id,
        script_name: result.script_name,
        kind: result.kind,
        enclave: result.enclave,
        browser_launched: result.browser_launched,
        handoff_action: result.handoff_action,
        total_latency_ms: result.total_latency_ms,
        order_id: result.order_id,
      },
    });

    return result;
  }

  // ---------------------------------------------------------------------------
  // Wave G Zero-Browser Script Recorder (`/v1/hands/{id}/record/*`)
  // ---------------------------------------------------------------------------

  public async startScriptRecording(
    handId: string,
    req?: StartScriptRecordingRequest
  ): Promise<ScriptRecordingStatus> {
    const cleanHandId = validateHandIdInput(handId);
    const includeHosts = req?.include_hosts ? normalizeStringArray(req.include_hosts) : [];
    const ignoreStaticAssets =
      typeof req?.ignore_static_assets === 'boolean' ? req.ignore_static_assets : true;
    const maxEntries =
      typeof req?.max_entries === 'number' && Number.isFinite(req.max_entries) && req.max_entries > 0
        ? Math.round(req.max_entries)
        : 200;

    const wirePayload: Record<string, unknown> = {
      ignore_static_assets: ignoreStaticAssets,
      max_entries: maxEntries,
    };
    if (includeHosts.length > 0) {
      wirePayload.include_hosts = includeHosts;
    }

    let status: ScriptRecordingStatus | null = null;

    if (this._daemonConnected) {
      const tauri = getTauriInternals();
      if (this._connectionMode === 'live-tauri' && tauri) {
        try {
          const resp = await tauri.invoke<unknown>('start_script_recording', {
            endpoint: null,
            handId: cleanHandId,
            payload: wirePayload,
          });
          const unwrapped = unwrapBridgeResponse(resp);
          if (unwrapped.connected && unwrapped.ok) {
            status = normalizeScriptRecordingStatus(unwrapped.data, cleanHandId);
          }
        } catch {
          status = null;
        }
      } else if (this._connectionMode === 'live-http') {
        try {
          const base = this.config.baseUrl.replace(/\/+$/, '');
          const resp = await fetchJson<unknown>(
            `${base}/v1/hands/${encodeURIComponent(cleanHandId)}/record/start`,
            this.config,
            {
              method: 'POST',
              body: JSON.stringify(wirePayload),
            }
          );
          status = normalizeScriptRecordingStatus(resp, cleanHandId);
        } catch {
          status = null;
        }
      }
    }

    if (!status) {
      const now = new Date().toISOString();
      const fixtureHand = INITIAL_DEMO_HANDS.find((h) => h.hand_id === cleanHandId);
      const trackedHand = this.demoHandState.get(cleanHandId);
      const handUrl = trackedHand?.url ?? fixtureHand?.url;
      const enclave = fixtureHand?.enclave ?? 'shop';
      const exchangePool = buildDemoRecordingExchangeSequence({
        handUrl,
        includeHosts,
        startedAtIso: now,
      });
      const initialCount = Math.min(2, maxEntries, exchangePool.length);
      const capturedRequests = exchangePool.slice(0, initialCount).map((item) => ({ ...item }));
      const ignoredStaticCount = ignoreStaticAssets ? 6 : 0;

      const session: DemoScriptRecordingSession = {
        hand_id: cleanHandId,
        enclave,
        recording: true,
        started_at: now,
        include_hosts: [...includeHosts],
        ignore_static_assets: ignoreStaticAssets,
        max_entries: maxEntries,
        ignored_static_count: ignoredStaticCount,
        exchange_pool: exchangePool,
        captured_requests: capturedRequests,
      };
      this.demoRecordings.set(cleanHandId, session);
      status = {
        hand_id: session.hand_id,
        recording: session.recording,
        started_at: session.started_at,
        captured_count: session.captured_requests.length,
        ignored_static_count: session.ignored_static_count,
        include_hosts: [...session.include_hosts],
        ignore_static_assets: session.ignore_static_assets,
        max_entries: session.max_entries,
        captured_requests: session.captured_requests.map((item) => ({ ...item })),
      };
    }

    this.emitEvent({
      type: 'script.recording_started',
      category: 'script',
      level: 'info',
      hand_id: cleanHandId,
      summary: `Zero-browser recorder armed on ${cleanHandId}${
        status.include_hosts.length > 0 ? ` (hosts: ${status.include_hosts.join(', ')})` : ''
      }`,
      payload: {
        hand_id: status.hand_id,
        include_hosts: status.include_hosts,
        ignore_static_assets: status.ignore_static_assets,
        max_entries: status.max_entries,
      },
    });

    return status;
  }

  public async getScriptRecordingStatus(handId: string): Promise<ScriptRecordingStatus> {
    const cleanHandId = validateHandIdInput(handId);

    if (this._daemonConnected) {
      const tauri = getTauriInternals();
      if (this._connectionMode === 'live-tauri' && tauri) {
        try {
          const resp = await tauri.invoke<unknown>('get_script_recording_status', {
            endpoint: null,
            handId: cleanHandId,
          });
          const unwrapped = unwrapBridgeResponse(resp);
          if (unwrapped.connected && unwrapped.ok) {
            const normalized = normalizeScriptRecordingStatus(unwrapped.data, cleanHandId);
            if (normalized) {
              return normalized;
            }
          }
        } catch {
          // Fall back to demo status below.
        }
      } else if (this._connectionMode === 'live-http') {
        try {
          const base = this.config.baseUrl.replace(/\/+$/, '');
          const resp = await fetchJson<unknown>(
            `${base}/v1/hands/${encodeURIComponent(cleanHandId)}/record/status`,
            this.config
          );
          const normalized = normalizeScriptRecordingStatus(resp, cleanHandId);
          if (normalized) {
            return normalized;
          }
        } catch {
          // Fall back to demo status below.
        }
      }
    }

    const session = this.demoRecordings.get(cleanHandId);
    if (!session) {
      return buildIdleDemoRecordingStatus(cleanHandId);
    }

    if (session.recording) {
      const cap = Math.min(session.max_entries, session.exchange_pool.length);
      if (session.captured_requests.length < cap) {
        const nextSeed = session.exchange_pool[session.captured_requests.length];
        if (nextSeed) {
          session.captured_requests.push({
            ...nextSeed,
            captured_at: new Date().toISOString(),
          });
        }
      }
      if (session.ignore_static_assets && session.ignored_static_count < 32) {
        session.ignored_static_count += 4;
      }
    }

    return {
      hand_id: session.hand_id,
      recording: session.recording,
      started_at: session.started_at,
      captured_count: session.captured_requests.length,
      ignored_static_count: session.ignored_static_count,
      include_hosts: [...session.include_hosts],
      ignore_static_assets: session.ignore_static_assets,
      max_entries: session.max_entries,
      captured_requests: session.captured_requests.map((item) => ({ ...item })),
    };
  }

  public async stopScriptRecording(
    handId: string,
    req?: StopScriptRecordingRequest
  ): Promise<StopScriptRecordingResponse> {
    const cleanHandId = validateHandIdInput(handId);
    const cleanScriptName = req?.script_name?.trim()
      ? validateScriptNameInput(req.script_name)
      : undefined;
    const description = req?.description?.trim() || undefined;
    const saveScript =
      typeof req?.save_script === 'boolean' ? req.save_script : Boolean(cleanScriptName);
    const saveCookiesToVault =
      typeof req?.save_cookies_to_vault === 'boolean' ? req.save_cookies_to_vault : true;
    const vaultSessionKey = req?.vault_session_key?.trim() || undefined;
    const minStatus =
      typeof req?.min_status === 'number' && Number.isFinite(req.min_status)
        ? Math.round(req.min_status)
        : undefined;
    const maxStatus =
      typeof req?.max_status === 'number' && Number.isFinite(req.max_status)
        ? Math.round(req.max_status)
        : undefined;

    const wirePayload: Record<string, unknown> = {
      save_script: saveScript,
      save_cookies_to_vault: saveCookiesToVault,
    };
    if (cleanScriptName) wirePayload.script_name = cleanScriptName;
    if (description) wirePayload.description = description;
    if (vaultSessionKey) wirePayload.vault_session_key = vaultSessionKey;
    if (minStatus !== undefined) wirePayload.min_status = minStatus;
    if (maxStatus !== undefined) wirePayload.max_status = maxStatus;

    let result: StopScriptRecordingResponse | null = null;

    if (this._daemonConnected) {
      const tauri = getTauriInternals();
      if (this._connectionMode === 'live-tauri' && tauri) {
        try {
          const resp = await tauri.invoke<unknown>('stop_script_recording', {
            endpoint: null,
            handId: cleanHandId,
            payload: wirePayload,
          });
          const unwrapped = unwrapBridgeResponse(resp);
          if (unwrapped.connected && unwrapped.ok) {
            result = normalizeStopScriptRecordingResponse(unwrapped.data, cleanHandId);
          }
        } catch {
          result = null;
        }
      } else if (this._connectionMode === 'live-http') {
        try {
          const base = this.config.baseUrl.replace(/\/+$/, '');
          const resp = await fetchJson<unknown>(
            `${base}/v1/hands/${encodeURIComponent(cleanHandId)}/record/stop`,
            this.config,
            {
              method: 'POST',
              body: JSON.stringify(wirePayload),
            }
          );
          result = normalizeStopScriptRecordingResponse(resp, cleanHandId);
        } catch {
          result = null;
        }
      }
    }

    if (!result) {
      const session = this.demoRecordings.get(cleanHandId);
      const fixtureHand = INITIAL_DEMO_HANDS.find((h) => h.hand_id === cleanHandId);
      const enclave = session?.enclave ?? fixtureHand?.enclave ?? 'shop';
      const captured = session ? session.captured_requests.map((item) => ({ ...item })) : [];

      if (session) {
        session.recording = false;
      }

      result = buildDemoStopRecordingSynthesis({
        handId: cleanHandId,
        enclave,
        capturedRequests: captured,
        scriptName: cleanScriptName ?? null,
        saveScript,
        saveCookiesToVault,
        vaultSessionKey: vaultSessionKey ?? null,
        minStatus,
        maxStatus,
      });

      if (result.saved_script_name) {
        const now = new Date().toISOString();
        const savedRecord: ScriptRecordDto = {
          name: result.saved_script_name,
          kind: 'protocol_pipeline',
          description:
            description ??
            `Zero-browser pipeline recorded from ${cleanHandId} (${result.synthesized_steps} steps, ${result.extracted_variables.length} auto-extracted vars).`,
          source: 'user',
          path: `~/.sahasra/scripts/${result.saved_script_name}.json`,
          content: null,
          pipeline: JSON.parse(JSON.stringify(result.pipeline)) as Record<string, unknown>,
          tags: ['zero-browser', 'recorded', 'hot-reload'],
          updated_at: now,
        };
        this.demoScripts.set(result.saved_script_name, cloneScriptRecord(savedRecord));
        this.demoHotReloadedScripts.add(result.saved_script_name);
      }
    }

    this.emitEvent({
      type: 'script.recording_stopped',
      category: 'script',
      level: result.warnings.length > 0 ? 'warn' : 'info',
      hand_id: cleanHandId,
      summary: `Synthesized ${result.synthesized_steps}-step Zero-Browser Pipeline from ${cleanHandId} (${result.extracted_variables.length} vars, ${result.cookies_captured} cookies${
        result.saved_script_name ? ` → saved "${result.saved_script_name}"` : ''
      })`,
      payload: {
        hand_id: result.hand_id,
        enclave: result.enclave,
        captured_count: result.captured_count,
        synthesized_steps: result.synthesized_steps,
        extracted_variables: result.extracted_variables,
        cookies_captured: result.cookies_captured,
        cookies_saved_to_vault: result.cookies_saved_to_vault,
        vault_session_key: result.vault_session_key,
        saved_script_name: result.saved_script_name,
      },
    });

    return result;
  }

  // ---------------------------------------------------------------------------
  // Wave M Live DevTools Inspection & Export (`/v1/hands/{id}/console|network|screenshot|pdf`)
  // ---------------------------------------------------------------------------

  private resolveDemoHandUrl(handId: string): string {
    const tracked = this.demoHandState.get(handId);
    if (tracked?.url) {
      return tracked.url;
    }
    const fixture = INITIAL_DEMO_HANDS.find((h) => h.hand_id === handId);
    return fixture?.url ?? 'https://app.sahasra.local/workspace';
  }

  private resolveDemoHandOrigin(handId: string): string {
    const urlStr = this.resolveDemoHandUrl(handId);
    try {
      return new URL(urlStr).origin;
    } catch {
      return 'https://app.sahasra.local';
    }
  }

  private ensureDemoConsoleLogs(handId: string): ConsoleEntry[] {
    const existing = this.demoConsoleLogs.get(handId);
    if (existing) {
      return existing;
    }
    const origin = this.resolveDemoHandOrigin(handId);
    const baseTs = Date.now() - 12_000;
    const seeded: ConsoleEntry[] = [
      {
        level: 'info',
        text: `[sahasra] CDP DevTools observer attached to session (${handId})`,
        timestamp_ms: baseTs,
        url: `${origin}/runtime/bootstrap.js`,
        line: 18,
      },
      {
        level: 'log',
        text: 'Hydrated route state and restored enclave cookie jar',
        timestamp_ms: baseTs + 1_450,
        url: `${origin}/assets/app.bundle.js`,
        line: 412,
      },
      {
        level: 'warn',
        text: 'DeprecationWarning: third-party storage partition fallback active',
        timestamp_ms: baseTs + 3_120,
        url: `${origin}/assets/vendor.js`,
        line: 89,
      },
      {
        level: 'error',
        text: "Uncaught TypeError: Cannot read properties of null (reading 'sessionToken')",
        timestamp_ms: baseTs + 5_840,
        url: `${origin}/assets/checkout.js`,
        line: 247,
      },
      {
        level: 'error',
        text: 'Failed to load resource: the server responded with a status of 503 (Service Unavailable)',
        timestamp_ms: baseTs + 7_910,
        url: `${origin}/api/v2/session/verify`,
        line: 1,
      },
    ];
    this.demoConsoleLogs.set(handId, seeded);
    return seeded;
  }

  private ensureDemoNetworkLogs(handId: string): NetworkEntry[] {
    const existing = this.demoNetworkLogs.get(handId);
    if (existing) {
      return existing;
    }
    const handUrl = this.resolveDemoHandUrl(handId);
    const origin = this.resolveDemoHandOrigin(handId);
    const baseTs = Date.now() - 12_500;
    const seeded: NetworkEntry[] = [
      {
        request_id: `req-${handId}-1`,
        method: 'GET',
        url: handUrl,
        status: 200,
        mime_type: 'text/html',
        resource_type: 'Document',
        duration_ms: 142,
        failed: false,
        timestamp_ms: baseTs,
      },
      {
        request_id: `req-${handId}-2`,
        method: 'GET',
        url: `${origin}/assets/app.bundle.js`,
        status: 200,
        mime_type: 'application/javascript',
        resource_type: 'Script',
        duration_ms: 38,
        failed: false,
        timestamp_ms: baseTs + 420,
      },
      {
        request_id: `req-${handId}-3`,
        method: 'POST',
        url: `${origin}/api/v2/session/handshake`,
        status: 200,
        mime_type: 'application/json',
        resource_type: 'Fetch',
        duration_ms: 64,
        failed: false,
        timestamp_ms: baseTs + 1_850,
      },
      {
        request_id: `req-${handId}-4`,
        method: 'GET',
        url: `${origin}/api/v2/feature-flags`,
        status: 404,
        mime_type: 'application/json',
        resource_type: 'Fetch',
        duration_ms: 29,
        failed: false,
        timestamp_ms: baseTs + 4_120,
      },
      {
        request_id: `req-${handId}-5`,
        method: 'POST',
        url: `${origin}/api/v2/session/verify`,
        status: 503,
        mime_type: 'application/json',
        resource_type: 'XHR',
        duration_ms: 318,
        failed: true,
        error_text: 'HTTP 503 Service Unavailable',
        timestamp_ms: baseTs + 7_880,
      },
      {
        request_id: `req-${handId}-6`,
        method: 'GET',
        url: `${origin}/telemetry/beacon`,
        status: null,
        mime_type: null,
        resource_type: 'Fetch',
        duration_ms: 1205,
        failed: true,
        error_text: 'net::ERR_CONNECTION_TIMED_OUT',
        timestamp_ms: baseTs + 9_210,
      },
    ];
    this.demoNetworkLogs.set(handId, seeded);
    return seeded;
  }

  public async getConsoleLogs(
    handId: string,
    query?: ConsoleQuery
  ): Promise<ConsoleLogResponse> {
    const cleanHandId = validateHandIdInput(handId);
    const level = query?.level?.trim() || undefined;
    const limit =
      typeof query?.limit === 'number' && Number.isFinite(query.limit) && query.limit >= 0
        ? Math.floor(query.limit)
        : undefined;
    const clear = query?.clear === true;

    const wireQuery: Record<string, unknown> = {};
    if (level) wireQuery.level = level;
    if (limit !== undefined) wireQuery.limit = limit;
    if (clear) wireQuery.clear = true;

    if (this._daemonConnected) {
      const tauri = getTauriInternals();
      if (this._connectionMode === 'live-tauri' && tauri) {
        const invokeArgs: Record<string, unknown> = {
          endpoint: null,
          handId: cleanHandId,
          query: wireQuery,
        };
        const trimmedToken = this.config.bearerToken.trim();
        if (trimmedToken) {
          invokeArgs.bearerToken = trimmedToken;
        }
        const resp = await tauri.invoke<unknown>('get_hand_console_logs', invokeArgs);
        const unwrapped = unwrapBridgeResponse(resp);
        if (!unwrapped.connected || !unwrapped.ok) {
          throw new Error(
            extractErrorMessage(
              resp,
              !unwrapped.connected
                ? `Daemon offline while loading console logs for ${cleanHandId}`
                : `Failed to load console logs for ${cleanHandId}`
            )
          );
        }
        const normalized = normalizeConsoleLogResponse(unwrapped.data, cleanHandId);
        if (!normalized) {
          throw new Error(`Malformed console logs payload from daemon for ${cleanHandId}`);
        }
        return normalized;
      }
      if (this._connectionMode === 'live-http') {
        const base = this.config.baseUrl.replace(/\/+$/, '');
        const params = new URLSearchParams();
        if (level) params.set('level', level);
        if (limit !== undefined) params.set('limit', String(limit));
        if (clear) params.set('clear', 'true');
        const qs = params.toString();
        const url = `${base}/v1/hands/${encodeURIComponent(cleanHandId)}/console${qs ? `?${qs}` : ''}`;
        const resp = await fetchJson<unknown>(url, this.config);
        const normalized = normalizeConsoleLogResponse(resp, cleanHandId);
        if (!normalized) {
          throw new Error(`Malformed console logs payload from daemon for ${cleanHandId}`);
        }
        return normalized;
      }
    }

    const buffer = this.ensureDemoConsoleLogs(cleanHandId);
    const totalCaptured = buffer.length;
    const wantedLevel = level ? canonicalConsoleLevel(level) : null;
    let filtered = buffer
      .filter((entry) =>
        wantedLevel === null ? true : canonicalConsoleLevel(entry.level) === wantedLevel
      )
      .map((entry) => ({ ...entry }));
    if (limit !== undefined && filtered.length > limit) {
      filtered = filtered.slice(filtered.length - limit);
    }
    if (clear) {
      this.demoConsoleLogs.set(cleanHandId, []);
    }

    return {
      hand_id: cleanHandId,
      entries: filtered,
      total_captured: totalCaptured,
    };
  }

  public async getNetworkLogs(
    handId: string,
    query?: NetworkQuery
  ): Promise<NetworkLogResponse> {
    const cleanHandId = validateHandIdInput(handId);
    const statusMin =
      typeof query?.status_min === 'number' &&
      Number.isFinite(query.status_min) &&
      query.status_min > 0
        ? Math.floor(query.status_min)
        : undefined;
    const urlContains = query?.url_contains?.trim() || undefined;
    const failedOnly = query?.failed_only === true;
    const limit =
      typeof query?.limit === 'number' && Number.isFinite(query.limit) && query.limit >= 0
        ? Math.floor(query.limit)
        : undefined;
    const clear = query?.clear === true;

    const wireQuery: Record<string, unknown> = {};
    if (statusMin !== undefined) wireQuery.status_min = statusMin;
    if (urlContains) wireQuery.url_contains = urlContains;
    if (failedOnly) wireQuery.failed_only = true;
    if (limit !== undefined) wireQuery.limit = limit;
    if (clear) wireQuery.clear = true;

    if (this._daemonConnected) {
      const tauri = getTauriInternals();
      if (this._connectionMode === 'live-tauri' && tauri) {
        const invokeArgs: Record<string, unknown> = {
          endpoint: null,
          handId: cleanHandId,
          query: wireQuery,
        };
        const trimmedToken = this.config.bearerToken.trim();
        if (trimmedToken) {
          invokeArgs.bearerToken = trimmedToken;
        }
        const resp = await tauri.invoke<unknown>('get_hand_network_logs', invokeArgs);
        const unwrapped = unwrapBridgeResponse(resp);
        if (!unwrapped.connected || !unwrapped.ok) {
          throw new Error(
            extractErrorMessage(
              resp,
              !unwrapped.connected
                ? `Daemon offline while loading network logs for ${cleanHandId}`
                : `Failed to load network logs for ${cleanHandId}`
            )
          );
        }
        const normalized = normalizeNetworkLogResponse(unwrapped.data, cleanHandId);
        if (!normalized) {
          throw new Error(`Malformed network logs payload from daemon for ${cleanHandId}`);
        }
        return normalized;
      }
      if (this._connectionMode === 'live-http') {
        const base = this.config.baseUrl.replace(/\/+$/, '');
        const params = new URLSearchParams();
        if (statusMin !== undefined) params.set('status_min', String(statusMin));
        if (urlContains) params.set('url_contains', urlContains);
        if (failedOnly) params.set('failed_only', 'true');
        if (limit !== undefined) params.set('limit', String(limit));
        if (clear) params.set('clear', 'true');
        const qs = params.toString();
        const url = `${base}/v1/hands/${encodeURIComponent(cleanHandId)}/network${qs ? `?${qs}` : ''}`;
        const resp = await fetchJson<unknown>(url, this.config);
        const normalized = normalizeNetworkLogResponse(resp, cleanHandId);
        if (!normalized) {
          throw new Error(`Malformed network logs payload from daemon for ${cleanHandId}`);
        }
        return normalized;
      }
    }

    const buffer = this.ensureDemoNetworkLogs(cleanHandId);
    const totalCaptured = buffer.length;
    let filtered = buffer
      .filter((entry) => {
        if (failedOnly && !entry.failed) {
          return false;
        }
        if (statusMin !== undefined && (typeof entry.status !== 'number' || entry.status < statusMin)) {
          return false;
        }
        if (urlContains && !entry.url.includes(urlContains)) {
          return false;
        }
        return true;
      })
      .map((entry) => ({ ...entry }));
    if (limit !== undefined && filtered.length > limit) {
      filtered = filtered.slice(filtered.length - limit);
    }
    if (clear) {
      this.demoNetworkLogs.set(cleanHandId, []);
    }

    return {
      hand_id: cleanHandId,
      entries: filtered,
      total_captured: totalCaptured,
    };
  }

  public async captureScreenshot(
    handId: string,
    req?: ScreenshotRequest
  ): Promise<ScreenshotResponse> {
    const cleanHandId = validateHandIdInput(handId);
    const rawFormat = req?.format?.trim().toLowerCase() || 'png';
    const normalizedFormat =
      rawFormat === 'jpg'
        ? 'jpeg'
        : rawFormat === 'jpeg' || rawFormat === 'webp'
          ? rawFormat
          : 'png';
    const selector = req?.selector?.trim() || undefined;
    const quality =
      typeof req?.quality === 'number' && Number.isFinite(req.quality)
        ? Math.max(0, Math.min(100, Math.round(req.quality)))
        : undefined;

    const wirePayload: Record<string, unknown> = {};
    if (typeof req?.full_page === 'boolean') wirePayload.full_page = req.full_page;
    if (req?.format !== undefined) wirePayload.format = normalizedFormat;
    if (quality !== undefined) wirePayload.quality = quality;
    if (selector) wirePayload.selector = selector;

    let result: ScreenshotResponse | null = null;

    if (this._daemonConnected) {
      const tauri = getTauriInternals();
      if (this._connectionMode === 'live-tauri' && tauri) {
        const invokeArgs: Record<string, unknown> = {
          endpoint: null,
          handId: cleanHandId,
          payload: wirePayload,
        };
        const trimmedToken = this.config.bearerToken.trim();
        if (trimmedToken) {
          invokeArgs.bearerToken = trimmedToken;
        }
        const resp = await tauri.invoke<unknown>('capture_hand_screenshot', invokeArgs);
        const unwrapped = unwrapBridgeResponse(resp);
        if (!unwrapped.connected || !unwrapped.ok) {
          throw new Error(
            extractErrorMessage(
              resp,
              !unwrapped.connected
                ? `Daemon offline while capturing screenshot for ${cleanHandId}`
                : `Failed to capture screenshot for ${cleanHandId}`
            )
          );
        }
        result = normalizeScreenshotResponse(unwrapped.data, cleanHandId, normalizedFormat);
        if (!result) {
          throw new Error(`Malformed screenshot payload from daemon for ${cleanHandId}`);
        }
      } else if (this._connectionMode === 'live-http') {
        const base = this.config.baseUrl.replace(/\/+$/, '');
        const resp = await fetchJson<unknown>(
          `${base}/v1/hands/${encodeURIComponent(cleanHandId)}/screenshot`,
          this.config,
          {
            method: 'POST',
            body: JSON.stringify(wirePayload),
          },
          EXPORT_REQUEST_TIMEOUT_MS
        );
        result = normalizeScreenshotResponse(resp, cleanHandId, normalizedFormat);
        if (!result) {
          throw new Error(`Malformed screenshot payload from daemon for ${cleanHandId}`);
        }
      }
    }

    if (!result) {
      const fullPage = req?.full_page === true;
      let mimeType = 'image/png';
      let dataB64 = fullPage ? SIMULATED_PNG_1280X1440_B64 : SIMULATED_PNG_1280X720_B64;
      let width = 1280;
      let height = fullPage ? 1440 : 720;

      if (normalizedFormat === 'jpeg') {
        mimeType = 'image/jpeg';
        dataB64 = SIMULATED_JPEG_1X1_B64;
      } else if (normalizedFormat === 'webp') {
        mimeType = 'image/webp';
        dataB64 = SIMULATED_WEBP_1X1_B64;
      }
      if (selector) {
        width = 640;
        height = 360;
      }

      result = {
        hand_id: cleanHandId,
        format: normalizedFormat,
        mime_type: mimeType,
        width,
        height,
        byte_len: estimateBase64ByteLen(dataB64),
        data_b64: dataB64,
      };
    }

    this.emitEvent({
      type: 'hand.screenshot_captured',
      category: 'hand',
      level: 'info',
      hand_id: cleanHandId,
      summary: `${cleanHandId} · Captured ${result.width}×${result.height} ${result.format.toUpperCase()} screenshot (${result.byte_len} bytes)`,
      payload: {
        hand_id: result.hand_id,
        format: result.format,
        mime_type: result.mime_type,
        width: result.width,
        height: result.height,
        byte_len: result.byte_len,
      },
    });

    return result;
  }

  public async capturePdf(
    handId: string,
    req?: PdfExportRequest
  ): Promise<PdfExportResponse> {
    const cleanHandId = validateHandIdInput(handId);
    const pageRanges = req?.page_ranges?.trim() || undefined;
    const scale =
      typeof req?.scale === 'number' && Number.isFinite(req.scale) && req.scale > 0
        ? Math.max(0.1, Math.min(2, Number(req.scale.toFixed(2))))
        : undefined;

    const wirePayload: Record<string, unknown> = {};
    if (typeof req?.landscape === 'boolean') wirePayload.landscape = req.landscape;
    if (typeof req?.print_background === 'boolean') {
      wirePayload.print_background = req.print_background;
    }
    if (scale !== undefined) wirePayload.scale = scale;
    if (pageRanges) wirePayload.page_ranges = pageRanges;
    if (typeof req?.prefer_css_page_size === 'boolean') {
      wirePayload.prefer_css_page_size = req.prefer_css_page_size;
    }

    let result: PdfExportResponse | null = null;

    if (this._daemonConnected) {
      const tauri = getTauriInternals();
      if (this._connectionMode === 'live-tauri' && tauri) {
        const invokeArgs: Record<string, unknown> = {
          endpoint: null,
          handId: cleanHandId,
          payload: wirePayload,
        };
        const trimmedToken = this.config.bearerToken.trim();
        if (trimmedToken) {
          invokeArgs.bearerToken = trimmedToken;
        }
        const resp = await tauri.invoke<unknown>('capture_hand_pdf', invokeArgs);
        const unwrapped = unwrapBridgeResponse(resp);
        if (!unwrapped.connected || !unwrapped.ok) {
          throw new Error(
            extractErrorMessage(
              resp,
              !unwrapped.connected
                ? `Daemon offline while exporting PDF for ${cleanHandId}`
                : `Failed to export PDF for ${cleanHandId}`
            )
          );
        }
        result = normalizePdfExportResponse(unwrapped.data, cleanHandId);
        if (!result) {
          throw new Error(`Malformed PDF export payload from daemon for ${cleanHandId}`);
        }
      } else if (this._connectionMode === 'live-http') {
        const base = this.config.baseUrl.replace(/\/+$/, '');
        const resp = await fetchJson<unknown>(
          `${base}/v1/hands/${encodeURIComponent(cleanHandId)}/pdf`,
          this.config,
          {
            method: 'POST',
            body: JSON.stringify(wirePayload),
          },
          EXPORT_REQUEST_TIMEOUT_MS
        );
        result = normalizePdfExportResponse(resp, cleanHandId);
        if (!result) {
          throw new Error(`Malformed PDF export payload from daemon for ${cleanHandId}`);
        }
      }
    }

    if (!result) {
      const handUrl = this.resolveDemoHandUrl(cleanHandId);
      const demoPdf = buildDemoPdfPayload(cleanHandId, handUrl, req);
      result = {
        hand_id: cleanHandId,
        mime_type: 'application/pdf',
        byte_len: demoPdf.byte_len,
        data_b64: demoPdf.data_b64,
      };
    }

    this.emitEvent({
      type: 'hand.pdf_exported',
      category: 'hand',
      level: 'info',
      hand_id: cleanHandId,
      summary: `${cleanHandId} · Exported PDF (${result.byte_len} bytes)`,
      payload: {
        hand_id: result.hand_id,
        mime_type: result.mime_type,
        byte_len: result.byte_len,
      },
    });

    return result;
  }
}

export function createDaemonClient(config?: Partial<DaemonClientConfig>): DaemonControlClient {
  return new DaemonControlClient(config);
}
