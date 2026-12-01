import type {
  AuditRecordDto,
  DaemonEvent,
  Edition,
  EntitlementCapability,
  HandSummary,
  HealthResponse,
  LicenseStatusResponse,
  MultiCursorGroupDto,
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
