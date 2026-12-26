import type {
  AuditExportFormat,
  AuditExportResponseDto,
  AuditRecordDto,
  CapturedHttpExchangeSummary,
  CloudNodeSpecDto,
  ConfigReloadResponseDto,
  DaemonEvent,
  DagRunSummaryDto,
  DesktopWindowInfoDto,
  Edition,
  EnclaveIsolationReportDto,
  EnclaveProxyStatusDto,
  EngineMatrixReportDto,
  EntitlementCapability,
  FleetSnapshotDto,
  GovernorEvictionCandidateDto,
  GovernorWatermark,
  HandSummary,
  HealthResponse,
  HumanInputKind,
  IsolationLevelDto,
  LeakCheckAssertionDto,
  LicenseStatusResponse,
  MultiCursorGroupDto,
  OtaAutoPolicyDto,
  OtaStatusResponseDto,
  OverflowModeDto,
  PreflightCheckItemDto,
  RamGovernorStatusDto,
  RbacRoleDto,
  RbacStatusDto,
  RbacTokenSummaryDto,
  ScheduleTaskSummaryDto,
  ScriptRecordDto,
  ScriptRecordingStatus,
  ScriptSummaryDto,
  StopScriptRecordingResponse,
  SwarmRunDto,
  SwarmSummary,
} from '../types/control-plane';

export interface EditionTierSpec {
  id: Edition;
  name: string;
  tagline: string;
  pricing_hypothesis: string;
  audience: string;
  badge_accent: 'jade' | 'gold' | 'violet' | 'azure';
  highlights: string[];
  sample_key: string | null;
}

export const EDITION_ORDER: readonly Edition[] = [
  'community',
  'pro',
  'team',
  'cloud_hybrid',
] as const;

export const EDITION_CATALOG: readonly EditionTierSpec[] = [
  {
    id: 'community',
    name: 'Community',
    tagline: 'Zero-crippled open-core local runtime',
    pricing_hypothesis: 'Free · Apache-2.0 Core',
    audience: 'Open-source developers & local builders',
    badge_accent: 'jade',
    highlights: [
      'Full sahasrad UDS control plane, CLI & Ratatui top',
      'Complete Swarm Grid, multi-cursor overlay & Zero-restart Takeover',
      'Standard MCP bridge (Claude Code, Codex, OpenClaw)',
      'Local Enclaves, RAM Budget Governor & Session Resume',
    ],
    sample_key: null,
  },
  {
    id: 'pro',
    name: 'Pro',
    tagline: 'Power-user desktop mastery & semantic sync',
    pricing_hypothesis: '$49–$99 one-time (early hypothesis)',
    audience: 'Heavy Vibe Coders, indie builders & solo QA',
    badge_accent: 'gold',
    highlights: [
      'Semantic Human Multi-Cursor sync (`sahasra sync`) across layouts',
      'Encrypted local Vault snapshot backups & Enclave template library',
      'Interactive L2 network audit replay & asset cache inspector',
      'Offline Ed25519 perpetual key — zero mandatory cloud telemetry',
    ],
    sample_key: 'SHSR-PRO-2026Q4-LOCALDEV-ED25519PREVIEW9A4F',
  },
  {
    id: 'team',
    name: 'Team',
    tagline: 'Policy governance, RBAC & compliance audit',
    pricing_hypothesis: '$19–$39 / seat / mo (early hypothesis)',
    audience: 'Engineering, QA & automation ops teams',
    badge_accent: 'violet',
    highlights: [
      'Signed shared Enclave policy bundles & mandatory approval gates',
      'Centralized L1/L2/L3 network compliance & takeover audit trails',
      'Role-based access control for supervised & human-only Enclaves',
      'Org-wide seat management with air-gapped license bundles',
    ],
    sample_key: 'SHSR-TEAM-2026Q4-ENGSEATS10-ED25519PREVIEW7C2B',
  },
  {
    id: 'cloud_hybrid',
    name: 'Cloud Hybrid',
    tagline: 'Local-first contract, elastic cloud spillover',
    pricing_hypothesis: 'Usage-based burst compute (early hypothesis)',
    audience: 'High-concurrency & unattended swarm teams',
    badge_accent: 'azure',
    highlights: [
      'Identical `enclave.toml` & `swarm-dag.toml` contract locally and in cloud',
      'Transparent burst spillover to managed remote Hand pools under RAM pressure',
      'Remote Live Takeover relay into the exact same Swarm Grid card',
      'Unified local + cloud budget telemetry & checkpoint sync',
    ],
    sample_key: 'SHSR-CLOUD-2026Q4-HYBRIDPOOL-ED25519PREVIEW5E8D',
  },
] as const;

const ALL_CAPABILITIES: readonly Omit<EntitlementCapability, 'enabled'>[] = [
  {
    id: 'core.swarm_grid',
    label: 'Swarm Grid & Zero-restart Takeover',
    min_edition: 'community',
    description: '2x2 / 3x2 / 3x3 live observation, colored virtual cursors, and Esc handback.',
  },
  {
    id: 'core.mcp_uds',
    label: 'Agent-Agnostic MCP & UDS Control Plane',
    min_edition: 'community',
    description: 'Connect Claude Code, Codex, OpenClaw, and local CLI Hands over 0600 UDS.',
  },
  {
    id: 'core.ram_governor',
    label: 'RAM Budget Governor & Session Resume',
    min_edition: 'community',
    description: 'Soft/hard memory watermarks, admission control, and idle checkpoint hibernation.',
  },
  {
    id: 'pro.semantic_sync',
    label: 'Semantic Multi-Cursor Sync (`sahasra sync`)',
    min_edition: 'pro',
    description: 'Synchronize leader actions across isolated Hands with template variables & jitter.',
  },
  {
    id: 'pro.vault_templates',
    label: 'Encrypted Vault Backups & Audit Replay',
    min_edition: 'pro',
    description: 'Portable encrypted Enclave bundles and L2 traffic inspection timelines.',
  },
  {
    id: 'team.policy_rbac',
    label: 'Team Enclave Governance & RBAC',
    min_edition: 'team',
    description: 'Signed team policy packs, centralized compliance exports, and approval workflows.',
  },
  {
    id: 'cloud.hybrid_burst',
    label: 'Cloud Hybrid Hand Pool Spillover',
    min_edition: 'cloud_hybrid',
    description: 'Burst overflow Hands into managed remote runners with live remote Takeover.',
  },
];

export function editionRank(edition: Edition): number {
  return EDITION_ORDER.indexOf(edition);
}

export function editionDisplayName(edition: Edition): string {
  switch (edition) {
    case 'community':
      return 'Community';
    case 'pro':
      return 'Pro';
    case 'team':
      return 'Team';
    case 'cloud_hybrid':
      return 'Cloud Hybrid';
  }
}

export function editionMaxSwarmConcurrency(edition: Edition): number {
  switch (edition) {
    case 'community':
      return 6;
    case 'pro':
      return 12;
    case 'team':
      return 24;
    case 'cloud_hybrid':
      return 64;
  }
}

export function buildLicenseStatus(
  edition: Edition,
  options?: { licenseId?: string | null; holder?: string | null; note?: string }
): LicenseStatusResponse {
  const rank = editionRank(edition);
  const capabilities: EntitlementCapability[] = ALL_CAPABILITIES.map((cap) => ({
    ...cap,
    enabled: editionRank(cap.min_edition) <= rank,
  }));

  return {
    edition,
    display_name: editionDisplayName(edition),
    license_id: options?.licenseId ?? (edition === 'community' ? null : `LIC-${edition.toUpperCase()}-PREVIEW`),
    holder: options?.holder ?? (edition === 'community' ? 'Local Open-Core Workstation' : 'Preview Evaluation Operator'),
    issuer: edition === 'community' ? 'Sahasra Open-Core (Apache-2.0)' : 'Sahasra Offline Ed25519 Preview',
    signature_valid: true,
    offline_verified: true,
    expires_at: edition === 'community' || edition === 'pro' ? null : '2027-12-01T00:00:00Z',
    seats: edition === 'team' ? 10 : edition === 'cloud_hybrid' ? 25 : 1,
    capabilities,
    verification_note:
      options?.note ??
      (edition === 'community'
        ? 'Running Apache-2.0 Community Edition with full local Swarm Grid and Zero-restart Takeover enabled.'
        : 'Previewing tier entitlements locally. Production keys are verified offline via Ed25519 inside sahasrad.'),
  };
}

export interface LicensePreviewValidation {
  ok: boolean;
  edition?: Edition;
  licenseId?: string;
  message: string;
}

/**
 * Validates the offline license token structure in the UI preview.
 * Real cryptographic Ed25519 verification executes inside `sahasra-core` / `sahasrad`.
 */
export function validateOfflineLicensePreview(rawKey: string): LicensePreviewValidation {
  const trimmed = rawKey.trim().toUpperCase();
  if (!trimmed) {
    return {
      ok: false,
      message: 'Paste a signed Sahasra offline key (e.g. SHSR-PRO-...) or select a preview tier below.',
    };
  }

  const pattern = /^SHSR-(PRO|TEAM|CLOUD)-([A-Z0-9]{4,12})-([A-Z0-9]{4,16})-([A-Z0-9]{10,64})$/;
  const match = pattern.exec(trimmed);
  if (!match) {
    return {
      ok: false,
      message:
        'Invalid token format. Expected SHSR-<PRO|TEAM|CLOUD>-<CYCLE>-<ORG>-<SIGNATURE> (offline Ed25519 envelope).',
    };
  }

  const tierToken = match[1];
  const cycle = match[2];
  const org = match[3];
  const edition: Edition =
    tierToken === 'PRO' ? 'pro' : tierToken === 'TEAM' ? 'team' : 'cloud_hybrid';

  return {
    ok: true,
    edition,
    licenseId: `SHSR-${tierToken}-${cycle}-${org}`,
    message: `Envelope structure valid for ${editionDisplayName(edition)} (UI preview mode; daemon Ed25519 signature check runs on live sahasrad).`,
  };
}

export const INITIAL_DEMO_SWARM: SwarmSummary = {
  swarm_id: 'sw_01JEV7P2',
  name: 'market-brief',
  status: 'Running',
  completed: 24,
  running: 5,
  paused: 1,
  failed: 0,
  total: 30,
  concurrency: 6,
};

export const INITIAL_DEMO_HANDS: HandSummary[] = [
  {
    hand_id: 'h1',
    uuid: '019381a4-7b2c-7e11-9a10-4f88c2100a01',
    name: 'GitHub',
    enclave: 'research',
    kind: 'browser',
    engine_mode: 'full',
    interaction_mode: 'observe',
    policy: 'autonomous',
    state: 'Running',
    pause_reason: null,
    url: 'https://github.com/EazyLee30/sahasra/pulls',
    title: 'Pull Requests · sahasra',
    rss_mb: 164,
    snapshot_rev: 14,
    agent_label: 'claude-code',
    last_action: '@h1:e14 act',
    chromium_pid: 48301,
    cursor: {
      actor: 'agent',
      agent_label: 'claude-code',
      color_token: 'jade',
      x: 740,
      y: 370,
      viewport_w: 1280,
      viewport_h: 720,
      action: 'click',
      target_ref: '@h1:e14',
      label: 'Review Diff',
      updated_at: '2026-12-01T15:28:10Z',
    },
    updated_at: '2026-12-01T15:28:10Z',
  },
  {
    hand_id: 'h2',
    uuid: '019381a4-7b2c-7e11-9a10-4f88c2100a02',
    name: 'arXiv',
    enclave: 'research',
    kind: 'browser',
    engine_mode: 'eco',
    interaction_mode: 'observe',
    policy: 'autonomous',
    state: 'Running',
    pause_reason: null,
    url: 'https://arxiv.org/abs/2604.01942',
    title: 'Multi-Agent Browser Execution Telemetry',
    rss_mb: 68,
    snapshot_rev: 9,
    agent_label: 'codex',
    last_action: 'extract diff',
    chromium_pid: 48308,
    cursor: {
      actor: 'agent',
      agent_label: 'codex',
      color_token: 'azure',
      x: 860,
      y: 448,
      viewport_w: 1280,
      viewport_h: 720,
      action: 'scroll',
      target_ref: '@h2:e9',
      label: 'Abstract',
      updated_at: '2026-12-01T15:28:11Z',
    },
    updated_at: '2026-12-01T15:28:11Z',
  },
  {
    hand_id: 'h3',
    uuid: '019381a4-7b2c-7e11-9a10-4f88c2100a03',
    name: 'Notion',
    enclave: 'work',
    kind: 'browser',
    engine_mode: 'full',
    interaction_mode: 'takeover',
    policy: 'supervised',
    state: 'Paused',
    pause_reason: 'Takeover',
    url: 'https://www.notion.so/sahasra/release-approval',
    title: 'Release Sign-off · 2FA Gate',
    rss_mb: 192,
    snapshot_rev: 18,
    agent_label: 'claude-code',
    last_action: 'Approval gate',
    takeover_reason: 'Supervised policy hit on /release-approval — human approval & 2FA confirmation required.',
    takeover_category: 'approval',
    takeover_token: 'tk_01JEV8A3',
    agent_queue_depth: 2,
    chromium_pid: 48312,
    cursor: {
      actor: 'human',
      agent_label: 'Human',
      color_token: 'amber',
      x: 560,
      y: 480,
      viewport_w: 1280,
      viewport_h: 720,
      action: 'hover',
      target_ref: '@h3:e21',
      label: 'Approve',
      updated_at: '2026-12-01T15:28:12Z',
    },
    updated_at: '2026-12-01T15:28:12Z',
  },
  {
    hand_id: 'h4',
    uuid: '019381a4-7b2c-7e11-9a10-4f88c2100a04',
    name: 'API Spec',
    enclave: 'research',
    kind: 'browser',
    engine_mode: 'eco',
    interaction_mode: 'observe',
    policy: 'autonomous',
    state: 'Running',
    pause_reason: null,
    url: 'https://docs.rs/rmcp/latest/rmcp/',
    title: 'rmcp — Rust Documentation',
    rss_mb: 72,
    snapshot_rev: 11,
    agent_label: 'codex',
    last_action: 'snapshot ok',
    chromium_pid: 48319,
    cursor: {
      actor: 'agent',
      agent_label: 'codex',
      color_token: 'emerald',
      x: 680,
      y: 295,
      viewport_w: 1280,
      viewport_h: 720,
      action: 'click',
      target_ref: '@h4:e6',
      label: 'ToolRouter',
      updated_at: '2026-12-01T15:28:12Z',
    },
    updated_at: '2026-12-01T15:28:12Z',
  },
  {
    hand_id: 'h5',
    uuid: '019381a4-7b2c-7e11-9a10-4f88c2100a05',
    name: 'Staging',
    enclave: 'staging',
    kind: 'browser',
    engine_mode: 'full',
    interaction_mode: 'observe',
    policy: 'supervised',
    state: 'Running',
    pause_reason: null,
    url: 'https://staging.sahasra.internal/deploy/checks',
    title: 'Staging Pipeline · Checks',
    rss_mb: 178,
    snapshot_rev: 7,
    agent_label: 'openclaw',
    last_action: 'observe 3fps',
    chromium_pid: 48325,
    cursor: {
      actor: 'agent',
      agent_label: 'openclaw',
      color_token: 'violet',
      x: 910,
      y: 355,
      viewport_w: 1280,
      viewport_h: 720,
      action: 'type',
      target_ref: '@h5:e11',
      label: 'Filter Logs',
      updated_at: '2026-12-01T15:28:13Z',
    },
    updated_at: '2026-12-01T15:28:13Z',
  },
  {
    hand_id: 'h6',
    uuid: '019381a4-7b2c-7e11-9a10-4f88c2100a06',
    name: 'CLI Hand',
    enclave: 'work',
    kind: 'cli',
    engine_mode: 'cli',
    interaction_mode: 'observe',
    policy: 'autonomous',
    state: 'Running',
    pause_reason: null,
    url: 'exec://enclave/work/claude',
    title: 'Unified CLI Hand · work enclave',
    rss_mb: 44,
    snapshot_rev: 5,
    agent_label: 'sahasra-exec',
    last_action: 'shared enclave',
    chromium_pid: 48330,
    cli_command: [
      '$ sahasra exec',
      '  --enclave work',
      '  -- claude -p "summarize diff"',
    ],
    cursor: null,
    updated_at: '2026-12-01T15:28:13Z',
  },
  {
    hand_id: 'h7',
    uuid: '019381a4-7b2c-7e11-9a10-4f88c2100a07',
    name: 'Pricing A',
    enclave: 'research',
    kind: 'browser',
    engine_mode: 'full',
    interaction_mode: 'headless',
    policy: 'autonomous',
    state: 'Running',
    pause_reason: null,
    url: 'https://vendor-a.example.com/pricing',
    title: 'Vendor A · Enterprise Plans',
    rss_mb: 152,
    snapshot_rev: 6,
    agent_label: 'swarm-worker',
    last_action: 'diff +4 nodes',
    chromium_pid: 48341,
    cursor: {
      actor: 'agent',
      agent_label: 'swarm-worker',
      color_token: 'jade',
      x: 520,
      y: 410,
      viewport_w: 1280,
      viewport_h: 720,
      action: 'click',
      target_ref: '@h7:e4',
      label: 'Annual Toggle',
      updated_at: '2026-12-01T15:28:14Z',
    },
    updated_at: '2026-12-01T15:28:14Z',
  },
  {
    hand_id: 'h8',
    uuid: '019381a4-7b2c-7e11-9a10-4f88c2100a08',
    name: 'Billing QA',
    enclave: 'work',
    kind: 'browser',
    engine_mode: 'full',
    interaction_mode: 'headless',
    policy: 'supervised',
    state: 'Hibernated',
    pause_reason: null,
    url: 'https://dashboard.stripe.com/test/subscriptions',
    title: 'Stripe Test Subscriptions',
    rss_mb: 0,
    snapshot_rev: 8,
    checkpoint_rev: 8,
    agent_label: 'codex',
    last_action: 'checkpoint rev=8',
    chromium_pid: null,
    cursor: null,
    updated_at: '2026-12-01T15:24:00Z',
  },
  {
    hand_id: 'h9',
    uuid: '019381a4-7b2c-7e11-9a10-4f88c2100a09',
    name: 'Changelog',
    enclave: 'default',
    kind: 'browser',
    engine_mode: 'eco',
    interaction_mode: 'observe',
    policy: 'autonomous',
    state: 'Running',
    pause_reason: null,
    url: 'https://tauri.app/release/tauri-2/',
    title: 'Tauri v2 Release Notes',
    rss_mb: 64,
    snapshot_rev: 4,
    agent_label: 'claude-code',
    last_action: 'wait selector',
    chromium_pid: 48356,
    cursor: {
      actor: 'agent',
      agent_label: 'claude-code',
      color_token: 'emerald',
      x: 790,
      y: 260,
      viewport_w: 1280,
      viewport_h: 720,
      action: 'hover',
      target_ref: '@h9:e3',
      label: 'Capabilities',
      updated_at: '2026-12-01T15:28:14Z',
    },
    updated_at: '2026-12-01T15:28:14Z',
  },
];

