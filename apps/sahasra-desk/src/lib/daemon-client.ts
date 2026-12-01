import type {
  ApiEnvelope,
  CloseHandResult,
  Edition,
  EnclavePolicy,
  EnclaveSummary,
  EngineMode,
  EntitlementCapability,
  HandKind,
  HandState,
  HandSummary,
  HealthResponse,
  HibernateResult,
  InteractionMode,
  LicenseStatusResponse,
  PauseReason,
  RamBudgetSummary,
  ResumeResult,
  TakeoverResult,
  VirtualCursorState,
} from '../types/control-plane';
import { buildLicenseStatus } from '../data/demo-fixtures';

export interface DaemonClientConfig {
  baseUrl: string;
  bearerToken: string;
}

interface TauriInternals {
  invoke: <T>(cmd: string, args?: Record<string, unknown>) => Promise<T>;
}

declare global {
  interface Window {
    __TAURI_INTERNALS__?: TauriInternals;
  }
}

export function isTauriRuntime(): boolean {
  return typeof window !== 'undefined' && typeof window.__TAURI_INTERNALS__?.invoke === 'function';
}

export function defaultDaemonConfig(): DaemonClientConfig {
  const envUrl = import.meta.env.VITE_SAHASRA_DAEMON_URL;
  const envToken = import.meta.env.VITE_SAHASRA_DAEMON_TOKEN;
  return {
    baseUrl: envUrl?.trim() || 'http://127.0.0.1:47821',
    bearerToken: envToken?.trim() || '',
  };
}

function buildHeaders(token: string): HeadersInit {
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
  const timer = window.setTimeout(() => controller.abort(), 3500);
  try {
    const response = await fetch(url, {
      ...init,
      headers: {
        ...buildHeaders(config.bearerToken),
        ...(init?.headers ?? {}),
      },
      signal: controller.signal,
    });

    const text = await response.text();
    let raw: unknown = null;
    if (text.trim()) {
      try {
        raw = JSON.parse(text) as unknown;
      } catch {
        if (!response.ok) {
          throw new Error(`HTTP ${response.status} ${response.statusText}: ${text.trim()}`);
        }
        throw new Error(`Invalid JSON payload from ${url}`);
      }
    }

    if (
      raw &&
      typeof raw === 'object' &&
      'ok' in raw &&
      ('data' in raw || 'error' in raw) &&
      typeof (raw as ApiEnvelope<T>).ok === 'boolean'
    ) {
      const env = raw as ApiEnvelope<T>;
      if (!env.ok || !response.ok) {
        const code = env.error?.code ? `${env.error.code}: ` : '';
        const hint = env.error?.hint ? ` (${env.error.hint})` : '';
        throw new Error(
          `${code}${env.error?.message || `HTTP ${response.status} ${response.statusText}`}${hint}`
        );
      }
      return (env.data ?? null) as T;
    }

    if (!response.ok) {
      throw new Error(`HTTP ${response.status} ${response.statusText}`);
    }

    return raw as T;
  } finally {
    window.clearTimeout(timer);
  }
}

export interface LiveSnapshot {
  health: HealthResponse;
  hands: HandSummary[] | null;
  enclaves: EnclaveSummary[] | null;
  license: LicenseStatusResponse | null;
}

function normalizeEdition(raw: unknown, fallback: Edition = 'community'): Edition {
  const normalized = String(raw ?? '')
    .trim()
    .toLowerCase();
  if (normalized === 'pro' || normalized === 'team' || normalized === 'cloud_hybrid') {
    return normalized;
  }
  if (normalized === 'cloud-hybrid' || normalized === 'cloud hybrid') {
    return 'cloud_hybrid';
  }
  if (normalized === 'community') {
    return 'community';
  }
  return fallback;
}

function normalizeHandState(raw: unknown, fallback: HandState = 'Running'): HandState {
  switch (String(raw ?? '').trim().toLowerCase()) {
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
      return fallback;
  }
}

function normalizePauseReason(raw: unknown): PauseReason | null {
  switch (String(raw ?? '').trim().toLowerCase()) {
    case 'takeover':
      return 'Takeover';
    case 'approval':
      return 'Approval';
    case 'manual':
      return 'Manual';
    default:
      return null;
  }
}

