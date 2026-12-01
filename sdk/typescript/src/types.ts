/**
 * Canonical TypeScript domain, protocol, error, licensing, configuration, and
 * WebSocket event types mirroring `crates/sahasra-core/src/*.rs` 1:1.
 *
 * Every wire field uses exact `snake_case` naming matching Rust `serde` output.
 */

// ---------------------------------------------------------------------------
// Domain types (`crates/sahasra-core/src/domain.rs`)
// ---------------------------------------------------------------------------

/** Canonical identifier for a managed Sahasra Hand (e.g., `"h1"`, `"h3"`). */
export type HandId = string;

/** Polymorphic execution unit kind hosted inside an Enclave. */
export type HandKind = 'browser' | 'cli' | 'api' | 'mcp' | 'desktop';

/** Orthogonal execution dimension 1: browser engine compatibility and resource class. */
export type EngineMode = 'full' | 'eco';

/** Pluggable browser engine implementation backing a `BrowserHand`. */
export type BrowserEngine = 'chromium' | 'obscura' | 'moli' | 'lightpanda' | 'camoufox';

/** Orthogonal execution dimension 2: human observation and control relationship. */
export type InteractionMode = 'headless' | 'observe' | 'takeover';

/** Lifecycle state machine for a managed Hand. */
export type HandState =
  | 'created'
  | 'starting'
  | 'running'
  | 'paused'
  | 'hibernated'
  | 'closed'
  | 'failed';

/** Three-tier automation authority boundary for an Enclave. */
export type EnclavePolicyMode = 'autonomous' | 'supervised' | 'human_only';

/** Honest layered network isolation boundary (ADR-007). */
export type IsolationLevel = 'l1' | 'l2' | 'l3_linux' | 'l3_container';

/** Canonical summary snapshot of a managed Hand for API, CLI, TUI, and Control Deck views. */
export interface HandSummary {
  hand_id: HandId;
  name: string;
  enclave: string;
  kind: HandKind;
  engine_mode: EngineMode;
  engine: BrowserEngine;
  interaction_mode: InteractionMode;
  state: HandState;
  url: string | null;
  title: string | null;
  rss_mb: number;
  pid: number | null;
  snapshot_rev: number;
  created_at: string;
  updated_at: string;
}

// ---------------------------------------------------------------------------
// Error taxonomy (`crates/sahasra-core/src/error.rs`)
// ---------------------------------------------------------------------------

/** Complete list of canonical `SCREAMING_SNAKE_CASE` error codes from `sahasra-core`. */
export const ERROR_CODES = [
  'INVALID_CONFIG',
  'ENCLAVE_NOT_FOUND',
  'HAND_NOT_FOUND',
  'INVALID_STATE_TRANSITION',
  'RAM_BUDGET_EXCEEDED',
  'BROWSER_NOT_FOUND',
  'PROTOCOL_ERROR',
  'VAULT_ERROR',
  'NETWORK_BLOCKED',
  'POLICY_DENIED',
  'LICENSE_REQUIRED',
  'INVALID_LICENSE',
  'INTERNAL',
] as const;

/** Machine-readable error codes emitted across CLI, REST, WebSocket, and MCP layers. */
export type ErrorCode = (typeof ERROR_CODES)[number];

// ---------------------------------------------------------------------------
// Commercial & Licensing (`crates/sahasra-core/src/commercial.rs`)
// ---------------------------------------------------------------------------

/** 4-tier Open-Core edition ladder (`community < pro < team < cloud_hybrid`). */
export type Edition = 'community' | 'pro' | 'team' | 'cloud_hybrid';

/** Complete catalog of all 15 Open-Core capabilities across Sahasra editions. */
export const COMMERCIAL_FEATURES = [
  'core_runtime',
  'cli_and_tui',
  'local_enclave_and_swarm',
  'standard_mcp',
  'open_source_drivers',
  'desk_advanced_swarm_grid',
  'semantic_multi_window_sync_pro',
  'network_audit_replay',
  'vault_encrypted_backup_and_templates',
  'team_policy_templates_and_approvals',
  'central_compliance_audit_sink',
  'rbac_isolation',
  'strict_policy_enforcement',
  'cloud_hand_pool_overflow',
  'remote_live_takeover',
] as const;

/** Feature identifier gated by Sahasra's offline Ed25519 entitlement engine. */
export type CommercialFeature = (typeof COMMERCIAL_FEATURES)[number];

/** Verified payload embedded inside an offline Ed25519-signed Sahasra license. */
export interface LicenseClaims {
  license_id: string;
  edition: Edition;
  holder: string;
  seats: number;
  issued_at: string;
  expires_at?: string | null;
  allowed_features: CommercialFeature[];
  major_version_cap?: number | null;
}

/** Offline Ed25519-signed license envelope serializable as JSON or `SAHASRA-LIC-V1` text. */
export interface SignedLicense {
  payload_b64: string;
  signature_b64: string;
  key_id: string;
}

/** Structured result of an entitlement evaluation for a single `CommercialFeature`. */
export interface EntitlementDecision {
  allowed: boolean;
  feature: CommercialFeature;
  current_edition: Edition;
  required_edition: Edition;
  upgrade_hint: string;
}

