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

export interface EnclaveSummary {
  name: string;
  policy: EnclavePolicy;
  description?: string | null;
  active_hands?: number;
  profile_dir?: string | null;
  isolation_level?: string | null;
}

export interface HibernateResult {
  hand_id: string;
  state: HandState;
  checkpoint_saved?: boolean;
  freed_rss_mb?: number;
}

export interface CloseHandResult {
  hand_id: string;
  state: HandState;
  freed_rss_mb?: number;
}