export function computeDemoHealth(hands: HandSummary[], edition: Edition): HealthResponse {
  const usedMb = hands.reduce((acc, hand) => acc + hand.rss_mb, 0);
  const limitMb = 2048;
  const ratio = Math.min(1, usedMb / limitMb);
  const watermark = ratio >= 0.85 ? 'hard' : ratio >= 0.7 ? 'soft' : 'normal';
  const activeHands = hands.filter(
    (h) => h.state === 'Running' || h.state === 'Paused' || h.state === 'Starting'
  ).length;

  return {
    status: 'ok',
    daemon_connected: false,
    daemon_version: '0.1.0-alpha',
    pid: 48210,
    uptime_sec: 4328,
    socket_path: '~/.sahasra/sahasrad.sock',
    transport: 'fixture',
    latency_ms: 0.4,
    available_engines: ['full', 'eco', 'cli'],
    active_hands: activeHands,
    max_hands: 12,
    ram_budget: {
      used_mb: usedMb,
      limit_mb: limitMb,
      ratio,
      watermark,
      soft_watermark_ratio: 0.7,
      hard_watermark_ratio: 0.85,
      last_eviction_hand_id: 'h8',
    },
    edition,
    driver: 'simulated',
  };
}

export const INITIAL_DEMO_EVENTS: DaemonEvent[] = [
  {
    seq: 1087,
    ts: '2026-12-01T15:28:08.110Z',
    type: 'cursor.action',
    hand_id: 'h1',
    payload: {
      actor: 'agent',
      agent_label: 'claude-code',
      color_token: 'jade',
      action: 'click',
      x: 740,
      y: 370,
      target_ref: '@h1:e14',
      label: 'Review Diff',
    },
  },
  {
    seq: 1088,
    ts: '2026-12-01T15:28:11.420Z',
    type: 'takeover.requested',
    hand_id: 'h3',
    payload: {
      requested_by: 'policy',
      category: 'approval',
      reason: 'Supervised gate on /release-approval',
      url: 'https://www.notion.so/sahasra/release-approval',
      urgent: true,
    },
  },
  {
    seq: 1089,
    ts: '2026-12-01T15:28:13.005Z',
    type: 'swarm.progress',
    hand_id: null,
    payload: {
      swarm_id: 'sw_01JEV7P2',
      status: 'Running',
      completed: 24,
      running: 5,
      paused: 1,
      failed: 0,
      total: 30,
      active_hand_ids: ['h1', 'h2', 'h3', 'h4', 'h5', 'h6'],
    },
  },
];

/**
 * Non-secret demo placeholders per enclave used by Multi-Cursor template preview.
 * Real Vault secrets are resolved only inside `sahasrad` and redacted in UI telemetry.
 */
export const DEMO_ENCLAVE_TEMPLATE_VARS: Record<string, Record<string, string>> = {
  default: {
    email: 'demo-user@default.sahasra.local',
    totp: '482910',
    env: 'local-default',
    handle: '@default-op',
  },
  research: {
    email: 'researcher@research.sahasra.local',
    totp: '731904',
    env: 'research-sandbox',
    handle: '@research-bot',
  },
  work: {
    email: 'operator@work.sahasra.local',
    totp: '604218',
    env: 'work-supervised',
    handle: '@work-lead',
  },
  staging: {
    email: 'qa-runner@staging.sahasra.local',
    totp: '918345',
    env: 'staging-canary',
    handle: '@staging-qa',
  },
};

export const INITIAL_DEMO_AUDIT_RECORDS: AuditRecordDto[] = [
  {
    id: '019381a4-7b2c-7e11-9b01-4f88c2100b01',
    timestamp: '2026-12-01T15:21:04.120Z',
    enclave: 'research',
    hand_id: 'h1',
    actor: 'claude-code',
    action: 'hand.create',
    outcome: 'ok',
    metadata: {
      engine_mode: 'full',
      interaction_mode: 'observe',
      url: 'https://github.com/EazyLee30/sahasra/pulls',
    },
  },
  {
    id: '019381a4-7b2c-7e11-9b02-4f88c2100b02',
    timestamp: '2026-12-01T15:22:18.450Z',
    enclave: 'research',
    hand_id: null,
    actor: 'sahasra-desk',
    action: 'swarm.launch',
    outcome: 'ok',
    metadata: {
      swarm_id: 'sw_01JEV7P2',
      name: 'market-brief',
      concurrency: 6,
      total_tasks: 30,
      engine_mode: 'full',
    },
  },
  {
    id: '019381a4-7b2c-7e11-9b03-4f88c2100b03',
    timestamp: '2026-12-01T15:24:00.890Z',
    enclave: 'work',
    hand_id: 'h8',
    actor: 'ram-governor',
    action: 'ram.hibernate',
    outcome: 'hibernated',
    metadata: {
      checkpoint_rev: 8,
      reclaimed_mb: 168,
      watermark: 'soft',
      reason: 'Idle hand evicted below 70% RAM soft watermark',
    },
  },
  {
    id: '019381a4-7b2c-7e11-9b04-4f88c2100b04',
    timestamp: '2026-12-01T15:26:42.310Z',
    enclave: 'research',
    hand_id: null,
    actor: 'sahasra-desk',
    action: 'multi_cursor.policy_check',
    outcome: 'allowed',
    metadata: {
      group_id: 'mcg_01JEV7R4',
      follower_count: 3,
      blocked_count: 0,
      redacted_vars: ['email', 'totp'],
    },
  },
  {
    id: '019381a4-7b2c-7e11-9b05-4f88c2100b05',
    timestamp: '2026-12-01T15:28:11.400Z',
    enclave: 'work',
    hand_id: 'h3',
    actor: 'policy-engine',
    action: 'policy.require_approval',
    outcome: 'require_approval',
    metadata: {
      policy: 'supervised',
      url: 'https://www.notion.so/sahasra/release-approval',
      category: 'approval',
      gate_rule: '*/release-approval*',
    },
  },
  {
    id: '019381a4-7b2c-7e11-9b06-4f88c2100b06',
    timestamp: '2026-12-01T15:28:12.015Z',
    enclave: 'work',
    hand_id: 'h3',
    actor: 'local-user',
    action: 'takeover.acquire',
    outcome: 'ok',
    metadata: {
      takeover_token: 'tk_01JEV8A3',
      zero_restart: true,
      agent_queue_depth: 2,
    },
  },
];

export const INITIAL_DEMO_SWARM_RUN: SwarmRunDto = {
  swarm_id: INITIAL_DEMO_SWARM.swarm_id,
  name: INITIAL_DEMO_SWARM.name,
  status: INITIAL_DEMO_SWARM.status,
  engine_mode: 'full',
  enclave: 'research',
  concurrency: INITIAL_DEMO_SWARM.concurrency,
  total: INITIAL_DEMO_SWARM.total,
  completed: INITIAL_DEMO_SWARM.completed,
  running: INITIAL_DEMO_SWARM.running,
  paused: INITIAL_DEMO_SWARM.paused,
  failed: INITIAL_DEMO_SWARM.failed,
  created_at: '2026-12-01T15:20:00Z',
  results: [
    {
      task_id: 'task-24',
      hand_id: 'h1',
      state: 'succeeded',
      url: 'https://github.com/EazyLee30/sahasra/pulls',
      elapsed_ms: 4120,
      snapshot_rev: 14,
      output: 'Captured 12 open PR diffs and CI statuses',
      error: null,
    },
    {
      task_id: 'task-25',
      hand_id: 'h2',
      state: 'running',
      url: 'https://arxiv.org/abs/2604.01942',
      elapsed_ms: 2890,
      snapshot_rev: 9,
      output: 'Extracting benchmark tables from section 4',
      error: null,
    },
    {
      task_id: 'task-26',
      hand_id: 'h3',
      state: 'paused',
      url: 'https://www.notion.so/sahasra/release-approval',
      elapsed_ms: 5340,
      snapshot_rev: 18,
      output: 'Paused at supervised 2FA approval gate',
      error: null,
    },
    {
      task_id: 'task-27',
      hand_id: 'h4',
      state: 'running',
      url: 'https://docs.rs/rmcp/latest/rmcp/',
      elapsed_ms: 1940,
      snapshot_rev: 11,
      output: 'Indexing ToolRouter trait signatures',
      error: null,
    },
    {
      task_id: 'task-28',
      hand_id: 'h5',
      state: 'running',
      url: 'https://staging.sahasra.internal/deploy/checks',
      elapsed_ms: 3180,
      snapshot_rev: 7,
      output: 'Monitoring staging smoke check pipeline',
      error: null,
    },
    {
      task_id: 'task-29',
      hand_id: 'h7',
      state: 'running',
      url: 'https://vendor-a.example.com/pricing',
      elapsed_ms: 2410,
      snapshot_rev: 6,
      output: 'Comparing annual enterprise seat tiers',
      error: null,
    },
    {
      task_id: 'task-30',
      hand_id: 'h9',
      state: 'running',
      url: 'https://tauri.app/release/tauri-2/',
      elapsed_ms: 1620,
      snapshot_rev: 4,
      output: 'Scanning Tauri v2 IPC security notes',
      error: null,
    },
  ],
};

export const INITIAL_DEMO_MULTI_CURSOR_GROUP: MultiCursorGroupDto = {
  group_id: 'mcg_01JEV7R4',
  leader_hand_id: 'h1',
  follower_hand_ids: ['h1', 'h2', 'h4'],
  sync_enabled: false,
  jitter_ms: 60,
  last_broadcast_at: null,
  last_action_template: null,
};

