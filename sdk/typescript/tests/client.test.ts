import './execution.ts';
import { afterAll, beforeAll, beforeEach, describe, expect, test } from 'bun:test';
import { mkdtempSync, rmSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import {
  COMMERCIAL_FEATURES,
  createSahasraClient,
  DAEMON_EVENT_TYPES,
  ERROR_CODES,
  isDaemonEvent,
  isSahasraApiError,
  isScreencastWireFrame,
  parseDaemonEvent,
  parseScreencastWireFrame,
  resolveScreencastUrl,
  SahasraApiError,
  SahasraClient,
  subscribeScreencast,
  type ActKind,
  type ActResponse,
  type ActivateLicenseRequest,
  type ApiEnvelope,
  type ApiResponseResult,
  type ApproveDagNodeRequest,
  type AuditExportFormat,
  type AuditExportResponse,
  type AuditRecord,
  type BroadcastMultiCursorRequest,
  type BroadcastReceipt,
  type CallMcpHandRequest,
  type CapturedHttpExchangeSummary,
  type CloudNodeSpec,
  type ConfigReloadRequest,
  type ConfigReloadResponse,
  type ConsoleEntry,
  type ConsoleLogResponse,
  type ConsoleQuery,
  type CreateHandRequest,
  type CreateMultiCursorGroupRequest,
  type CreateScheduleRequest,
  type DaemonEvent,
  type DagCheckpoint,
  type DagRunSummary,
  type DeleteHandResponse,
  type DeleteScriptResponse,
  type DesktopAction,
  type DesktopActionResult,
  type EnclaveIsolationReport,
  type EnclaveProxyStatus,
  type EngineMatrixReport,
  type EventSubscribeFrame,
  type ExecutionProfile,
  type FleetPlacementDecision,
  type FleetSnapshot,
  type HandCheckpoint,
  type HandSummary,
  type HealthResponse,
  type HibernateHandRequest,
  type HibernateHandResponse,
  type HotUpgradeRecoveryReport,
  type HumanInputRequest,
  type HumanInputResponse,
  type HumanKeyInputRequest,
  type HumanPointerInputRequest,
  type InvokeApiHandRequest,
  type LicenseStatusResponse,
  type LicenseVerifyResponse,
  type McpToolCallResult,
  type MigrateHandRequest,
  type MigrateHandResponse,
  type OtaApplyRequest,
  type OtaApplyResponse,
  type OtaAutoPolicy,
  type OtaCheckRequest,
  type OtaCheckResponse,
  type OtaRollbackResponse,
  type OtaStageRequest,
  type OtaStageResponse,
  type OtaStatusResponse,
  type PdfExportRequest,
  type PdfExportResponse,
  type PipelineStepTelemetry,
  type ProtocolActionSpec,
  type ProtocolPipelineSpec,
  type ProtocolPipelineStep,
  type ProtocolProbeSpec,
  type ScheduleExecutionProfile,
  type ScheduleTaskSummary,
  type MigrationReport,
  type MintRbacTokenRequest,
  type MintTokenResponse,
  type MultiCursorGroupSummary,
  type NavigateResponse,
  type NetworkEntry,
  type NetworkLogResponse,
  type NetworkQuery,
  type PlanFleetPlacementRequest,
  type RamGovernorEnforceRequest,
  type RamGovernorEnforceResponse,
  type RamGovernorStatus,
  type RbacStatusResponse,
  type RegisterFleetNodeRequest,
  type RemoveFleetNodeResponse,
  type ResumeDagRunRequest,
  type ResumeHandResponse,
  type RunDesktopActionRequest,
  type ScreencastWireFrame,
  type ScreenshotRequest,
  type ScreenshotResponse,
  type ScriptHandoffAction,
  type ScriptKind,
  type ScriptRecord,
  type ScriptRecordingStatus,
  type ScriptRunRequest,
  type ScriptRunResult,
  type ScriptSource,
  type ScriptSummary,
  type SemanticAction,
  type ShutdownDaemonRequest,
  type ShutdownDaemonResponse,
  type SnapshotResponse,
  type StartDagRunRequest,
  type StartEnclaveProxyRequest,
  type StartScriptRecordingRequest,
  type StopScriptRecordingRequest,
  type StopScriptRecordingResponse,
  type SwarmRunStatus,
  type TakeoverResponse,
  type UpsertScriptRequest,
  type VerifyLicenseRequest,
  type WebSocketFactoryOptions,
} from '../src/index.ts';

interface RecordedRequest {
  method: string;
  pathname: string;
  rawPath: string;
  searchParams: Record<string, string>;
  headers: Record<string, string>;
  body: unknown;
}

interface WsClientState {
  channel: 'events' | 'screencast';
  mode: string;
  handId?: string;
  fpsTarget?: number;
  authHeader: string | null;
  tokenQuery: string | null;
  receivedFrames: string[];
}

interface ObservedStreamRequest {
  pathname: string;
  handId: string;
  searchParams: Record<string, string>;
  authHeader: string | null;
  tokenQuery: string | null;
  customHeader: string | null;
}

const TEST_TOKEN = 'sahasra-test-bearer-token-256bit';
const ISO_NOW = '2026-12-01T14:40:00.000Z';

function makeHandSummary(overrides: Partial<HandSummary> = {}): HandSummary {
  return {
    hand_id: 'h1',
    name: 'research',
    enclave: 'default',
    kind: 'browser',
    engine_mode: 'full',
    engine: 'chromium',
    interaction_mode: 'headless',
    state: 'running',
    url: 'https://example.com',
    title: 'Example Domain',
    rss_mb: 148,
    pid: 42100,
    snapshot_rev: 3,
    created_at: ISO_NOW,
    updated_at: ISO_NOW,
    ...overrides,
  };
}

function makeHealthResponse(
  socketPath = '/tmp/sahasrad.sock',
  overrides: Partial<HealthResponse> = {},
): HealthResponse {
  return {
    status: 'ok',
    version: '0.1.0',
    pid: 48210,
    uptime_secs: 120,
    edition: 'community',
    active_hands: 2,
    total_rss_mb: 312,
    max_ram_mb: 2048,
    socket_path: socketPath,
    driver: 'chromium',
    ...overrides,
  };
}

function makeLicenseResponse(): LicenseStatusResponse {
  return {
    edition: 'pro',
    valid: true,
    license_id: 'lic_01JEV8TEST',
    holder: 'dev@example.com',
    seats: 2,
    issued_at: ISO_NOW,
    expires_at: '2027-12-01T14:40:00.000Z',
    major_version_cap: 1,
    enabled_features: [
      'core_runtime',
      'cli_and_tui',
      'local_enclave_and_swarm',
      'standard_mcp',
      'open_source_drivers',
      'desk_advanced_swarm_grid',
      'semantic_multi_window_sync_pro',
      'network_audit_replay',
      'vault_encrypted_backup_and_templates',
    ],
    license_path: '/Users/dev/.sahasra/license.key',
  };
}

function makeSnapshotResponse(overrides: Partial<SnapshotResponse> = {}): SnapshotResponse {
  return {
    hand_id: 'h1',
    rev: 4,
    url: 'https://example.com/checkout',
    title: 'Checkout',
    changed: true,
    mode: 'full',
    nodes: [
      {
        handle: '@h1:e1',
        role: 'textbox',
        name: 'Promo code',
        value: '',
        focusable: true,
      },
      {
        handle: '@h1:e2',
        role: 'button',
        name: 'Apply',
        value: null,
        focusable: true,
      },
    ],
    removed_handles: [],
    text: '@h1:e1 textbox "Promo code" value=""\n@h1:e2 button "Apply"',
    ...overrides,
  };
}

function makeSwarmStatus(swarmId = 'sw_01'): SwarmRunStatus {
  return {
    swarm_id: swarmId,
    total: 2,
    completed: 1,
    failed: 0,
    running: 1,
    results: [
      {
        task_id: 't1',
        hand_id: 'h1',
        state: 'succeeded',
        url: 'https://example.com/docs',
        elapsed_ms: 420,
        snapshot_rev: 2,
        output: 'ok',
        error: null,
      },
      {
        task_id: 't2',
        hand_id: 'h2',
        state: 'running',
        url: 'https://example.com/spa',
        elapsed_ms: 110,
        snapshot_rev: null,
        output: null,
        error: null,
      },
    ],
  };
}

function makeAuditRecord(overrides: Partial<AuditRecord> = {}): AuditRecord {
  return {
    id: '019381a4-7b2c-7e11-9a10-4f88c2100a01',
    timestamp: ISO_NOW,
    enclave: 'default',
    hand_id: 'h1',
    actor: 'claude-code',
    action: 'hand.create',
    outcome: 'ok',
    metadata: { url: 'https://example.com' },
    ...overrides,
  };
}

function makeHandCheckpoint(
  handId = 'h1',
  overrides: Partial<HandCheckpoint> = {},
): HandCheckpoint {
  return {
    schema_version: 1,
    hand_id: handId,
    name: 'research',
    enclave: 'default',
    engine_mode: 'full',
    engine: 'chromium',
    url: 'https://example.com/session',
    title: 'Session Dashboard',
    snapshot_rev: 9,
    cookies_manifest: [
      {
        domain: 'example.com',
        name: 'sid',
        path: '/',
        secure: true,
        http_only: true,
        expires_at: '2027-01-01T00:00:00.000Z',
      },
    ],
    storage_manifest: [
      {
        origin: 'https://example.com',
        local_storage_keys: ['theme', 'auth_token'],
        session_storage_keys: ['draft_id'],
      },
    ],
    metadata: { trigger: 'idle_policy' },
    hibernated_at: ISO_NOW,
    ...overrides,
  };
}

function makeHibernateHandResponse(
  handId = 'h1',
  overrides: Partial<HibernateHandResponse> = {},
): HibernateHandResponse {
  return {
    hand_id: handId,
    state: 'hibernated',
    previous_state: 'running',
    rss_mb: 0,
    child_processes: 0,
    freed_rss_mb: 148,
    checkpoint_saved: true,
    cookies_saved: 3,
    local_storage_keys: 5,
    checkpoint_path: `/tmp/sahasra/checkpoints/${handId}.json`,
    checkpoint: makeHandCheckpoint(handId),
    url: 'https://example.com/session',
    title: 'Session Dashboard',
    engine_mode: 'full',
    engine: 'chromium',
    hibernated_at: ISO_NOW,
    ...overrides,
  };
}

function makeMigrationReport(
  handId = 'h1',
  overrides: Partial<MigrationReport> = {},
): MigrationReport {
  return {
    hand_id: handId,
    source_mode: 'eco',
    target_mode: 'full',
    source_engine: 'lightpanda',
    target_engine: 'chromium',
    migrated: true,
    url: 'https://example.com/spa/dashboard',
    url_preserved: true,
    cookies_migrated: 4,
    cookies_total: 4,
    local_storage_keys_migrated: 6,
    local_storage_keys_total: 6,
    runtime_rehydrated: true,
    warnings: ['indexeddb_not_migrated', 'service_worker_not_migrated'],
    non_migratable_items: ['indexeddb:app_cache', 'service_worker:sw.js'],
    elapsed_ms: 82,
    hand: makeHandSummary({
      hand_id: handId,
      engine_mode: 'full',
      engine: 'chromium',
      url: 'https://example.com/spa/dashboard',
    }),
    migrated_at: ISO_NOW,
    ...overrides,
  };
}

function makeDagCheckpoint(
  runId = 'dag_01',
  workflowName = 'release-pipeline',
  overrides: Partial<DagCheckpoint> = {},
): DagCheckpoint {
  return {
    schema_version: 1,
    run_id: runId,
    workflow_name: workflowName,
    created_at: ISO_NOW,
    updated_at: ISO_NOW,
    nodes: {
      fetch_docs: {
        node_id: 'fetch_docs',
        status: 'succeeded',
        hand_id: 'h1',
        output: 'fetched 12 pages',
        artifacts: { count: 12 },
        error: null,
        attempts: 1,
        started_at: ISO_NOW,
        finished_at: ISO_NOW,
      },
      gate_deploy: {
        node_id: 'gate_deploy',
        status: 'waiting_approval',
        hand_id: null,
        output: null,
        artifacts: {},
        error: null,
        attempts: 1,
        started_at: ISO_NOW,
        finished_at: null,
      },
      deploy_cli: {
        node_id: 'deploy_cli',
        status: 'pending',
        hand_id: null,
        output: null,
        artifacts: {},
        error: null,
        attempts: 0,
        started_at: null,
        finished_at: null,
      },
    },
    approvals: {},
    ...overrides,
  };
}

function makeMultiCursorGroupSummary(
  groupId = 'mc_01',
  overrides: Partial<MultiCursorGroupSummary> = {},
): MultiCursorGroupSummary {
  return {
    group_id: groupId,
    leader: 'h1',
    followers: ['h2', 'h3', 'h4', 'h5'],
    follower_states: {
      h2: 'active',
      h3: 'paused',
      h4: 'takeover',
      h5: 'active',
    },
    jitter_min_ms: 15,
    jitter_max_ms: 45,
    channel_capacity: 64,
    seq: 0,
    created_at: ISO_NOW,
    ...overrides,
  };
}

function makeBroadcastReceipt(
  groupId = 'mc_01',
  overrides: Partial<BroadcastReceipt> = {},
): BroadcastReceipt {
  return {
    seq: 1,
    group_id: groupId,
    leader: 'h1',
    total_followers: 4,
    delivered: 1,
    skipped: 2,
    failed: 1,
    deliveries: [
      {
        hand_id: 'h2',
        status: 'delivered',
        redacted_summary: 'type "••••••••" into @h2:e1',
        error: null,
        jitter_ms: 12,
      },
      {
        hand_id: 'h3',
        status: 'skipped_paused',
        redacted_summary: null,
        error: null,
        jitter_ms: 0,
      },
      {
        hand_id: 'h4',
        status: 'skipped_takeover',
        redacted_summary: null,
        error: null,
        jitter_ms: 0,
      },
      {
        hand_id: 'h5',
        status: 'template_error',
        redacted_summary: null,
        error: 'missing template variable `account_code` for follower h5',
        jitter_ms: 0,
      },
    ],
    timestamp: ISO_NOW,
    ...overrides,
  };
}

function makeEnclaveProxyStatus(
  enclave = 'research',
  overrides: Partial<EnclaveProxyStatus> = {},
): EnclaveProxyStatus {
  return {
    enclave,
    running: true,
    listen_addr: '127.0.0.1:18443',
    routing_mode: 'proxy',
    fail_closed: true,
    upstream_configured: true,
    upstream_healthy: true,
    requests_allowed: 14,
    requests_blocked: 2,
    fail_closed_blocks: 1,
    active_tunnels: 3,
    ...overrides,
  };
}

function makeShutdownDaemonResponse(
  overrides: Partial<ShutdownDaemonResponse> = {},
): ShutdownDaemonResponse {
  return {
    shutting_down: true,
    closed_hands: 2,
    status: 'shutting_down',
    force: false,
    active_hands_closed: 2,
    message: 'graceful shutdown initiated',
    ...overrides,
  };
}

function makeScreencastFrame(
  handId = 'h1',
  seq = 1,
  overrides: Partial<ScreencastWireFrame> = {},
): ScreencastWireFrame {
  return {
    hand_id: handId,
    seq,
    format: 'jpeg',
    data_base64: btoa(`frame-${handId}-${seq}`),
    width: 1280,
    height: 720,
    timestamp_ms: 1_764_600_000_000 + seq * 42,
    fps_target: 24,
    ...overrides,
  };
}

function makeHumanInputResponse(
  handId = 'h1',
  kind: 'pointer' | 'key' = 'pointer',
  overrides: Partial<HumanInputResponse> = {},
): HumanInputResponse {
  return {
    hand_id: handId,
    accepted: true,
    kind,
    rtt_ms: kind === 'pointer' ? 3.2 : 2.1,
    ...overrides,
  };
}

function makeGovernorStatus(
  overrides: Partial<RamGovernorStatus> = {},
): RamGovernorStatus {
  return {
    watermark: 'warn',
    used_mb: 1720,
    limit_mb: 2048,
    utilization_pct: 83.98,
    overshoot_pct: 0,
    active_hands: 4,
    hibernated_hands: 1,
    recommended_evictions: ['h1', 'h2'],
    ...overrides,
  };
}

function makeGovernorEnforceResponse(
  overrides: Partial<RamGovernorEnforceResponse> = {},
): RamGovernorEnforceResponse {
  return {
    watermark_before: 'critical',
    watermark_after: 'normal',
    used_mb_before: 2150,
    used_mb_after: 980,
    limit_mb: 2048,
    overshoot_pct: 4.98,
    evicted_hands: ['h1', 'h2'],
    enforcement_ms: 18.4,
    dry_run: false,
    ...overrides,
  };
}

function makeDagRunSummary(
  runId = 'dag_01',
  overrides: Partial<DagRunSummary> = {},
): DagRunSummary {
  const workflowName = overrides.workflow_name ?? 'release-audit';
  return {
    run_id: runId,
    workflow_name: workflowName,
    state: 'completed',
    pending_gates: [],
    failed_nodes: [],
    rejected_gate: null,
    rejection_reason: null,
    total_nodes: 3,
    completed_nodes: 3,
    executed_waves: [['fetch_docs'], ['gate_deploy'], ['deploy_cli']],
    nodes: [
      {
        node_id: 'fetch_docs',
        kind: 'browser',
        status: 'succeeded',
        depends_on: [],
        hand_id: 'dag-h1',
        output: 'ok: https://example.com/release',
        error: null,
        attempts: 1,
        started_at: ISO_NOW,
        finished_at: ISO_NOW,
      },
      {
        node_id: 'gate_deploy',
        kind: 'approval_gate',
        status: 'approved',
        depends_on: ['fetch_docs'],
        hand_id: null,
        output: 'approved',
        error: null,
        attempts: 1,
        started_at: ISO_NOW,
        finished_at: ISO_NOW,
      },
      {
        node_id: 'deploy_cli',
        kind: 'cli',
        status: 'succeeded',
        depends_on: ['gate_deploy'],
        hand_id: 'dag-h2',
        output: 'published v1.0.0',
        error: null,
        attempts: 1,
        started_at: ISO_NOW,
        finished_at: ISO_NOW,
      },
    ],
    checkpoint: makeDagCheckpoint(runId, workflowName),
    created_at: ISO_NOW,
    updated_at: ISO_NOW,
    ...overrides,
  };
}

function makeEngineMatrixReport(
  overrides: Partial<EngineMatrixReport> = {},
): EngineMatrixReport {
  return {
    host_os: 'macos',
    host_arch: 'aarch64',
    default_full_engine: 'chromium',
    default_eco_engine: 'native_http_eco',
    entries: [
      {
        engine_id: 'native_http_eco',
        engine: null,
        engine_mode: 'eco',
        available: true,
        built_in: true,
        byob_agpl_external: false,
        binary_path: null,
        discovery_source: 'built_in',
        license: 'Apache-2.0',
        supports_zero_restart_takeover: false,
        cold_start_class: 'sub_50ms',
        notes: 'Built-in zero-browser HTTP/HTML eco engine.',
      },
      {
        engine_id: 'chromium',
        engine: 'chromium',
        engine_mode: 'full',
        available: true,
        built_in: false,
        byob_agpl_external: false,
        binary_path: '/Applications/Google Chrome.app/Contents/MacOS/Google Chrome',
        discovery_source: 'system_app_bundle',
        license: 'BSD-3-Clause',
        supports_zero_restart_takeover: true,
        cold_start_class: 'standard_cdp',
        notes: 'Full CDP browser with Zero-restart Takeover.',
      },
      {
        engine_id: 'lightpanda',
        engine: 'lightpanda',
        engine_mode: 'eco',
        available: false,
        built_in: false,
        byob_agpl_external: true,
        binary_path: null,
        discovery_source: null,
        license: 'AGPL-3.0-only (external BYOB)',
        supports_zero_restart_takeover: false,
        cold_start_class: 'fast_external_cdp',
        notes: 'Optional user-installed BYOB AGPL external binary.',
      },
    ],
    ...overrides,
  };
}

function makeEnclaveIsolationReport(
  enclave = 'research',
  overrides: Partial<EnclaveIsolationReport> = {},
): EnclaveIsolationReport {
  return {
    enclave,
    isolation_level: 'l2',
    host_capabilities: {
      os: 'macos',
      arch: 'aarch64',
      backend: 'mac_os_network_extension',
      kernel_enforcement_ready: false,
      requires_privileged_helper: true,
      unprivileged_userns_available: null,
      nft_binary_available: false,
      unshare_binary_available: false,
      container_runtime_available: 'orb',
      advisory_notes: [
        'Stock macOS does not enforce kernel L3 egress blocking without a notarized NEFilterDataProvider.',
      ],
    },
    preflight: {
      os: 'macos',
      arch: 'aarch64',
      isolation_level: 'l2',
      routing_mode: 'proxy',
      host_isolation: {
        os: 'macos',
        arch: 'aarch64',
        l1: {
          level: 'l1',
          status: 'supported',
          kernel_enforced: false,
          mechanism: 'user-data-dir + process-scoped env',
          guarantees: ['cookie/storage separation'],
          limitations: ['no OS-level packet filtering'],
        },
        l2: {
          level: 'l2',
          status: 'supported',
          kernel_enforced: false,
          mechanism: 'enclave loopback fail-closed proxy + WebRTC disable',
          guarantees: ['fail-closed proxy routing', 'proxy-only DNS flags'],
          limitations: ['cooperative browser enforcement'],
        },
        l3_linux: {
          level: 'l3_linux',
          status: 'unsupported',
          kernel_enforced: true,
          mechanism: 'Linux netns + nftables',
          guarantees: ['kernel egress drop'],
          limitations: ['requires Linux host'],
        },
        l3_container: {
          level: 'l3_container',
          status: 'conditional',
          kernel_enforced: true,
          mechanism: 'container network namespace via orb/docker/podman',
          guarantees: ['container-level egress drop'],
          limitations: ['requires local container runtime'],
        },
      },
      items: [
        {
          id: 'proxy_fail_closed',
          status: 'pass',
          message: 'Fail-closed loopback proxy is configured for enclave.',
          remediation: null,
        },
        {
          id: 'macos_l3_advisory',
          status: 'warn',
          message: 'Native kernel L3 requires an Apple-entitled Network Extension or l3_container.',
          remediation: 'Switch isolation_level to l3_container with OrbStack/Docker for kernel egress drop.',
        },
      ],
    },
    l3_plan: {
      enclave_name: enclave,
      isolation_level: 'l2',
      routing_mode: 'proxy',
      strict_isolation: true,
      backend: 'mac_os_network_extension',
      loopback_proxy_addr: '127.0.0.1:18443',
      linux_nftables_table: `sahasra_${enclave.replace(/[^a-zA-Z0-9_]/g, '_')}`,
      linux_nftables_ruleset: 'table inet sahasra { chain output { policy drop; } }',
      linux_unshare_args: ['--net', '--map-root-user'],
      macos_advisory: {
        network_extension_class: 'NEFilterDataProvider',
        requires_apple_entitlement: true,
        pf_anchor_name: 'com.sahasra.enclave',
        pf_anchor_rules: 'block drop out proto { tcp udp } all\npass out quick on lo0 to 127.0.0.1 port 18443',
        leak_check_assertions: [
          {
            id: 'dns_bypass_blocked',
            description: 'Direct UDP/53 queries outside loopback proxy must fail.',
            expected_outcome: 'timeout or EPERM',
            verification_command: 'dig @1.1.1.1 example.com +tries=1 +time=2',
            requires_kernel_boundary: true,
          },
        ],
      },
      windows_wfp_advisory: null,
    },
    ...overrides,
  };
}

function makeAuditExportResponse(
  format: AuditExportFormat = 'jsonl',
  overrides: Partial<AuditExportResponse> = {},
): AuditExportResponse {
  const headHash = 'a3f1c9b2e8d0475162f8c3a9d4e5b6c7d8e9f0a1b2c3d4e5f6a7b8c9d0e1f2a3';
  return {
    format,
    count: 2,
    chain_valid: true,
    head_hash: headHash,
    content:
      format === 'csv'
        ? `seq,timestamp,enclave,action,outcome,hash\n1,${ISO_NOW},default,hand.create,ok,${headHash}\n`
        : `{"seq":1,"enclave":"default","action":"hand.create","outcome":"ok","hash":"${headHash}"}\n`,
    ...overrides,
  };
}

function makeApiResponseResult(
  overrides: Partial<ApiResponseResult> = {},
): ApiResponseResult {
  return {
    hand_id: 'api-h1',
    enclave: 'default',
    method: 'POST',
    url: 'http://127.0.0.1:9000/v1/items',
    status_code: 200,
    headers: { 'content-type': 'application/json', 'x-trace': 'trace-1' },
    body_text: '{"ok":true,"items":[1,2,3]}',
    body_json: { ok: true, items: [1, 2, 3] },
    truncated: false,
    latency_ms: 14,
    ...overrides,
  };
}

function makeMcpToolCallResult(
  overrides: Partial<McpToolCallResult> = {},
): McpToolCallResult {
  return {
    hand_id: 'mcp-h1',
    tool_name: 'search_docs',
    is_error: false,
    content: [{ type: 'text', text: 'Found 3 matching documents.' }],
    latency_ms: 9,
    ...overrides,
  };
}

function makeDesktopActionResult(
  actionKind = 'list_windows',
  overrides: Partial<DesktopActionResult> = {},
): DesktopActionResult {
  return {
    hand_id: 'desk-h1',
    action_kind: actionKind,
    ok: true,
    summary: `Executed ${actionKind} cleanly`,
    windows:
      actionKind === 'list_windows'
        ? [
            {
              window_id: 'win-1',
              app_name: 'Notes',
              title: 'Release Checklist',
              bounds: { x: 100, y: 80, width: 960, height: 640 },
              focused: true,
            },
          ]
        : [],
    data: { action: actionKind, verified: true },
    latency_ms: 6,
    ...overrides,
  };
}

function makeLicenseVerifyResponse(
  overrides: Partial<LicenseVerifyResponse> = {},
): LicenseVerifyResponse {
  return {
    valid: true,
    edition: 'team',
    license_id: 'lic_01TEAMTEST',
    holder: 'ops@example.com',
    seats: 10,
    expires_at: '2028-01-01T00:00:00.000Z',
    enabled_features: [
      'core_runtime',
      'cli_and_tui',
      'local_enclave_and_swarm',
      'standard_mcp',
      'open_source_drivers',
      'rbac_isolation',
      'central_compliance_audit_sink',
      'strict_policy_enforcement',
    ],
    error: null,
    ...overrides,
  };
}

function makeRbacStatusResponse(
  overrides: Partial<RbacStatusResponse> = {},
): RbacStatusResponse {
  return {
    enabled: true,
    mode: 'bearer_rbac',
    token_count: 3,
    current_principal: 'alice@example.com',
    current_roles: ['admin'],
    ...overrides,
  };
}

function makeMintTokenResponse(
  overrides: Partial<MintTokenResponse> = {},
): MintTokenResponse {
  return {
    token_id: 'tok_01JEV9MINT',
    principal: 'ci-runner@example.com',
    role: 'operator',
    token: 'sahasra_tok_v1_redacted_test_secret',
    created_at: ISO_NOW,
    expires_at: '2026-12-09T14:40:00.000Z',
    ...overrides,
  };
}

function makeCloudNodeSpec(
  nodeId = 'node-us-east-1',
  overrides: Partial<CloudNodeSpec> = {},
): CloudNodeSpec {
  return {
    node_id: nodeId,
    region: 'us-east-1',
    endpoint_url: `https://${nodeId}.fleet.sahasra.internal:8443`,
    total_ram_mb: 16384,
    used_ram_mb: 4096,
    active_hands: 6,
    max_hands: 40,
    supported_engines: ['chromium', 'lightpanda'],
    health: 'healthy',
    labels: { tier: 'gpu-free', zone: 'us-east-1a' },
    last_heartbeat_at: ISO_NOW,
    ...overrides,
  };
}

function makeFleetSnapshot(
  overrides: Partial<FleetSnapshot> = {},
): FleetSnapshot {
  const nodes = [
    makeCloudNodeSpec('node-us-east-1'),
    makeCloudNodeSpec('node-eu-west-1', {
      region: 'eu-west-1',
      total_ram_mb: 8192,
      used_ram_mb: 2048,
      active_hands: 2,
      max_hands: 20,
      health: 'degraded',
    }),
  ];
  return {
    overflow_mode: 'cloud_on_pressure',
    total_nodes: nodes.length,
    healthy_nodes: 1,
    total_ram_mb: 24576,
    used_ram_mb: 6144,
    total_active_hands: 8,
    nodes,
    ...overrides,
  };
}

function makeFleetPlacementDecision(
  overrides: Partial<FleetPlacementDecision> = {},
): FleetPlacementDecision {
  return {
    target: 'cloud',
    selected_node_id: 'node-us-east-1',
    selected_endpoint: 'https://node-us-east-1.fleet.sahasra.internal:8443',
    reason: 'local RAM watermark high; routed to lowest-utilization healthy node in us-east-1',
    ...overrides,
  };
}

function makeAllDaemonEvents(): DaemonEvent[] {
  return [
    {
      type: 'hand_state_changed',
      hand_id: 'h1',
      from: 'starting',
      to: 'running',
      interaction_mode: 'headless',
      url: 'https://example.com',
      rss_mb: 140,
      reason: null,
      timestamp: ISO_NOW,
    },
    {
      type: 'cursor_moved',
      hand_id: 'h1',
      actor: 'claude-code',
      color_token: 'cyan-500',
      x: 642.5,
      y: 418.0,
      viewport_width: 1280,
      viewport_height: 800,
      target_handle: '@h1:e2',
      label: 'Apply',
      timestamp: ISO_NOW,
    },
    {
      type: 'screencast_frame',
      hand_id: 'h1',
      frame_id: 7,
      format: 'jpeg',
      width: 640,
      height: 360,
      data_b64: 'AAAA',
      timestamp: ISO_NOW,
    },
    {
      type: 'takeover_requested',
      hand_id: 'h1',
      requested_by: 'claude-code',
      reason: 'MFA challenge',
      url: 'https://app.example.com/2fa',
      timestamp: ISO_NOW,
    },
    {
      type: 'ram_pressure_warning',
      used_mb: 1850,
      limit_mb: 2048,
      active_hands: 6,
      watermark: 'hard',
      affected_hands: ['h4', 'h5'],
      timestamp: ISO_NOW,
    },
    {
      type: 'audit_logged',
      record: makeAuditRecord(),
    },
  ];
}

function jsonEnvelope<T>(
  data: T,
  status = 200,
  extraHeaders?: Record<string, string>,
  requestId = 'req_meta_default',
): Response {
  const envelope: ApiEnvelope<T> = {
    ok: true,
    data,
    error: null,
    meta: {
      request_id: requestId,
      daemon_version: '0.1.0',
      timestamp: ISO_NOW,
    },
  };
  return new Response(JSON.stringify(envelope), {
    status,
    headers: {
      'content-type': 'application/json; charset=utf-8',
      ...extraHeaders,
    },
  });
}

describe('Sahasra TypeScript SDK — HTTP + WebSocket Control Plane', () => {
  let server: Bun.Server<WsClientState>;
  let baseUrl: string;
  let recordedRequests: RecordedRequest[] = [];
  let wsObservedAuthHeaders: Array<string | null> = [];
  let wsObservedTokenQueries: Array<string | null> = [];
  let wsObservedSubscribeFrames: EventSubscribeFrame[] = [];
  let wsObservedStreamRequests: ObservedStreamRequest[] = [];
  let wsClosedCount = 0;
  let activeServerSockets = new Set<Bun.ServerWebSocket<WsClientState>>();

  let listHandsWrapped = false;
  let listSwarmsWrapped = false;
  let listAuditWrapped = false;
  let listDagRunsMode: 'plain' | 'wrapped' | 'malformed' = 'plain';
  let listMultiCursorGroupsMode: 'plain' | 'wrapped' | 'malformed' = 'plain';
  let nextErrorMode:
    | null
    | 'meta_429'
    | 'header_403'
    | 'ok200_envelope_false'
    | 'plain_503'
    | 'invalid_json_200'
    | 'null_data_200'
    | 'slow_response'
    | 'invalid_state_409'
    | 'policy_denied_403'
    | 'network_blocked_403'
    | 'not_found_404'
    | 'license_required_402'
    | 'invalid_license_401'
    | 'stream_404' = null;

  beforeAll(() => {
    server = Bun.serve<WsClientState>({
      hostname: '127.0.0.1',
      port: 0,
      async fetch(req, srv) {
        const url = new URL(req.url);

        if (url.pathname === '/v1/events') {
          const mode = url.searchParams.get('mode') ?? 'all_events';
          const upgraded = srv.upgrade(req, {
            data: {
              channel: 'events',
              mode,
              authHeader: req.headers.get('authorization'),
              tokenQuery: url.searchParams.get('token'),
              receivedFrames: [],
            },
          });
          if (upgraded) {
            return undefined;
          }
          return new Response('WebSocket upgrade failed', { status: 400 });
        }

        if (
          req.method === 'GET' &&
          url.pathname.startsWith('/v1/hands/') &&
          url.pathname.endsWith('/stream')
        ) {
          if (nextErrorMode === 'stream_404') {
            nextErrorMode = null;
            return new Response(
              JSON.stringify({
                ok: false,
                data: null,
                error: {
                  code: 'HAND_NOT_FOUND',
                  message: `Screencast endpoint unavailable for ${url.pathname}`,
                  retryable: false,
                },
                meta: { request_id: 'req_stream_404' },
              }),
              { status: 404, headers: { 'content-type': 'application/json' } },
            );
          }

          const handId = decodeURIComponent(
            url.pathname.slice('/v1/hands/'.length, -'/stream'.length),
          );
          const streamParams: Record<string, string> = {};
          url.searchParams.forEach((value, key) => {
            streamParams[key] = value;
          });
          wsObservedStreamRequests.push({
            pathname: url.pathname,
            handId,
            searchParams: streamParams,
            authHeader: req.headers.get('authorization'),
            tokenQuery: url.searchParams.get('token'),
            customHeader: req.headers.get('x-stream-client'),
          });

          const mode = url.searchParams.get('mode') ?? 'burst_frames';
          const fpsParam = Number(url.searchParams.get('fps') ?? '24');
          const upgraded = srv.upgrade(req, {
            data: {
              channel: 'screencast',
              mode,
              handId,
              fpsTarget: Number.isFinite(fpsParam) ? fpsParam : 24,
              authHeader: req.headers.get('authorization'),
              tokenQuery: url.searchParams.get('token'),
              receivedFrames: [],
            },
          });
          if (upgraded) {
            return undefined;
          }
          return new Response('Screencast WebSocket upgrade failed', { status: 400 });
        }

        const headers: Record<string, string> = {};
        req.headers.forEach((value, key) => {
          headers[key.toLowerCase()] = value;
        });

        let body: unknown = undefined;
        if (req.method !== 'GET' && req.method !== 'HEAD' && req.method !== 'DELETE') {
          const raw = await req.text();
          if (raw.length > 0) {
            body = JSON.parse(raw) as unknown;
          }
        }

        const searchParams: Record<string, string> = {};
        url.searchParams.forEach((value, key) => {
          searchParams[key] = value;
        });

        recordedRequests.push({
          method: req.method,
          pathname: url.pathname,
          rawPath: req.url,
          searchParams,
          headers,
          body,
        });

        if (nextErrorMode !== null) {
          const mode = nextErrorMode;
          nextErrorMode = null;

          if (mode === 'slow_response') {
            await Bun.sleep(250);
            return jsonEnvelope(makeHealthResponse());
          }
          if (mode === 'meta_429') {
            const envelope: ApiEnvelope<null> = {
              ok: false,
              data: null,
              error: {
                code: 'RAM_BUDGET_EXCEEDED',
                message: 'RAM budget exceeded: requested 512 MiB of 2048 MiB',
                hint: 'Hibernate an idle hand or raise max_ram_mb.',
                retryable: true,
                details: { requested_mb: 512, used_mb: 1800, limit_mb: 2048 },
              },
              meta: {
                request_id: 'req_from_meta_429',
                daemon_version: '0.1.0',
                timestamp: ISO_NOW,
              },
            };
            return new Response(JSON.stringify(envelope), {
              status: 429,
              headers: {
                'content-type': 'application/json',
                'x-request-id': 'req_from_header_should_lose',
              },
            });
          }
          if (mode === 'header_403') {
            const envelope: ApiEnvelope<null> = {
              ok: false,
              data: null,
              error: {
                code: 'POLICY_DENIED',
                message: 'enclave `personal-bank` is human_only',
                retryable: false,
                details: { enclave: 'personal-bank' },
              },
            };
            return new Response(JSON.stringify(envelope), {
              status: 403,
              headers: {
                'content-type': 'application/json',
                'x-request-id': 'req_from_header_403',
              },
            });
          }
          if (mode === 'ok200_envelope_false') {
            const envelope: ApiEnvelope<null> = {
              ok: false,
              data: null,
              error: {
                code: 'LICENSE_REQUIRED',
                message: 'feature requires pro edition',
                hint: 'Activate a license key with `sahasra license activate <key>`.',
                retryable: false,
                details: { required_edition: 'pro' },
              },
              meta: { request_id: 'req_envelope_false' },
            };
            return new Response(JSON.stringify(envelope), {
              status: 200,
              headers: { 'content-type': 'application/json' },
            });
          }
          if (mode === 'plain_503') {
            return new Response('Chromium binary not found on host', {
              status: 503,
              headers: {
                'content-type': 'text/plain',
                'x-request-id': 'req_plain_503',
              },
            });
          }
          if (mode === 'invalid_json_200') {
            return new Response('<<<not-json>>>', {
              status: 200,
              headers: {
                'content-type': 'application/json',
                'x-request-id': 'req_bad_json',
              },
            });
          }
          if (mode === 'null_data_200') {
            return new Response(
              JSON.stringify({
                ok: true,
                data: null,
                error: null,
                meta: { request_id: 'req_null_data' },
              }),
              {
                status: 200,
                headers: { 'content-type': 'application/json' },
              },
            );
          }
          if (mode === 'invalid_state_409') {
            const envelope: ApiEnvelope<null> = {
              ok: false,
              data: null,
              error: {
                code: 'INVALID_STATE_TRANSITION',
                message: 'cannot transition hand from hibernated state',
                hint: 'Wake the hand via POST /v1/hands/{id}/resume before migrating or hibernating.',
                retryable: false,
                details: { current_state: 'hibernated' },
              },
              meta: {
                request_id: 'req_state_409',
                daemon_version: '0.1.0',
                timestamp: ISO_NOW,
              },
            };
            return new Response(JSON.stringify(envelope), {
              status: 409,
              headers: { 'content-type': 'application/json' },
            });
          }
          if (mode === 'policy_denied_403') {
            const envelope: ApiEnvelope<null> = {
              ok: false,
              data: null,
              error: {
                code: 'POLICY_DENIED',
                message: 'operation denied by enclave policy or reviewer RBAC',
                hint: 'Use a human_local reviewer or an autonomous enclave.',
                retryable: false,
                details: { policy: 'supervised' },
              },
              meta: {
                request_id: 'req_policy_403',
                daemon_version: '0.1.0',
                timestamp: ISO_NOW,
              },
            };
            return new Response(JSON.stringify(envelope), {
              status: 403,
              headers: { 'content-type': 'application/json' },
            });
          }
          if (mode === 'network_blocked_403') {
            const envelope: ApiEnvelope<null> = {
              ok: false,
              data: null,
              error: {
                code: 'NETWORK_BLOCKED',
                message: 'enclave proxy blocked egress under fail-closed policy',
                hint: 'Verify upstream proxy reachability or enclave allow_domains.',
                retryable: false,
                details: { fail_closed: true, blocked_host: 'denied.example' },
              },
              meta: {
                request_id: 'req_net_blocked_403',
                daemon_version: '0.1.0',
                timestamp: ISO_NOW,
              },
            };
            return new Response(JSON.stringify(envelope), {
              status: 403,
              headers: { 'content-type': 'application/json' },
            });
          }
          if (mode === 'not_found_404') {
            const envelope: ApiEnvelope<null> = {
              ok: false,
              data: null,
              error: {
                code: 'HAND_NOT_FOUND',
                message: `endpoint or resource not found: ${url.pathname}`,
                hint: 'Upgrade sahasrad to v0.2.0-mvp or verify the target hand ID.',
                retryable: false,
              },
              meta: {
                request_id: 'req_v02_404',
                daemon_version: '0.1.0',
                timestamp: ISO_NOW,
              },
            };
            return new Response(JSON.stringify(envelope), {
              status: 404,
              headers: { 'content-type': 'application/json' },
            });
          }
          if (mode === 'license_required_402') {
            const envelope: ApiEnvelope<null> = {
              ok: false,
              data: null,
              error: {
                code: 'LICENSE_REQUIRED',
                message: 'feature requires cloud_hybrid edition',
                hint: 'Activate a Team or Cloud Hybrid license via POST /v1/license/activate.',
                retryable: false,
                details: { required_edition: 'cloud_hybrid' },
              },
              meta: {
                request_id: 'req_p7_402',
                daemon_version: '1.0.0',
                timestamp: ISO_NOW,
              },
            };
            return new Response(JSON.stringify(envelope), {
              status: 402,
              headers: { 'content-type': 'application/json' },
            });
          }
          if (mode === 'invalid_license_401') {
            const envelope: ApiEnvelope<null> = {
              ok: false,
              data: null,
              error: {
                code: 'INVALID_LICENSE',
                message: 'Ed25519 signature verification failed for license key',
                hint: 'Provide a valid SAHASRA-LIC-V1 token.',
                retryable: false,
              },
              meta: {
                request_id: 'req_p7_401',
                daemon_version: '1.0.0',
                timestamp: ISO_NOW,
              },
            };
            return new Response(JSON.stringify(envelope), {
              status: 401,
              headers: { 'content-type': 'application/json' },
            });
          }
        }

        if (req.method === 'GET' && url.pathname === '/v1/health') {
          return jsonEnvelope(makeHealthResponse());
        }
        if (req.method === 'GET' && url.pathname === '/v1/license') {
          return jsonEnvelope(makeLicenseResponse());
        }
        if (req.method === 'GET' && url.pathname === '/v1/hands') {
          const hands = [makeHandSummary({ hand_id: 'h1' }), makeHandSummary({ hand_id: 'h2', name: 'qa' })];
          return jsonEnvelope(listHandsWrapped ? { hands } : hands);
        }
        if (req.method === 'POST' && url.pathname === '/v1/hands') {
          const payload = body as CreateHandRequest;
          return jsonEnvelope(
            makeHandSummary({
              hand_id: 'h3',
              name: payload.name,
              enclave: payload.enclave ?? 'default',
              url: payload.url ?? null,
              engine_mode: payload.engine_mode ?? 'full',
              engine: payload.engine ?? 'chromium',
              interaction_mode: payload.interaction_mode ?? 'headless',
            }),
            201,
          );
        }
        if (req.method === 'GET' && url.pathname.startsWith('/v1/hands/')) {
          const encodedId = url.pathname.slice('/v1/hands/'.length);
          const handId = decodeURIComponent(encodedId);
          return jsonEnvelope(makeHandSummary({ hand_id: handId }));
        }
        if (req.method === 'DELETE' && url.pathname.startsWith('/v1/hands/')) {
          const handId = decodeURIComponent(url.pathname.slice('/v1/hands/'.length));
          const deleted: DeleteHandResponse = {
            hand_id: handId,
            state: 'closed',
            closed: true,
            freed_rss_mb: 148,
            checkpoint_saved: false,
          };
          return jsonEnvelope(deleted);
        }
        if (req.method === 'POST' && url.pathname.endsWith('/navigate')) {
          const handId = decodeURIComponent(
            url.pathname.slice('/v1/hands/'.length, -'/navigate'.length),
          );
          const navBody = body as { url?: string };
          const res: NavigateResponse = {
            hand_id: handId,
            url: navBody.url ?? 'https://example.com',
            title: 'Checkout',
            snapshot_rev: 5,
          };
          return jsonEnvelope(res);
        }
        if (req.method === 'POST' && url.pathname.endsWith('/snapshot')) {
          const handId = decodeURIComponent(
            url.pathname.slice('/v1/hands/'.length, -'/snapshot'.length),
          );
          const snapReq = (body ?? {}) as { mode?: 'full' | 'diff'; since_rev?: number | null };
          const isDiff = snapReq.mode === 'diff';
          return jsonEnvelope(
            makeSnapshotResponse({
              hand_id: handId,
              mode: isDiff ? 'diff' : 'full',
              rev: isDiff ? (snapReq.since_rev ?? 4) + 1 : 4,
              removed_handles: isDiff ? ['@h1:e0'] : [],
              text: isDiff
                ? '~ @h1:e1 textbox "Promo code" value="SAVE10"'
                : '@h1:e1 textbox "Promo code" value=""\n@h1:e2 button "Apply"',
            }),
          );
        }
        if (req.method === 'POST' && url.pathname.endsWith('/act')) {
          const handId = decodeURIComponent(url.pathname.slice('/v1/hands/'.length, -'/act'.length));
          const actBody = body as { actions: ActKind[] };
          const evalResults = actBody.actions
            .filter((step): step is Extract<ActKind, { kind: 'eval' }> => step.kind === 'eval')
            .map((step) => `eval:${step.expression}`);
          const res: ActResponse = {
            hand_id: handId,
            applied: actBody.actions.length,
            url: 'https://example.com/checkout',
            snapshot_rev: 6,
            ...(evalResults.length > 0 ? { eval_results: evalResults } : {}),
          };
          return jsonEnvelope(res);
        }
        if (req.method === 'POST' && url.pathname.endsWith('/batch')) {
          const handId = decodeURIComponent(
            url.pathname.slice('/v1/hands/'.length, -'/batch'.length),
          );
          const batchBody = body as { actions: ActKind[] };
          const res: ActResponse = {
            hand_id: handId,
            applied: batchBody.actions.length,
            url: 'https://example.com/checkout/done',
            snapshot_rev: 7,
          };
          return jsonEnvelope(res);
        }
        if (req.method === 'POST' && url.pathname.endsWith('/takeover')) {
          const handId = decodeURIComponent(
            url.pathname.slice('/v1/hands/'.length, -'/takeover'.length),
          );
          const takeoverBody = (body ?? {}) as { reason?: string | null };
          const res: TakeoverResponse = {
            hand_id: handId,
            state: 'paused',
            interaction_mode: 'takeover',
            takeover_token: 'tok_takeover_01',
            agent_queue_frozen: true,
            zero_restart: true,
            reason: takeoverBody.reason ?? 'human takeover requested',
            url: 'https://example.com/checkout',
          };
          return jsonEnvelope(res);
        }
        if (
          req.method === 'POST' &&
          url.pathname.startsWith('/v1/hands/') &&
          url.pathname.endsWith('/resume')
        ) {
          const handId = decodeURIComponent(
            url.pathname.slice('/v1/hands/'.length, -'/resume'.length),
          );
          const resumeBody = (body ?? {}) as {
            note?: string | null;
            human_note?: string | null;
            from_hibernate?: boolean;
          };
          if (resumeBody.from_hibernate) {
            const woke: ResumeHandResponse = {
              hand_id: handId,
              previous_state: 'hibernated',
              state: 'running',
              interaction_mode: 'headless',
              url: 'https://example.com/session',
              snapshot_rev: 10,
              human_note: resumeBody.human_note ?? resumeBody.note ?? null,
              agent_queue_frozen: false,
              restored_from_checkpoint: true,
              cookies_restored: 1,
              local_storage_restored: 2,
            };
            return jsonEnvelope(woke);
          }
          const resumed: ResumeHandResponse = {
            hand_id: handId,
            previous_state: 'paused',
            state: 'running',
            interaction_mode: 'headless',
            url: 'https://example.com/checkout',
            snapshot_rev: 8,
            human_note: resumeBody.human_note ?? resumeBody.note ?? null,
            agent_queue_frozen: false,
            restored_from_checkpoint: false,
            cookies_restored: 0,
            local_storage_restored: 0,
          };
          return jsonEnvelope(resumed);
        }
        if (
          req.method === 'POST' &&
          url.pathname.startsWith('/v1/hands/') &&
          url.pathname.endsWith('/hibernate')
        ) {
          const handId = decodeURIComponent(
            url.pathname.slice('/v1/hands/'.length, -'/hibernate'.length),
          );
          const hibBody = (body ?? {}) as HibernateHandRequest;
          const saveCheckpoint = hibBody.save_checkpoint ?? true;
          return jsonEnvelope(
            makeHibernateHandResponse(handId, {
              checkpoint_saved: saveCheckpoint,
              checkpoint_path: saveCheckpoint ? `/tmp/sahasra/checkpoints/${handId}.json` : null,
              checkpoint: saveCheckpoint
                ? makeHandCheckpoint(handId, {
                    metadata: hibBody.reason
                      ? { reason: hibBody.reason }
                      : { trigger: 'idle_policy' },
                  })
                : null,
            }),
          );
        }
        if (
          req.method === 'POST' &&
          url.pathname.startsWith('/v1/hands/') &&
          url.pathname.endsWith('/migrate')
        ) {
          const handId = decodeURIComponent(
            url.pathname.slice('/v1/hands/'.length, -'/migrate'.length),
          );
          const migBody = body as MigrateHandRequest;
          const targetMode = migBody.target_mode;
          const sourceMode = targetMode === 'full' ? 'eco' : 'full';
          const sourceEngine = sourceMode === 'eco' ? 'lightpanda' : 'chromium';
          const targetEngine =
            migBody.target_engine ?? (targetMode === 'full' ? 'chromium' : 'lightpanda');
          return jsonEnvelope(
            makeMigrationReport(handId, {
              source_mode: sourceMode,
              target_mode: targetMode,
              source_engine: sourceEngine,
              target_engine: targetEngine,
              cookies_migrated: migBody.preserve_cookies === false ? 0 : 4,
              local_storage_keys_migrated: migBody.preserve_local_storage === false ? 0 : 6,
              hand: makeHandSummary({
                hand_id: handId,
                engine_mode: targetMode,
                engine: targetEngine,
                url: 'https://example.com/spa/dashboard',
              }),
            }),
          );
        }
        if (req.method === 'POST' && url.pathname === '/v1/swarms') {
          return jsonEnvelope(makeSwarmStatus('sw_created_01'), 201);
        }
        if (req.method === 'GET' && url.pathname === '/v1/swarms') {
          const swarms = [makeSwarmStatus('sw_01'), makeSwarmStatus('sw_02')];
          return jsonEnvelope(listSwarmsWrapped ? { swarms } : swarms);
        }
        if (req.method === 'GET' && url.pathname.startsWith('/v1/swarms/')) {
          const swarmId = decodeURIComponent(url.pathname.slice('/v1/swarms/'.length));
          return jsonEnvelope(makeSwarmStatus(swarmId));
        }
        if (req.method === 'GET' && url.pathname === '/v1/audit') {
          const records = [makeAuditRecord(), makeAuditRecord({ action: 'hand.takeover', outcome: 'paused' })];
          return jsonEnvelope(listAuditWrapped ? { records } : records);
        }
        if (req.method === 'POST' && url.pathname === '/v1/dags/runs') {
          const dagReq = body as StartDagRunRequest;
          const runId = dagReq.run_id ?? 'dag_created_01';
          const wfName = dagReq.name ?? dagReq.workflow_name ?? 'release-pipeline';
          return jsonEnvelope(
            makeDagRunSummary(runId, {
              workflow_name: wfName,
              state: 'paused_for_approval',
              pending_gates: ['gate_deploy'],
              total_nodes: 3,
              completed_nodes: 1,
              executed_waves: [['fetch_docs']],
              checkpoint: makeDagCheckpoint(runId, wfName),
            }),
            201,
          );
        }
        if (req.method === 'GET' && url.pathname === '/v1/dags/runs') {
          const runs = [
            makeDagRunSummary('dag_01', {
              workflow_name: 'release-pipeline',
              state: 'paused_for_approval',
              pending_gates: ['gate_deploy'],
              total_nodes: 3,
              completed_nodes: 1,
              executed_waves: [['fetch_docs']],
            }),
            makeDagRunSummary('dag_02', {
              workflow_name: 'nightly-audit',
              state: 'completed',
              pending_gates: [],
              total_nodes: 2,
              completed_nodes: 2,
              executed_waves: [['fetch_docs'], ['deploy_cli']],
            }),
          ];
          if (listDagRunsMode === 'malformed') {
            return jsonEnvelope({ not_runs: runs });
          }
          return jsonEnvelope(listDagRunsMode === 'wrapped' ? { runs } : runs);
        }
        if (
          req.method === 'POST' &&
          url.pathname.startsWith('/v1/dags/runs/') &&
          url.pathname.endsWith('/approve')
        ) {
          const runId = decodeURIComponent(
            url.pathname.slice('/v1/dags/runs/'.length, -'/approve'.length),
          );
          const approveReq = body as ApproveDagNodeRequest;
          const baseCheckpoint = makeDagCheckpoint(runId);
          const decision = {
            node_id: approveReq.node_id,
            approved: approveReq.approved,
            reviewer: approveReq.reviewer ?? 'reviewer@sahasra.dev',
            note: approveReq.note ?? null,
            decided_at: ISO_NOW,
          };
          if (approveReq.approved) {
            return jsonEnvelope(
              makeDagRunSummary(runId, {
                workflow_name: 'release-pipeline',
                state: 'completed',
                pending_gates: [],
                failed_nodes: [],
                rejected_gate: null,
                rejection_reason: null,
                total_nodes: 3,
                completed_nodes: 3,
                executed_waves: [['fetch_docs'], [approveReq.node_id], ['deploy_cli']],
                checkpoint: {
                  ...baseCheckpoint,
                  nodes: {
                    ...baseCheckpoint.nodes,
                    [approveReq.node_id]: {
                      node_id: approveReq.node_id,
                      status: 'approved',
                      hand_id: null,
                      output: 'approved',
                      artifacts: {},
                      error: null,
                      attempts: 1,
                      started_at: ISO_NOW,
                      finished_at: ISO_NOW,
                    },
                    deploy_cli: {
                      node_id: 'deploy_cli',
                      status: 'succeeded',
                      hand_id: null,
                      output: 'deployed v1.2.3',
                      artifacts: { exit_code: 0 },
                      error: null,
                      attempts: 1,
                      started_at: ISO_NOW,
                      finished_at: ISO_NOW,
                    },
                  },
                  approvals: {
                    [approveReq.node_id]: decision,
                  },
                },
              }),
            );
          }
          return jsonEnvelope(
            makeDagRunSummary(runId, {
              workflow_name: 'release-pipeline',
              state: 'rejected',
              pending_gates: [],
              failed_nodes: [],
              rejected_gate: approveReq.node_id,
              rejection_reason: approveReq.note ?? 'rejected by reviewer',
              total_nodes: 3,
              completed_nodes: 1,
              executed_waves: [['fetch_docs']],
              checkpoint: {
                ...baseCheckpoint,
                nodes: {
                  ...baseCheckpoint.nodes,
                  [approveReq.node_id]: {
                    node_id: approveReq.node_id,
                    status: 'rejected',
                    hand_id: null,
                    output: null,
                    artifacts: {},
                    error: approveReq.note ?? 'rejected by reviewer',
                    attempts: 1,
                    started_at: ISO_NOW,
                    finished_at: ISO_NOW,
                  },
                  deploy_cli: {
                    node_id: 'deploy_cli',
                    status: 'skipped',
                    hand_id: null,
                    output: null,
                    artifacts: {},
                    error: null,
                    attempts: 0,
                    started_at: null,
                    finished_at: null,
                  },
                },
                approvals: {
                  [approveReq.node_id]: decision,
                },
              },
            }),
          );
        }
        if (req.method === 'GET' && url.pathname.startsWith('/v1/dags/runs/')) {
          const runId = decodeURIComponent(url.pathname.slice('/v1/dags/runs/'.length));
          return jsonEnvelope(
            makeDagRunSummary(runId, {
              workflow_name: 'release-pipeline',
              state: 'paused_for_approval',
              pending_gates: ['gate_deploy'],
              total_nodes: 3,
              completed_nodes: 1,
              executed_waves: [['fetch_docs']],
            }),
          );
        }
        if (req.method === 'POST' && url.pathname === '/v1/multicursor/groups') {
          const mcReq = body as CreateMultiCursorGroupRequest;
          const followerIds = (mcReq.followers ?? []).map((entry) =>
            typeof entry === 'string' ? entry : entry.hand_id,
          );
          const followerStates: Record<string, 'active' | 'paused' | 'takeover'> = {};
          for (const entry of mcReq.followers ?? []) {
            if (typeof entry === 'string') {
              followerStates[entry] = 'active';
            } else {
              followerStates[entry.hand_id] = entry.state ?? 'active';
            }
          }
          return jsonEnvelope(
            makeMultiCursorGroupSummary(mcReq.group_id ?? 'mc_auto_01', {
              leader: mcReq.leader,
              followers: followerIds,
              follower_states: followerStates,
              jitter_min_ms: mcReq.jitter_min_ms ?? 10,
              jitter_max_ms: mcReq.jitter_max_ms ?? 30,
              broadcasts_sent: 0,
              channel_capacity: mcReq.channel_capacity ?? 64,
            }),
            201,
          );
        }
        if (req.method === 'GET' && url.pathname === '/v1/multicursor/groups') {
          const groups = [
            makeMultiCursorGroupSummary('mc_01'),
            makeMultiCursorGroupSummary('mc_02', { leader: 'h9', followers: ['h10'] }),
          ];
          if (listMultiCursorGroupsMode === 'malformed') {
            return jsonEnvelope({ not_groups: groups });
          }
          return jsonEnvelope(listMultiCursorGroupsMode === 'wrapped' ? { groups } : groups);
        }
        if (
          req.method === 'POST' &&
          url.pathname.startsWith('/v1/multicursor/groups/') &&
          url.pathname.endsWith('/broadcast')
        ) {
          const groupId = decodeURIComponent(
            url.pathname.slice('/v1/multicursor/groups/'.length, -'/broadcast'.length),
          );
          const broadcastReq = body as BroadcastMultiCursorRequest;
          const summary =
            broadcastReq.action.kind === 'type'
              ? 'type "••••••••" into @h2:e1'
              : `${broadcastReq.action.kind} executed`;
          const receipt = makeBroadcastReceipt(groupId);
          const firstFollower = receipt.deliveries[0];
          if (firstFollower) {
            firstFollower.redacted_summary = summary;
          }
          return jsonEnvelope(receipt);
        }
        if (
          req.method === 'POST' &&
          url.pathname.startsWith('/v1/enclaves/') &&
          url.pathname.endsWith('/proxy/start')
        ) {
          const enclave = decodeURIComponent(
            url.pathname.slice('/v1/enclaves/'.length, -'/proxy/start'.length),
          );
          const proxyReq = (body ?? {}) as StartEnclaveProxyRequest;
          const port = proxyReq.port ?? 18443;
          const routingMode = proxyReq.routing_mode ?? 'proxy';
          return jsonEnvelope(
            makeEnclaveProxyStatus(enclave, {
              running: true,
              listen_addr: `127.0.0.1:${port}`,
              routing_mode: routingMode,
              fail_closed: routingMode === 'proxy',
              upstream_configured: Boolean(proxyReq.upstream_endpoint),
              upstream_healthy: proxyReq.upstream_healthy ?? true,
            }),
          );
        }
        if (
          req.method === 'POST' &&
          url.pathname.startsWith('/v1/enclaves/') &&
          url.pathname.endsWith('/proxy/stop')
        ) {
          const enclave = decodeURIComponent(
            url.pathname.slice('/v1/enclaves/'.length, -'/proxy/stop'.length),
          );
          return jsonEnvelope(
            makeEnclaveProxyStatus(enclave, {
              running: false,
              listen_addr: null,
              upstream_healthy: false,
              requests_allowed: 14,
              requests_blocked: 2,
              fail_closed_blocks: 3,
              active_tunnels: 0,
            }),
          );
        }
        if (
          req.method === 'GET' &&
          url.pathname.startsWith('/v1/enclaves/') &&
          url.pathname.endsWith('/proxy/status')
        ) {
          const enclave = decodeURIComponent(
            url.pathname.slice('/v1/enclaves/'.length, -'/proxy/status'.length),
          );
          return jsonEnvelope(makeEnclaveProxyStatus(enclave));
        }
        if (req.method === 'POST' && url.pathname === '/v1/shutdown') {
          const shutdownReq = (body ?? {}) as ShutdownDaemonRequest;
          return jsonEnvelope(
            makeShutdownDaemonResponse({
              force: shutdownReq.force ?? false,
              message: shutdownReq.reason ?? 'graceful shutdown initiated',
            }),
          );
        }
        if (
          req.method === 'POST' &&
          url.pathname.startsWith('/v1/hands/') &&
          url.pathname.endsWith('/input')
        ) {
          const handId = decodeURIComponent(
            url.pathname.slice('/v1/hands/'.length, -'/input'.length),
          );
          const inputReq = body as HumanInputRequest;
          return jsonEnvelope(
            makeHumanInputResponse(handId, inputReq.kind, {
              rtt_ms: inputReq.kind === 'pointer' ? 3.2 : 2.1,
            }),
          );
        }
        if (req.method === 'GET' && url.pathname === '/v1/governor/status') {
          return jsonEnvelope(makeGovernorStatus());
        }
        if (req.method === 'POST' && url.pathname === '/v1/governor/enforce') {
          const enforceReq = (body ?? {}) as RamGovernorEnforceRequest;
          const dryRun = enforceReq.dry_run ?? false;
          const targetMb = enforceReq.force_target_mb ?? 1536;
          return jsonEnvelope(
            makeGovernorEnforceResponse({
              dry_run: dryRun,
              watermark_before: 'critical',
              watermark_after: dryRun ? 'critical' : 'normal',
              used_mb_before: 2150,
              used_mb_after: dryRun ? 2150 : Math.min(2150, targetMb),
              evicted_hands: dryRun ? ['h1'] : ['h1', 'h2'],
              enforcement_ms: dryRun ? 2.4 : 18.4,
            }),
          );
        }

        // Phase 4–7 locked 15 /v1 endpoints
        if (
          req.method === 'POST' &&
          url.pathname.startsWith('/v1/dags/runs/') &&
          url.pathname.endsWith('/resume')
        ) {
          const runId = decodeURIComponent(
            url.pathname.slice('/v1/dags/runs/'.length, -'/resume'.length),
          );
          const resumeReq = (body ?? {}) as ResumeDagRunRequest;
          return jsonEnvelope(
            makeDagRunSummary(runId, {
              state: resumeReq.concurrency === 1 ? 'running' : 'completed',
              completed_nodes: resumeReq.concurrency === 1 ? 2 : 3,
            }),
          );
        }
        if (req.method === 'GET' && url.pathname === '/v1/engines') {
          return jsonEnvelope(makeEngineMatrixReport());
        }
        if (
          req.method === 'GET' &&
          url.pathname.startsWith('/v1/enclaves/') &&
          url.pathname.endsWith('/isolation')
        ) {
          const enclave = decodeURIComponent(
            url.pathname.slice('/v1/enclaves/'.length, -'/isolation'.length),
          );
          return jsonEnvelope(makeEnclaveIsolationReport(enclave));
        }
        if (req.method === 'GET' && url.pathname === '/v1/audit/export') {
          const formatParam = url.searchParams.get('format') === 'csv' ? 'csv' : 'jsonl';
          const limitParam = url.searchParams.get('limit');
          const count = limitParam ? Number(limitParam) : 2;
          return jsonEnvelope(
            makeAuditExportResponse(formatParam, {
              count: Number.isFinite(count) ? count : 2,
            }),
          );
        }
        if (req.method === 'POST' && url.pathname === '/v1/hands/api/invoke') {
          const invokeReq = body as InvokeApiHandRequest;
          return jsonEnvelope(
            makeApiResponseResult({
              hand_id: invokeReq.hand_id ?? 'api-h1',
              enclave: invokeReq.enclave ?? 'default',
              method: invokeReq.request.method,
              url: invokeReq.request.url,
              body_json: invokeReq.request.graphql_query
                ? { data: { viewer: { login: 'sahasra-bot' } } }
                : { ok: true, echo: invokeReq.request.body ?? null },
            }),
          );
        }
        if (req.method === 'POST' && url.pathname === '/v1/hands/mcp/call') {
          const mcpReq = body as CallMcpHandRequest;
          const isError = mcpReq.tool_name === 'failing_tool';
          return jsonEnvelope(
            makeMcpToolCallResult({
              hand_id: mcpReq.hand_id ?? 'mcp-h1',
              tool_name: mcpReq.tool_name,
              is_error: isError,
              content: isError
                ? [{ type: 'text', text: 'tool returned application error' }]
                : [{ type: 'text', text: `ran ${mcpReq.tool_name}` }],
            }),
          );
        }
        if (req.method === 'POST' && url.pathname === '/v1/hands/desktop/action') {
          const deskReq = body as RunDesktopActionRequest;
          return jsonEnvelope(
            makeDesktopActionResult(deskReq.action.kind, {
              hand_id: deskReq.hand_id ?? 'desk-h1',
              data: { received_action: deskReq.action, approved: deskReq.approved ?? false },
            }),
          );
        }
        if (req.method === 'POST' && url.pathname === '/v1/license/activate') {
          const actReq = body as ActivateLicenseRequest;
          return jsonEnvelope({
            ...makeLicenseResponse(),
            edition: 'team',
            license_id: actReq.license_key.includes('CLOUD') ? 'lic_cloud_01' : 'lic_team_01',
            seats: 10,
          });
        }
        if (req.method === 'POST' && url.pathname === '/v1/license/verify') {
          const verReq = body as VerifyLicenseRequest;
          if (verReq.license_key === 'INVALID-KEY') {
            return jsonEnvelope(
              makeLicenseVerifyResponse({
                valid: false,
                edition: null,
                license_id: null,
                holder: null,
                seats: null,
                expires_at: null,
                enabled_features: [],
                error: 'malformed license envelope',
              }),
            );
          }
          return jsonEnvelope(makeLicenseVerifyResponse());
        }
        if (req.method === 'GET' && url.pathname === '/v1/rbac/status') {
          return jsonEnvelope(makeRbacStatusResponse());
        }
        if (req.method === 'POST' && url.pathname === '/v1/rbac/tokens') {
          const mintReq = body as MintRbacTokenRequest;
          return jsonEnvelope(
            makeMintTokenResponse({
              principal: mintReq.principal,
              role: mintReq.role,
              expires_at:
                mintReq.ttl_secs === null || mintReq.ttl_secs === undefined
                  ? null
                  : '2026-12-09T14:40:00.000Z',
            }),
            201,
          );
        }
        if (req.method === 'GET' && url.pathname === '/v1/fleet/nodes') {
          return jsonEnvelope(makeFleetSnapshot());
        }
        if (req.method === 'POST' && url.pathname === '/v1/fleet/nodes') {
          const regReq = body as RegisterFleetNodeRequest;
          return jsonEnvelope(
            makeCloudNodeSpec(regReq.node_id, {
              region: regReq.region,
              endpoint_url: regReq.endpoint_url,
              total_ram_mb: regReq.total_ram_mb,
              used_ram_mb: regReq.used_ram_mb ?? 0,
              active_hands: regReq.active_hands ?? 0,
              max_hands: regReq.max_hands,
              supported_engines: regReq.supported_engines ?? ['chromium'],
              health: regReq.health ?? 'healthy',
              labels: regReq.labels ?? {},
            }),
            201,
          );
        }
        if (req.method === 'DELETE' && url.pathname.startsWith('/v1/fleet/nodes/')) {
          const nodeId = decodeURIComponent(url.pathname.slice('/v1/fleet/nodes/'.length));
          const removed: RemoveFleetNodeResponse = { removed: true, node_id: nodeId };
          return jsonEnvelope(removed);
        }
        if (req.method === 'POST' && url.pathname === '/v1/fleet/plan') {
          const planReq = body as PlanFleetPlacementRequest;
          if (planReq.mode === 'local_only') {
            return jsonEnvelope(
              makeFleetPlacementDecision({
                target: 'local',
                selected_node_id: null,
                selected_endpoint: null,
                reason: 'overflow_mode=local_only forces local daemon execution',
              }),
            );
          }
          return jsonEnvelope(
            makeFleetPlacementDecision({
              selected_node_id:
                planReq.preferred_region === 'eu-west-1' ? 'node-eu-west-1' : 'node-us-east-1',
              selected_endpoint:
                planReq.preferred_region === 'eu-west-1'
                  ? 'https://node-eu-west-1.fleet.sahasra.internal:8443'
                  : 'https://node-us-east-1.fleet.sahasra.internal:8443',
            }),
          );
        }

        return new Response(
          JSON.stringify({
            ok: false,
            data: null,
            error: {
              code: 'HAND_NOT_FOUND',
              message: `Unhandled route ${req.method} ${url.pathname}`,
              retryable: false,
            },
          }),
          { status: 404, headers: { 'content-type': 'application/json' } },
        );
      },
      websocket: {
        open(ws) {
          activeServerSockets.add(ws);

          if (ws.data.channel === 'screencast') {
            const handId = ws.data.handId ?? 'h1';
            const fpsTarget = ws.data.fpsTarget ?? 24;
            if (ws.data.mode === 'burst_frames') {
              ws.send(JSON.stringify(makeScreencastFrame(handId, 1, { format: 'jpeg', fps_target: fpsTarget })));
              ws.send(JSON.stringify(makeScreencastFrame(handId, 2, { format: 'jpeg', fps_target: fpsTarget })));
              ws.send(
                JSON.stringify(
                  makeScreencastFrame(handId, 3, {
                    format: 'png',
                    width: 640,
                    height: 360,
                    fps_target: fpsTarget,
                  }),
                ),
              );
              ws.close(1000, 'screencast_batch_complete');
            } else if (ws.data.mode === 'stream_until_closed') {
              ws.send(JSON.stringify(makeScreencastFrame(handId, 1, { fps_target: fpsTarget })));
            } else if (ws.data.mode === 'multi_for_break') {
              for (let seq = 1; seq <= 5; seq += 1) {
                ws.send(JSON.stringify(makeScreencastFrame(handId, seq, { fps_target: fpsTarget })));
              }
            } else if (ws.data.mode === 'invalid_json') {
              ws.send('{malformed-screencast-json');
            } else if (ws.data.mode === 'invalid_schema') {
              ws.send(
                JSON.stringify({
                  hand_id: handId,
                  seq: 1,
                  format: 'webp',
                  data_base64: 'AAAA',
                  width: 640,
                  height: 360,
                  timestamp_ms: 1_764_600_000_000,
                  fps_target: fpsTarget,
                }),
              );
            }
            return;
          }

          wsObservedAuthHeaders.push(ws.data.authHeader);
          wsObservedTokenQueries.push(ws.data.tokenQuery);

          if (ws.data.mode === 'all_events') {
            for (const event of makeAllDaemonEvents()) {
              ws.send(JSON.stringify(event));
            }
            ws.close(1000, 'batch_complete');
          } else if (ws.data.mode === 'wait_for_subscribe') {
            // Wait for client subscribe frame before emitting events.
          } else if (ws.data.mode === 'stream_until_closed') {
            const first = makeAllDaemonEvents()[0]!;
            ws.send(JSON.stringify(first));
          } else if (ws.data.mode === 'multi_for_break') {
            for (const event of makeAllDaemonEvents()) {
              ws.send(JSON.stringify(event));
            }
          } else if (ws.data.mode === 'invalid_json') {
            ws.send('{malformed-json');
          } else if (ws.data.mode === 'invalid_schema') {
            ws.send(JSON.stringify({ type: 'unknown_event_kind', foo: 'bar' }));
          }
        },
        message(ws, message) {
          const text = typeof message === 'string' ? message : new TextDecoder().decode(message);
          ws.data.receivedFrames.push(text);
          try {
            const parsed = JSON.parse(text) as EventSubscribeFrame;
            if (parsed.type === 'subscribe') {
              wsObservedSubscribeFrames.push(parsed);
              if (ws.data.mode === 'wait_for_subscribe') {
                for (const event of makeAllDaemonEvents()) {
                  ws.send(JSON.stringify(event));
                }
                ws.close(1000, 'subscribed_batch_done');
              }
            }
          } catch {
            // Ignore non-JSON frames in mock server
          }
        },
        close(ws) {
          activeServerSockets.delete(ws);
          wsClosedCount += 1;
        },
      },
    });

    baseUrl = `http://127.0.0.1:${server.port}`;
  });

  afterAll(() => {
    for (const ws of activeServerSockets) {
      ws.close(1000, 'shutdown');
    }
    activeServerSockets.clear();
    server.stop(true);
  });

  beforeEach(() => {
    recordedRequests = [];
    wsObservedAuthHeaders = [];
    wsObservedTokenQueries = [];
    wsObservedSubscribeFrames = [];
    wsObservedStreamRequests = [];
    wsClosedCount = 0;
    listHandsWrapped = false;
    listSwarmsWrapped = false;
    listAuditWrapped = false;
    listDagRunsMode = 'plain';
    listMultiCursorGroupsMode = 'plain';
    nextErrorMode = null;
  });

  test('constants mirror all Rust core ErrorCode, CommercialFeature, and DaemonEvent enums', () => {
    expect(ERROR_CODES).toHaveLength(20);
    expect(ERROR_CODES).toContain('TARGET_NOT_ACTIONABLE');
    expect(ERROR_CODES).toContain('NETWORK_REQUEST_NOT_FOUND');
    expect(ERROR_CODES).toContain('RAM_BUDGET_EXCEEDED');
    expect(ERROR_CODES).toContain('LICENSE_REQUIRED');
    expect(ERROR_CODES).toContain('INVALID_STATE_TRANSITION');
    expect(COMMERCIAL_FEATURES).toHaveLength(15);
    expect(COMMERCIAL_FEATURES).toContain('core_runtime');
    expect(COMMERCIAL_FEATURES).toContain('remote_live_takeover');
    expect(DAEMON_EVENT_TYPES).toHaveLength(7);
    expect(DAEMON_EVENT_TYPES).toEqual([
      'hand_state_changed',
      'cursor_moved',
      'screencast_frame',
      'takeover_requested',
      'ram_pressure_warning',
      'audit_logged',
      'hand_download_changed',
    ]);
  });

  test('controlled downloads use scoped routes and validate metadata events', async () => {
    const download = {
      download_id: 'opaque-id',
      state: 'completed',
      suggested_name: 'display.bin',
      received_bytes: 4,
      total_bytes: 4,
      reason: null,
    } as const;
    const requests: Array<[string, string, unknown]> = [];
    const client = createSahasraClient({
      baseUrl: 'http://127.0.0.1:8080',
      fetch: (async (input, init) => {
        const pathname = new URL(String(input)).pathname;
        requests.push([init?.method ?? 'GET', pathname, init?.body ?? null]);
        const data = pathname.endsWith('/content')
          ? { byte_len: 4, data_b64: 'AP8NCg==' }
          : pathname.endsWith('/downloads') && init?.method === 'GET'
            ? { hand_id: 'h1', entries: [download] }
            : download;
        return Response.json({ ok: true, data, error: null });
      }) as typeof fetch,
    });
    await client.controlBrowserDownload('h1', { action: 'enable', url: 'http://127.0.0.1:8080/file' });
    expect((await client.browserDownloads('h1')).entries).toEqual([download]);
    expect(await client.browserDownloadStatus('h1', download.download_id)).toEqual(download);
    expect(await client.browserDownloadContent('h1', download.download_id)).toEqual({
      byte_len: 4, data_b64: 'AP8NCg==',
    });
    expect(requests).toEqual([
      ['POST', '/v1/hands/h1/downloads', '{"action":"enable","url":"http://127.0.0.1:8080/file"}'],
      ['GET', '/v1/hands/h1/downloads', null],
      ['GET', '/v1/hands/h1/downloads/opaque-id', null],
      ['GET', '/v1/hands/h1/downloads/opaque-id/content', null],
    ]);
    const event = { type: 'hand_download_changed', hand_id: 'h1', timestamp: '2026-01-01T00:00:00Z', download };
    expect(parseDaemonEvent(JSON.stringify(event))).toEqual(event);
    expect(isDaemonEvent({ ...event, download: { ...download, state: 'unknown' } })).toBe(false);
  });

  test('health() and license() send Bearer auth and decode exact DTOs', async () => {
    const client = createSahasraClient({
      baseUrl,
      bearerToken: TEST_TOKEN,
      headers: { 'X-Client-Name': 'sdk-verifier' },
    });

    const health = await client.health();
    expect(health.status).toBe('ok');
    expect(health.edition).toBe('community');
    expect(health.active_hands).toBe(2);
    expect(health.max_ram_mb).toBe(2048);
    expect(health.driver).toBe('chromium');

    const license = await client.license({ headers: { 'X-Call-Tag': 'lic-check' } });
    expect(license.edition).toBe('pro');
    expect(license.valid).toBe(true);
    expect(license.seats).toBe(2);
    expect(license.enabled_features).toContain('desk_advanced_swarm_grid');

    expect(recordedRequests).toHaveLength(2);
    expect(recordedRequests[0]?.method).toBe('GET');
    expect(recordedRequests[0]?.pathname).toBe('/v1/health');
    expect(recordedRequests[0]?.headers['authorization']).toBe(`Bearer ${TEST_TOKEN}`);
    expect(recordedRequests[0]?.headers['x-client-name']).toBe('sdk-verifier');
    expect(recordedRequests[0]?.headers['accept']).toBe('application/json');

    expect(recordedRequests[1]?.method).toBe('GET');
    expect(recordedRequests[1]?.pathname).toBe('/v1/license');
    expect(recordedRequests[1]?.headers['x-call-tag']).toBe('lic-check');
  });

  test('hand CRUD methods: listHands (array & wrapped + query), createHand, getHand (URL-encoded), deleteHand', async () => {
    const client = new SahasraClient({ baseUrl, bearerToken: TEST_TOKEN });

    // Plain array response
    listHandsWrapped = false;
    const handsPlain = await client.listHands();
    expect(handsPlain).toHaveLength(2);
    expect(handsPlain[0]?.hand_id).toBe('h1');
    expect(recordedRequests[0]?.method).toBe('GET');
    expect(recordedRequests[0]?.pathname).toBe('/v1/hands');
    expect(recordedRequests[0]?.searchParams).toEqual({});

    // Wrapped `{ hands: [...] }` response with query filters
    listHandsWrapped = true;
    const handsWrapped = await client.listHands({
      state: 'running',
      enclave: 'research',
      include_hibernated: true,
    });
    expect(handsWrapped).toHaveLength(2);
    expect(recordedRequests[1]?.searchParams).toEqual({
      state: 'running',
      enclave: 'research',
      include_hibernated: 'true',
    });

    // createHand
    const created = await client.createHand({
      name: 'docs-hand',
      enclave: 'research',
      url: 'https://docs.rs',
      engine_mode: 'eco',
      engine: 'native_http_eco',
      interaction_mode: 'observe',
    });
    expect(created.hand_id).toBe('h3');
    expect(created.name).toBe('docs-hand');
    expect(created.engine).toBe('native_http_eco');
    expect(created.enclave).toBe('research');
    expect(created.interaction_mode).toBe('observe');
    expect(recordedRequests[2]?.method).toBe('POST');
    expect(recordedRequests[2]?.pathname).toBe('/v1/hands');
    expect(recordedRequests[2]?.headers['content-type']).toBe('application/json');
    expect(recordedRequests[2]?.body).toEqual({
      name: 'docs-hand',
      enclave: 'research',
      url: 'https://docs.rs',
      engine_mode: 'eco',
      engine: 'native_http_eco',
      interaction_mode: 'observe',
    });

    // getHand with URL-encoded special characters
    const specialId = 'h/3 with space?x=1';
    const fetched = await client.getHand(specialId);
    expect(fetched.hand_id).toBe(specialId);
    expect(recordedRequests[3]?.method).toBe('GET');
    expect(recordedRequests[3]?.pathname).toBe(`/v1/hands/${encodeURIComponent(specialId)}`);

    // deleteHand
    const deleted = await client.deleteHand('h3');
    expect(deleted.hand_id).toBe('h3');
    expect(deleted.closed).toBe(true);
    expect(deleted.state).toBe('closed');
    expect(deleted.freed_rss_mb).toBe(148);
    expect(recordedRequests[4]?.method).toBe('DELETE');
    expect(recordedRequests[4]?.pathname).toBe('/v1/hands/h3');
  });

  test('hand action & lifecycle methods: navigate, snapshot (full & diff), act (all ActKind variants), batch, takeover, resume', async () => {
    const client = new SahasraClient({ baseUrl, bearerToken: TEST_TOKEN });

    const nav = await client.navigate('h1', {
      action: 'goto',
      url: 'https://example.com/checkout',
      wait_until: 'domcontentloaded',
      timeout_ms: 10_000,
    });
    expect(nav.hand_id).toBe('h1');
    expect(nav.url).toBe('https://example.com/checkout');
    expect(nav.title).toBe('Checkout');
    expect(nav.snapshot_rev).toBe(5);
    expect(recordedRequests[0]?.method).toBe('POST');
    expect(recordedRequests[0]?.pathname).toBe('/v1/hands/h1/navigate');

    const fullSnap = await client.snapshot('h1');
    expect(fullSnap.mode).toBe('full');
    expect(fullSnap.nodes).toHaveLength(2);
    expect(recordedRequests[1]?.pathname).toBe('/v1/hands/h1/snapshot');
    expect(recordedRequests[1]?.body).toEqual({});

    const diffSnap = await client.snapshot('h1', {
      mode: 'diff',
      since_rev: 4,
      max_nodes: 100,
    });
    expect(diffSnap.mode).toBe('diff');
    expect(diffSnap.rev).toBe(5);
    expect(diffSnap.removed_handles).toEqual(['@h1:e0']);
    expect(recordedRequests[2]?.body).toEqual({
      mode: 'diff',
      since_rev: 4,
      max_nodes: 100,
    });

    const allActions: ActKind[] = [
      { kind: 'navigate', url: 'https://example.com/checkout' },
      { kind: 'type', handle: '@h1:e1', text: 'SAVE10', submit: false },
      { kind: 'fill', handle: '@h1:e1', text: 'NEW10' },
      { kind: 'clear', handle: '@h1:e1' },
      { kind: 'check', handle: '@h1:e3' },
      { kind: 'uncheck', handle: '@h1:e3' },
      { kind: 'focus', handle: '@h1:e1' },
      { kind: 'double_click', handle: '@h1:e2' },
      { kind: 'click', handle: '@h1:e2' },
      { kind: 'drag', handle: '@h1:e2', target_handle: '@h1:e3' },
      { kind: 'key', key: 'Enter' },
      { kind: 'wait_ms', ms: 150 },
      { kind: 'eval', expression: 'document.title' },
    ];
    const actRes = await client.act('h1', { actions: allActions });
    expect(actRes.applied).toBe(allActions.length);
    expect(actRes.eval_results).toEqual(['eval:document.title']);
    expect(recordedRequests[3]?.pathname).toBe('/v1/hands/h1/act');
    expect(recordedRequests[3]?.body).toEqual({ actions: allActions });

    const batchRes = await client.batch('h1', {
      actions: [
        { kind: 'type', handle: '@h1:e1', text: 'SAVE10', submit: true },
        { kind: 'click', handle: '@h1:e2' },
      ],
    });
    expect(batchRes.applied).toBe(2);
    expect(batchRes.snapshot_rev).toBe(7);
    expect(batchRes.eval_results).toBeUndefined();
    expect(recordedRequests[4]?.pathname).toBe('/v1/hands/h1/batch');

    const paused = await client.takeover('h1', { reason: 'solve 2FA challenge' });
    expect(paused.state).toBe('paused');
    expect(paused.interaction_mode).toBe('takeover');
    expect(paused.takeover_token).toBe('tok_takeover_01');
    expect(paused.agent_queue_frozen).toBe(true);
    expect(paused.zero_restart).toBe(true);
    expect(paused.reason).toBe('solve 2FA challenge');
    expect(recordedRequests[5]?.pathname).toBe('/v1/hands/h1/takeover');
    expect(recordedRequests[5]?.body).toEqual({ reason: 'solve 2FA challenge' });

    const resumed = await client.resume('h1', { note: '2FA completed', snapshot: true });
    expect(resumed.previous_state).toBe('paused');
    expect(resumed.state).toBe('running');
    expect(resumed.interaction_mode).toBe('headless');
    expect(resumed.snapshot_rev).toBe(8);
    expect(resumed.human_note).toBe('2FA completed');
    expect(resumed.agent_queue_frozen).toBe(false);
    expect(resumed.restored_from_checkpoint).toBe(false);
    expect(recordedRequests[6]?.pathname).toBe('/v1/hands/h1/resume');
    expect(recordedRequests[6]?.body).toEqual({ note: '2FA completed', snapshot: true });
  });

  test('swarm & audit methods: startSwarmRun, getSwarmRun, listSwarmRuns (array & wrapped), listAudit (array & wrapped + query)', async () => {
    const client = new SahasraClient({ baseUrl, bearerToken: TEST_TOKEN });

    const started = await client.startSwarmRun({
      concurrency: 4,
      enclave: 'research',
      tasks: [
        {
          id: 't1',
          name: 'docs',
          url: 'https://example.com/docs',
          actions: [{ kind: 'wait_ms', ms: 50 }],
          timeout_secs: 30,
        },
      ],
    });
    expect(started.swarm_id).toBe('sw_created_01');
    expect(started.total).toBe(2);
    expect(started.results).toHaveLength(2);
    expect(recordedRequests[0]?.method).toBe('POST');
    expect(recordedRequests[0]?.pathname).toBe('/v1/swarms');

    const fetched = await client.getSwarmRun('sw_created_01');
    expect(fetched.swarm_id).toBe('sw_created_01');
    expect(recordedRequests[1]?.method).toBe('GET');
    expect(recordedRequests[1]?.pathname).toBe('/v1/swarms/sw_created_01');

    listSwarmsWrapped = false;
    const swarmsPlain = await client.listSwarmRuns();
    expect(swarmsPlain).toHaveLength(2);

    listSwarmsWrapped = true;
    const swarmsWrapped = await client.listSwarmRuns();
    expect(swarmsWrapped).toHaveLength(2);
    expect(swarmsWrapped[1]?.swarm_id).toBe('sw_02');

    listAuditWrapped = false;
    const auditPlain = await client.listAudit();
    expect(auditPlain).toHaveLength(2);
    expect(recordedRequests[4]?.pathname).toBe('/v1/audit');
    expect(recordedRequests[4]?.searchParams).toEqual({});

    listAuditWrapped = true;
    const auditWrapped = await client.listAudit({
      enclave: 'default',
      hand_id: 'h1',
      actor: 'claude-code',
      action: 'hand.create',
      outcome: 'ok',
      limit: 25,
      since: ISO_NOW,
    });
    expect(auditWrapped).toHaveLength(2);
    expect(recordedRequests[5]?.searchParams).toEqual({
      enclave: 'default',
      hand_id: 'h1',
      actor: 'claude-code',
      action: 'hand.create',
      outcome: 'ok',
      limit: '25',
      since: ISO_NOW,
    });
  });

  test('SahasraApiError mapping from meta.request_id, x-request-id, ok=false envelopes, plain-text errors, and protocol errors', async () => {
    const client = new SahasraClient({ baseUrl, bearerToken: TEST_TOKEN });

    // 1. 429 with meta.request_id taking priority over x-request-id
    nextErrorMode = 'meta_429';
    try {
      await client.createHand({ name: 'oom-hand' });
      throw new Error('Expected createHand to reject');
    } catch (err) {
      expect(isSahasraApiError(err)).toBe(true);
      if (isSahasraApiError(err)) {
        expect(err).toBeInstanceOf(SahasraApiError);
        expect(err.code).toBe('RAM_BUDGET_EXCEEDED');
        expect(err.message).toContain('RAM budget exceeded');
        expect(err.hint).toBe('Hibernate an idle hand or raise max_ram_mb.');
        expect(err.retryable).toBe(true);
        expect(err.httpStatus).toBe(429);
        expect(err.requestId).toBe('req_from_meta_429');
        expect(err.details).toEqual({ requested_mb: 512, used_mb: 1800, limit_mb: 2048 });
      }
    }

    // 2. 403 without meta.request_id -> falls back to x-request-id header
    nextErrorMode = 'header_403';
    try {
      await client.getHand('h99');
      throw new Error('Expected getHand to reject');
    } catch (err) {
      expect(isSahasraApiError(err)).toBe(true);
      if (isSahasraApiError(err)) {
        expect(err.code).toBe('POLICY_DENIED');
        expect(err.httpStatus).toBe(403);
        expect(err.retryable).toBe(false);
        expect(err.hint).toBeUndefined();
        expect(err.requestId).toBe('req_from_header_403');
        expect(err.details).toEqual({ enclave: 'personal-bank' });
      }
    }

    // 3. HTTP 200 with envelope.ok === false
    nextErrorMode = 'ok200_envelope_false';
    try {
      await client.license();
      throw new Error('Expected license to reject on ok=false');
    } catch (err) {
      expect(isSahasraApiError(err)).toBe(true);
      if (isSahasraApiError(err)) {
        expect(err.code).toBe('LICENSE_REQUIRED');
        expect(err.httpStatus).toBe(200);
        expect(err.requestId).toBe('req_envelope_false');
        expect(err.hint).toContain('sahasra license activate');
      }
    }

    // 4. Plain-text 503 error -> fallback code + header requestId
    nextErrorMode = 'plain_503';
    try {
      await client.health();
      throw new Error('Expected health to reject on 503');
    } catch (err) {
      expect(isSahasraApiError(err)).toBe(true);
      if (isSahasraApiError(err)) {
        expect(err.code).toBe('BROWSER_NOT_FOUND');
        expect(err.httpStatus).toBe(503);
        expect(err.retryable).toBe(true);
        expect(err.requestId).toBe('req_plain_503');
        expect(err.message).toBe('Chromium binary not found on host');
      }
    }

    // 5. Invalid JSON on 200 OK -> PROTOCOL_ERROR
    nextErrorMode = 'invalid_json_200';
    try {
      await client.health();
      throw new Error('Expected health to reject on invalid JSON');
    } catch (err) {
      expect(isSahasraApiError(err)).toBe(true);
      if (isSahasraApiError(err)) {
        expect(err.code).toBe('PROTOCOL_ERROR');
        expect(err.requestId).toBe('req_bad_json');
      }
    }

    // 6. ok=true with null data -> PROTOCOL_ERROR
    nextErrorMode = 'null_data_200';
    try {
      await client.health();
      throw new Error('Expected health to reject on null data');
    } catch (err) {
      expect(isSahasraApiError(err)).toBe(true);
      if (isSahasraApiError(err)) {
        expect(err.code).toBe('PROTOCOL_ERROR');
        expect(err.requestId).toBe('req_null_data');
      }
    }

    // 7. Empty handId rejected client-side
    try {
      await client.getHand('');
      throw new Error('Expected empty handId to reject');
    } catch (err) {
      expect(isSahasraApiError(err)).toBe(true);
      if (isSahasraApiError(err)) {
        expect(err.code).toBe('INVALID_CONFIG');
      }
    }
  });

  test('timeoutMs and AbortSignal cancellation work cleanly on HTTP requests', async () => {
    const client = new SahasraClient({ baseUrl, bearerToken: TEST_TOKEN, timeoutMs: 40 });

    nextErrorMode = 'slow_response';
    try {
      await client.health();
      throw new Error('Expected timeout error');
    } catch (err) {
      expect(isSahasraApiError(err)).toBe(true);
      if (isSahasraApiError(err)) {
        expect(err.code).toBe('PROTOCOL_ERROR');
        expect(err.httpStatus).toBe(504);
        expect(err.retryable).toBe(true);
      }
    }

    const ac = new AbortController();
    ac.abort(new Error('caller cancelled'));
    let threw = false;
    try {
      await client.health(ac.signal);
    } catch {
      threw = true;
    }
    expect(threw).toBe(true);
  });

  test('live WebSocket subscribeEvents() streams all 6 DaemonEvent variants, sends auth & subscribe frame', async () => {
    const client = new SahasraClient({ baseUrl, bearerToken: TEST_TOKEN });
    const received: DaemonEvent[] = [];

    for await (const event of client.subscribeEvents({
      url: `${baseUrl.replace(/^http/, 'ws')}/v1/events?mode=wait_for_subscribe`,
      authTransport: 'both',
      topics: ['hand', 'cursor', 'takeover', 'budget', 'audit'],
      handIds: ['h1', 'h4'],
    })) {
      expect(isDaemonEvent(event)).toBe(true);
      received.push(event);
    }

    expect(received).toHaveLength(6);
    expect(received.map((e) => e.type)).toEqual([
      'hand_state_changed',
      'cursor_moved',
      'screencast_frame',
      'takeover_requested',
      'ram_pressure_warning',
      'audit_logged',
    ]);

    const cursorEvent = received[1];
    expect(cursorEvent?.type).toBe('cursor_moved');
    if (cursorEvent?.type === 'cursor_moved') {
      expect(cursorEvent.x).toBe(642.5);
      expect(cursorEvent.target_handle).toBe('@h1:e2');
    }

    const auditEvent = received[5];
    expect(auditEvent?.type).toBe('audit_logged');
    if (auditEvent?.type === 'audit_logged') {
      expect(auditEvent.record.actor).toBe('claude-code');
      expect(auditEvent.record.action).toBe('hand.create');
    }

    expect(wsObservedAuthHeaders[0]).toBe(`Bearer ${TEST_TOKEN}`);
    expect(wsObservedTokenQueries[0]).toBe(TEST_TOKEN);
    expect(wsObservedSubscribeFrames[0]).toEqual({
      type: 'subscribe',
      topics: ['hand', 'cursor', 'takeover', 'budget', 'audit'],
      hand_ids: ['h1', 'h4'],
    });
  });

  test('live WebSocket subscribeEvents() cleanly tears down on AbortSignal and on for-await break', async () => {
    const client = new SahasraClient({ baseUrl, bearerToken: TEST_TOKEN });

    // 1. AbortSignal teardown while awaiting next frame
    const ac = new AbortController();
    const abortedEvents: DaemonEvent[] = [];
    for await (const event of client.subscribeEvents({
      url: `${baseUrl.replace(/^http/, 'ws')}/v1/events?mode=stream_until_closed`,
      signal: ac.signal,
    })) {
      abortedEvents.push(event);
      setTimeout(() => ac.abort(), 15);
    }
    expect(abortedEvents).toHaveLength(1);
    expect(abortedEvents[0]?.type).toBe('hand_state_changed');

    // Wait briefly for server close callback to confirm socket closed cleanly
    await Bun.sleep(40);
    expect(wsClosedCount).toBeGreaterThanOrEqual(1);

    // 2. Break teardown discards remaining queued events and closes WS
    const prevClosed = wsClosedCount;
    const breakEvents: DaemonEvent[] = [];
    for await (const event of client.subscribeEvents({
      url: `${baseUrl.replace(/^http/, 'ws')}/v1/events?mode=multi_for_break`,
    })) {
      breakEvents.push(event);
      if (breakEvents.length === 2) {
        break;
      }
    }
    expect(breakEvents).toHaveLength(2);
    await Bun.sleep(40);
    expect(wsClosedCount).toBeGreaterThan(prevClosed);

    // 3. Pre-aborted signal resolves done immediately without connecting
    const preAborted = new AbortController();
    preAborted.abort();
    const emptyEvents: DaemonEvent[] = [];
    for await (const event of client.subscribeEvents({ signal: preAborted.signal })) {
      emptyEvents.push(event);
    }
    expect(emptyEvents).toHaveLength(0);
  });

  test('subscribeEvents() surfaces PROTOCOL_ERROR on malformed JSON or unknown schema', async () => {
    const client = new SahasraClient({ baseUrl });

    expect(() => parseDaemonEvent('not json')).toThrow(SahasraApiError);
    expect(() => parseDaemonEvent(JSON.stringify({ type: 'bogus' }))).toThrow(SahasraApiError);

    let caughtInvalidJson: unknown = null;
    try {
      for await (const _event of client.subscribeEvents({
        url: `${baseUrl.replace(/^http/, 'ws')}/v1/events?mode=invalid_json`,
      })) {
        // should fail
      }
    } catch (err) {
      caughtInvalidJson = err;
    }
    expect(isSahasraApiError(caughtInvalidJson)).toBe(true);
    if (isSahasraApiError(caughtInvalidJson)) {
      expect(caughtInvalidJson.code).toBe('PROTOCOL_ERROR');
    }

    let caughtInvalidSchema: unknown = null;
    try {
      for await (const _event of client.subscribeEvents({
        url: `${baseUrl.replace(/^http/, 'ws')}/v1/events?mode=invalid_schema`,
      })) {
        // should fail
      }
    } catch (err) {
      caughtInvalidSchema = err;
    }
    expect(isSahasraApiError(caughtInvalidSchema)).toBe(true);
    if (isSahasraApiError(caughtInvalidSchema)) {
      expect(caughtInvalidSchema.code).toBe('PROTOCOL_ERROR');
    }
  });

  test('Phase 4 lifecycle methods: hibernateHand(), wake resume(), and migrateHand() (eco <-> full + URL encoding)', async () => {
    const client = new SahasraClient({ baseUrl, bearerToken: TEST_TOKEN });
    const encodedHandId = 'h/4 idle?tab=2';

    // Default omitted request body sends `{}`
    const defaultHib = await client.hibernateHand('h1');
    expect(defaultHib.hand_id).toBe('h1');
    expect(defaultHib.state).toBe('hibernated');
    expect(defaultHib.rss_mb).toBe(0);
    expect(defaultHib.pid).toBeUndefined();
    expect(defaultHib.child_processes).toBe(0);
    expect(defaultHib.checkpoint_saved).toBe(true);
    expect(defaultHib.cookies_saved).toBe(3);
    expect(defaultHib.local_storage_keys).toBe(5);
    expect(defaultHib.checkpoint?.schema_version).toBe(1);
    expect(defaultHib.checkpoint?.cookies_manifest[0]?.name).toBe('sid');
    expect(defaultHib.checkpoint?.storage_manifest[0]?.local_storage_keys).toEqual([
      'theme',
      'auth_token',
    ]);
    expect(recordedRequests[0]?.method).toBe('POST');
    expect(recordedRequests[0]?.pathname).toBe('/v1/hands/h1/hibernate');
    expect(recordedRequests[0]?.headers['authorization']).toBe(`Bearer ${TEST_TOKEN}`);
    expect(recordedRequests[0]?.body).toEqual({});

    // Explicit request payload, URL-encoded handId, and per-call options header
    const explicitHib = await client.hibernateHand(
      encodedHandId,
      { reason: 'ram_pressure', save_checkpoint: true },
      { headers: { 'X-Phase': 'phase-4' } },
    );
    expect(explicitHib.hand_id).toBe(encodedHandId);
    expect(explicitHib.state).toBe('hibernated');
    expect(explicitHib.checkpoint?.metadata).toEqual({ reason: 'ram_pressure' });
    expect(recordedRequests[1]?.method).toBe('POST');
    expect(recordedRequests[1]?.pathname).toBe(
      `/v1/hands/${encodeURIComponent(encodedHandId)}/hibernate`,
    );
    expect(recordedRequests[1]?.headers['x-phase']).toBe('phase-4');
    expect(recordedRequests[1]?.body).toEqual({ reason: 'ram_pressure', save_checkpoint: true });

    // Wake from hibernation via resume() returning standalone ResumeHandResponse
    const woke: ResumeHandResponse = await client.resume(encodedHandId, {
      from_hibernate: true,
      human_note: 'wake verified',
      snapshot: true,
    });
    expect(woke.hand_id).toBe(encodedHandId);
    expect(woke.state).toBe('running');
    expect(woke.previous_state).toBe('hibernated');
    expect(woke.restored_from_checkpoint).toBe(true);
    expect(woke.cookies_restored).toBe(1);
    expect(woke.local_storage_restored).toBe(2);
    expect(woke.human_note).toBe('wake verified');
    expect(woke.agent_queue_frozen).toBe(false);
    expect(recordedRequests[2]?.pathname).toBe(
      `/v1/hands/${encodeURIComponent(encodedHandId)}/resume`,
    );

    // Migrate eco -> full (URL-encoded handId, verify MigrateHandResponse alias)
    const ecoToFull: MigrateHandResponse = await client.migrateHand(encodedHandId, {
      target_mode: 'full',
      target_engine: 'chromium',
      reason: 'spa_compatibility',
      preserve_cookies: true,
      preserve_local_storage: true,
    });
    expect(ecoToFull.hand_id).toBe(encodedHandId);
    expect(ecoToFull.source_mode).toBe('eco');
    expect(ecoToFull.target_mode).toBe('full');
    expect(ecoToFull.source_engine).toBe('lightpanda');
    expect(ecoToFull.target_engine).toBe('chromium');
    expect(ecoToFull.migrated).toBe(true);
    expect(ecoToFull.url).toBe('https://example.com/spa/dashboard');
    expect(ecoToFull.cookies_migrated).toBe(4);
    expect(ecoToFull.local_storage_keys_migrated).toBe(6);
    expect(ecoToFull.warnings).toEqual([
      'indexeddb_not_migrated',
      'service_worker_not_migrated',
    ]);
    expect(ecoToFull.non_migratable_items).toEqual([
      'indexeddb:app_cache',
      'service_worker:sw.js',
    ]);
    expect(recordedRequests[3]?.method).toBe('POST');
    expect(recordedRequests[3]?.pathname).toBe(
      `/v1/hands/${encodeURIComponent(encodedHandId)}/migrate`,
    );
    expect(recordedRequests[3]?.headers['authorization']).toBe(`Bearer ${TEST_TOKEN}`);
    expect(recordedRequests[3]?.body).toEqual({
      target_mode: 'full',
      target_engine: 'chromium',
      reason: 'spa_compatibility',
      preserve_cookies: true,
      preserve_local_storage: true,
    });

    // Migrate full -> eco with preserve_cookies: false
    const fullToEco = await client.migrateHand('h2', {
      target_mode: 'eco',
      target_engine: 'lightpanda',
      preserve_cookies: false,
      preserve_local_storage: true,
    });
    expect(fullToEco.source_mode).toBe('full');
    expect(fullToEco.target_mode).toBe('eco');
    expect(fullToEco.source_engine).toBe('chromium');
    expect(fullToEco.target_engine).toBe('lightpanda');
    expect(fullToEco.cookies_migrated).toBe(0);
    expect(fullToEco.local_storage_keys_migrated).toBe(6);
    expect(recordedRequests[4]?.pathname).toBe('/v1/hands/h2/migrate');
  });

  test('Phase 5 DAG methods: startDagRun, listDagRuns (array & wrapped), getDagRun (URL-encoded), approveDagNode (approve & reject)', async () => {
    const client = new SahasraClient({ baseUrl, bearerToken: TEST_TOKEN });
    const encodedRunId = 'dag/run 42?env=prod';

    const startReq: StartDagRunRequest = {
      workflow_name: 'release-pipeline',
      concurrency: 3,
      enclave: 'ops',
      run_id: 'dag_release_01',
      nodes: [
        {
          id: 'fetch_docs',
          name: 'Fetch release notes',
          kind: {
            kind: 'browser',
            enclave: 'ops',
            url: 'https://example.com/releases',
            actions: [{ kind: 'wait_ms', ms: 50 }],
          },
          timeout_ms: 15_000,
          retry_max: 2,
        },
        {
          id: 'gate_deploy',
          name: 'Production Approval',
          kind: {
            kind: 'approval_gate',
            prompt: 'Approve production deployment?',
            required_reviewers: 1,
          },
          depends_on: ['fetch_docs'],
        },
        {
          id: 'deploy_cli',
          name: 'Run deploy script',
          kind: {
            kind: 'cli',
            enclave: 'ops',
            command: ['deploy-tool', '--env', 'prod'],
            env: { RELEASE_CHANNEL: 'stable' },
          },
          depends_on: ['gate_deploy'],
        },
      ],
    };

    const started = await client.startDagRun(startReq);
    expect(started.run_id).toBe('dag_release_01');
    expect(started.workflow_name).toBe('release-pipeline');
    expect(started.state).toBe('paused_for_approval');
    expect(started.pending_gates).toEqual(['gate_deploy']);
    expect(started.executed_waves).toEqual([['fetch_docs']]);
    expect(started.checkpoint.nodes['gate_deploy']?.status).toBe('waiting_approval');
    expect(recordedRequests[0]?.method).toBe('POST');
    expect(recordedRequests[0]?.pathname).toBe('/v1/dags/runs');
    expect(recordedRequests[0]?.headers['authorization']).toBe(`Bearer ${TEST_TOKEN}`);
    // Legacy nested `node.kind` objects are flattened to sahasrad's flat DagNodeSpecDto on wire
    expect(recordedRequests[0]?.body).toEqual({
      name: 'release-pipeline',
      concurrency: 3,
      enclave: 'ops',
      run_id: 'dag_release_01',
      nodes: [
        {
          id: 'fetch_docs',
          name: 'Fetch release notes',
          kind: 'browser',
          enclave: 'ops',
          url: 'https://example.com/releases',
          actions: [{ kind: 'wait_ms', ms: 50 }],
          timeout_ms: 15_000,
          retry_max: 2,
        },
        {
          id: 'gate_deploy',
          name: 'Production Approval',
          kind: 'approval_gate',
          prompt: 'Approve production deployment?',
          required_reviewers: 1,
          depends_on: ['fetch_docs'],
        },
        {
          id: 'deploy_cli',
          name: 'Run deploy script',
          kind: 'cli',
          enclave: 'ops',
          command: ['deploy-tool', '--env', 'prod'],
          env: { RELEASE_CHANNEL: 'stable' },
          depends_on: ['gate_deploy'],
        },
      ],
    });

    // listDagRuns plain array
    listDagRunsMode = 'plain';
    const runsPlain = await client.listDagRuns();
    expect(runsPlain).toHaveLength(2);
    expect(runsPlain[0]?.run_id).toBe('dag_01');
    expect(runsPlain[1]?.state).toBe('completed');
    expect(recordedRequests[1]?.method).toBe('GET');
    expect(recordedRequests[1]?.pathname).toBe('/v1/dags/runs');

    // listDagRuns wrapped `{ runs: [...] }`
    listDagRunsMode = 'wrapped';
    const runsWrapped = await client.listDagRuns();
    expect(runsWrapped).toHaveLength(2);
    expect(runsWrapped[1]?.run_id).toBe('dag_02');
    expect(recordedRequests[2]?.pathname).toBe('/v1/dags/runs');

    // getDagRun with URL-encoded special characters
    const fetched = await client.getDagRun(encodedRunId);
    expect(fetched.run_id).toBe(encodedRunId);
    expect(fetched.state).toBe('paused_for_approval');
    expect(fetched.pending_gates).toEqual(['gate_deploy']);
    expect(recordedRequests[3]?.method).toBe('GET');
    expect(recordedRequests[3]?.pathname).toBe(`/v1/dags/runs/${encodeURIComponent(encodedRunId)}`);

    // approveDagNode -> approved -> completed
    const approved = await client.approveDagNode(encodedRunId, {
      node_id: 'gate_deploy',
      approved: true,
      reviewer: 'alice@sahasra.dev',
      note: 'Verified release checklist',
      resume: true,
    });
    expect(approved.run_id).toBe(encodedRunId);
    expect(approved.state).toBe('completed');
    expect(approved.executed_waves).toEqual([['fetch_docs'], ['gate_deploy'], ['deploy_cli']]);
    expect(approved.checkpoint.approvals['gate_deploy']?.approved).toBe(true);
    expect(approved.checkpoint.approvals['gate_deploy']?.reviewer).toBe('alice@sahasra.dev');
    expect(approved.checkpoint.nodes['gate_deploy']?.status).toBe('approved');
    expect(approved.checkpoint.nodes['deploy_cli']?.status).toBe('succeeded');
    expect(recordedRequests[4]?.method).toBe('POST');
    expect(recordedRequests[4]?.pathname).toBe(
      `/v1/dags/runs/${encodeURIComponent(encodedRunId)}/approve`,
    );
    expect(recordedRequests[4]?.body).toEqual({
      node_id: 'gate_deploy',
      approved: true,
      reviewer: 'alice@sahasra.dev',
      note: 'Verified release checklist',
      resume: true,
    });

    // approveDagNode -> rejected -> rejected state with rejected_gate & rejection_reason
    const rejected = await client.approveDagNode('dag_release_01', {
      node_id: 'gate_deploy',
      approved: false,
      reviewer: 'bob@sahasra.dev',
      note: 'Missing rollback plan',
      resume: false,
    });
    expect(rejected.state).toBe('rejected');
    expect(rejected.rejected_gate).toBe('gate_deploy');
    expect(rejected.rejection_reason).toBe('Missing rollback plan');
    expect(rejected.checkpoint.nodes['gate_deploy']?.status).toBe('rejected');
    expect(rejected.checkpoint.nodes['deploy_cli']?.status).toBe('skipped');
    expect(rejected.checkpoint.approvals['gate_deploy']?.approved).toBe(false);
    expect(recordedRequests[5]?.pathname).toBe('/v1/dags/runs/dag_release_01/approve');
  });

  test('Phase 5 Multi-Cursor methods: createMultiCursorGroup, listMultiCursorGroups (array & wrapped), broadcastMultiCursor', async () => {
    const client = new SahasraClient({ baseUrl, bearerToken: TEST_TOKEN });
    const encodedGroupId = 'grp/alpha team?v=1';

    const created = await client.createMultiCursorGroup({
      group_id: encodedGroupId,
      leader: 'h1',
      followers: [
        'h2',
        { hand_id: 'h3', state: 'paused' },
        { hand_id: 'h4', state: 'takeover' },
        { hand_id: 'h5', variables: { region: 'eu-west' }, secrets: { token: 'sec-1' }, state: 'active' },
      ],
      jitter_min_ms: 20,
      jitter_max_ms: 60,
      channel_capacity: 128,
    });
    expect(created.group_id).toBe(encodedGroupId);
    expect(created.leader).toBe('h1');
    expect(created.followers).toEqual(['h2', 'h3', 'h4', 'h5']);
    expect(created.follower_states).toEqual({
      h2: 'active',
      h3: 'paused',
      h4: 'takeover',
      h5: 'active',
    });
    expect(created.jitter_min_ms).toBe(20);
    expect(created.jitter_max_ms).toBe(60);
    expect(created.channel_capacity).toBe(128);
    expect(recordedRequests[0]?.method).toBe('POST');
    expect(recordedRequests[0]?.pathname).toBe('/v1/multicursor/groups');
    expect(recordedRequests[0]?.headers['authorization']).toBe(`Bearer ${TEST_TOKEN}`);
    // String follower "h2" normalized to { hand_id: "h2" }, legacy `variables` normalized to `vars`
    expect(recordedRequests[0]?.body).toEqual({
      group_id: encodedGroupId,
      leader: 'h1',
      followers: [
        { hand_id: 'h2' },
        { hand_id: 'h3', state: 'paused' },
        { hand_id: 'h4', state: 'takeover' },
        { hand_id: 'h5', vars: { region: 'eu-west' }, secrets: { token: 'sec-1' }, state: 'active' },
      ],
      jitter_min_ms: 20,
      jitter_max_ms: 60,
      channel_capacity: 128,
    });

    // listMultiCursorGroups plain array
    listMultiCursorGroupsMode = 'plain';
    const groupsPlain = await client.listMultiCursorGroups();
    expect(groupsPlain).toHaveLength(2);
    expect(groupsPlain[0]?.group_id).toBe('mc_01');
    expect(recordedRequests[1]?.method).toBe('GET');
    expect(recordedRequests[1]?.pathname).toBe('/v1/multicursor/groups');

    // listMultiCursorGroups wrapped `{ groups: [...] }`
    listMultiCursorGroupsMode = 'wrapped';
    const groupsWrapped = await client.listMultiCursorGroups();
    expect(groupsWrapped).toHaveLength(2);
    expect(groupsWrapped[1]?.group_id).toBe('mc_02');
    expect(recordedRequests[2]?.pathname).toBe('/v1/multicursor/groups');

    // broadcastMultiCursor with URL-encoded groupId and all 4 follower receipt statuses
    const typeBroadcastReq: BroadcastMultiCursorRequest = {
      action: {
        kind: 'type',
        target: { role: 'textbox', name: 'Account Code', handle: '@h1:e1' },
        text_template: '{{account_code}}',
        submit: true,
      },
      extra_vars: { account_code: 'ACME-001' },
      extra_secrets: { api_key: 'sk-redacted' },
    };
    const receipt = await client.broadcastMultiCursor(encodedGroupId, typeBroadcastReq);
    expect(receipt.group_id).toBe(encodedGroupId);
    expect(receipt.leader).toBe('h1');
    expect(receipt.seq).toBe(1);
    expect(receipt.total_followers).toBe(4);
    expect(receipt.delivered).toBe(1);
    expect(receipt.skipped).toBe(2);
    expect(receipt.failed).toBe(1);
    expect(receipt.deliveries.map((f) => f.status)).toEqual([
      'delivered',
      'skipped_paused',
      'skipped_takeover',
      'template_error',
    ]);
    expect(receipt.deliveries[0]?.redacted_summary).toBe('type "••••••••" into @h2:e1');
    expect(receipt.deliveries[0]?.jitter_ms).toBe(12);
    expect(receipt.deliveries[3]?.error).toContain('account_code');
    expect(recordedRequests[3]?.method).toBe('POST');
    expect(recordedRequests[3]?.pathname).toBe(
      `/v1/multicursor/groups/${encodeURIComponent(encodedGroupId)}/broadcast`,
    );
    expect(recordedRequests[3]?.headers['authorization']).toBe(`Bearer ${TEST_TOKEN}`);
    expect(recordedRequests[3]?.body).toEqual(typeBroadcastReq);

    // Exercise remaining SemanticAction discriminated union variants
    const otherActions: SemanticAction[] = [
      { kind: 'click', target: { role: 'button', name: 'Submit' } },
      { kind: 'navigate', url_template: 'https://example.com/{{tenant}}/home' },
      { kind: 'scroll', delta_x: 0, delta_y: 420, target: { selector: '#feed' } },
      { kind: 'key', key: 'Escape' },
    ];
    for (const action of otherActions) {
      const res = await client.broadcastMultiCursor('mc_01', { action });
      expect(res.group_id).toBe('mc_01');
      expect(res.deliveries[0]?.redacted_summary).toBe(`${action.kind} executed`);
    }
    expect(recordedRequests).toHaveLength(8);
  });

  test('Phase 6 Enclave Proxy & Daemon Shutdown: startEnclaveProxy, getEnclaveProxyStatus, stopEnclaveProxy, shutdownDaemon', async () => {
    const client = new SahasraClient({ baseUrl, bearerToken: TEST_TOKEN });
    const encodedEnclave = 'finance/prod eu?strict=1';

    // startEnclaveProxy with default omitted body -> sends `{}`
    const defaultProxy = await client.startEnclaveProxy('research');
    expect(defaultProxy.enclave).toBe('research');
    expect(defaultProxy.running).toBe(true);
    expect(defaultProxy.listen_addr).toBe('127.0.0.1:18443');
    expect(defaultProxy.fail_closed).toBe(true);
    expect(recordedRequests[0]?.method).toBe('POST');
    expect(recordedRequests[0]?.pathname).toBe('/v1/enclaves/research/proxy/start');
    expect(recordedRequests[0]?.headers['authorization']).toBe(`Bearer ${TEST_TOKEN}`);
    expect(recordedRequests[0]?.body).toEqual({});

    // startEnclaveProxy with URL-encoded enclave name and legacy basic_auth mapped to flat upstream_username/password
    const proxyReq: StartEnclaveProxyRequest = {
      port: 19443,
      upstream_endpoint: 'http://corp-proxy.internal:8080',
      basic_auth: { username: 'svc-enclave', password: 'redacted-password' },
      routing_mode: 'proxy',
      allow_domains: ['api.example.com'],
      deny_domains: ['evil.example'],
    };
    const startedProxy = await client.startEnclaveProxy(encodedEnclave, proxyReq);
    expect(startedProxy.enclave).toBe(encodedEnclave);
    expect(startedProxy.running).toBe(true);
    expect(startedProxy.listen_addr).toBe('127.0.0.1:19443');
    expect(startedProxy.routing_mode).toBe('proxy');
    expect(startedProxy.fail_closed).toBe(true);
    expect(startedProxy.upstream_configured).toBe(true);
    expect(startedProxy.upstream_healthy).toBe(true);
    expect(recordedRequests[1]?.method).toBe('POST');
    expect(recordedRequests[1]?.pathname).toBe(
      `/v1/enclaves/${encodeURIComponent(encodedEnclave)}/proxy/start`,
    );
    expect(recordedRequests[1]?.body).toEqual({
      port: 19443,
      upstream_endpoint: 'http://corp-proxy.internal:8080',
      upstream_username: 'svc-enclave',
      upstream_password: 'redacted-password',
      routing_mode: 'proxy',
      allow_domains: ['api.example.com'],
      deny_domains: ['evil.example'],
    });

    // getEnclaveProxyStatus with URL-encoded enclave name (flat telemetry fields)
    const status = await client.getEnclaveProxyStatus(encodedEnclave);
    expect(status.enclave).toBe(encodedEnclave);
    expect(status.running).toBe(true);
    expect(status.requests_allowed).toBe(14);
    expect(status.requests_blocked).toBe(2);
    expect(status.fail_closed_blocks).toBe(1);
    expect(status.active_tunnels).toBe(3);
    expect(recordedRequests[2]?.method).toBe('GET');
    expect(recordedRequests[2]?.pathname).toBe(
      `/v1/enclaves/${encodeURIComponent(encodedEnclave)}/proxy/status`,
    );

    // stopEnclaveProxy with URL-encoded enclave name
    const stopped = await client.stopEnclaveProxy(encodedEnclave);
    expect(stopped.enclave).toBe(encodedEnclave);
    expect(stopped.running).toBe(false);
    expect(stopped.listen_addr).toBeNull();
    expect(stopped.active_tunnels).toBe(0);
    expect(stopped.fail_closed_blocks).toBe(3);
    expect(recordedRequests[3]?.method).toBe('POST');
    expect(recordedRequests[3]?.pathname).toBe(
      `/v1/enclaves/${encodeURIComponent(encodedEnclave)}/proxy/stop`,
    );
    expect(recordedRequests[3]?.body).toEqual({});

    // shutdownDaemon with default omitted body -> sends `{}`
    const gracefulShutdown = await client.shutdownDaemon();
    expect(gracefulShutdown.shutting_down).toBe(true);
    expect(gracefulShutdown.closed_hands).toBe(2);
    expect(gracefulShutdown.status).toBe('shutting_down');
    expect(gracefulShutdown.force).toBe(false);
    expect(recordedRequests[4]?.method).toBe('POST');
    expect(recordedRequests[4]?.pathname).toBe('/v1/shutdown');
    expect(recordedRequests[4]?.body).toEqual({});

    // shutdownDaemon with explicit `{ force: true, reason }` and per-call options header
    const forcedShutdown = await client.shutdownDaemon(
      { force: true, reason: 'maintenance window', timeout_ms: 5000 },
      { headers: { 'X-Shutdown-By': 'ops-cli' } },
    );
    expect(forcedShutdown.status).toBe('shutting_down');
    expect(forcedShutdown.force).toBe(true);
    expect(forcedShutdown.message).toBe('maintenance window');
    expect(recordedRequests[5]?.method).toBe('POST');
    expect(recordedRequests[5]?.pathname).toBe('/v1/shutdown');
    expect(recordedRequests[5]?.headers['authorization']).toBe(`Bearer ${TEST_TOKEN}`);
    expect(recordedRequests[5]?.headers['x-shutdown-by']).toBe('ops-cli');
    expect(recordedRequests[5]?.body).toEqual({
      force: true,
      reason: 'maintenance window',
      timeout_ms: 5000,
    });
  });

  test('Phase 4–6 error handling: 409 INVALID_STATE_TRANSITION, 403 POLICY_DENIED & NETWORK_BLOCKED, client-side INVALID_CONFIG, and malformed collection PROTOCOL_ERROR', async () => {
    const client = new SahasraClient({ baseUrl, bearerToken: TEST_TOKEN });

    // 1. 409 INVALID_STATE_TRANSITION on hibernateHand
    nextErrorMode = 'invalid_state_409';
    try {
      await client.hibernateHand('h1');
      throw new Error('Expected hibernateHand to reject with 409');
    } catch (err) {
      expect(isSahasraApiError(err)).toBe(true);
      if (isSahasraApiError(err)) {
        expect(err.code).toBe('INVALID_STATE_TRANSITION');
        expect(err.httpStatus).toBe(409);
        expect(err.retryable).toBe(false);
        expect(err.requestId).toBe('req_state_409');
        expect(err.hint).toContain('/resume');
      }
    }

    // 2. 409 INVALID_STATE_TRANSITION on migrateHand
    nextErrorMode = 'invalid_state_409';
    try {
      await client.migrateHand('h1', { target_mode: 'full' });
      throw new Error('Expected migrateHand to reject with 409');
    } catch (err) {
      expect(isSahasraApiError(err)).toBe(true);
      if (isSahasraApiError(err)) {
        expect(err.code).toBe('INVALID_STATE_TRANSITION');
        expect(err.httpStatus).toBe(409);
        expect(err.requestId).toBe('req_state_409');
      }
    }

    // 3. 403 POLICY_DENIED on startEnclaveProxy and approveDagNode
    nextErrorMode = 'policy_denied_403';
    try {
      await client.startEnclaveProxy('personal-bank');
      throw new Error('Expected startEnclaveProxy to reject with 403 POLICY_DENIED');
    } catch (err) {
      expect(isSahasraApiError(err)).toBe(true);
      if (isSahasraApiError(err)) {
        expect(err.code).toBe('POLICY_DENIED');
        expect(err.httpStatus).toBe(403);
        expect(err.requestId).toBe('req_policy_403');
      }
    }

    nextErrorMode = 'policy_denied_403';
    try {
      await client.approveDagNode('dag_01', {
        node_id: 'gate_deploy',
        approved: true,
        reviewer: 'untrusted-bot',
      });
      throw new Error('Expected approveDagNode to reject with 403 POLICY_DENIED');
    } catch (err) {
      expect(isSahasraApiError(err)).toBe(true);
      if (isSahasraApiError(err)) {
        expect(err.code).toBe('POLICY_DENIED');
        expect(err.httpStatus).toBe(403);
        expect(err.requestId).toBe('req_policy_403');
      }
    }

    // 4. 403 NETWORK_BLOCKED on startEnclaveProxy
    nextErrorMode = 'network_blocked_403';
    try {
      await client.startEnclaveProxy('isolated-prod', { fail_closed: true });
      throw new Error('Expected startEnclaveProxy to reject with 403 NETWORK_BLOCKED');
    } catch (err) {
      expect(isSahasraApiError(err)).toBe(true);
      if (isSahasraApiError(err)) {
        expect(err.code).toBe('NETWORK_BLOCKED');
        expect(err.httpStatus).toBe(403);
        expect(err.requestId).toBe('req_net_blocked_403');
        expect(err.details).toEqual({ fail_closed: true, blocked_host: 'denied.example' });
      }
    }

    // 5. Client-side INVALID_CONFIG on empty handId / runId / groupId / enclave (no HTTP calls made)
    const countBeforeEmptyChecks = recordedRequests.length;
    const emptyIdCalls: Array<() => Promise<unknown>> = [
      () => client.hibernateHand(''),
      () => client.migrateHand('', { target_mode: 'full' }),
      () => client.getDagRun(''),
      () =>
        client.approveDagNode('', {
          node_id: 'gate_deploy',
          approved: true,
          reviewer: 'alice',
        }),
      () => client.broadcastMultiCursor('', { action: { kind: 'key', key: 'Enter' } }),
      () => client.startEnclaveProxy(''),
      () => client.stopEnclaveProxy(''),
      () => client.getEnclaveProxyStatus(''),
    ];
    for (const invoke of emptyIdCalls) {
      try {
        await invoke();
        throw new Error('Expected empty identifier to reject client-side');
      } catch (err) {
        expect(isSahasraApiError(err)).toBe(true);
        if (isSahasraApiError(err)) {
          expect(err.code).toBe('INVALID_CONFIG');
          expect(err.httpStatus).toBe(0);
          expect(err.retryable).toBe(false);
        }
      }
    }
    expect(recordedRequests).toHaveLength(countBeforeEmptyChecks);

    // 6. Malformed collection wrappers -> PROTOCOL_ERROR (502)
    listDagRunsMode = 'malformed';
    try {
      await client.listDagRuns();
      throw new Error('Expected malformed listDagRuns wrapper to reject');
    } catch (err) {
      expect(isSahasraApiError(err)).toBe(true);
      if (isSahasraApiError(err)) {
        expect(err.code).toBe('PROTOCOL_ERROR');
        expect(err.httpStatus).toBe(502);
        expect(err.message).toContain('GET /v1/dags/runs');
      }
    }

    listMultiCursorGroupsMode = 'malformed';
    try {
      await client.listMultiCursorGroups();
      throw new Error('Expected malformed listMultiCursorGroups wrapper to reject');
    } catch (err) {
      expect(isSahasraApiError(err)).toBe(true);
      if (isSahasraApiError(err)) {
        expect(err.code).toBe('PROTOCOL_ERROR');
        expect(err.httpStatus).toBe(502);
        expect(err.message).toContain('GET /v1/multicursor/groups');
      }
    }
  });

  test('v0.2.0-mvp subscribeScreencast(): URL/query params, auth headers/token, streaming ScreencastWireFrame messages, and schema guards', async () => {
    const encodedHandId = 'h/stream 02?tab=1';

    // 1. resolveScreencastUrl covers baseUrl, explicit url, socketPath, query params, authTransport, and validation
    const fromBase = resolveScreencastUrl(encodedHandId, {
      baseUrl: 'https://daemon.local:9443/api/',
      fps: 24,
      quality: 70,
      max_width: 1280,
      max_height: 720,
      bearerToken: TEST_TOKEN,
      authTransport: 'query',
    });
    expect(fromBase.protocol).toBe('wss:');
    expect(fromBase.pathname).toBe(`/api/v1/hands/${encodeURIComponent(encodedHandId)}/stream`);
    expect(fromBase.searchParams.get('fps')).toBe('24');
    expect(fromBase.searchParams.get('quality')).toBe('70');
    expect(fromBase.searchParams.get('max_width')).toBe('1280');
    expect(fromBase.searchParams.get('max_height')).toBe('720');
    expect(fromBase.searchParams.get('token')).toBe(TEST_TOKEN);

    const fromSocket = resolveScreencastUrl('h1', {
      socketPath: '/tmp/sahasrad.sock',
      fps: 15,
      quality: 60,
    });
    expect(fromSocket.toString()).toBe('ws://localhost/v1/hands/h1/stream?fps=15&quality=60');

    expect(() => resolveScreencastUrl('   ', { baseUrl })).toThrow(SahasraApiError);
    expect(() => resolveScreencastUrl('h1', { url: 'ftp://127.0.0.1/stream' })).toThrow(
      SahasraApiError,
    );
    expect(() => resolveScreencastUrl('h1', {})).toThrow(SahasraApiError);

    // 2. isScreencastWireFrame & parseScreencastWireFrame validation
    const validFrame = makeScreencastFrame('h1', 1, { format: 'png' });
    expect(isScreencastWireFrame(validFrame)).toBe(true);
    expect(parseScreencastWireFrame(JSON.stringify(validFrame))).toEqual(validFrame);
    expect(isScreencastWireFrame({ ...validFrame, format: 'webp' })).toBe(false);
    expect(isScreencastWireFrame({ ...validFrame, seq: Number.NaN })).toBe(false);
    expect(isScreencastWireFrame({ ...validFrame, width: Number.POSITIVE_INFINITY })).toBe(false);
    expect(isScreencastWireFrame(null)).toBe(false);
    expect(() => parseScreencastWireFrame('{not-json')).toThrow(SahasraApiError);
    expect(() =>
      parseScreencastWireFrame(JSON.stringify({ ...validFrame, format: 'gif' })),
    ).toThrow(SahasraApiError);

    // 3. Live loopback WebSocket streaming with query params, authTransport='both', and custom headers
    const client = new SahasraClient({
      baseUrl,
      bearerToken: TEST_TOKEN,
      headers: { 'X-Client-Default': 'sdk-v02' },
    });
    const received: ScreencastWireFrame[] = [];

    for await (const frame of client.subscribeScreencast(encodedHandId, {
      fps: 24,
      quality: 70,
      max_width: 1280,
      max_height: 720,
      authTransport: 'both',
      headers: { 'X-Stream-Client': 'desk-focus' },
    })) {
      expect(isScreencastWireFrame(frame)).toBe(true);
      received.push(frame);
    }

    expect(received).toHaveLength(3);
    expect(received.map((f) => f.seq)).toEqual([1, 2, 3]);
    expect(received.map((f) => f.format)).toEqual(['jpeg', 'jpeg', 'png']);
    expect(received[0]?.hand_id).toBe(encodedHandId);
    expect(received[0]?.width).toBe(1280);
    expect(received[0]?.height).toBe(720);
    expect(received[0]?.fps_target).toBe(24);
    expect(received[2]?.width).toBe(640);
    expect(received[2]?.height).toBe(360);

    expect(wsObservedStreamRequests).toHaveLength(1);
    const req = wsObservedStreamRequests[0];
    expect(req?.pathname).toBe(`/v1/hands/${encodeURIComponent(encodedHandId)}/stream`);
    expect(req?.handId).toBe(encodedHandId);
    expect(req?.searchParams).toEqual({
      fps: '24',
      quality: '70',
      max_width: '1280',
      max_height: '720',
      token: TEST_TOKEN,
    });
    expect(req?.authHeader).toBe(`Bearer ${TEST_TOKEN}`);
    expect(req?.tokenQuery).toBe(TEST_TOKEN);
    expect(req?.customHeader).toBe('desk-focus');
  });

  test('v0.2.0-mvp subscribeScreencast(): clean AbortSignal, for-await break, pre-aborted signal, malformed frame & 404 upgrade errors', async () => {
    const client = new SahasraClient({ baseUrl, bearerToken: TEST_TOKEN });
    const wsOrigin = baseUrl.replace(/^http/, 'ws');

    // 1. AbortSignal teardown mid-stream
    const ac = new AbortController();
    const abortedFrames: ScreencastWireFrame[] = [];
    for await (const frame of client.subscribeScreencast('h1', {
      url: `${wsOrigin}/v1/hands/h1/stream?mode=stream_until_closed`,
      fps: 24,
      signal: ac.signal,
    })) {
      abortedFrames.push(frame);
      setTimeout(() => ac.abort(), 15);
    }
    expect(abortedFrames).toHaveLength(1);
    expect(abortedFrames[0]?.seq).toBe(1);
    await Bun.sleep(40);
    expect(wsClosedCount).toBeGreaterThanOrEqual(1);

    // 2. Break teardown closes socket cleanly after consuming 2 of 5 frames
    const prevClosed = wsClosedCount;
    const breakFrames: ScreencastWireFrame[] = [];
    for await (const frame of client.subscribeScreencast('h1', {
      url: `${wsOrigin}/v1/hands/h1/stream?mode=multi_for_break`,
      fps: 30,
    })) {
      breakFrames.push(frame);
      if (breakFrames.length === 2) {
        break;
      }
    }
    expect(breakFrames).toHaveLength(2);
    expect(breakFrames.map((f) => f.seq)).toEqual([1, 2]);
    await Bun.sleep(40);
    expect(wsClosedCount).toBeGreaterThan(prevClosed);

    // 3. Pre-aborted signal yields immediately without opening a WebSocket
    const reqCountBeforePreAbort = wsObservedStreamRequests.length;
    const preAborted = new AbortController();
    preAborted.abort();
    const emptyFrames: ScreencastWireFrame[] = [];
    for await (const frame of client.subscribeScreencast('h1', {
      fps: 24,
      signal: preAborted.signal,
    })) {
      emptyFrames.push(frame);
    }
    expect(emptyFrames).toHaveLength(0);
    expect(wsObservedStreamRequests).toHaveLength(reqCountBeforePreAbort);

    // 4. Malformed JSON frame -> PROTOCOL_ERROR (502)
    let caughtJsonErr: unknown = null;
    try {
      for await (const _frame of client.subscribeScreencast('h1', {
        url: `${wsOrigin}/v1/hands/h1/stream?mode=invalid_json`,
      })) {
        // should reject
      }
    } catch (err) {
      caughtJsonErr = err;
    }
    expect(isSahasraApiError(caughtJsonErr)).toBe(true);
    if (isSahasraApiError(caughtJsonErr)) {
      expect(caughtJsonErr.code).toBe('PROTOCOL_ERROR');
      expect(caughtJsonErr.httpStatus).toBe(502);
    }

    // 5. Invalid ScreencastWireFrame schema (format: 'webp') -> PROTOCOL_ERROR (502)
    let caughtSchemaErr: unknown = null;
    try {
      for await (const _frame of client.subscribeScreencast('h1', {
        url: `${wsOrigin}/v1/hands/h1/stream?mode=invalid_schema`,
      })) {
        // should reject
      }
    } catch (err) {
      caughtSchemaErr = err;
    }
    expect(isSahasraApiError(caughtSchemaErr)).toBe(true);
    if (isSahasraApiError(caughtSchemaErr)) {
      expect(caughtSchemaErr.code).toBe('PROTOCOL_ERROR');
      expect(caughtSchemaErr.httpStatus).toBe(502);
    }

    // 6. Server returns HTTP 404 on WS upgrade -> rejects cleanly with SahasraApiError
    nextErrorMode = 'stream_404';
    let caughtUpgradeErr: unknown = null;
    try {
      for await (const _frame of client.subscribeScreencast('h-missing', { fps: 24 })) {
        // should reject
      }
    } catch (err) {
      caughtUpgradeErr = err;
    }
    expect(isSahasraApiError(caughtUpgradeErr)).toBe(true);
    if (isSahasraApiError(caughtUpgradeErr)) {
      expect(caughtUpgradeErr.code).toBe('PROTOCOL_ERROR');
    }

    // 7. Empty handId eagerly rejected with INVALID_CONFIG
    expect(() => client.subscribeScreencast('')).toThrow(SahasraApiError);
    expect(() => subscribeScreencast('', { baseUrl })).toThrow(SahasraApiError);
  });

  test('v0.2.0-mvp sendHandInput(): all pointer (move/down/up/wheel) and key (down/up/char) variants over HTTP + error handling', async () => {
    const client = new SahasraClient({ baseUrl, bearerToken: TEST_TOKEN });
    const encodedHandId = 'h/takeover 01?slot=a';

    const pointerInputs: HumanPointerInputRequest[] = [
      { kind: 'pointer', event: 'move', x: 120.5, y: 240.25, button: 'none' },
      { kind: 'pointer', event: 'down', x: 640, y: 360, button: 'left', click_count: 1 },
      { kind: 'pointer', event: 'up', x: 640, y: 360, button: 'left', click_count: 1 },
      { kind: 'pointer', event: 'wheel', x: 640, y: 360, delta_x: 0, delta_y: -120 },
    ];
    const keyInputs: HumanKeyInputRequest[] = [
      { kind: 'key', event: 'down', key: 'Enter', code: 'Enter', modifiers: 0 },
      { kind: 'key', event: 'up', key: 'Enter', code: 'Enter', modifiers: 0 },
      { kind: 'key', event: 'char', key: 'a', code: 'KeyA', text: 'a', modifiers: 2 },
    ];

    for (const req of pointerInputs) {
      const resp = await client.sendHandInput(encodedHandId, req, {
        headers: { 'X-Input-Source': 'human-mouse' },
      });
      expect(resp.hand_id).toBe(encodedHandId);
      expect(resp.accepted).toBe(true);
      expect(resp.kind).toBe('pointer');
      expect(resp.rtt_ms).toBe(3.2);
    }

    for (const req of keyInputs) {
      const resp = await client.sendHandInput(encodedHandId, req);
      expect(resp.hand_id).toBe(encodedHandId);
      expect(resp.accepted).toBe(true);
      expect(resp.kind).toBe('key');
      expect(resp.rtt_ms).toBe(2.1);
    }

    expect(recordedRequests).toHaveLength(pointerInputs.length + keyInputs.length);
    const expectedPath = `/v1/hands/${encodeURIComponent(encodedHandId)}/input`;
    for (let i = 0; i < pointerInputs.length; i += 1) {
      expect(recordedRequests[i]?.method).toBe('POST');
      expect(recordedRequests[i]?.pathname).toBe(expectedPath);
      expect(recordedRequests[i]?.headers['authorization']).toBe(`Bearer ${TEST_TOKEN}`);
      expect(recordedRequests[i]?.headers['x-input-source']).toBe('human-mouse');
      expect(recordedRequests[i]?.body).toEqual(pointerInputs[i]);
    }
    for (let i = 0; i < keyInputs.length; i += 1) {
      const rec = recordedRequests[pointerInputs.length + i];
      expect(rec?.method).toBe('POST');
      expect(rec?.pathname).toBe(expectedPath);
      expect(rec?.body).toEqual(keyInputs[i]);
    }

    // Empty handId rejected client-side without issuing HTTP request
    const countBeforeEmpty = recordedRequests.length;
    try {
      await client.sendHandInput('', { kind: 'key', event: 'down', key: 'Escape' });
      throw new Error('Expected empty handId to reject');
    } catch (err) {
      expect(isSahasraApiError(err)).toBe(true);
      if (isSahasraApiError(err)) {
        expect(err.code).toBe('INVALID_CONFIG');
        expect(err.httpStatus).toBe(0);
      }
    }
    expect(recordedRequests).toHaveLength(countBeforeEmpty);

    // 404 and malformed envelope error handling
    nextErrorMode = 'not_found_404';
    try {
      await client.sendHandInput('h1', { kind: 'pointer', event: 'move', x: 1, y: 2 });
      throw new Error('Expected 404 from sendHandInput');
    } catch (err) {
      expect(isSahasraApiError(err)).toBe(true);
      if (isSahasraApiError(err)) {
        expect(err.code).toBe('HAND_NOT_FOUND');
        expect(err.httpStatus).toBe(404);
        expect(err.requestId).toBe('req_v02_404');
      }
    }

    nextErrorMode = 'invalid_json_200';
    try {
      await client.sendHandInput('h1', { kind: 'key', event: 'char', key: 'x', text: 'x' });
      throw new Error('Expected PROTOCOL_ERROR on invalid JSON');
    } catch (err) {
      expect(isSahasraApiError(err)).toBe(true);
      if (isSahasraApiError(err)) {
        expect(err.code).toBe('PROTOCOL_ERROR');
      }
    }
  });

  test('v0.2.0-mvp RAM Governor: getGovernorStatus() and enforceGovernor() (default, dry_run, force_target_mb) + error handling', async () => {
    const client = new SahasraClient({ baseUrl, bearerToken: TEST_TOKEN });

    // 1. GET /v1/governor/status
    const status = await client.getGovernorStatus({ headers: { 'X-Probe': 'bg02-status' } });
    expect(status).toEqual({
      watermark: 'warn',
      used_mb: 1720,
      limit_mb: 2048,
      utilization_pct: 83.98,
      overshoot_pct: 0,
      active_hands: 4,
      hibernated_hands: 1,
      recommended_evictions: ['h1', 'h2'],
    });
    expect(recordedRequests[0]?.method).toBe('GET');
    expect(recordedRequests[0]?.pathname).toBe('/v1/governor/status');
    expect(recordedRequests[0]?.headers['authorization']).toBe(`Bearer ${TEST_TOKEN}`);
    expect(recordedRequests[0]?.headers['x-probe']).toBe('bg02-status');

    // 2. POST /v1/governor/enforce with omitted body -> sends `{}`
    const defaultEnforce = await client.enforceGovernor();
    expect(defaultEnforce.dry_run).toBe(false);
    expect(defaultEnforce.watermark_before).toBe('critical');
    expect(defaultEnforce.watermark_after).toBe('normal');
    expect(defaultEnforce.evicted_hands).toEqual(['h1', 'h2']);
    expect(recordedRequests[1]?.method).toBe('POST');
    expect(recordedRequests[1]?.pathname).toBe('/v1/governor/enforce');
    expect(recordedRequests[1]?.body).toEqual({});

    // 3. POST /v1/governor/enforce with `{ dry_run: true }`
    const dryRun = await client.enforceGovernor({ dry_run: true });
    expect(dryRun.dry_run).toBe(true);
    expect(dryRun.watermark_before).toBe('critical');
    expect(dryRun.watermark_after).toBe('critical');
    expect(dryRun.used_mb_before).toBe(2150);
    expect(dryRun.used_mb_after).toBe(2150);
    expect(dryRun.limit_mb).toBe(2048);
    expect(dryRun.overshoot_pct).toBe(4.98);
    expect(dryRun.evicted_hands).toEqual(['h1']);
    expect(dryRun.enforcement_ms).toBe(2.4);
    expect(recordedRequests[2]?.body).toEqual({ dry_run: true });

    // 4. POST /v1/governor/enforce with `{ dry_run: false, force_target_mb: 1024 }`
    const liveEnforce = await client.enforceGovernor(
      { dry_run: false, force_target_mb: 1024 },
      { headers: { 'X-Trigger': 'bg02-evict' } },
    );
    expect(liveEnforce.dry_run).toBe(false);
    expect(liveEnforce.watermark_before).toBe('critical');
    expect(liveEnforce.watermark_after).toBe('normal');
    expect(liveEnforce.used_mb_before).toBe(2150);
    expect(liveEnforce.used_mb_after).toBe(1024);
    expect(liveEnforce.evicted_hands).toEqual(['h1', 'h2']);
    expect(liveEnforce.enforcement_ms).toBe(18.4);
    expect(recordedRequests[3]?.headers['x-trigger']).toBe('bg02-evict');
    expect(recordedRequests[3]?.body).toEqual({ dry_run: false, force_target_mb: 1024 });

    // 5. Error handling: 404 on getGovernorStatus, null_data_200 and invalid_json_200 on enforceGovernor
    nextErrorMode = 'not_found_404';
    try {
      await client.getGovernorStatus();
      throw new Error('Expected 404 from getGovernorStatus');
    } catch (err) {
      expect(isSahasraApiError(err)).toBe(true);
      if (isSahasraApiError(err)) {
        expect(err.code).toBe('HAND_NOT_FOUND');
        expect(err.httpStatus).toBe(404);
        expect(err.requestId).toBe('req_v02_404');
      }
    }

    nextErrorMode = 'null_data_200';
    try {
      await client.enforceGovernor({ dry_run: true });
      throw new Error('Expected PROTOCOL_ERROR on null data envelope');
    } catch (err) {
      expect(isSahasraApiError(err)).toBe(true);
      if (isSahasraApiError(err)) {
        expect(err.code).toBe('PROTOCOL_ERROR');
        expect(err.requestId).toBe('req_null_data');
      }
    }

    nextErrorMode = 'invalid_json_200';
    try {
      await client.getGovernorStatus();
      throw new Error('Expected PROTOCOL_ERROR on invalid JSON');
    } catch (err) {
      expect(isSahasraApiError(err)).toBe(true);
      if (isSahasraApiError(err)) {
        expect(err.code).toBe('PROTOCOL_ERROR');
        expect(err.requestId).toBe('req_bad_json');
      }
    }
  });

  test('Phase 4–6 additions: resumeDagRun, getEngineMatrix, getEnclaveIsolation, exportAudit (+ path/query encoding)', async () => {
    const client = new SahasraClient({ baseUrl, bearerToken: TEST_TOKEN });

    // 1. resumeDagRun: default empty body `{}` & URL-encoded runId
    const encodedRunId = 'dag/2026 release#1';
    const resumedDefault = await client.resumeDagRun(encodedRunId);
    expect(resumedDefault.run_id).toBe(encodedRunId);
    expect(resumedDefault.workflow_name).toBe('release-audit');
    expect(resumedDefault.state).toBe('completed');
    expect(resumedDefault.total_nodes).toBe(3);
    expect(resumedDefault.completed_nodes).toBe(3);
    expect(resumedDefault.executed_waves).toEqual([['fetch_docs'], ['gate_deploy'], ['deploy_cli']]);
    expect(resumedDefault.nodes).toHaveLength(3);
    expect(resumedDefault.nodes[0]?.hand_id).toBe('dag-h1');
    expect(resumedDefault.checkpoint.run_id).toBe(encodedRunId);
    expect(recordedRequests[0]?.method).toBe('POST');
    expect(recordedRequests[0]?.pathname).toBe(
      `/v1/dags/runs/${encodeURIComponent(encodedRunId)}/resume`,
    );
    expect(recordedRequests[0]?.body).toEqual({});

    // resumeDagRun with explicit concurrency + per-call headers
    const resumedExplicit = await client.resumeDagRun(
      'dag_02',
      { concurrency: 1 },
      { headers: { 'X-Caller': 'dag-resumer' } },
    );
    expect(resumedExplicit.run_id).toBe('dag_02');
    expect(resumedExplicit.state).toBe('running');
    expect(resumedExplicit.completed_nodes).toBe(2);
    expect(recordedRequests[1]?.pathname).toBe('/v1/dags/runs/dag_02/resume');
    expect(recordedRequests[1]?.body).toEqual({ concurrency: 1 });
    expect(recordedRequests[1]?.headers['x-caller']).toBe('dag-resumer');

    // 2. getEngineMatrix: GET /v1/engines
    const matrix = await client.getEngineMatrix();
    expect(matrix.host_os).toBe('macos');
    expect(matrix.host_arch).toBe('aarch64');
    expect(matrix.default_full_engine).toBe('chromium');
    expect(matrix.default_eco_engine).toBe('native_http_eco');
    expect(matrix.entries).toHaveLength(3);
    expect(matrix.entries[0]?.built_in).toBe(true);
    expect(matrix.entries[0]?.engine).toBeNull();
    expect(matrix.entries[1]?.supports_zero_restart_takeover).toBe(true);
    expect(matrix.entries[2]?.byob_agpl_external).toBe(true);
    expect(recordedRequests[2]?.method).toBe('GET');
    expect(recordedRequests[2]?.pathname).toBe('/v1/engines');

    // 3. getEnclaveIsolation: GET /v1/enclaves/{name}/isolation with URL encoding
    const encodedEnclave = 'team/prod ops';
    const isolation = await client.getEnclaveIsolation(encodedEnclave);
    expect(isolation.enclave).toBe(encodedEnclave);
    expect(isolation.isolation_level).toBe('l2');
    expect(isolation.host_capabilities.backend).toBe('mac_os_network_extension');
    expect(isolation.host_capabilities.kernel_enforcement_ready).toBe(false);
    expect(isolation.host_capabilities.container_runtime_available).toBe('orb');
    expect(isolation.preflight.host_isolation.l3_linux.status).toBe('unsupported');
    expect(isolation.preflight.host_isolation.l3_container.status).toBe('conditional');
    expect(isolation.preflight.items.map((item) => item.status)).toEqual(['pass', 'warn']);
    expect(isolation.l3_plan.macos_advisory.network_extension_class).toBe('NEFilterDataProvider');
    expect(isolation.l3_plan.macos_advisory.requires_apple_entitlement).toBe(true);
    expect(isolation.l3_plan.macos_advisory.leak_check_assertions).toHaveLength(1);
    expect(isolation.l3_plan.windows_wfp_advisory).toBeNull();
    expect(recordedRequests[3]?.method).toBe('GET');
    expect(recordedRequests[3]?.pathname).toBe(
      `/v1/enclaves/${encodeURIComponent(encodedEnclave)}/isolation`,
    );

    // 4. exportAudit: default (no query), jsonl + enclave + limit, and csv
    const exportedDefault = await client.exportAudit();
    expect(exportedDefault.format).toBe('jsonl');
    expect(exportedDefault.chain_valid).toBe(true);
    expect(exportedDefault.head_hash).toHaveLength(64);
    expect(recordedRequests[4]?.method).toBe('GET');
    expect(recordedRequests[4]?.pathname).toBe('/v1/audit/export');
    expect(recordedRequests[4]?.searchParams).toEqual({});

    const exportedCsv = await client.exportAudit({
      format: 'csv',
      enclave: 'team/prod ops',
      limit: 25,
    });
    expect(exportedCsv.format).toBe('csv');
    expect(exportedCsv.count).toBe(25);
    expect(exportedCsv.content.startsWith('seq,timestamp,')).toBe(true);
    expect(recordedRequests[5]?.pathname).toBe('/v1/audit/export');
    expect(recordedRequests[5]?.searchParams).toEqual({
      format: 'csv',
      enclave: 'team/prod ops',
      limit: '25',
    });
  });

  test('Phase 7 multi-kind Hands: invokeApiHand (REST & GraphQL), callMcpHand, runDesktopAction (all 6 DesktopAction variants)', async () => {
    const client = new SahasraClient({ baseUrl, bearerToken: TEST_TOKEN });

    // 1. invokeApiHand — REST POST
    const restResp = await client.invokeApiHand({
      enclave: 'api-ops',
      hand_id: 'api-rest-1',
      request: {
        method: 'POST',
        url: 'http://127.0.0.1:9000/v1/items',
        headers: { 'X-Idempotency-Key': 'idem-1' },
        body: { sku: 'SH-100', qty: 2 },
        timeout_ms: 5000,
        max_response_bytes: 65536,
      },
    });
    expect(restResp.hand_id).toBe('api-rest-1');
    expect(restResp.enclave).toBe('api-ops');
    expect(restResp.method).toBe('POST');
    expect(restResp.status_code).toBe(200);
    expect(restResp.truncated).toBe(false);
    expect(restResp.body_json).toEqual({ ok: true, echo: { sku: 'SH-100', qty: 2 } });
    expect(recordedRequests[0]?.method).toBe('POST');
    expect(recordedRequests[0]?.pathname).toBe('/v1/hands/api/invoke');

    // invokeApiHand — GraphQL query + variables
    const gqlResp = await client.invokeApiHand({
      enclave: 'api-ops',
      request: {
        method: 'POST',
        url: 'http://127.0.0.1:9000/graphql',
        graphql_query: 'query Viewer($includeRole: Boolean!) { viewer { login } }',
        graphql_variables: { includeRole: true },
      },
    });
    expect(gqlResp.body_json).toEqual({ data: { viewer: { login: 'sahasra-bot' } } });
    expect(recordedRequests[1]?.body).toEqual({
      enclave: 'api-ops',
      request: {
        method: 'POST',
        url: 'http://127.0.0.1:9000/graphql',
        graphql_query: 'query Viewer($includeRole: Boolean!) { viewer { login } }',
        graphql_variables: { includeRole: true },
      },
    });

    // 2. callMcpHand — mock mode & stdio mode + application-level is_error
    const mcpMock = await client.callMcpHand({
      enclave: 'research',
      hand_id: 'mcp-mock-1',
      allowed_tools: ['search_docs'],
      mock: true,
      tool_name: 'search_docs',
      arguments: { query: 'L3 isolation' },
    });
    expect(mcpMock.hand_id).toBe('mcp-mock-1');
    expect(mcpMock.tool_name).toBe('search_docs');
    expect(mcpMock.is_error).toBe(false);
    expect(mcpMock.content).toEqual([{ type: 'text', text: 'ran search_docs' }]);
    expect(recordedRequests[2]?.method).toBe('POST');
    expect(recordedRequests[2]?.pathname).toBe('/v1/hands/mcp/call');

    const mcpStdioErr = await client.callMcpHand({
      enclave: 'research',
      server_command: 'npx',
      server_args: ['-y', '@example/mcp-server'],
      allowed_tools: ['failing_tool'],
      mock: false,
      tool_name: 'failing_tool',
      arguments: {},
    });
    expect(mcpStdioErr.tool_name).toBe('failing_tool');
    expect(mcpStdioErr.is_error).toBe(true);
    expect(recordedRequests[3]?.body).toEqual({
      enclave: 'research',
      server_command: 'npx',
      server_args: ['-y', '@example/mcp-server'],
      allowed_tools: ['failing_tool'],
      mock: false,
      tool_name: 'failing_tool',
      arguments: {},
    });

    // 3. runDesktopAction — exercise ALL 6 DesktopAction discriminated union variants
    const desktopActions: DesktopAction[] = [
      { kind: 'list_windows' },
      { kind: 'focus_window', app_name: 'Notes' },
      { kind: 'click', x: 320, y: 240, button: 'left' },
      { kind: 'type_text', text: 'Approved for GA' },
      { kind: 'press_key', key: 's', modifiers: ['Meta'] },
      { kind: 'read_accessibility_tree', app_name: 'Notes', max_depth: 4 },
    ];

    for (const action of desktopActions) {
      const res = await client.runDesktopAction({
        enclave: 'supervised-ops',
        hand_id: 'desk-1',
        approved: true,
        use_mock: true,
        action,
      });
      expect(res.hand_id).toBe('desk-1');
      expect(res.action_kind).toBe(action.kind);
      expect(res.ok).toBe(true);
      if (action.kind === 'list_windows') {
        expect(res.windows).toHaveLength(1);
        expect(res.windows[0]?.bounds).toEqual({ x: 100, y: 80, width: 960, height: 640 });
      }
    }

    const desktopRequests = recordedRequests.slice(4);
    expect(desktopRequests).toHaveLength(6);
    for (let i = 0; i < desktopActions.length; i += 1) {
      expect(desktopRequests[i]?.method).toBe('POST');
      expect(desktopRequests[i]?.pathname).toBe('/v1/hands/desktop/action');
      expect(desktopRequests[i]?.body).toEqual({
        enclave: 'supervised-ops',
        hand_id: 'desk-1',
        approved: true,
        use_mock: true,
        action: desktopActions[i],
      });
    }
  });

  test('Phase 7 Commercial Licensing, Team RBAC & Cloud Hybrid Fleet endpoints over HTTP', async () => {
    const client = new SahasraClient({ baseUrl, bearerToken: TEST_TOKEN });

    // 1. activateLicense & verifyLicense (valid + invalid)
    const activated = await client.activateLicense({
      license_key: 'SAHASRA-LIC-V1.TEAM.PAYLOAD.SIG',
    });
    expect(activated.valid).toBe(true);
    expect(activated.edition).toBe('team');
    expect(activated.license_id).toBe('lic_team_01');
    expect(activated.seats).toBe(10);
    expect(recordedRequests[0]?.method).toBe('POST');
    expect(recordedRequests[0]?.pathname).toBe('/v1/license/activate');
    expect(recordedRequests[0]?.body).toEqual({
      license_key: 'SAHASRA-LIC-V1.TEAM.PAYLOAD.SIG',
    });

    const verifiedValid = await client.verifyLicense({
      license_key: 'SAHASRA-LIC-V1.TEAM.PAYLOAD.SIG',
    });
    expect(verifiedValid.valid).toBe(true);
    expect(verifiedValid.edition).toBe('team');
    expect(verifiedValid.enabled_features).toContain('rbac_isolation');
    expect(verifiedValid.error).toBeNull();
    expect(recordedRequests[1]?.method).toBe('POST');
    expect(recordedRequests[1]?.pathname).toBe('/v1/license/verify');

    const verifiedInvalid = await client.verifyLicense({ license_key: 'INVALID-KEY' });
    expect(verifiedInvalid.valid).toBe(false);
    expect(verifiedInvalid.edition).toBeNull();
    expect(verifiedInvalid.error).toBe('malformed license envelope');

    // 2. getRbacStatus & mintRbacToken (with TTL and without TTL)
    const rbacStatus = await client.getRbacStatus();
    expect(rbacStatus).toEqual({
      enabled: true,
      mode: 'bearer_rbac',
      token_count: 3,
      current_principal: 'alice@example.com',
      current_roles: ['admin'],
    });
    expect(recordedRequests[3]?.method).toBe('GET');
    expect(recordedRequests[3]?.pathname).toBe('/v1/rbac/status');

    const minted = await client.mintRbacToken({
      principal: 'ci-runner@example.com',
      role: 'operator',
      allowed_enclaves: ['default', 'supervised-ops'],
      ttl_secs: 604800,
    });
    expect(minted.token_id).toBe('tok_01JEV9MINT');
    expect(minted.principal).toBe('ci-runner@example.com');
    expect(minted.role).toBe('operator');
    expect(minted.expires_at).toBe('2026-12-09T14:40:00.000Z');
    expect(recordedRequests[4]?.method).toBe('POST');
    expect(recordedRequests[4]?.pathname).toBe('/v1/rbac/tokens');
    expect(recordedRequests[4]?.body).toEqual({
      principal: 'ci-runner@example.com',
      role: 'operator',
      allowed_enclaves: ['default', 'supervised-ops'],
      ttl_secs: 604800,
    });

    const mintedNoExpiry = await client.mintRbacToken({
      principal: 'auditor@example.com',
      role: 'viewer',
      ttl_secs: null,
    });
    expect(mintedNoExpiry.role).toBe('viewer');
    expect(mintedNoExpiry.expires_at).toBeNull();

    // 3. Fleet: getFleetSnapshot, registerFleetNode, removeFleetNode (URL-encoded), planFleetPlacement
    const snapshot = await client.getFleetSnapshot();
    expect(snapshot.overflow_mode).toBe('cloud_on_pressure');
    expect(snapshot.total_nodes).toBe(2);
    expect(snapshot.healthy_nodes).toBe(1);
    expect(snapshot.nodes[0]?.node_id).toBe('node-us-east-1');
    expect(recordedRequests[6]?.method).toBe('GET');
    expect(recordedRequests[6]?.pathname).toBe('/v1/fleet/nodes');

    const registered = await client.registerFleetNode({
      node_id: 'node-ap-south-1',
      region: 'ap-south-1',
      endpoint_url: 'https://node-ap-south-1.fleet.sahasra.internal:8443',
      total_ram_mb: 32768,
      used_ram_mb: 1024,
      active_hands: 1,
      max_hands: 64,
      supported_engines: ['chromium', 'obscura'],
      health: 'healthy',
      labels: { env: 'prod' },
    });
    expect(registered.node_id).toBe('node-ap-south-1');
    expect(registered.region).toBe('ap-south-1');
    expect(registered.total_ram_mb).toBe(32768);
    expect(registered.supported_engines).toEqual(['chromium', 'obscura']);
    expect(recordedRequests[7]?.method).toBe('POST');
    expect(recordedRequests[7]?.pathname).toBe('/v1/fleet/nodes');

    const encodedNodeId = 'pool/us-east 1#a';
    const removed = await client.removeFleetNode(encodedNodeId);
    expect(removed).toEqual({ removed: true, node_id: encodedNodeId });
    expect(recordedRequests[8]?.method).toBe('DELETE');
    expect(recordedRequests[8]?.pathname).toBe(
      `/v1/fleet/nodes/${encodeURIComponent(encodedNodeId)}`,
    );

    const cloudPlan = await client.planFleetPlacement({
      enclave: 'default',
      estimated_ram_mb: 512,
      mode: 'cloud_on_pressure',
      preferred_region: 'eu-west-1',
    });
    expect(cloudPlan.target).toBe('cloud');
    expect(cloudPlan.selected_node_id).toBe('node-eu-west-1');
    expect(recordedRequests[9]?.method).toBe('POST');
    expect(recordedRequests[9]?.pathname).toBe('/v1/fleet/plan');

    const localPlan = await client.planFleetPlacement({
      estimated_ram_mb: 128,
      mode: 'local_only',
      preferred_region: null,
    });
    expect(localPlan.target).toBe('local');
    expect(localPlan.selected_node_id).toBeNull();
    expect(localPlan.selected_endpoint).toBeNull();
  });

  test('Phase 4–7 client-side empty-segment validation and API error propagation across new endpoints', async () => {
    const client = new SahasraClient({ baseUrl, bearerToken: TEST_TOKEN });

    // Empty path segments rejected client-side without hitting network
    for (const invoke of [
      () => client.resumeDagRun(''),
      () => client.getEnclaveIsolation(''),
      () => client.removeFleetNode(''),
    ]) {
      try {
        await invoke();
        throw new Error('Expected empty path segment to throw INVALID_CONFIG');
      } catch (err) {
        expect(isSahasraApiError(err)).toBe(true);
        if (isSahasraApiError(err)) {
          expect(err.code).toBe('INVALID_CONFIG');
          expect(err.httpStatus).toBe(0);
          expect(err.retryable).toBe(false);
        }
      }
    }
    expect(recordedRequests).toHaveLength(0);

    // 409 INVALID_STATE_TRANSITION on resumeDagRun
    nextErrorMode = 'invalid_state_409';
    try {
      await client.resumeDagRun('dag_01');
      throw new Error('Expected 409 INVALID_STATE_TRANSITION');
    } catch (err) {
      expect(isSahasraApiError(err)).toBe(true);
      if (isSahasraApiError(err)) {
        expect(err.code).toBe('INVALID_STATE_TRANSITION');
        expect(err.httpStatus).toBe(409);
      }
    }

    // 403 NETWORK_BLOCKED on invokeApiHand
    nextErrorMode = 'network_blocked_403';
    try {
      await client.invokeApiHand({
        enclave: 'strict',
        request: { method: 'GET', url: 'https://blocked.invalid' },
      });
      throw new Error('Expected 403 NETWORK_BLOCKED');
    } catch (err) {
      expect(isSahasraApiError(err)).toBe(true);
      if (isSahasraApiError(err)) {
        expect(err.code).toBe('NETWORK_BLOCKED');
        expect(err.httpStatus).toBe(403);
      }
    }

    // 403 POLICY_DENIED on runDesktopAction & callMcpHand
    nextErrorMode = 'policy_denied_403';
    try {
      await client.runDesktopAction({
        enclave: 'human-only',
        action: { kind: 'click', x: 10, y: 10, button: 'left' },
      });
      throw new Error('Expected 403 POLICY_DENIED');
    } catch (err) {
      expect(isSahasraApiError(err)).toBe(true);
      if (isSahasraApiError(err)) {
        expect(err.code).toBe('POLICY_DENIED');
        expect(err.httpStatus).toBe(403);
      }
    }

    // 401 INVALID_LICENSE on activateLicense
    nextErrorMode = 'invalid_license_401';
    try {
      await client.activateLicense({ license_key: 'BAD-SIG' });
      throw new Error('Expected 401 INVALID_LICENSE');
    } catch (err) {
      expect(isSahasraApiError(err)).toBe(true);
      if (isSahasraApiError(err)) {
        expect(err.code).toBe('INVALID_LICENSE');
        expect(err.httpStatus).toBe(401);
        expect(err.requestId).toBe('req_p7_401');
      }
    }

    // 402 LICENSE_REQUIRED on planFleetPlacement & mintRbacToken
    nextErrorMode = 'license_required_402';
    try {
      await client.planFleetPlacement({ estimated_ram_mb: 512 });
      throw new Error('Expected 402 LICENSE_REQUIRED');
    } catch (err) {
      expect(isSahasraApiError(err)).toBe(true);
      if (isSahasraApiError(err)) {
        expect(err.code).toBe('LICENSE_REQUIRED');
        expect(err.httpStatus).toBe(402);
        expect(err.requestId).toBe('req_p7_402');
      }
    }

    // 404 HAND_NOT_FOUND on removeFleetNode & getEnclaveIsolation
    nextErrorMode = 'not_found_404';
    try {
      await client.removeFleetNode('missing-node');
      throw new Error('Expected 404 HAND_NOT_FOUND');
    } catch (err) {
      expect(isSahasraApiError(err)).toBe(true);
      if (isSahasraApiError(err)) {
        expect(err.code).toBe('HAND_NOT_FOUND');
        expect(err.httpStatus).toBe(404);
      }
    }

    // Malformed JSON PROTOCOL_ERROR on getEngineMatrix
    nextErrorMode = 'invalid_json_200';
    try {
      await client.getEngineMatrix();
      throw new Error('Expected PROTOCOL_ERROR');
    } catch (err) {
      expect(isSahasraApiError(err)).toBe(true);
      if (isSahasraApiError(err)) {
        expect(err.code).toBe('PROTOCOL_ERROR');
      }
    }
  });
});

describe('Sahasra TypeScript SDK — Genuine Unix Domain Socket (UDS) Transport', () => {
  let tmpDir: string;
  let tmpSockPath: string;
  let udsServer: Bun.Server<unknown>;
  let udsObservedRequests: Array<{
    method: string;
    pathname: string;
    searchParams: Record<string, string>;
    auth: string | null;
    body?: unknown;
  }> = [];

  beforeAll(() => {
    tmpDir = mkdtempSync(join(tmpdir(), 'sahasra-uds-'));
    tmpSockPath = join(tmpDir, 's.sock');

    udsServer = Bun.serve({
      unix: tmpSockPath,
      async fetch(req) {
        const url = new URL(req.url);
        let parsedBody: unknown = undefined;
        if (req.method !== 'GET' && req.method !== 'HEAD' && req.method !== 'DELETE') {
          const raw = await req.text();
          if (raw.length > 0) {
            parsedBody = JSON.parse(raw) as unknown;
          }
        }

        const searchParams: Record<string, string> = {};
        url.searchParams.forEach((value, key) => {
          searchParams[key] = value;
        });

        udsObservedRequests.push({
          method: req.method,
          pathname: url.pathname,
          searchParams,
          auth: req.headers.get('authorization'),
          body: parsedBody,
        });

        if (req.method === 'GET' && url.pathname === '/v1/health') {
          return jsonEnvelope(makeHealthResponse(tmpSockPath), 200, undefined, 'req_uds_health');
        }

        if (req.method === 'POST' && url.pathname === '/v1/hands') {
          const body = parsedBody as { name: string; enclave?: string; url?: string | null };
          return jsonEnvelope(
            makeHandSummary({
              hand_id: 'h-uds-1',
              name: body.name,
              enclave: body.enclave ?? 'default',
              url: body.url ?? 'about:blank',
            }),
            201,
            undefined,
            'req_uds_create',
          );
        }

        if (req.method === 'POST' && url.pathname === '/v1/hands/h-uds-1/snapshot') {
          const body = (parsedBody ?? {}) as { mode?: 'full' | 'diff' };
          return jsonEnvelope(
            makeSnapshotResponse({
              hand_id: 'h-uds-1',
              mode: body.mode ?? 'full',
              rev: 2,
            }),
            200,
            undefined,
            'req_uds_snap',
          );
        }

        if (
          req.method === 'POST' &&
          url.pathname.startsWith('/v1/hands/') &&
          url.pathname.endsWith('/hibernate')
        ) {
          const handId = decodeURIComponent(
            url.pathname.slice('/v1/hands/'.length, -'/hibernate'.length),
          );
          return jsonEnvelope(
            makeHibernateHandResponse(handId),
            200,
            undefined,
            'req_uds_hibernate',
          );
        }

        if (
          req.method === 'POST' &&
          url.pathname.startsWith('/v1/hands/') &&
          url.pathname.endsWith('/migrate')
        ) {
          const handId = decodeURIComponent(
            url.pathname.slice('/v1/hands/'.length, -'/migrate'.length),
          );
          const migBody = parsedBody as MigrateHandRequest;
          return jsonEnvelope(
            makeMigrationReport(handId, {
              target_mode: migBody.target_mode,
              target_engine: migBody.target_engine ?? 'chromium',
            }),
            200,
            undefined,
            'req_uds_migrate',
          );
        }

        if (req.method === 'POST' && url.pathname === '/v1/dags/runs') {
          const dagReq = parsedBody as StartDagRunRequest;
          const wfName = dagReq.name ?? dagReq.workflow_name ?? 'uds-dag';
          return jsonEnvelope(
            makeDagRunSummary(dagReq.run_id ?? 'dag_uds_01', {
              workflow_name: wfName,
              state: 'paused_for_approval',
              pending_gates: ['gate_deploy'],
            }),
            201,
            undefined,
            'req_uds_dag',
          );
        }

        if (
          req.method === 'POST' &&
          url.pathname.startsWith('/v1/multicursor/groups/') &&
          url.pathname.endsWith('/broadcast')
        ) {
          const groupId = decodeURIComponent(
            url.pathname.slice('/v1/multicursor/groups/'.length, -'/broadcast'.length),
          );
          return jsonEnvelope(
            makeBroadcastReceipt(groupId),
            200,
            undefined,
            'req_uds_broadcast',
          );
        }

        if (
          req.method === 'POST' &&
          url.pathname.startsWith('/v1/enclaves/') &&
          url.pathname.endsWith('/proxy/start')
        ) {
          const enclave = decodeURIComponent(
            url.pathname.slice('/v1/enclaves/'.length, -'/proxy/start'.length),
          );
          const proxyReq = (parsedBody ?? {}) as StartEnclaveProxyRequest;
          const port = proxyReq.port ?? 18443;
          return jsonEnvelope(
            makeEnclaveProxyStatus(enclave, {
              running: true,
              listen_addr: `127.0.0.1:${port}`,
            }),
            200,
            undefined,
            'req_uds_proxy_start',
          );
        }

        if (
          req.method === 'GET' &&
          url.pathname.startsWith('/v1/enclaves/') &&
          url.pathname.endsWith('/proxy/status')
        ) {
          const enclave = decodeURIComponent(
            url.pathname.slice('/v1/enclaves/'.length, -'/proxy/status'.length),
          );
          return jsonEnvelope(
            makeEnclaveProxyStatus(enclave),
            200,
            undefined,
            'req_uds_proxy_status',
          );
        }

        if (
          req.method === 'POST' &&
          url.pathname.startsWith('/v1/enclaves/') &&
          url.pathname.endsWith('/proxy/stop')
        ) {
          const enclave = decodeURIComponent(
            url.pathname.slice('/v1/enclaves/'.length, -'/proxy/stop'.length),
          );
          return jsonEnvelope(
            makeEnclaveProxyStatus(enclave, {
              running: false,
              listen_addr: null,
              active_tunnels: 0,
            }),
            200,
            undefined,
            'req_uds_proxy_stop',
          );
        }

        if (req.method === 'POST' && url.pathname === '/v1/shutdown') {
          const shutdownReq = (parsedBody ?? {}) as ShutdownDaemonRequest;
          return jsonEnvelope(
            makeShutdownDaemonResponse({
              force: shutdownReq.force ?? false,
              message: shutdownReq.reason ?? 'uds shutdown initiated',
            }),
            200,
            undefined,
            'req_uds_shutdown',
          );
        }

        if (
          req.method === 'POST' &&
          url.pathname.startsWith('/v1/hands/') &&
          url.pathname.endsWith('/input')
        ) {
          const handId = decodeURIComponent(
            url.pathname.slice('/v1/hands/'.length, -'/input'.length),
          );
          const inputReq = parsedBody as HumanInputRequest;
          return jsonEnvelope(
            makeHumanInputResponse(handId, inputReq.kind, {
              rtt_ms: inputReq.kind === 'pointer' ? 1.8 : 1.4,
            }),
            200,
            undefined,
            'req_uds_input',
          );
        }

        if (req.method === 'GET' && url.pathname === '/v1/governor/status') {
          return jsonEnvelope(
            makeGovernorStatus({
              watermark: 'normal',
              used_mb: 640,
              limit_mb: 2048,
              utilization_pct: 31.25,
              overshoot_pct: 0,
              active_hands: 2,
              hibernated_hands: 0,
              recommended_evictions: [],
            }),
            200,
            undefined,
            'req_uds_gov_status',
          );
        }

        if (req.method === 'POST' && url.pathname === '/v1/governor/enforce') {
          const enforceReq = (parsedBody ?? {}) as RamGovernorEnforceRequest;
          const dryRun = enforceReq.dry_run ?? false;
          const targetMb = enforceReq.force_target_mb ?? 512;
          return jsonEnvelope(
            makeGovernorEnforceResponse({
              dry_run: dryRun,
              watermark_before: 'warn',
              watermark_after: dryRun ? 'warn' : 'normal',
              used_mb_before: 1800,
              used_mb_after: dryRun ? 1800 : Math.min(1800, targetMb),
              overshoot_pct: 0,
              evicted_hands: dryRun ? ['h-uds-1'] : ['h-uds-1', 'h-uds-2'],
              enforcement_ms: dryRun ? 1.5 : 11.2,
            }),
            200,
            undefined,
            'req_uds_gov_enforce',
          );
        }

        // Phase 4–7 locked 15 /v1 endpoints over real UDS
        if (
          req.method === 'POST' &&
          url.pathname.startsWith('/v1/dags/runs/') &&
          url.pathname.endsWith('/resume')
        ) {
          const runId = decodeURIComponent(
            url.pathname.slice('/v1/dags/runs/'.length, -'/resume'.length),
          );
          const resumeReq = (parsedBody ?? {}) as ResumeDagRunRequest;
          return jsonEnvelope(
            makeDagRunSummary(runId, {
              state: resumeReq.concurrency === 2 ? 'completed' : 'running',
            }),
            200,
            undefined,
            'req_uds_dag_resume',
          );
        }

        if (req.method === 'GET' && url.pathname === '/v1/engines') {
          return jsonEnvelope(makeEngineMatrixReport(), 200, undefined, 'req_uds_engines');
        }

        if (
          req.method === 'GET' &&
          url.pathname.startsWith('/v1/enclaves/') &&
          url.pathname.endsWith('/isolation')
        ) {
          const enclave = decodeURIComponent(
            url.pathname.slice('/v1/enclaves/'.length, -'/isolation'.length),
          );
          return jsonEnvelope(
            makeEnclaveIsolationReport(enclave),
            200,
            undefined,
            'req_uds_isolation',
          );
        }

        if (req.method === 'GET' && url.pathname === '/v1/audit/export') {
          const formatParam = url.searchParams.get('format') === 'csv' ? 'csv' : 'jsonl';
          const limitParam = url.searchParams.get('limit');
          const count = limitParam ? Number(limitParam) : 2;
          return jsonEnvelope(
            makeAuditExportResponse(formatParam, {
              count: Number.isFinite(count) ? count : 2,
            }),
            200,
            undefined,
            'req_uds_audit_export',
          );
        }

        if (req.method === 'POST' && url.pathname === '/v1/hands/api/invoke') {
          const invokeReq = parsedBody as InvokeApiHandRequest;
          return jsonEnvelope(
            makeApiResponseResult({
              hand_id: invokeReq.hand_id ?? 'api-uds-1',
              enclave: invokeReq.enclave ?? 'default',
              method: invokeReq.request.method,
              url: invokeReq.request.url,
            }),
            200,
            undefined,
            'req_uds_api_hand',
          );
        }

        if (req.method === 'POST' && url.pathname === '/v1/hands/mcp/call') {
          const mcpReq = parsedBody as CallMcpHandRequest;
          return jsonEnvelope(
            makeMcpToolCallResult({
              hand_id: mcpReq.hand_id ?? 'mcp-uds-1',
              tool_name: mcpReq.tool_name,
            }),
            200,
            undefined,
            'req_uds_mcp_hand',
          );
        }

        if (req.method === 'POST' && url.pathname === '/v1/hands/desktop/action') {
          const deskReq = parsedBody as RunDesktopActionRequest;
          return jsonEnvelope(
            makeDesktopActionResult(deskReq.action.kind, {
              hand_id: deskReq.hand_id ?? 'desk-uds-1',
            }),
            200,
            undefined,
            'req_uds_desktop_hand',
          );
        }

        if (req.method === 'POST' && url.pathname === '/v1/license/activate') {
          const actReq = parsedBody as ActivateLicenseRequest;
          if (actReq.license_key === 'EXPIRED-UDS') {
            return new Response(
              JSON.stringify({
                ok: false,
                data: null,
                error: {
                  code: 'INVALID_LICENSE',
                  message: 'license expired on UDS',
                  retryable: false,
                },
                meta: { request_id: 'req_uds_invalid_lic' },
              }),
              { status: 401, headers: { 'content-type': 'application/json' } },
            );
          }
          return jsonEnvelope(
            { ...makeLicenseResponse(), edition: 'cloud_hybrid' },
            200,
            undefined,
            'req_uds_lic_activate',
          );
        }

        if (req.method === 'POST' && url.pathname === '/v1/license/verify') {
          return jsonEnvelope(
            makeLicenseVerifyResponse({ edition: 'cloud_hybrid' }),
            200,
            undefined,
            'req_uds_lic_verify',
          );
        }

        if (req.method === 'GET' && url.pathname === '/v1/rbac/status') {
          return jsonEnvelope(
            makeRbacStatusResponse({ mode: 'local_uid', enabled: false, token_count: 1 }),
            200,
            undefined,
            'req_uds_rbac_status',
          );
        }

        if (req.method === 'POST' && url.pathname === '/v1/rbac/tokens') {
          const mintReq = parsedBody as MintRbacTokenRequest;
          return jsonEnvelope(
            makeMintTokenResponse({
              principal: mintReq.principal,
              role: mintReq.role,
            }),
            201,
            undefined,
            'req_uds_rbac_mint',
          );
        }

        if (req.method === 'GET' && url.pathname === '/v1/fleet/nodes') {
          return jsonEnvelope(makeFleetSnapshot(), 200, undefined, 'req_uds_fleet_list');
        }

        if (req.method === 'POST' && url.pathname === '/v1/fleet/nodes') {
          const regReq = parsedBody as RegisterFleetNodeRequest;
          return jsonEnvelope(
            makeCloudNodeSpec(regReq.node_id, {
              region: regReq.region,
              endpoint_url: regReq.endpoint_url,
              total_ram_mb: regReq.total_ram_mb,
              max_hands: regReq.max_hands,
            }),
            201,
            undefined,
            'req_uds_fleet_register',
          );
        }

        if (req.method === 'DELETE' && url.pathname.startsWith('/v1/fleet/nodes/')) {
          const nodeId = decodeURIComponent(url.pathname.slice('/v1/fleet/nodes/'.length));
          const removed: RemoveFleetNodeResponse = { removed: true, node_id: nodeId };
          return jsonEnvelope(removed, 200, undefined, 'req_uds_fleet_remove');
        }

        if (req.method === 'POST' && url.pathname === '/v1/fleet/plan') {
          return jsonEnvelope(makeFleetPlacementDecision(), 200, undefined, 'req_uds_fleet_plan');
        }

        const errEnvelope: ApiEnvelope<null> = {
          ok: false,
          data: null,
          error: {
            code: 'HAND_NOT_FOUND',
            message: `hand not found on UDS: ${url.pathname}`,
            hint: 'List active hands via GET /v1/hands.',
            retryable: false,
          },
        };
        return new Response(JSON.stringify(errEnvelope), {
          status: 404,
          headers: {
            'content-type': 'application/json',
            'x-request-id': 'req_uds_404',
          },
        });
      },
    });
  });

  afterAll(() => {
    try {
      udsServer.stop(true);
    } finally {
      rmSync(tmpDir, { recursive: true, force: true });
    }
  });

  beforeEach(() => {
    udsObservedRequests = [];
  });

  test('SahasraClient({ socketPath }) executes health(), createHand(), snapshot(), and error propagation over real UDS', async () => {
    const client = new SahasraClient({
      socketPath: tmpSockPath,
      bearerToken: 'uds-local-token',
    });

    expect(client.socketPath).toBe(tmpSockPath);
    expect(client.baseUrl).toBe('http://localhost');

    const health = await client.health();
    expect(health.status).toBe('ok');
    expect(health.socket_path).toBe(tmpSockPath);

    const created = await client.createHand({
      name: 'uds-smoke',
      enclave: 'local',
      url: 'http://127.0.0.1/docs',
    });
    expect(created.hand_id).toBe('h-uds-1');
    expect(created.name).toBe('uds-smoke');
    expect(created.enclave).toBe('local');

    const snap = await client.snapshot('h-uds-1', { mode: 'full' });
    expect(snap.hand_id).toBe('h-uds-1');
    expect(snap.rev).toBe(2);
    expect(snap.nodes.length).toBeGreaterThan(0);

    // Error propagation over UDS
    try {
      await client.getHand('missing-hand');
      throw new Error('Expected UDS 404 error');
    } catch (err) {
      expect(isSahasraApiError(err)).toBe(true);
      if (isSahasraApiError(err)) {
        expect(err.code).toBe('HAND_NOT_FOUND');
        expect(err.httpStatus).toBe(404);
        expect(err.requestId).toBe('req_uds_404');
        expect(err.hint).toBe('List active hands via GET /v1/hands.');
        expect(err.retryable).toBe(false);
      }
    }

    expect(udsObservedRequests.map((r) => `${r.method} ${r.pathname}`)).toEqual([
      'GET /v1/health',
      'POST /v1/hands',
      'POST /v1/hands/h-uds-1/snapshot',
      'GET /v1/hands/missing-hand',
    ]);
    expect(udsObservedRequests.every((r) => r.auth === 'Bearer uds-local-token')).toBe(true);

    // UDS-only client without baseUrl rejects subscribeEvents with INVALID_CONFIG
    expect(() => client.subscribeEvents()).toThrow(SahasraApiError);
  });

  test('SahasraClient({ socketPath }) executes Phase 4–6 hibernate, migrate, DAG, multi-cursor, enclave proxy, and shutdown over real UDS', async () => {
    const client = new SahasraClient({
      socketPath: tmpSockPath,
      bearerToken: 'uds-phase456-token',
    });

    const hib = await client.hibernateHand('h-uds-1', {
      reason: 'uds_idle',
      save_checkpoint: true,
    });
    expect(hib.hand_id).toBe('h-uds-1');
    expect(hib.state).toBe('hibernated');
    expect(hib.rss_mb).toBe(0);
    expect(hib.pid).toBeUndefined();
    expect(hib.cookies_saved).toBe(3);
    expect(hib.local_storage_keys).toBe(5);
    expect(hib.child_processes).toBe(0);

    const mig = await client.migrateHand('h-uds-1', {
      target_mode: 'full',
      target_engine: 'chromium',
      preserve_cookies: true,
    });
    expect(mig.hand_id).toBe('h-uds-1');
    expect(mig.target_mode).toBe('full');
    expect(mig.migrated).toBe(true);

    const dag = await client.startDagRun({
      name: 'uds-dag',
      run_id: 'dag_uds_01',
      nodes: [
        {
          id: 'gate_1',
          kind: 'approval',
          prompt: 'Proceed?',
        },
      ],
    });
    expect(dag.run_id).toBe('dag_uds_01');
    expect(dag.state).toBe('paused_for_approval');
    expect(dag.pending_gates).toEqual(['gate_deploy']);

    const mc = await client.broadcastMultiCursor('mc-uds', {
      action: { kind: 'key', key: 'Enter' },
    });
    expect(mc.group_id).toBe('mc-uds');
    expect(mc.deliveries).toHaveLength(4);

    const proxyStarted = await client.startEnclaveProxy('uds-enclave', {
      port: 19999,
      routing_mode: 'proxy',
    });
    expect(proxyStarted.enclave).toBe('uds-enclave');
    expect(proxyStarted.running).toBe(true);
    expect(proxyStarted.listen_addr).toBe('127.0.0.1:19999');

    const proxyStatus = await client.getEnclaveProxyStatus('uds-enclave');
    expect(proxyStatus.enclave).toBe('uds-enclave');
    expect(proxyStatus.running).toBe(true);

    const proxyStopped = await client.stopEnclaveProxy('uds-enclave');
    expect(proxyStopped.enclave).toBe('uds-enclave');
    expect(proxyStopped.running).toBe(false);

    const shutdown = await client.shutdownDaemon({
      force: true,
      reason: 'uds_test_complete',
    });
    expect(shutdown.status).toBe('shutting_down');
    expect(shutdown.force).toBe(true);
    expect(shutdown.message).toBe('uds_test_complete');

    expect(udsObservedRequests.map((r) => `${r.method} ${r.pathname}`)).toEqual([
      'POST /v1/hands/h-uds-1/hibernate',
      'POST /v1/hands/h-uds-1/migrate',
      'POST /v1/dags/runs',
      'POST /v1/multicursor/groups/mc-uds/broadcast',
      'POST /v1/enclaves/uds-enclave/proxy/start',
      'GET /v1/enclaves/uds-enclave/proxy/status',
      'POST /v1/enclaves/uds-enclave/proxy/stop',
      'POST /v1/shutdown',
    ]);
    expect(udsObservedRequests.every((r) => r.auth === 'Bearer uds-phase456-token')).toBe(true);
    expect(udsObservedRequests[6]?.body).toEqual({});
    expect(udsObservedRequests[7]?.body).toEqual({
      force: true,
      reason: 'uds_test_complete',
    });
  });

  test('SahasraClient({ socketPath }) executes v0.2.0-mvp sendHandInput, getGovernorStatus, enforceGovernor over real UDS and validates UDS subscribeScreencast behavior', async () => {
    const client = new SahasraClient({
      socketPath: tmpSockPath,
      bearerToken: 'uds-v02-token',
    });

    // 1. sendHandInput (pointer & key) over real UDS
    const pointerRes = await client.sendHandInput('h-uds-1', {
      kind: 'pointer',
      event: 'down',
      x: 320,
      y: 240,
      button: 'left',
      click_count: 1,
    });
    expect(pointerRes).toEqual({
      hand_id: 'h-uds-1',
      accepted: true,
      kind: 'pointer',
      rtt_ms: 1.8,
    });

    const keyRes = await client.sendHandInput('h-uds-1', {
      kind: 'key',
      event: 'char',
      key: 'k',
      code: 'KeyK',
      text: 'k',
    });
    expect(keyRes).toEqual({
      hand_id: 'h-uds-1',
      accepted: true,
      kind: 'key',
      rtt_ms: 1.4,
    });

    // 2. getGovernorStatus & enforceGovernor (dry_run & live force_target_mb) over real UDS
    const govStatus = await client.getGovernorStatus();
    expect(govStatus).toEqual({
      watermark: 'normal',
      used_mb: 640,
      limit_mb: 2048,
      utilization_pct: 31.25,
      overshoot_pct: 0,
      active_hands: 2,
      hibernated_hands: 0,
      recommended_evictions: [],
    });

    const govDryRun = await client.enforceGovernor({ dry_run: true });
    expect(govDryRun.dry_run).toBe(true);
    expect(govDryRun.used_mb_before).toBe(1800);
    expect(govDryRun.used_mb_after).toBe(1800);
    expect(govDryRun.evicted_hands).toEqual(['h-uds-1']);

    const govEnforced = await client.enforceGovernor({
      dry_run: false,
      force_target_mb: 512,
    });
    expect(govEnforced.dry_run).toBe(false);
    expect(govEnforced.watermark_before).toBe('warn');
    expect(govEnforced.watermark_after).toBe('normal');
    expect(govEnforced.used_mb_after).toBe(512);
    expect(govEnforced.evicted_hands).toEqual(['h-uds-1', 'h-uds-2']);
    expect(govEnforced.enforcement_ms).toBe(11.2);

    expect(udsObservedRequests.map((r) => `${r.method} ${r.pathname}`)).toEqual([
      'POST /v1/hands/h-uds-1/input',
      'POST /v1/hands/h-uds-1/input',
      'GET /v1/governor/status',
      'POST /v1/governor/enforce',
      'POST /v1/governor/enforce',
    ]);
    expect(udsObservedRequests.every((r) => r.auth === 'Bearer uds-v02-token')).toBe(true);
    expect(udsObservedRequests[3]?.body).toEqual({ dry_run: true });
    expect(udsObservedRequests[4]?.body).toEqual({ dry_run: false, force_target_mb: 512 });

    // 3. UDS-only subscribeScreencast without webSocketFactory eagerly rejects with INVALID_CONFIG
    try {
      client.subscribeScreencast('h-uds-1', { fps: 24, quality: 70 });
      throw new Error('Expected UDS-only subscribeScreencast without factory to throw');
    } catch (err) {
      expect(isSahasraApiError(err)).toBe(true);
      if (isSahasraApiError(err)) {
        expect(err.code).toBe('INVALID_CONFIG');
        expect(err.httpStatus).toBe(0);
        expect(err.details).toEqual({
          socket_path: tmpSockPath,
          resolved_url: 'ws://localhost/v1/hands/h-uds-1/stream?fps=24&quality=70',
        });
      }
    }

    expect(() => subscribeScreencast('h-uds-1', { socketPath: tmpSockPath })).toThrow(
      SahasraApiError,
    );

    // 4. UDS client with custom webSocketFactory forwards `{ unix: tmpSockPath }` and streams real frames
    const bridgeServer = Bun.serve({
      hostname: '127.0.0.1',
      port: 0,
      fetch(req, srv) {
        if (srv.upgrade(req)) {
          return undefined;
        }
        return new Response('upgrade required', { status: 400 });
      },
      websocket: {
        open(ws) {
          ws.send(JSON.stringify(makeScreencastFrame('h-uds-1', 1, { fps_target: 24 })));
          ws.send(JSON.stringify(makeScreencastFrame('h-uds-1', 2, { format: 'png', fps_target: 24 })));
          ws.close(1000, 'uds_factory_done');
        },
        message() {
          // no-op
        },
      },
    });

    try {
      let observedUrl = '';
      let observedFactoryOpts: WebSocketFactoryOptions | undefined;
      const factoryFrames: ScreencastWireFrame[] = [];

      for await (const frame of client.subscribeScreencast('h-uds-1', {
        fps: 24,
        quality: 70,
        max_width: 800,
        max_height: 600,
        webSocketFactory: (url, opts) => {
          observedUrl = url;
          observedFactoryOpts = opts;
          return new WebSocket(`ws://127.0.0.1:${bridgeServer.port}`);
        },
      })) {
        factoryFrames.push(frame);
      }

      expect(observedUrl).toBe(
        'ws://localhost/v1/hands/h-uds-1/stream?fps=24&quality=70&max_width=800&max_height=600',
      );
      expect(observedFactoryOpts).toEqual({
        unix: tmpSockPath,
        headers: { Authorization: 'Bearer uds-v02-token' },
      });
      expect(factoryFrames).toHaveLength(2);
      expect(factoryFrames.map((f) => f.seq)).toEqual([1, 2]);
      expect(factoryFrames[1]?.format).toBe('png');
    } finally {
      bridgeServer.stop(true);
    }
  });

  test('SahasraClient({ socketPath }) executes ALL 15 Phase 4–7 endpoints over real UDS (+ path/query encoding, validation & error propagation)', async () => {
    const client = new SahasraClient({
      socketPath: tmpSockPath,
      bearerToken: 'uds-phase7-token',
    });

    // Empty-segment client-side checks reject without hitting UDS
    for (const invoke of [
      () => client.resumeDagRun(''),
      () => client.getEnclaveIsolation(''),
      () => client.removeFleetNode(''),
    ]) {
      try {
        await invoke();
        throw new Error('Expected INVALID_CONFIG on empty segment');
      } catch (err) {
        expect(isSahasraApiError(err)).toBe(true);
        if (isSahasraApiError(err)) {
          expect(err.code).toBe('INVALID_CONFIG');
          expect(err.httpStatus).toBe(0);
        }
      }
    }
    expect(udsObservedRequests).toHaveLength(0);

    // 1. resumeDagRun (encoded runId)
    const runId = 'dag/uds 01';
    const resumed = await client.resumeDagRun(runId, { concurrency: 2 });
    expect(resumed.run_id).toBe(runId);
    expect(resumed.state).toBe('completed');
    expect(resumed.nodes).toHaveLength(3);

    // 2. getEngineMatrix
    const engines = await client.getEngineMatrix();
    expect(engines.default_eco_engine).toBe('native_http_eco');
    expect(engines.entries).toHaveLength(3);

    // 3. getEnclaveIsolation (encoded enclave)
    const enclaveName = 'ops/uds enclave';
    const isolation = await client.getEnclaveIsolation(enclaveName);
    expect(isolation.enclave).toBe(enclaveName);
    expect(isolation.host_capabilities.backend).toBe('mac_os_network_extension');
    expect(isolation.l3_plan.enclave_name).toBe(enclaveName);

    // 4. exportAudit (query encoding)
    const auditExport = await client.exportAudit({
      format: 'csv',
      enclave: enclaveName,
      limit: 10,
    });
    expect(auditExport.format).toBe('csv');
    expect(auditExport.count).toBe(10);
    expect(auditExport.chain_valid).toBe(true);

    // 5. invokeApiHand
    const apiRes = await client.invokeApiHand({
      enclave: 'default',
      hand_id: 'api-uds-1',
      request: { method: 'GET', url: 'http://127.0.0.1:9000/health' },
    });
    expect(apiRes.hand_id).toBe('api-uds-1');
    expect(apiRes.method).toBe('GET');
    expect(apiRes.status_code).toBe(200);

    // 6. callMcpHand
    const mcpRes = await client.callMcpHand({
      enclave: 'default',
      hand_id: 'mcp-uds-1',
      mock: true,
      tool_name: 'search_docs',
      arguments: { q: 'uds' },
    });
    expect(mcpRes.hand_id).toBe('mcp-uds-1');
    expect(mcpRes.tool_name).toBe('search_docs');
    expect(mcpRes.is_error).toBe(false);

    // 7. runDesktopAction
    const deskRes = await client.runDesktopAction({
      enclave: 'supervised-ops',
      hand_id: 'desk-uds-1',
      approved: true,
      use_mock: true,
      action: { kind: 'list_windows' },
    });
    expect(deskRes.hand_id).toBe('desk-uds-1');
    expect(deskRes.action_kind).toBe('list_windows');
    expect(deskRes.windows).toHaveLength(1);

    // 8. activateLicense
    const licActive = await client.activateLicense({
      license_key: 'SAHASRA-LIC-V1.CLOUD.UDS',
    });
    expect(licActive.valid).toBe(true);
    expect(licActive.edition).toBe('cloud_hybrid');

    // 9. verifyLicense
    const licVerified = await client.verifyLicense({
      license_key: 'SAHASRA-LIC-V1.CLOUD.UDS',
    });
    expect(licVerified.valid).toBe(true);
    expect(licVerified.edition).toBe('cloud_hybrid');

    // 10. getRbacStatus
    const rbacStatus = await client.getRbacStatus();
    expect(rbacStatus.mode).toBe('local_uid');
    expect(rbacStatus.token_count).toBe(1);

    // 11. mintRbacToken
    const rbacToken = await client.mintRbacToken({
      principal: 'uds-agent@example.com',
      role: 'admin',
      allowed_enclaves: ['default'],
      ttl_secs: 3600,
    });
    expect(rbacToken.principal).toBe('uds-agent@example.com');
    expect(rbacToken.role).toBe('admin');

    // 12. getFleetSnapshot
    const fleetSnap = await client.getFleetSnapshot();
    expect(fleetSnap.total_nodes).toBe(2);
    expect(fleetSnap.overflow_mode).toBe('cloud_on_pressure');

    // 13. registerFleetNode
    const fleetNode = await client.registerFleetNode({
      node_id: 'uds-node-1',
      region: 'us-west-2',
      endpoint_url: 'https://uds-node-1.fleet.sahasra.internal:8443',
      total_ram_mb: 16384,
      max_hands: 32,
    });
    expect(fleetNode.node_id).toBe('uds-node-1');
    expect(fleetNode.region).toBe('us-west-2');

    // 14. removeFleetNode (encoded nodeId)
    const encodedNodeId = 'pool/uds node#1';
    const removedNode = await client.removeFleetNode(encodedNodeId);
    expect(removedNode).toEqual({ removed: true, node_id: encodedNodeId });

    // 15. planFleetPlacement
    const plan = await client.planFleetPlacement({
      enclave: 'default',
      estimated_ram_mb: 256,
      mode: 'cloud_on_pressure',
      preferred_region: 'us-east-1',
    });
    expect(plan.target).toBe('cloud');
    expect(plan.selected_node_id).toBe('node-us-east-1');

    // Error propagation over real UDS on new endpoint (401 INVALID_LICENSE)
    try {
      await client.activateLicense({ license_key: 'EXPIRED-UDS' });
      throw new Error('Expected UDS 401 INVALID_LICENSE');
    } catch (err) {
      expect(isSahasraApiError(err)).toBe(true);
      if (isSahasraApiError(err)) {
        expect(err.code).toBe('INVALID_LICENSE');
        expect(err.httpStatus).toBe(401);
        expect(err.requestId).toBe('req_uds_invalid_lic');
      }
    }

    expect(udsObservedRequests.map((r) => `${r.method} ${r.pathname}`)).toEqual([
      `POST /v1/dags/runs/${encodeURIComponent(runId)}/resume`,
      'GET /v1/engines',
      `GET /v1/enclaves/${encodeURIComponent(enclaveName)}/isolation`,
      'GET /v1/audit/export',
      'POST /v1/hands/api/invoke',
      'POST /v1/hands/mcp/call',
      'POST /v1/hands/desktop/action',
      'POST /v1/license/activate',
      'POST /v1/license/verify',
      'GET /v1/rbac/status',
      'POST /v1/rbac/tokens',
      'GET /v1/fleet/nodes',
      'POST /v1/fleet/nodes',
      `DELETE /v1/fleet/nodes/${encodeURIComponent(encodedNodeId)}`,
      'POST /v1/fleet/plan',
      'POST /v1/license/activate',
    ]);
    expect(udsObservedRequests.every((r) => r.auth === 'Bearer uds-phase7-token')).toBe(true);
    expect(udsObservedRequests[0]?.body).toEqual({ concurrency: 2 });
    expect(udsObservedRequests[3]?.searchParams).toEqual({
      format: 'csv',
      enclave: enclaveName,
      limit: '10',
    });
  });
});

describe('Wave E Schedule Hybrid Extensions & Zero-Disruption OTA / Hot-Reload (/v1/schedules*, /v1/system/*)', () => {
  interface ObservedSystemReq {
    method: string;
    pathname: string;
    auth: string | null;
    body: unknown;
  }

  let waveEServer: Bun.Server<unknown>;
  let waveEBaseUrl = '';
  let observed: ObservedSystemReq[] = [];

  beforeAll(() => {
    waveEServer = Bun.serve({
      hostname: '127.0.0.1',
      port: 0,
      async fetch(req) {
        const url = new URL(req.url);
        let parsedBody: unknown = undefined;
        if (req.method !== 'GET' && req.method !== 'HEAD') {
          const text = await req.text();
          if (text.trim().length > 0) {
            parsedBody = JSON.parse(text) as unknown;
          }
        }
        observed.push({
          method: req.method,
          pathname: url.pathname,
          auth: req.headers.get('authorization'),
          body: parsedBody,
        });

        const wrap = <T>(data: T, status = 200) =>
          new Response(
            JSON.stringify({
              ok: true,
              data,
              error: null,
              meta: { request_id: 'req_wave_e', daemon_version: '1.0.2' },
            }),
            { status, headers: { 'content-type': 'application/json' } },
          );

        if (req.method === 'POST' && url.pathname === '/v1/schedules') {
          const body = (parsedBody ?? {}) as CreateScheduleRequest;
          const summary: ScheduleTaskSummary = {
            schedule_id: 'sched_hybrid_01',
            name: body.name,
            enclave: body.enclave ?? 'default',
            url: body.url,
            state: 'waiting_human_payment',
            trigger: body.trigger,
            handoff_mode: body.handoff_mode ?? 'wait_for_human_payment',
            hand_id: 'h-pay-01',
            takeover_token: 'tok_pay_01',
            attempts: 3,
            countdown_secs: 0,
            last_title: 'Checkout Ready',
            last_message: 'Hybrid protocol order placed; awaiting human payment',
            error: null,
            notify_desktop: body.notify_desktop ?? true,
            execution_profile: body.execution_profile ?? 'standard_browser',
            clock_offset_ms: body.calibrate_server_clock ? -14.5 : null,
            probe_rtt_ms: 2.1,
            trigger_dispatch_latency_ms: 6.4,
            checkout_url: 'https://shop.example/checkout/pay?order_id=ORD-9001',
            order_id: 'ORD-9001',
            persisted: true,
            created_at: '2026-12-03T08:00:00Z',
            updated_at: '2026-12-03T08:00:01Z',
          };
          return wrap(summary, 201);
        }

        if (req.method === 'GET' && url.pathname === '/v1/system/update/status') {
          const status: OtaStatusResponse = {
            current_version: '1.0.1',
            channel: 'stable',
            state: 'staged',
            target_triple: 'aarch64-apple-darwin',
            latest_version: '1.0.2',
            update_available: true,
            staged_version: '1.0.2',
            staged_path: '/Users/test/.sahasra/ota/staging/v1.0.2',
            staged_sha256: 'a'.repeat(64),
            signature_verified: true,
            rollback_version: '1.0.0',
            rollback_available: true,
            active_hands: 2,
            active_schedules: 1,
            deferred_reason: null,
            last_checked_at: '2026-12-03T08:00:00Z',
            last_error: null,
          };
          return wrap(status);
        }

        if (req.method === 'POST' && url.pathname === '/v1/system/update/check') {
          const body = (parsedBody ?? {}) as OtaCheckRequest;
          const resp: OtaCheckResponse = {
            current_version: '1.0.1',
            latest_version: '1.0.2',
            channel: body.channel ?? 'stable',
            update_available: true,
            target_triple: 'aarch64-apple-darwin',
            artifact_url:
              'https://github.com/EazyLee30/sahasra/releases/download/v1.0.2/sahasra-v1.0.2-darwin-arm64.tar.gz',
            sha256: 'b'.repeat(64),
            signature_b64: 'ZWQyNTUxOS1zaWc=',
            release_notes: 'Turbo scheduler & zero-disruption OTA',
            published_at: '2026-12-03T07:00:00Z',
            checked_at: '2026-12-03T08:00:02Z',
          };
          return wrap(resp);
        }

        if (req.method === 'POST' && url.pathname === '/v1/system/update/stage') {
          const body = (parsedBody ?? {}) as OtaStageRequest;
          if (body.sha256 === 'bad-checksum') {
            return new Response(
              JSON.stringify({
                ok: false,
                data: null,
                error: {
                  code: 'PROTOCOL_ERROR',
                  message: 'SHA-256 verification failed for staged OTA artifact',
                  retryable: false,
                },
                meta: { request_id: 'req_ota_bad_sha' },
              }),
              { status: 422, headers: { 'content-type': 'application/json' } },
            );
          }
          const resp: OtaStageResponse = {
            staged: true,
            version: body.version ?? '1.0.2',
            artifact_path: '/Users/test/.sahasra/ota/staging/sahasra-v1.0.2-darwin-arm64.tar.gz',
            sha256: body.sha256 ?? 'b'.repeat(64),
            sha256_verified: true,
            signature_verified: Boolean(body.signature_b64 && body.public_key_b64),
            bytes_written: 18432000,
            staged_at: '2026-12-03T08:00:05Z',
          };
          return wrap(resp);
        }

        if (req.method === 'POST' && url.pathname === '/v1/system/update/apply') {
          const body = (parsedBody ?? {}) as OtaApplyRequest;
          const deferred = body.defer_while_busy === true && body.force !== true;
          const resp: OtaApplyResponse = {
            applied: !deferred && body.dry_run !== true,
            deferred,
            dry_run: body.dry_run === true,
            previous_version: '1.0.1',
            target_version: '1.0.2',
            active_hands: deferred ? 2 : 0,
            active_schedules: deferred ? 1 : 0,
            checkpoint_saved: !body.dry_run,
            backup_path: '/Users/test/.sahasra/ota/backup/v1.0.1',
            reason: deferred ? 'active_hands_and_schedules' : null,
            message: deferred
              ? 'Update deferred while 2 hands and 1 schedule are active'
              : body.dry_run
                ? 'Dry-run preflight passed'
                : 'Applied v1.0.2 atomically',
          };
          return wrap(resp);
        }

        if (req.method === 'POST' && url.pathname === '/v1/system/update/rollback') {
          const resp: OtaRollbackResponse = {
            rolled_back: true,
            previous_version: '1.0.2',
            restored_version: '1.0.1',
            backup_path: '/Users/test/.sahasra/ota/backup/v1.0.1',
            message: 'Restored v1.0.1 cleanly',
          };
          return wrap(resp);
        }

        if (req.method === 'POST' && url.pathname === '/v1/system/reload') {
          const body = (parsedBody ?? {}) as ConfigReloadRequest;
          const resp: ConfigReloadResponse = {
            reloaded: true,
            config_path: body.config_path ?? '/Users/test/.sahasra/config.toml',
            enclaves_dir: body.enclaves_dir ?? '/Users/test/.sahasra/enclaves',
            enclaves_loaded: 4,
            changed_keys: ['governor.max_ram_mb', 'enclaves.shop.allow_domains'],
            warnings: [],
            reloaded_at: '2026-12-03T08:00:10Z',
          };
          return wrap(resp);
        }

        return new Response(
          JSON.stringify({
            ok: false,
            data: null,
            error: { code: 'PROTOCOL_ERROR', message: `Unhandled ${req.method} ${url.pathname}`, retryable: false },
          }),
          { status: 404, headers: { 'content-type': 'application/json' } },
        );
      },
    });
    waveEBaseUrl = `http://127.0.0.1:${waveEServer.port}`;
  });

  afterAll(() => {
    waveEServer.stop(true);
  });

  beforeEach(() => {
    observed = [];
  });

  test('createSchedule transmits hybrid_protocol payload, server clock calibration, probe/action specs, and parses Wave E telemetry', async () => {
    const client = createSahasraClient({
      baseUrl: waveEBaseUrl,
      bearerToken: 'wave-e-token',
    });

    const profile: ExecutionProfile = 'hybrid_protocol';
    const probe: ProtocolProbeSpec = {
      url: 'https://shop.example/api/stock?sku=DROP-01',
      method: 'GET',
      headers: { Accept: 'application/json' },
      match_json_path: 'data.status',
      match_contains: 'available',
      absent_contains: 'sold_out',
      respect_etag: true,
    };
    const action: ProtocolActionSpec = {
      url: 'https://shop.example/api/order',
      method: 'POST',
      headers: { 'Content-Type': 'application/json' },
      body: '{"sku":"DROP-01","qty":1}',
      extract_checkout_url_json_path: 'data.checkout_url',
      extract_order_id_json_path: 'data.order_id',
      expected_status_min: 200,
      expected_status_max: 299,
    };

    const created = await client.createSchedule({
      name: 'hybrid-drop-watch',
      enclave: 'shop',
      url: 'https://shop.example/item/drop-01',
      trigger: { kind: 'at', run_at: '2026-12-03T10:00:00+08:00', prewarm_secs: 30 },
      handoff_mode: 'wait_for_human_payment',
      notify_desktop: true,
      execution_profile: profile,
      calibrate_server_clock: true,
      protocol_probe: probe,
      protocol_action: action,
    });

    expect(created.schedule_id).toBe('sched_hybrid_01');
    expect(created.execution_profile).toBe('hybrid_protocol');
    expect(created.clock_offset_ms).toBe(-14.5);
    expect(created.probe_rtt_ms).toBe(2.1);
    expect(created.trigger_dispatch_latency_ms).toBe(6.4);
    expect(created.checkout_url).toBe('https://shop.example/checkout/pay?order_id=ORD-9001');
    expect(created.order_id).toBe('ORD-9001');
    expect(created.persisted).toBe(true);
    expect(created.state).toBe('waiting_human_payment');

    expect(observed).toHaveLength(1);
    expect(observed[0]?.method).toBe('POST');
    expect(observed[0]?.pathname).toBe('/v1/schedules');
    expect(observed[0]?.auth).toBe('Bearer wave-e-token');
    expect(observed[0]?.body).toEqual({
      name: 'hybrid-drop-watch',
      enclave: 'shop',
      url: 'https://shop.example/item/drop-01',
      trigger: { kind: 'at', run_at: '2026-12-03T10:00:00+08:00', prewarm_secs: 30 },
      handoff_mode: 'wait_for_human_payment',
      notify_desktop: true,
      execution_profile: 'hybrid_protocol',
      calibrate_server_clock: true,
      protocol_probe: probe,
      protocol_action: action,
    });
  });

  test('all 6 /v1/system/* OTA & hot-reload methods round-trip payloads, defaults, and errors cleanly', async () => {
    const client = new SahasraClient({
      baseUrl: waveEBaseUrl,
      bearerToken: 'wave-e-ota-token',
    });

    // 1. GET /v1/system/update/status
    const status = await client.getUpdateStatus();
    expect(status.current_version).toBe('1.0.1');
    expect(status.state).toBe('staged');
    expect(status.staged_version).toBe('1.0.2');
    expect(status.signature_verified).toBe(true);
    expect(status.rollback_available).toBe(true);

    // 2. POST /v1/system/update/check
    const check = await client.checkUpdate({
      channel: 'beta',
      manifest_url: 'https://releases.sahasra.dev/beta/ota-manifest.json',
    });
    expect(check.update_available).toBe(true);
    expect(check.latest_version).toBe('1.0.2');
    expect(check.channel).toBe('beta');

    // 3. POST /v1/system/update/stage
    const staged = await client.stageUpdate({
      version: '1.0.2',
      artifact_url: check.artifact_url,
      sha256: check.sha256,
      signature_b64: 'ZWQyNTUxOS1zaWc=',
      manifest_url: 'https://releases.sahasra.dev/beta/ota-manifest.json',
      public_key_b64: 'cHViLWtleS1iNjQ=',
    });
    expect(staged.staged).toBe(true);
    expect(staged.version).toBe('1.0.2');
    expect(staged.sha256_verified).toBe(true);
    expect(staged.signature_verified).toBe(true);

    // 4. POST /v1/system/update/apply (defer_while_busy + dry_run + force)
    const deferredApply = await client.applyUpdate({ defer_while_busy: true });
    expect(deferredApply.applied).toBe(false);
    expect(deferredApply.deferred).toBe(true);
    expect(deferredApply.active_hands).toBe(2);

    const dryApply = await client.applyUpdate({ dry_run: true });
    expect(dryApply.applied).toBe(false);
    expect(dryApply.dry_run).toBe(true);

    const forcedApply = await client.applyUpdate({ defer_while_busy: true, force: true });
    expect(forcedApply.applied).toBe(true);
    expect(forcedApply.deferred).toBe(false);
    expect(forcedApply.target_version).toBe('1.0.2');

    // 5. POST /v1/system/update/rollback
    const rolledBack = await client.rollbackUpdate();
    expect(rolledBack.rolled_back).toBe(true);
    expect(rolledBack.restored_version).toBe('1.0.1');

    // 6. POST /v1/system/reload
    const reloaded = await client.reloadConfig({
      config_path: '/etc/sahasra/config.toml',
      enclaves_dir: '/etc/sahasra/enclaves',
    });
    expect(reloaded.reloaded).toBe(true);
    expect(reloaded.config_path).toBe('/etc/sahasra/config.toml');
    expect(reloaded.enclaves_dir).toBe('/etc/sahasra/enclaves');
    expect(reloaded.enclaves_loaded).toBe(4);
    expect(reloaded.changed_keys).toContain('governor.max_ram_mb');

    // Error propagation on invalid OTA digest
    try {
      await client.stageUpdate({ version: '1.0.2', sha256: 'bad-checksum' });
      throw new Error('Expected HTTP 422 on bad OTA checksum');
    } catch (err) {
      expect(isSahasraApiError(err)).toBe(true);
      if (isSahasraApiError(err)) {
        expect(err.code).toBe('PROTOCOL_ERROR');
        expect(err.httpStatus).toBe(422);
        expect(err.requestId).toBe('req_ota_bad_sha');
      }
    }

    expect(observed.map((r) => `${r.method} ${r.pathname}`)).toEqual([
      'GET /v1/system/update/status',
      'POST /v1/system/update/check',
      'POST /v1/system/update/stage',
      'POST /v1/system/update/apply',
      'POST /v1/system/update/apply',
      'POST /v1/system/update/apply',
      'POST /v1/system/update/rollback',
      'POST /v1/system/reload',
      'POST /v1/system/update/stage',
    ]);
    expect(observed.every((r) => r.auth === 'Bearer wave-e-ota-token')).toBe(true);
    expect(observed[6]?.body).toEqual({});
    expect(observed[7]?.body).toEqual({
      config_path: '/etc/sahasra/config.toml',
      enclaves_dir: '/etc/sahasra/enclaves',
    });
  });
});

describe('Wave F Zero-Browser Script Engine, Auto-OTA Policy & Hot-Upgrade Recovery (/v1/scripts*, /v1/hands/script/run, /v1/system/update/policy)', () => {
  interface ObservedWaveFReq {
    method: string;
    pathname: string;
    rawPath: string;
    auth: string | null;
    body: unknown;
  }

  let waveFServer: Bun.Server<unknown>;
  let waveFBaseUrl = '';
  let observed: ObservedWaveFReq[] = [];
  let listWrapped = false;
  let storedPolicy: OtaAutoPolicy = {
    enabled: false,
    check_interval_secs: 3600,
    auto_stage: true,
    auto_apply_when_idle: false,
    channel: 'stable',
    manifest_url: null,
    require_ed25519_signature: true,
  };

  const sampleSteps: ProtocolPipelineStep[] = [
    {
      name: 'Fetch Session',
      method: 'GET',
      url: 'https://shop.example/api/session',
      expect_status_min: 200,
      expect_status_max: 299,
      extract_json: { csrf_token: 'data.csrf_token' },
      extract_header: { req_id: 'x-request-id' },
      respect_etag: true,
    },
    {
      name: 'Create Order',
      method: 'POST',
      url: 'https://shop.example/api/orders',
      headers: {
        'Content-Type': 'application/json',
        'X-CSRF-Token': '{{csrf_token}}',
        'X-Signature': '{{hmac_sha256:SHOP_SIGN_KEY:POST:/api/orders}}',
        'X-Timestamp': '{{unix_ms}}',
        'X-Idempotency-Key': '{{uuid}}',
      },
      body: '{"sku":"{{sku}}","qty":{{qty}}}',
      expect_status_min: 200,
      expect_status_max: 299,
      extract_json: { order_id: 'data.order_id', checkout_url: 'data.checkout_url' },
    },
  ];

  const samplePipeline: ProtocolPipelineSpec = {
    name: 'order-drop-pipeline',
    description: 'Zero-browser 2-step stock + order pipeline',
    enclave: 'shop',
    vars: { sku: 'LIMITED-01', qty: '1' },
    headers: { Accept: 'application/json' },
    steps: sampleSteps,
    handoff_action: 'handoff_payment',
    checkout_url_template: '{{checkout_url}}',
    order_id_template: '{{order_id}}',
  };

  beforeAll(() => {
    waveFServer = Bun.serve({
      hostname: '127.0.0.1',
      port: 0,
      async fetch(req) {
        const url = new URL(req.url);
        let parsedBody: unknown = undefined;
        if (req.method !== 'GET' && req.method !== 'HEAD') {
          const text = await req.text();
          if (text.trim().length > 0) {
            parsedBody = JSON.parse(text) as unknown;
          }
        }
        observed.push({
          method: req.method,
          pathname: url.pathname,
          rawPath: `${url.pathname}${url.search}`,
          auth: req.headers.get('authorization'),
          body: parsedBody,
        });

        const wrap = <T>(data: T, status = 200) =>
          new Response(
            JSON.stringify({
              ok: true,
              data,
              error: null,
              meta: { request_id: 'req_wave_f', daemon_version: '1.2.0' },
            }),
            { status, headers: { 'content-type': 'application/json' } },
          );

        if (req.method === 'GET' && url.pathname === '/v1/scripts') {
          const summaries: ScriptSummary[] = [
            {
              name: 'multi-step-order-pipeline',
              kind: 'protocol_pipeline',
              description: '3-step signed order pipeline',
              source: 'disk',
              tags: ['shop', 'zero-browser'],
              path: '/Users/test/.sahasra/scripts/multi-step-order-pipeline.toml',
              sha256: 'c'.repeat(64),
              step_count: 3,
              updated_at: '2026-12-03T09:00:00Z',
            },
            {
              name: 'restock-watcher',
              kind: 'python',
              description: 'Zero-dependency Python restock monitor',
              source: 'api',
              tags: ['watcher'],
              updated_at: '2026-12-03T09:01:00Z',
            },
          ];
          return wrap(listWrapped ? { scripts: summaries } : summaries);
        }

        if (req.method === 'POST' && url.pathname === '/v1/scripts') {
          const body = (parsedBody ?? {}) as UpsertScriptRequest;
          const record: ScriptRecord = {
            name: body.name,
            kind: body.kind,
            description: body.description ?? null,
            source: 'api',
            content: body.content ?? null,
            pipeline: body.pipeline ?? null,
            tags: body.tags ?? [],
            path: `/Users/test/.sahasra/scripts/${body.name}.toml`,
            sha256: 'd'.repeat(64),
            created_at: '2026-12-03T09:00:00Z',
            updated_at: '2026-12-03T09:02:00Z',
          };
          return wrap(record, 201);
        }

        if (url.pathname.startsWith('/v1/scripts/')) {
          const scriptName = decodeURIComponent(url.pathname.slice('/v1/scripts/'.length));
          if (scriptName === 'missing-script') {
            return new Response(
              JSON.stringify({
                ok: false,
                data: null,
                error: {
                  code: 'HAND_NOT_FOUND',
                  message: `Script "${scriptName}" not found`,
                  retryable: false,
                },
                meta: { request_id: 'req_script_404' },
              }),
              { status: 404, headers: { 'content-type': 'application/json' } },
            );
          }
          if (req.method === 'GET') {
            const record: ScriptRecord = {
              name: scriptName,
              kind: 'protocol_pipeline',
              description: 'Loaded from registry',
              source: 'disk',
              content: null,
              pipeline: samplePipeline,
              tags: ['shop'],
              created_at: '2026-12-03T09:00:00Z',
              updated_at: '2026-12-03T09:02:00Z',
            };
            return wrap(record);
          }
          if (req.method === 'DELETE') {
            const resp: DeleteScriptResponse = {
              name: scriptName,
              deleted: true,
            };
            return wrap(resp);
          }
        }

        if (req.method === 'POST' && url.pathname === '/v1/hands/script/run') {
          const body = (parsedBody ?? {}) as ScriptRunRequest;
          if (body.script_name === 'blocked-script') {
            return new Response(
              JSON.stringify({
                ok: false,
                data: null,
                error: {
                  code: 'POLICY_DENIED',
                  message: 'Script execution denied by Enclave policy',
                  retryable: false,
                },
                meta: { request_id: 'req_script_403' },
              }),
              { status: 403, headers: { 'content-type': 'application/json' } },
            );
          }
          const materialize = body.materialize_browser_on_handoff === true;
          const stepTelemetry: PipelineStepTelemetry[] = [
            {
              name: 'Fetch Session',
              method: 'GET',
              url: 'https://shop.example/api/session',
              status_code: 200,
              latency_ms: 1,
              extracted_keys: ['csrf_token'],
              error: null,
            },
            {
              name: 'Create Order',
              method: 'POST',
              url: 'https://shop.example/api/orders',
              status_code: 201,
              latency_ms: 2,
              extracted_keys: ['order_id', 'checkout_url'],
              error: null,
            },
          ];
          const handoffAction: ScriptHandoffAction = materialize ? 'handoff_payment' : 'done';
          const result: ScriptRunResult = {
            run_id: 'srun_01JWF',
            script_name: body.script_name ?? null,
            kind: (body.kind ?? 'protocol_pipeline') as ScriptKind,
            enclave: body.enclave ?? 'default',
            ok: true,
            browser_launched: materialize,
            hand_id: materialize ? 'h-pay-wf-1' : null,
            takeover_token: materialize ? 'tok-wf-pay-1' : null,
            handoff_action: handoffAction,
            checkout_url: 'https://shop.example/checkout/pay?order_id=ORD-WF-100',
            order_id: 'ORD-WF-100',
            extracted_vars: {
              csrf_token: 'csrf_abc',
              order_id: 'ORD-WF-100',
              checkout_url: 'https://shop.example/checkout/pay?order_id=ORD-WF-100',
              ...(body.vars ?? {}),
            },
            steps: stepTelemetry,
            stdout: '{"action":"handoff_payment","order_id":"ORD-WF-100"}',
            stderr: '',
            exit_code: 0,
            total_latency_ms: 3.7,
            error: null,
          };
          return wrap(result);
        }

        if (req.method === 'GET' && url.pathname === '/v1/system/update/policy') {
          return wrap(storedPolicy);
        }

        if (req.method === 'POST' && url.pathname === '/v1/system/update/policy') {
          storedPolicy = (parsedBody ?? storedPolicy) as OtaAutoPolicy;
          return wrap(storedPolicy);
        }

        if (req.method === 'GET' && url.pathname === '/v1/system/update/status') {
          const recovery: HotUpgradeRecoveryReport = {
            recovered: true,
            from_version: '1.1.0',
            to_version: '1.2.0',
            hands_restored: 3,
            hands_failed: 0,
            schedules_restored: 2,
            recovered_at: '2026-12-03T08:59:58Z',
          };
          const status: OtaStatusResponse = {
            current_version: '1.2.0',
            channel: 'stable',
            state: 'idle',
            last_recovery: recovery,
          };
          return wrap(status);
        }

        if (req.method === 'POST' && url.pathname === '/v1/system/reload') {
          const resp: ConfigReloadResponse = {
            reloaded: true,
            enclaves_loaded: 4,
            scripts_loaded: 6,
            changed_keys: ['scripts.dir'],
            warnings: [],
            reloaded_at: '2026-12-03T09:05:00Z',
          };
          return wrap(resp);
        }

        if (req.method === 'POST' && url.pathname === '/v1/schedules') {
          const body = (parsedBody ?? {}) as CreateScheduleRequest;
          const summary: ScheduleTaskSummary = {
            schedule_id: 'sched_script_01',
            name: body.name,
            enclave: body.enclave ?? 'default',
            url: body.url,
            state: 'waiting_human_payment',
            trigger: body.trigger,
            handoff_mode: body.handoff_mode ?? 'wait_for_human_payment',
            attempts: 1,
            notify_desktop: body.notify_desktop ?? true,
            execution_profile: body.execution_profile ?? 'script_pipeline',
            script_name: body.script_name ?? null,
            order_id: 'ORD-WF-100',
            checkout_url: 'https://shop.example/checkout/pay?order_id=ORD-WF-100',
            created_at: '2026-12-03T09:00:00Z',
            updated_at: '2026-12-03T09:00:01Z',
          };
          return wrap(summary, 201);
        }

        return new Response(
          JSON.stringify({
            ok: false,
            data: null,
            error: {
              code: 'PROTOCOL_ERROR',
              message: `Unhandled ${req.method} ${url.pathname}`,
              retryable: false,
            },
          }),
          { status: 404, headers: { 'content-type': 'application/json' } },
        );
      },
    });
    waveFBaseUrl = `http://127.0.0.1:${waveFServer.port}`;
  });

  afterAll(() => {
    waveFServer.stop(true);
  });

  beforeEach(() => {
    observed = [];
    listWrapped = false;
  });

  test('script registry CRUD (listScripts, saveScript, getScript, deleteScript) handles encoding, wrapped collections, and errors', async () => {
    const client = createSahasraClient({
      baseUrl: waveFBaseUrl,
      bearerToken: 'wave-f-token',
    });

    // 1. listScripts (array response)
    const scripts = await client.listScripts();
    expect(scripts).toHaveLength(2);
    const firstSource: ScriptSource | (string & {}) | undefined = scripts[0]?.source;
    expect(firstSource).toBe('disk');
    expect(scripts[0]?.kind).toBe('protocol_pipeline');
    expect(scripts[1]?.kind).toBe('python');

    // 2. listScripts ({ scripts: [...] } wrapped response)
    listWrapped = true;
    const wrappedScripts = await client.listScripts();
    expect(wrappedScripts).toHaveLength(2);

    // 3. saveScript
    const saved = await client.saveScript({
      name: 'order/drop v1',
      kind: 'protocol_pipeline',
      description: 'Declarative zero-browser drop pipeline',
      pipeline: samplePipeline,
      tags: ['shop', 'hmac'],
    });
    expect(saved.name).toBe('order/drop v1');
    expect(saved.kind).toBe('protocol_pipeline');
    expect(saved.pipeline?.steps).toHaveLength(2);

    // 4. getScript (URL-encoded script name with slash + space)
    const fetched = await client.getScript('order/drop v1');
    expect(fetched.name).toBe('order/drop v1');
    expect(fetched.pipeline?.handoff_action).toBe('handoff_payment');

    // 5. deleteScript (URL-encoded script name)
    const deleted = await client.deleteScript('order/drop v1');
    expect(deleted).toEqual({ name: 'order/drop v1', deleted: true });

    // 6. Error propagation (404 on missing script) & empty name validation
    try {
      await client.getScript('missing-script');
      throw new Error('Expected 404 for missing-script');
    } catch (err) {
      expect(isSahasraApiError(err)).toBe(true);
      if (isSahasraApiError(err)) {
        expect(err.code).toBe('HAND_NOT_FOUND');
        expect(err.httpStatus).toBe(404);
        expect(err.requestId).toBe('req_script_404');
      }
    }

    try {
      await client.deleteScript('');
      throw new Error('Expected INVALID_CONFIG on empty script name');
    } catch (err) {
      expect(isSahasraApiError(err)).toBe(true);
      if (isSahasraApiError(err)) {
        expect(err.code).toBe('INVALID_CONFIG');
      }
    }

    expect(observed.map((r) => `${r.method} ${r.rawPath}`)).toEqual([
      'GET /v1/scripts',
      'GET /v1/scripts',
      'POST /v1/scripts',
      'GET /v1/scripts/order%2Fdrop%20v1',
      'DELETE /v1/scripts/order%2Fdrop%20v1',
      'GET /v1/scripts/missing-script',
    ]);
    expect(observed.every((r) => r.auth === 'Bearer wave-f-token')).toBe(true);
  });

  test('runScript executes zero-browser pipeline & payment handoff modes and propagates policy errors', async () => {
    const client = new SahasraClient({
      baseUrl: waveFBaseUrl,
      bearerToken: 'wave-f-run-token',
    });

    // Zero-browser mode (browser_launched === false)
    const zeroBrowserRun = await client.runScript({
      kind: 'protocol_pipeline',
      pipeline: samplePipeline,
      enclave: 'shop',
      vars: { sku: 'LIMITED-99' },
      timeout_ms: 8000,
      materialize_browser_on_handoff: false,
      notify_desktop: false,
    });
    expect(zeroBrowserRun.ok).toBe(true);
    expect(zeroBrowserRun.browser_launched).toBe(false);
    expect(zeroBrowserRun.hand_id).toBeNull();
    expect(zeroBrowserRun.handoff_action).toBe('done');
    expect(zeroBrowserRun.order_id).toBe('ORD-WF-100');
    expect(zeroBrowserRun.extracted_vars['sku']).toBe('LIMITED-99');
    expect(zeroBrowserRun.steps).toHaveLength(2);
    expect(zeroBrowserRun.total_latency_ms).toBe(3.7);

    // Materialize browser on payment handoff
    const handoffRun = await client.runScript({
      script_name: 'multi-step-order-pipeline',
      enclave: 'shop',
      source_hand_id: 'h-session-1',
      materialize_browser_on_handoff: true,
      notify_desktop: true,
    });
    expect(handoffRun.ok).toBe(true);
    expect(handoffRun.browser_launched).toBe(true);
    expect(handoffRun.hand_id).toBe('h-pay-wf-1');
    expect(handoffRun.takeover_token).toBe('tok-wf-pay-1');
    expect(handoffRun.handoff_action).toBe('handoff_payment');
    expect(handoffRun.checkout_url).toBe('https://shop.example/checkout/pay?order_id=ORD-WF-100');

    // Policy error propagation
    try {
      await client.runScript({ script_name: 'blocked-script', enclave: 'strict' });
      throw new Error('Expected 403 POLICY_DENIED');
    } catch (err) {
      expect(isSahasraApiError(err)).toBe(true);
      if (isSahasraApiError(err)) {
        expect(err.code).toBe('POLICY_DENIED');
        expect(err.httpStatus).toBe(403);
        expect(err.requestId).toBe('req_script_403');
      }
    }

    expect(observed.map((r) => `${r.method} ${r.pathname}`)).toEqual([
      'POST /v1/hands/script/run',
      'POST /v1/hands/script/run',
      'POST /v1/hands/script/run',
    ]);
  });

  test('Auto-OTA policy (getUpdatePolicy, setUpdatePolicy), hot-upgrade last_recovery, scripts_loaded reload, and script_pipeline schedule', async () => {
    const client = createSahasraClient({
      baseUrl: waveFBaseUrl,
      bearerToken: 'wave-f-ota-token',
    });

    // 1. GET /v1/system/update/policy
    const initialPolicy = await client.getUpdatePolicy();
    expect(initialPolicy.enabled).toBe(false);
    expect(initialPolicy.require_ed25519_signature).toBe(true);

    // 2. POST /v1/system/update/policy
    const nextPolicy: OtaAutoPolicy = {
      enabled: true,
      check_interval_secs: 1800,
      auto_stage: true,
      auto_apply_when_idle: true,
      channel: 'beta',
      manifest_url: 'https://releases.sahasra.dev/beta/ota-manifest.json',
      require_ed25519_signature: true,
    };
    const updatedPolicy = await client.setUpdatePolicy(nextPolicy);
    expect(updatedPolicy).toEqual(nextPolicy);

    // 3. GET /v1/system/update/status with last_recovery
    const status = await client.getUpdateStatus();
    expect(status.current_version).toBe('1.2.0');
    expect(status.last_recovery?.recovered).toBe(true);
    expect(status.last_recovery?.from_version).toBe('1.1.0');
    expect(status.last_recovery?.to_version).toBe('1.2.0');
    expect(status.last_recovery?.hands_restored).toBe(3);
    expect(status.last_recovery?.hands_failed).toBe(0);
    expect(status.last_recovery?.schedules_restored).toBe(2);

    // 4. POST /v1/system/reload with scripts_loaded
    const reloaded = await client.reloadConfig({});
    expect(reloaded.reloaded).toBe(true);
    expect(reloaded.enclaves_loaded).toBe(4);
    expect(reloaded.scripts_loaded).toBe(6);

    // 5. POST /v1/schedules with script_pipeline profile
    const profile: ScheduleExecutionProfile = 'script_pipeline';
    const sched = await client.createSchedule({
      name: 'script-pipeline-drop',
      enclave: 'shop',
      url: 'https://shop.example/drop',
      trigger: { kind: 'at', run_at: '2026-12-03T10:00:00+08:00', prewarm_secs: 15 },
      execution_profile: profile,
      script_name: 'multi-step-order-pipeline',
      script_pipeline: samplePipeline,
      script_vars: { sku: 'LIMITED-01', qty: '1' },
    });
    expect(sched.execution_profile).toBe('script_pipeline');
    expect(sched.script_name).toBe('multi-step-order-pipeline');
    expect(sched.order_id).toBe('ORD-WF-100');

    expect(observed.map((r) => `${r.method} ${r.pathname}`)).toEqual([
      'GET /v1/system/update/policy',
      'POST /v1/system/update/policy',
      'GET /v1/system/update/status',
      'POST /v1/system/reload',
      'POST /v1/schedules',
    ]);
    expect(observed[4]?.body).toEqual({
      name: 'script-pipeline-drop',
      enclave: 'shop',
      url: 'https://shop.example/drop',
      trigger: { kind: 'at', run_at: '2026-12-03T10:00:00+08:00', prewarm_secs: 15 },
      execution_profile: 'script_pipeline',
      script_name: 'multi-step-order-pipeline',
      script_pipeline: samplePipeline,
      script_vars: { sku: 'LIMITED-01', qty: '1' },
    });
  });
});

describe('SahasraClient Wave G Zero-Browser Script Recorder', () => {
  let waveGServer: ReturnType<typeof Bun.serve>;
  let waveGBaseUrl = '';
  let observed: Array<{
    method: string;
    pathname: string;
    rawPath: string;
    auth: string | null;
    body: unknown;
  }> = [];

  const capturedExchanges: CapturedHttpExchangeSummary[] = [
    {
      seq: 1,
      method: 'GET',
      url: 'https://shop.example/api/session',
      status: 200,
      content_type: 'application/json',
      resource_type: 'fetch',
      duration_ms: 14,
      captured_at: '2026-12-03T11:00:01Z',
    },
    {
      seq: 2,
      method: 'POST',
      url: 'https://shop.example/api/orders',
      status: 201,
      content_type: 'application/json',
      resource_type: 'xhr',
      duration_ms: 28,
      captured_at: '2026-12-03T11:00:02Z',
    },
  ];

  const synthesizedPipeline: ProtocolPipelineSpec = {
    name: 'recorded-checkout-flow',
    description: 'Synthesized from browser Hand session',
    enclave: 'shop',
    steps: [
      {
        name: 'step_1',
        method: 'GET',
        url: 'https://shop.example/api/session',
        extract_json: { csrf_token: 'data.csrf_token' },
      },
      {
        name: 'step_2',
        method: 'POST',
        url: 'https://shop.example/api/orders',
        headers: { 'X-CSRF-Token': '{{csrf_token}}' },
        body: '{"sku":"LIMITED-01"}',
        extract_json: {
          order_id: 'data.order_id',
          checkout_url: 'data.checkout_url',
        },
      },
    ],
    handoff_action: 'handoff_payment',
  };

  beforeAll(() => {
    waveGServer = Bun.serve({
      port: 0,
      hostname: '127.0.0.1',
      async fetch(req: Request): Promise<Response> {
        const url = new URL(req.url);
        const rawText = req.method === 'GET' ? '' : await req.text();
        let parsedBody: unknown = undefined;
        if (rawText.trim().length > 0) {
          parsedBody = JSON.parse(rawText);
        }
        observed.push({
          method: req.method,
          pathname: url.pathname,
          rawPath: url.pathname + url.search,
          auth: req.headers.get('authorization'),
          body: parsedBody,
        });

        const wrap = (data: unknown, status = 200): Response =>
          new Response(
            JSON.stringify({
              ok: true,
              data,
              error: null,
              meta: { request_id: 'req_wave_g_ok', daemon_version: '1.3.0' },
            }),
            { status, headers: { 'content-type': 'application/json' } },
          );

        const match = /^\/v1\/hands\/([^/]+)\/record\/(start|status|stop)$/.exec(url.pathname);
        if (match) {
          const handId = decodeURIComponent(match[1]!);
          const action = match[2]!;

          if (handId === 'missing-hand') {
            return new Response(
              JSON.stringify({
                ok: false,
                data: null,
                error: {
                  code: 'HAND_NOT_FOUND',
                  message: `Hand "${handId}" not found`,
                  retryable: false,
                },
                meta: { request_id: 'req_rec_404' },
              }),
              { status: 404, headers: { 'content-type': 'application/json' } },
            );
          }

          if (action === 'start' && req.method === 'POST') {
            const body = (parsedBody ?? {}) as StartScriptRecordingRequest;
            const statusResp: ScriptRecordingStatus = {
              hand_id: handId,
              recording: true,
              started_at: '2026-12-03T11:00:00Z',
              captured_count: 0,
              ignored_static_count: 0,
              include_hosts: body.include_hosts ?? [],
              ignore_static_assets: body.ignore_static_assets ?? true,
              max_entries: body.max_entries ?? 200,
              captured_requests: [],
            };
            return wrap(statusResp);
          }

          if (action === 'status' && req.method === 'GET') {
            const statusResp: ScriptRecordingStatus = {
              hand_id: handId,
              recording: true,
              started_at: '2026-12-03T11:00:00Z',
              captured_count: capturedExchanges.length,
              ignored_static_count: 11,
              include_hosts: ['shop.example'],
              ignore_static_assets: true,
              max_entries: 150,
              captured_requests: capturedExchanges,
            };
            return wrap(statusResp);
          }

          if (action === 'stop' && req.method === 'POST') {
            if (handId === 'not-recording') {
              return new Response(
                JSON.stringify({
                  ok: false,
                  data: null,
                  error: {
                    code: 'INVALID_STATE_TRANSITION',
                    message: `Hand "${handId}" is not currently recording`,
                    retryable: false,
                  },
                  meta: { request_id: 'req_rec_409' },
                }),
                { status: 409, headers: { 'content-type': 'application/json' } },
              );
            }
            const body = (parsedBody ?? {}) as StopScriptRecordingRequest;
            const saveScript = body.save_script === true;
            const saveCookies = body.save_cookies_to_vault ?? true;
            const vaultKey = body.vault_session_key ?? `recorded_session:${handId}`;
            const scriptName = body.script_name ?? 'recorded-checkout-flow';
            const stopResp: StopScriptRecordingResponse = {
              hand_id: handId,
              enclave: 'shop',
              captured_count: capturedExchanges.length,
              synthesized_steps: 2,
              extracted_variables: ['csrf_token', 'order_id', 'checkout_url'],
              cookies_captured: 4,
              cookies_saved_to_vault: saveCookies,
              vault_session_key: vaultKey,
              saved_script_name: saveScript ? scriptName : null,
              pipeline: synthesizedPipeline,
              pipeline_toml: 'name = "recorded-checkout-flow"\n[[steps]]\nid = "step_1"\n',
              warnings: ['Filtered 11 static asset requests'],
            };
            return wrap(stopResp);
          }
        }

        return new Response(
          JSON.stringify({
            ok: false,
            data: null,
            error: {
              code: 'PROTOCOL_ERROR',
              message: `Unhandled ${req.method} ${url.pathname}`,
              retryable: false,
            },
          }),
          { status: 404, headers: { 'content-type': 'application/json' } },
        );
      },
    });
    waveGBaseUrl = `http://127.0.0.1:${waveGServer.port}`;
  });

  afterAll(() => {
    waveGServer.stop(true);
  });

  beforeEach(() => {
    observed = [];
  });

  test('startScriptRecording, getScriptRecordingStatus, and stopScriptRecording cover full wire contract, defaults, encoding, and errors', async () => {
    const client = createSahasraClient({
      baseUrl: waveGBaseUrl,
      bearerToken: 'wave-g-rec-token',
    });

    // 1. startScriptRecording with default options
    const startedDefault = await client.startScriptRecording('h1');
    expect(startedDefault.hand_id).toBe('h1');
    expect(startedDefault.recording).toBe(true);
    expect(startedDefault.ignore_static_assets).toBe(true);
    expect(startedDefault.max_entries).toBe(200);
    expect(startedDefault.captured_requests).toEqual([]);

    // 2. startScriptRecording with full options & URL-encoded handId
    const startedCustom = await client.startScriptRecording('hand/rec 1', {
      include_hosts: ['shop.example', 'api.shop.example'],
      ignore_static_assets: false,
      max_entries: 150,
    });
    expect(startedCustom.hand_id).toBe('hand/rec 1');
    expect(startedCustom.include_hosts).toEqual(['shop.example', 'api.shop.example']);
    expect(startedCustom.ignore_static_assets).toBe(false);
    expect(startedCustom.max_entries).toBe(150);

    // 3. getScriptRecordingStatus
    const status = await client.getScriptRecordingStatus('hand/rec 1');
    expect(status.hand_id).toBe('hand/rec 1');
    expect(status.recording).toBe(true);
    expect(status.started_at).toBe('2026-12-03T11:00:00Z');
    expect(status.captured_count).toBe(2);
    expect(status.ignored_static_count).toBe(11);
    expect(status.captured_requests).toHaveLength(2);
    expect(status.captured_requests[0]).toEqual({
      seq: 1,
      method: 'GET',
      url: 'https://shop.example/api/session',
      status: 200,
      content_type: 'application/json',
      resource_type: 'fetch',
      duration_ms: 14,
      captured_at: '2026-12-03T11:00:01Z',
    });

    // 4. stopScriptRecording with default options
    const stoppedDefault = await client.stopScriptRecording('h1');
    expect(stoppedDefault.hand_id).toBe('h1');
    expect(stoppedDefault.saved_script_name).toBeNull();
    expect(stoppedDefault.cookies_saved_to_vault).toBe(true);
    expect(stoppedDefault.synthesized_steps).toBe(2);

    // 5. stopScriptRecording with full options
    const stoppedFull = await client.stopScriptRecording('hand/rec 1', {
      script_name: 'recorded-checkout-flow',
      description: 'Auto-recorded zero-browser checkout',
      save_script: true,
      save_cookies_to_vault: true,
      vault_session_key: 'shop_session_cookies',
      min_status: 200,
      max_status: 299,
    });
    expect(stoppedFull.hand_id).toBe('hand/rec 1');
    expect(stoppedFull.enclave).toBe('shop');
    expect(stoppedFull.captured_count).toBe(2);
    expect(stoppedFull.synthesized_steps).toBe(2);
    expect(stoppedFull.extracted_variables).toEqual(['csrf_token', 'order_id', 'checkout_url']);
    expect(stoppedFull.cookies_captured).toBe(4);
    expect(stoppedFull.cookies_saved_to_vault).toBe(true);
    expect(stoppedFull.vault_session_key).toBe('shop_session_cookies');
    expect(stoppedFull.saved_script_name).toBe('recorded-checkout-flow');
    expect(stoppedFull.pipeline.steps).toHaveLength(2);
    expect(stoppedFull.pipeline_toml).toContain('recorded-checkout-flow');
    expect(stoppedFull.warnings).toEqual(['Filtered 11 static asset requests']);

    // 6. Error propagation (404, 409, and empty handId)
    try {
      await client.getScriptRecordingStatus('missing-hand');
      throw new Error('Expected 404 HAND_NOT_FOUND');
    } catch (err) {
      expect(isSahasraApiError(err)).toBe(true);
      if (isSahasraApiError(err)) {
        expect(err.code).toBe('HAND_NOT_FOUND');
        expect(err.httpStatus).toBe(404);
        expect(err.requestId).toBe('req_rec_404');
      }
    }

    try {
      await client.stopScriptRecording('not-recording');
      throw new Error('Expected 409 INVALID_STATE_TRANSITION');
    } catch (err) {
      expect(isSahasraApiError(err)).toBe(true);
      if (isSahasraApiError(err)) {
        expect(err.code).toBe('INVALID_STATE_TRANSITION');
        expect(err.httpStatus).toBe(409);
        expect(err.requestId).toBe('req_rec_409');
      }
    }

    try {
      await client.startScriptRecording('');
      throw new Error('Expected INVALID_CONFIG on empty handId');
    } catch (err) {
      expect(isSahasraApiError(err)).toBe(true);
      if (isSahasraApiError(err)) {
        expect(err.code).toBe('INVALID_CONFIG');
      }
    }

    expect(observed.map((r) => `${r.method} ${r.rawPath}`)).toEqual([
      'POST /v1/hands/h1/record/start',
      'POST /v1/hands/hand%2Frec%201/record/start',
      'GET /v1/hands/hand%2Frec%201/record/status',
      'POST /v1/hands/h1/record/stop',
      'POST /v1/hands/hand%2Frec%201/record/stop',
      'GET /v1/hands/missing-hand/record/status',
      'POST /v1/hands/not-recording/record/stop',
    ]);
    expect(observed.every((r) => r.auth === 'Bearer wave-g-rec-token')).toBe(true);
    expect(observed[0]?.body).toEqual({});
    expect(observed[1]?.body).toEqual({
      include_hosts: ['shop.example', 'api.shop.example'],
      ignore_static_assets: false,
      max_entries: 150,
    });
    expect(observed[3]?.body).toEqual({});
    expect(observed[4]?.body).toEqual({
      script_name: 'recorded-checkout-flow',
      description: 'Auto-recorded zero-browser checkout',
      save_script: true,
      save_cookies_to_vault: true,
      vault_session_key: 'shop_session_cookies',
      min_status: 200,
      max_status: 299,
    });
  });
});

describe('HealthResponse.driver and ActResponse.eval_results DTO parity', () => {
  test('decodes optional driver (chromium / simulated / omitted) and eval_results payloads', async () => {
    let driverMode: 'chromium' | 'simulated' | 'omitted' = 'simulated';
    const srv = Bun.serve({
      hostname: '127.0.0.1',
      port: 0,
      fetch(req) {
        const url = new URL(req.url);
        if (req.method === 'GET' && url.pathname === '/v1/health') {
          const base = makeHealthResponse();
          if (driverMode === 'omitted') {
            const { driver: _unused, ...withoutDriver } = base;
            return Response.json({ ok: true, data: withoutDriver, error: null });
          }
          return Response.json({
            ok: true,
            data: { ...base, driver: driverMode },
            error: null,
          });
        }
        if (req.method === 'POST' && url.pathname === '/v1/hands/h1/act') {
          const payload: ActResponse = {
            hand_id: 'h1',
            applied: 2,
            url: 'https://example.com',
            snapshot_rev: 9,
            eval_results: ['Example Domain', { links: 1 }],
          };
          return Response.json({ ok: true, data: payload, error: null });
        }
        return Response.json(
          { ok: false, data: null, error: { code: 'HAND_NOT_FOUND', message: 'nope', retryable: false } },
          { status: 404 },
        );
      },
    });

    try {
      const client = createSahasraClient({ baseUrl: `http://127.0.0.1:${srv.port}` });

      const simHealth = await client.health();
      expect(simHealth.driver).toBe('simulated');

      driverMode = 'chromium';
      const chrHealth = await client.health();
      expect(chrHealth.driver).toBe('chromium');

      driverMode = 'omitted';
      const omittedHealth = await client.health();
      expect(omittedHealth.driver).toBeUndefined();

      const actRes = await client.act('h1', {
        actions: [
          { kind: 'eval', expression: 'document.title' },
          { kind: 'eval', expression: '({ links: document.links.length })' },
        ],
      });
      expect(actRes.eval_results).toEqual(['Example Domain', { links: 1 }]);
    } finally {
      srv.stop(true);
    }
  });
});

describe('Wave L — DevTools observability, scoped snapshots, and rich ActKind variants', () => {
  interface WaveLObserved {
    method: string;
    rawPath: string;
    pathname: string;
    searchParams: Record<string, string>;
    auth: string | null;
    body: unknown;
  }

  let waveLServer: ReturnType<typeof Bun.serve>;
  let waveLBaseUrl = '';
  let observed: WaveLObserved[] = [];

  beforeAll(() => {
    waveLServer = Bun.serve({
      hostname: '127.0.0.1',
      port: 0,
      async fetch(req) {
        const url = new URL(req.url);
        const searchParams: Record<string, string> = {};
        url.searchParams.forEach((value, key) => {
          searchParams[key] = value;
        });
        let body: unknown = undefined;
        if (req.method !== 'GET' && req.method !== 'HEAD' && req.method !== 'DELETE') {
          const raw = await req.text();
          if (raw.length > 0) {
            body = JSON.parse(raw) as unknown;
          }
        }
        observed.push({
          method: req.method,
          rawPath: `${url.pathname}${url.search}`,
          pathname: url.pathname,
          searchParams,
          auth: req.headers.get('authorization'),
          body,
        });

        const wrap = <T>(data: T, status = 200): Response =>
          Response.json(
            {
              ok: true,
              data,
              error: null,
              meta: { request_id: 'req_wave_l_ok', daemon_version: '1.3.2', timestamp: ISO_NOW },
            },
            { status },
          );

        if (req.method === 'POST' && url.pathname.endsWith('/snapshot')) {
          const handId = decodeURIComponent(
            url.pathname.slice('/v1/hands/'.length, -'/snapshot'.length),
          );
          const reqBody = (body ?? {}) as { selector?: string | null; include_text?: boolean };
          return wrap(
            makeSnapshotResponse({
              hand_id: handId,
              text: reqBody.selector
                ? `scoped(${reqBody.selector}): @h1:e1 button "Save"`
                : '@h1:e1 button "Save"',
            }),
          );
        }

        if (
          req.method === 'POST' &&
          (url.pathname.endsWith('/act') || url.pathname.endsWith('/batch'))
        ) {
          const suffix = url.pathname.endsWith('/act') ? '/act' : '/batch';
          const handId = decodeURIComponent(
            url.pathname.slice('/v1/hands/'.length, -suffix.length),
          );
          const reqBody = body as { actions: ActKind[] };
          const res: ActResponse = {
            hand_id: handId,
            applied: reqBody.actions.length,
            url: 'https://example.com/dashboard',
            snapshot_rev: 12,
          };
          return wrap(res);
        }

        if (req.method === 'GET' && url.pathname.endsWith('/console')) {
          const handId = decodeURIComponent(
            url.pathname.slice('/v1/hands/'.length, -'/console'.length),
          );
          if (handId === 'missing-hand') {
            return Response.json(
              {
                ok: false,
                data: null,
                error: {
                  code: 'HAND_NOT_FOUND',
                  message: 'hand missing-hand not found',
                  retryable: false,
                },
                meta: { request_id: 'req_wl_console_404' },
              },
              { status: 404 },
            );
          }
          const entries: ConsoleEntry[] = [
            {
              level: 'error',
              text: 'TypeError: Cannot read properties of undefined',
              timestamp_ms: 1_764_600_001_000,
              url: 'https://example.com/app.js',
              line: 142,
            },
            {
              level: 'warn',
              text: 'Deprecation warning',
              timestamp_ms: 1_764_600_002_000,
              url: null,
              line: null,
            },
          ];
          const level = url.searchParams.get('level');
          const filtered = level ? entries.filter((e) => e.level === level) : entries;
          const payload: ConsoleLogResponse = {
            hand_id: handId,
            entries: filtered,
            total_captured: entries.length,
          };
          return wrap(payload);
        }

        if (url.pathname === '/v1/hands/h1/dialog') {
          if (req.method === 'GET') {
            return wrap({ hand_id: 'h1', pending: {
              id: 'dlg1', kind: 'prompt', message: 'Name?', url: 'http://localhost/',
              default_prompt: 'Guest', frame_id: null,
            } });
          }
          const decision = body as { dialog_id: string; action: string };
          return wrap({ hand_id: 'h1', dialog_id: decision.dialog_id, action: decision.action });
        }
        if (req.method === 'GET' && url.pathname.endsWith('/network/detail')) {
          const handId = decodeURIComponent(
            url.pathname.slice('/v1/hands/'.length, -'/network/detail'.length),
          );
          return wrap({
            hand_id: handId,
            entry: { request_id: url.searchParams.get('request_id') },
            request_headers: { accept: 'application/json' },
            response_headers: { 'content-type': 'application/json' },
            body: url.searchParams.get('include_body') === 'true'
              ? { status: 'text', text: '{"fixture":true}', truncated: false }
              : { status: 'not_requested' },
          });
        }

        if (req.method === 'GET' && url.pathname.endsWith('/network')) {
          const handId = decodeURIComponent(
            url.pathname.slice('/v1/hands/'.length, -'/network'.length),
          );
          if (handId === 'missing-hand') {
            return Response.json(
              {
                ok: false,
                data: null,
                error: {
                  code: 'HAND_NOT_FOUND',
                  message: 'hand missing-hand not found',
                  retryable: false,
                },
                meta: { request_id: 'req_wl_network_404' },
              },
              { status: 404 },
            );
          }
          const entries: NetworkEntry[] = [
            {
              request_id: 'net_1',
              method: 'GET',
              url: 'https://example.com/api/orders',
              status: 500,
              mime_type: 'application/json',
              resource_type: 'fetch',
              duration_ms: 42,
              failed: true,
              error_text: 'Internal Server Error',
              timestamp_ms: 1_764_600_003_000,
            },
            {
              request_id: 'net_2',
              method: 'POST',
              url: 'https://example.com/api/ping',
              status: null,
              mime_type: null,
              resource_type: 'xhr',
              duration_ms: null,
              failed: true,
              error_text: 'net::ERR_CONNECTION_REFUSED',
              timestamp_ms: 1_764_600_004_000,
            },
          ];
          const payload: NetworkLogResponse = {
            hand_id: handId,
            entries,
            total_captured: 12,
          };
          return wrap(payload);
        }

        if (req.method === 'POST' && url.pathname.endsWith('/screenshot')) {
          const handId = decodeURIComponent(
            url.pathname.slice('/v1/hands/'.length, -'/screenshot'.length),
          );
          if (handId === 'missing-hand') {
            return Response.json(
              {
                ok: false,
                data: null,
                error: {
                  code: 'HAND_NOT_FOUND',
                  message: 'hand missing-hand not found',
                  retryable: false,
                },
                meta: { request_id: 'req_wl_shot_404' },
              },
              { status: 404 },
            );
          }
          const reqBody = (body ?? {}) as ScreenshotRequest;
          const format = reqBody.format ?? 'png';
          const payload: ScreenshotResponse = {
            hand_id: handId,
            format,
            mime_type: format === 'jpeg' ? 'image/jpeg' : format === 'webp' ? 'image/webp' : 'image/png',
            width: reqBody.selector ? 640 : 1280,
            height: reqBody.full_page ? 2400 : 720,
            byte_len: 16,
            data_b64: btoa('mock-image-bytes'),
          };
          return wrap(payload);
        }

        if (req.method === 'POST' && url.pathname.endsWith('/pdf')) {
          const handId = decodeURIComponent(
            url.pathname.slice('/v1/hands/'.length, -'/pdf'.length),
          );
          if (handId === 'missing-hand') {
            return Response.json(
              {
                ok: false,
                data: null,
                error: {
                  code: 'HAND_NOT_FOUND',
                  message: 'hand missing-hand not found',
                  retryable: false,
                },
                meta: { request_id: 'req_wm_pdf_404' },
              },
              { status: 404 },
            );
          }
          const reqBody = (body ?? {}) as PdfExportRequest;
          const raw = reqBody.landscape ? '%PDF-1.4\nLANDSCAPE\n%%EOF\n' : '%PDF-1.4\nPORTRAIT\n%%EOF\n';
          const payload: PdfExportResponse = {
            hand_id: handId,
            mime_type: 'application/pdf',
            byte_len: raw.length,
            data_b64: btoa(raw),
          };
          return wrap(payload);
        }

        return Response.json(
          {
            ok: false,
            data: null,
            error: {
              code: 'PROTOCOL_ERROR',
              message: `Unhandled ${req.method} ${url.pathname}`,
              retryable: false,
            },
          },
          { status: 404 },
        );
      },
    });
    waveLBaseUrl = `http://127.0.0.1:${waveLServer.port}`;
  });

  afterAll(() => {
    waveLServer.stop(true);
  });

  beforeEach(() => {
    observed = [];
  });

  test('snapshot selector scoping and all 6 new ActKind variants serialize exact wire payloads', async () => {
    const client = createSahasraClient({
      baseUrl: waveLBaseUrl,
      bearerToken: 'wave-l-token',
    });

    const snap = await client.snapshot('h1', {
      mode: 'full',
      include_text: true,
      selector: '#main',
    });
    expect(snap.hand_id).toBe('h1');
    expect(snap.text).toBe('scoped(#main): @h1:e1 button "Save"');
    expect(observed[0]?.body).toEqual({
      mode: 'full',
      include_text: true,
      selector: '#main',
    });

    const actions: ActKind[] = [
      { kind: 'hover', handle: '@h1:e2' },
      { kind: 'select', handle: '@h1:e3', value: 'enterprise' },
      { kind: 'scroll', handle: '@h1:e4', delta_x: 0, delta_y: 420 },
      { kind: 'scroll', delta_y: -150 },
      { kind: 'wait_for_text', text: 'Order confirmed', absent: false, timeout_ms: 5000 },
      { kind: 'wait_for_url', pattern: '/checkout/complete', timeout_ms: 8000 },
      { kind: 'wait_for_selector', selector: '[data-status="ready"]', state: 'visible', timeout_ms: 3000 },
    ];

    const actRes = await client.act('h1', { actions: [actions[0]!] });
    expect(actRes.applied).toBe(1);
    expect(observed[1]?.body).toEqual({ actions: [{ kind: 'hover', handle: '@h1:e2' }] });

    const batchRes = await client.batch('h1', { actions });
    expect(batchRes.applied).toBe(7);
    expect(observed[2]?.body).toEqual({ actions });
  });

  test('dialog inspection and explicit resolution preserve empty prompt text', async () => {
    const client = createSahasraClient({ baseUrl: waveLBaseUrl });
    const status = await client.browserDialog('h1');
    expect(status.pending?.kind).toBe('prompt');
    expect(status.pending?.default_prompt).toBe('Guest');
    const resolution = await client.resolveBrowserDialog('h1', {
      dialog_id: 'dlg1', action: 'accept', text: '',
    });
    expect(resolution).toEqual({ hand_id: 'h1', dialog_id: 'dlg1', action: 'accept' });
    expect(observed.map(({ method, rawPath, body }) => [method, rawPath, body])).toEqual([
      ['GET', '/v1/hands/h1/dialog', undefined],
      ['POST', '/v1/hands/h1/dialog', { dialog_id: 'dlg1', action: 'accept', text: '' }],
    ]);
  });

  test('networkDetail encodes the Hand and opts in to body text', async () => {
    const client = createSahasraClient({ baseUrl: waveLBaseUrl });
    const metadata = await client.networkDetail('hand/dev 1', '42:1');
    expect(metadata.body).toEqual({ status: 'not_requested' });
    const detail = await client.networkDetail('hand/dev 1', '42:1', true);
    expect(detail.entry.request_id).toBe('42:1');
    expect(detail.body).toEqual({ status: 'text', text: '{"fixture":true}', truncated: false });
    expect(observed[1]?.rawPath).toBe(
      '/v1/hands/hand%2Fdev%201/network/detail?request_id=42%3A1&include_body=true',
    );
  });

  test('consoleLogs, networkLogs, captureScreenshot, and screenshot alias handle query params, payloads, encoding, and errors', async () => {
    const client = createSahasraClient({
      baseUrl: waveLBaseUrl,
      bearerToken: 'wave-l-token',
    });

    // 1. consoleLogs default + filtered query + path encoding
    const allConsole = await client.consoleLogs('h1');
    expect(allConsole.hand_id).toBe('h1');
    expect(allConsole.total_captured).toBe(2);
    expect(allConsole.entries).toHaveLength(2);
    expect(allConsole.entries[0]).toEqual({
      level: 'error',
      text: 'TypeError: Cannot read properties of undefined',
      timestamp_ms: 1_764_600_001_000,
      url: 'https://example.com/app.js',
      line: 142,
    });
    expect(allConsole.entries[1]?.url).toBeNull();
    expect(allConsole.entries[1]?.line).toBeNull();

    const consoleQuery: ConsoleQuery = { level: 'error', limit: 25, clear: true };
    const filteredConsole = await client.consoleLogs('hand/dev 1', consoleQuery);
    expect(filteredConsole.hand_id).toBe('hand/dev 1');
    expect(filteredConsole.entries).toHaveLength(1);
    expect(filteredConsole.entries[0]?.level).toBe('error');

    // 2. networkLogs default + filtered query
    const allNet = await client.networkLogs('h1');
    expect(allNet.hand_id).toBe('h1');
    expect(allNet.total_captured).toBe(12);
    expect(allNet.entries).toHaveLength(2);
    expect(allNet.entries[0]?.status).toBe(500);
    expect(allNet.entries[1]?.status).toBeNull();
    expect(allNet.entries[1]?.error_text).toBe('net::ERR_CONNECTION_REFUSED');

    const netQuery: NetworkQuery = {
      status_min: 400,
      url_contains: '/api/',
      failed_only: true,
      limit: 50,
      clear: false,
    };
    const filteredNet = await client.networkLogs('hand/dev 1', netQuery);
    expect(filteredNet.hand_id).toBe('hand/dev 1');

    // 3. captureScreenshot default + full options + screenshot alias
    const defaultShot = await client.captureScreenshot('h1');
    expect(defaultShot.hand_id).toBe('h1');
    expect(defaultShot.format).toBe('png');
    expect(defaultShot.mime_type).toBe('image/png');
    expect(defaultShot.width).toBe(1280);
    expect(defaultShot.height).toBe(720);
    expect(defaultShot.byte_len).toBe(16);
    expect(atob(defaultShot.data_b64)).toBe('mock-image-bytes');

    const customShot = await client.screenshot('hand/dev 1', {
      full_page: true,
      format: 'jpeg',
      quality: 82,
      selector: '#summary',
    });
    expect(customShot.hand_id).toBe('hand/dev 1');
    expect(customShot.format).toBe('jpeg');
    expect(customShot.mime_type).toBe('image/jpeg');
    expect(customShot.width).toBe(640);
    expect(customShot.height).toBe(2400);

    // 4. Error handling: 404 propagation & empty handId validation
    for (const [label, fn, expectedReqId] of [
      ['consoleLogs', () => client.consoleLogs('missing-hand'), 'req_wl_console_404'],
      ['networkLogs', () => client.networkLogs('missing-hand'), 'req_wl_network_404'],
      ['captureScreenshot', () => client.captureScreenshot('missing-hand'), 'req_wl_shot_404'],
    ] as const) {
      try {
        await fn();
        throw new Error(`Expected 404 on ${label}`);
      } catch (err) {
        expect(isSahasraApiError(err)).toBe(true);
        if (isSahasraApiError(err)) {
          expect(err.code).toBe('HAND_NOT_FOUND');
          expect(err.httpStatus).toBe(404);
          expect(err.requestId).toBe(expectedReqId);
        }
      }
    }

    for (const fn of [
      () => client.consoleLogs(''),
      () => client.networkLogs(''),
      () => client.captureScreenshot(''),
      () => client.screenshot(''),
    ]) {
      try {
        await fn();
        throw new Error('Expected INVALID_CONFIG for empty handId');
      } catch (err) {
        expect(isSahasraApiError(err)).toBe(true);
        if (isSahasraApiError(err)) {
          expect(err.code).toBe('INVALID_CONFIG');
        }
      }
    }

    // Verify exact URLs, query serialization, bodies, and auth headers
    expect(observed.every((r) => r.auth === 'Bearer wave-l-token')).toBe(true);
    expect(observed[0]?.method).toBe('GET');
    expect(observed[0]?.rawPath).toBe('/v1/hands/h1/console');
    expect(observed[1]?.pathname).toBe('/v1/hands/hand%2Fdev%201/console');
    expect(observed[1]?.searchParams).toEqual({
      level: 'error',
      limit: '25',
      clear: 'true',
    });
    expect(observed[2]?.rawPath).toBe('/v1/hands/h1/network');
    expect(observed[3]?.pathname).toBe('/v1/hands/hand%2Fdev%201/network');
    expect(observed[3]?.searchParams).toEqual({
      status_min: '400',
      url_contains: '/api/',
      failed_only: 'true',
      limit: '50',
      clear: 'false',
    });
    expect(observed[4]?.method).toBe('POST');
    expect(observed[4]?.rawPath).toBe('/v1/hands/h1/screenshot');
    expect(observed[4]?.body).toEqual({});
    expect(observed[5]?.method).toBe('POST');
    expect(observed[5]?.pathname).toBe('/v1/hands/hand%2Fdev%201/screenshot');
    expect(observed[5]?.body).toEqual({
      full_page: true,
      format: 'jpeg',
      quality: 82,
      selector: '#summary',
    });
  });

  test('Wave M: snapshot include_iframes/includeIframes, upload action, and capturePdf / pdf alias', async () => {
    const client = createSahasraClient({
      baseUrl: waveLBaseUrl,
      bearerToken: 'wave-l-token',
    });

    // 1. Snapshot with snake_case include_iframes and camelCase includeIframes alias
    await client.snapshot('h1', {
      mode: 'full',
      include_iframes: true,
      selector: '#frame-wrap',
    });
    expect(observed[0]?.body).toEqual({
      mode: 'full',
      include_iframes: true,
      selector: '#frame-wrap',
    });

    await client.snapshot('h1', {
      mode: 'full',
      includeIframes: true,
    });
    expect(observed[1]?.body).toEqual({
      mode: 'full',
      include_iframes: true,
    });
    expect((observed[1]?.body as Record<string, unknown>)['includeIframes']).toBeUndefined();

    // 2. Upload action in act() and batch()
    const uploadAction: ActKind = {
      kind: 'upload',
      handle: '@h1:e7',
      files: ['/tmp/invoice.pdf', '/tmp/receipt.png'],
    };
    const actRes = await client.act('h1', { actions: [uploadAction] });
    expect(actRes.applied).toBe(1);
    expect(observed[2]?.body).toEqual({ actions: [uploadAction] });

    const batchRes = await client.batch('h1', {
      actions: [uploadAction, { kind: 'click', handle: '@h1:e8' }],
    });
    expect(batchRes.applied).toBe(2);
    expect(observed[3]?.body).toEqual({
      actions: [uploadAction, { kind: 'click', handle: '@h1:e8' }],
    });

    // 3. capturePdf default + options + pdf alias
    const defaultPdf = await client.capturePdf('h1');
    expect(defaultPdf.hand_id).toBe('h1');
    expect(defaultPdf.mime_type).toBe('application/pdf');
    expect(atob(defaultPdf.data_b64)).toContain('%PDF-1.4\nPORTRAIT');
    expect(defaultPdf.byte_len).toBe(atob(defaultPdf.data_b64).length);
    expect(observed[4]?.method).toBe('POST');
    expect(observed[4]?.rawPath).toBe('/v1/hands/h1/pdf');
    expect(observed[4]?.body).toEqual({});

    const customPdfReq: PdfExportRequest = {
      landscape: true,
      print_background: false,
      scale: 1.25,
      page_ranges: '1-3',
      prefer_css_page_size: true,
    };
    const customPdf = await client.pdf('hand/dev 1', customPdfReq);
    expect(customPdf.hand_id).toBe('hand/dev 1');
    expect(customPdf.mime_type).toBe('application/pdf');
    expect(atob(customPdf.data_b64)).toContain('%PDF-1.4\nLANDSCAPE');
    expect(observed[5]?.method).toBe('POST');
    expect(observed[5]?.pathname).toBe('/v1/hands/hand%2Fdev%201/pdf');
    expect(observed[5]?.body).toEqual(customPdfReq);

    // 4. Error handling: 404 propagation & empty handId validation
    try {
      await client.capturePdf('missing-hand');
      throw new Error('Expected 404 on capturePdf');
    } catch (err) {
      expect(isSahasraApiError(err)).toBe(true);
      if (isSahasraApiError(err)) {
        expect(err.code).toBe('HAND_NOT_FOUND');
        expect(err.httpStatus).toBe(404);
        expect(err.requestId).toBe('req_wm_pdf_404');
      }
    }

    for (const fn of [() => client.capturePdf(''), () => client.pdf('')]) {
      try {
        await fn();
        throw new Error('Expected INVALID_CONFIG for empty handId');
      } catch (err) {
        expect(isSahasraApiError(err)).toBe(true);
        if (isSahasraApiError(err)) {
          expect(err.code).toBe('INVALID_CONFIG');
        }
      }
    }
  });
});

describe('Issue #45 — TypeScript SDK wire DTO parity & legacy normalization', () => {
  let parityServer: ReturnType<typeof Bun.serve>;
  let parityBaseUrl = '';
  const observed: Array<{ method: string; pathname: string; body: unknown }> = [];

  beforeAll(() => {
    parityServer = Bun.serve({
      hostname: '127.0.0.1',
      port: 0,
      async fetch(req: Request): Promise<Response> {
        const url = new URL(req.url);
        const text = req.method === 'GET' ? '' : await req.text();
        const body = text.trim().length > 0 ? (JSON.parse(text) as unknown) : undefined;
        observed.push({ method: req.method, pathname: url.pathname, body });

        const ok = (data: unknown, status = 200) =>
          new Response(
            JSON.stringify({
              ok: true,
              data,
              error: null,
              meta: { request_id: 'req_issue45', daemon_version: '1.3.4' },
            }),
            { status, headers: { 'content-type': 'application/json' } },
          );

        if (req.method === 'POST' && url.pathname === '/v1/dags/runs') {
          return ok(
            makeDagRunSummary('dag_p45', {
              workflow_name: 'parity-dag',
              state: 'completed',
              pending_gates: [],
            }),
            201,
          );
        }
        if (req.method === 'POST' && url.pathname === '/v1/multicursor/groups') {
          return ok(
            makeMultiCursorGroupSummary('mc_p45', {
              leader: 'h1',
              followers: ['h2', 'h3'],
              broadcasts_sent: 0,
            }),
            201,
          );
        }
        if (req.method === 'POST' && url.pathname === '/v1/multicursor/groups/mc_p45/broadcast') {
          return ok(makeBroadcastReceipt('mc_p45'));
        }
        if (req.method === 'POST' && url.pathname === '/v1/enclaves/p45/proxy/start') {
          return ok(makeEnclaveProxyStatus('p45'));
        }
        if (req.method === 'POST' && url.pathname === '/v1/scripts') {
          return ok({
            name: 'legacy-pipe',
            kind: 'protocol_pipeline',
            description: 'normalized',
            source: 'user',
            pipeline: (body as { pipeline?: unknown })?.pipeline ?? null,
            tags: [],
            updated_at: ISO_NOW,
          });
        }
        if (req.method === 'POST' && url.pathname === '/v1/hands/script/run') {
          return ok({
            run_id: 'srun_p45',
            script_name: null,
            kind: 'protocol_pipeline',
            enclave: 'default',
            ok: true,
            browser_launched: false,
            hand_id: null,
            takeover_token: null,
            handoff_action: 'done',
            checkout_url: null,
            order_id: null,
            extracted_vars: { req_id: 'r-1' },
            steps: [
              {
                name: 'legacy_step_1',
                method: 'GET',
                url: 'https://shop.example/ping',
                status_code: 200,
                latency_ms: 4,
                extracted_keys: ['req_id'],
                error: null,
              },
            ],
            total_latency_ms: 4,
            error: null,
          });
        }
        if (req.method === 'POST' && url.pathname === '/v1/schedules') {
          return ok({
            schedule_id: 'sch_p45',
            name: 'legacy-sched',
            enclave: 'default',
            url: 'https://shop.example/drop',
            state: 'waiting',
            created_at: ISO_NOW,
            updated_at: ISO_NOW,
          });
        }
        if (req.method === 'POST' && url.pathname === '/v1/hands/h1/hibernate') {
          return ok({
            hand_id: 'h1',
            previous_state: 'running',
            state: 'hibernated',
            child_processes: 0,
            rss_mb: 0,
            checkpoint_saved: true,
            url: 'https://example.com',
            cookies_saved: 4,
            local_storage_keys: 7,
          });
        }
        if (req.method === 'POST' && url.pathname === '/v1/shutdown') {
          return ok({
            shutting_down: true,
            closed_hands: 3,
          });
        }
        return new Response('not found', { status: 404 });
      },
    });
    parityBaseUrl = `http://127.0.0.1:${parityServer.port}`;
  });

  afterAll(() => {
    parityServer.stop(true);
  });

  beforeEach(() => {
    observed.length = 0;
  });

  test('normalizes flat & legacy DAG, Multi-Cursor, Proxy, Pipeline, Hibernate, and Shutdown wire contracts', async () => {
    const client = new SahasraClient({ baseUrl: parityBaseUrl });

    // 1. Flat DagNodeSpec + name
    const flatDag = await client.startDagRun({
      name: 'parity-dag',
      concurrency: 2,
      enclave: 'ops',
      nodes: [
        {
          id: 'b1',
          kind: 'browser',
          enclave: 'ops',
          url: 'https://example.com',
          actions: [{ kind: 'wait_ms', ms: 10 }],
        },
        {
          id: 'g1',
          kind: 'approval',
          prompt: 'Ship?',
          depends_on: ['b1'],
        },
      ],
    });
    expect(flatDag.state).toBe('completed');
    expect(observed[0]?.body).toEqual({
      name: 'parity-dag',
      concurrency: 2,
      enclave: 'ops',
      nodes: [
        {
          id: 'b1',
          kind: 'browser',
          enclave: 'ops',
          url: 'https://example.com',
          actions: [{ kind: 'wait_ms', ms: 10 }],
        },
        {
          id: 'g1',
          kind: 'approval',
          prompt: 'Ship?',
          depends_on: ['b1'],
        },
      ],
    });

    // 2. Multi-Cursor string follower + legacy variables -> vars & broadcast legacy variables -> extra_vars
    await client.createMultiCursorGroup({
      group_id: 'mc_p45',
      leader: 'h1',
      followers: [
        'h2',
        {
          hand_id: 'h3',
          enclave: 'sales',
          variables: { a: 'old', b: 'from-legacy' },
          vars: { a: 'explicit-wins' },
          secrets: { token: 'sec' },
        },
      ],
    });
    expect(observed[1]?.body).toEqual({
      group_id: 'mc_p45',
      leader: 'h1',
      followers: [
        { hand_id: 'h2' },
        {
          hand_id: 'h3',
          enclave: 'sales',
          vars: { a: 'explicit-wins', b: 'from-legacy' },
          secrets: { token: 'sec' },
        },
      ],
    });

    const bcast = await client.broadcastMultiCursor('mc_p45', {
      action: { kind: 'key', key: 'Enter' },
      variables: { h2: { coupon: 'LEGACY20' } },
      extra_vars: { region: 'us' },
      extra_secrets: { pin: '1234' },
    });
    expect(bcast.deliveries).toHaveLength(4);
    expect(observed[2]?.body).toEqual({
      action: { kind: 'key', key: 'Enter' },
      extra_vars: { coupon: 'LEGACY20', region: 'us' },
      extra_secrets: { pin: '1234' },
    });

    // 3. Proxy flat upstream_username overrides basic_auth, basic_auth fills missing password
    await client.startEnclaveProxy('p45', {
      upstream_endpoint: 'http://proxy.local:8080',
      upstream_username: 'explicit-user',
      basic_auth: { username: 'legacy-user', password: 'legacy-password' },
      routing_mode: 'proxy',
    });
    expect(observed[3]?.body).toEqual({
      upstream_endpoint: 'http://proxy.local:8080',
      upstream_username: 'explicit-user',
      upstream_password: 'legacy-password',
      routing_mode: 'proxy',
    });

    // 4. ProtocolPipelineStep legacy id -> name & extract_headers -> extract_header across saveScript, runScript, createSchedule
    const legacyStep = {
      id: 'legacy_step_1',
      method: 'GET',
      url: 'https://shop.example/ping',
      extract_headers: { req_id: 'x-request-id', trace: 'x-trace-id' },
      extract_header: { req_id: 'x-explicit-id' },
    } as unknown as ProtocolPipelineStep;

    await client.saveScript({
      name: 'legacy-pipe',
      kind: 'protocol_pipeline',
      pipeline: { steps: [legacyStep] },
    });
    expect(observed[4]?.body).toEqual({
      name: 'legacy-pipe',
      kind: 'protocol_pipeline',
      pipeline: {
        steps: [
          {
            name: 'legacy_step_1',
            method: 'GET',
            url: 'https://shop.example/ping',
            extract_header: { req_id: 'x-explicit-id', trace: 'x-trace-id' },
          },
        ],
      },
    });

    const runRes = await client.runScript({
      kind: 'protocol_pipeline',
      pipeline: { steps: [legacyStep] },
    });
    expect(runRes.steps[0]).toEqual({
      name: 'legacy_step_1',
      method: 'GET',
      url: 'https://shop.example/ping',
      status_code: 200,
      latency_ms: 4,
      extracted_keys: ['req_id'],
      error: null,
    });
    expect(observed[5]?.body).toEqual({
      kind: 'protocol_pipeline',
      pipeline: {
        steps: [
          {
            name: 'legacy_step_1',
            method: 'GET',
            url: 'https://shop.example/ping',
            extract_header: { req_id: 'x-explicit-id', trace: 'x-trace-id' },
          },
        ],
      },
    });

    await client.createSchedule({
      name: 'legacy-sched',
      url: 'https://shop.example/drop',
      trigger: { kind: 'poll', interval_ms: 1000 },
      execution_profile: 'script_pipeline',
      script_pipeline: { steps: [legacyStep] },
    });
    expect((observed[6]?.body as { script_pipeline: unknown }).script_pipeline).toEqual({
      steps: [
        {
          name: 'legacy_step_1',
          method: 'GET',
          url: 'https://shop.example/ping',
          extract_header: { req_id: 'x-explicit-id', trace: 'x-trace-id' },
        },
      ],
    });

    // 5. Minimal sahasrad HibernateResponse (no pid) and ShutdownResponse (no status)
    const hib = await client.hibernateHand('h1');
    expect(hib.pid).toBeUndefined();
    expect(hib.cookies_saved).toBe(4);
    expect(hib.local_storage_keys).toBe(7);

    const sd = await client.shutdownDaemon();
    expect(sd.shutting_down).toBe(true);
    expect(sd.closed_hands).toBe(3);
    expect(sd.status).toBeUndefined();
  });
});
