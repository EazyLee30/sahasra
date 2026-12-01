import type {
  ApiEnvelope,
  Edition,
  HandSummary,
  HealthResponse,
  LicenseStatusResponse,
  RamBudgetSummary,
  ResumeResult,
  TakeoverResult,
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
    window.clearTimeout(timer);
  }
}

export interface LiveSnapshot {
  health: HealthResponse;
  hands: HandSummary[] | null;
  license: LicenseStatusResponse | null;
}

function normalizeHealthPayload(raw: Record<string, unknown>, latencyMs: number): HealthResponse {
  const budgetRaw = (raw.ram_budget as Record<string, unknown> | undefined) ?? {};
  const usedMb = Number(budgetRaw.used_mb ?? raw.used_mb ?? 0);
  const limitMb = Math.max(1, Number(budgetRaw.limit_mb ?? raw.ram_budget_mb ?? 4096));
  const ratio = Math.min(1, usedMb / limitMb);
  const watermark: RamBudgetSummary['watermark'] =
    ratio >= 0.85 ? 'hard' : ratio >= 0.7 ? 'soft' : 'normal';

  const editionRaw = String(raw.edition ?? 'community').toLowerCase();
  const edition: Edition =
    editionRaw === 'pro' || editionRaw === 'team' || editionRaw === 'cloud_hybrid'
      ? editionRaw
      : 'community';

  return {
    status: raw.status === 'degraded' ? 'degraded' : 'ok',
    daemon_version: String(raw.daemon_version ?? raw.version ?? '0.1.0-alpha'),
    pid: Number(raw.pid ?? 0),
    uptime_sec: Number(raw.uptime_sec ?? 0),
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

export async function fetchLiveDaemonSnapshot(config: DaemonClientConfig): Promise<LiveSnapshot> {
  const started = performance.now();

  if (isTauriRuntime() && window.__TAURI_INTERNALS__) {
    const healthRaw = await window.__TAURI_INTERNALS__.invoke<Record<string, unknown>>('daemon_health');
    const latency = performance.now() - started;
    const health = normalizeHealthPayload(healthRaw, latency);

    let hands: HandSummary[] | null = null;
    let license: LicenseStatusResponse | null = null;

    try {
      hands = await window.__TAURI_INTERNALS__.invoke<HandSummary[]>('list_hands');
    } catch {
      hands = null;
    }

    try {
      license = await window.__TAURI_INTERNALS__.invoke<LicenseStatusResponse>('license_status');
    } catch {
      license = buildLicenseStatus(health.edition);
    }

    return { health, hands, license };
  }

  const base = config.baseUrl.replace(/\/+$/, '');
  const healthRaw = await fetchJson<Record<string, unknown>>(`${base}/v1/health`, config);
  const latency = performance.now() - started;
  const health = normalizeHealthPayload(healthRaw, latency);

  let hands: HandSummary[] | null = null;
  let license: LicenseStatusResponse | null = null;

  try {
    const handsData = await fetchJson<{ hands?: HandSummary[] } | HandSummary[]>(
      `${base}/v1/hands`,
      config
    );
    hands = Array.isArray(handsData) ? handsData : (handsData.hands ?? []);
  } catch {
    hands = null;
  }

  try {
    license = await fetchJson<LicenseStatusResponse>(`${base}/v1/license`, config);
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
  if (isTauriRuntime() && window.__TAURI_INTERNALS__) {
    return window.__TAURI_INTERNALS__.invoke<TakeoverResult>('takeover_hand', {
      handId,
      reason,
    });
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
  if (isTauriRuntime() && window.__TAURI_INTERNALS__) {
    return window.__TAURI_INTERNALS__.invoke<ResumeResult>('resume_hand', {
      handId,
      humanNote: humanNote.trim() || null,
      snapshot: refreshSnapshot,
    });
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
