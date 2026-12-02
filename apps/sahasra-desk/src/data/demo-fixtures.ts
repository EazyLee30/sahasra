import type {
  AuditRecordDto,
  DaemonEvent,
  DagRunSummaryDto,
  Edition,
  EnclaveProxyStatusDto,
  EntitlementCapability,
  GovernorEvictionCandidateDto,
  GovernorWatermark,
  HandSummary,
  HealthResponse,
  HumanInputKind,
  LicenseStatusResponse,
  MultiCursorGroupDto,
  RamGovernorStatusDto,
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
