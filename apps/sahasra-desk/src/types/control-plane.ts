/**
 * Control-plane DTOs mirroring `crates/sahasra-core` and
 * `docs/05-mvp-specification.md` (Sections 2–6).
 */

export type EngineMode = 'full' | 'eco' | 'cli';

export type HandKind = 'browser' | 'cli';

export type InteractionMode = 'headless' | 'observe' | 'takeover';

export type EnclavePolicy = 'autonomous' | 'supervised' | 'human_only';

export type HandState =
  | 'Created'
  | 'Starting'
  | 'Running'
  | 'Paused'
  | 'Hibernated'
  | 'Failed'
  | 'Closed';

export type PauseReason = 'Takeover' | 'Approval' | 'Manual';

export type Edition = 'community' | 'pro' | 'team' | 'cloud_hybrid';

export type BudgetWatermark = 'normal' | 'soft' | 'hard';

export type GridLayout = '2x2' | '3x2' | '3x3';

export type DataSourceMode = 'demo' | 'live';

export type DaemonConnectionState = 'online' | 'reconnecting' | 'offline' | 'demo';

export type ConnectionMode = 'live-tauri' | 'live-http' | 'demo-simulation';

export type CursorColorToken = 'jade' | 'azure' | 'amber' | 'emerald' | 'violet';

export interface ApiError {
  code: string;
  message: string;
  hint?: string | null;
  retryable: boolean;
}

export interface ApiMeta {
  request_id: string;
  daemon_version: string;
  timestamp: string;
}

export interface ApiEnvelope<T> {
  ok: boolean;
  data: T | null;
  error: ApiError | null;
  meta: ApiMeta;
}

export interface RamBudgetSummary {
  used_mb: number;
  limit_mb: number;
  ratio: number;
  watermark: BudgetWatermark;
  soft_watermark_ratio: number;
  hard_watermark_ratio: number;
  last_eviction_hand_id?: string | null;
}

export interface HealthResponse {
  status: 'ok' | 'degraded';
  daemon_connected?: boolean;
  daemon_version: string;
  pid: number;
  uptime_sec: number;
  socket_path: string;
  transport: 'uds' | 'loopback_debug' | 'tauri_ipc' | 'fixture';
  latency_ms: number;
  available_engines: EngineMode[];
  active_hands: number;
  max_hands: number;
  ram_budget: RamBudgetSummary;
  edition: Edition;
}

export interface VirtualCursorState {
  actor: 'agent' | 'human';
  agent_label: string;
  color_token: CursorColorToken;
  x: number;
  y: number;
  viewport_w: number;
  viewport_h: number;
  action: 'move' | 'click' | 'type' | 'hover' | 'scroll';
  target_ref?: string;
  label?: string;
  updated_at: string;
}

export interface HandSummary {
  hand_id: string;
  uuid: string;
  name: string;
  enclave: string;
  kind: HandKind;
  engine_mode: EngineMode;
  interaction_mode: InteractionMode;
  policy: EnclavePolicy;
  state: HandState;
  pause_reason?: PauseReason | null;
  url: string;
  title: string;
  rss_mb: number;
  snapshot_rev: number;
  agent_label?: string;
  last_action?: string;
  takeover_reason?: string | null;
  takeover_category?: 'auth' | 'captcha' | 'payment' | 'approval' | 'other' | null;
  takeover_token?: string | null;
  agent_queue_depth?: number;
  chromium_pid?: number | null;
  checkpoint_rev?: number | null;
  cli_command?: string[] | null;
  cursor?: VirtualCursorState | null;
  updated_at: string;
}

export interface SwarmSummary {
  swarm_id: string;
  name: string;
  status: 'Queued' | 'Running' | 'Paused' | 'Completed' | 'Failed';
  completed: number;
  running: number;
  paused: number;
  failed: number;
  total: number;
  concurrency: number;
}

export interface EntitlementCapability {
  id: string;
  label: string;
  min_edition: Edition;
  enabled: boolean;
  description: string;
}