/** DTO returned by `GET /v1/license` and `sahasra license status`. */
export interface LicenseStatusResponse {
  edition: Edition;
  valid: boolean;
  license_id: string | null;
  holder: string | null;
  seats: number;
  issued_at: string | null;
  expires_at: string | null;
  major_version_cap: number | null;
  enabled_features: CommercialFeature[];
  license_path: string | null;
}

// ---------------------------------------------------------------------------
// Configuration & Extension types (`crates/sahasra-core/src/{config,ext}.rs`)
// ---------------------------------------------------------------------------

/** Cross-engine migration behavior when moving between `eco` and `full` engines. */
export type MigrationPolicy = 'allow_best_effort' | 'require_full_from_start' | 'forbid';

/** Enclave outbound network routing mode. */
export type RoutingMode = 'direct' | 'proxy';

/** Network audit logging verbosity. */
export type AuditLogLevel = 'off' | 'metadata';

/** Origin channel of a request evaluated by `PolicyEnforcementHook`. */
export type CallerSource = 'human_local' | 'mcp_agent' | 'external_api';

/** Scheduling preference for local vs. Cloud Hybrid worker placement. */
export type OverflowMode = 'local_only' | 'cloud_on_pressure' | 'cloud_only';

/** Target placement chosen by an `OverflowScheduler`. */
export type OverflowTarget = 'local' | 'cloud';

/** Structured audit event emitted for policy decisions, lifecycle changes, and network gates. */
export interface AuditRecord {
  id: string;
  timestamp: string;
  enclave: string;
  hand_id: HandId | null;
  actor: string;
  action: string;
  outcome: string;
  metadata: unknown;
}

/** Single task entry in a Swarm manifest or `SwarmRunRequest`. */
export interface SwarmTaskSpec {
  id: string;
  name?: string | null;
  enclave?: string | null;
  url: string;
  actions?: ActKind[];
  timeout_secs?: number | null;
}

// ---------------------------------------------------------------------------
// Control Plane HTTP / MCP Protocol DTOs (`crates/sahasra-core/src/protocol.rs`)
// ---------------------------------------------------------------------------

/** Structured error payload nested inside `ApiEnvelope`. */
export interface ApiErrorBody {
  code: ErrorCode | (string & {});
  message: string;
  hint?: string | null;
  retryable: boolean;
  details?: unknown;
}

/** Optional response metadata attached by `sahasrad` control plane. */
export interface ApiMeta {
  request_id?: string;
  daemon_version?: string;
  timestamp?: string;
}

/** Canonical JSON envelope for all `/v1/*` control-plane HTTP responses. */
export interface ApiEnvelope<T> {
  ok: boolean;
  data: T | null;
  error: ApiErrorBody | null;
  meta?: ApiMeta;
}

/** Response DTO for `GET /v1/health`. */
export interface HealthResponse {
  status: string;
  version: string;
  pid: number;
  uptime_secs: number;
  edition: Edition;
  active_hands: number;
  total_rss_mb: number;
  max_ram_mb: number;
  socket_path: string;
}

/** Request DTO for `POST /v1/hands` and MCP `hand_create`. */
export interface CreateHandRequest {
  name: string;
  enclave?: string;
  url?: string | null;
  engine_mode?: EngineMode;
  interaction_mode?: InteractionMode;
}

/** Navigation command mode for `POST /v1/hands/{id}/navigate`. */
export type NavigateAction = 'goto' | 'back' | 'forward' | 'reload';

/** Lifecycle readiness condition for navigation waits. */
export type NavigateWaitUntil = 'load' | 'domcontentloaded' | 'networkidle';

/** Request DTO for `POST /v1/hands/{id}/navigate`. */
export interface NavigateRequest {
  url?: string;
  action?: NavigateAction;
  wait_until?: NavigateWaitUntil;
  timeout_ms?: number;
  return_snapshot?: boolean;
}

/** Compact AXTree snapshot retrieval mode. */
export type SnapshotMode = 'full' | 'diff';

/** Request DTO for `POST /v1/hands/{id}/snapshot` and MCP `hand_snapshot`. */
export interface SnapshotRequest {
  mode?: SnapshotMode;
  since_rev?: number | null;
  max_nodes?: number | null;
}

/** Single interactive or semantically significant node inside a compact snapshot. */
export interface SnapshotNode {
  handle: string;
  role: string;
  name: string;
  value: string | null;
  focusable: boolean;
}

/** Response DTO for `POST /v1/hands/{id}/snapshot` and MCP `hand_snapshot`. */
export interface SnapshotResponse {
  hand_id: HandId;
  rev: number;
  url: string;
  title: string;
  changed: boolean;
  mode: SnapshotMode;
  nodes: SnapshotNode[];
  removed_handles: string[];
  text: string;
}

/** Atomic browser action step used in `act`, `batch`, and Swarm manifests. */
export type ActKind =
  | {
      kind: 'navigate';
      url: string;
    }
  | {
      kind: 'click';
      handle: string;
    }
  | {
      kind: 'type';
      handle: string;
      text: string;
      submit?: boolean;
    }
  | {
      kind: 'key';
      key: string;
    }
  | {
      kind: 'wait_ms';
      ms: number;
    }
  | {
      kind: 'eval';
      expression: string;
    };

