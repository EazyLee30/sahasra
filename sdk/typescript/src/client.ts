import { apiErrorFromResponse, extractRequestId, SahasraApiError } from './errors.ts';
import { checkActions, checkExecution, checkOperationId, checkProgress, executionHandId } from './execution.ts';
import {
  subscribeEvents,
  subscribeScreencast,
  type SubscribeEventsOptions,
  type SubscribeScreencastOptions,
} from './events.ts';
import type {
  ActivateLicenseRequest,
  ActRequest,
  ActResponse,
  ApiEnvelope,
  ApiResponseResult,
  ApproveDagNodeRequest,
  AuditExportResponse,
  AuditRecord,
  BroadcastMultiCursorRequest,
  BroadcastReceipt,
  BrowserDialogResolution,
  BrowserDialogStatus,
  BrowserDownload,
  BrowserDownloadCommand,
  BrowserDownloadContent,
  BrowserDownloadList,
  CallMcpHandRequest,
  CloudNodeSpec,
  ConsoleLogResponse,
  ConsoleQuery,
  CreateHandRequest,
  CreateMultiCursorGroupRequest,
  DaemonEvent,
  DagNodeSpec,
  DagRunSummary,
  DeleteHandResponse,
  DeleteScriptResponse,
  DesktopActionResult,
  EnclaveIsolationReport,
  EnclaveProxyStatus,
  EngineMatrixReport,
  ExecuteRequest,
  ExecuteResponse,
  ExecutionProgress,
  ExportAuditQuery,
  FleetPlacementDecision,
  FleetSnapshot,
  HandId,
  HandSummary,
  HandTabs,
  HealthResponse,
  HibernateHandRequest,
  HibernateHandResponse,
  HumanInputRequest,
  HumanInputResponse,
  InvokeApiHandRequest,
  LicenseStatusResponse,
  LicenseVerifyResponse,
  ListAuditQuery,
  ListHandsQuery,
  McpToolCallResult,
  MigrateHandRequest,
  MigrationReport,
  MintRbacTokenRequest,
  MintTokenResponse,
  MultiCursorFollowerSpec,
  MultiCursorGroupSummary,
  NavigateRequest,
  NavigateResponse,
  NetworkDetailResponse,
  NetworkLogResponse,
  ResolveBrowserDialog,
  NetworkQuery,
  CancelScheduleResponse,
  CompleteScheduleRequest,
  ConfigReloadRequest,
  ConfigReloadResponse,
  CreateScheduleRequest,
  OtaApplyRequest,
  OtaApplyResponse,
  OtaAutoPolicy,
  OtaCheckRequest,
  OtaCheckResponse,
  OtaRollbackResponse,
  OtaStageRequest,
  OtaStageResponse,
  OtaStatusResponse,
  PdfExportRequest,
  PdfExportResponse,
  PlanFleetPlacementRequest,
  ProtocolPipelineSpec,
  RamGovernorEnforceRequest,
  RamGovernorEnforceResponse,
  RamGovernorStatus,
  RbacStatusResponse,
  RegisterFleetNodeRequest,
  RemoveFleetNodeResponse,
  ResumeDagRunRequest,
  ResumeHandResponse,
  ResumeRequest,
  RunDesktopActionRequest,
  ScheduleTaskSummary,
  ScreencastWireFrame,
  ScreenshotRequest,
  ScreenshotResponse,
  ScriptRecord,
  ScriptRecordingStatus,
  ScriptRunRequest,
  ScriptRunResult,
  ScriptSummary,
  ShutdownDaemonRequest,
  ShutdownDaemonResponse,
  SnapshotRequest,
  SnapshotResponse,
  TabRequest,
  StartDagRunRequest,
  StartEnclaveProxyRequest,
  StartScriptRecordingRequest,
  StopScriptRecordingRequest,
  StopScriptRecordingResponse,
  SwarmRunRequest,
  SwarmRunStatus,
  TakeoverRequest,
  TakeoverResponse,
  UpsertScriptRequest,
  VerifyLicenseRequest,
} from './types.ts';

/** Configuration options for {@link SahasraClient}. */
export interface SahasraClientOptions {
  /**
   * Path to the local `sahasrad` Unix Domain Socket (e.g. `~/.sahasra/sahasrad.sock`).
   * Uses Bun's native UDS `fetch(url, { unix: socketPath })` against `http://localhost`.
   */
  socketPath?: string;
  /** HTTP base URL for `sahasrad` (e.g. `http://127.0.0.1:8787`). */
  baseUrl?: string;
  /** Optional bearer token sent as `Authorization: Bearer <token>`. */
  bearerToken?: string;
  /** Optional default request timeout in milliseconds. */
  timeoutMs?: number;
  /** Default headers merged into every request. */
  headers?: Record<string, string>;
  /** Custom `fetch` implementation (defaults to `globalThis.fetch`). */
  fetch?: typeof fetch;
}

/** Per-call request overrides accepted as the optional trailing argument to client methods. */
export interface RequestOptions {
  signal?: AbortSignal;
  timeoutMs?: number;
  headers?: Record<string, string>;
}

/** Trailing call argument accepting either an `AbortSignal` directly or {@link RequestOptions}. */
export type CallSignalOrOptions = AbortSignal | RequestOptions;

/** Options for {@link SahasraClient.subscribeEvents} (inherits client URL, token, and headers). */
export type ClientSubscribeEventsOptions = Omit<SubscribeEventsOptions, 'baseUrl'> & {
  baseUrl?: string;
};

/** Options for {@link SahasraClient.subscribeScreencast} (inherits client URL, socketPath, token, and headers). */
export type ClientSubscribeScreencastOptions = Omit<SubscribeScreencastOptions, 'baseUrl'> & {
  baseUrl?: string;
};

type BunRequestInit = RequestInit & {
  unix?: string;
};

function isRecord(value: unknown): value is Record<string, unknown> {
  return typeof value === 'object' && value !== null && !Array.isArray(value);
}

function isApiEnvelope(value: unknown): value is ApiEnvelope<unknown> {
  return isRecord(value) && typeof value['ok'] === 'boolean';
}

function isAbortSignal(value: CallSignalOrOptions): value is AbortSignal {
  return typeof (value as AbortSignal).aborted === 'boolean';
}

function normalizeRequestOptions(arg?: CallSignalOrOptions): RequestOptions {
  if (arg === undefined) {
    return {};
  }
  return isAbortSignal(arg) ? { signal: arg } : arg;
}

function normalizeBaseUrl(url: string): string {
  return url.replace(/\/+$/, '');
}

function readProcessEnv(): Record<string, string | undefined> | undefined {
  const maybeGlobal = globalThis as {
    process?: { env?: Record<string, string | undefined> };
  };
  return maybeGlobal.process?.env;
}

function resolveDefaultTransport(): {
  socketPath?: string;
  baseUrl: string;
  wsBaseUrl?: string;
} {
  const env = readProcessEnv();
  const envSocket = env?.['SAHASRA_SOCKET']?.trim();
  if (envSocket) {
    return { socketPath: envSocket, baseUrl: 'http://localhost' };
  }

  const envBaseUrl = env?.['SAHASRA_BASE_URL']?.trim();
  if (envBaseUrl) {
    const normalized = normalizeBaseUrl(envBaseUrl);
    return { baseUrl: normalized, wsBaseUrl: normalized };
  }

  const envDebugHttp = env?.['SAHASRA_DEBUG_HTTP']?.trim();
  if (envDebugHttp) {
    const withScheme = /^https?:\/\//i.test(envDebugHttp)
      ? envDebugHttp
      : `http://${envDebugHttp}`;
    const normalized = normalizeBaseUrl(withScheme);
    return { baseUrl: normalized, wsBaseUrl: normalized };
  }

  const envHome = env?.['SAHASRA_HOME']?.trim();
  if (envHome) {
    return {
      socketPath: `${envHome.replace(/\/+$/, '')}/sahasrad.sock`,
      baseUrl: 'http://localhost',
    };
  }

  const userHome = env?.['HOME']?.trim();
  if (userHome) {
    return {
      socketPath: `${userHome.replace(/\/+$/, '')}/.sahasra/sahasrad.sock`,
      baseUrl: 'http://localhost',
    };
  }

  return {
    baseUrl: 'http://127.0.0.1:8787',
    wsBaseUrl: 'http://127.0.0.1:8787',
  };
}