export const INITIAL_DEMO_DAG_RUNS: DagRunSummaryDto[] = [
  {
    run_id: 'dag_01JEV9R1',
    workflow_name: 'release-check-dag',
    status: 'paused_for_approval',
    created_at: '2026-12-01T15:25:00Z',
    updated_at: '2026-12-01T15:28:12Z',
    total_nodes: 4,
    completed_nodes: 2,
    pending_approval_nodes: ['release-approval-gate'],
    nodes: [
      {
        node_id: 'pr-checks-browser',
        name: 'GitHub PR Checks',
        kind: 'browser',
        status: 'succeeded',
        depends_on: [],
        wave: 0,
        enclave: 'research',
        hand_id: 'h1',
        command_or_url: 'https://github.com/EazyLee30/sahasra/pulls',
        prompt: null,
        upstream_preview: null,
        output:
          'PR #142 green: 6/6 CI workflows passed; 0 unresolved review threads; diff touches 12 files (+842 / -114).',
        error: null,
        reviewer: null,
        approval_note: null,
        decided_at: null,
        started_at: '2026-12-01T15:25:02Z',
        finished_at: '2026-12-01T15:26:14Z',
      },
      {
        node_id: 'workspace-tests-cli',
        name: 'Workspace Cargo Tests',
        kind: 'cli',
        status: 'succeeded',
        depends_on: [],
        wave: 0,
        enclave: 'work',
        hand_id: 'h6',
        command_or_url: 'cargo test --workspace --locked',
        prompt: null,
        upstream_preview: null,
        output:
          'test result: ok. 184 passed; 0 failed; 0 ignored; cargo clippy --all-targets -D warnings clean.',
        error: null,
        reviewer: null,
        approval_note: null,
        decided_at: null,
        started_at: '2026-12-01T15:25:03Z',
        finished_at: '2026-12-01T15:27:40Z',
      },
      {
        node_id: 'release-approval-gate',
        name: 'Release Promotion Approval Gate',
        kind: 'approval',
        status: 'waiting_approval',
        depends_on: ['pr-checks-browser', 'workspace-tests-cli'],
        wave: 1,
        enclave: 'staging',
        hand_id: null,
        command_or_url: null,
        prompt:
          'Approve staging promotion for sahasra-desk Phase 4–6 Control Deck after reviewing GitHub PR checks and workspace Cargo tests.',
        upstream_preview:
          '[pr-checks-browser] PR #142 green (6/6 CI workflows passed, 0 unresolved threads)\n[workspace-tests-cli] cargo test --workspace: 184 passed, 0 failed, clippy clean',
        output: null,
        error: null,
        reviewer: null,
        approval_note: null,
        decided_at: null,
        started_at: '2026-12-01T15:27:41Z',
        finished_at: null,
      },
      {
        node_id: 'staging-verify-browser',
        name: 'Staging Release Smoke Verify',
        kind: 'browser',
        status: 'pending',
        depends_on: ['release-approval-gate'],
        wave: 2,
        enclave: 'staging',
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
    ],
  },
  {
    run_id: 'dag_01JEV6A8',
    workflow_name: 'nightly-compliance-audit',
    status: 'completed',
    created_at: '2026-12-01T14:00:00Z',
    updated_at: '2026-12-01T14:04:18Z',
    total_nodes: 3,
    completed_nodes: 3,
    pending_approval_nodes: [],
    nodes: [
      {
        node_id: 'enclave-policy-scrape',
        name: 'Enclave Policy Dashboard Audit',
        kind: 'browser',
        status: 'succeeded',
        depends_on: [],
        wave: 0,
        enclave: 'work',
        hand_id: 'h3',
        command_or_url: 'https://www.notion.so/sahasra/release-approval',
        prompt: null,
        upstream_preview: null,
        output:
          'Verified 4 enclave policies: research=autonomous, work=supervised, staging=supervised, default=autonomous (0 policy drift).',
        error: null,
        reviewer: null,
        approval_note: null,
        decided_at: null,
        started_at: '2026-12-01T14:00:04Z',
        finished_at: '2026-12-01T14:01:52Z',
      },
      {
        node_id: 'compliance-signoff',
        name: 'Compliance Lead Sign-off',
        kind: 'approval',
        status: 'approved',
        depends_on: ['enclave-policy-scrape'],
        wave: 1,
        enclave: 'work',
        hand_id: null,
        command_or_url: null,
        prompt:
          'Confirm nightly enclave compliance findings before exporting signed JSONL audit bundle.',
        upstream_preview:
          '[enclave-policy-scrape] 4 enclave policies verified with 0 policy drift.',
        output: 'Approved by local-operator: Enclave egress & fail-closed rules verified.',
        error: null,
        reviewer: 'local-operator',
        approval_note: 'Enclave egress & fail-closed rules verified.',
        decided_at: '2026-12-01T14:03:05Z',
        started_at: '2026-12-01T14:01:53Z',
        finished_at: '2026-12-01T14:03:05Z',
      },
      {
        node_id: 'export-audit-bundle',
        name: 'Export Signed Audit Bundle',
        kind: 'cli',
        status: 'succeeded',
        depends_on: ['compliance-signoff'],
        wave: 2,
        enclave: 'work',
        hand_id: 'h6',
        command_or_url: 'sahasra audit export --format jsonl --verify',
        prompt: null,
        upstream_preview: null,
        output:
          'Exported 248 signed audit records to ~/.sahasra/audits/2026-12-01.jsonl (sha256 verified).',
        error: null,
        reviewer: null,
        approval_note: null,
        decided_at: null,
        started_at: '2026-12-01T14:03:06Z',
        finished_at: '2026-12-01T14:04:18Z',
      },
    ],
  },
  {
    run_id: 'dag_01JEV8F3',
    workflow_name: 'canary-smoke-checkpoint-dag',
    status: 'failed',
    created_at: '2026-12-01T15:10:00Z',
    updated_at: '2026-12-01T15:12:44Z',
    total_nodes: 3,
    completed_nodes: 1,
    pending_approval_nodes: [],
    nodes: [
      {
        node_id: 'fetch-canary-metrics',
        name: 'Fetch Canary Telemetry',
        kind: 'browser',
        status: 'succeeded',
        depends_on: [],
        wave: 0,
        enclave: 'staging',
        hand_id: 'h5',
        command_or_url: 'https://staging.sahasra.internal/deploy/checks',
        prompt: null,
        upstream_preview: null,
        output: 'Canary p95 latency 118ms, error rate 0.02% — checkpoint wave 0 persisted.',
        error: null,
        reviewer: null,
        approval_note: null,
        decided_at: null,
        started_at: '2026-12-01T15:10:05Z',
        finished_at: '2026-12-01T15:11:12Z',
      },
      {
        node_id: 'run-smoke-suite',
        name: 'Staging Smoke Verification',
        kind: 'cli',
        status: 'failed',
        depends_on: ['fetch-canary-metrics'],
        wave: 1,
        enclave: 'staging',
        hand_id: 'h6',
        command_or_url: 'sahasra exec --enclave staging -- ./scripts/canary-smoke.sh',
        prompt: null,
        upstream_preview: '[fetch-canary-metrics] Canary p95 latency 118ms, error rate 0.02%.',
        output: null,
        error:
          'Transient staging ingress 503 during wave 1 — wave 0 checkpoint intact; resume from checkpoint to retry.',
        reviewer: null,
        approval_note: null,
        decided_at: null,
        started_at: '2026-12-01T15:11:13Z',
        finished_at: '2026-12-01T15:12:44Z',
      },
      {
        node_id: 'publish-canary-report',
        name: 'Publish Canary Report',
        kind: 'browser',
        status: 'pending',
        depends_on: ['run-smoke-suite'],
        wave: 2,
        enclave: 'work',
        hand_id: 'h3',
        command_or_url: 'https://www.notion.so/sahasra/release-approval',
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
    ],
  },
];

export const INITIAL_DEMO_ENCLAVE_PROXIES: Record<string, EnclaveProxyStatusDto> = {
  research: {
    enclave: 'research',
    running: true,
    listen_addr: '127.0.0.1:49101',
    routing_mode: 'proxy',
    upstream_url: 'vault://proxies/research-egress',
    fail_closed: true,
    allowed_requests: 1428,
    blocked_requests: 19,
    fail_closed_blocks: 3,
    active_tunnels: 4,
    last_checked_at: '2026-12-01T15:28:14Z',
    last_error: null,
  },
  work: {
    enclave: 'work',
    running: true,
    listen_addr: '127.0.0.1:49102',
    routing_mode: 'proxy',
    upstream_url: 'vault://proxies/corp-supervised',
    fail_closed: true,
    allowed_requests: 642,
    blocked_requests: 37,
    fail_closed_blocks: 11,
    active_tunnels: 2,
    last_checked_at: '2026-12-01T15:28:14Z',
    last_error: null,
  },
  staging: {
    enclave: 'staging',
    running: true,
    listen_addr: '127.0.0.1:49103',
    routing_mode: 'proxy',
    upstream_url: 'http://127.0.0.1:8890',
    fail_closed: true,
    allowed_requests: 318,
    blocked_requests: 6,
    fail_closed_blocks: 2,
    active_tunnels: 1,
    last_checked_at: '2026-12-01T15:28:14Z',
    last_error: null,
  },
  default: {
    enclave: 'default',
    running: false,
    listen_addr: null,
    routing_mode: 'direct',
    upstream_url: null,
    fail_closed: true,
    allowed_requests: 84,
    blocked_requests: 0,
    fail_closed_blocks: 0,
    active_tunnels: 0,
    last_checked_at: '2026-12-01T15:28:14Z',
    last_error: null,
  },
};

export const DEFAULT_GOVERNOR_LIMIT_MB = 2048;
export const DEFAULT_GOVERNOR_WARN_PCT = 75;
export const DEFAULT_GOVERNOR_CRITICAL_PCT = 85;
export const DEFAULT_GOVERNOR_HYSTERESIS_PCT = 5;

function compareIsoTimestamps(a: string, b: string): number {
  const parsedA = Date.parse(a);
  const parsedB = Date.parse(b);
  if (Number.isFinite(parsedA) && Number.isFinite(parsedB) && parsedA !== parsedB) {
    return parsedA - parsedB;
  }
  if (a < b) {
    return -1;
  }
  if (a > b) {
    return 1;
  }
  return 0;
}

export function computeDemoGovernorStatus(
  hands: HandSummary[],
  options?: {
    limitMb?: number;
    warnPct?: number;
    criticalPct?: number;
    hysteresisPct?: number;
    lastEvictionHandId?: string | null;
  }
): RamGovernorStatusDto {
  const limitMb = Math.max(1, Math.round(options?.limitMb ?? DEFAULT_GOVERNOR_LIMIT_MB));
  const warnPct = Math.max(1, Math.min(99, Math.round(options?.warnPct ?? DEFAULT_GOVERNOR_WARN_PCT)));
  const criticalPct = Math.max(
    warnPct + 1,
    Math.min(100, Math.round(options?.criticalPct ?? DEFAULT_GOVERNOR_CRITICAL_PCT))
  );
  const hysteresisPct = Math.max(
    0,
    Math.round(options?.hysteresisPct ?? DEFAULT_GOVERNOR_HYSTERESIS_PCT)
  );

  let usedMb = 0;
  let activeHands = 0;
  let hibernatedHands = 0;
  const candidates: GovernorEvictionCandidateDto[] = [];

  for (const hand of hands) {
    if (hand.state === 'Hibernated') {
      hibernatedHands += 1;
      continue;
    }
    if (hand.state === 'Closed') {
      continue;
    }

    const rssMb = Math.max(0, Math.round(hand.rss_mb));
    usedMb += rssMb;

    if (hand.state === 'Running' || hand.state === 'Paused' || hand.state === 'Starting') {
      activeHands += 1;
    }

    if (hand.state === 'Running' || hand.state === 'Paused') {
      const inTakeover =
        hand.interaction_mode === 'takeover' ||
        (hand.state === 'Paused' && hand.pause_reason === 'Takeover');
      const pinned = false;
      const eligible = !inTakeover && !pinned && (hand.state === 'Running' || hand.state === 'Paused');
      candidates.push({
        hand_id: hand.hand_id,
        name: hand.name,
        enclave: hand.enclave,
        state: hand.state,
        rss_mb: rssMb,
        last_active_at: hand.updated_at,
        pinned,
        in_takeover: inTakeover,
        eligible,
        reason: inTakeover ? 'Protected: active human takeover' : null,
      });
    }
  }

  candidates.sort((left, right) => {
    if (left.eligible !== right.eligible) {
      return left.eligible ? -1 : 1;
    }
    const tsDiff = compareIsoTimestamps(left.last_active_at, right.last_active_at);
    if (tsDiff !== 0) {
      return tsDiff;
    }
    if (right.rss_mb !== left.rss_mb) {
      return right.rss_mb - left.rss_mb;
    }
    return left.hand_id.localeCompare(right.hand_id);
  });

  const utilizationPct = Number(((usedMb / limitMb) * 100).toFixed(1));
  const watermark: GovernorWatermark =
    utilizationPct >= criticalPct ? 'critical' : utilizationPct >= warnPct ? 'warn' : 'normal';
  const targetMb = Math.max(0, Math.floor((limitMb * warnPct - 1) / 100));
  const overshootMb = usedMb > targetMb ? Math.max(0, usedMb - targetMb) : 0;
  const overshootPct = Math.max(0, Number((utilizationPct - warnPct).toFixed(1)));

  const protectedHands = candidates
    .filter((candidate) => candidate.in_takeover || candidate.pinned)
    .map((candidate) => candidate.hand_id);

  const recommendedEvictions: string[] = [];
  if (usedMb > targetMb) {
    const targetReclaim = usedMb - targetMb;
    let reclaimed = 0;
    for (const candidate of candidates) {
      if (!candidate.eligible) {
        continue;
      }
      recommendedEvictions.push(candidate.hand_id);
      reclaimed += candidate.rss_mb;
      if (reclaimed >= targetReclaim) {
        break;
      }
    }
  }

  const lastEvictionHandId =
    options?.lastEvictionHandId !== undefined
      ? options.lastEvictionHandId
      : (hands.find((hand) => hand.state === 'Hibernated')?.hand_id ?? null);

  return {
    used_mb: usedMb,
    limit_mb: limitMb,
    utilization_pct: utilizationPct,
    overshoot_pct: overshootPct,
    overshoot_mb: overshootMb,
    watermark,
    previous_watermark: watermark,
    warn_threshold_pct: warnPct,
    critical_threshold_pct: criticalPct,
    hysteresis_pct: hysteresisPct,
    active_hands: activeHands,
    hibernated_hands: hibernatedHands,
    recommended_evictions: recommendedEvictions,
    protected_hands: protectedHands,
    candidates,
    last_eviction_hand_id: lastEvictionHandId,
    sampled_at: new Date().toISOString(),
  };
}

export interface DemoScreencastInputFeedback {
  kind: HumanInputKind;
  event: string;
  x?: number;
  y?: number;
  button?: string;
  key?: string;
  text?: string;
  delta_x?: number;
  delta_y?: number;
  seq?: number;
  timestamp?: string;
}

export interface DemoScreencastSvgOptions {
  handId: string;
  frameId: number;
  fps?: number;
  quality?: number;
  profile?: 'grid' | 'focus';
  hand?: Pick<
    HandSummary,
    'hand_id' | 'name' | 'title' | 'url' | 'enclave' | 'policy' | 'engine_mode'
  >;
  lastInput?: DemoScreencastInputFeedback | null;
  typedText?: string;
}

interface NodeBufferStatic {
  from: (input: string, encoding: string) => { toString: (encoding: string) => string };
}

function escapeXml(raw: string): string {
  return raw
    .replace(/&/g, '&amp;')
    .replace(/</g, '&lt;')
    .replace(/>/g, '&gt;')
    .replace(/"/g, '&quot;')
    .replace(/'/g, '&apos;');
}

function truncateText(raw: string, maxLen: number): string {
  if (raw.length <= maxLen) {
    return raw;
  }
  return `${raw.slice(0, Math.max(0, maxLen - 1))}…`;
}

function encodeUtf8ToBase64(text: string): string {
  const maybeBuffer = (globalThis as { Buffer?: NodeBufferStatic }).Buffer;
  if (maybeBuffer && typeof maybeBuffer.from === 'function') {
    return maybeBuffer.from(text, 'utf8').toString('base64');
  }
  const bytes = new TextEncoder().encode(text);
  let binary = '';
  const chunkSize = 0x8000;
  for (let i = 0; i < bytes.length; i += chunkSize) {
    const slice = bytes.subarray(i, i + chunkSize);
    let chunk = '';
    for (let j = 0; j < slice.length; j += 1) {
      chunk += String.fromCharCode(slice[j] ?? 0);
    }
    binary += chunk;
  }
  return btoa(binary);
}

export function renderDemoScreencastSvgBase64(options: DemoScreencastSvgOptions): string {
  const fallbackHand = INITIAL_DEMO_HANDS.find((h) => h.hand_id === options.handId);
  const handName = options.hand?.name ?? fallbackHand?.name ?? `Hand ${options.handId}`;
  const handTitle = options.hand?.title ?? fallbackHand?.title ?? handName;
  const handUrl = options.hand?.url ?? fallbackHand?.url ?? 'https://sahasra.local/takeover';
  const enclave = options.hand?.enclave ?? fallbackHand?.enclave ?? 'default';
  const policy = options.hand?.policy ?? fallbackHand?.policy ?? 'supervised';
  const engineMode = (options.hand?.engine_mode ?? fallbackHand?.engine_mode ?? 'full').toUpperCase();

  const frameId = Math.max(1, Math.round(options.frameId));
  const fps = Math.max(1, Math.round(options.fps ?? 16));
  const quality = Math.max(20, Math.min(100, Math.round(options.quality ?? 75)));
  const profile = (options.profile ?? 'focus').toUpperCase();

  // Animated telemetry waveform & scan progress pulse driven by frameId
  const wavePoints: string[] = [];
  const sampleCount = 34;
  for (let i = 0; i < sampleCount; i += 1) {
    const px = 88 + i * 21;
    const phase = frameId * 0.42 + i * 0.55;
    const amp = 18 * Math.sin(phase) + 9 * Math.cos(phase * 0.57 + 0.8);
    const py = Math.round(456 + amp);
    wavePoints.push(`${px},${py}`);
  }
  const progressPct = ((frameId * 7) % 100) / 100;
  const progressWidth = Math.max(28, Math.round(714 * progressPct));
  const pulseRadius = 5 + (frameId % 4);
  const pulseOpacity = (0.85 - (frameId % 4) * 0.16).toFixed(2);

  const lastInput = options.lastInput ?? null;
  const hasPointer =
    lastInput !== null &&
    typeof lastInput.x === 'number' &&
    Number.isFinite(lastInput.x) &&
    typeof lastInput.y === 'number' &&
    Number.isFinite(lastInput.y);
  const pointerX = hasPointer ? Math.max(24, Math.min(1256, Math.round(lastInput.x!))) : 640;
  const pointerY = hasPointer ? Math.max(88, Math.min(696, Math.round(lastInput.y!))) : 360;

  let inputSummary = 'Awaiting live human pointer or keyboard input on Focus Canvas';
  if (lastInput) {
    const seqTag = typeof lastInput.seq === 'number' ? `#${lastInput.seq} ` : '';
    if (lastInput.kind === 'key') {
      if (lastInput.event === 'char') {
        inputSummary = `${seqTag}KEY CHAR "${truncateText(lastInput.text ?? lastInput.key ?? '', 34)}"`;
      } else {
        inputSummary = `${seqTag}KEY ${lastInput.event.toUpperCase()} [${lastInput.key ?? 'key'}]`;
      }
    } else if (lastInput.event === 'wheel') {
      inputSummary = `${seqTag}POINTER WHEEL (${pointerX}, ${pointerY}) dx=${Math.round(lastInput.delta_x ?? 0)} dy=${Math.round(lastInput.delta_y ?? 0)}`;
    } else {
      const btnSuffix =
        lastInput.button && lastInput.button !== 'none' ? ` [${lastInput.button}]` : '';
      inputSummary = `${seqTag}POINTER ${lastInput.event.toUpperCase()}${btnSuffix} at (${pointerX}, ${pointerY})`;
    }
  }

  const typedPreview = options.typedText?.trim()
    ? truncateText(options.typedText.trim(), 48)
    : 'Focus viewport & type to stream keystrokes (Esc hands back control)';

  const policyColor =
    policy === 'human_only' ? '#ef5d6c' : policy === 'supervised' ? '#e6b85c' : '#2dd4a8';
  const inputRingColor =
    lastInput?.kind === 'pointer' && (lastInput.event === 'down' || lastInput.event === 'up')
      ? '#e6b85c'
      : '#2dd4a8';
  const pointerTagLabel = lastInput
    ? lastInput.kind === 'pointer'
      ? `PTR ${lastInput.event.toUpperCase()}`
      : `KEY ${lastInput.event.toUpperCase()}`
    : 'PTR';

  const safeHandId = escapeXml(options.handId);
  const safeName = escapeXml(truncateText(handName, 26));
  const safeTitle = escapeXml(truncateText(handTitle, 52));
  const safeUrl = escapeXml(truncateText(handUrl, 68));
  const safeEnclavePolicy = escapeXml(`${enclave} · ${policy}`);
  const safeEngineMode = escapeXml(engineMode);
  const safeInputSummary = escapeXml(truncateText(inputSummary, 74));
  const safeTypedPreview = escapeXml(typedPreview);

  const pointerOverlay = hasPointer
    ? `
  <g>
    <circle cx="${pointerX}" cy="${pointerY}" r="24" fill="${inputRingColor}" fill-opacity="0.14" stroke="${inputRingColor}" stroke-width="1.5" stroke-dasharray="4 3"/>
    <circle cx="${pointerX}" cy="${pointerY}" r="7" fill="${inputRingColor}" fill-opacity="0.92" stroke="#070a0f" stroke-width="2"/>
    <line x1="${pointerX - 16}" y1="${pointerY}" x2="${pointerX - 9}" y2="${pointerY}" stroke="${inputRingColor}" stroke-width="1.5"/>
    <line x1="${pointerX + 9}" y1="${pointerY}" x2="${pointerX + 16}" y2="${pointerY}" stroke="${inputRingColor}" stroke-width="1.5"/>
    <line x1="${pointerX}" y1="${pointerY - 16}" x2="${pointerX}" y2="${pointerY - 9}" stroke="${inputRingColor}" stroke-width="1.5"/>
    <line x1="${pointerX}" y1="${pointerY + 9}" x2="${pointerX}" y2="${pointerY + 16}" stroke="${inputRingColor}" stroke-width="1.5"/>
    <rect x="${Math.min(1090, pointerX + 14)}" y="${Math.max(92, pointerY - 28)}" width="168" height="24" rx="5" fill="#0c121b" fill-opacity="0.94" stroke="${inputRingColor}" stroke-width="1"/>
    <text x="${Math.min(1090, pointerX + 14) + 10}" y="${Math.max(92, pointerY - 28) + 16}" fill="#f1f5f9" font-family="ui-monospace, SFMono-Regular, Menlo, monospace" font-size="11" font-weight="600">${escapeXml(pointerTagLabel)} ${pointerX},${pointerY}</text>
  </g>`
    : '';

  const svg = `<svg xmlns="http://www.w3.org/2000/svg" width="1280" height="720" viewBox="0 0 1280 720">
  <defs>
    <linearGradient id="bgGrad" x1="0" y1="0" x2="1" y2="1">
      <stop offset="0%" stop-color="#070a0f"/>
      <stop offset="55%" stop-color="#0c121c"/>
      <stop offset="100%" stop-color="#091018"/>
    </linearGradient>
    <linearGradient id="goldBar" x1="0" y1="0" x2="1" y2="0">
      <stop offset="0%" stop-color="#2dd4a8"/>
      <stop offset="55%" stop-color="#e6b85c"/>
      <stop offset="100%" stop-color="#f3d285"/>
    </linearGradient>
    <pattern id="obsGrid" width="40" height="40" patternUnits="userSpaceOnUse">
      <path d="M 40 0 L 0 0 0 40" fill="none" stroke="#162131" stroke-width="1" stroke-opacity="0.55"/>
    </pattern>
  </defs>

  <rect width="1280" height="720" fill="url(#bgGrad)"/>
  <rect width="1280" height="720" fill="url(#obsGrid)"/>

  <!-- Browser Chrome Header -->
  <rect x="0" y="0" width="1280" height="68" fill="#0b1018" stroke="#1e2a3b" stroke-width="1"/>
  <circle cx="28" cy="34" r="6" fill="#ef5d6c"/>
  <circle cx="48" cy="34" r="6" fill="#e6b85c"/>
  <circle cx="68" cy="34" r="6" fill="#2dd4a8"/>

  <rect x="94" y="16" width="136" height="36" rx="8" fill="#111926" stroke="#283548" stroke-width="1"/>
  <text x="110" y="39" fill="#e6b85c" font-family="ui-monospace, SFMono-Regular, Menlo, monospace" font-size="13" font-weight="700">${safeHandId} · ${safeEngineMode}</text>

  <rect x="244" y="16" width="600" height="36" rx="8" fill="#080d14" stroke="#243144" stroke-width="1"/>
  <circle cx="264" cy="34" r="4.5" fill="#2dd4a8"/>
  <text x="278" y="39" fill="#cbd5e1" font-family="ui-monospace, SFMono-Regular, Menlo, monospace" font-size="13">${safeUrl}</text>

  <rect x="858" y="16" width="212" height="36" rx="8" fill="#111926" stroke="${policyColor}" stroke-width="1.2"/>
  <text x="872" y="39" fill="${policyColor}" font-family="ui-monospace, SFMono-Regular, Menlo, monospace" font-size="12" font-weight="600">${safeEnclavePolicy}</text>

  <rect x="1084" y="16" width="172" height="36" rx="8" fill="#131c2a" stroke="#2dd4a8" stroke-width="1"/>
  <circle cx="1102" cy="34" r="${pulseRadius}" fill="#2dd4a8" fill-opacity="${pulseOpacity}"/>
  <text x="1116" y="39" fill="#e2e8f0" font-family="ui-monospace, SFMono-Regular, Menlo, monospace" font-size="12" font-weight="700">FRAME #${frameId}</text>

  <!-- Main Workspace Surface -->
  <rect x="44" y="96" width="796" height="510" rx="14" fill="#0d1420" fill-opacity="0.92" stroke="#1e2c40" stroke-width="1.2"/>
  <text x="74" y="142" fill="#e6b85c" font-family="ui-monospace, SFMono-Regular, Menlo, monospace" font-size="12" letter-spacing="1.4" font-weight="700">SAHASRA LIVE FOCUS STREAM · ${profile} · ${fps} FPS · Q${quality}</text>
  <text x="74" y="182" fill="#f8fafc" font-family="-apple-system, BlinkMacSystemFont, Segoe UI, sans-serif" font-size="28" font-weight="700">${safeTitle}</text>
  <text x="74" y="212" fill="#94a3b8" font-family="ui-monospace, SFMono-Regular, Menlo, monospace" font-size="14">Hand: ${safeName} (${safeHandId}) · Zero-Restart Takeover Viewport (1280×720)</text>

  <!-- Simulated Interactive App Cards -->
  <rect x="74" y="238" width="352" height="122" rx="10" fill="#101a29" stroke="#233349" stroke-width="1"/>
  <text x="94" y="268" fill="#2dd4a8" font-family="ui-monospace, SFMono-Regular, Menlo, monospace" font-size="12" font-weight="700">DOM SESSION CHECKPOINT</text>
  <text x="94" y="298" fill="#e2e8f0" font-family="-apple-system, BlinkMacSystemFont, Segoe UI, sans-serif" font-size="17" font-weight="600">Agent Queue Frozen · Same PID</text>
  <text x="94" y="328" fill="#94a3b8" font-family="ui-monospace, SFMono-Regular, Menlo, monospace" font-size="12">Click, scroll, or type directly on canvas</text>

  <rect x="444" y="238" width="366" height="122" rx="10" fill="#101a29" stroke="#2c3a50" stroke-width="1"/>
  <text x="464" y="268" fill="#e6b85c" font-family="ui-monospace, SFMono-Regular, Menlo, monospace" font-size="12" font-weight="700">HUMAN INPUT BUFFER</text>
  <rect x="464" y="284" width="326" height="44" rx="6" fill="#070c13" stroke="#314158" stroke-width="1"/>
  <text x="478" y="311" fill="#f1f5f9" font-family="ui-monospace, SFMono-Regular, Menlo, monospace" font-size="13">${safeTypedPreview}</text>

  <!-- Live Frame Waveform & Progress Bar -->
  <rect x="74" y="382" width="736" height="148" rx="10" fill="#090f18" stroke="#1d2c40" stroke-width="1"/>
  <text x="92" y="408" fill="#94a3b8" font-family="ui-monospace, SFMono-Regular, Menlo, monospace" font-size="11" font-weight="600">SYNTHETIC FRAME TELEMETRY PULSE · 1280×720 SVG</text>
  <polyline points="${wavePoints.join(' ')}" fill="none" stroke="#2dd4a8" stroke-width="2.5" stroke-linejoin="round" stroke-linecap="round"/>
  <rect x="88" y="504" width="714" height="8" rx="4" fill="#162131"/>
  <rect x="88" y="504" width="${progressWidth}" height="8" rx="4" fill="url(#goldBar)"/>

  <!-- Action Buttons Preview inside Simulated Page -->
  <rect x="74" y="546" width="168" height="38" rx="8" fill="#e6b85c"/>
  <text x="106" y="570" fill="#070a0f" font-family="-apple-system, BlinkMacSystemFont, Segoe UI, sans-serif" font-size="13" font-weight="700">Approve &amp; Continue</text>
  <rect x="256" y="546" width="144" height="38" rx="8" fill="#121e2e" stroke="#2dd4a8" stroke-width="1.2"/>
  <text x="284" y="570" fill="#2dd4a8" font-family="ui-monospace, SFMono-Regular, Menlo, monospace" font-size="12" font-weight="600">Inspect DOM</text>

  <!-- Right Diagnostics Column -->
  <rect x="864" y="96" width="372" height="510" rx="14" fill="#0b111b" fill-opacity="0.94" stroke="#1e2c40" stroke-width="1.2"/>
  <text x="890" y="136" fill="#e6b85c" font-family="ui-monospace, SFMono-Regular, Menlo, monospace" font-size="12" font-weight="700">STREAM DIAGNOSTICS</text>

  <rect x="890" y="156" width="320" height="78" rx="9" fill="#101826" stroke="#203047" stroke-width="1"/>
  <text x="908" y="184" fill="#94a3b8" font-family="ui-monospace, SFMono-Regular, Menlo, monospace" font-size="11">FRAME SEQUENCE</text>
  <text x="908" y="216" fill="#f8fafc" font-family="ui-monospace, SFMono-Regular, Menlo, monospace" font-size="22" font-weight="700">#${frameId} · ${fps} FPS</text>

  <rect x="890" y="250" width="320" height="78" rx="9" fill="#101826" stroke="#203047" stroke-width="1"/>
  <text x="908" y="278" fill="#94a3b8" font-family="ui-monospace, SFMono-Regular, Menlo, monospace" font-size="11">ENCLAVE ISOLATION</text>
  <text x="908" y="310" fill="${policyColor}" font-family="ui-monospace, SFMono-Regular, Menlo, monospace" font-size="18" font-weight="700">${safeEnclavePolicy}</text>

  <rect x="890" y="344" width="320" height="106" rx="9" fill="#101826" stroke="#203047" stroke-width="1"/>
  <text x="908" y="372" fill="#94a3b8" font-family="ui-monospace, SFMono-Regular, Menlo, monospace" font-size="11">POINTER COORDINATES</text>
  <text x="908" y="404" fill="#2dd4a8" font-family="ui-monospace, SFMono-Regular, Menlo, monospace" font-size="20" font-weight="700">(${pointerX}, ${pointerY})</text>
  <text x="908" y="432" fill="#94a3b8" font-family="ui-monospace, SFMono-Regular, Menlo, monospace" font-size="11">Viewport 1280×720 · DPR 1.0</text>

  <rect x="890" y="466" width="320" height="118" rx="9" fill="#101826" stroke="#2a3a52" stroke-width="1"/>
  <text x="908" y="494" fill="#e6b85c" font-family="ui-monospace, SFMono-Regular, Menlo, monospace" font-size="11" font-weight="700">DEMO SIMULATION BRIDGE</text>
  <text x="908" y="522" fill="#cbd5e1" font-family="ui-monospace, SFMono-Regular, Menlo, monospace" font-size="12">Synthetic SVG frames mirror live</text>
  <text x="908" y="542" fill="#cbd5e1" font-family="ui-monospace, SFMono-Regular, Menlo, monospace" font-size="12">WebSocket /v1/hands/{id}/stream</text>
  <text x="908" y="562" fill="#2dd4a8" font-family="ui-monospace, SFMono-Regular, Menlo, monospace" font-size="12">with real input echo &amp; RTT.</text>

  <!-- Bottom Live Human Input Feedback Strip -->
  <rect x="44" y="626" width="1192" height="58" rx="10" fill="#0b111b" stroke="#26364c" stroke-width="1.2"/>
  <circle cx="72" cy="655" r="5.5" fill="#e6b85c"/>
  <text x="90" y="660" fill="#e6b85c" font-family="ui-monospace, SFMono-Regular, Menlo, monospace" font-size="12" font-weight="700">LAST INPUT</text>
  <text x="192" y="660" fill="#f1f5f9" font-family="ui-monospace, SFMono-Regular, Menlo, monospace" font-size="13">${safeInputSummary}</text>
  <text x="1080" y="660" fill="#2dd4a8" font-family="ui-monospace, SFMono-Regular, Menlo, monospace" font-size="12" font-weight="600">ESC → RESUME</text>
  ${pointerOverlay}
</svg>`;

  return encodeUtf8ToBase64(svg);
}

// ---------------------------------------------------------------------------
// Phase 5–7 Ecosystem & Commercial Plane Demo Fixtures & Builders
// ---------------------------------------------------------------------------

export const GENESIS_AUDIT_PREV_HASH =
  '0000000000000000000000000000000000000000000000000000000000000000';

export const DEMO_ENGINE_MATRIX: EngineMatrixReportDto = {
  host_os: 'macos',
  host_arch: 'aarch64',
  default_full_engine: 'chromium',
  default_eco_engine: 'obscura',
  entries: [
    {
      engine_id: 'native_http_eco',
      engine: 'native_http_eco',
      engine_mode: 'eco',
      available: true,
      built_in: true,
      byob_agpl_external: false,
      binary_path: null,
      discovery_source: null,
      license: 'Apache-2.0',
      supports_zero_restart_takeover: false,
      cold_start_class: '<5ms / ~2 MiB RSS',
      notes:
        'Built-in Rust native HTTP/API Eco execution surface; always available with zero external browser dependencies.',
    },
    {
      engine_id: 'chromium',
      engine: 'chromium',
      engine_mode: 'full',
      available: true,
      built_in: false,
      byob_agpl_external: false,
      binary_path: '/Applications/Google Chrome.app/Contents/MacOS/Google Chrome',
      discovery_source: 'standard_path',
      license: 'BSD-3-Clause',
      supports_zero_restart_takeover: true,
      cold_start_class: '~400-900ms / ~120-250 MiB RSS',
      notes:
        'Full CDP browser engine with zero-restart visual takeover; also provides R-11 Lite Profile Eco fallback when no native Eco binary is installed.',
    },
    {
      engine_id: 'obscura',
      engine: 'obscura',
      engine_mode: 'eco',
      available: true,
      built_in: false,
      byob_agpl_external: false,
      binary_path: '/usr/local/bin/obscura',
      discovery_source: 'path_lookup',
      license: 'Apache-2.0',
      supports_zero_restart_takeover: false,
      cold_start_class: '~20-60ms / ~15-35 MiB RSS',
      notes:
        'Lightweight Rust headless Eco browser engine (preferred Eco browser when installed via SAHASRA_OBSCURA_BIN or PATH).',
    },
    {
      engine_id: 'moli',
      engine: 'moli',
      engine_mode: 'eco',
      available: false,
      built_in: false,
      byob_agpl_external: false,
      binary_path: null,
      discovery_source: null,
      license: 'MIT/Apache-2.0',
      supports_zero_restart_takeover: false,
      cold_start_class: '~25-80ms / ~20-45 MiB RSS',
      notes:
        'Lightweight Rust structure-first headless Eco browser engine (discovered via SAHASRA_MOLI_BIN or PATH).',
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
      license: 'AGPL-3.0-only',
      supports_zero_restart_takeover: false,
      cold_start_class: '~30-100ms / ~25-60 MiB RSS',
      notes:
        'Out-of-process BYOB external Eco engine (AGPL-3.0-only); never bundled or linked into Sahasra. Set SAHASRA_LIGHTPANDA_BIN or install on PATH to opt in.',
    },
    {
      engine_id: 'camoufox',
      engine: 'camoufox',
      engine_mode: 'full',
      available: false,
      built_in: false,
      byob_agpl_external: false,
      binary_path: null,
      discovery_source: null,
      license: 'MPL-2.0',
      supports_zero_restart_takeover: true,
      cold_start_class: '~500-1100ms / ~150-300 MiB RSS',
      notes:
        'Optional Firefox/Gecko-based Full engine discovered from PATH with zero-restart takeover support.',
    },
  ],
};

function sanitizeEnclaveId(enclave: string): string {
  const cleaned = enclave
    .trim()
    .toLowerCase()
    .replace(/[^a-z0-9_]/g, '_')
    .replace(/^_+|_+$/g, '');
  return cleaned || 'default';
}

function parseLoopbackHostPort(addr: string): { ip: string; port: number } {
  const match = /^(127(?:\.\d{1,3}){3}):(\d+)$/.exec(addr.trim());
  if (match && match[1] && match[2]) {
    const port = Number(match[2]);
    if (Number.isFinite(port) && port > 0 && port <= 65535) {
      return { ip: match[1], port };
    }
  }
  return { ip: '127.0.0.1', port: 49101 };
}

export function buildDemoEnclaveIsolationReport(enclave: string): EnclaveIsolationReportDto {
  const cleanEnclave = enclave.trim() || 'default';
  const sanitized = sanitizeEnclaveId(cleanEnclave);
  const proxyFixture = INITIAL_DEMO_ENCLAVE_PROXIES[cleanEnclave];

  const isStrictL3Candidate =
    sanitized.includes('l3') || sanitized.includes('vault') || sanitized.includes('banking');
  const routingMode: 'direct' | 'proxy' =
    proxyFixture?.routing_mode ?? (cleanEnclave === 'default' ? 'direct' : 'proxy');
  const strictIsolation =
    isStrictL3Candidate || cleanEnclave === 'work' || cleanEnclave === 'staging';
  const isolationLevel: IsolationLevelDto = isStrictL3Candidate
    ? 'l3'
    : routingMode === 'proxy' || strictIsolation
      ? 'l2'
      : 'l1';

  const loopbackProxyAddr =
    proxyFixture?.listen_addr ??
    (cleanEnclave === 'work'
      ? '127.0.0.1:49102'
      : cleanEnclave === 'staging'
        ? '127.0.0.1:49103'
        : '127.0.0.1:49101');
  const { ip: proxyIp, port: proxyPort } = parseLoopbackHostPort(loopbackProxyAddr);

  const linuxNftablesTable = `sahasra_${sanitized}`;
  const linuxNftablesRuleset = [
    `# Sahasra L3-Linux Fail-Closed nftables ruleset for enclave \`${cleanEnclave}\``,
    `# Loopback proxy endpoint: ${loopbackProxyAddr}`,
    `# Isolation level: ${isolationLevel}, routing_mode: ${routingMode}, strict_isolation: ${String(strictIsolation)}`,
    `table inet ${linuxNftablesTable} {`,
    `    chain output {`,
    `        type filter hook output priority 0; policy drop;`,
    ``,
    `        # Allow established loopback proxy sessions`,
    `        ct state established,related accept`,
    ``,
    `        # Explicitly drop direct DNS egress (UDP & TCP port 53)`,
    `        udp dport 53 drop`,
    `        tcp dport 53 drop`,
    ``,
    `        # Allow ONLY loopback traffic targeting the exact Sahasra enclave proxy`,
    `        oifname "lo" ip daddr ${proxyIp} tcp dport ${proxyPort} accept`,
    ``,
    `        # Drop all remaining UDP (prevents raw UDP, QUIC, and WebRTC STUN leaks)`,
    `        meta l4proto udp drop`,
    ``,
    `        # Block IPv6 direct fallback while IPv4 loopback proxy is active`,
    `        meta nfproto ipv6 drop`,
    ``,
    `        # Explicitly drop all non-loopback egress before default policy drop`,
    `        oifname != "lo" drop`,
    `    }`,
    `}`,
    ``,
  ].join('\n');

  const linuxUnshareArgs = ['--user', '--map-root-user', '--net', '--mount-proc', '--'];

  const pfAnchorName = `com.sahasra.enclave.${sanitized}`;
  const pfAnchorRules = [
    `# Advisory macOS pf anchor for enclave \`${cleanEnclave}\``,
    `# Anchor: ${pfAnchorName}`,
    `# Loopback proxy endpoint: ${loopbackProxyAddr}`,
    `# NOTE: Advisory specification only. Native macOS kernel enforcement requires an`,
    `# Apple-entitled, notarized Network Extension (NEFilterDataProvider) or \`l3_container\`.`,
    `block drop out quick proto { udp, tcp } to any port 53`,
    `block drop out quick proto udp from any to any`,
    `pass out quick on lo0 inet proto tcp to ${proxyIp} port ${proxyPort} keep state`,
    `block drop out quick inet6 all`,
    `block drop out all`,
    ``,
  ].join('\n');

  const leakCheckAssertions: LeakCheckAssertionDto[] = [
    {
      id: 'dns_leak',
      description:
        'Direct UDP/TCP port-53 DNS egress must be blocked and hostnames must resolve remotely through the enclave proxy (`remote_socks5h` / HTTP CONNECT / `--host-resolver-rules`).',
      expected_outcome:
        'Direct UDP and TCP port-53 queries fail closed; zero host-local DNS queries bypass the proxy.',
      verification_command:
        'dig +tries=1 +time=2 @1.1.1.1 example.com && dig +tcp +tries=1 +time=2 @1.1.1.1 example.com',
      requires_kernel_boundary: true,
    },
    {
      id: 'webrtc_non_proxied_udp',
      description:
        'WebRTC non-proxied UDP candidates and raw STUN/TURN sockets must be disabled.',
      expected_outcome:
        'Chromium enforces `--force-webrtc-ip-handling-policy=disable_non_proxied_udp` and `--enforce-webrtc-ip-permission-check`, and L3 rules drop raw UDP egress.',
      verification_command:
        'verify Chromium WebRTC flags and confirm UDP STUN probe to stun.l.google.com:19302 fails closed',
      requires_kernel_boundary: false,
    },
    {
      id: 'ipv6_fallback',
      description:
        'Direct IPv6 fallback egress must be blocked while the IPv4 loopback proxy is active.',
      expected_outcome:
        'Direct IPv6 fallback connections (Happy Eyeballs AAAA sockets) are dropped fail-closed.',
      verification_command:
        "curl -6 --noproxy '*' --max-time 2 https://[2606:4700:4700::1111]/",
      requires_kernel_boundary: true,
    },
    {
      id: 'direct_egress_bypass',
      description:
        "Hardcoded direct outbound sockets and proxy-ignoring binaries (`curl --noproxy '*'`) must fail closed.",
      expected_outcome:
        'All outbound non-loopback TCP and UDP sockets bypassing the Sahasra loopback proxy are dropped with zero direct fallback.',
      verification_command: "curl --noproxy '*' --max-time 2 https://example.com",
      requires_kernel_boundary: true,
    },
  ];

  const preflightItems: PreflightCheckItemDto[] = [
    isolationLevel === 'l3'
      ? {
          id: 'host_isolation_level',
          status: 'warn',
          message:
            'isolation_level `l3` on `macos` requires `l3_container` (`orb` --network=none + proxy bridge) or an Apple-entitled notarized `NEFilterDataProvider`; native stock macOS kernel blocking is never falsely claimed.',
          remediation:
            'Run under `l3_container` using detected runtime `orb` or deploy on Linux with unprivileged `unshare --net` + `nftables`.',
        }
      : {
          id: 'host_isolation_level',
          status: 'pass',
          message:
            isolationLevel === 'l2'
              ? 'isolation_level `l2` is supported on `macos` (kernel_enforced=false): application-layer loopback proxy, remote DNS host-resolver rules, and WebRTC UDP blocking.'
              : 'isolation_level `l1` is supported on `macos` (kernel_enforced=false): application-layer loopback proxy multiplexer and unified CLI env injection.',
          remediation: null,
        },
    {
      id: 'strict_isolation_cache',
      status: 'pass',
      message: strictIsolation
        ? 'strict_isolation = true guarantees effective_shared_asset_cache() is false.'
        : 'strict_isolation = false; effective_shared_asset_cache() is false.',
      remediation: null,
    },
    routingMode === 'proxy' || proxyFixture?.running
      ? {
          id: 'loopback_proxy_addr',
          status: 'pass',
          message: `loopback proxy endpoint \`${loopbackProxyAddr}\` is bound exclusively to a loopback interface on non-zero port ${proxyPort}.`,
          remediation: null,
        }
      : {
          id: 'loopback_proxy_addr',
          status: 'warn',
          message:
            'no active loopback proxy listener bound for L1 direct mode; loopback proxy multiplexing and policy telemetry are inactive.',
          remediation:
            'Start the enclave loopback proxy to enforce domain gates and record metadata-only audit telemetry.',
        },
    {
      id: 'webrtc_non_proxied_udp',
      status: 'pass',
      message:
        'WebRTC non-proxied UDP is disabled; Chromium flags emit `--force-webrtc-ip-handling-policy=disable_non_proxied_udp` and `--enforce-webrtc-ip-permission-check`.',
      remediation: null,
    },
    {
      id: 'remote_dns_safety',
      status: 'pass',
      message:
        routingMode === 'proxy'
          ? 'remote DNS safety verified: Chromium emits `--host-resolver-rules=MAP * ~NOTFOUND , EXCLUDE 127.0.0.1` and upstream_proxy_ref uses `vault://` indirection.'
          : 'L1 direct mode permits local DNS resolution by design; upstream_proxy_ref contains no disallowed plaintext or `socks5://` scheme.',
      remediation: null,
    },
    {
      id: 'fail_closed_enforcement',
      status: 'pass',
      message:
        routingMode === 'proxy'
          ? 'Fail-Closed enforcement verified: valid `vault://` upstream_proxy_ref, bound loopback proxy, and NetworkPolicyEvaluator blocks Fail-Closed when upstream is missing or unhealthy.'
          : 'routing_mode is `direct`; upstream proxy Fail-Closed gate is not required.',
      remediation: null,
    },
  ];

  const preflightPassed = preflightItems.every((item) => item.status !== 'fail');

  return {
    enclave: cleanEnclave,
    os: 'macos',
    arch: 'aarch64',
    isolation_level: isolationLevel,
    routing_mode: routingMode,
    strict_isolation: strictIsolation,
    preflight_passed: preflightPassed,
    capabilities: {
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
        'macOS has no unprivileged Linux network namespace equivalent; native kernel L3 enforcement requires an Apple-entitled, notarized Network Extension (NEFilterDataProvider / NETransparentProxyProvider) and is never claimed active without one.',
        'Use `l3_container` (--network=none container/micro-VM with UDS proxy bridge) for hard egress containment on macOS, or explicitly run at `l2`.',
        'Container runtime `orb` detected in PATH for `l3_container` (--network=none + proxy bridge) isolation.',
      ],
    },
    preflight_items: preflightItems,
    plan: {
      enclave_name: cleanEnclave,
      isolation_level: isolationLevel,
      routing_mode: routingMode,
      strict_isolation: strictIsolation,
      backend: 'mac_os_network_extension',
      loopback_proxy_addr: loopbackProxyAddr,
      linux_nftables_table: linuxNftablesTable,
      linux_nftables_ruleset: linuxNftablesRuleset,
      linux_unshare_args: linuxUnshareArgs,
      macos_advisory: {
        network_extension_class: 'NEFilterDataProvider',
        requires_apple_entitlement: true,
        pf_anchor_name: pfAnchorName,
        pf_anchor_rules: pfAnchorRules,
        leak_check_assertions: leakCheckAssertions,
      },
      windows_wfp_advisory: `Advisory Windows Filtering Platform (WFP) boundary for enclave \`${cleanEnclave}\`: native Windows kernel egress containment requires a signed WFP callout/sublayer provider at FWPM_LAYER_ALE_AUTH_CONNECT_V4/V6 that blocks direct UDP/TCP port 53, drops raw UDP and non-loopback IPv4/IPv6 egress, and permits only loopback TCP to \`${loopbackProxyAddr}\`; use \`l3_container\` (Docker/WSL2) or explicit \`l2\` until a signed WFP driver is deployed.`,
    },
  };
}

// Pure synchronous FIPS 180-4 SHA-256 implementation for deterministic demo audit hash chains
const SHA256_INIT_STATE = [
  0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a, 0x510e527f, 0x9b05688c, 0x1f83d9ab, 0x5be0cd19,
] as const;

const SHA256_ROUND_K = [
  0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4, 0xab1c5ed5,
  0xd807aa98, 0x12835b01, 0x243185be, 0x550c7dc3, 0x72be5d74, 0x80deb1fe, 0x9bdc06a7, 0xc19bf174,
  0xe49b69c1, 0xefbe4786, 0x0fc19dc6, 0x240ca1cc, 0x2de92c6f, 0x4a7484aa, 0x5cb0a9dc, 0x76f988da,
  0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7, 0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967,
  0x27b70a85, 0x2e1b2138, 0x4d2c6dfc, 0x53380d13, 0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85,
  0xa2bfe8a1, 0xa81a664b, 0xc24b8b70, 0xc76c51a3, 0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070,
  0x19a4c116, 0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a, 0x5b9cca4f, 0x682e6ff3,
  0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208, 0x90befffa, 0xa4506ceb, 0xbef9a3f7, 0xc67178f2,
] as const;

function rotr32(value: number, bits: number): number {
  return ((value >>> bits) | (value << (32 - bits))) >>> 0;
}

function sha256HexUtf8(text: string): string {
  const bytes = new TextEncoder().encode(text);
  const bitLenHi = Math.floor((bytes.length * 8) / 0x100000000) >>> 0;
  const bitLenLo = (bytes.length * 8) >>> 0;

  const paddedLen = Math.ceil((bytes.length + 9) / 64) * 64;
  const padded = new Uint8Array(paddedLen);
  padded.set(bytes);
  padded[bytes.length] = 0x80;

  const view = new DataView(padded.buffer);
  view.setUint32(paddedLen - 8, bitLenHi, false);
  view.setUint32(paddedLen - 4, bitLenLo, false);

  let h0: number = SHA256_INIT_STATE[0];
  let h1: number = SHA256_INIT_STATE[1];
  let h2: number = SHA256_INIT_STATE[2];
  let h3: number = SHA256_INIT_STATE[3];
  let h4: number = SHA256_INIT_STATE[4];
  let h5: number = SHA256_INIT_STATE[5];
  let h6: number = SHA256_INIT_STATE[6];
  let h7: number = SHA256_INIT_STATE[7];

  const w = new Uint32Array(64);

  for (let offset = 0; offset < paddedLen; offset += 64) {
    for (let i = 0; i < 16; i += 1) {
      w[i] = view.getUint32(offset + i * 4, false);
    }
    for (let i = 16; i < 64; i += 1) {
      const w15 = w[i - 15] ?? 0;
      const w2 = w[i - 2] ?? 0;
      const w16 = w[i - 16] ?? 0;
      const w7 = w[i - 7] ?? 0;
      const s0 = (rotr32(w15, 7) ^ rotr32(w15, 18) ^ (w15 >>> 3)) >>> 0;
      const s1 = (rotr32(w2, 17) ^ rotr32(w2, 19) ^ (w2 >>> 10)) >>> 0;
      w[i] = (w16 + s0 + w7 + s1) >>> 0;
    }

    let a = h0;
    let b = h1;
    let c = h2;
    let d = h3;
    let e = h4;
    let f = h5;
    let g = h6;
    let h = h7;

    for (let i = 0; i < 64; i += 1) {
      const sum1 = (rotr32(e, 6) ^ rotr32(e, 11) ^ rotr32(e, 25)) >>> 0;
      const ch = ((e & f) ^ (~e & g)) >>> 0;
      const k = SHA256_ROUND_K[i] ?? 0;
      const wi = w[i] ?? 0;
      const temp1 = (h + sum1 + ch + k + wi) >>> 0;
      const sum0 = (rotr32(a, 2) ^ rotr32(a, 13) ^ rotr32(a, 22)) >>> 0;
      const maj = ((a & b) ^ (a & c) ^ (b & c)) >>> 0;
      const temp2 = (sum0 + maj) >>> 0;

      h = g;
      g = f;
      f = e;
      e = (d + temp1) >>> 0;
      d = c;
      c = b;
      b = a;
      a = (temp1 + temp2) >>> 0;
    }

    h0 = (h0 + a) >>> 0;
    h1 = (h1 + b) >>> 0;
    h2 = (h2 + c) >>> 0;
    h3 = (h3 + d) >>> 0;
    h4 = (h4 + e) >>> 0;
    h5 = (h5 + f) >>> 0;
    h6 = (h6 + g) >>> 0;
    h7 = (h7 + h) >>> 0;
  }

  return [h0, h1, h2, h3, h4, h5, h6, h7]
    .map((word) => word.toString(16).padStart(8, '0'))
    .join('');
}

const AUDIT_SENSITIVE_KEY_INDICATORS = [
  'password',
  'passwd',
  'secret',
  'token',
  'cookie',
  'authorization',
  'api_key',
  'apikey',
  'private_key',
  'privatekey',
  'credential',
  'totp',
  'otp',
  'session_id',
  'sessionid',
  'local_storage',
  'localstorage',
  'bearer',
  'passphrase',
] as const;

function redactDemoAuditValue(value: unknown): unknown {
  if (value === null || value === undefined) {
    return value ?? null;
  }
  if (typeof value === 'string') {
    return value
      .replace(/Bearer\s+[A-Za-z0-9._~+/-]+=*/gi, 'Bearer [REDACTED]')
      .replace(/Basic\s+[A-Za-z0-9+/]+=*/gi, 'Basic [REDACTED]')
      .replace(/:\/\/([^/\s:@]+):([^/\s@]+)@/g, '://[REDACTED]:[REDACTED]@');
  }
  if (Array.isArray(value)) {
    return value.map(redactDemoAuditValue);
  }
  if (typeof value === 'object') {
    const out: Record<string, unknown> = {};
    for (const key of Object.keys(value as Record<string, unknown>).sort()) {
      const normalizedKey = key.toLowerCase().replace(/-/g, '_');
      const isSensitive = AUDIT_SENSITIVE_KEY_INDICATORS.some((ind) =>
        normalizedKey.includes(ind)
      );
      if (isSensitive) {
        out[key] = '[REDACTED]';
      } else {
        out[key] = redactDemoAuditValue((value as Record<string, unknown>)[key]);
      }
    }
    return out;
  }
  return value;
}

function escapeCsvField(field: string): string {
  if (!/[",\r\n]/.test(field)) {
    return field;
  }
  return `"${field.replace(/"/g, '""')}"`;
}

export function buildDemoAuditExport(
  records: AuditRecordDto[],
  options?: { format?: AuditExportFormat; enclave?: string | null; limit?: number }
): AuditExportResponseDto {
  const format: AuditExportFormat = options?.format === 'csv' ? 'csv' : 'jsonl';
  const enclaveFilter = options?.enclave?.trim() || null;
  const limit =
    typeof options?.limit === 'number' && Number.isFinite(options.limit) && options.limit > 0
      ? Math.round(options.limit)
      : undefined;

  let filtered = enclaveFilter
    ? records.filter((rec) => rec.enclave === enclaveFilter)
    : [...records];
  if (limit !== undefined && filtered.length > limit) {
    filtered = filtered.slice(0, limit);
  }

  let prevHash = GENESIS_AUDIT_PREV_HASH;
  const signedEntries = filtered.map((record, idx) => {
    const redactedMetadata = redactDemoAuditValue(record.metadata) as Record<string, unknown>;
    const sanitizedRecord: AuditRecordDto = {
      ...record,
      metadata: redactedMetadata,
    };
    const canonicalMetadata = JSON.stringify(redactedMetadata);
    const preimage = [
      'sahasra-audit-chain-v1',
      String(idx),
      prevHash,
      sanitizedRecord.id,
      sanitizedRecord.timestamp,
      sanitizedRecord.enclave,
      sanitizedRecord.hand_id ?? '',
      sanitizedRecord.actor,
      sanitizedRecord.action,
      sanitizedRecord.outcome,
      canonicalMetadata,
    ].join('\0');
    const entryHash = sha256HexUtf8(preimage);
    const signed = {
      sequence: idx,
      prev_hash: prevHash,
      entry_hash: entryHash,
      record: sanitizedRecord,
      canonicalMetadata,
    };
    prevHash = entryHash;
    return signed;
  });

  let content: string;
  if (format === 'csv') {
    const header =
      'sequence,id,timestamp,enclave,hand_id,actor,action,outcome,metadata_json,prev_hash,entry_hash';
    const rows = signedEntries.map((entry) =>
      [
        String(entry.sequence),
        entry.record.id,
        entry.record.timestamp,
        entry.record.enclave,
        entry.record.hand_id ?? '',
        entry.record.actor,
        entry.record.action,
        entry.record.outcome,
        entry.canonicalMetadata,
        entry.prev_hash,
        entry.entry_hash,
      ]
        .map(escapeCsvField)
        .join(',')
    );
    content = `${header}\r\n${rows.map((row) => `${row}\r\n`).join('')}`;
  } else {
    content = signedEntries
      .map((entry) =>
        JSON.stringify({
          sequence: entry.sequence,
          prev_hash: entry.prev_hash,
          entry_hash: entry.entry_hash,
          record: entry.record,
        })
      )
      .join('\n');
    if (signedEntries.length > 0) {
      content += '\n';
    }
  }

  const firstEntry = signedEntries[0];
  const lastEntry = signedEntries[signedEntries.length - 1];

  return {
    format,
    enclave: enclaveFilter,
    entry_count: signedEntries.length,
    chain_valid: true,
    genesis_prev_hash: GENESIS_AUDIT_PREV_HASH,
    head_hash: lastEntry ? lastEntry.entry_hash : null,
    first_timestamp: firstEntry ? firstEntry.record.timestamp : null,
    last_timestamp: lastEntry ? lastEntry.record.timestamp : null,
    failures: [],
    content,
    exported_at: new Date().toISOString(),
  };
}

export const DEMO_DESKTOP_WINDOWS: DesktopWindowInfoDto[] = [
  {
    window_id: 'Sahasra Control Deck:0',
    app_name: 'Sahasra Control Deck',
    title: 'Sahasra Desk · Swarm Grid (9 Hands)',
    bounds: { x: 40, y: 48, width: 1440, height: 900 },
    focused: true,
  },
  {
    window_id: 'Visual Studio Code:1',
    app_name: 'Visual Studio Code',
    title: 'daemon-client.ts — sahasra',
    bounds: { x: 120, y: 84, width: 1380, height: 860 },
    focused: false,
  },
  {
    window_id: 'Google Chrome:2',
    app_name: 'Google Chrome',
    title: 'Release Sign-off · Notion',
    bounds: { x: 220, y: 112, width: 1280, height: 820 },
    focused: false,
  },
  {
    window_id: 'Terminal:3',
    app_name: 'Terminal',
    title: 'sahasra top — ~/.sahasra/sahasrad.sock',
    bounds: { x: 860, y: 520, width: 620, height: 420 },
    focused: false,
  },
];

export const ALL_RBAC_ROLES: readonly RbacRoleDto[] = [
  'viewer',
  'operator',
  'admin',
  'owner',
] as const;

export const ALL_RBAC_PERMISSIONS: readonly string[] = [
  'read_hands',
  'read_enclaves',
  'read_audit',
  'read_fleet',
  'read_license',
  'manage_hands',
  'takeover_hand',
  'run_dag',
  'approve_dag',
  'multi_cursor_sync',
  'manage_enclaves',
  'export_audit',
  'manage_fleet',
  'manage_license',
  'manage_tokens',
] as const;

const INITIAL_DEMO_RBAC_TOKENS: readonly RbacTokenSummaryDto[] = [
  {
    token_id: 'tok_ci_operator_01',
    principal: 'ci-release-bot@sahasra.local',
    role: 'operator',
    allowed_enclaves: ['research', 'staging'],
    created_at: '2026-11-18T09:00:00Z',
    expires_at: '2027-05-18T09:00:00Z',
    revoked: false,
  },
  {
    token_id: 'tok_sec_auditor_02',
    principal: 'compliance-siem@sahasra.local',
    role: 'viewer',
    allowed_enclaves: ['*'],
    created_at: '2026-11-22T14:30:00Z',
    expires_at: '2027-11-22T14:30:00Z',
    revoked: false,
  },
  {
    token_id: 'tok_legacy_admin_03',
    principal: 'former-ops@sahasra.local',
    role: 'admin',
    allowed_enclaves: ['work', 'staging'],
    created_at: '2026-09-01T08:00:00Z',
    expires_at: '2026-12-31T23:59:59Z',
    revoked: true,
  },
];

export function buildDemoRbacStatus(edition: Edition = 'community'): RbacStatusDto {
  const isTeamOrHigher = editionRank(edition) >= editionRank('team');
  const tokens = INITIAL_DEMO_RBAC_TOKENS.map((tok) => ({
    ...tok,
    allowed_enclaves: [...tok.allowed_enclaves],
  }));
  const activeTokenCount = tokens.filter((tok) => !tok.revoked).length;

  return {
    enabled: isTeamOrHigher,
    edition,
    fallback_local_community: !isTeamOrHigher,
    active_principal: isTeamOrHigher ? 'ops-lead@sahasra.local' : 'local-user',
    active_role: 'owner',
    token_count: tokens.length,
    active_token_count: activeTokenCount,
    roles: [...ALL_RBAC_ROLES],
    permissions: [...ALL_RBAC_PERMISSIONS],
    tokens,
  };
}

export const DEMO_RBAC_STATUS: RbacStatusDto = buildDemoRbacStatus('community');

export function editionEnabledFeatures(edition: Edition): string[] {
  const rank = editionRank(edition);
  const features: string[] = [
    'core_runtime',
    'cli_and_tui',
    'local_enclave_and_swarm',
    'standard_mcp',
    'open_source_drivers',
  ];
  if (rank >= editionRank('pro')) {
    features.push(
      'desk_advanced_swarm_grid',
      'semantic_multi_window_sync_pro',
      'network_audit_replay',
      'vault_encrypted_backup_and_templates'
    );
  }
  if (rank >= editionRank('team')) {
    features.push(
      'team_policy_templates_and_approvals',
      'central_compliance_audit_sink',
      'rbac_isolation',
      'strict_policy_enforcement'
    );
  }
  if (rank >= editionRank('cloud_hybrid')) {
    features.push('cloud_hand_pool_overflow', 'remote_live_takeover');
  }
  return features;
}

const INITIAL_DEMO_FLEET_NODES: readonly CloudNodeSpecDto[] = [
  {
    node_id: 'cloud-ap-east-1',
    region: 'ap-northeast-1',
    endpoint_url: 'https://ap-1.fleet.sahasra.cloud',
    total_ram_mb: 8192,
    used_ram_mb: 7168,
    active_hands: 14,
    max_hands: 16,
    supported_engines: ['chromium', 'lightpanda'],
    health: 'degraded',
    labels: { tier: 'overflow-ap', profile: 'burst-eco' },
    last_heartbeat_at: '2026-12-01T15:28:12Z',
  },
  {
    node_id: 'cloud-eu-central-1',
    region: 'eu-central-1',
    endpoint_url: 'https://eu-1.fleet.sahasra.cloud',
    total_ram_mb: 16384,
    used_ram_mb: 11264,
    active_hands: 21,
    max_hands: 32,
    supported_engines: ['chromium', 'obscura', 'camoufox'],
    health: 'healthy',
    labels: { tier: 'compliance-eu', gdpr: 'strict' },
    last_heartbeat_at: '2026-12-01T15:28:14Z',
  },
  {
    node_id: 'cloud-us-west-1',
    region: 'us-west-2',
    endpoint_url: 'https://west-1.fleet.sahasra.cloud',
    total_ram_mb: 16384,
    used_ram_mb: 6144,
    active_hands: 12,
    max_hands: 32,
    supported_engines: ['chromium', 'obscura', 'moli'],
    health: 'healthy',
    labels: { tier: 'gpu-lite', pool: 'burst-west' },
    last_heartbeat_at: '2026-12-01T15:28:14Z',
  },
];

export function buildFleetSnapshotFromNodes(
  nodes: readonly CloudNodeSpecDto[],
  overflowMode: OverflowModeDto = 'cloud_on_pressure'
): FleetSnapshotDto {
  const sortedNodes = [...nodes]
    .sort((a, b) => a.node_id.localeCompare(b.node_id))
    .map((node) => ({
      ...node,
      supported_engines: [...node.supported_engines],
      labels: { ...node.labels },
    }));

  let healthyNodes = 0;
  let totalRamMb = 0;
  let usedRamMb = 0;
  let totalActiveHands = 0;

  for (const node of sortedNodes) {
    if (node.health === 'healthy') {
      healthyNodes += 1;
    }
    totalRamMb += node.total_ram_mb;
    usedRamMb += node.used_ram_mb;
    totalActiveHands += node.active_hands;
  }

  return {
    overflow_mode: overflowMode,
    total_nodes: sortedNodes.length,
    healthy_nodes: healthyNodes,
    total_ram_mb: totalRamMb,
    used_ram_mb: usedRamMb,
    total_active_hands: totalActiveHands,
    nodes: sortedNodes,
  };
}

export const INITIAL_DEMO_FLEET_SNAPSHOT: FleetSnapshotDto = buildFleetSnapshotFromNodes(
  INITIAL_DEMO_FLEET_NODES,
  'cloud_on_pressure'
);

export const INITIAL_DEMO_SCHEDULES: readonly ScheduleTaskSummaryDto[] = [
  {
    id: 'sched_drop_01',
    name: 'Limited Edition Keycap Drop',
    enclave: 'shop',
    url: 'https://shop.example.com/item/limited-keycap-set',
    state: 'waiting_human_payment',
    execution_profile: 'hybrid_protocol',
    hand_id: 'h3',
    takeover_token: 'tk_pay_sched_drop_01',
    attempts: 1,
    last_condition_matched: true,
    last_note:
      'Protocol order reserved (ORD-2026-9941). Paused in Focus Takeover waiting for human payment review.',
    last_error: null,
    clock_offset_ms: 14,
    probe_rtt_ms: 8,
    trigger_dispatch_latency_ms: 11,
    checkout_url: 'https://shop.example.com/checkout/ORD-2026-9941',
    order_id: 'ORD-2026-9941',
    persisted: true,
    created_at: '2026-12-03T07:10:00Z',
    updated_at: '2026-12-03T07:30:01Z',
    triggered_at: '2026-12-03T07:30:00Z',
    handoff_at: '2026-12-03T07:30:01Z',
    completed_at: null,
    trigger: {
      kind: 'at',
      run_at: '2026-12-03T07:30:00Z',
      prewarm_secs: 15,
    },
    handoff_mode: 'wait_for_human_payment',
    notify_desktop: true,
  },
  {
    id: 'sched_restock_02',
    name: 'GPU Restock Eco Watcher',
    enclave: 'shop',
    url: 'https://store.example.com/gpu/rtx-workstation',
    state: 'watching',
    execution_profile: 'turbo_browser',
    hand_id: null,
    takeover_token: null,
    attempts: 14,
    last_condition_matched: false,
    last_note: 'Eco watch (~2 MiB) polling every 2000ms for "立即购买"; ready to escalate to Chromium.',
    last_error: null,
    clock_offset_ms: -6,
    probe_rtt_ms: 19,
    trigger_dispatch_latency_ms: 16,
    checkout_url: null,
    order_id: null,
    persisted: true,
    created_at: '2026-12-03T07:15:00Z',
    updated_at: '2026-12-03T07:38:40Z',
    triggered_at: null,
    handoff_at: null,
    completed_at: null,
    trigger: {
      kind: 'poll',
      interval_ms: 2000,
      max_attempts: 100,
      watch_mode: 'eco',
      condition: {
        kind: 'text_contains',
        needle: '立即购买',
        case_sensitive: false,
      },
    },
    handoff_mode: 'wait_for_human_payment',
    notify_desktop: true,
  },
  {
    id: 'sched_verify_03',
    name: 'Concert Ticket Pre-Sale',
    enclave: 'shop',
    url: 'https://tickets.example.com/event/2026-finale',
    state: 'waiting_human_verification',
    execution_profile: 'standard_browser',
    hand_id: 'h5',
    takeover_token: 'tk_verify_sched_03',
    attempts: 2,
    last_condition_matched: true,
    last_note:
      'CAPTCHA guard triggered ("安全验证" detected). Automation halted safely for human takeover.',
    last_error: null,
    clock_offset_ms: 9,
    probe_rtt_ms: 24,
    trigger_dispatch_latency_ms: 28,
    checkout_url: null,
    order_id: null,
    persisted: true,
    created_at: '2026-12-03T07:20:00Z',
    updated_at: '2026-12-03T07:36:12Z',
    triggered_at: '2026-12-03T07:36:10Z',
    handoff_at: '2026-12-03T07:36:12Z',
    completed_at: null,
    trigger: {
      kind: 'at',
      run_at: '2026-12-03T07:36:10Z',
      prewarm_secs: 15,
    },
    handoff_mode: 'wait_for_human_payment',
    notify_desktop: true,
  },
];

export const INITIAL_DEMO_OTA_STATUS: OtaStatusResponseDto = {
  current_version: '1.0.1',
  channel: 'stable',
  state: 'available',
  available_version: '1.1.0',
  staged_version: null,
  staged_path: null,
  staged_sha256: null,
  signature_verified: false,
  busy_sessions: 2,
  busy_reason: '1 active Takeover session (h3) and 1 active Watch task waiting for human handoff',
  deferred_apply: false,
  rollback_available: true,
  previous_binary_path: '~/.sahasra/bin/sahasrad.v1.0.0.bak',
  last_checked_at: '2026-12-03T07:35:00Z',
  last_error: null,
  hot_reloads_count: 2,
  last_recovery: {
    recovered: true,
    from_version: '1.0.0',
    to_version: '1.0.1',
    hands_restored: 7,
    hands_failed: 0,
    schedules_restored: 3,
    recovered_at: '2026-12-03T07:05:12Z',
  },
};

export const INITIAL_DEMO_OTA_POLICY: OtaAutoPolicyDto = {
  enabled: true,
  check_interval_secs: 3600,
  auto_stage: true,
  auto_apply_when_idle: true,
  channel: 'stable',
  manifest_url: null,
  require_ed25519_signature: true,
};

export const INITIAL_DEMO_CONFIG_RELOAD: ConfigReloadResponseDto = {
  reloaded: true,
  zero_downtime: true,
  hot_reloads_count: 2,
  preserved_hands: 8,
  enclaves_reloaded: 4,
  scripts_loaded: 3,
  changed_keys: ['ram_governor.warn_pct', 'enclaves.shop.fail_closed', 'scripts.hot_reload'],
  config_path: '~/.sahasra/config.toml',
  reloaded_at: '2026-12-03T07:25:00Z',
  message: 'Zero-downtime config & scripts hot-reload succeeded; all active Hands preserved.',
};

export const INITIAL_DEMO_SCRIPTS: readonly ScriptRecordDto[] = [
  {
    name: 'builtin-order-pipeline',
    kind: 'protocol_pipeline',
    description:
      'Zero-browser Rustls HTTP/2 stock check & order reservation pipeline (~2 MiB RAM). Only materializes Chromium for human payment handoff — never auto-pays or bypasses CAPTCHAs.',
    source: 'builtin',
    path: 'builtin://scripts/builtin-order-pipeline.json',
    content: null,
    pipeline: {
      name: 'builtin-order-pipeline',
      description: 'Probe inventory via ETag, reserve SKU, and pause for human payment takeover',
      steps: [
        {
          name: 'probe_inventory',
          method: 'GET',
          url: 'https://shop.example.com/api/v1/stock?sku={{sku}}',
          respect_etag: true,
          extract_json: {
            in_stock: 'data.in_stock',
            stock_token: 'data.stock_token',
          },
          assert_contains: 'true',
        },
        {
          name: 'reserve_order',
          method: 'POST',
          url: 'https://shop.example.com/api/v1/orders/reserve',
          headers: {
            'Content-Type': 'application/json',
            'X-Stock-Token': '{{stock_token}}',
          },
          body: '{"sku":"{{sku}}","qty":"{{qty}}"}',
          extract_json: {
            order_id: 'data.order_id',
            checkout_url: 'data.checkout_url',
          },
          handoff_on_success: 'handoff_payment',
        },
      ],
    },
    tags: ['zero-browser', 'commerce', 'payment-handoff', 'rustls'],
    updated_at: '2026-12-03T07:00:00Z',
  },
  {
    name: 'builtin-restock-probe',
    kind: 'protocol_pipeline',
    description:
      'Sub-10ms ETag / If-None-Match availability probe running purely over native HTTP/2 at ~2 MiB RAM without starting Chromium.',
    source: 'builtin',
    path: 'builtin://scripts/builtin-restock-probe.json',
    content: null,
    pipeline: {
      name: 'builtin-restock-probe',
      description: 'Lightweight ETag availability probe with zero browser allocation',
      steps: [
        {
          name: 'head_etag',
          method: 'HEAD',
          url: 'https://store.example.com/api/sku/{{sku}}/status',
          respect_etag: true,
        },
        {
          name: 'fetch_availability',
          method: 'GET',
          url: 'https://store.example.com/api/sku/{{sku}}/status',
          extract_json: {
            in_stock: 'available',
            stock_count: 'remaining',
            price_usd: 'price_usd',
          },
        },
      ],
    },
    tags: ['zero-browser', 'restock', 'etag', 'low-ram'],
    updated_at: '2026-12-03T07:00:00Z',
  },
  {
    name: 'builtin-webhook-monitor',
    kind: 'python',
    description:
      'Zero-browser Python health & webhook notifier running inside Enclave NetPolicyGuard with Vault cookie/header injection.',
    source: 'builtin',
    path: 'builtin://scripts/builtin-webhook-monitor.py',
    content: [
      '#!/usr/bin/env python3',
      '"""Zero-browser webhook & endpoint monitor (runs at ~6 MiB RAM, no Chromium)."""',
      'import json',
      'import os',
      'import time',
      '',
      'target = os.environ.get("SAHASRA_VAR_TARGET_URL", "https://status.example.com/health")',
      'enclave = os.environ.get("SAHASRA_ENCLAVE", "research")',
      'started = time.perf_counter()',
      'payload = {',
      '    "ok": True,',
      '    "enclave": enclave,',
      '    "target": target,',
      '    "browser_launched": False,',
      '    "handoff_action": "done",',
      '    "latency_ms": round((time.perf_counter() - started) * 1000, 2),',
      '}',
      'print(json.dumps(payload))',
    ].join('\n'),
    pipeline: null,
    tags: ['zero-browser', 'python', 'webhook', 'monitor'],
    updated_at: '2026-12-03T07:00:00Z',
  },
];

export function scriptRecordToSummary(
  record: ScriptRecordDto,
  hotReloaded = false
): ScriptSummaryDto {
  return {
    name: record.name,
    kind: record.kind,
    description: record.description,
    source: record.source,
    path: record.path,
    hot_reloaded: hotReloaded,
    updated_at: record.updated_at,
    tags: [...record.tags],
  };
}

// ---------------------------------------------------------------------------
// Wave G Zero-Browser Script Recorder Demo Fixtures & TOML Serializer
// ---------------------------------------------------------------------------

function formatTomlKey(key: string): string {
  return /^[A-Za-z0-9_-]+$/.test(key) ? key : JSON.stringify(key);
}

function formatTomlString(value: string): string {
  return JSON.stringify(value);
}

function formatTomlMapSection(header: string, entries: Record<string, unknown>): string[] {
  const keys = Object.keys(entries);
  if (keys.length === 0) {
    return [];
  }
  const lines = [`[${header}]`];
  for (const key of keys) {
    const val = entries[key];
    if (val === undefined || val === null) {
      continue;
    }
    lines.push(`${formatTomlKey(key)} = ${formatTomlString(String(val))}`);
  }
  return lines.length > 1 ? lines : [];
}

function isPlainRecord(value: unknown): value is Record<string, unknown> {
  return typeof value === 'object' && value !== null && !Array.isArray(value);
}

/**
 * Serializes a `ProtocolPipelineSpec` JSON object into clean, deterministic TOML
 * matching `sahasrad`'s `ProtocolPipelineSpec` schema.
 */
export function serializeProtocolPipelineToToml(pipeline: Record<string, unknown>): string {
  const blocks: string[] = [];
  const topLines: string[] = [];

  if (typeof pipeline.handoff_checkout_var === 'string' && pipeline.handoff_checkout_var.trim()) {
    topLines.push(`handoff_checkout_var = ${formatTomlString(pipeline.handoff_checkout_var)}`);
  }
  if (typeof pipeline.handoff_order_id_var === 'string' && pipeline.handoff_order_id_var.trim()) {
    topLines.push(`handoff_order_id_var = ${formatTomlString(pipeline.handoff_order_id_var)}`);
  }
  if (typeof pipeline.materialize_browser_on_handoff === 'boolean') {
    topLines.push(
      `materialize_browser_on_handoff = ${pipeline.materialize_browser_on_handoff ? 'true' : 'false'}`
    );
  }
  if (topLines.length > 0) {
    blocks.push(topLines.join('\n'));
  }

  if (isPlainRecord(pipeline.vars)) {
    const varsLines = formatTomlMapSection('vars', pipeline.vars);
    if (varsLines.length > 0) {
      blocks.push(varsLines.join('\n'));
    }
  }

  const rawSteps = Array.isArray(pipeline.steps) ? pipeline.steps : [];
  for (let i = 0; i < rawSteps.length; i += 1) {
    const step = rawSteps[i];
    if (!isPlainRecord(step)) {
      continue;
    }
    const stepLines: string[] = ['[[steps]]'];
    const name =
      typeof step.name === 'string' && step.name.trim() ? step.name.trim() : `step_${i + 1}`;
    const method =
      typeof step.method === 'string' && step.method.trim()
        ? step.method.trim().toUpperCase()
        : 'GET';
    const url = typeof step.url === 'string' ? step.url : '';
    stepLines.push(`name = ${formatTomlString(name)}`);
    stepLines.push(`method = ${formatTomlString(method)}`);
    stepLines.push(`url = ${formatTomlString(url)}`);
    if (typeof step.body === 'string' && step.body.length > 0) {
      stepLines.push(`body = ${formatTomlString(step.body)}`);
    }
    if (typeof step.expect_status_min === 'number' && Number.isFinite(step.expect_status_min)) {
      stepLines.push(`expect_status_min = ${Math.round(step.expect_status_min)}`);
    }
    if (typeof step.expect_status_max === 'number' && Number.isFinite(step.expect_status_max)) {
      stepLines.push(`expect_status_max = ${Math.round(step.expect_status_max)}`);
    }
    if (typeof step.timeout_ms === 'number' && Number.isFinite(step.timeout_ms)) {
      stepLines.push(`timeout_ms = ${Math.round(step.timeout_ms)}`);
    }
    blocks.push(stepLines.join('\n'));

    if (isPlainRecord(step.headers)) {
      const headerLines = formatTomlMapSection('steps.headers', step.headers);
      if (headerLines.length > 0) {
        blocks.push(headerLines.join('\n'));
      }
    }
    if (isPlainRecord(step.extract_json)) {
      const extractLines = formatTomlMapSection('steps.extract_json', step.extract_json);
      if (extractLines.length > 0) {
        blocks.push(extractLines.join('\n'));
      }
    }
    if (isPlainRecord(step.extract_header)) {
      const headerExtractLines = formatTomlMapSection('steps.extract_header', step.extract_header);
      if (headerExtractLines.length > 0) {
        blocks.push(headerExtractLines.join('\n'));
      }
    }
    if (isPlainRecord(step.extract_cookie)) {
      const cookieExtractLines = formatTomlMapSection('steps.extract_cookie', step.extract_cookie);
      if (cookieExtractLines.length > 0) {
        blocks.push(cookieExtractLines.join('\n'));
      }
    }
  }

  return blocks.length > 0 ? `${blocks.join('\n\n')}\n` : '';
}

function resolveDemoRecordingOrigin(handUrl: string | undefined, includeHosts: string[]): string {
  const firstHost = includeHosts.map((h) => h.trim()).find((h) => h.length > 0);
  if (firstHost) {
    const cleanHost = firstHost.replace(/^https?:\/\//i, '').replace(/\/.*$/, '');
    if (cleanHost) {
      return `https://${cleanHost}`;
    }
  }
  if (handUrl) {
    try {
      const parsed = new URL(handUrl);
      if (parsed.protocol === 'http:' || parsed.protocol === 'https:') {
        return `https://api.${parsed.hostname.replace(/^www\./, '')}`;
      }
    } catch {
      // Fallback below.
    }
  }
  return 'https://api.shop.example.com';
}

export function buildDemoRecordingExchangeSequence(options: {
  handUrl?: string;
  includeHosts?: string[];
  startedAtIso?: string;
}): CapturedHttpExchangeSummary[] {
  const origin = resolveDemoRecordingOrigin(options.handUrl, options.includeHosts ?? []);
  const startMs = options.startedAtIso ? Date.parse(options.startedAtIso) : Date.now();
  const baseTime = Number.isFinite(startMs) ? startMs : Date.now();

  return [
    {
      seq: 1,
      method: 'GET',
      url: `${origin}/v1/session/bootstrap`,
      status: 200,
      content_type: 'application/json',
      resource_type: 'fetch',
      duration_ms: 14,
      captured_at: new Date(baseTime + 400).toISOString(),
    },
    {
      seq: 2,
      method: 'GET',
      url: `${origin}/v1/inventory?sku=KEYCAP-A1`,
      status: 200,
      content_type: 'application/json',
      resource_type: 'fetch',
      duration_ms: 19,
      captured_at: new Date(baseTime + 1800).toISOString(),
    },
    {
      seq: 3,
      method: 'POST',
      url: `${origin}/v1/cart/items`,
      status: 201,
      content_type: 'application/json',
      resource_type: 'xhr',
      duration_ms: 31,
      captured_at: new Date(baseTime + 3200).toISOString(),
    },
    {
      seq: 4,
      method: 'POST',
      url: `${origin}/v1/orders/reserve`,
      status: 200,
      content_type: 'application/json',
      resource_type: 'fetch',
      duration_ms: 42,
      captured_at: new Date(baseTime + 4600).toISOString(),
    },
  ];
}

export function buildIdleDemoRecordingStatus(handId: string): ScriptRecordingStatus {
  return {
    hand_id: handId,
    recording: false,
    started_at: null,
    captured_count: 0,
    ignored_static_count: 0,
    include_hosts: [],
    ignore_static_assets: true,
    max_entries: 200,
    captured_requests: [],
  };
}

export function buildDemoStopRecordingSynthesis(options: {
  handId: string;
  enclave: string;
  capturedRequests: CapturedHttpExchangeSummary[];
  scriptName?: string | null;
  saveScript?: boolean;
  saveCookiesToVault?: boolean;
  vaultSessionKey?: string | null;
  minStatus?: number;
  maxStatus?: number;
}): StopScriptRecordingResponse {
  const minStatus = options.minStatus ?? 200;
  const maxStatus = options.maxStatus ?? 299;
  const saveCookies = options.saveCookiesToVault !== false;
  const warnings: string[] = [];

  const filtered = options.capturedRequests.filter((ex) => {
    if (ex.status === null) {
      return true;
    }
    return ex.status >= minStatus && ex.status <= maxStatus;
  });

  if (filtered.length < options.capturedRequests.length) {
    warnings.push(
      `Skipped ${options.capturedRequests.length - filtered.length} exchange(s) outside status range ${minStatus}..${maxStatus}.`
    );
  }

  const effectiveExchanges =
    filtered.length > 0
      ? filtered
      : buildDemoRecordingExchangeSequence({ startedAtIso: new Date().toISOString() }).slice(0, 2);

  if (options.capturedRequests.length === 0) {
    warnings.push(
      'Demo mode synthesized a starter 2-step zero-browser template because no browser traffic was polled yet.'
    );
  }

  const extractedVars: string[] = [];
  const pushVar = (name: string) => {
    if (!extractedVars.includes(name)) {
      extractedVars.push(name);
    }
  };

  let hasOrderStep = false;
  const steps = effectiveExchanges.map((ex, idx) => {
    const urlLower = ex.url.toLowerCase();
    const isSession = urlLower.includes('session') || idx === 0;
    const isInventory = urlLower.includes('inventory') || urlLower.includes('stock');
    const isCart = urlLower.includes('cart');
    const isReserve = urlLower.includes('reserve') || urlLower.includes('order');

    const headers: Record<string, string> = {
      accept: 'application/json',
    };
    const extractJson: Record<string, string> = {};
    let body: string | undefined;
    let stepName = `step_${idx + 1}_${ex.method.toLowerCase()}`;

    if (isSession) {
      stepName = 'bootstrap_session';
      extractJson.csrf_token = 'data.csrf_token';
      pushVar('csrf_token');
    } else if (isInventory) {
      stepName = 'probe_inventory';
      extractJson.in_stock = 'data.in_stock';
      extractJson.stock_token = 'data.stock_token';
      pushVar('in_stock');
      pushVar('stock_token');
    } else if (isCart) {
      stepName = 'add_to_cart';
      headers['content-type'] = 'application/json';
      if (extractedVars.includes('csrf_token')) {
        headers['x-csrf-token'] = '{{csrf_token}}';
      }
      body = '{"sku":"{{sku}}","qty":"{{qty}}","stock_token":"{{stock_token}}"}';
      extractJson.cart_id = 'data.cart_id';
      pushVar('cart_id');
    } else if (isReserve) {
      stepName = 'reserve_order';
      hasOrderStep = true;
      headers['content-type'] = 'application/json';
      if (extractedVars.includes('csrf_token')) {
        headers['x-csrf-token'] = '{{csrf_token}}';
      }
      body = '{"cart_id":"{{cart_id}}","sku":"{{sku}}","qty":"{{qty}}"}';
      extractJson.order_id = 'data.order_id';
      extractJson.checkout_url = 'data.checkout_url';
      pushVar('order_id');
      pushVar('checkout_url');
    } else if (ex.method === 'POST' || ex.method === 'PUT' || ex.method === 'PATCH') {
      headers['content-type'] = 'application/json';
      if (extractedVars.includes('csrf_token')) {
        headers['x-csrf-token'] = '{{csrf_token}}';
      }
      body = '{"sku":"{{sku}}"}';
      extractJson[`step_${idx + 1}_id`] = 'data.id';
      pushVar(`step_${idx + 1}_id`);
    }

    const parameterizedUrl = ex.url.replace(/sku=KEYCAP-A1/i, 'sku={{sku}}');

    return {
      name: stepName,
      method: ex.method,
      url: parameterizedUrl,
      headers,
      ...(body ? { body } : {}),
      extract_json: extractJson,
      expect_status_min: minStatus,
      expect_status_max: maxStatus,
    };
  });

  const pipeline: Record<string, unknown> = {
    steps,
    vars: {
      sku: 'KEYCAP-A1',
      qty: '1',
    },
    ...(hasOrderStep
      ? {
          handoff_checkout_var: 'checkout_url',
          handoff_order_id_var: 'order_id',
        }
      : {}),
    materialize_browser_on_handoff: false,
  };

  const pipelineToml = serializeProtocolPipelineToToml(pipeline);
  const cookiesCaptured = 4;
  const vaultSessionKey = saveCookies
    ? options.vaultSessionKey?.trim() || `vault://enclaves/${options.enclave}/sessions/${options.handId}`
    : null;

  if (!saveCookies) {
    warnings.push(
      'Cookies were captured in memory only (save_cookies_to_vault=false); authenticated endpoints may need a Vault session bridge.'
    );
  }

  const cleanScriptName = options.scriptName?.trim() || null;
  const shouldSave = Boolean(options.saveScript || cleanScriptName);
  const savedScriptName = shouldSave
    ? (cleanScriptName ?? `recorded-${options.handId}-pipeline`)
    : null;

  return {
    hand_id: options.handId,
    enclave: options.enclave,
    captured_count: options.capturedRequests.length,
    synthesized_steps: steps.length,
    extracted_variables: extractedVars,
    cookies_captured: cookiesCaptured,
    cookies_saved_to_vault: saveCookies,
    vault_session_key: vaultSessionKey,
    saved_script_name: savedScriptName,
    pipeline,
    pipeline_toml: pipelineToml,
    warnings,
  };
}
