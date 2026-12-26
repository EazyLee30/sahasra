/**
 * Canonical TypeScript domain, protocol, error, licensing, configuration, Phase 4–7
 * runtime/swarm/network/vault/RBAC/fleet, and WebSocket event types mirroring
 * `sahasra-core`, `sahasra-runtime`, `sahasra-swarm`, `sahasra-net`, and
 * `sahasra-vault` 1:1.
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
export type BrowserEngine = 'chromium' | 'native_http_eco' | 'obscura' | 'moli' | 'lightpanda' | 'camoufox';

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

export interface BrowserTab {
  tab_id: string;
  url: string;
  title: string;
}

export interface HandTabs {
  hand_id: HandId;
  active_tab_id: string | null;
  tabs: BrowserTab[];
}

export type TabRequest =
  | { action: 'select' | 'close'; tab_id: string }
  | { action: 'open'; url?: string };

// ---------------------------------------------------------------------------
// Error taxonomy (`crates/sahasra-core/src/error.rs`)
// ---------------------------------------------------------------------------

/** Complete list of canonical `SCREAMING_SNAKE_CASE` error codes from `sahasra-core`. */
export const ERROR_CODES = [
  'INVALID_CONFIG',
  'ENCLAVE_NOT_FOUND',
  'HAND_NOT_FOUND',
  'NETWORK_REQUEST_NOT_FOUND',
  'TARGET_NOT_ACTIONABLE',
  'VALUE_MISMATCH',
  'CONFIRMATION_FAILED',
  'PRECONDITION_FAILED',
  'OPERATION_CONFLICT',
  'OPERATION_NOT_FOUND',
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
  execution?: ExecutionProgress;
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
  /** Active browser execution driver (`"chromium"` or `"simulated"`). */
  driver?: string;
}

/** Request DTO for `POST /v1/hands` and MCP `hand_create`. */
export interface CreateHandRequest {
  name: string;
  enclave?: string;
  url?: string | null;
  engine_mode?: EngineMode;
  engine?: BrowserEngine;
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
  include_text?: boolean;
  selector?: string | null;
  /** Traverse child iframes and inline their interactive elements into the compact snapshot. */
  include_iframes?: boolean;
  /** Optional camelCase alias for `include_iframes` (normalized to `include_iframes` on the wire). */
  includeIframes?: boolean;
}

/** Single interactive or semantically significant node inside a compact snapshot. */
export interface SnapshotNode {
  handle: string;
  role: string;
  name: string;
  value: string | null;
  focusable: boolean;
  /** Absent properties have no AX state. Explicit false differs from absent. */
  states?: {
    checked?: boolean | 'mixed';
    disabled?: boolean;
    readonly?: boolean;
    expanded?: boolean;
    selected?: boolean;
  };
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

export type ClickButton = 'left' | 'middle' | 'right';
export type ClickModifier = 'Alt' | 'Ctrl' | 'Meta' | 'Shift';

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
      kind: 'pointer_click';
      handle: string;
      button?: ClickButton;
      /** Unique modifiers are supported only on the primary button. */
      modifiers?: ClickModifier[];
    }
  | {
      kind: 'drag';
      handle: string;
      target_handle: string;
    }
  | {
      kind: 'type';
      handle: string;
      text: string;
      submit?: boolean;
    }
  | {
      kind: 'fill';
      handle: string;
      text: string;
    }
  | {
      /** Opt in to separator formatting for non-empty ASCII digits. */
      kind: 'fill_digits';
      handle: string;
      text: string;
    }
  | {
      kind: 'wait_for_value';
      handle: string;
      text: string;
      stable_ms?: number;
      timeout_ms?: number;
    }
  | {
      kind: 'clear';
      handle: string;
    }
  | {
      kind: 'check';
      handle: string;
    }
  | {
      kind: 'uncheck';
      handle: string;
    }
  | {
      kind: 'focus';
      handle: string;
    }
  | {
      kind: 'double_click';
      handle: string;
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
    }
  | {
      kind: 'hover';
      handle: string;
    }
  | {
      kind: 'select';
      handle: string;
      value: string;
    }
  | {
      kind: 'scroll';
      handle?: string | null;
      delta_x?: number;
      delta_y?: number;
    }
  | {
      kind: 'wait_for_text';
      text: string;
      absent?: boolean;
      timeout_ms?: number;
    }
  | {
      kind: 'wait_for_url';
      pattern: string;
      timeout_ms?: number;
    }
  | {
      kind: 'wait_for_selector';
      selector: string;
      /** Defaults to attached. Hidden also succeeds if there are no matches. */
      state?: 'attached' | 'detached' | 'visible' | 'hidden';
      timeout_ms?: number;
    }
  | {
      kind: 'upload';
      handle: string;
      files: string[];
    };

/** Request DTO for `POST /v1/hands/{id}/act` and `POST /v1/hands/{id}/batch`. */
export interface ActRequest {
  actions: ActKind[];
}

/** Response DTO for `POST /v1/hands/{id}/navigate`. */
export interface NavigateResponse {
  hand_id: HandId;
  url: string;
  title: string;
  snapshot_rev: number;
  applied?: number;
}

/** Response DTO for `POST /v1/hands/{id}/act` and `POST /v1/hands/{id}/batch`. */
export interface ActResponse {
  hand_id: HandId;
  applied: number;
  url: string;
  snapshot_rev: number;
  /** Ordered JavaScript evaluation results returned by any `eval` steps in the request. */
  eval_results?: unknown[];
}

/** One guarded execution. Reserve a caller-generated operation ID to reconcile uncertain writes. */
export interface ExecuteRequest extends ActRequest {
  operation_id?: string;
  /** UTC deadline to start this execution. Does not interrupt a running batch. */
  dispatch_before_unix_ms?: number;
  if_rev?: number;
  if_tab_id?: string;
  if_url?: string;
  /** Diff cursor only. Use if_rev to reject a stale snapshot. */
  expected_rev?: number;
  return_diff?: boolean;
  /** Include the full diff snapshot when return_diff is true. */
  return_snapshot?: boolean;
  include_text?: boolean;
  include_iframes?: boolean;
  /** Newly visible receipt text, absent before the first action. */
  expect_text?: string;
  expect_timeout_ms?: number;
}

export type ExecutionOutcome = 'not_started' | 'dispatched' | 'confirmed' | 'partial' | 'unknown';
export type ExecutionEvidence = 'receipt_text' | 'value' | 'text' | 'url' | 'selector';

/** UI evidence only. Even the failing step can have side effects. */
export interface ExecutionProgress {
  operation_id?: string;
  enclave?: string;
  outcome: ExecutionOutcome;
  completed_steps: number;
  /** One-based index. */
  failed_step?: number;
  evidence?: ExecutionEvidence;
  snapshot_rev?: number;
  error_code?: ErrorCode | (string & {});
}

export interface ExecuteResponse extends ActResponse {
  execution: ExecutionProgress;
  diff?: string;
  snapshot?: SnapshotResponse;
}

/** Request DTO for `POST /v1/hands/{id}/takeover`. */
export interface TakeoverRequest {
  reason?: string | null;
}