export interface LicenseStatusResponse {
  edition: Edition;
  display_name: string;
  license_id: string | null;
  holder: string | null;
  issuer: string;
  signature_valid: boolean;
  offline_verified: boolean;
  expires_at: string | null;
  seats: number | null;
  capabilities: EntitlementCapability[];
  verification_note: string;
}

export interface DaemonEventBase<TType extends string, TPayload> {
  seq: number;
  ts: string;
  type: TType;
  hand_id: string | null;
  payload: TPayload;
}

export type DaemonEvent =
  | DaemonEventBase<
      'hand.state_changed',
      {
        from_state: HandState;
        to_state: HandState;
        engine_mode: EngineMode;
        interaction_mode: InteractionMode;
        pause_reason?: PauseReason | null;
        url: string;
        rss_mb: number;
        reason?: string;
      }
    >
  | DaemonEventBase<
      'cursor.moved',
      {
        actor: 'agent' | 'human';
        agent_label: string;
        color_token: CursorColorToken;
        x: number;
        y: number;
        viewport_w: number;
        viewport_h: number;
      }
    >
  | DaemonEventBase<
      'cursor.action',
      {
        actor: 'agent' | 'human';
        agent_label: string;
        color_token: CursorColorToken;
        action: 'click' | 'type' | 'hover' | 'scroll';
        x: number;
        y: number;
        target_ref?: string;
        label?: string;
      }
    >
  | DaemonEventBase<
      'takeover.requested',
      {
        requested_by: 'agent' | 'policy' | 'human';
        category: 'auth' | 'captcha' | 'payment' | 'approval' | 'other';
        reason: string;
        url: string;
        urgent: boolean;
      }
    >
  | DaemonEventBase<
      'takeover.acquired',
      {
        owner_client: string;
        takeover_token: string;
        agent_queue_depth: number;
        zero_restart: true;
      }
    >
  | DaemonEventBase<
      'takeover.released',
      {
        released_by: string;
        human_note?: string | null;
        new_snapshot_rev: number;
        url: string;
      }
    >
  | DaemonEventBase<
      'budget.warning' | 'budget.critical' | 'budget.action_taken',
      {
        used_mb: number;
        limit_mb: number;
        ratio: number;
        watermark: 'soft' | 'hard';
        affected_hands: string[];
        action: 'notify' | 'hibernate_idle';
      }
    >
  | DaemonEventBase<
      'swarm.progress',
      {
        swarm_id: string;
        status: SwarmSummary['status'];
        completed: number;
        running: number;
        paused: number;
        failed: number;
        total: number;
        active_hand_ids: string[];
      }
    >;

export interface TakeoverResult {
  hand_id: string;
  state: HandState;
  pause_reason: PauseReason;
  takeover_token: string;
  agent_queue_frozen: boolean;
  zero_restart: boolean;
}

export interface ResumeResult {
  hand_id: string;
  previous_state: HandState;
  state: HandState;
  url: string;
  snapshot_rev: number;
  human_note?: string | null;
}

export interface AuditRecordDto {
  id: string;
  timestamp: string;
  enclave: string;
  hand_id: string | null;
  actor: string;
  action: string;
  outcome: string;
  metadata: Record<string, unknown>;
}

export type DaemonEventCategory =
  | 'hand'
  | 'takeover'
  | 'swarm'
  | 'audit'
  | 'ram'
  | 'cursor'
  | 'dag'
  | 'proxy'
  | 'engine';

export type DaemonEventLevel = 'info' | 'warn' | 'error';

export interface DaemonEventDto {
  id: string;
  seq: number;
  ts: string;
  type: string;
  category: DaemonEventCategory;
  level: DaemonEventLevel;
  hand_id: string | null;
  summary: string;
  payload: Record<string, unknown>;
}

export interface SwarmTaskDraft {
  id: string;
  url: string;
  goal: string;
  enclave?: string;
}

export interface SwarmRunRequestDto {
  name: string;
  concurrency: number;
  engine_mode: 'full' | 'eco';
  enclave: string;
  tasks: SwarmTaskDraft[];
}

export interface SwarmTaskResultDto {
  task_id: string;
  hand_id: string | null;
  state: 'queued' | 'running' | 'paused' | 'succeeded' | 'failed' | 'cancelled';
  url: string | null;
  elapsed_ms: number;
  snapshot_rev: number | null;
  output: string | null;
  error: string | null;
}