function normalizePolicy(raw: unknown): EnclavePolicy {
  switch (String(raw ?? '').trim().toLowerCase()) {
    case 'supervised':
      return 'supervised';
    case 'human_only':
    case 'human-only':
      return 'human_only';
    default:
      return 'autonomous';
  }
}

function normalizeInteractionMode(raw: unknown): InteractionMode {
  switch (String(raw ?? '').trim().toLowerCase()) {
    case 'observe':
      return 'observe';
    case 'takeover':
      return 'takeover';
    default:
      return 'headless';
  }
}

function normalizeEngineMode(rawMode: unknown, kind: HandKind): EngineMode {
  if (kind === 'cli') {
    return 'cli';
  }
  switch (String(rawMode ?? '').trim().toLowerCase()) {
    case 'eco':
      return 'eco';
    case 'cli':
      return 'cli';
    default:
      return 'full';
  }
}

function normalizeHandSummary(raw: Record<string, unknown>): HandSummary {
  const handId = String(raw.hand_id ?? raw.id ?? 'unknown');
  const name = String(raw.name ?? handId);
  const kind: HandKind = String(raw.kind ?? '').toLowerCase() === 'cli' ? 'cli' : 'browser';
  const engineMode = normalizeEngineMode(raw.engine_mode, kind);
  const interactionMode = normalizeInteractionMode(raw.interaction_mode);
  const state = normalizeHandState(raw.state);
  const pauseReason =
    normalizePauseReason(raw.pause_reason) ??
    (state === 'Paused' && interactionMode === 'takeover' ? 'Takeover' : null);

  const url =
    typeof raw.url === 'string' && raw.url.trim().length > 0 ? raw.url : 'about:blank';
  const title =
    typeof raw.title === 'string' && raw.title.trim().length > 0 ? raw.title : name;

  const pid =
    typeof raw.chromium_pid === 'number'
      ? raw.chromium_pid
      : typeof raw.pid === 'number'
        ? raw.pid
        : null;

  const cursor =
    raw.cursor && typeof raw.cursor === 'object' ? (raw.cursor as VirtualCursorState) : null;

  return {
    hand_id: handId,
    uuid: String(raw.uuid ?? handId),
    name,
    enclave: String(raw.enclave ?? 'default'),
    kind,
    engine_mode: engineMode,
    interaction_mode: interactionMode,
    policy: normalizePolicy(raw.policy),
    state,
    pause_reason: pauseReason,
    url,
    title,
    rss_mb: Number(raw.rss_mb ?? 0),
    snapshot_rev: Number(raw.snapshot_rev ?? 0),
    agent_label: typeof raw.agent_label === 'string' ? raw.agent_label : undefined,
    last_action: typeof raw.last_action === 'string' ? raw.last_action : undefined,
    takeover_reason:
      typeof raw.takeover_reason === 'string' ? raw.takeover_reason : null,
    takeover_category:
      raw.takeover_category === 'auth' ||
      raw.takeover_category === 'captcha' ||
      raw.takeover_category === 'payment' ||
      raw.takeover_category === 'approval' ||
      raw.takeover_category === 'other'
        ? raw.takeover_category
        : null,
    takeover_token:
      typeof raw.takeover_token === 'string' ? raw.takeover_token : null,
    agent_queue_depth:
      typeof raw.agent_queue_depth === 'number' ? raw.agent_queue_depth : undefined,
    chromium_pid: pid,
    checkpoint_rev:
      typeof raw.checkpoint_rev === 'number' ? raw.checkpoint_rev : null,
    cli_command: Array.isArray(raw.cli_command)
      ? raw.cli_command.map((entry) => String(entry))
      : null,
    cursor,
    updated_at:
      typeof raw.updated_at === 'string' ? raw.updated_at : new Date().toISOString(),
  };
}