/** Response DTO for `POST /v1/hands/{id}/takeover`. */
export interface TakeoverResponse {
  hand_id: HandId;
  state: HandState;
  interaction_mode: InteractionMode;
  takeover_token: string;
  agent_queue_frozen: boolean;
  zero_restart: boolean;
  reason: string;
  url: string | null;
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
// Hibernation, Checkpoints & Session Resume (`crates/sahasra-runtime/src/hibernation.rs`)
// ---------------------------------------------------------------------------

/** Metadata summary of a cookie captured when hibernating a Hand (never stores raw secret values). */
export interface CookieManifestEntry {
  domain: string;
  name: string;
  path: string;
  secure: boolean;
  http_only: boolean;
  expires_at?: string | null;
}

/** Metadata summary of web storage keys present for a single origin at hibernation time. */
export interface StorageOriginManifest {
  origin: string;
  local_storage_keys: string[];
  session_storage_keys: string[];
}

/** Durable checkpoint describing a hibernated Hand so it can be restored via Session Resume. */
export interface HandCheckpoint {
  schema_version: number;
  hand_id: HandId;
  name: string;
  enclave: string;
  engine_mode: EngineMode;
  engine: BrowserEngine;
  url: string | null;
  title: string | null;
  snapshot_rev: number;
  cookies_manifest: CookieManifestEntry[];
  storage_manifest: StorageOriginManifest[];
  metadata: Record<string, string>;
  hibernated_at: string;
}

/** Request DTO for `POST /v1/hands/{id}/hibernate`. */
export interface HibernateHandRequest {
  reason?: string | null;
  save_checkpoint?: boolean;
}

/** Response DTO for `POST /v1/hands/{id}/hibernate`. */
export interface HibernateHandResponse {
  hand_id: HandId;
  state: HandState;
  previous_state?: HandState;
  rss_mb: number;
  pid?: number | null;
  child_processes?: number;
  freed_rss_mb?: number;
  checkpoint_saved?: boolean;
  cookies_saved?: number;
  local_storage_keys?: number;
  checkpoint_path?: string | null;
  checkpoint?: HandCheckpoint | null;
  url?: string | null;
  title?: string | null;
  engine_mode?: EngineMode;
  engine?: BrowserEngine;
  hibernated_at?: string;
}

/**
 * Response DTO for `POST /v1/hands/{id}/resume`.
 *
 * Matches `sahasrad`'s standalone `ResumeResponse` wire schema.
 */
export interface ResumeHandResponse {
  hand_id: HandId;
  engine?: BrowserEngine;
  previous_state: HandState;
  state: HandState;
  interaction_mode: InteractionMode;
  url: string | null;
  snapshot_rev: number;
  human_note: string | null;
  agent_queue_frozen: boolean;
  restored_from_checkpoint: boolean;
  cookies_restored: number;
  local_storage_restored: number;
}

/** Alias for {@link ResumeHandResponse} matching Rust/Python naming. */
export type ResumeResponse = ResumeHandResponse;

// ---------------------------------------------------------------------------
// Eco <-> Full Engine Migration (`POST /v1/hands/{id}/migrate`)
// ---------------------------------------------------------------------------

/** Request DTO for `POST /v1/hands/{id}/migrate`. */
export interface MigrateHandRequest {
  target_mode: EngineMode;
  target_engine?: BrowserEngine;
  reason?: string | null;
  preserve_cookies?: boolean;
  preserve_local_storage?: boolean;
}

/** Structured fidelity report returned when migrating a Hand between `eco` and `full` engines. */
export interface MigrationReport {
  hand_id: HandId;
  source_mode: EngineMode;
  target_mode: EngineMode;
  source_engine: BrowserEngine;
  target_engine: BrowserEngine;
  migrated: boolean;
  url: string | null;
  url_preserved?: boolean;
  cookies_migrated: number;
  cookies_total?: number;
  local_storage_keys_migrated: number;
  local_storage_keys_total?: number;
  runtime_rehydrated?: boolean;
  warnings: string[];
  non_migratable_items?: string[];
  elapsed_ms?: number;
  hand?: HandSummary;
  migrated_at?: string;
}

/** Response DTO alias for `POST /v1/hands/{id}/migrate`. */
export type MigrateHandResponse = MigrationReport;

// ---------------------------------------------------------------------------
// Workflow DAG Runs & Approval Gates (`crates/sahasra-swarm/src/{dag,checkpoint}.rs`)
// ---------------------------------------------------------------------------

/** Supported flat `kind` discriminator strings accepted by `sahasrad`'s `DagNodeSpecDto`. */
export type DagNodeKindName =
  | 'browser'
  | 'cli'
  | 'approval'
  | 'approval_gate'
  | 'api'
  | 'mcp'
  | 'desktop'
  | 'script'
  | (string & {});

/**
 * Legacy nested object form of `DagNodeSpec.kind`.
 *
 * Automatically flattened onto `sahasrad`'s `DagNodeSpecDto` wire schema by
 * `SahasraClient.startDagRun()`.
 */
export type LegacyDagNodeKind =
  | {
      kind: 'browser';
      enclave?: string;
      url: string;
      actions?: ActKind[];
    }
  | {
      kind: 'cli';
      enclave?: string;
      command: string[];
      env?: Record<string, string>;
    }
  | {
      kind: 'approval' | 'approval_gate';
      prompt: string;
      required_reviewers?: number;
    };

/** Execution behavior discriminator of an individual workflow DAG node (flat string or legacy nested object). */
export type DagNodeKind = DagNodeKindName | LegacyDagNodeKind;

/** Declarative specification of a single node inside a workflow DAG (`DagNodeSpecDto`). */
export interface DagNodeSpec {
  id: string;
  name?: string | null;
  kind: DagNodeKind;
  enclave?: string | null;
  url?: string | null;
  actions?: ActKind[];
  command?: string[];
  env?: Record<string, string>;
  prompt?: string | null;
  required_reviewers?: number;
  depends_on?: string[];
  timeout_ms?: number | null;
  retry_max?: number;
}

/** Execution lifecycle state of a single node within a DAG run. */
export type DagNodeStatus =
  | 'pending'
  | 'running'
  | 'waiting_approval'
  | 'approved'
  | 'rejected'
  | 'succeeded'
  | 'failed'
  | 'skipped';

/** Persisted execution state, outputs, and artifacts for a single DAG node. */
export interface DagNodeCheckpoint {
  node_id: string;
  status: DagNodeStatus;
  hand_id?: HandId | null;
  output?: string | null;
  artifacts?: Record<string, unknown>;
  error?: string | null;
  attempts: number;
  started_at?: string | null;
  finished_at?: string | null;
}

/** Recorded human reviewer decision for a workflow approval gate node. */
export interface ApprovalDecisionRecord {
  node_id: string;
  approved: boolean;
  reviewer: string;
  note?: string | null;
  decided_at: string;
}

/** Serializable crash-recovery checkpoint capturing the full state of a workflow DAG run. */
export interface DagCheckpoint {
  schema_version: number;
  run_id: string;
  workflow_name: string;
  created_at: string;
  updated_at: string;
  nodes: Record<string, DagNodeCheckpoint>;
  approvals: Record<string, ApprovalDecisionRecord>;
}

/**
 * Terminal or paused outcome state of the internal swarm DAG engine.
 *
 * @deprecated HTTP `/v1/dags/runs*` endpoints return {@link DagRunSummary} with a flat string `state`.
 */
export type DagRunState =
  | {
      state: 'completed';
    }
  | {
      state: 'paused_for_approval';
      pending_gates: string[];
    }
  | {
      state: 'failed';
      failed_nodes: string[];
    }
  | {
      state: 'rejected';
      gate_id: string;
      reason: string;
    };

/**
 * Legacy internal DAG outcome shape.
 *
 * @deprecated HTTP `/v1/dags/runs*` endpoints return {@link DagRunSummary}.
 */
export interface DagRunOutcome {
  run_id: string;
  workflow_name: string;
  state: DagRunState;
  executed_waves: string[][];
  skipped_nodes: string[];
  checkpoint: DagCheckpoint;
}

/** Request DTO for `POST /v1/dags/runs`. */
export interface StartDagRunRequest {
  name?: string;
  workflow_name?: string;
  nodes: DagNodeSpec[];
  concurrency?: number;
  enclave?: string;
  run_id?: string | null;
}

/** Request DTO for `POST /v1/dags/runs/{id}/approve`. */
export interface ApproveDagNodeRequest {
  node_id: string;
  approved: boolean;
  reviewer?: string | null;
  note?: string | null;
  resume?: boolean;
}

/** Request DTO for `POST /v1/dags/runs/{id}/resume`. */
export interface ResumeDagRunRequest {
  concurrency?: number;
}

/** Per-node status snapshot returned inside {@link DagRunSummary}. */
export interface DagNodeStatusDto {
  node_id: string;
  kind: string;
  status: DagNodeStatus;
  depends_on: string[];
  hand_id?: HandId | null;
  output?: string | null;
  error?: string | null;
  attempts: number;
  started_at?: string | null;
  finished_at?: string | null;
}

/** Structured summary DTO returned by all `/v1/dags/runs*` control-plane endpoints. */
export interface DagRunSummary {
  run_id: string;
  workflow_name: string;
  state: string;
  pending_gates: string[];
  failed_nodes: string[];
  rejected_gate?: string | null;
  rejection_reason?: string | null;
  total_nodes: number;
  completed_nodes: number;
  executed_waves: string[][];
  nodes: DagNodeStatusDto[];
  checkpoint: DagCheckpoint;
  created_at: string;
  updated_at: string;
}

// ---------------------------------------------------------------------------
// Multi-Cursor Semantic Broadcast (`crates/sahasra-swarm/src/multicursor.rs`)
// ---------------------------------------------------------------------------

/** Semantic locator describing the target UI element for a broadcast action. */
export interface SemanticTarget {
  role?: string | null;
  name?: string | null;
  handle?: string | null;
  selector?: string | null;
}

/** Semantic leader action fanned out across active followers in a Multi-Cursor sync group. */
export type SemanticAction =
  | {
      kind: 'click';
      target: SemanticTarget;
    }
  | {
      kind: 'type';
      target: SemanticTarget;
      text_template: string;
      submit?: boolean;
    }
  | {
      kind: 'navigate';
      url_template: string;
    }
  | {
      kind: 'scroll';
      delta_x: number;
      delta_y: number;
      target?: SemanticTarget | null;
    }
  | {
      kind: 'key';
      key: string;
    };

/** Participation state of an individual follower hand within a Multi-Cursor sync group. */
export type FollowerState = 'active' | 'paused' | 'takeover';

/** Per-follower delivery outcome recorded inside a {@link BroadcastReceipt}. */
export type FollowerDeliveryStatus =
  | 'delivered'
  | 'skipped_paused'
  | 'skipped_takeover'
  | 'template_error'
  | 'no_subscribers';

/** Structured delivery receipt for one follower hand in a Multi-Cursor broadcast (`MultiCursorDeliveryDto`). */
export interface FollowerReceipt {
  hand_id: HandId;
  status: FollowerDeliveryStatus;
  redacted_summary?: string | null;
  error?: string | null;
  jitter_ms?: number;
}

/** Aggregated delivery receipt returned by `POST /v1/multicursor/groups/{id}/broadcast` (`MultiCursorBroadcastSummary`). */
export interface BroadcastReceipt {
  seq: number;
  group_id: string;
  leader: HandId;
  total_followers: number;
  delivered: number;
  skipped: number;
  failed: number;
  deliveries: FollowerReceipt[];
  timestamp: string;
}

/** Per-follower enrollment specification for creating a Multi-Cursor sync group. */
export interface MultiCursorFollowerSpec {
  hand_id: HandId;
  enclave?: string | null;
  vars?: Record<string, string>;
  secrets?: Record<string, string>;
  /** @deprecated Legacy alias normalized to `vars` by `SahasraClient.createMultiCursorGroup()`. */
  variables?: Record<string, string>;
  /** @deprecated Legacy field kept for backwards compatibility; ignored on wire by `sahasrad`. */
  state?: FollowerState;
}

/** Request DTO for `POST /v1/multicursor/groups`. */
export interface CreateMultiCursorGroupRequest {
  group_id?: string | null;
  leader: HandId;
  followers?: Array<HandId | MultiCursorFollowerSpec>;
  jitter_min_ms?: number;
  jitter_max_ms?: number;
  channel_capacity?: number;
}

/** Summary DTO returned by `POST /v1/multicursor/groups` and `GET /v1/multicursor/groups`. */
export interface MultiCursorGroupSummary {
  group_id: string;
  leader: HandId;
  followers: HandId[];
  follower_states?: Record<string, FollowerState>;
  jitter_min_ms: number;
  jitter_max_ms: number;
  broadcasts_sent?: number;
  channel_capacity?: number;
  seq?: number;
  created_at?: string;
}

/** Request DTO for `POST /v1/multicursor/groups/{id}/broadcast`. */
export interface BroadcastMultiCursorRequest {
  action: SemanticAction;
  extra_vars?: Record<string, string>;
  extra_secrets?: Record<string, string>;
  /** @deprecated Legacy alias normalized to `extra_vars` by `SahasraClient.broadcastMultiCursor()`. */
  variables?: Record<string, string> | Record<string, Record<string, string>>;
}

// ---------------------------------------------------------------------------
// Enclave Proxy Management (`crates/sahasrad/src/phase456.rs`)
// ---------------------------------------------------------------------------

/** Optional HTTP Basic authentication credentials for an upstream proxy. */
export interface ProxyBasicAuth {
  username: string;
  password: string;
}

/**
 * Legacy nested telemetry counter structure.
 *
 * @deprecated `sahasrad` returns flat telemetry counters directly on {@link EnclaveProxyStatus}.
 */
export interface ProxyStats {
  allowed_requests: number;
  blocked_requests: number;
  fail_closed_blocks: number;
  active_tunnels: number;
}

/** Request DTO for `POST /v1/enclaves/{name}/proxy/start`. */
export interface StartEnclaveProxyRequest {
  port?: number;
  upstream_endpoint?: string | null;
  upstream_username?: string | null;
  upstream_password?: string | null;
  routing_mode?: RoutingMode;
  upstream_healthy?: boolean;
  allow_domains?: string[];
  deny_domains?: string[];
  /** @deprecated Legacy nested credentials mapped to `upstream_username` / `upstream_password` by `startEnclaveProxy()`. */
  basic_auth?: ProxyBasicAuth | null;
  fail_closed?: boolean;
  connect_timeout_ms?: number;
  strict_isolation?: boolean;
  isolation_level?: IsolationLevel;
}

/** Flat status and telemetry DTO returned by Enclave Proxy start, stop, and status endpoints. */
export interface EnclaveProxyStatus {
  enclave: string;
  running: boolean;
  listen_addr?: string | null;
  routing_mode: RoutingMode;
  fail_closed: boolean;
  upstream_configured: boolean;
  upstream_healthy: boolean;
  requests_allowed: number;
  requests_blocked: number;
  fail_closed_blocks: number;
  active_tunnels: number;
}

// ---------------------------------------------------------------------------
// Daemon Lifecycle Control (`POST /v1/shutdown`)
// ---------------------------------------------------------------------------

/** Request DTO for `POST /v1/shutdown`. */
export interface ShutdownDaemonRequest {
  force?: boolean;
  reason?: string | null;
  timeout_ms?: number;
}

/** Response DTO for `POST /v1/shutdown`. */
export interface ShutdownDaemonResponse {
  shutting_down: boolean;
  closed_hands: number;
  status?: string;
  force?: boolean;
  active_hands_closed?: number;
  message?: string | null;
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

export type BrowserDownloadState = 'armed' | 'in_progress' | 'completed' | 'canceled';

export interface BrowserDownload {
  download_id: string;
  state: BrowserDownloadState;
  suggested_name: string | null;
  received_bytes: number;
  total_bytes: number | null;
  reason: string | null;
}

export type BrowserDownloadCommand =
  | { action: 'enable'; url: string }
  | { action: 'cancel'; download_id: string };

export interface BrowserDownloadList {
  hand_id: HandId;
  entries: BrowserDownload[];
}

export interface BrowserDownloadContent {
  byte_len: number;
  data_b64: string;
}

export interface HandDownloadChangedEvent {
  type: 'hand_download_changed';
  hand_id: HandId;
  download: BrowserDownload;
  timestamp: string;
}

/** Tagged WebSocket event stream message broadcast by `sahasrad` over `/v1/events`. */
export type DaemonEvent =
  | HandStateChangedEvent
  | CursorMovedEvent
  | ScreencastFrameEvent
  | TakeoverRequestedEvent
  | RamPressureWarningEvent
  | AuditLoggedEvent
  | HandDownloadChangedEvent;

/** Discriminant values for `DaemonEvent['type']`. */
export const DAEMON_EVENT_TYPES = [
  'hand_state_changed',
  'cursor_moved',
  'screencast_frame',
  'takeover_requested',
  'ram_pressure_warning',
  'audit_logged',
  'hand_download_changed',
] as const;

export type DaemonEventType = (typeof DAEMON_EVENT_TYPES)[number];

/** Optional client-to-server subscribe filter frame sent over `/v1/events`. */
export interface EventSubscribeFrame {
  type: 'subscribe';
  topics?: string[];
  hand_ids?: string[];
}

// ---------------------------------------------------------------------------
// Live Screencast, Human Takeover Input & RAM Governor (v0.2.0-mvp)
// ---------------------------------------------------------------------------

/** Image encoding format emitted by `WS /v1/hands/{id}/stream`. */
export type ScreencastFormat = 'jpeg' | 'png';

/** Query configuration for `WS /v1/hands/{id}/stream`. */
export interface ScreencastOptions {
  fps?: number;
  quality?: number;
  max_width?: number;
  max_height?: number;
}

/** Wire JSON frame streamed by `WS /v1/hands/{id}/stream`. */
export interface ScreencastWireFrame {
  hand_id: HandId;
  seq: number;
  format: ScreencastFormat;
  data_base64: string;
  width: number;
  height: number;
  timestamp_ms: number;
  fps_target: number;
}

/** Pointer event sub-kind forwarded via `POST /v1/hands/{id}/input`. */
export type HumanPointerEventKind = 'move' | 'down' | 'up' | 'wheel';

/** Mouse button identifier for pointer takeover input events. */
export type HumanMouseButton = 'left' | 'middle' | 'right' | 'none';

/** Keyboard event sub-kind forwarded via `POST /v1/hands/{id}/input`. */
export type HumanKeyEventKind = 'down' | 'up' | 'char';

/** Human pointer input payload for `POST /v1/hands/{id}/input`. */
export interface HumanPointerInputRequest {
  kind: 'pointer';
  event: HumanPointerEventKind;
  x: number;
  y: number;
  button?: HumanMouseButton;
  click_count?: number;
  delta_x?: number;
  delta_y?: number;
}

/** Human keyboard input payload for `POST /v1/hands/{id}/input`. */
export interface HumanKeyInputRequest {
  kind: 'key';
  event: HumanKeyEventKind;
  key: string;
  code?: string;
  text?: string;
  modifiers?: number;
}

/** Tagged union request DTO for `POST /v1/hands/{id}/input`. */
export type HumanInputRequest = HumanPointerInputRequest | HumanKeyInputRequest;

/** Response DTO for `POST /v1/hands/{id}/input`. */
export interface HumanInputResponse {
  hand_id: HandId;
  accepted: boolean;
  kind: 'pointer' | 'key';
  rtt_ms: number;
}

/** Memory pressure watermark reported by the RAM Governor. */
export type RamWatermark = 'normal' | 'warn' | 'critical';

/** Response DTO for `GET /v1/governor/status`. */
export interface RamGovernorStatus {
  watermark: RamWatermark;
  used_mb: number;
  limit_mb: number;
  utilization_pct: number;
  overshoot_pct: number;
  active_hands: number;
  hibernated_hands: number;
  recommended_evictions: HandId[];
}

/** Request DTO for `POST /v1/governor/enforce`. */
export interface RamGovernorEnforceRequest {
  dry_run?: boolean;
  force_target_mb?: number;
}

/** Response DTO for `POST /v1/governor/enforce`. */
export interface RamGovernorEnforceResponse {
  watermark_before: RamWatermark;
  watermark_after: RamWatermark;
  used_mb_before: number;
  used_mb_after: number;
  limit_mb: number;
  overshoot_pct: number;
  evicted_hands: HandId[];
  enforcement_ms: number;
  dry_run: boolean;
}

// ---------------------------------------------------------------------------
// Phase 5 Multi-Engine Matrix (`crates/sahasra-runtime/src/engine_matrix.rs`)
// ---------------------------------------------------------------------------

/** Single browser/eco engine capability entry inside {@link EngineMatrixReport}. */
export interface EngineMatrixEntry {
  engine_id: string;
  engine: BrowserEngine | null;
  engine_mode: EngineMode;
  available: boolean;
  built_in: boolean;
  byob_agpl_external: boolean;
  binary_path: string | null;
  discovery_source: string | null;
  license: string;
  supports_zero_restart_takeover: boolean;
  cold_start_class: string;
  notes: string;
}

/** Response DTO for `GET /v1/engines`. */
export interface EngineMatrixReport {
  host_os: string;
  host_arch: string;
  default_full_engine: string;
  default_eco_engine: string;
  entries: EngineMatrixEntry[];
}

// ---------------------------------------------------------------------------
// Phase 6 Enclave Isolation & L3 Planning (`crates/sahasra-net/src/{policy,l3_isolation}.rs`)
// ---------------------------------------------------------------------------

/** Host kernel isolation backend identifier for L3 planning. */
export type L3IsolationBackend =
  | 'linux_net_ns_nftables'
  | 'mac_os_network_extension'
  | 'windows_wfp'
  | 'unsupported';

/** Honest host OS capability probe for L3 kernel/container network isolation. */
export interface L3CapabilityProbe {
  os: string;
  arch: string;
  backend: L3IsolationBackend;
  kernel_enforcement_ready: boolean;
  requires_privileged_helper: boolean;
  unprivileged_userns_available: boolean | null;
  nft_binary_available: boolean;
  unshare_binary_available: boolean;
  container_runtime_available: string | null;
  advisory_notes: string[];
}

/** Support classification for a single host network isolation tier. */
export type IsolationSupportStatus = 'supported' | 'conditional' | 'unsupported';

/** Honest capability descriptor for one isolation tier (`l1`, `l2`, `l3_linux`, `l3_container`). */
export interface IsolationCapability {
  level: IsolationLevel;
  status: IsolationSupportStatus;
  kernel_enforced: boolean;
  mechanism: string;
  guarantees: string[];
  limitations: string[];
}

/** Complete host OS isolation capability matrix (ADR-007). */
export interface HostIsolationReport {
  os: string;
  arch: string;
  l1: IsolationCapability;
  l2: IsolationCapability;
  l3_linux: IsolationCapability;
  l3_container: IsolationCapability;
}

/** Outcome severity for an individual enclave network preflight check. */
export type PreflightCheckStatus = 'pass' | 'warn' | 'fail';

/** Single verification item inside {@link PreflightCheckReport}. */
export interface PreflightCheckItem {
  id: string;
  status: PreflightCheckStatus;
  message: string;
  remediation: string | null;
}

/** Complete enclave network preflight verification report. */
export interface PreflightCheckReport {
  os: string;
  arch: string;
  isolation_level: IsolationLevel;
  routing_mode: RoutingMode;
  host_isolation: HostIsolationReport;
  items: PreflightCheckItem[];
}

/** Concrete leak-check verification command and expectation for L3 isolation audits. */
export interface LeakCheckAssertion {
  id: string;
  description: string;
  expected_outcome: string;
  verification_command: string;
  requires_kernel_boundary: boolean;
}

/** Honest macOS Network Extension / `pf` anchor advisory specification. */
export interface MacOsAdvisorySpec {
  network_extension_class: string;
  requires_apple_entitlement: boolean;
  pf_anchor_name: string;
  pf_anchor_rules: string;
  leak_check_assertions: LeakCheckAssertion[];
}

/** Deterministic L3 isolation plan generated for an Enclave. */
export interface L3IsolationPlan {
  enclave_name: string;
  isolation_level: IsolationLevel;
  routing_mode: RoutingMode;
  strict_isolation: boolean;
  backend: L3IsolationBackend;
  loopback_proxy_addr: string;
  linux_nftables_table: string;
  linux_nftables_ruleset: string;
  linux_unshare_args: string[];
  macos_advisory: MacOsAdvisorySpec;
  windows_wfp_advisory: string | null;
}

/** Response DTO for `GET /v1/enclaves/{name}/isolation`. */
export interface EnclaveIsolationReport {
  enclave: string;
  isolation_level: IsolationLevel;
  host_capabilities: L3CapabilityProbe;
  preflight: PreflightCheckReport;
  l3_plan: L3IsolationPlan;
}

// ---------------------------------------------------------------------------
// Phase 6 Tamper-Evident Audit Export (`crates/sahasra-vault/src/audit_export.rs`)
// ---------------------------------------------------------------------------

/** Serialization format accepted by `GET /v1/audit/export`. */
export type AuditExportFormat = 'jsonl' | 'csv';

/** Query parameters accepted by `GET /v1/audit/export`. */
export interface ExportAuditQuery {
  format?: AuditExportFormat;
  enclave?: string;
  limit?: number;
}

/** Response DTO for `GET /v1/audit/export`. */
export interface AuditExportResponse {
  format: AuditExportFormat;
  count: number;
  chain_valid: boolean;
  head_hash: string | null;
  content: string;
}

// ---------------------------------------------------------------------------
// Phase 7 Multi-Kind Hands: API, MCP & Desktop (`crates/sahasra-runtime/src/{api,mcp,desktop}_hand.rs`)
// ---------------------------------------------------------------------------

/** Canonical uppercase HTTP verb accepted by `ApiHand`. */
export type ApiHttpMethod = 'GET' | 'POST' | 'PUT' | 'PATCH' | 'DELETE' | 'HEAD';

/** Structured REST or GraphQL request specification executed by `ApiHand`. */
export interface ApiRequestSpec {
  method: ApiHttpMethod;
  url: string;
  headers?: Record<string, string>;
  body?: unknown;
  graphql_query?: string | null;
  graphql_variables?: unknown;
  timeout_ms?: number | null;
  max_response_bytes?: number | null;
}

/** Request DTO for `POST /v1/hands/api/invoke`. */
export interface InvokeApiHandRequest {
  enclave?: string;
  hand_id?: string;
  request: ApiRequestSpec;
}

/** Response DTO for `POST /v1/hands/api/invoke`. */
export interface ApiResponseResult {
  hand_id: HandId;
  enclave: string;
  method: ApiHttpMethod;
  url: string;
  status_code: number;
  headers: Record<string, string>;
  body_text: string;
  body_json: unknown | null;
  truncated: boolean;
  latency_ms: number;
}

/** Request DTO for `POST /v1/hands/mcp/call`. */
export interface CallMcpHandRequest {
  enclave?: string;
  hand_id?: string;
  server_command?: string;
  server_args?: string[];
  allowed_tools?: string[];
  mock?: boolean;
  tool_name: string;
  arguments?: unknown;
}

/** Response DTO for `POST /v1/hands/mcp/call`. */
export interface McpToolCallResult {
  hand_id: HandId;
  tool_name: string;
  is_error: boolean;
  content: unknown;
  latency_ms: number;
}

/** Tagged desktop GUI inspection or input action executed by `DesktopHand`. */
export type DesktopAction =
  | {
      kind: 'list_windows';
    }
  | {
      kind: 'focus_window';
      app_name: string;
    }
  | {
      kind: 'click';
      x: number;
      y: number;
      button: string;
    }
  | {
      kind: 'type_text';
      text: string;
    }
  | {
      kind: 'press_key';
      key: string;
      modifiers?: string[];
    }
  | {
      kind: 'read_accessibility_tree';
      app_name: string;
      max_depth: number;
    };

/** Request DTO for `POST /v1/hands/desktop/action`. */
export interface RunDesktopActionRequest {
  enclave?: string;
  hand_id?: string;
  approved?: boolean;
  use_mock?: boolean;
  action: DesktopAction;
}

/** Screen-space bounding rectangle for a desktop window. */
export interface DesktopRect {
  x: number;
  y: number;
  width: number;
  height: number;
}

/** Snapshot metadata for a visible desktop application window. */
export interface DesktopWindowInfo {
  window_id: string;
  app_name: string;
  title: string;
  bounds: DesktopRect;
  focused: boolean;
}

/** Response DTO for `POST /v1/hands/desktop/action`. */
export interface DesktopActionResult {
  hand_id: HandId;
  action_kind: string;
  ok: boolean;
  summary: string;
  windows: DesktopWindowInfo[];
  data: unknown;
  latency_ms: number;
}

// ---------------------------------------------------------------------------
// Phase 7 Commercial Licensing, Team RBAC & Cloud Hybrid Fleet (`crates/sahasra-core/src/{commercial,rbac,fleet}.rs`)
// ---------------------------------------------------------------------------

/** Request DTO for `POST /v1/license/activate`. */
export interface ActivateLicenseRequest {
  license_key: string;
}

/** Request DTO for `POST /v1/license/verify`. */
export interface VerifyLicenseRequest {
  license_key: string;
}

/** Response DTO for `POST /v1/license/verify`. */
export interface LicenseVerifyResponse {
  valid: boolean;
  edition: Edition | null;
  license_id: string | null;
  holder: string | null;
  seats: number | null;
  expires_at: string | null;
  enabled_features: CommercialFeature[];
  error: string | null;
}

/** Active daemon authentication/RBAC enforcement mode. */
export type RbacMode = 'local_uid' | 'bearer_rbac';

/** Hierarchical Team RBAC role (`viewer < operator < admin < owner`). */
export type RbacRole = 'viewer' | 'operator' | 'admin' | 'owner';

/** Response DTO for `GET /v1/rbac/status`. */
export interface RbacStatusResponse {
  enabled: boolean;
  mode: RbacMode;
  token_count: number;
  current_principal: string;
  current_roles: string[];
}

/** Request DTO for `POST /v1/rbac/tokens`. */
export interface MintRbacTokenRequest {
  principal: string;
  role: RbacRole;
  allowed_enclaves?: string[];
  ttl_secs?: number | null;
}

/** Response DTO for `POST /v1/rbac/tokens`. */
export interface MintTokenResponse {
  token_id: string;
  principal: string;
  role: RbacRole;
  token: string;
  created_at: string;
  expires_at: string | null;
}

/** Operational health classification of a Cloud Hybrid fleet worker node. */
export type CloudNodeHealth = 'healthy' | 'degraded' | 'draining' | 'offline';

/** Registered Cloud Hybrid worker node specification and telemetry. */
export interface CloudNodeSpec {
  node_id: string;
  region: string;
  endpoint_url: string;
  total_ram_mb: number;
  used_ram_mb: number;
  active_hands: number;
  max_hands: number;
  supported_engines: BrowserEngine[];
  health: CloudNodeHealth;
  labels: Record<string, string>;
  last_heartbeat_at: string;
}

/** Response DTO for `GET /v1/fleet/nodes`. */
export interface FleetSnapshot {
  overflow_mode: OverflowMode;
  total_nodes: number;
  healthy_nodes: number;
  total_ram_mb: number;
  used_ram_mb: number;
  total_active_hands: number;
  nodes: CloudNodeSpec[];
}

/** Request DTO for `POST /v1/fleet/nodes`. */
export interface RegisterFleetNodeRequest {
  node_id: string;
  region: string;
  endpoint_url: string;
  total_ram_mb: number;
  used_ram_mb?: number;
  active_hands?: number;
  max_hands: number;
  supported_engines?: BrowserEngine[];
  health?: CloudNodeHealth;
  labels?: Record<string, string>;
}

/** Response DTO for `DELETE /v1/fleet/nodes/{id}`. */
export interface RemoveFleetNodeResponse {
  removed: boolean;
  node_id: string;
}

/** Request DTO for `POST /v1/fleet/plan`. */
export interface PlanFleetPlacementRequest {
  enclave?: string;
  estimated_ram_mb: number;
  mode?: OverflowMode;
  preferred_region?: string | null;
}

/** Response DTO for `POST /v1/fleet/plan`. */
export interface FleetPlacementDecision {
  target: OverflowTarget;
  selected_node_id: string | null;
  selected_endpoint: string | null;
  reason: string;
}

// ---------------------------------------------------------------------------
// Scheduled Watch-and-Order & Human-in-the-Loop Payment Handoff (`/v1/schedules*`)
// ---------------------------------------------------------------------------

export type WatchCondition =
  | { kind: 'always' }
  | { kind: 'text_contains'; needle: string; case_sensitive?: boolean }
  | { kind: 'text_absent'; needle: string; case_sensitive?: boolean }
  | { kind: 'element_present'; role?: string | null; name_contains: string };

export type WatchTrigger =
  | { kind: 'at'; run_at: string; prewarm_secs?: number }
  | {
      kind: 'poll';
      interval_ms?: number;
      max_attempts?: number | null;
      watch_mode?: EngineMode;
      condition?: WatchCondition;
    };

export type WatchActionStep =
  | { kind: 'navigate'; url: string }
  | { kind: 'click_text'; name_contains: string; role?: string | null }
  | { kind: 'type_into'; name_contains: string; text: string; submit?: boolean }
  | { kind: 'press_key'; key: string }
  | { kind: 'wait_ms'; ms: number };

export type HumanHandoffMode = 'wait_for_human_payment' | 'wait_for_human_review';

export type WatchTaskState =
  | 'scheduled'
  | 'prewarming'
  | 'watching'
  | 'executing'
  | 'waiting_human_verification'
  | 'waiting_human_payment'
  | 'completed'
  | 'cancelled'
  | 'failed';

export type ExecutionProfile =
  | 'standard_browser'
  | 'turbo_browser'
  | 'hybrid_protocol'
  | 'script_pipeline';

/** Alias for {@link ExecutionProfile} used across `/v1/schedules*` payloads. */
export type ScheduleExecutionProfile = ExecutionProfile;

export interface ProtocolProbeSpec {
  url: string;
  method?: string;
  headers?: Record<string, string>;
  match_json_path?: string | null;
  match_contains?: string | null;
  absent_contains?: string | null;
  respect_etag?: boolean;
}

export interface ProtocolActionSpec {
  url: string;
  method?: string;
  headers?: Record<string, string>;
  body?: string | null;
  extract_checkout_url_json_path?: string | null;
  extract_order_id_json_path?: string | null;
  expected_status_min?: number;
  expected_status_max?: number;
}

export interface CreateScheduleRequest {
  name: string;
  enclave?: string;
  url: string;
  existing_hand_id?: HandId | null;
  trigger: WatchTrigger;
  pre_payment_actions?: WatchActionStep[];
  handoff_mode?: HumanHandoffMode;
  notify_desktop?: boolean;
  captcha_guard_keywords?: string[];
  execution_profile?: ExecutionProfile;
  calibrate_server_clock?: boolean;
  protocol_probe?: ProtocolProbeSpec | null;
  protocol_action?: ProtocolActionSpec | null;
  script_name?: string | null;
  script_pipeline?: ProtocolPipelineSpec | null;
  script_vars?: Record<string, string>;
}

export interface CompleteScheduleRequest {
  note?: string | null;
  resume_after_verification?: boolean;
}

export interface ScheduleTaskSummary {
  schedule_id: string;
  name: string;
  enclave: string;
  url: string;
  state: WatchTaskState;
  trigger: WatchTrigger;
  handoff_mode: HumanHandoffMode;
  hand_id?: HandId | null;
  takeover_token?: string | null;
  attempts: number;
  countdown_secs?: number | null;
  last_title?: string | null;
  last_message?: string | null;
  error?: string | null;
  notify_desktop: boolean;
  execution_profile?: ScheduleExecutionProfile;
  clock_offset_ms?: number | null;
  probe_rtt_ms?: number | null;
  trigger_dispatch_latency_ms?: number | null;
  /** Same daemon dispatch interval in whole microseconds, when measured. */
  trigger_dispatch_latency_us?: number | null;
  checkout_url?: string | null;
  order_id?: string | null;
  script_name?: string | null;
  persisted?: boolean;
  created_at: string;
  updated_at: string;
}

export interface CancelScheduleResponse {
  cancelled: boolean;
  schedule_id: string;
}

// ---------------------------------------------------------------------------
// Zero-Disruption OTA Auto-Update & Config Hot-Reload (`/v1/system/*`)
// ---------------------------------------------------------------------------

/** Release update channel tracked by `sahasrad`'s OTA engine. */
export type OtaChannel = 'stable' | 'beta' | 'nightly';

/** Lifecycle state of `sahasrad`'s zero-disruption OTA updater. */
export type OtaState =
  | 'idle'
  | 'checking'
  | 'available'
  | 'update_available'
  | 'staging'
  | 'staged'
  | 'deferred_busy'
  | 'pending_idle_swap'
  | 'applying'
  | 'applied'
  | 'rolling_back'
  | 'rolled_back'
  | 'failed'
  | 'error';

/** Startup recovery report restored from `hot_upgrade_checkpoint.json` after a hot-upgrade swap. */
export interface HotUpgradeRecoveryReport {
  recovered: boolean;
  from_version?: string | null;
  to_version?: string | null;
  hands_restored: number;
  hands_failed: number;
  schedules_restored: number;
  recovered_at?: string | null;
}

/** Background Auto-OTA policy DTO (`GET/POST /v1/system/update/policy`). */
export interface OtaAutoPolicy {
  enabled: boolean;
  check_interval_secs: number;
  auto_stage: boolean;
  auto_apply_when_idle: boolean;
  channel: OtaChannel | (string & {});
  manifest_url?: string | null;
  require_ed25519_signature: boolean;
}

/** Per-target binary artifact descriptor inside an {@link OtaManifest}. */
export interface OtaManifestArtifact {
  url: string;
  sha256: string;
  signature_b64?: string | null;
}

/** Signed OTA release manifest served to `sahasrad` (`ota-manifest.json`). */
export interface OtaManifest {
  version: string;
  channel: string;
  published_at: string;
  release_notes?: string | null;
  artifacts: Record<string, OtaManifestArtifact>;
}

/** Response DTO for `GET /v1/system/update/status`. */
export interface OtaStatusResponse {
  current_version: string;
  channel: string;
  state: OtaState | (string & {});
  available_version?: string | null;
  target_triple?: string;
  latest_version?: string | null;
  update_available?: boolean;
  staged_version?: string | null;
  staged_path?: string | null;
  staged_sha256?: string | null;
  signature_verified?: boolean;
  busy_sessions?: number;
  busy_reason?: string | null;
  deferred_apply?: boolean;
  rollback_version?: string | null;
  rollback_available?: boolean;
  previous_binary_path?: string | null;
  active_hands?: number;
  active_schedules?: number;
  deferred_reason?: string | null;
  last_checked_at?: string | null;
  last_error?: string | null;
  hot_reloads_count?: number;
  last_recovery?: HotUpgradeRecoveryReport | null;
}

/** Request DTO for `POST /v1/system/update/check`. */
export interface OtaCheckRequest {
  channel?: string;
  manifest_url?: string | null;
}

/** Response DTO for `POST /v1/system/update/check`. */
export interface OtaCheckResponse {
  current_version: string;
  latest_version: string;
  channel: string;
  update_available: boolean;
  target_triple?: string;
  artifact_url?: string | null;
  sha256?: string | null;
  signature_b64?: string | null;
  release_notes?: string | null;
  published_at?: string | null;
  checked_at?: string;
  status?: OtaStatusResponse;
}

/** Request DTO for `POST /v1/system/update/stage`. */
export interface OtaStageRequest {
  version?: string;
  artifact_url?: string | null;
  sha256?: string | null;
  signature_b64?: string | null;
  manifest_url?: string | null;
  public_key_b64?: string | null;
}

/** Response DTO for `POST /v1/system/update/stage`. */
export interface OtaStageResponse {
  staged?: boolean;
  staged_version?: string;
  staged_path?: string;
  version?: string;
  artifact_path?: string | null;
  sha256?: string | null;
  sha256_verified?: boolean;
  signature_verified?: boolean;
  bytes_written?: number;
  staged_at?: string;
  status?: OtaStatusResponse;
}

/** Request DTO for `POST /v1/system/update/apply`. */
export interface OtaApplyRequest {
  defer_while_busy?: boolean;
  force?: boolean;
  dry_run?: boolean;
}

/** Response DTO for `POST /v1/system/update/apply`. */
export interface OtaApplyResponse {
  applied: boolean;
  deferred?: boolean;
  dry_run?: boolean;
  active_version?: string;
  previous_version?: string;
  target_version?: string;
  busy_sessions?: number;
  busy_reason?: string | null;
  checkpoint_path?: string | null;
  active_hands?: number;
  active_schedules?: number;
  checkpoint_saved?: boolean;
  backup_path?: string | null;
  reason?: string | null;
  message?: string | null;
  status?: OtaStatusResponse;
}

/** Response DTO for `POST /v1/system/update/rollback`. */
export interface OtaRollbackResponse {
  rolled_back: boolean;
  previous_version?: string;
  restored_version?: string | null;
  backup_path?: string | null;
  message?: string | null;
  status?: OtaStatusResponse;
}

/** Request DTO for `POST /v1/system/reload`. */
export interface ConfigReloadRequest {
  config_path?: string | null;
  enclaves_dir?: string | null;
}

/** Response DTO for `POST /v1/system/reload`. */
export interface ConfigReloadResponse {
  reloaded: boolean;
  max_ram_mb?: number;
  max_concurrent_hands?: number;
  enclaves_loaded?: number;
  scripts_loaded?: number;
  reload_count?: number;
  active_hands_preserved?: number;
  config_path?: string | null;
  enclaves_dir?: string | null;
  changed_keys?: string[];
  warnings?: string[];
  reloaded_at?: string;
}

// ---------------------------------------------------------------------------
// Zero-Browser Script Engine & Multi-Step Protocol Pipelines (`/v1/scripts*`, `/v1/hands/script/run`)
// ---------------------------------------------------------------------------

/** Execution runtime backing a zero-browser Sahasra script. */
export type ScriptKind =
  | 'protocol_pipeline'
  | 'python'
  | 'bun'
  | 'node'
  | 'typescript'
  | 'javascript'
  | 'shell';

/** Provenance of a registered or ad-hoc Sahasra script. */
export type ScriptSource = 'user' | 'builtin' | 'disk' | 'file' | 'api' | 'inline' | 'registry';

/** Structured handoff directive emitted by a script or protocol pipeline upon completion. */
export type ScriptHandoffAction =
  | 'none'
  | 'done'
  | 'handoff_payment'
  | 'handoff_review'
  | 'halt_verification'
  | 'retry';

/** Single HTTP request step inside a declarative zero-browser {@link ProtocolPipelineSpec}. */
export interface ProtocolPipelineStep {
  name: string;
  url: string;
  method?: string;
  headers?: Record<string, string>;
  body?: string | null;
  expect_status_min?: number;
  expect_status_max?: number;
  expected_status_min?: number;
  expected_status_max?: number;
  extract_json?: Record<string, string>;
  extract?: Record<string, string>;
  extract_header?: Record<string, string>;
  extract_cookie?: Record<string, string>;
  timeout_ms?: number | null;
  /** @deprecated Legacy alias normalized to `name` when sent to `sahasrad`. */
  id?: string;
  /** @deprecated Legacy alias normalized to `extract_header` when sent to `sahasrad`. */
  extract_headers?: Record<string, string>;
  match_json_path?: string | null;
  match_contains?: string | null;
  absent_contains?: string | null;
  respect_etag?: boolean;
  delay_ms?: number | null;
}

/** Declarative multi-step zero-browser HTTP protocol pipeline specification. */
export interface ProtocolPipelineSpec {
  name?: string | null;
  description?: string | null;
  enclave?: string | null;
  base_url?: string | null;
  vars?: Record<string, string>;
  headers?: Record<string, string>;
  steps: ProtocolPipelineStep[];
  handoff_checkout_var?: string | null;
  handoff_order_id_var?: string | null;
  materialize_browser_on_handoff?: boolean;
  handoff_action?: ScriptHandoffAction | (string & {}) | null;
  checkout_url_template?: string | null;
  order_id_template?: string | null;
  checkout_url_var?: string | null;
  order_id_var?: string | null;
  captcha_guard_keywords?: string[];
  respect_retry_after?: boolean;
  timeout_ms?: number | null;
}

/** Compact registry metadata returned by `GET /v1/scripts`. */
export interface ScriptSummary {
  name: string;
  kind: ScriptKind | (string & {});
  description?: string | null;
  source?: ScriptSource | (string & {});
  tags?: string[];
  path?: string | null;
  sha256?: string | null;
  step_count?: number | null;
  updated_at?: string | null;
}

/** Full script registry record returned by `GET /v1/scripts/{name}` and `POST /v1/scripts`. */
export interface ScriptRecord {
  name: string;
  kind: ScriptKind | (string & {});
  description?: string | null;
  source?: ScriptSource | (string & {});
  content?: string | null;
  pipeline?: ProtocolPipelineSpec | null;
  tags?: string[];
  path?: string | null;
  sha256?: string | null;
  created_at?: string | null;
  updated_at?: string | null;
}

/** Request DTO for `POST /v1/scripts`. */
export interface UpsertScriptRequest {
  name: string;
  kind: ScriptKind | (string & {});
  description?: string | null;
  content?: string | null;
  pipeline?: ProtocolPipelineSpec | null;
  tags?: string[];
}

/** Response DTO for `DELETE /v1/scripts/{name}`. */
export interface DeleteScriptResponse {
  name: string;
  deleted: boolean;
}

/** Request DTO for `POST /v1/hands/script/run`. */
export interface ScriptRunRequest {
  script_name?: string | null;
  kind?: ScriptKind | (string & {}) | null;
  content?: string | null;
  pipeline?: ProtocolPipelineSpec | null;
  enclave?: string;
  source_hand_id?: HandId | null;
  vars?: Record<string, string>;
  timeout_ms?: number | null;
  materialize_browser_on_handoff?: boolean;
  notify_desktop?: boolean;
}

/** Per-step telemetry recorded during execution of a {@link ProtocolPipelineSpec}. */
export interface PipelineStepTelemetry {
  name: string;
  method: string;
  url: string;
  status_code?: number | null;
  latency_ms: number;
  extracted_keys: string[];
  error?: string | null;
}

/** Response DTO for `POST /v1/hands/script/run`. */
export interface ScriptRunResult {
  run_id: string;
  script_name?: string | null;
  kind: ScriptKind | (string & {});
  enclave: string;
  ok: boolean;
  browser_launched: boolean;
  hand_id?: HandId | null;
  takeover_token?: string | null;
  handoff_action?: ScriptHandoffAction | (string & {}) | null;
  checkout_url?: string | null;
  order_id?: string | null;
  extracted_vars: Record<string, string>;
  steps: PipelineStepTelemetry[];
  stdout?: string | null;
  stderr?: string | null;
  exit_code?: number | null;
  total_latency_ms: number;
  error?: string | null;
}

// ---------------------------------------------------------------------------
// Wave G: Zero-Browser Script Recorder (`/v1/hands/{id}/record/{start,status,stop}`)
// ---------------------------------------------------------------------------

/** Request DTO for `POST /v1/hands/{id}/record/start`. */
export interface StartScriptRecordingRequest {
  include_hosts?: string[];
  ignore_static_assets?: boolean;
  max_entries?: number;
}

/** Summary of a single captured HTTP exchange during browser script recording. */
export interface CapturedHttpExchangeSummary {
  seq: number;
  method: string;
  url: string;
  status: number;
  content_type: string | null;
  resource_type: string | null;
  duration_ms: number;
  captured_at: string;
}

/** Live recording status returned by `POST /v1/hands/{id}/record/start` and `GET /v1/hands/{id}/record/status`. */
export interface ScriptRecordingStatus {
  hand_id: HandId;
  recording: boolean;
  started_at: string | null;
  captured_count: number;
  ignored_static_count: number;
  include_hosts: string[];
  ignore_static_assets: boolean;
  max_entries: number;
  captured_requests: CapturedHttpExchangeSummary[];
}

/** Request DTO for `POST /v1/hands/{id}/record/stop`. */
export interface StopScriptRecordingRequest {
  script_name?: string | null;
  description?: string | null;
  save_script?: boolean;
  save_cookies_to_vault?: boolean;
  vault_session_key?: string | null;
  min_status?: number;
  max_status?: number;
}

/** Response DTO for `POST /v1/hands/{id}/record/stop` containing the synthesized zero-browser pipeline. */
export interface StopScriptRecordingResponse {
  hand_id: HandId;
  enclave: string;
  captured_count: number;
  synthesized_steps: number;
  extracted_variables: string[];
  cookies_captured: number;
  cookies_saved_to_vault: boolean;
  vault_session_key: string;
  saved_script_name: string | null;
  pipeline: ProtocolPipelineSpec;
  pipeline_toml: string;
  warnings: string[];
}

// ---------------------------------------------------------------------------
// Wave L: DevTools Observability (`/v1/hands/{id}/{console,network,screenshot}`)
// ---------------------------------------------------------------------------

/** Canonical console log severity levels captured from CDP Runtime/Log domains. */
export type ConsoleLogLevel = 'log' | 'info' | 'warn' | 'warning' | 'error' | 'debug';

/** Single browser console entry returned by `GET /v1/hands/{id}/console`. */
export interface ConsoleEntry {
  level: ConsoleLogLevel | (string & {});
  text: string;
  timestamp_ms: number;
  url?: string | null;
  line?: number | null;
}

/** Query parameters accepted by `GET /v1/hands/{id}/console`. */
export interface ConsoleQuery {
  level?: ConsoleLogLevel | (string & {});
  limit?: number;
  clear?: boolean;
}

/** Response DTO for `GET /v1/hands/{id}/console`. */
export interface ConsoleLogResponse {
  hand_id: HandId;
  entries: ConsoleEntry[];
  total_captured: number;
}

/** A modal on the Hand's active Chromium page. */
export interface PendingBrowserDialog {
  id: string;
  kind: 'alert' | 'confirm' | 'prompt' | 'beforeunload';
  message: string;
  url: string;
  default_prompt: string | null;
  frame_id: string | null;
}

export interface BrowserDialogStatus {
  hand_id: HandId;
  pending: PendingBrowserDialog | null;
}

/** The dialog_id comes from browserDialog(). Text applies to accepted prompts. */
export type ResolveBrowserDialog = { dialog_id: string } & (
  | { action: 'accept'; text?: string }
  | { action: 'dismiss'; text?: never }
);

export interface BrowserDialogResolution {
  hand_id: HandId;
  dialog_id: string;
  action: ResolveBrowserDialog['action'];
}

/** Single browser network request/response entry returned by `GET /v1/hands/{id}/network`. */
export interface NetworkEntry {
  request_id: string;
  method: string;
  url: string;
  status?: number | null;
  mime_type?: string | null;
  resource_type?: string | null;
  duration_ms?: number | null;
  failed: boolean;
  error_text?: string | null;
  timestamp_ms: number;
}

/** Query parameters accepted by `GET /v1/hands/{id}/network`. */
export interface NetworkQuery {
  status_min?: number;
  url_contains?: string;
  failed_only?: boolean;
  limit?: number;
  clear?: boolean;
}

/** Response DTO for `GET /v1/hands/{id}/network`. */
export interface NetworkLogResponse {
  hand_id: HandId;
  entries: NetworkEntry[];
  total_captured: number;
}

export type NetworkBody =
  | { status: 'not_requested' }
  | { status: 'text'; text: string; truncated: boolean }
  | {
      status: 'unavailable';
      reason: 'capture_incomplete' | 'request_failed' | 'unsupported_response' | 'too_large' | 'not_retained';
    };

export interface NetworkDetailResponse {
  hand_id: HandId;
  entry: NetworkEntry;
  request_headers: Record<string, string>;
  response_headers: Record<string, string>;
  body: NetworkBody;
}

/** Image encoding format accepted by `POST /v1/hands/{id}/screenshot`. */
export type ScreenshotFormat = 'png' | 'jpeg' | 'webp';

/** Request DTO for `POST /v1/hands/{id}/screenshot`. */
export interface ScreenshotRequest {
  full_page?: boolean;
  format?: ScreenshotFormat;
  quality?: number;
  selector?: string | null;
}

/** Response DTO for `POST /v1/hands/{id}/screenshot`. */
export interface ScreenshotResponse {
  hand_id: HandId;
  format: ScreenshotFormat | (string & {});
  mime_type: string;
  width: number;
  height: number;
  byte_len: number;
  data_b64: string;
}

/** Request DTO for `POST /v1/hands/{id}/pdf`. */
export interface PdfExportRequest {
  landscape?: boolean;
  print_background?: boolean;
  scale?: number;
  page_ranges?: string | null;
  prefer_css_page_size?: boolean;
}

/** Response DTO for `POST /v1/hands/{id}/pdf`. */
export interface PdfExportResponse {
  hand_id: HandId;
  mime_type: string;
  byte_len: number;
  data_b64: string;
}
