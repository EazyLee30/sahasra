import type {
  ApiEnvelope,
  AuditRecordDto,
  ConnectionMode,
  CreateHandRequestDto,
  DaemonEvent,
  DaemonEventCategory,
  DaemonEventDto,
  DaemonEventLevel,
  DagNodeKindDto,
  DagNodeStatusDto,
  DagNodeStatusValue,
  DagRunOverallStatus,
  DagRunSummaryDto,
  Edition,
  EnclavePolicy,
  EnclaveProxyStatusDto,
  EngineMode,
  HandKind,
  HandState,
  HandSummary,
  HealthResponse,
  HibernateResultDto,
  InteractionMode,
  LicenseStatusResponse,
  MigrationReportDto,
  MultiCursorActionKind,
  MultiCursorDispatchResult,
  MultiCursorGroupDto,
  MultiCursorTargetPreview,
  PauseReason,
  RamBudgetSummary,
  ResumeResult,
  StartDagRunRequestDto,
  SwarmRunDto,
  SwarmRunRequestDto,
  SwarmTaskResultDto,
  TakeoverResult,
} from '../types/control-plane';
import {
  buildLicenseStatus,
  computeDemoHealth,
  DEMO_ENCLAVE_TEMPLATE_VARS,
  INITIAL_DEMO_AUDIT_RECORDS,
  INITIAL_DEMO_DAG_RUNS,
  INITIAL_DEMO_ENCLAVE_PROXIES,
  INITIAL_DEMO_HANDS,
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

async function fetchJson<T>(
  url: string,
  config: DaemonClientConfig,
  init?: RequestInit
): Promise<T> {
  const controller = new AbortController();
  const timer = globalThis.setTimeout(() => controller.abort(), REQUEST_TIMEOUT_MS);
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
      throw new Error(`HTTP ${response.status} ${response.statusText}`);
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
        throw new Error(env.error?.message || 'Daemon returned error envelope');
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
    } catch {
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
  } catch {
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
    return {
      hand_id: typeof ack.hand_id === 'string' ? ack.hand_id : handId,
      state: normalizeHandState(ack.state ?? 'Paused'),
      pause_reason: normalizePauseReason(ack.pause_reason) ?? 'Takeover',
      takeover_token:
        typeof ack.takeover_token === 'string' && ack.takeover_token
          ? ack.takeover_token
          : `tk_tauri_${handId}`,
      agent_queue_frozen:
        typeof ack.agent_queue_frozen === 'boolean' ? ack.agent_queue_frozen : true,
      zero_restart: typeof ack.zero_restart === 'boolean' ? ack.zero_restart : true,
    };
  }
  const base = config.baseUrl.replace(/\/+$/, '');
  return fetchJson<TakeoverResult>(`${base}/v1/hands/${encodeURIComponent(handId)}/takeover`, config, {
    method: 'POST',
    body: JSON.stringify({ reason }),
  });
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
    return {
      hand_id: typeof ack.hand_id === 'string' ? ack.hand_id : handId,
      previous_state: normalizeHandState(ack.previous_state ?? 'Paused'),
      state: normalizeHandState(ack.state ?? 'Running'),
      url: typeof ack.url === 'string' && ack.url ? ack.url : 'about:blank',
      snapshot_rev: Number.isFinite(Number(ack.snapshot_rev)) ? Number(ack.snapshot_rev) : 1,
      human_note:
        typeof ack.human_note === 'string'
          ? ack.human_note
          : humanNote.trim() || null,
    };
  }
  const base = config.baseUrl.replace(/\/+$/, '');
  return fetchJson<ResumeResult>(`${base}/v1/hands/${encodeURIComponent(handId)}/resume`, config, {
    method: 'POST',
    body: JSON.stringify({
      snapshot: refreshSnapshot,
      note: humanNote.trim() || undefined,
    }),
  });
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

