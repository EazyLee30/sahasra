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
  driver?: string;
}

export interface ActResponse {
  hand_id: string;
  applied: number;
  url: string;
  snapshot_rev: number;
  eval_results?: unknown[];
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
  engine?: BrowserEngineId;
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
  engine?: BrowserEngineId;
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
  | 'engine'
  | 'schedule'
  | 'script'
  | 'system';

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
  engine?: BrowserEngineId;
  interaction_mode?: InteractionMode;
}

export type HandNavigationRequest =
  | { action: 'goto'; url: string }
  | { action: 'back' | 'forward' | 'reload' };

export interface HandPageDetails {
  url: string;
  title: string;
  snapshot_rev: number;
}

export interface HandSnapshot extends HandPageDetails {
  text: string;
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
  source: 'ws' | 'screenshot' | 'demo';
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

// ---------------------------------------------------------------------------
// Phase 5–7 Ecosystem & Commercial Plane DTOs (Wave D `/v1` contract)
// ---------------------------------------------------------------------------

export type BrowserEngineId =
  | 'chromium'
  | 'native_http_eco'
  | 'obscura'
  | 'moli'
  | 'lightpanda'
  | 'camoufox';

export type DiscoverySourceDto =
  | 'env_override'
  | 'config_override'
  | 'standard_path'
  | 'path_lookup';

export interface EngineMatrixEntryDto {
  engine_id: string;
  engine: BrowserEngineId | null;
  engine_mode: 'full' | 'eco';
  available: boolean;
  built_in: boolean;
  byob_agpl_external: boolean;
  binary_path: string | null;
  discovery_source: DiscoverySourceDto | null;
  license: string;
  supports_zero_restart_takeover: boolean;
  cold_start_class: string;
  notes: string;
}

export interface EngineMatrixReportDto {
  host_os: string;
  host_arch: string;
  default_full_engine: string;
  default_eco_engine: string;
  entries: EngineMatrixEntryDto[];
}

export type IsolationLevelDto = 'l1' | 'l2' | 'l3' | 'l3_linux' | 'l3_container';

export type L3IsolationBackendDto =
  | 'linux_net_ns_nftables'
  | 'mac_os_network_extension'
  | 'windows_wfp'
  | 'unsupported';

export type PreflightCheckStatusDto = 'pass' | 'warn' | 'fail';

export interface PreflightCheckItemDto {
  id: string;
  status: PreflightCheckStatusDto;
  message: string;
  remediation: string | null;
}

export interface LeakCheckAssertionDto {
  id: string;
  description: string;
  expected_outcome: string;
  verification_command: string;
  requires_kernel_boundary: boolean;
}

export interface L3CapabilityProbeDto {
  os: string;
  arch: string;
  backend: L3IsolationBackendDto;
  kernel_enforcement_ready: boolean;
  requires_privileged_helper: boolean;
  unprivileged_userns_available: boolean | null;
  nft_binary_available: boolean;
  unshare_binary_available: boolean;
  container_runtime_available: string | null;
  advisory_notes: string[];
}

export interface MacOsAdvisorySpecDto {
  network_extension_class: string;
  requires_apple_entitlement: boolean;
  pf_anchor_name: string;
  pf_anchor_rules: string;
  leak_check_assertions: LeakCheckAssertionDto[];
}

export interface L3IsolationPlanDto {
  enclave_name: string;
  isolation_level: IsolationLevelDto;
  routing_mode: 'direct' | 'proxy';
  strict_isolation: boolean;
  backend: L3IsolationBackendDto;
  loopback_proxy_addr: string;
  linux_nftables_table: string;
  linux_nftables_ruleset: string;
  linux_unshare_args: string[];
  macos_advisory: MacOsAdvisorySpecDto;
  windows_wfp_advisory: string | null;
}

export interface EnclaveIsolationReportDto {
  enclave: string;
  os: string;
  arch: string;
  isolation_level: IsolationLevelDto;
  routing_mode: 'direct' | 'proxy';
  strict_isolation: boolean;
  preflight_passed: boolean;
  capabilities: L3CapabilityProbeDto;
  preflight_items: PreflightCheckItemDto[];
  plan: L3IsolationPlanDto;
}

export type AuditExportFormat = 'jsonl' | 'csv';

export interface AuditExportResponseDto {
  format: AuditExportFormat;
  enclave: string | null;
  entry_count: number;
  chain_valid: boolean;
  genesis_prev_hash: string;
  head_hash: string | null;
  first_timestamp: string | null;
  last_timestamp: string | null;
  failures: Array<{
    index: number;
    sequence: number;
    kind: string;
    detail: string;
  }>;
  content: string;
  exported_at: string;
}

export type ApiHttpMethodDto = 'GET' | 'POST' | 'PUT' | 'PATCH' | 'DELETE' | 'HEAD';

export interface ApiHandInvokeRequestDto {
  enclave: string;
  hand_id?: string;
  method: ApiHttpMethodDto;
  url: string;
  headers?: Record<string, string>;
  body?: unknown;
  graphql_query?: string | null;
  graphql_variables?: unknown;
  timeout_ms?: number;
  max_response_bytes?: number;
}

export interface ApiResponseResultDto {
  hand_id: string;
  enclave: string;
  method: ApiHttpMethodDto;
  url: string;
  status_code: number;
  headers: Record<string, string>;
  body_text: string;
  body_json: unknown | null;
  truncated: boolean;
  latency_ms: number;
}

export interface McpToolInvokeRequestDto {
  enclave: string;
  hand_id?: string;
  server_command: string;
  server_args?: string[];
  tool_name: string;
  arguments?: Record<string, unknown>;
  allowed_tools?: string[];
  mock?: boolean;
  request_timeout_ms?: number;
}

export interface McpToolCallResultDto {
  hand_id: string;
  enclave: string;
  tool_name: string;
  is_error: boolean;
  content: unknown;
  latency_ms: number;
  simulated?: boolean;
}

export interface DesktopRectDto {
  x: number;
  y: number;
  width: number;
  height: number;
}

export interface DesktopWindowInfoDto {
  window_id: string;
  app_name: string;
  title: string;
  bounds: DesktopRectDto;
  focused: boolean;
}

export type DesktopActionSpecDto =
  | { kind: 'list_windows' }
  | { kind: 'focus_window'; app_name: string }
  | { kind: 'click'; x: number; y: number; button: string }
  | { kind: 'type_text'; text: string }
  | { kind: 'press_key'; key: string; modifiers?: string[] }
  | { kind: 'read_accessibility_tree'; app_name: string; max_depth: number };

export interface DesktopActionInvokeRequestDto {
  enclave: string;
  hand_id?: string;
  action: DesktopActionSpecDto;
  approved?: boolean;
  use_mock?: boolean;
}

export interface DesktopActionResultDto {
  hand_id: string;
  action_kind: string;
  ok: boolean;
  summary: string;
  windows: DesktopWindowInfoDto[];
  data: unknown;
  latency_ms: number;
}

export interface LicenseVerifyResponseDto {
  valid: boolean;
  activated: boolean;
  edition: Edition;
  license_id: string | null;
  holder: string | null;
  seats: number;
  issued_at: string | null;
  expires_at: string | null;
  major_version_cap: number | null;
  enabled_features: string[];
  license_path: string | null;
  message: string;
  offline_verified: boolean;
}

export type RbacRoleDto = 'viewer' | 'operator' | 'admin' | 'owner';

export interface RbacTokenSummaryDto {
  token_id: string;
  principal: string;
  role: RbacRoleDto;
  allowed_enclaves: string[];
  created_at: string;
  expires_at: string | null;
  revoked: boolean;
}

export interface RbacStatusDto {
  enabled: boolean;
  mode?: 'local_uid' | 'bearer_rbac';
  edition: Edition;
  fallback_local_community: boolean;
  active_principal: string;
  active_role: RbacRoleDto;
  token_count: number;
  active_token_count: number;
  roles: RbacRoleDto[];
  permissions: string[];
  tokens: RbacTokenSummaryDto[];
}

export type CloudNodeHealthDto = 'healthy' | 'degraded' | 'draining' | 'offline';

export type OverflowModeDto = 'local_only' | 'cloud_on_pressure' | 'cloud_only';

export interface CloudNodeSpecDto {
  node_id: string;
  region: string;
  endpoint_url: string;
  total_ram_mb: number;
  used_ram_mb: number;
  active_hands: number;
  max_hands: number;
  supported_engines: BrowserEngineId[];
  health: CloudNodeHealthDto;
  labels: Record<string, string>;
  last_heartbeat_at: string;
}

export interface RegisterFleetNodeRequestDto {
  node_id: string;
  region: string;
  endpoint_url: string;
  total_ram_mb: number;
  used_ram_mb?: number;
  active_hands?: number;
  max_hands: number;
  supported_engines?: BrowserEngineId[];
  health?: CloudNodeHealthDto;
  labels?: Record<string, string>;
}

export interface FleetSnapshotDto {
  overflow_mode: OverflowModeDto;
  total_nodes: number;
  healthy_nodes: number;
  total_ram_mb: number;
  used_ram_mb: number;
  total_active_hands: number;
  nodes: CloudNodeSpecDto[];
}

// ---------------------------------------------------------------------------
// Wave E Scheduled Watch-and-Order & Turbo Protocol DTOs (`/v1/schedules*`)
// ---------------------------------------------------------------------------

export type ScheduleExecutionProfile =
  | 'standard_browser'
  | 'turbo_browser'
  | 'hybrid_protocol'
  | 'script_pipeline';

export type ScheduleTaskState =
  | 'scheduled'
  | 'prewarming'
  | 'watching'
  | 'executing'
  | 'waiting_human_verification'
  | 'waiting_human_payment'
  | 'completed'
  | 'cancelled'
  | 'failed';

export type ScheduleHandoffMode = 'wait_for_human_payment' | 'wait_for_human_review';

export type ScheduleWatchCondition =
  | { kind: 'always' }
  | { kind: 'text_contains'; needle: string; case_sensitive?: boolean }
  | { kind: 'text_absent'; needle: string; case_sensitive?: boolean }
  | { kind: 'element_present'; name_contains: string; role?: string | null };

export type ScheduleTrigger =
  | {
      kind: 'at';
      run_at: string;
      prewarm_secs?: number;
    }
  | {
      kind: 'poll';
      interval_ms: number;
      max_attempts?: number | null;
      watch_mode?: 'eco' | 'full';
      condition: ScheduleWatchCondition;
    };

export interface ScheduleProtocolProbe {
  url: string;
  method?: string;
  headers?: Record<string, string>;
  body?: string | null;
  match_json_path?: string | null;
  match_contains?: string | null;
  respect_etag?: boolean;
}

export interface ScheduleProtocolAction {
  url: string;
  method?: string;
  headers?: Record<string, string>;
  body?: string | null;
  extract_checkout_url_json_path?: string | null;
  extract_order_id_json_path?: string | null;
}

export type SchedulePrePaymentAction =
  | { kind: 'navigate'; url: string }
  | { kind: 'click_text'; name_contains: string; role?: string | null }
  | { kind: 'type_into'; name_contains: string; text: string; submit?: boolean }
  | { kind: 'press_key'; key: string }
  | { kind: 'wait_ms'; ms: number };

export interface CreateScheduleRequestDto {
  name: string;
  enclave?: string;
  url: string;
  execution_profile?: ScheduleExecutionProfile;
  calibrate_server_clock?: boolean;
  trigger: ScheduleTrigger;
  protocol_probe?: ScheduleProtocolProbe | null;
  protocol_action?: ScheduleProtocolAction | null;
  pre_payment_actions?: SchedulePrePaymentAction[];
  handoff_mode?: ScheduleHandoffMode;
  notify_desktop?: boolean;
  script_name?: string | null;
  script_pipeline?: Record<string, unknown> | null;
  script_vars?: Record<string, string>;
}

export interface ScheduleTaskSummaryDto {
  id: string;
  name: string;
  enclave: string;
  url: string;
  state: ScheduleTaskState;
  execution_profile: ScheduleExecutionProfile;
  hand_id: string | null;
  takeover_token: string | null;
  attempts: number;
  last_condition_matched: boolean;
  last_note: string | null;
  last_error: string | null;
  clock_offset_ms: number | null;
  probe_rtt_ms: number | null;
  trigger_dispatch_latency_ms: number | null;
  trigger_dispatch_latency_us?: number | null;
  checkout_url: string | null;
  order_id: string | null;
  persisted: boolean;
  created_at: string;
  updated_at: string;
  triggered_at: string | null;
  handoff_at: string | null;
  completed_at: string | null;
  trigger?: ScheduleTrigger;
  handoff_mode?: ScheduleHandoffMode;
  notify_desktop?: boolean;
  script_name?: string | null;
}

export interface CompleteScheduleRequestDto {
  note?: string;
  resume_after_verification?: boolean;
}

export interface CancelScheduleResponseDto {
  id: string;
  state: ScheduleTaskState;
  cancelled: boolean;
}

// ---------------------------------------------------------------------------
// Wave E Zero-Disruption OTA & Config Hot-Reload DTOs (`/v1/system/*`)
// ---------------------------------------------------------------------------

export type OtaChannel = 'stable' | 'beta' | 'nightly';

export type OtaUpdateState =
  | 'idle'
  | 'checking'
  | 'up_to_date'
  | 'available'
  | 'staging'
  | 'staged'
  | 'deferred_busy'
  | 'applying'
  | 'applied'
  | 'rolled_back'
  | 'failed';

export interface OtaRecoverySummaryDto {
  recovered: boolean;
  from_version: string;
  to_version: string;
  hands_restored: number;
  hands_failed: number;
  schedules_restored: number;
  recovered_at: string | null;
}

export interface OtaAutoPolicyDto {
  enabled: boolean;
  check_interval_secs: number;
  auto_stage: boolean;
  auto_apply_when_idle: boolean;
  channel: OtaChannel;
  manifest_url: string | null;
  require_ed25519_signature: boolean;
}

export interface OtaStatusResponseDto {
  current_version: string;
  channel: OtaChannel;
  state: OtaUpdateState;
  available_version: string | null;
  staged_version: string | null;
  staged_path: string | null;
  staged_sha256: string | null;
  signature_verified: boolean;
  busy_sessions: number;
  busy_reason: string | null;
  deferred_apply: boolean;
  rollback_available: boolean;
  previous_binary_path: string | null;
  last_checked_at: string | null;
  last_error: string | null;
  hot_reloads_count: number;
  last_recovery?: OtaRecoverySummaryDto | null;
}

export interface OtaCheckRequestDto {
  channel?: OtaChannel;
  manifest_url?: string;
}

export interface OtaCheckResponseDto {
  current_version: string;
  channel: OtaChannel;
  update_available: boolean;
  available_version: string | null;
  artifact_url: string | null;
  sha256: string | null;
  signature_b64: string | null;
  release_notes: string | null;
  checked_at: string;
  status?: OtaStatusResponseDto;
}

export interface OtaStageRequestDto {
  version?: string;
  artifact_url?: string;
  sha256?: string;
  signature_b64?: string;
  manifest_url?: string;
  public_key_b64?: string;
}

export interface OtaStageResponseDto {
  staged: boolean;
  staged_version: string;
  staged_path: string;
  staged_sha256: string;
  signature_verified: boolean;
  bytes_downloaded?: number;
  message: string;
  status?: OtaStatusResponseDto;
}

export interface OtaApplyRequestDto {
  defer_while_busy?: boolean;
  force?: boolean;
  dry_run?: boolean;
}

export interface OtaApplyResponseDto {
  applied: boolean;
  deferred: boolean;
  dry_run: boolean;
  previous_version: string;
  target_version: string | null;
  busy_sessions: number;
  busy_reason: string | null;
  rollback_available: boolean;
  restarting: boolean;
  message: string;
  status?: OtaStatusResponseDto;
}

export interface OtaRollbackResponseDto {
  rolled_back: boolean;
  previous_version: string;
  restored_version: string | null;
  restored_binary_path: string | null;
  restarting: boolean;
  message: string;
  status?: OtaStatusResponseDto;
}

export interface ConfigReloadRequestDto {
  config_path?: string;
  enclaves_dir?: string;
}

export interface ConfigReloadResponseDto {
  reloaded: boolean;
  zero_downtime: boolean;
  hot_reloads_count: number;
  preserved_hands: number;
  enclaves_reloaded: number;
  scripts_loaded?: number;
  changed_keys: string[];
  config_path: string | null;
  reloaded_at: string;
  message: string;
}

// ---------------------------------------------------------------------------
// Wave F Zero-Browser Script Engine & Hot-Reload Pipeline DTOs (`/v1/scripts*`, `/v1/hands/script/run`)
// ---------------------------------------------------------------------------

export type ScriptKind = 'protocol_pipeline' | 'python' | 'bun' | 'node' | 'shell';

export type ScriptSource = 'builtin' | 'user';

export type ScriptHandoffAction = 'done' | 'handoff_payment' | 'halt_verification' | 'retry';

export interface ScriptSummaryDto {
  name: string;
  kind: ScriptKind;
  description: string;
  source: ScriptSource;
  path: string | null;
  hot_reloaded: boolean;
  updated_at: string;
  tags: string[];
}

export interface ScriptRecordDto {
  name: string;
  kind: ScriptKind;
  description: string;
  source: ScriptSource;
  path: string | null;
  content: string | null;
  pipeline: Record<string, unknown> | null;
  tags: string[];
  updated_at: string;
}

export interface SaveScriptRequestDto {
  name: string;
  kind: ScriptKind;
  description?: string;
  content?: string | null;
  pipeline?: Record<string, unknown> | null;
  tags?: string[];
}

export interface DeleteScriptResponseDto {
  name: string;
  deleted: boolean;
}

export interface ScriptRunRequestDto {
  script_name?: string;
  kind?: ScriptKind;
  content?: string;
  pipeline?: Record<string, unknown>;
  enclave?: string;
  source_hand_id?: string;
  vars?: Record<string, string>;
  timeout_ms?: number;
  materialize_browser_on_handoff?: boolean;
  notify_desktop?: boolean;
}

export interface ScriptStepResultDto {
  name: string;
  method: string;
  url: string;
  status_code: number | null;
  latency_ms: number;
  extracted_keys: string[];
  error: string | null;
}

export interface ScriptRunResultDto {
  run_id: string;
  script_name: string | null;
  kind: ScriptKind;
  enclave: string;
  ok: boolean;
  browser_launched: boolean;
  hand_id: string | null;
  takeover_token: string | null;
  handoff_action: ScriptHandoffAction;
  checkout_url: string | null;
  order_id: string | null;
  extracted_vars: Record<string, string>;
  steps: ScriptStepResultDto[];
  stdout: string;
  stderr: string;
  exit_code: number | null;
  total_latency_ms: number;
  error: string | null;
}

// ---------------------------------------------------------------------------
// Wave G Zero-Browser Script Recorder & Pipeline Synthesis DTOs (`/v1/hands/{id}/record/*`)
// ---------------------------------------------------------------------------

export interface StartScriptRecordingRequest {
  include_hosts?: string[];
  ignore_static_assets?: boolean;
  max_entries?: number;
}

export interface CapturedHttpExchangeSummary {
  seq: number;
  method: string;
  url: string;
  status: number | null;
  content_type: string | null;
  resource_type: string | null;
  duration_ms: number | null;
  captured_at: string;
}

export interface ScriptRecordingStatus {
  hand_id: string;
  recording: boolean;
  started_at: string | null;
  captured_count: number;
  ignored_static_count: number;
  include_hosts: string[];
  ignore_static_assets: boolean;
  max_entries: number;
  captured_requests: CapturedHttpExchangeSummary[];
}

export interface StopScriptRecordingRequest {
  script_name?: string;
  description?: string;
  save_script?: boolean;
  save_cookies_to_vault?: boolean;
  vault_session_key?: string;
  min_status?: number;
  max_status?: number;
}

export interface StopScriptRecordingResponse {
  hand_id: string;
  enclave: string;
  captured_count: number;
  synthesized_steps: number;
  extracted_variables: string[];
  cookies_captured: number;
  cookies_saved_to_vault: boolean;
  vault_session_key: string | null;
  saved_script_name: string | null;
  pipeline: Record<string, unknown>;
  pipeline_toml: string;
  warnings: string[];
}

// ---------------------------------------------------------------------------
// Wave M Live DevTools Inspection & Export DTOs (`/v1/hands/{id}/console|network|screenshot|pdf`)
// ---------------------------------------------------------------------------

export interface ConsoleEntry {
  level: string;
  text: string;
  timestamp_ms: number;
  url?: string | null;
  line?: number | null;
}

export interface ConsoleQuery {
  level?: string;
  limit?: number;
  clear?: boolean;
}

export interface ConsoleLogResponse {
  hand_id: string;
  entries: ConsoleEntry[];
  total_captured: number;
}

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

export interface NetworkQuery {
  status_min?: number;
  url_contains?: string;
  failed_only?: boolean;
  limit?: number;
  clear?: boolean;
}

export interface NetworkLogResponse {
  hand_id: string;
  entries: NetworkEntry[];
  total_captured: number;
}

export type ScreenshotImageFormat = 'png' | 'jpeg' | 'webp';

export interface ScreenshotRequest {
  full_page?: boolean;
  format?: ScreenshotImageFormat | (string & {});
  quality?: number;
  selector?: string;
}

export interface ScreenshotResponse {
  hand_id: string;
  format: string;
  mime_type: string;
  width: number;
  height: number;
  byte_len: number;
  data_b64: string;
}

export interface PdfExportRequest {
  landscape?: boolean;
  print_background?: boolean;
  scale?: number;
  page_ranges?: string;
  prefer_css_page_size?: boolean;
}

export interface PdfExportResponse {
  hand_id: string;
  mime_type: string;
  byte_len: number;
  data_b64: string;
}