function normalizeEnclaveSummary(raw: Record<string, unknown>): EnclaveSummary {
  return {
    name: String(raw.name ?? raw.id ?? 'default'),
    policy: normalizePolicy(raw.policy ?? raw.policy_mode),
    description: typeof raw.description === 'string' ? raw.description : null,
    active_hands: typeof raw.active_hands === 'number' ? raw.active_hands : undefined,
    profile_dir: typeof raw.profile_dir === 'string' ? raw.profile_dir : null,
    isolation_level:
      typeof raw.isolation_level === 'string' ? raw.isolation_level : null,
  };
}

function normalizeHealthPayload(raw: Record<string, unknown>, latencyMs: number): HealthResponse {
  const budgetRaw = (raw.ram_budget as Record<string, unknown> | undefined) ?? {};
  const usedMb = Number(budgetRaw.used_mb ?? raw.total_rss_mb ?? raw.used_mb ?? 0);
  const limitMb = Math.max(
    1,
    Number(budgetRaw.limit_mb ?? raw.max_ram_mb ?? raw.ram_budget_mb ?? 4096)
  );
  const ratio = Math.min(1, Math.max(0, usedMb / limitMb));
  const watermark: RamBudgetSummary['watermark'] =
    ratio >= 0.85 ? 'hard' : ratio >= 0.7 ? 'soft' : 'normal';

  const edition = normalizeEdition(raw.edition);

  return {
    status: raw.status === 'degraded' ? 'degraded' : 'ok',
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
      soft_watermark_ratio: Number(budgetRaw.soft_watermark_ratio ?? 0.7),
      hard_watermark_ratio: Number(budgetRaw.hard_watermark_ratio ?? 0.85),
      last_eviction_hand_id:
        typeof budgetRaw.last_eviction_hand_id === 'string'
          ? budgetRaw.last_eviction_hand_id
          : null,
    },
    edition,
  };
}

function normalizeLicenseStatus(
  raw: Record<string, unknown>,
  fallbackEdition: Edition
): LicenseStatusResponse {
  const edition = normalizeEdition(raw.edition, fallbackEdition);
  const base = buildLicenseStatus(edition);

  const rawCaps = Array.isArray(raw.capabilities)
    ? (raw.capabilities as EntitlementCapability[]).filter(
        (cap) => cap && typeof cap === 'object' && typeof cap.id === 'string'
      )
    : [];

  const signatureValid =
    typeof raw.signature_valid === 'boolean'
      ? raw.signature_valid
      : typeof raw.valid === 'boolean'
        ? raw.valid
        : base.signature_valid;

  return {
    edition,
    display_name:
      typeof raw.display_name === 'string' && raw.display_name.trim()
        ? raw.display_name
        : base.display_name,
    license_id:
      typeof raw.license_id === 'string' && raw.license_id.trim()
        ? raw.license_id
        : raw.license_id === null
          ? null
          : base.license_id,
    holder:
      typeof raw.holder === 'string' && raw.holder.trim()
        ? raw.holder
        : raw.holder === null
          ? null
          : base.holder,
    issuer:
      typeof raw.issuer === 'string' && raw.issuer.trim() ? raw.issuer : base.issuer,
    signature_valid: signatureValid,
    offline_verified:
      typeof raw.offline_verified === 'boolean' ? raw.offline_verified : signatureValid,
    expires_at:
      typeof raw.expires_at === 'string' && raw.expires_at.trim()
        ? raw.expires_at
        : null,
    seats: typeof raw.seats === 'number' ? raw.seats : base.seats,
    capabilities: rawCaps.length > 0 ? rawCaps : base.capabilities,
    verification_note:
      typeof raw.verification_note === 'string' && raw.verification_note.trim()
        ? raw.verification_note
        : base.verification_note,
  };
}

function normalizeTakeoverResult(raw: Record<string, unknown>, handId: string): TakeoverResult {
  return {
    hand_id: String(raw.hand_id ?? handId),
    state: normalizeHandState(raw.state, 'Paused'),
    pause_reason: normalizePauseReason(raw.pause_reason) ?? 'Takeover',
    takeover_token: String(raw.takeover_token ?? `tk_${handId}`),
    agent_queue_frozen:
      typeof raw.agent_queue_frozen === 'boolean' ? raw.agent_queue_frozen : true,
    zero_restart: typeof raw.zero_restart === 'boolean' ? raw.zero_restart : true,
  };
}