function createCombinedSignal(
  timeoutMs: number | undefined,
  externalSignal: AbortSignal | undefined,
): {
  signal: AbortSignal | undefined;
  cleanup: () => void;
  didTimeout: () => boolean;
} {
  if (timeoutMs === undefined && externalSignal === undefined) {
    return { signal: undefined, cleanup: () => {}, didTimeout: () => false };
  }
  if (timeoutMs === undefined) {
    return { signal: externalSignal, cleanup: () => {}, didTimeout: () => false };
  }

  const controller = new AbortController();
  let timedOut = false;

  const onExternalAbort = (): void => {
    controller.abort(externalSignal?.reason);
  };

  if (externalSignal) {
    if (externalSignal.aborted) {
      controller.abort(externalSignal.reason);
      return { signal: controller.signal, cleanup: () => {}, didTimeout: () => false };
    }
    externalSignal.addEventListener('abort', onExternalAbort, { once: true });
  }

  const timer = setTimeout(() => {
    timedOut = true;
    controller.abort(new Error(`Sahasra API request timed out after ${timeoutMs}ms`));
  }, timeoutMs);

  return {
    signal: controller.signal,
    cleanup: () => {
      clearTimeout(timer);
      externalSignal?.removeEventListener('abort', onExternalAbort);
    },
    didTimeout: () => timedOut,
  };
}

function encodePathSegment(value: string, label: string): string {
  if (value.length === 0) {
    throw new SahasraApiError({
      code: 'INVALID_CONFIG',
      message: `${label} must not be empty`,
      httpStatus: 0,
      retryable: false,
    });
  }
  return encodeURIComponent(value);
}

function buildUrl(
  baseUrl: string,
  path: string,
  query?: Record<string, string | number | boolean | null | undefined>,
): string {
  const url = new URL(`${baseUrl}${path}`);
  if (query) {
    for (const [key, value] of Object.entries(query)) {
      if (value !== undefined && value !== null) {
        url.searchParams.set(key, String(value));
      }
    }
  }
  return url.toString();
}

function unwrapCollection<T>(
  data: unknown,
  wrappedKey: string,
  endpoint: string,
): T[] {
  if (Array.isArray(data)) {
    return data as T[];
  }
  if (isRecord(data) && Array.isArray(data[wrappedKey])) {
    return data[wrappedKey] as T[];
  }
  throw new SahasraApiError({
    code: 'PROTOCOL_ERROR',
    message: `Expected array or { ${wrappedKey}: [...] } payload from ${endpoint}`,
    httpStatus: 502,
    retryable: false,
    details: data,
  });
}

function normalizeDagNodeSpec(node: DagNodeSpec): Record<string, unknown> {
  if (isRecord(node.kind)) {
    const { kind: nestedKind, ...nestedFields } = node.kind;
    const out: Record<string, unknown> = { ...nestedFields };
    for (const [key, value] of Object.entries(node)) {
      if (key === 'kind' || value === undefined) continue;
      out[key] = value;
    }
    out.kind = nestedKind;
    return out;
  }
  return { ...node };
}

function normalizeStartDagRunRequest(req: StartDagRunRequest): Record<string, unknown> {
  const { workflow_name, name, nodes, ...rest } = req;
  const out: Record<string, unknown> = {
    ...rest,
    nodes: Array.isArray(nodes) ? nodes.map(normalizeDagNodeSpec) : nodes,
  };
  if (name !== undefined) {
    out.name = name;
  } else if (workflow_name !== undefined) {
    out.name = workflow_name;
  }
  return out;
}

function normalizeMultiCursorFollower(
  entry: HandId | MultiCursorFollowerSpec,
): Record<string, unknown> {
  if (typeof entry === 'string') {
    return { hand_id: entry };
  }
  const { variables, vars, ...rest } = entry;
  const out: Record<string, unknown> = { ...rest };
  if (variables !== undefined || vars !== undefined) {
    out.vars = {
      ...(isRecord(variables) ? (variables as Record<string, string>) : {}),
      ...(isRecord(vars) ? (vars as Record<string, string>) : {}),
    };
  }
  return out;
}

function normalizeCreateMultiCursorGroupRequest(
  req: CreateMultiCursorGroupRequest,
): Record<string, unknown> {
  const out: Record<string, unknown> = { ...req };
  if (Array.isArray(req.followers)) {
    out.followers = req.followers.map(normalizeMultiCursorFollower);
  }
  return out;
}

function normalizeBroadcastMultiCursorRequest(
  req: BroadcastMultiCursorRequest,
): Record<string, unknown> {
  const { variables, extra_vars, extra_secrets, ...rest } = req;
  const out: Record<string, unknown> = { ...rest };
  let resolvedExtraVars: Record<string, string> | undefined;
  if (isRecord(variables)) {
    const mapped: Record<string, string> = {};
    for (const [key, value] of Object.entries(variables)) {
      if (typeof value === 'string') {
        mapped[key] = value;
      } else if (isRecord(value)) {
        for (const [innerKey, innerVal] of Object.entries(value)) {
          if (typeof innerVal === 'string') {
            mapped[innerKey] = innerVal;
          }
        }
      }
    }
    if (Object.keys(mapped).length > 0) {
      resolvedExtraVars = mapped;
    }
  }
  if (extra_vars !== undefined) {
    resolvedExtraVars = { ...(resolvedExtraVars ?? {}), ...extra_vars };
  }
  if (resolvedExtraVars !== undefined) {
    out.extra_vars = resolvedExtraVars;
  }
  if (extra_secrets !== undefined) {
    out.extra_secrets = extra_secrets;
  }
  return out;
}

function normalizeStartEnclaveProxyRequest(
  req?: StartEnclaveProxyRequest,
): Record<string, unknown> {
  if (!req) {
    return {};
  }
  const { basic_auth, ...rest } = req;
  const out: Record<string, unknown> = { ...rest };
  if (basic_auth && isRecord(basic_auth)) {
    if (out.upstream_username === undefined && typeof basic_auth.username === 'string') {
      out.upstream_username = basic_auth.username;
    }
    if (out.upstream_password === undefined && typeof basic_auth.password === 'string') {
      out.upstream_password = basic_auth.password;
    }
  }
  return out;
}

function normalizeProtocolPipelineStep(step: unknown): unknown {
  if (!isRecord(step)) {
    return step;
  }
  const { id, extract_headers, ...rest } = step;
  const out: Record<string, unknown> = { ...rest };
  const hasName = typeof out.name === 'string' && out.name.trim().length > 0;
  if (!hasName && typeof id === 'string' && id.trim().length > 0) {
    out.name = id;
  }
  if (isRecord(extract_headers)) {
    const existing = isRecord(out.extract_header)
      ? (out.extract_header as Record<string, string>)
      : {};
    out.extract_header = {
      ...(extract_headers as Record<string, string>),
      ...existing,
    };
  }
  return out;
}

function normalizeProtocolPipeline(pipeline: ProtocolPipelineSpec): Record<string, unknown> {
  const out: Record<string, unknown> = { ...pipeline };
  if (Array.isArray(pipeline.steps)) {
    out.steps = pipeline.steps.map(normalizeProtocolPipelineStep);
  }
  return out;
}

/**
 * Zero-dependency TypeScript client for the Sahasra Control Plane (`sahasrad`).
 *
 * Supports local Unix Domain Sockets (via Bun native `fetch(..., { unix })`),
 * loopback/remote HTTP with optional Bearer authentication, and live WebSocket
 * event streaming over `/v1/events`.
 */
export class SahasraClient {
  readonly socketPath?: string;
  readonly baseUrl: string;
  readonly timeoutMs?: number;