/** Request DTO for `POST /v1/hands/{id}/act` and `POST /v1/hands/{id}/batch`. */
export interface ActRequest {
  actions: ActKind[];
}

/** Response DTO for `POST /v1/hands/{id}/act`, `POST /v1/hands/{id}/batch`, and `POST /v1/hands/{id}/navigate`. */
export interface ActResponse {
  hand_id: HandId;
  applied: number;
  url: string;
  snapshot_rev: number;
}

/** Request DTO for `POST /v1/hands/{id}/takeover`. */
export interface TakeoverRequest {
  reason?: string | null;
}

/** Request DTO for `POST /v1/hands/{id}/resume`. */
export interface ResumeRequest {
  note?: string | null;
  human_note?: string | null;
  snapshot?: boolean;
  from_hibernate?: boolean;
}

/** Response DTO for `DELETE /v1/hands/{id}`. */
export interface DeleteHandResponse {
  hand_id: HandId;
  state?: HandState;
  closed?: boolean;
  freed_rss_mb?: number;
  checkpoint_saved?: boolean;
}

/** Request DTO for `POST /v1/swarms` and MCP `swarm_run`. */
export interface SwarmRunRequest {
  concurrency: number;
  enclave?: string;
  tasks: SwarmTaskSpec[];
}

/** Lifecycle state of an individual task within a Swarm run. */
export type SwarmTaskState =
  | 'queued'
  | 'running'
  | 'paused'
  | 'succeeded'
  | 'failed'
  | 'cancelled';

/** Per-task execution outcome reported inside `SwarmRunStatus`. */
export interface SwarmTaskResult {
  task_id: string;
  hand_id: HandId | null;
  state: SwarmTaskState;
  url: string | null;
  elapsed_ms: number;
  snapshot_rev: number | null;
  output: string | null;
  error: string | null;
}

/** Aggregated status DTO returned by `POST /v1/swarms`, `GET /v1/swarms`, and `GET /v1/swarms/{id}`. */
export interface SwarmRunStatus {
  swarm_id: string;
  total: number;
  completed: number;
  failed: number;
  running: number;
  results: SwarmTaskResult[];
}

/** Query parameters accepted by `GET /v1/hands`. */
export interface ListHandsQuery {
  state?: HandState;
  enclave?: string;
  include_hibernated?: boolean;
}

/** Query parameters accepted by `GET /v1/audit`. */
export interface ListAuditQuery {
  enclave?: string;
  hand_id?: HandId;
  actor?: string;
  action?: string;
  outcome?: string;
  limit?: number;
  since?: string;
}

// ---------------------------------------------------------------------------
// WebSocket Event Stream DTOs (`crates/sahasra-core/src/protocol.rs`)
// ---------------------------------------------------------------------------

export interface HandStateChangedEvent {
  type: 'hand_state_changed';
  hand_id: HandId;
  from: HandState;
  to: HandState;
  interaction_mode: InteractionMode;
  url: string | null;
  rss_mb: number;
  reason: string | null;
  timestamp: string;
}

export interface CursorMovedEvent {
  type: 'cursor_moved';
  hand_id: HandId;
  actor: string;
  color_token: string;
  x: number;
  y: number;
  viewport_width: number;
  viewport_height: number;
  target_handle: string | null;
  label: string | null;
  timestamp: string;
}

export interface ScreencastFrameEvent {
  type: 'screencast_frame';
  hand_id: HandId;
  frame_id: number;
  format: string;
  width: number;
  height: number;
  data_b64: string;
  timestamp: string;
}

export interface TakeoverRequestedEvent {
  type: 'takeover_requested';
  hand_id: HandId;
  requested_by: string;
  reason: string;
  url: string | null;
  timestamp: string;
}

export interface RamPressureWarningEvent {
  type: 'ram_pressure_warning';
  used_mb: number;
  limit_mb: number;
  active_hands: number;
  watermark: string;
  affected_hands: HandId[];
  timestamp: string;
}

export interface AuditLoggedEvent {
  type: 'audit_logged';
  record: AuditRecord;
}

/** Tagged WebSocket event stream message broadcast by `sahasrad` over `/v1/events`. */
export type DaemonEvent =
  | HandStateChangedEvent
  | CursorMovedEvent
  | ScreencastFrameEvent
  | TakeoverRequestedEvent
  | RamPressureWarningEvent
  | AuditLoggedEvent;

/** Discriminant values for `DaemonEvent['type']`. */
export const DAEMON_EVENT_TYPES = [
  'hand_state_changed',
  'cursor_moved',
  'screencast_frame',
  'takeover_requested',
  'ram_pressure_warning',
  'audit_logged',
] as const;

export type DaemonEventType = (typeof DAEMON_EVENT_TYPES)[number];

/** Optional client-to-server subscribe filter frame sent over `/v1/events`. */
export interface EventSubscribeFrame {
  type: 'subscribe';
  topics?: string[];
  hand_ids?: string[];
}