function normalizeMigrationReport(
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

  const degradations = Array.isArray(raw.degradations)
    ? raw.degradations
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
      Math.round(finiteNumberOr(raw.local_storage_keys_migrated, 0))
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
  const pendingApprovalNodes = Array.isArray(raw.pending_approval_nodes)
    ? raw.pending_approval_nodes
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
    status: normalizeDagOverallStatus(raw.status, nodes),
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

function normalizeEnclaveProxyStatus(
  raw: unknown,
  fallbackEnclave: string
): EnclaveProxyStatusDto | null {
  if (!isRecord(raw)) {
    return null;
  }
  const enclave = nonEmptyStringOrNull(raw.enclave) ?? fallbackEnclave;
  const running = typeof raw.running === 'boolean' ? raw.running : false;
  const listenAddr = nonEmptyStringOrNull(raw.listen_addr);
  const upstreamUrl = nonEmptyStringOrNull(raw.upstream_url);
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
    allowed_requests: Math.max(0, Math.round(finiteNumberOr(raw.allowed_requests, 0))),
    blocked_requests: Math.max(0, Math.round(finiteNumberOr(raw.blocked_requests, 0))),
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

interface DemoHandRuntimeTrack {
  state: HandState;
  engine_mode: EngineMode;
  rss_mb: number;
  snapshot_rev: number;
  checkpoint_rev: number;
  url: string;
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
  private demoDagRuns: DagRunSummaryDto[];
  private demoEnclaveProxies: Map<string, EnclaveProxyStatusDto>;
  private demoHandState: Map<string, DemoHandRuntimeTrack>;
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
    fallbackReason: string | null
  ): DaemonSnapshotResult {
    this._connectionMode = 'demo-simulation';
    this._daemonConnected = false;
    const hands =
      currentHands && currentHands.length > 0 ? currentHands : [...INITIAL_DEMO_HANDS];
    return {
      mode: 'demo-simulation',
      daemonConnected: false,
      fallbackReason,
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
        this._connectionMode = 'live-tauri';
        this._daemonConnected = true;

        let hands: HandSummary[] = currentHands ? [...currentHands] : [];
        try {
          const handsRaw = await tauri.invoke<unknown>('list_hands');
          const extracted = extractHandsArray(handsRaw);
          if (extracted !== null) {
            hands = extracted;
          }
        } catch {
          // Retain previous hands if list_hands fails transiently.
        }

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
      this._connectionMode = 'live-http';
      this._daemonConnected = true;

      let hands: HandSummary[] = currentHands ? [...currentHands] : [];
      try {
        const handsRaw = await fetchJson<unknown>(`${base}/v1/hands`, this.config);
        const extracted = extractHandsArray(handsRaw);
        if (extracted !== null) {
          hands = extracted;
        }
      } catch {
        // Retain current list if hands endpoint fails transiently.
      }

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
            interactionMode,
          });
          if (isRecord(resp) && resp.daemon_connected !== false && resp.ok !== false) {
            const inner = isRecord(resp.data) ? resp.data : resp;
            if (typeof inner.hand_id === 'string') {
              created = normalizeHandSummary(inner);
            }
          }
        } catch {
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
              interaction_mode: interactionMode,
            }),
          });
          created = normalizeHandSummary(resp);
        } catch {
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
      try {
        result = await requestLiveResume(this.config, handId, trimmedNote, refreshSnapshot);
      } catch {
        result = null;
      }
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
        } catch {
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
        } catch {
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
        try {
          const resp = await tauri.invoke<unknown>('start_dag_run', {
            payload: wirePayload,
          });
          const unwrapped = unwrapBridgeResponse(resp);
          if (unwrapped.connected && unwrapped.ok && isRecord(unwrapped.data)) {
            run = normalizeDagRun(unwrapped.data);
          }
        } catch {
          run = null;
        }
      } else if (this._connectionMode === 'live-http') {
        try {
          const base = this.config.baseUrl.replace(/\/+$/, '');
          const resp = await fetchJson<unknown>(`${base}/v1/dags/runs`, this.config, {
            method: 'POST',
            body: JSON.stringify(wirePayload),
          });
          run = normalizeDagRun(resp);
        } catch {
          run = null;
        }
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
          const body = start
            ? {
                upstream_url: trimmedUpstream,
                fail_closed: failClosed,
              }
            : {};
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
}

export function createDaemonClient(config?: Partial<DaemonClientConfig>): DaemonControlClient {
  return new DaemonControlClient(config);
}