  private readonly wsBaseUrl?: string;
  private readonly bearerToken?: string;
  private readonly defaultHeaders?: Record<string, string>;
  private readonly fetchImpl: typeof fetch;

  constructor(options: SahasraClientOptions = {}) {
    if (options.socketPath && options.socketPath.trim().length > 0) {
      this.socketPath = options.socketPath.trim();
      this.baseUrl = options.baseUrl ? normalizeBaseUrl(options.baseUrl) : 'http://localhost';
      this.wsBaseUrl = options.baseUrl ? normalizeBaseUrl(options.baseUrl) : undefined;
    } else if (options.baseUrl && options.baseUrl.trim().length > 0) {
      this.baseUrl = normalizeBaseUrl(options.baseUrl.trim());
      this.wsBaseUrl = this.baseUrl;
    } else {
      const defaults = resolveDefaultTransport();
      this.socketPath = defaults.socketPath;
      this.baseUrl = defaults.baseUrl;
      this.wsBaseUrl = defaults.wsBaseUrl;
    }

    if (options.bearerToken !== undefined) {
      this.bearerToken = options.bearerToken;
    }
    if (options.timeoutMs !== undefined) {
      this.timeoutMs = options.timeoutMs;
    }
    if (options.headers !== undefined) {
      this.defaultHeaders = { ...options.headers };
    }
    this.fetchImpl = options.fetch ?? globalThis.fetch;
  }

  /** `GET /v1/health` — Daemon health, uptime, RAM budget, and active Hand counts. */
  async health(options?: CallSignalOrOptions): Promise<HealthResponse> {
    return this.request<HealthResponse>('GET', '/v1/health', undefined, options);
  }

  /** `GET /v1/license` — Active Open-Core edition, license claims, and entitled features. */
  async license(options?: CallSignalOrOptions): Promise<LicenseStatusResponse> {
    return this.request<LicenseStatusResponse>('GET', '/v1/license', undefined, options);
  }

  /** `GET /v1/hands` — Lists managed Hands, with optional state/enclave filters. */
  async listHands(
    query?: ListHandsQuery,
    options?: CallSignalOrOptions,
  ): Promise<HandSummary[]> {
    const data = await this.request<HandSummary[] | { hands: HandSummary[] }>(
      'GET',
      '/v1/hands',
      {
        query: query
          ? {
              state: query.state,
              enclave: query.enclave,
              include_hibernated: query.include_hibernated,
            }
          : undefined,
      },
      options,
    );
    return unwrapCollection<HandSummary>(data, 'hands', 'GET /v1/hands');
  }

  /** `POST /v1/hands` — Creates and launches a new managed Hand. */
  async createHand(
    req: CreateHandRequest,
    options?: CallSignalOrOptions,
  ): Promise<HandSummary> {
    return this.request<HandSummary>('POST', '/v1/hands', { body: req }, options);
  }

  /** `GET /v1/hands/{id}` — Fetches the current summary for a single Hand. */
  async getHand(handId: HandId, options?: CallSignalOrOptions): Promise<HandSummary> {
    const id = encodePathSegment(handId, 'handId');
    return this.request<HandSummary>('GET', `/v1/hands/${id}`, undefined, options);
  }

  /** Lists page tabs and popups in the Hand's Chromium context. */
  async listTabs(handId: HandId, options?: CallSignalOrOptions): Promise<HandTabs> {
    const id = encodePathSegment(handId, 'handId');
    return this.request<HandTabs>('GET', `/v1/hands/${id}/tabs`, undefined, options);
  }

  /** Selects, opens, or closes a page tab owned by the Hand. */
  async changeTab(
    handId: HandId,
    req: TabRequest,
    options?: CallSignalOrOptions,
  ): Promise<HandTabs> {
    const id = encodePathSegment(handId, 'handId');
    return this.request<HandTabs>('POST', `/v1/hands/${id}/tabs`, { body: req }, options);
  }

  /** `DELETE /v1/hands/{id}` — Closes a Hand and terminates its backing process. */
  async deleteHand(
    handId: HandId,
    options?: CallSignalOrOptions,
  ): Promise<DeleteHandResponse> {
    const id = encodePathSegment(handId, 'handId');
    return this.request<DeleteHandResponse>('DELETE', `/v1/hands/${id}`, undefined, options);
  }

  /** `POST /v1/hands/{id}/navigate` — Navigates a Hand to a URL or history step. */
  async navigate(
    handId: HandId,
    req: NavigateRequest,
    options?: CallSignalOrOptions,
  ): Promise<NavigateResponse> {
    const id = encodePathSegment(handId, 'handId');
    return this.request<NavigateResponse>(
      'POST',
      `/v1/hands/${id}/navigate`,
      { body: req },
      options,
    );
  }

  /** `POST /v1/hands/{id}/snapshot` — Captures a compact AXTree full snapshot or delta diff. */
  async snapshot(
    handId: HandId,
    req?: SnapshotRequest,
    options?: CallSignalOrOptions,
  ): Promise<SnapshotResponse> {
    const id = encodePathSegment(handId, 'handId');
    let body: Record<string, unknown> = {};
    if (req !== undefined) {
      const { includeIframes, ...rest } = req;
      body = { ...rest };
      if (body['include_iframes'] === undefined && includeIframes !== undefined) {
        body['include_iframes'] = includeIframes;
      }
    }
    return this.request<SnapshotResponse>(
      'POST',
      `/v1/hands/${id}/snapshot`,
      { body },
      options,
    );
  }

  /** `POST /v1/hands/{id}/act` — Executes an action payload on a Hand. */
  async act(
    handId: HandId,
    req: ActRequest,
    options?: CallSignalOrOptions,
  ): Promise<ActResponse> {
    checkActions(req);
    const id = encodePathSegment(handId, 'handId');
    return this.request<ActResponse>('POST', `/v1/hands/${id}/act`, { body: req }, options);
  }

  /** `POST /v1/hands/{id}/batch` — Executes a batched macro sequence of actions on a Hand. */
  async batch(
    handId: HandId,
    req: ActRequest,
    options?: CallSignalOrOptions,
  ): Promise<ActResponse> {
    checkActions(req);
    const id = encodePathSegment(handId, 'handId');
    return this.request<ActResponse>('POST', `/v1/hands/${id}/batch`, { body: req }, options);
  }

  /** Execute once. Query the operation ID after an ambiguous outcome before any further write. */
  async execute(
    handId: HandId,
    req: ExecuteRequest,
    options?: CallSignalOrOptions,
  ): Promise<ExecuteResponse> {
    checkExecution(req);
    const id = executionHandId(handId);
    const result = await this.request<ExecuteResponse>(
      'POST', `/v1/hands/${id}/execute`, { body: req }, options,
    );
    checkProgress(result.execution, req.operation_id);
    if ((req.return_diff && typeof result.diff !== 'string') || (req.return_snapshot && !result.snapshot)) {
      throw new SahasraApiError({
        code: 'PROTOCOL_ERROR', httpStatus: 502, message: 'Missing requested execution diff or snapshot',
        execution: result.execution,
      });
    }
    return result;
  }

  /** Read recorded progress without replaying any action. */
  async getOperation(
    handId: HandId,
    operationId: string,
    options?: CallSignalOrOptions,
  ): Promise<ExecutionProgress> {
    checkOperationId(operationId);
    const id = executionHandId(handId);
    const progress = await this.request<ExecutionProgress>(
      'GET', `/v1/hands/${id}/operations/${operationId}`, undefined, options,
    );
    checkProgress(progress, operationId);
    return progress;
  }

  /** `POST /v1/hands/{id}/takeover` — Triggers Zero-restart Takeover, freezing the agent queue. */
  async takeover(
    handId: HandId,
    req?: TakeoverRequest,
    options?: CallSignalOrOptions,
  ): Promise<TakeoverResponse> {
    const id = encodePathSegment(handId, 'handId');
    return this.request<TakeoverResponse>(
      'POST',
      `/v1/hands/${id}/takeover`,
      { body: req ?? {} },
      options,
    );
  }