function normalizeResumeResult(
  raw: Record<string, unknown>,
  handId: string,
  humanNote: string
): ResumeResult {
  const noteFromPayload =
    typeof raw.human_note === 'string'
      ? raw.human_note
      : typeof raw.note === 'string'
        ? raw.note
        : humanNote.trim() || null;

  return {
    hand_id: String(raw.hand_id ?? handId),
    previous_state: normalizeHandState(raw.previous_state, 'Paused'),
    state: normalizeHandState(raw.state, 'Running'),
    url: typeof raw.url === 'string' && raw.url.trim() ? raw.url : 'about:blank',
    snapshot_rev: Number(raw.snapshot_rev ?? raw.rev ?? 0),
    human_note: noteFromPayload,
  };
}

export async function fetchLiveEnclaves(config: DaemonClientConfig): Promise<EnclaveSummary[]> {
  if (isTauriRuntime() && window.__TAURI_INTERNALS__) {
    const rawList = await window.__TAURI_INTERNALS__.invoke<Record<string, unknown>[]>(
      'list_enclaves'
    );
    return Array.isArray(rawList) ? rawList.map(normalizeEnclaveSummary) : [];
  }

  const base = config.baseUrl.replace(/\/+$/, '');
  const data = await fetchJson<
    { enclaves?: Record<string, unknown>[] } | Record<string, unknown>[]
  >(`${base}/v1/enclaves`, config);
  const list = Array.isArray(data) ? data : (data?.enclaves ?? []);
  return list.map(normalizeEnclaveSummary);
}

export async function fetchLiveDaemonSnapshot(config: DaemonClientConfig): Promise<LiveSnapshot> {
  const started = performance.now();

  if (isTauriRuntime() && window.__TAURI_INTERNALS__) {
    const healthRaw = await window.__TAURI_INTERNALS__.invoke<Record<string, unknown>>(
      'daemon_health'
    );
    const latency = performance.now() - started;
    const health = normalizeHealthPayload(healthRaw, latency);

    let hands: HandSummary[] | null = null;
    let enclaves: EnclaveSummary[] | null = null;
    let license: LicenseStatusResponse | null = null;

    try {
      const handsRaw = await window.__TAURI_INTERNALS__.invoke<Record<string, unknown>[]>(
        'list_hands'
      );
      hands = Array.isArray(handsRaw) ? handsRaw.map(normalizeHandSummary) : [];
    } catch {
      hands = null;
    }

    try {
      const enclavesRaw = await window.__TAURI_INTERNALS__.invoke<Record<string, unknown>[]>(
        'list_enclaves'
      );
      enclaves = Array.isArray(enclavesRaw) ? enclavesRaw.map(normalizeEnclaveSummary) : [];
    } catch {
      enclaves = null;
    }

    try {
      const licenseRaw = await window.__TAURI_INTERNALS__.invoke<Record<string, unknown>>(
        'license_status'
      );
      license = normalizeLicenseStatus(licenseRaw, health.edition);
    } catch {
      license = buildLicenseStatus(health.edition);
    }

    return { health, hands, enclaves, license };
  }

  const base = config.baseUrl.replace(/\/+$/, '');
  const healthRaw = await fetchJson<Record<string, unknown>>(`${base}/v1/health`, config);
  const latency = performance.now() - started;
  const health = normalizeHealthPayload(healthRaw, latency);

  let hands: HandSummary[] | null = null;
  let enclaves: EnclaveSummary[] | null = null;
  let license: LicenseStatusResponse | null = null;

  try {
    const handsData = await fetchJson<
      { hands?: Record<string, unknown>[] } | Record<string, unknown>[]
    >(`${base}/v1/hands`, config);
    const rawList = Array.isArray(handsData) ? handsData : (handsData?.hands ?? []);
    hands = rawList.map(normalizeHandSummary);
  } catch {
    hands = null;
  }

  try {
    enclaves = await fetchLiveEnclaves(config);
  } catch {
    enclaves = null;
  }

  try {
    const licenseRaw = await fetchJson<Record<string, unknown>>(`${base}/v1/license`, config);
    license = normalizeLicenseStatus(licenseRaw, health.edition);
  } catch {
    license = buildLicenseStatus(health.edition);
  }

  return { health, hands, enclaves, license };
}