export interface SwarmRunDto {
  swarm_id: string;
  name: string;
  status: 'Queued' | 'Running' | 'Paused' | 'Completed' | 'Failed';
  engine_mode: 'full' | 'eco';
  enclave: string;
  concurrency: number;
  total: number;
  completed: number;
  running: number;
  paused: number;
  failed: number;
  created_at: string;
  results: SwarmTaskResultDto[];
}

export type MultiCursorActionKind = 'click' | 'fill' | 'type' | 'press' | 'navigate';

export interface MultiCursorTargetPreview {
  hand_id: string;
  hand_name: string;
  enclave: string;
  policy: EnclavePolicy;
  allowed: boolean;
  blocked_reason: string | null;
  redacted_preview: string;
  resolved_vars: string[];
}

export interface MultiCursorGroupDto {
  group_id: string;
  leader_hand_id: string | null;
  follower_hand_ids: string[];
  sync_enabled: boolean;
  jitter_ms: number;
  last_broadcast_at: string | null;
  last_action_template: string | null;
}

export interface MultiCursorDispatchResult {
  group_id: string;
  action_kind: MultiCursorActionKind;
  template: string;
  dispatched_count: number;
  blocked_count: number;
  targets: MultiCursorTargetPreview[];
  timestamp: string;
}

export interface CreateHandRequestDto {
  name: string;
  enclave?: string;
  url?: string;
  engine_mode?: EngineMode;
  interaction_mode?: InteractionMode;
}

export interface HibernateResultDto {
  hand_id: string;
  previous_state: HandState;
  state: HandState;
  checkpoint_rev: number;
  reclaimed_mb: number;
  rss_mb: number;
  reason: string | null;
  hibernated_at: string;
}

export interface MigrationReportDto {
  hand_id: string;
  from_mode: EngineMode;
  to_mode: EngineMode;
  from_engine: string;
  to_engine: string;
  url: string;
  url_preserved: boolean;
  cookies_migrated: number;
  local_storage_keys_migrated: number;
  form_fields_migrated: number;
  runtime_rehydrated: boolean;
  duration_ms: number;
  previous_rss_mb: number;
  new_rss_mb: number;
  snapshot_rev: number;
  degradations: string[];
  warnings: string[];
  migrated_at: string;
}

export type DagNodeKindDto = 'browser' | 'cli' | 'approval';

export type DagNodeStatusValue =
  | 'pending'
  | 'running'
  | 'waiting_approval'
  | 'approved'
  | 'rejected'
  | 'succeeded'
  | 'failed'
  | 'skipped';

export interface DagNodeStatusDto {
  node_id: string;
  name: string;
  kind: DagNodeKindDto;
  status: DagNodeStatusValue;
  depends_on: string[];
  wave: number;
  enclave?: string | null;
  hand_id?: string | null;
  command_or_url?: string | null;
  prompt?: string | null;
  upstream_preview?: string | null;
  output?: string | null;
  error?: string | null;
  reviewer?: string | null;
  approval_note?: string | null;
  decided_at?: string | null;
  started_at?: string | null;
  finished_at?: string | null;
}

export type DagRunOverallStatus =
  | 'running'
  | 'paused_for_approval'
  | 'completed'
  | 'failed'
  | 'rejected';

export interface DagRunSummaryDto {
  run_id: string;
  workflow_name: string;
  status: DagRunOverallStatus;
  created_at: string;
  updated_at: string;
  total_nodes: number;
  completed_nodes: number;
  pending_approval_nodes: string[];
  nodes: DagNodeStatusDto[];
}

export interface StartDagRunRequestDto {
  workflow_name: string;
  enclave?: string;
  nodes?: Array<{
    id: string;
    name?: string;
    kind: DagNodeKindDto;
    depends_on?: string[];
    enclave?: string;
    url?: string;
    command?: string[];
    prompt?: string;
  }>;
}