  /** `POST /v1/hands/{id}/resume` — Releases takeover lock or wakes a hibernated Hand. */
  async resume(
    handId: HandId,
    req?: ResumeRequest,
    options?: CallSignalOrOptions,
  ): Promise<ResumeHandResponse> {
    const id = encodePathSegment(handId, 'handId');
    return this.request<ResumeHandResponse>(
      'POST',
      `/v1/hands/${id}/resume`,
      { body: req ?? {} },
      options,
    );
  }

  /** `POST /v1/hands/{id}/hibernate` — Hibernates a Hand, persisting a checkpoint and releasing child processes. */
  async hibernateHand(
    handId: HandId,
    req?: HibernateHandRequest,
    options?: CallSignalOrOptions,
  ): Promise<HibernateHandResponse> {
    const id = encodePathSegment(handId, 'handId');
    return this.request<HibernateHandResponse>(
      'POST',
      `/v1/hands/${id}/hibernate`,
      { body: req ?? {} },
      options,
    );
  }

  /** `POST /v1/hands/{id}/migrate` — Migrates a Hand between `eco` and `full` engine modes. */
  async migrateHand(
    handId: HandId,
    req: MigrateHandRequest,
    options?: CallSignalOrOptions,
  ): Promise<MigrationReport> {
    const id = encodePathSegment(handId, 'handId');
    const raw = await this.request<Record<string, unknown>>(
      'POST',
      `/v1/hands/${id}/migrate`,
      { body: req },
      options,
    );
    const sourceMode = (raw.source_mode ?? raw.from_mode ?? req.target_mode) as MigrationReport['source_mode'];
    const targetMode = (raw.target_mode ?? raw.to_mode ?? req.target_mode) as MigrationReport['target_mode'];
    const sourceEngine = (raw.source_engine ?? raw.from_engine ?? 'chromium') as MigrationReport['source_engine'];
    const targetEngine = (raw.target_engine ?? raw.to_engine ?? 'chromium') as MigrationReport['target_engine'];
    const migrated = typeof raw.migrated === 'boolean' ? raw.migrated : true;
    const cookiesMigrated =
      typeof raw.cookies_migrated === 'number' ? raw.cookies_migrated : 0;
    const localStorageMigrated =
      typeof raw.local_storage_keys_migrated === 'number'
        ? raw.local_storage_keys_migrated
        : typeof raw.local_storage_migrated === 'number'
          ? raw.local_storage_migrated
          : 0;
    const localStorageTotal =
      typeof raw.local_storage_keys_total === 'number'
        ? raw.local_storage_keys_total
        : typeof raw.local_storage_total === 'number'
          ? raw.local_storage_total
          : undefined;
    const warnings = Array.isArray(raw.warnings)
      ? raw.warnings.filter((w): w is string => typeof w === 'string')
      : [];
    const nonMigratableItems = Array.isArray(raw.non_migratable_items)
      ? raw.non_migratable_items.filter((w): w is string => typeof w === 'string')
      : undefined;
    const elapsedMs =
      typeof raw.elapsed_ms === 'number'
        ? raw.elapsed_ms
        : typeof raw.duration_ms === 'number'
          ? raw.duration_ms
          : undefined;

    return {
      ...(raw as unknown as MigrationReport),
      hand_id: (typeof raw.hand_id === 'string' ? raw.hand_id : handId),
      source_mode: sourceMode,
      target_mode: targetMode,
      source_engine: sourceEngine,
      target_engine: targetEngine,
      migrated,
      url: typeof raw.url === 'string' ? raw.url : null,
      cookies_migrated: cookiesMigrated,
      local_storage_keys_migrated: localStorageMigrated,
      ...(localStorageTotal !== undefined ? { local_storage_keys_total: localStorageTotal } : {}),
      warnings,
      ...(nonMigratableItems !== undefined ? { non_migratable_items: nonMigratableItems } : {}),
      ...(elapsedMs !== undefined ? { elapsed_ms: elapsedMs } : {}),
    };
  }

  /** `POST /v1/swarms` — Submits a concurrent Swarm scatter-gather run. */
  async startSwarmRun(
    req: SwarmRunRequest,
    options?: CallSignalOrOptions,
  ): Promise<SwarmRunStatus> {
    return this.request<SwarmRunStatus>('POST', '/v1/swarms', { body: req }, options);
  }

  /** `GET /v1/swarms/{id}` — Fetches aggregated status and per-task results for a Swarm run. */
  async getSwarmRun(
    swarmId: string,
    options?: CallSignalOrOptions,
  ): Promise<SwarmRunStatus> {
    const id = encodePathSegment(swarmId, 'swarmId');
    return this.request<SwarmRunStatus>('GET', `/v1/swarms/${id}`, undefined, options);
  }

  /** `GET /v1/swarms` — Lists active and recent Swarm runs. */
  async listSwarmRuns(options?: CallSignalOrOptions): Promise<SwarmRunStatus[]> {
    const data = await this.request<SwarmRunStatus[] | { swarms: SwarmRunStatus[] }>(
      'GET',
      '/v1/swarms',
      undefined,
      options,
    );
    return unwrapCollection<SwarmRunStatus>(data, 'swarms', 'GET /v1/swarms');
  }

  /** `POST /v1/dags/runs` — Starts a workflow DAG run with topological waves and optional approval gates. */
  async startDagRun(
    req: StartDagRunRequest,
    options?: CallSignalOrOptions,
  ): Promise<DagRunSummary> {
    return this.request<DagRunSummary>(
      'POST',
      '/v1/dags/runs',
      { body: normalizeStartDagRunRequest(req) },
      options,
    );
  }

  /** `GET /v1/dags/runs` — Lists active and historical workflow DAG runs. */
  async listDagRuns(options?: CallSignalOrOptions): Promise<DagRunSummary[]> {
    const data = await this.request<DagRunSummary[] | { runs: DagRunSummary[] }>(
      'GET',
      '/v1/dags/runs',
      undefined,
      options,
    );
    return unwrapCollection<DagRunSummary>(data, 'runs', 'GET /v1/dags/runs');
  }

  /** `GET /v1/dags/runs/{id}` — Fetches the latest outcome and checkpoint for a workflow DAG run. */
  async getDagRun(runId: string, options?: CallSignalOrOptions): Promise<DagRunSummary> {
    const id = encodePathSegment(runId, 'runId');
    return this.request<DagRunSummary>('GET', `/v1/dags/runs/${id}`, undefined, options);
  }

  /** `POST /v1/dags/runs/{id}/approve` — Records a reviewer approval or rejection for a paused DAG gate. */
  async approveDagNode(
    runId: string,
    req: ApproveDagNodeRequest,
    options?: CallSignalOrOptions,
  ): Promise<DagRunSummary> {
    const id = encodePathSegment(runId, 'runId');
    return this.request<DagRunSummary>(
      'POST',
      `/v1/dags/runs/${id}/approve`,
      { body: req },
      options,
    );
  }

  /** `POST /v1/dags/runs/{id}/resume` — Resumes a paused or checkpointed workflow DAG run. */
  async resumeDagRun(
    runId: string,
    req?: ResumeDagRunRequest,
    options?: CallSignalOrOptions,
  ): Promise<DagRunSummary> {
    const id = encodePathSegment(runId, 'runId');
    return this.request<DagRunSummary>(
      'POST',
      `/v1/dags/runs/${id}/resume`,
      { body: req ?? {} },
      options,
    );
  }

  /** `POST /v1/multicursor/groups` — Creates a Multi-Cursor semantic broadcast sync group. */
  async createMultiCursorGroup(
    req: CreateMultiCursorGroupRequest,
    options?: CallSignalOrOptions,
  ): Promise<MultiCursorGroupSummary> {
    return this.request<MultiCursorGroupSummary>(
      'POST',
      '/v1/multicursor/groups',
      { body: normalizeCreateMultiCursorGroupRequest(req) },
      options,
    );
  }