export async function requestLiveTakeover(
  config: DaemonClientConfig,
  handId: string,
  reason = 'Control Deck keyboard takeover'
): Promise<TakeoverResult> {
  if (isTauriRuntime() && window.__TAURI_INTERNALS__) {
    const raw = await window.__TAURI_INTERNALS__.invoke<Record<string, unknown>>('takeover_hand', {
      handId,
      reason,
    });
    return normalizeTakeoverResult(raw ?? {}, handId);
  }
  const base = config.baseUrl.replace(/\/+$/, '');
  const raw = await fetchJson<Record<string, unknown>>(
    `${base}/v1/hands/${encodeURIComponent(handId)}/takeover`,
    config,
    {
      method: 'POST',
      body: JSON.stringify({ reason }),
    }
  );
  return normalizeTakeoverResult(raw ?? {}, handId);
}

export async function requestLiveResume(
  config: DaemonClientConfig,
  handId: string,
  humanNote: string,
  refreshSnapshot: boolean
): Promise<ResumeResult> {
  const cleanNote = humanNote.trim() || null;
  if (isTauriRuntime() && window.__TAURI_INTERNALS__) {
    const raw = await window.__TAURI_INTERNALS__.invoke<Record<string, unknown>>('resume_hand', {
      handId,
      humanNote: cleanNote,
      snapshot: refreshSnapshot,
    });
    return normalizeResumeResult(raw ?? {}, handId, humanNote);
  }
  const base = config.baseUrl.replace(/\/+$/, '');
  const raw = await fetchJson<Record<string, unknown>>(
    `${base}/v1/hands/${encodeURIComponent(handId)}/resume`,
    config,
    {
      method: 'POST',
      body: JSON.stringify({
        snapshot: refreshSnapshot,
        human_note: cleanNote ?? undefined,
        note: cleanNote ?? undefined,
      }),
    }
  );
  return normalizeResumeResult(raw ?? {}, handId, humanNote);
}

export async function requestLiveHibernate(
  config: DaemonClientConfig,
  handId: string
): Promise<HibernateResult> {
  const raw =
    isTauriRuntime() && window.__TAURI_INTERNALS__
      ? await window.__TAURI_INTERNALS__.invoke<Record<string, unknown>>('hibernate_hand', {
          handId,
        })
      : await fetchJson<Record<string, unknown>>(
          `${config.baseUrl.replace(/\/+$/, '')}/v1/hands/${encodeURIComponent(handId)}/hibernate`,
          config,
          { method: 'POST' }
        );

  return {
    hand_id: String(raw?.hand_id ?? handId),
    state: normalizeHandState(raw?.state, 'Hibernated'),
    checkpoint_saved:
      typeof raw?.checkpoint_saved === 'boolean' ? raw.checkpoint_saved : undefined,
    freed_rss_mb: typeof raw?.freed_rss_mb === 'number' ? raw.freed_rss_mb : undefined,
  };
}

export async function requestLiveClose(
  config: DaemonClientConfig,
  handId: string
): Promise<CloseHandResult> {
  const raw =
    isTauriRuntime() && window.__TAURI_INTERNALS__
      ? await window.__TAURI_INTERNALS__.invoke<Record<string, unknown>>('close_hand', {
          handId,
        })
      : await fetchJson<Record<string, unknown>>(
          `${config.baseUrl.replace(/\/+$/, '')}/v1/hands/${encodeURIComponent(handId)}`,
          config,
          { method: 'DELETE' }
        );

  return {
    hand_id: String(raw?.hand_id ?? handId),
    state: normalizeHandState(raw?.state, 'Closed'),
    freed_rss_mb: typeof raw?.freed_rss_mb === 'number' ? raw.freed_rss_mb : undefined,
  };
}