export interface EnclaveProxyStatusDto {
  enclave: string;
  running: boolean;
  listen_addr: string | null;
  routing_mode: 'direct' | 'proxy';
  upstream_url: string | null;
  fail_closed: boolean;
  allowed_requests: number;
  blocked_requests: number;
  fail_closed_blocks: number;
  active_tunnels: number;
  last_checked_at: string;
  last_error?: string | null;
}

export type ScreencastFormat = 'jpeg' | 'png' | 'webp' | 'svg';

export type ScreencastQualityPreset = 'low' | 'balanced' | 'high';

export interface ScreencastSubscribeOptions {
  fps?: number;
  quality?: number;
  max_width?: number;
  max_height?: number;
  profile?: 'grid' | 'focus';
  hand?: Pick<
    HandSummary,
    'hand_id' | 'name' | 'title' | 'url' | 'enclave' | 'policy' | 'engine_mode'
  >;
}

/**
 * Canonical v0.2.0-mvp ScreencastWireFrame (`GET /v1/hands/{id}/stream`)
 * enriched with client-side rolling FPS and transport source metadata.
 */
export interface ScreencastWireFrameDto {
  hand_id: string;
  seq: number;
  format: ScreencastFormat;
  data_base64: string;
  width: number;
  height: number;
  timestamp_ms: number;
  fps_target: number;
  measured_fps: number;
  source: 'ws' | 'demo';
  byte_length?: number;
  device_scale?: number;
}

export type HumanPointerEvent = 'move' | 'down' | 'up' | 'wheel';

export type HumanMouseButton = 'left' | 'middle' | 'right' | 'none';

export type HumanKeyEvent = 'down' | 'up' | 'char';

export interface HumanPointerInputRequestDto {
  kind: 'pointer';
  event: HumanPointerEvent;
  x: number;
  y: number;
  button?: HumanMouseButton;
  click_count?: number;
  delta_x?: number;
  delta_y?: number;
}

export interface HumanKeyInputRequestDto {
  kind: 'key';
  event: HumanKeyEvent;
  key: string;
  code?: string;
  text?: string;
  modifiers?: number;
}

export type HumanInputRequestDto = HumanPointerInputRequestDto | HumanKeyInputRequestDto;

export type HumanInputKind = HumanInputRequestDto['kind'];

export interface HumanInputResponseDto {
  hand_id: string;
  accepted: boolean;
  kind: HumanInputKind;
  rtt_ms: number;
  dispatched_to: 'cdp' | 'tauri_uds' | 'http' | 'demo';
  timestamp: string;
  error?: string | null;
}

export type GovernorWatermark = 'normal' | 'warn' | 'critical';

export interface GovernorEvictionCandidateDto {
  hand_id: string;
  name?: string;
  enclave?: string;
  state: HandState;
  rss_mb: number;
  last_active_at: string;
  pinned: boolean;
  in_takeover: boolean;
  eligible: boolean;
  reason?: string | null;
}

export interface RamGovernorStatusDto {
  watermark: GovernorWatermark;
  used_mb: number;
  limit_mb: number;
  utilization_pct: number;
  overshoot_pct: number;
  overshoot_mb: number;
  active_hands: number;
  hibernated_hands: number;
  recommended_evictions: string[];
  previous_watermark?: GovernorWatermark;
  warn_threshold_pct: number;
  critical_threshold_pct: number;
  hysteresis_pct: number;
  protected_hands: string[];
  candidates: GovernorEvictionCandidateDto[];
  last_eviction_hand_id?: string | null;
  sampled_at: string;
}

export interface RamGovernorEnforceRequestDto {
  dry_run?: boolean;
  force_target_mb?: number | null;
  hands?: HandSummary[];
}

export interface RamGovernorEnforceResponseDto {
  watermark_before: GovernorWatermark;
  watermark_after: GovernorWatermark;
  used_mb_before: number;
  used_mb_after: number;
  limit_mb: number;
  overshoot_pct: number;
  evicted_hands: string[];
  enforcement_ms: number;
  dry_run: boolean;
  target_mb: number;
  skipped_hand_ids: string[];
  reclaimed_mb: number;
  enforced_at: string;
  status: RamGovernorStatusDto;
}