  /** `GET /v1/multicursor/groups` — Lists registered Multi-Cursor sync groups. */
  async listMultiCursorGroups(
    options?: CallSignalOrOptions,
  ): Promise<MultiCursorGroupSummary[]> {
    const data = await this.request<
      MultiCursorGroupSummary[] | { groups: MultiCursorGroupSummary[] }
    >('GET', '/v1/multicursor/groups', undefined, options);
    return unwrapCollection<MultiCursorGroupSummary>(
      data,
      'groups',
      'GET /v1/multicursor/groups',
    );
  }

  /** `POST /v1/multicursor/groups/{id}/broadcast` — Broadcasts a templated semantic action to group followers. */
  async broadcastMultiCursor(
    groupId: string,
    req: BroadcastMultiCursorRequest,
    options?: CallSignalOrOptions,
  ): Promise<BroadcastReceipt> {
    const id = encodePathSegment(groupId, 'groupId');
    return this.request<BroadcastReceipt>(
      'POST',
      `/v1/multicursor/groups/${id}/broadcast`,
      { body: normalizeBroadcastMultiCursorRequest(req) },
      options,
    );
  }

  /** `POST /v1/enclaves/{name}/proxy/start` — Starts an enclave-scoped loopback proxy listener. */
  async startEnclaveProxy(
    enclave: string,
    req?: StartEnclaveProxyRequest,
    options?: CallSignalOrOptions,
  ): Promise<EnclaveProxyStatus> {
    const name = encodePathSegment(enclave, 'enclave');
    return this.request<EnclaveProxyStatus>(
      'POST',
      `/v1/enclaves/${name}/proxy/start`,
      { body: normalizeStartEnclaveProxyRequest(req) },
      options,
    );
  }

  /** `POST /v1/enclaves/{name}/proxy/stop` — Stops an active enclave loopback proxy listener. */
  async stopEnclaveProxy(
    enclave: string,
    options?: CallSignalOrOptions,
  ): Promise<EnclaveProxyStatus> {
    const name = encodePathSegment(enclave, 'enclave');
    return this.request<EnclaveProxyStatus>(
      'POST',
      `/v1/enclaves/${name}/proxy/stop`,
      { body: {} },
      options,
    );
  }

  /** `GET /v1/enclaves/{name}/proxy/status` — Retrieves status and telemetry counters for an enclave proxy. */
  async getEnclaveProxyStatus(
    enclave: string,
    options?: CallSignalOrOptions,
  ): Promise<EnclaveProxyStatus> {
    const name = encodePathSegment(enclave, 'enclave');
    return this.request<EnclaveProxyStatus>(
      'GET',
      `/v1/enclaves/${name}/proxy/status`,
      undefined,
      options,
    );
  }

  /** `POST /v1/shutdown` — Requests graceful or forced shutdown of the `sahasrad` daemon. */
  async shutdownDaemon(
    req?: ShutdownDaemonRequest,
    options?: CallSignalOrOptions,
  ): Promise<ShutdownDaemonResponse> {
    return this.request<ShutdownDaemonResponse>(
      'POST',
      '/v1/shutdown',
      { body: req ?? {} },
      options,
    );
  }

  /** `GET /v1/audit` — Queries structured control-plane audit records. */
  async listAudit(
    query?: ListAuditQuery,
    options?: CallSignalOrOptions,
  ): Promise<AuditRecord[]> {
    const data = await this.request<AuditRecord[] | { records: AuditRecord[] }>(
      'GET',
      '/v1/audit',
      {
        query: query
          ? {
              enclave: query.enclave,
              hand_id: query.hand_id,
              actor: query.actor,
              action: query.action,
              outcome: query.outcome,
              limit: query.limit,
              since: query.since,
            }
          : undefined,
      },
      options,
    );
    return unwrapCollection<AuditRecord>(data, 'records', 'GET /v1/audit');
  }

  /** `WS /v1/events` — Subscribes to the live `DaemonEvent` WebSocket stream. */
  subscribeEvents(options: ClientSubscribeEventsOptions = {}): AsyncIterable<DaemonEvent> {
    const mergedHeaders: Record<string, string> = {
      ...(this.defaultHeaders ?? {}),
      ...(options.headers ?? {}),
    };
    const effectiveBaseUrl = options.baseUrl ?? this.wsBaseUrl;

    if (!options.url && !effectiveBaseUrl && !options.webSocketFactory) {
      throw new SahasraApiError({
        code: 'INVALID_CONFIG',
        message:
          'WebSocket event subscription requires an HTTP/WS `baseUrl` or `url` (WebSocket over Unix Domain Socket is not supported by standard WebSocket clients)',
        httpStatus: 0,
        retryable: false,
        hint: 'Pass `baseUrl` to SahasraClient or pass `url`/`baseUrl` directly to `subscribeEvents(...)`.',
      });
    }

    return subscribeEvents({
      ...options,
      baseUrl: effectiveBaseUrl,
      bearerToken: options.bearerToken ?? this.bearerToken,
      headers: Object.keys(mergedHeaders).length > 0 ? mergedHeaders : undefined,
    });
  }

  /** `WS /v1/hands/{id}/stream` — Subscribes to live {@link ScreencastWireFrame} frames for a Hand. */
  subscribeScreencast(
    handId: HandId,
    options: ClientSubscribeScreencastOptions = {},
  ): AsyncIterable<ScreencastWireFrame> {
    encodePathSegment(handId, 'handId');

    const mergedHeaders: Record<string, string> = {
      ...(this.defaultHeaders ?? {}),
      ...(options.headers ?? {}),
    };
    const effectiveBaseUrl =
      options.baseUrl ?? (options.socketPath ? undefined : this.wsBaseUrl);
    const effectiveSocketPath =
      options.url || effectiveBaseUrl ? undefined : (options.socketPath ?? this.socketPath);

    return subscribeScreencast(handId, {
      ...options,
      baseUrl: effectiveBaseUrl,
      socketPath: effectiveSocketPath,
      bearerToken: options.bearerToken ?? this.bearerToken,
      headers: Object.keys(mergedHeaders).length > 0 ? mergedHeaders : undefined,
    });
  }

  /** `POST /v1/hands/{id}/input` — Forwards a human pointer or keyboard input event to a Hand. */
  async sendHandInput(
    handId: HandId,
    req: HumanInputRequest,
    options?: CallSignalOrOptions,
  ): Promise<HumanInputResponse> {
    const id = encodePathSegment(handId, 'handId');
    return this.request<HumanInputResponse>(
      'POST',
      `/v1/hands/${id}/input`,
      { body: req },
      options,
    );
  }

  /** `GET /v1/governor/status` — Retrieves live RAM Governor watermark, usage, and eviction recommendations. */
  async getGovernorStatus(options?: CallSignalOrOptions): Promise<RamGovernorStatus> {
    return this.request<RamGovernorStatus>('GET', '/v1/governor/status', undefined, options);
  }

  /** `POST /v1/governor/enforce` — Runs a dry-run or live RAM Governor enforcement and eviction pass. */
  async enforceGovernor(
    req?: RamGovernorEnforceRequest,
    options?: CallSignalOrOptions,
  ): Promise<RamGovernorEnforceResponse> {
    return this.request<RamGovernorEnforceResponse>(
      'POST',
      '/v1/governor/enforce',
      { body: req ?? {} },
      options,
    );
  }

  /** `GET /v1/engines` — Returns the Phase 5 host browser/eco multi-engine capability matrix. */
  async getEngineMatrix(options?: CallSignalOrOptions): Promise<EngineMatrixReport> {
    return this.request<EngineMatrixReport>('GET', '/v1/engines', undefined, options);
  }

  /** `GET /v1/enclaves/{name}/isolation` — Returns honest L1/L2/L3 capability probe, preflight report, and L3 plan. */
  async getEnclaveIsolation(
    enclave: string,
    options?: CallSignalOrOptions,
  ): Promise<EnclaveIsolationReport> {
    const name = encodePathSegment(enclave, 'enclave');
    return this.request<EnclaveIsolationReport>(
      'GET',
      `/v1/enclaves/${name}/isolation`,
      undefined,
      options,
    );
  }

  /** `GET /v1/audit/export` — Exports tamper-evident SHA-256 hash-chained audit logs as JSONL or CSV. */
  async exportAudit(
    query?: ExportAuditQuery,
    options?: CallSignalOrOptions,
  ): Promise<AuditExportResponse> {
    return this.request<AuditExportResponse>(
      'GET',
      '/v1/audit/export',
      {
        query: query
          ? {
              format: query.format,
              enclave: query.enclave,
              limit: query.limit,
            }
          : undefined,
      },
      options,
    );
  }

  /** `POST /v1/hands/api/invoke` — Executes an Enclave-governed REST or GraphQL request via `ApiHand`. */
  async invokeApiHand(
    req: InvokeApiHandRequest,
    options?: CallSignalOrOptions,
  ): Promise<ApiResponseResult> {
    return this.request<ApiResponseResult>('POST', '/v1/hands/api/invoke', { body: req }, options);
  }

  /** `POST /v1/hands/mcp/call` — Invokes an allowlisted external MCP tool via `McpHand`. */
  async callMcpHand(
    req: CallMcpHandRequest,
    options?: CallSignalOrOptions,
  ): Promise<McpToolCallResult> {
    return this.request<McpToolCallResult>('POST', '/v1/hands/mcp/call', { body: req }, options);
  }

  /** `POST /v1/hands/desktop/action` — Executes a supervised OS GUI inspection or input action via `DesktopHand`. */
  async runDesktopAction(
    req: RunDesktopActionRequest,
    options?: CallSignalOrOptions,
  ): Promise<DesktopActionResult> {
    return this.request<DesktopActionResult>(
      'POST',
      '/v1/hands/desktop/action',
      { body: req },
      options,
    );
  }

  /** `POST /v1/license/activate` — Activates an offline Ed25519-signed `SAHASRA-LIC-V1` license key. */
  async activateLicense(
    req: ActivateLicenseRequest,
    options?: CallSignalOrOptions,
  ): Promise<LicenseStatusResponse> {
    return this.request<LicenseStatusResponse>(
      'POST',
      '/v1/license/activate',
      { body: req },
      options,
    );
  }

  /** `POST /v1/license/verify` — Verifies a `SAHASRA-LIC-V1` license key offline without mutating active state. */
  async verifyLicense(
    req: VerifyLicenseRequest,
    options?: CallSignalOrOptions,
  ): Promise<LicenseVerifyResponse> {
    return this.request<LicenseVerifyResponse>('POST', '/v1/license/verify', { body: req }, options);
  }

  /** `GET /v1/rbac/status` — Returns active RBAC authentication mode, token count, and caller roles. */
  async getRbacStatus(options?: CallSignalOrOptions): Promise<RbacStatusResponse> {
    return this.request<RbacStatusResponse>('GET', '/v1/rbac/status', undefined, options);
  }

  /** `POST /v1/rbac/tokens` — Mints a scoped bearer token for Team RBAC. */
  async mintRbacToken(
    req: MintRbacTokenRequest,
    options?: CallSignalOrOptions,
  ): Promise<MintTokenResponse> {
    return this.request<MintTokenResponse>('POST', '/v1/rbac/tokens', { body: req }, options);
  }

  /** `GET /v1/fleet/nodes` — Returns the current Cloud Hybrid fleet node snapshot and aggregate telemetry. */
  async getFleetSnapshot(options?: CallSignalOrOptions): Promise<FleetSnapshot> {
    return this.request<FleetSnapshot>('GET', '/v1/fleet/nodes', undefined, options);
  }

  /** `POST /v1/fleet/nodes` — Registers or updates a Cloud Hybrid fleet worker node. */
  async registerFleetNode(
    req: RegisterFleetNodeRequest,
    options?: CallSignalOrOptions,
  ): Promise<CloudNodeSpec> {
    return this.request<CloudNodeSpec>('POST', '/v1/fleet/nodes', { body: req }, options);
  }

  /** `DELETE /v1/fleet/nodes/{id}` — Removes a registered worker node from the Cloud Hybrid fleet. */
  async removeFleetNode(
    nodeId: string,
    options?: CallSignalOrOptions,
  ): Promise<RemoveFleetNodeResponse> {
    const id = encodePathSegment(nodeId, 'nodeId');
    return this.request<RemoveFleetNodeResponse>(
      'DELETE',
      `/v1/fleet/nodes/${id}`,
      undefined,
      options,
    );
  }

  /** `POST /v1/fleet/plan` — Evaluates deterministic local vs. Cloud Hybrid worker placement. */
  async planFleetPlacement(
    req: PlanFleetPlacementRequest,
    options?: CallSignalOrOptions,
  ): Promise<FleetPlacementDecision> {
    return this.request<FleetPlacementDecision>('POST', '/v1/fleet/plan', { body: req }, options);
  }

  /** `POST /v1/schedules` — Creates a scheduled countdown or restock watch-and-order task. */
  async createSchedule(
    req: CreateScheduleRequest,
    options?: CallSignalOrOptions,
  ): Promise<ScheduleTaskSummary> {
    const body =
      req.script_pipeline != null
        ? { ...req, script_pipeline: normalizeProtocolPipeline(req.script_pipeline) }
        : req;
    return this.request<ScheduleTaskSummary>('POST', '/v1/schedules', { body }, options);
  }

  /** `GET /v1/schedules` — Lists all scheduled watch-and-order tasks. */
  async listSchedules(options?: CallSignalOrOptions): Promise<ScheduleTaskSummary[]> {
    return this.request<ScheduleTaskSummary[]>('GET', '/v1/schedules', undefined, options);
  }

  /** `GET /v1/schedules/{id}` — Inspects live status of a scheduled task. */
  async getSchedule(
    scheduleId: string,
    options?: CallSignalOrOptions,
  ): Promise<ScheduleTaskSummary> {
    const id = encodePathSegment(scheduleId, 'scheduleId');
    return this.request<ScheduleTaskSummary>('GET', `/v1/schedules/${id}`, undefined, options);
  }

  /** `POST /v1/schedules/{id}/trigger` — Manually triggers a waiting scheduled task. */
  async triggerSchedule(
    scheduleId: string,
    options?: CallSignalOrOptions,
  ): Promise<ScheduleTaskSummary> {
    const id = encodePathSegment(scheduleId, 'scheduleId');
    return this.request<ScheduleTaskSummary>(
      'POST',
      `/v1/schedules/${id}/trigger`,
      undefined,
      options,
    );
  }

  /** `POST /v1/schedules/{id}/complete` — Completes or resumes a human-paused scheduled task. */
  async completeSchedule(
    scheduleId: string,
    req: CompleteScheduleRequest = {},
    options?: CallSignalOrOptions,
  ): Promise<ScheduleTaskSummary> {
    const id = encodePathSegment(scheduleId, 'scheduleId');
    return this.request<ScheduleTaskSummary>(
      'POST',
      `/v1/schedules/${id}/complete`,
      { body: req },
      options,
    );
  }

  /** `DELETE /v1/schedules/{id}` — Cancels and removes a scheduled task. */
  async cancelSchedule(
    scheduleId: string,
    options?: CallSignalOrOptions,
  ): Promise<CancelScheduleResponse> {
    const id = encodePathSegment(scheduleId, 'scheduleId');
    return this.request<CancelScheduleResponse>(
      'DELETE',
      `/v1/schedules/${id}`,
      undefined,
      options,
    );
  }

  /** `GET /v1/system/update/status` — Retrieves live zero-disruption OTA updater state and rollback availability. */
  async getUpdateStatus(options?: CallSignalOrOptions): Promise<OtaStatusResponse> {
    return this.request<OtaStatusResponse>('GET', '/v1/system/update/status', undefined, options);
  }

  /** `POST /v1/system/update/check` — Checks the configured or overridden OTA manifest for a newer release. */
  async checkUpdate(
    req: OtaCheckRequest = {},
    options?: CallSignalOrOptions,
  ): Promise<OtaCheckResponse> {
    return this.request<OtaCheckResponse>(
      'POST',
      '/v1/system/update/check',
      { body: req },
      options,
    );
  }

  /** `POST /v1/system/update/stage` — Downloads and cryptographically verifies (SHA-256 + Ed25519) a release artifact in the background. */
  async stageUpdate(
    req: OtaStageRequest = {},
    options?: CallSignalOrOptions,
  ): Promise<OtaStageResponse> {
    return this.request<OtaStageResponse>(
      'POST',
      '/v1/system/update/stage',
      { body: req },
      options,
    );
  }

  /** `POST /v1/system/update/apply` — Applies a staged OTA update with optional busy-session deferral or dry-run validation. */
  async applyUpdate(
    req: OtaApplyRequest = {},
    options?: CallSignalOrOptions,
  ): Promise<OtaApplyResponse> {
    return this.request<OtaApplyResponse>(
      'POST',
      '/v1/system/update/apply',
      { body: req },
      options,
    );
  }

  /** `POST /v1/system/update/rollback` — Restores the previously backed-up Sahasra binary set. */
  async rollbackUpdate(options?: CallSignalOrOptions): Promise<OtaRollbackResponse> {
    return this.request<OtaRollbackResponse>(
      'POST',
      '/v1/system/update/rollback',
      { body: {} },
      options,
    );
  }

  /** `POST /v1/system/reload` — Hot-reloads daemon configuration, Enclave policies, and registered scripts without restarting running Hands. */
  async reloadConfig(
    req: ConfigReloadRequest = {},
    options?: CallSignalOrOptions,
  ): Promise<ConfigReloadResponse> {
    return this.request<ConfigReloadResponse>(
      'POST',
      '/v1/system/reload',
      { body: req },
      options,
    );
  }

  /** `GET /v1/system/update/policy` — Retrieves the background Auto-OTA check/stage/idle-swap policy. */
  async getUpdatePolicy(options?: CallSignalOrOptions): Promise<OtaAutoPolicy> {
    return this.request<OtaAutoPolicy>('GET', '/v1/system/update/policy', undefined, options);
  }

  /** `POST /v1/system/update/policy` — Updates the background Auto-OTA check/stage/idle-swap policy. */
  async setUpdatePolicy(
    policy: OtaAutoPolicy,
    options?: CallSignalOrOptions,
  ): Promise<OtaAutoPolicy> {
    return this.request<OtaAutoPolicy>(
      'POST',
      '/v1/system/update/policy',
      { body: policy },
      options,
    );
  }

  /** `GET /v1/scripts` — Lists registered zero-browser scripts and declarative protocol pipelines. */
  async listScripts(options?: CallSignalOrOptions): Promise<ScriptSummary[]> {
    const data = await this.request<ScriptSummary[] | { scripts: ScriptSummary[] }>(
      'GET',
      '/v1/scripts',
      undefined,
      options,
    );
    return unwrapCollection<ScriptSummary>(data, 'scripts', 'GET /v1/scripts');
  }

  /** `GET /v1/scripts/{name}` — Fetches the full script or protocol pipeline record by name. */
  async getScript(name: string, options?: CallSignalOrOptions): Promise<ScriptRecord> {
    const encoded = encodePathSegment(name, 'name');
    return this.request<ScriptRecord>('GET', `/v1/scripts/${encoded}`, undefined, options);
  }

  /** `POST /v1/scripts` — Creates or updates a registered zero-browser script or protocol pipeline. */
  async saveScript(
    req: UpsertScriptRequest,
    options?: CallSignalOrOptions,
  ): Promise<ScriptRecord> {
    const body =
      req.pipeline != null ? { ...req, pipeline: normalizeProtocolPipeline(req.pipeline) } : req;
    return this.request<ScriptRecord>('POST', '/v1/scripts', { body }, options);
  }

  /** `DELETE /v1/scripts/{name}` — Deletes a registered script from the daemon script registry. */
  async deleteScript(
    name: string,
    options?: CallSignalOrOptions,
  ): Promise<DeleteScriptResponse> {
    const encoded = encodePathSegment(name, 'name');
    return this.request<DeleteScriptResponse>(
      'DELETE',
      `/v1/scripts/${encoded}`,
      undefined,
      options,
    );
  }

  /** `POST /v1/hands/script/run` — Executes a zero-browser script or multi-step ProtocolPipeline with optional on-demand browser handoff. */
  async runScript(
    req: ScriptRunRequest,
    options?: CallSignalOrOptions,
  ): Promise<ScriptRunResult> {
    const body =
      req.pipeline != null ? { ...req, pipeline: normalizeProtocolPipeline(req.pipeline) } : req;
    return this.request<ScriptRunResult>('POST', '/v1/hands/script/run', { body }, options);
  }

  /** `POST /v1/hands/{id}/record/start` — Starts capturing HTTP traffic on a Hand for zero-browser script synthesis. */
  async startScriptRecording(
    handId: HandId,
    req: StartScriptRecordingRequest = {},
    options?: CallSignalOrOptions,
  ): Promise<ScriptRecordingStatus> {
    const id = encodePathSegment(handId, 'handId');
    return this.request<ScriptRecordingStatus>(
      'POST',
      `/v1/hands/${id}/record/start`,
      { body: req },
      options,
    );
  }

  /** `GET /v1/hands/{id}/record/status` — Retrieves live HTTP capture status and recorded exchange summaries for a Hand. */
  async getScriptRecordingStatus(
    handId: HandId,
    options?: CallSignalOrOptions,
  ): Promise<ScriptRecordingStatus> {
    const id = encodePathSegment(handId, 'handId');
    return this.request<ScriptRecordingStatus>(
      'GET',
      `/v1/hands/${id}/record/status`,
      undefined,
      options,
    );
  }

  /** `POST /v1/hands/{id}/record/stop` — Stops recording and synthesizes a zero-browser ProtocolPipeline with auto-wired variables and Vault cookies. */
  async stopScriptRecording(
    handId: HandId,
    req: StopScriptRecordingRequest = {},
    options?: CallSignalOrOptions,
  ): Promise<StopScriptRecordingResponse> {
    const id = encodePathSegment(handId, 'handId');
    return this.request<StopScriptRecordingResponse>(
      'POST',
      `/v1/hands/${id}/record/stop`,
      { body: req },
      options,
    );
  }

  /** Reads a Hand's pending JavaScript dialog even if the page script is blocked. */
  async browserDialog(handId: HandId, options?: CallSignalOrOptions): Promise<BrowserDialogStatus> {
    const id = encodePathSegment(handId, 'handId');
    return this.request<BrowserDialogStatus>('GET', `/v1/hands/${id}/dialog`, undefined, options);
  }

  /** Explicitly accepts or dismisses the dialog identified by the request. */
  async resolveBrowserDialog(
    handId: HandId,
    request: ResolveBrowserDialog,
    options?: CallSignalOrOptions,
  ): Promise<BrowserDialogResolution> {
    const id = encodePathSegment(handId, 'handId');
    return this.request<BrowserDialogResolution>('POST', `/v1/hands/${id}/dialog`, { body: request }, options);
  }

  /** `GET /v1/hands/{id}/console` — Retrieves captured browser console log entries for a Hand. */
  async consoleLogs(
    handId: HandId,
    query?: ConsoleQuery,
    options?: CallSignalOrOptions,
  ): Promise<ConsoleLogResponse> {
    const id = encodePathSegment(handId, 'handId');
    return this.request<ConsoleLogResponse>(
      'GET',
      `/v1/hands/${id}/console`,
      {
        query: query
          ? {
              level: query.level,
              limit: query.limit,
              clear: query.clear,
            }
          : undefined,
      },
      options,
    );
  }

  /** `GET /v1/hands/{id}/network` — Retrieves captured browser network request entries for a Hand. */
  async networkLogs(
    handId: HandId,
    query?: NetworkQuery,
    options?: CallSignalOrOptions,
  ): Promise<NetworkLogResponse> {
    const id = encodePathSegment(handId, 'handId');
    return this.request<NetworkLogResponse>(
      'GET',
      `/v1/hands/${id}/network`,
      {
        query: query
          ? {
              status_min: query.status_min,
              url_contains: query.url_contains,
              failed_only: query.failed_only,
              limit: query.limit,
              clear: query.clear,
            }
          : undefined,
      },
      options,
    );
  }

  /** Retrieves a retained request from the current browser target of a Hand. */
  async networkDetail(
    handId: HandId,
    requestId: string,
    includeBody = false,
    options?: CallSignalOrOptions,
  ): Promise<NetworkDetailResponse> {
    const id = encodePathSegment(handId, 'handId');
    return this.request<NetworkDetailResponse>(
      'GET',
      `/v1/hands/${id}/network/detail`,
      { query: { request_id: requestId, include_body: includeBody } },
      options,
    );
  }

  /** `POST /v1/hands/{id}/screenshot` — Captures a viewport, full-page, or selector-scoped screenshot of a Hand. */
  async captureScreenshot(
    handId: HandId,
    req?: ScreenshotRequest,
    options?: CallSignalOrOptions,
  ): Promise<ScreenshotResponse> {
    const id = encodePathSegment(handId, 'handId');
    return this.request<ScreenshotResponse>(
      'POST',
      `/v1/hands/${id}/screenshot`,
      { body: req ?? {} },
      options,
    );
  }

  /** List the Hand's download metadata. */
  async browserDownloads(
    handId: HandId,
    options?: CallSignalOrOptions,
  ): Promise<BrowserDownloadList> {
    const id = encodePathSegment(handId, 'handId');
    return this.request('GET', `/v1/hands/${id}/downloads`, undefined, options);
  }

  /** Read status for a single download. */
  async browserDownloadStatus(
    handId: HandId,
    downloadId: string,
    options?: CallSignalOrOptions,
  ): Promise<BrowserDownload> {
    const id = encodePathSegment(handId, 'handId');
    const download = encodePathSegment(downloadId, 'downloadId');
    return this.request('GET', `/v1/hands/${id}/downloads/${download}`, undefined, options);
  }

  /** Enable or cancel a controlled download. */
  async controlBrowserDownload(
    handId: HandId,
    body: BrowserDownloadCommand,
    options?: CallSignalOrOptions,
  ): Promise<BrowserDownload> {
    const id = encodePathSegment(handId, 'handId');
    return this.request('POST', `/v1/hands/${id}/downloads`, { body }, options);
  }

  /** Read completed bytes in a base64 envelope. */
  async browserDownloadContent(
    handId: HandId,
    downloadId: string,
    options?: CallSignalOrOptions,
  ): Promise<BrowserDownloadContent> {
    const id = encodePathSegment(handId, 'handId');
    const download = encodePathSegment(downloadId, 'downloadId');
    return this.request('GET', `/v1/hands/${id}/downloads/${download}/content`, undefined, options);
  }

  /** Alias for {@link captureScreenshot} (`POST /v1/hands/{id}/screenshot`). */
  async screenshot(
    handId: HandId,
    req?: ScreenshotRequest,
    options?: CallSignalOrOptions,
  ): Promise<ScreenshotResponse> {
    return this.captureScreenshot(handId, req, options);
  }

  /** `POST /v1/hands/{id}/pdf` — Exports the current page of a Hand as a PDF document. */
  async capturePdf(
    handId: HandId,
    req?: PdfExportRequest,
    options?: CallSignalOrOptions,
  ): Promise<PdfExportResponse> {
    const id = encodePathSegment(handId, 'handId');
    return this.request<PdfExportResponse>(
      'POST',
      `/v1/hands/${id}/pdf`,
      { body: req ?? {} },
      options,
    );
  }

  /** Alias for {@link capturePdf} (`POST /v1/hands/{id}/pdf`). */
  async pdf(
    handId: HandId,
    req?: PdfExportRequest,
    options?: CallSignalOrOptions,
  ): Promise<PdfExportResponse> {
    return this.capturePdf(handId, req, options);
  }

  private async request<T>(
    method: 'GET' | 'POST' | 'DELETE' | 'PATCH' | 'PUT',
    path: string,
    payload?: {
      query?: Record<string, string | number | boolean | null | undefined>;
      body?: unknown;
    },
    callOptions?: CallSignalOrOptions,
  ): Promise<T> {
    const reqOptions = normalizeRequestOptions(callOptions);
    const url = buildUrl(this.baseUrl, path, payload?.query);
    const headers = new Headers();
    headers.set('Accept', 'application/json');

    if (this.defaultHeaders) {
      for (const [key, value] of Object.entries(this.defaultHeaders)) {
        headers.set(key, value);
      }
    }
    if (this.bearerToken) {
      headers.set('Authorization', `Bearer ${this.bearerToken}`);
    }
    if (reqOptions.headers) {
      for (const [key, value] of Object.entries(reqOptions.headers)) {
        headers.set(key, value);
      }
    }

    const hasBody = payload?.body !== undefined;
    if (hasBody && !headers.has('Content-Type')) {
      headers.set('Content-Type', 'application/json');
    }

    const effectiveTimeout = reqOptions.timeoutMs ?? this.timeoutMs;
    const { signal, cleanup, didTimeout } = createCombinedSignal(
      effectiveTimeout,
      reqOptions.signal,
    );

    const executeOnce = method === 'POST' && path.endsWith('/execute');
    const browserWrite = method === 'POST' && /^\/v1\/hands\/[^/]+\/(execute|act|batch)$/.test(path);
    const init: BunRequestInit = {
      method,
      ...(browserWrite ? { redirect: 'error' as const } : {}),
      headers,
      ...(hasBody ? { body: JSON.stringify(payload.body) } : {}),
      ...(signal ? { signal } : {}),
      ...(this.socketPath ? { unix: this.socketPath } : {}),
    };

    let response: Response;
    try {
      response = await this.fetchImpl(url, init);
    } catch (err) {
      if (didTimeout()) {
        throw new SahasraApiError({
          code: 'PROTOCOL_ERROR',
          message: `Sahasra API request ${method} ${path} timed out after ${effectiveTimeout}ms`,
          httpStatus: 504,
          retryable: !executeOnce,
          cause: err,
        });
      }
      if (reqOptions.signal?.aborted) {
        throw err;
      }
      throw new SahasraApiError({
        code: 'PROTOCOL_ERROR',
        message: `Sahasra API transport error on ${method} ${path}: ${err instanceof Error ? err.message : String(err)}`,
        httpStatus: 0,
        retryable: !executeOnce,
        hint: this.socketPath
          ? `Verify sahasrad is running and listening on Unix socket "${this.socketPath}".`
          : `Verify sahasrad is reachable at "${this.baseUrl}".`,
        cause: err,
      });
    } finally {
      cleanup();
    }

    const rawText = await response.text();
    let parsed: unknown = undefined;
    let jsonValid = false;

    if (rawText.trim().length > 0) {
      try {
        parsed = JSON.parse(rawText);
        jsonValid = true;
      } catch {
        jsonValid = false;
      }
    }

    const envelope = jsonValid && isApiEnvelope(parsed) ? parsed : null;

    if (!response.ok) {
      throw apiErrorFromResponse(response, envelope, rawText, !executeOnce);
    }

    if (!envelope) {
      throw new SahasraApiError({
        code: 'PROTOCOL_ERROR',
        message: `Invalid ApiEnvelope JSON returned by ${method} ${path}`,
        httpStatus: response.status,
        retryable: false,
        requestId: extractRequestId(null, response.headers),
        details: rawText,
      });
    }

    if (!envelope.ok) {
      throw apiErrorFromResponse(response, envelope, rawText, !executeOnce);
    }

    if (envelope.data === null || envelope.data === undefined) {
      throw new SahasraApiError({
        code: 'PROTOCOL_ERROR',
        message: `Control plane returned ok=true with empty data payload for ${method} ${path}`,
        httpStatus: response.status,
        retryable: false,
        requestId: extractRequestId(envelope, response.headers),
      });
    }

    return envelope.data as T;
  }
}

/** Factory helper constructing a configured {@link SahasraClient}. */
export function createSahasraClient(options?: SahasraClientOptions): SahasraClient {
  return new SahasraClient(options);
}
