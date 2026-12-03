import {
  type FormEvent,
  type KeyboardEvent,
  useCallback,
  useEffect,
  useMemo,
  useRef,
  useState,
} from 'react';
import { EDITION_CATALOG } from '../data/demo-fixtures';
import type { DaemonControlClient } from '../lib/daemon-client';
import type {
  ApiHandInvokeRequestDto,
  ApiHttpMethodDto,
  ApiResponseResultDto,
  AuditExportFormat,
  AuditExportResponseDto,
  CloudNodeHealthDto,
  ConfigReloadResponseDto,
  ConnectionMode,
  DesktopActionInvokeRequestDto,
  DesktopActionResultDto,
  DesktopActionSpecDto,
  DiscoverySourceDto,
  Edition,
  EnclaveIsolationReportDto,
  EngineMatrixReportDto,
  FleetSnapshotDto,
  L3IsolationBackendDto,
  LicenseStatusResponse,
  LicenseVerifyResponseDto,
  McpToolCallResultDto,
  McpToolInvokeRequestDto,
  OtaApplyResponseDto,
  OtaAutoPolicyDto,
  OtaChannel,
  OtaCheckResponseDto,
  OtaRollbackResponseDto,
  OtaStageResponseDto,
  OtaStatusResponseDto,
  OtaUpdateState,
  OverflowModeDto,
  PreflightCheckStatusDto,
  RbacStatusDto,
  RegisterFleetNodeRequestDto,
} from '../types/control-plane';

export type EcosystemTabId =
  | 'engines'
  | 'isolation_audit'
  | 'hands'
  | 'commercial'
  | 'updates_reload';

export interface EcosystemDrawerProps {
  open: boolean;
  initialTab?: EcosystemTabId;
  connectionMode: ConnectionMode;
  daemonClient: DaemonControlClient;
  enclaves: string[];
  licenseStatus: LicenseStatusResponse;
  activeHandsCount?: number;
  otaStatus?: OtaStatusResponseDto | null;
  onClose: () => void;
  onLicenseActivated?: (result: LicenseVerifyResponseDto) => void;
  onOtaStatusChange?: (status: OtaStatusResponseDto) => void;
  onOtaSwapInitiated?: (info: {
    fromVersion: string;
    toVersion: string | null;
    action: 'apply' | 'rollback';
  }) => void;
}

interface TabDescriptor {
  id: EcosystemTabId;
  label: string;
  phase: string;
}

const ECOSYSTEM_TABS: readonly TabDescriptor[] = [
  { id: 'engines', label: 'Engines', phase: 'P5' },
  { id: 'isolation_audit', label: 'Isolation & Audit', phase: 'P6' },
  { id: 'hands', label: 'Multi-Kind Hands', phase: 'P5–6' },
  { id: 'commercial', label: 'Pro / Team / Cloud', phase: 'P7' },
  { id: 'updates_reload', label: 'Updates & Reload', phase: 'OTA' },
] as const;

const OTA_CHANNELS: readonly OtaChannel[] = ['stable', 'beta', 'nightly'] as const;

const OTA_CHECK_INTERVAL_OPTIONS: readonly { secs: number; label: string }[] = [
  { secs: 300, label: 'Every 5 min (300s)' },
  { secs: 900, label: 'Every 15 min (900s)' },
  { secs: 1800, label: 'Every 30 min (1800s)' },
  { secs: 3600, label: 'Every 1 hour (3600s)' },
  { secs: 21600, label: 'Every 6 hours (21600s)' },
  { secs: 86400, label: 'Every 24 hours (86400s)' },
] as const;

function otaStatePillClass(state: OtaUpdateState): string {
  switch (state) {
    case 'staged':
    case 'applied':
    case 'up_to_date':
      return 'eco-pill--emerald';
    case 'available':
      return 'eco-pill--jade';
    case 'deferred_busy':
    case 'rolled_back':
      return 'eco-pill--gold';
    case 'checking':
    case 'staging':
    case 'applying':
      return 'eco-pill--azure';
    case 'failed':
      return 'eco-pill--crimson';
    case 'idle':
      return 'eco-pill--muted';
  }
}

const API_HTTP_METHODS: readonly ApiHttpMethodDto[] = [
  'GET',
  'POST',
  'PUT',
  'PATCH',
  'DELETE',
  'HEAD',
] as const;

type IsolationPreviewTab = 'linux' | 'macos' | 'windows';
type SupervisedDesktopActionKind = 'focus_window' | 'click' | 'type_text' | 'press_key';

function connectionModeLabel(mode: ConnectionMode): string {
  switch (mode) {
    case 'live-tauri':
      return 'LIVE · TAURI UDS';
    case 'live-http':
      return 'LIVE · HTTP';
    case 'demo-simulation':
      return 'DEMO · SIM';
  }
}

function formatShortTimestamp(ts: string | null | undefined): string {
  if (!ts) {
    return '—';
  }
  const date = new Date(ts);
  if (Number.isNaN(date.getTime())) {
    return ts;
  }
  const hh = String(date.getHours()).padStart(2, '0');
  const mm = String(date.getMinutes()).padStart(2, '0');
  const ss = String(date.getSeconds()).padStart(2, '0');
  return `${hh}:${mm}:${ss}`;
}

function formatDateOrDash(ts: string | null | undefined): string {
  if (!ts) {
    return '—';
  }
  const date = new Date(ts);
  if (Number.isNaN(date.getTime())) {
    return ts;
  }
  return date.toISOString().slice(0, 10);
}

function formatDiscoverySource(source: DiscoverySourceDto | null): string {
  if (!source) {
    return 'Not discovered';
  }
  switch (source) {
    case 'env_override':
      return 'ENV Override';
    case 'config_override':
      return 'Config Override';
    case 'standard_path':
      return 'Standard Path';
    case 'path_lookup':
      return 'PATH Lookup';
  }
}

function formatIsolationBackend(backend: L3IsolationBackendDto): string {
  switch (backend) {
    case 'linux_net_ns_nftables':
      return 'Linux netns + nftables';
    case 'mac_os_network_extension':
      return 'macOS NetworkExtension / pf';
    case 'windows_wfp':
      return 'Windows Filtering Platform';
    case 'unsupported':
      return 'Unsupported / Advisory Only';
  }
}

function formatOverflowMode(mode: OverflowModeDto): string {
  switch (mode) {
    case 'local_only':
      return 'LOCAL ONLY';
    case 'cloud_on_pressure':
      return 'CLOUD ON PRESSURE';
    case 'cloud_only':
      return 'CLOUD ONLY';
  }
}

function formatEditionLabel(edition: Edition): string {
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

function preflightStatusLabel(status: PreflightCheckStatusDto): string {
  switch (status) {
    case 'pass':
      return 'PASS';
    case 'warn':
      return 'WARN';
    case 'fail':
      return 'FAIL';
  }
}

function fleetHealthClass(health: CloudNodeHealthDto): string {
  switch (health) {
    case 'healthy':
      return 'eco-pill--jade';
    case 'degraded':
      return 'eco-pill--gold';
    case 'draining':
      return 'eco-pill--violet';
    case 'offline':
      return 'eco-pill--crimson';
  }
}

function httpStatusClass(code: number): string {
  if (code >= 200 && code < 300) {
    return 'eco-pill--emerald';
  }
  if (code >= 300 && code < 400) {
    return 'eco-pill--azure';
  }
  if (code >= 400 && code < 500) {
    return 'eco-pill--gold';
  }
  return 'eco-pill--crimson';
}

function clampPct(value: number): number {
  if (!Number.isFinite(value)) {
    return 0;
  }
  return Math.max(0, Math.min(100, value));
}

function pressureFillClass(pct: number): string {
  if (pct >= 85) {
    return 'eco-bar-fill--critical';
  }
  if (pct >= 65) {
    return 'eco-bar-fill--warn';
  }
  return 'eco-bar-fill--normal';
}

function truncateHash(hash: string | null): string {
  if (!hash) {
    return '—';
  }
  if (hash.length <= 20) {
    return hash;
  }
  return `${hash.slice(0, 10)}…${hash.slice(-8)}`;
}

function formatUnknownPayload(value: unknown): string {
  if (typeof value === 'string') {
    return value;
  }
  try {
    return JSON.stringify(value, null, 2);
  } catch {
    return String(value);
  }
}

function parseJsonObjectInput(
  raw: string,
  fieldLabel: string
): { ok: true; value: Record<string, unknown> } | { ok: false; error: string } {
  const trimmed = raw.trim();
  if (trimmed.length === 0) {
    return { ok: true, value: {} };
  }
  try {
    const parsed: unknown = JSON.parse(trimmed);
    if (parsed === null || typeof parsed !== 'object' || Array.isArray(parsed)) {
      return { ok: false, error: `${fieldLabel} must be a valid JSON object.` };
    }
    return { ok: true, value: parsed as Record<string, unknown> };
  } catch (err) {
    return {
      ok: false,
      error: `${fieldLabel} JSON parse error: ${err instanceof Error ? err.message : 'invalid JSON'}`,
    };
  }
}

function parseJsonValueInput(
  raw: string,
  fieldLabel: string
): { ok: true; value: unknown } | { ok: false; error: string } {
  const trimmed = raw.trim();
  if (trimmed.length === 0) {
    return { ok: true, value: undefined };
  }
  try {
    return { ok: true, value: JSON.parse(trimmed) };
  } catch (err) {
    return {
      ok: false,
      error: `${fieldLabel} JSON parse error: ${err instanceof Error ? err.message : 'invalid JSON'}`,
    };
  }
}

function parseCommaList(raw: string): string[] {
  return raw
    .split(',')
    .map((item) => item.trim())
    .filter((item) => item.length > 0);
}

export function EcosystemDrawer({
  open,
  initialTab = 'engines',
  connectionMode,
  daemonClient,
  enclaves,
  licenseStatus,
  activeHandsCount = 0,
  otaStatus: externalOtaStatus = null,
  onClose,
  onLicenseActivated,
  onOtaStatusChange,
  onOtaSwapInitiated,
}: EcosystemDrawerProps) {
  const availableEnclaves = useMemo(() => {
    const unique = Array.from(
      new Set(enclaves.map((item) => item.trim()).filter((item) => item.length > 0))
    );
    return unique.length > 0 ? unique : ['work', 'research', 'finance', 'default'];
  }, [enclaves]);

  const [activeTab, setActiveTab] = useState<EcosystemTabId>(initialTab);
  const [selectedEnclave, setSelectedEnclave] = useState<string>(
    () => availableEnclaves[0] ?? 'work'
  );
  const [copyNotice, setCopyNotice] = useState<string | null>(null);

  // Tab 1: Engine Matrix state
  const [engineMatrix, setEngineMatrix] = useState<EngineMatrixReportDto | null>(null);
  const [engineLoading, setEngineLoading] = useState(false);
  const [engineError, setEngineError] = useState<string | null>(null);

  // Tab 2: Isolation & Audit state
  const [isolationReport, setIsolationReport] = useState<EnclaveIsolationReportDto | null>(null);
  const [isolationLoading, setIsolationLoading] = useState(false);
  const [isolationError, setIsolationError] = useState<string | null>(null);
  const [isolationPreviewTab, setIsolationPreviewTab] = useState<IsolationPreviewTab>('linux');

  const [auditFormat, setAuditFormat] = useState<AuditExportFormat>('jsonl');
  const [auditLimitInput, setAuditLimitInput] = useState('100');
  const [auditScopeAll, setAuditScopeAll] = useState(false);
  const [auditExport, setAuditExport] = useState<AuditExportResponseDto | null>(null);
  const [auditLoading, setAuditLoading] = useState(false);
  const [auditError, setAuditError] = useState<string | null>(null);
  const [showFullHeadHash, setShowFullHeadHash] = useState(false);

  // Tab 3: Multi-Kind Hands state — API Hand
  const [apiMode, setApiMode] = useState<'rest' | 'graphql'>('rest');
  const [apiMethod, setApiMethod] = useState<ApiHttpMethodDto>('GET');
  const [apiUrl, setApiUrl] = useState('https://api.sahasra.local/v1/health');
  const [apiHeadersInput, setApiHeadersInput] = useState('{"Accept": "application/json"}');
  const [apiBodyInput, setApiBodyInput] = useState('');
  const [apiGraphqlQuery, setApiGraphqlQuery] = useState(
    'query EnclaveSummary($name: String!) {\n  enclave(name: $name) {\n    name\n    policy\n    activeHands\n  }\n}'
  );
  const [apiGraphqlVars, setApiGraphqlVars] = useState('{"name": "work"}');
  const [apiBusy, setApiBusy] = useState(false);
  const [apiError, setApiError] = useState<string | null>(null);
  const [apiResult, setApiResult] = useState<ApiResponseResultDto | null>(null);

  // Tab 3: Multi-Kind Hands state — MCP Hand
  const [mcpCommand, setMcpCommand] = useState('npx');
  const [mcpArgsInput, setMcpArgsInput] = useState('-y, @sahasra/mcp-enclave-tools');
  const [mcpToolName, setMcpToolName] = useState('inspect_enclave_policy');
  const [mcpAllowedToolsInput, setMcpAllowedToolsInput] = useState(
    'inspect_enclave_policy, list_bookmarks'
  );
  const [mcpArgumentsInput, setMcpArgumentsInput] = useState('{"include_rules": true}');
  const [mcpBusy, setMcpBusy] = useState(false);
  const [mcpError, setMcpError] = useState<string | null>(null);
  const [mcpResult, setMcpResult] = useState<McpToolCallResultDto | null>(null);

  // Tab 3: Multi-Kind Hands state — Desktop Hand
  const [desktopA11yApp, setDesktopA11yApp] = useState('Sahasra Desk');
  const [desktopA11yDepth, setDesktopA11yDepth] = useState('3');
  const [desktopSupervisedKind, setDesktopSupervisedKind] =
    useState<SupervisedDesktopActionKind>('focus_window');
  const [desktopFocusApp, setDesktopFocusApp] = useState('Chromium');
  const [desktopClickX, setDesktopClickX] = useState('420');
  const [desktopClickY, setDesktopClickY] = useState('260');
  const [desktopClickButton, setDesktopClickButton] = useState('left');
  const [desktopTypeText, setDesktopTypeText] = useState('sahasra status');
  const [desktopPressKey, setDesktopPressKey] = useState('Enter');
  const [desktopModifiersInput, setDesktopModifiersInput] = useState('');
  const [desktopApproved, setDesktopApproved] = useState(false);
  const [desktopBusy, setDesktopBusy] = useState(false);
  const [desktopError, setDesktopError] = useState<string | null>(null);
  const [desktopResult, setDesktopResult] = useState<DesktopActionResultDto | null>(null);

  // Tab 4: Commercial Plane — License, RBAC, Fleet
  const [licenseKeyInput, setLicenseKeyInput] = useState('');
  const [licenseBusy, setLicenseBusy] = useState<'verify' | 'activate' | null>(null);
  const [licenseError, setLicenseError] = useState<string | null>(null);
  const [licenseResult, setLicenseResult] = useState<LicenseVerifyResponseDto | null>(null);

  const [rbacStatus, setRbacStatus] = useState<RbacStatusDto | null>(null);
  const [rbacLoading, setRbacLoading] = useState(false);
  const [rbacError, setRbacError] = useState<string | null>(null);

  const [fleetSnapshot, setFleetSnapshot] = useState<FleetSnapshotDto | null>(null);
  const [fleetLoading, setFleetLoading] = useState(false);
  const [fleetError, setFleetError] = useState<string | null>(null);
  const [fleetFormBusy, setFleetFormBusy] = useState(false);
  const [fleetFormMessage, setFleetFormMessage] = useState<{ ok: boolean; text: string } | null>(
    null
  );
  const [nodeIdDraft, setNodeIdDraft] = useState('cloud-edge-04');
  const [nodeRegionDraft, setNodeRegionDraft] = useState('us-east-1');
  const [nodeEndpointDraft, setNodeEndpointDraft] = useState(
    'https://edge-04.fleet.sahasra.local'
  );
  const [nodeRamDraft, setNodeRamDraft] = useState('16384');
  const [nodeMaxHandsDraft, setNodeMaxHandsDraft] = useState('48');

  // Tab 5: Zero-Disruption OTA & Config Hot-Reload state
  const [otaStatus, setOtaStatus] = useState<OtaStatusResponseDto | null>(externalOtaStatus);
  const [otaChannel, setOtaChannel] = useState<OtaChannel>(externalOtaStatus?.channel ?? 'stable');
  const [otaManifestUrl, setOtaManifestUrl] = useState('');
  const [otaLoading, setOtaLoading] = useState(false);
  const [otaActionBusy, setOtaActionBusy] = useState<
    | 'check'
    | 'stage'
    | 'apply_idle'
    | 'apply_dry'
    | 'apply_force'
    | 'rollback'
    | 'reload'
    | 'policy_save'
    | null
  >(null);
  const [otaError, setOtaError] = useState<string | null>(null);
  const [otaPolicyNotice, setOtaPolicyNotice] = useState<string | null>(null);
  const [otaPolicy, setOtaPolicy] = useState<OtaAutoPolicyDto>({
    enabled: true,
    check_interval_secs: 3600,
    auto_stage: true,
    auto_apply_when_idle: true,
    channel: externalOtaStatus?.channel ?? 'stable',
    manifest_url: null,
    require_ed25519_signature: true,
  });
  const [otaCheckResult, setOtaCheckResult] = useState<OtaCheckResponseDto | null>(null);
  const [otaStageResult, setOtaStageResult] = useState<OtaStageResponseDto | null>(null);
  const [otaApplyResult, setOtaApplyResult] = useState<OtaApplyResponseDto | null>(null);
  const [otaRollbackResult, setOtaRollbackResult] = useState<OtaRollbackResponseDto | null>(null);
  const [reloadConfigPath, setReloadConfigPath] = useState('');
  const [reloadEnclavesDir, setReloadEnclavesDir] = useState('');
  const [lastConfigReload, setLastConfigReload] = useState<ConfigReloadResponseDto | null>(null);

  useEffect(() => {
    if (externalOtaStatus) {
      setOtaStatus(externalOtaStatus);
      setOtaChannel(externalOtaStatus.channel);
    }
  }, [externalOtaStatus]);

  const effectiveEnclave = availableEnclaves.includes(selectedEnclave)
    ? selectedEnclave
    : (availableEnclaves[0] ?? 'work');

  useEffect(() => {
    if (open) {
      setActiveTab(initialTab);
    }
  }, [open, initialTab]);

  useEffect(() => {
    if (!copyNotice) {
      return;
    }
    const timer = window.setTimeout(() => setCopyNotice(null), 2400);
    return () => window.clearTimeout(timer);
  }, [copyNotice]);

  const copyText = useCallback(async (text: string, label: string) => {
    try {
      if (typeof navigator !== 'undefined' && navigator.clipboard?.writeText) {
        await navigator.clipboard.writeText(text);
        setCopyNotice(`Copied ${label} to clipboard.`);
      } else {
        setCopyNotice(`Clipboard API unavailable for ${label}.`);
      }
    } catch {
      setCopyNotice(`Failed to copy ${label}.`);
    }
  }, []);

  const loadEngineMatrix = useCallback(async () => {
    setEngineLoading(true);
    setEngineError(null);
    try {
      const report = await daemonClient.getEngineMatrix();
      setEngineMatrix(report);
    } catch (err) {
      setEngineError(
        err instanceof Error ? err.message : 'Failed to load multi-engine capability matrix.'
      );
    } finally {
      setEngineLoading(false);
    }
  }, [daemonClient]);

  const loadIsolationReport = useCallback(
    async (enclaveName: string) => {
      setIsolationLoading(true);
      setIsolationError(null);
      try {
        const report = await daemonClient.getEnclaveIsolation(enclaveName);
        setIsolationReport(report);
        if (report.plan.backend === 'mac_os_network_extension') {
          setIsolationPreviewTab('macos');
        } else if (report.plan.backend === 'windows_wfp' && report.plan.windows_wfp_advisory) {
          setIsolationPreviewTab('windows');
        } else {
          setIsolationPreviewTab('linux');
        }
      } catch (err) {
        setIsolationError(
          err instanceof Error
            ? err.message
            : `Failed to probe L1/L2/L3 isolation for enclave ${enclaveName}.`
        );
      } finally {
        setIsolationLoading(false);
      }
    },
    [daemonClient]
  );

  const auditParamsRef = useRef({
    format: auditFormat,
    limitRaw: auditLimitInput,
    scopeAll: auditScopeAll,
  });
  auditParamsRef.current = {
    format: auditFormat,
    limitRaw: auditLimitInput,
    scopeAll: auditScopeAll,
  };

  const runAuditExport = useCallback(
    async (options?: {
      format?: AuditExportFormat;
      scopeAll?: boolean;
      limitRaw?: string;
      enclaveOverride?: string;
    }) => {
      const current = auditParamsRef.current;
      const fmt = options?.format ?? current.format;
      const scopeAll = options?.scopeAll ?? current.scopeAll;
      const rawLimit = (options?.limitRaw ?? current.limitRaw).trim();
      const targetEnclave = options?.enclaveOverride ?? effectiveEnclave;
      let parsedLimit: number | undefined;
      if (rawLimit.length > 0) {
        const num = Number(rawLimit);
        if (!Number.isFinite(num) || num < 1) {
          setAuditError('Audit export limit must be a positive integer.');
          return;
        }
        parsedLimit = Math.min(5000, Math.round(num));
      }

      setAuditLoading(true);
      setAuditError(null);
      try {
        const result = await daemonClient.exportAuditChain({
          format: fmt,
          enclave: scopeAll ? null : targetEnclave,
          limit: parsedLimit,
        });
        setAuditExport(result);
      } catch (err) {
        setAuditError(
          err instanceof Error ? err.message : 'Failed to export SHA-256 audit chain.'
        );
      } finally {
        setAuditLoading(false);
      }
    },
    [daemonClient, effectiveEnclave]
  );

  const loadRbacStatus = useCallback(async () => {
    setRbacLoading(true);
    setRbacError(null);
    try {
      const status = await daemonClient.getRbacStatus();
      setRbacStatus(status);
    } catch (err) {
      setRbacError(err instanceof Error ? err.message : 'Failed to load Team RBAC status.');
    } finally {
      setRbacLoading(false);
    }
  }, [daemonClient]);

  const loadFleetSnapshot = useCallback(async () => {
    setFleetLoading(true);
    setFleetError(null);
    try {
      const snapshot = await daemonClient.getFleetSnapshot();
      setFleetSnapshot(snapshot);
    } catch (err) {
      setFleetError(
        err instanceof Error ? err.message : 'Failed to load Cloud Overflow Fleet snapshot.'
      );
    } finally {
      setFleetLoading(false);
    }
  }, [daemonClient]);

  useEffect(() => {
    if (!open || activeTab !== 'engines') {
      return;
    }
    void loadEngineMatrix();
  }, [open, activeTab, connectionMode, loadEngineMatrix]);

  useEffect(() => {
    if (!open || activeTab !== 'isolation_audit') {
      return;
    }
    void loadIsolationReport(effectiveEnclave);
    void runAuditExport({ enclaveOverride: effectiveEnclave });
  }, [open, activeTab, connectionMode, effectiveEnclave, loadIsolationReport, runAuditExport]);

  const loadOtaStatus = useCallback(async () => {
    setOtaLoading(true);
    setOtaError(null);
    try {
      const [status, policy] = await Promise.all([
        daemonClient.getOtaStatus(),
        daemonClient.getOtaPolicy(),
      ]);
      setOtaStatus(status);
      setOtaChannel(status.channel);
      setOtaPolicy(policy);
      onOtaStatusChange?.(status);
    } catch (err) {
      setOtaError(err instanceof Error ? err.message : 'Failed to load OTA updater status.');
    } finally {
      setOtaLoading(false);
    }
  }, [daemonClient, onOtaStatusChange]);

  useEffect(() => {
    if (!open || activeTab !== 'commercial') {
      return;
    }
    void loadRbacStatus();
    void loadFleetSnapshot();
  }, [open, activeTab, connectionMode, loadRbacStatus, loadFleetSnapshot]);

  useEffect(() => {
    if (!open || activeTab !== 'updates_reload') {
      return;
    }
    void loadOtaStatus();
  }, [open, activeTab, connectionMode, loadOtaStatus]);

  const handleTabKeyDown = (event: KeyboardEvent<HTMLButtonElement>, currentIndex: number) => {
    let nextIndex: number | null = null;
    if (event.key === 'ArrowRight') {
      nextIndex = (currentIndex + 1) % ECOSYSTEM_TABS.length;
    } else if (event.key === 'ArrowLeft') {
      nextIndex = (currentIndex - 1 + ECOSYSTEM_TABS.length) % ECOSYSTEM_TABS.length;
    } else if (event.key === 'Home') {
      nextIndex = 0;
    } else if (event.key === 'End') {
      nextIndex = ECOSYSTEM_TABS.length - 1;
    }
    if (nextIndex !== null) {
      event.preventDefault();
      const targetTab = ECOSYSTEM_TABS[nextIndex];
      if (targetTab) {
        setActiveTab(targetTab.id);
        const btn = document.getElementById(`eco-tab-${targetTab.id}`);
        btn?.focus();
      }
    }
  };

  const handleRefreshActiveTab = () => {
    if (activeTab === 'engines') {
      void loadEngineMatrix();
    } else if (activeTab === 'isolation_audit') {
      void loadIsolationReport(effectiveEnclave);
      void runAuditExport();
    } else if (activeTab === 'commercial') {
      void loadRbacStatus();
      void loadFleetSnapshot();
    } else if (activeTab === 'updates_reload') {
      void loadOtaStatus();
    }
  };

  const handleOtaCheck = async () => {
    if (otaActionBusy) {
      return;
    }
    setOtaActionBusy('check');
    setOtaError(null);
    try {
      const res = await daemonClient.checkOtaUpdate({
        channel: otaChannel,
        manifest_url: otaManifestUrl.trim() || undefined,
      });
      setOtaCheckResult(res);
      const refreshed = res.status ?? (await daemonClient.getOtaStatus());
      setOtaStatus(refreshed);
      onOtaStatusChange?.(refreshed);
    } catch (err) {
      setOtaError(err instanceof Error ? err.message : 'OTA update check failed.');
    } finally {
      setOtaActionBusy(null);
    }
  };

  const handleOtaStage = async () => {
    if (otaActionBusy) {
      return;
    }
    setOtaActionBusy('stage');
    setOtaError(null);
    try {
      const res = await daemonClient.stageOtaUpdate({
        version: otaCheckResult?.available_version ?? otaStatus?.available_version ?? undefined,
        artifact_url: otaCheckResult?.artifact_url ?? undefined,
        sha256: otaCheckResult?.sha256 ?? undefined,
        signature_b64: otaCheckResult?.signature_b64 ?? undefined,
        manifest_url: otaManifestUrl.trim() || undefined,
      });
      setOtaStageResult(res);
      const refreshed = res.status ?? (await daemonClient.getOtaStatus());
      setOtaStatus(refreshed);
      onOtaStatusChange?.(refreshed);
    } catch (err) {
      setOtaError(err instanceof Error ? err.message : 'OTA background staging failed.');
    } finally {
      setOtaActionBusy(null);
    }
  };

  const handleOtaApply = async (mode: 'apply_idle' | 'apply_dry' | 'apply_force') => {
    if (otaActionBusy) {
      return;
    }
    setOtaActionBusy(mode);
    setOtaError(null);
    try {
      const res = await daemonClient.applyOtaUpdate({
        defer_while_busy: mode !== 'apply_force',
        force: mode === 'apply_force',
        dry_run: mode === 'apply_dry',
      });
      setOtaApplyResult(res);
      const refreshed = res.status ?? (await daemonClient.getOtaStatus());
      setOtaStatus(refreshed);
      onOtaStatusChange?.(refreshed);
      if (res.restarting && !res.dry_run) {
        onOtaSwapInitiated?.({
          fromVersion: res.previous_version,
          toVersion: res.target_version,
          action: 'apply',
        });
      }
    } catch (err) {
      setOtaError(err instanceof Error ? err.message : 'OTA apply failed.');
    } finally {
      setOtaActionBusy(null);
    }
  };

  const handleOtaRollback = async () => {
    if (otaActionBusy) {
      return;
    }
    setOtaActionBusy('rollback');
    setOtaError(null);
    try {
      const res = await daemonClient.rollbackOtaUpdate();
      setOtaRollbackResult(res);
      const refreshed = res.status ?? (await daemonClient.getOtaStatus());
      setOtaStatus(refreshed);
      onOtaStatusChange?.(refreshed);
      if (res.restarting) {
        onOtaSwapInitiated?.({
          fromVersion: res.previous_version,
          toVersion: res.restored_version,
          action: 'rollback',
        });
      }
    } catch (err) {
      setOtaError(err instanceof Error ? err.message : 'OTA rollback failed.');
    } finally {
      setOtaActionBusy(null);
    }
  };

  const handleSaveOtaPolicy = async (event: FormEvent<HTMLFormElement>) => {
    event.preventDefault();
    if (otaActionBusy) {
      return;
    }
    setOtaActionBusy('policy_save');
    setOtaError(null);
    setOtaPolicyNotice(null);
    try {
      const saved = await daemonClient.setOtaPolicy({
        ...otaPolicy,
        channel: otaChannel,
        manifest_url: otaManifestUrl.trim() || otaPolicy.manifest_url || null,
      });
      setOtaPolicy(saved);
      setOtaPolicyNotice(
        `Auto-OTA policy saved (${saved.enabled ? `checks every ${saved.check_interval_secs}s` : 'background auto-check disabled'}, Ed25519 ${saved.require_ed25519_signature ? 'required' : 'optional'}).`
      );
    } catch (err) {
      setOtaError(err instanceof Error ? err.message : 'Failed to save Auto-OTA policy.');
    } finally {
      setOtaActionBusy(null);
    }
  };

  const handleReloadSystemConfig = async (event?: FormEvent<HTMLFormElement>) => {
    event?.preventDefault();
    if (otaActionBusy) {
      return;
    }
    setOtaActionBusy('reload');
    setOtaError(null);
    try {
      const res = await daemonClient.reloadSystemConfig({
        config_path: reloadConfigPath.trim() || undefined,
        enclaves_dir: reloadEnclavesDir.trim() || undefined,
      });
      setLastConfigReload(res);
      const refreshed = await daemonClient.getOtaStatus();
      setOtaStatus({
        ...refreshed,
        hot_reloads_count: Math.max(refreshed.hot_reloads_count, res.hot_reloads_count),
      });
      onOtaStatusChange?.({
        ...refreshed,
        hot_reloads_count: Math.max(refreshed.hot_reloads_count, res.hot_reloads_count),
      });
    } catch (err) {
      setOtaError(err instanceof Error ? err.message : 'Zero-downtime config reload failed.');
    } finally {
      setOtaActionBusy(null);
    }
  };

  const handleDownloadAuditExport = () => {
    if (!auditExport) {
      return;
    }
    try {
      const mimeType =
        auditExport.format === 'csv'
          ? 'text/csv;charset=utf-8'
          : 'application/x-ndjson;charset=utf-8';
      const blob = new Blob([auditExport.content], { type: mimeType });
      const url = URL.createObjectURL(blob);
      const anchor = document.createElement('a');
      const scopeTag = auditExport.enclave ?? 'all-enclaves';
      anchor.href = url;
      anchor.download = `sahasra-audit-${scopeTag}.${auditExport.format}`;
      document.body.appendChild(anchor);
      anchor.click();
      document.body.removeChild(anchor);
      URL.revokeObjectURL(url);
      setCopyNotice(`Downloaded sahasra-audit-${scopeTag}.${auditExport.format}`);
    } catch {
      setAuditError('Browser environment blocked file download.');
    }
  };

  const handleInvokeApi = async (event: FormEvent<HTMLFormElement>) => {
    event.preventDefault();
    if (apiBusy) {
      return;
    }
    const trimmedUrl = apiUrl.trim();
    if (!trimmedUrl) {
      setApiError('Target URL is required.');
      return;
    }

    const parsedHeaders = parseJsonObjectInput(apiHeadersInput, 'Headers');
    if (!parsedHeaders.ok) {
      setApiError(parsedHeaders.error);
      return;
    }
    const headers: Record<string, string> = {};
    for (const [k, v] of Object.entries(parsedHeaders.value)) {
      headers[k] = typeof v === 'string' ? v : JSON.stringify(v);
    }

    const req: ApiHandInvokeRequestDto = {
      enclave: effectiveEnclave,
      method: apiMode === 'graphql' ? 'POST' : apiMethod,
      url: trimmedUrl,
      headers: Object.keys(headers).length > 0 ? headers : undefined,
    };

    if (apiMode === 'graphql') {
      const queryTrimmed = apiGraphqlQuery.trim();
      if (!queryTrimmed) {
        setApiError('GraphQL query must not be empty.');
        return;
      }
      const parsedVars = parseJsonValueInput(apiGraphqlVars, 'GraphQL variables');
      if (!parsedVars.ok) {
        setApiError(parsedVars.error);
        return;
      }
      req.graphql_query = queryTrimmed;
      if (parsedVars.value !== undefined) {
        req.graphql_variables = parsedVars.value;
      }
    } else if (apiBodyInput.trim().length > 0) {
      const parsedBody = parseJsonValueInput(apiBodyInput, 'Request body');
      if (!parsedBody.ok) {
        setApiError(parsedBody.error);
        return;
      }
      req.body = parsedBody.value;
    }

    setApiBusy(true);
    setApiError(null);
    try {
      const res = await daemonClient.invokeApiHand(req);
      setApiResult(res);
    } catch (err) {
      setApiError(err instanceof Error ? err.message : 'API Hand invocation failed.');
    } finally {
      setApiBusy(false);
    }
  };

  const handleInvokeMcp = async (event: FormEvent<HTMLFormElement>) => {
    event.preventDefault();
    if (mcpBusy) {
      return;
    }
    const command = mcpCommand.trim();
    const toolName = mcpToolName.trim();
    if (!command || !toolName) {
      setMcpError('Server command and tool name are both required.');
      return;
    }
    const parsedArgs = parseJsonObjectInput(mcpArgumentsInput, 'Tool arguments');
    if (!parsedArgs.ok) {
      setMcpError(parsedArgs.error);
      return;
    }

    const serverArgs = parseCommaList(mcpArgsInput);
    const allowedTools = parseCommaList(mcpAllowedToolsInput);

    const req: McpToolInvokeRequestDto = {
      enclave: effectiveEnclave,
      server_command: command,
      server_args: serverArgs.length > 0 ? serverArgs : undefined,
      tool_name: toolName,
      arguments: parsedArgs.value,
      allowed_tools: allowedTools.length > 0 ? allowedTools : undefined,
    };

    setMcpBusy(true);
    setMcpError(null);
    try {
      const res = await daemonClient.invokeMcpHand(req);
      setMcpResult(res);
    } catch (err) {
      setMcpError(err instanceof Error ? err.message : 'MCP tool invocation failed.');
    } finally {
      setMcpBusy(false);
    }
  };

  const executeDesktopAction = async (action: DesktopActionSpecDto, approved?: boolean) => {
    if (desktopBusy) {
      return;
    }
    const req: DesktopActionInvokeRequestDto = {
      enclave: effectiveEnclave,
      action,
      approved,
    };
    setDesktopBusy(true);
    setDesktopError(null);
    try {
      const res = await daemonClient.invokeDesktopAction(req);
      setDesktopResult(res);
    } catch (err) {
      setDesktopError(err instanceof Error ? err.message : 'Desktop Hand action failed.');
    } finally {
      setDesktopBusy(false);
    }
  };

  const handleReadA11yTree = () => {
    const appName = desktopA11yApp.trim();
    const depth = Number(desktopA11yDepth);
    if (!appName) {
      setDesktopError('Target app name is required for ReadAccessibilityTree.');
      return;
    }
    if (!Number.isFinite(depth) || depth < 1) {
      setDesktopError('Accessibility tree max_depth must be at least 1.');
      return;
    }
    void executeDesktopAction({
      kind: 'read_accessibility_tree',
      app_name: appName,
      max_depth: Math.min(12, Math.round(depth)),
    });
  };

  const handleRunSupervisedDesktopAction = (event: FormEvent<HTMLFormElement>) => {
    event.preventDefault();
    let action: DesktopActionSpecDto;
    switch (desktopSupervisedKind) {
      case 'focus_window': {
        const appName = desktopFocusApp.trim();
        if (!appName) {
          setDesktopError('App name is required for FocusWindow.');
          return;
        }
        action = { kind: 'focus_window', app_name: appName };
        break;
      }
      case 'click': {
        const x = Number(desktopClickX);
        const y = Number(desktopClickY);
        if (!Number.isFinite(x) || !Number.isFinite(y)) {
          setDesktopError('Click coordinates X and Y must be valid numbers.');
          return;
        }
        action = {
          kind: 'click',
          x: Math.round(x),
          y: Math.round(y),
          button: desktopClickButton,
        };
        break;
      }
      case 'type_text': {
        if (desktopTypeText.trim().length === 0) {
          setDesktopError('Text input must not be empty for TypeText.');
          return;
        }
        action = { kind: 'type_text', text: desktopTypeText };
        break;
      }
      case 'press_key': {
        const key = desktopPressKey.trim();
        if (!key) {
          setDesktopError('Key name is required for PressKey.');
          return;
        }
        const modifiers = parseCommaList(desktopModifiersInput);
        action = {
          kind: 'press_key',
          key,
          modifiers: modifiers.length > 0 ? modifiers : undefined,
        };
        break;
      }
    }
    void executeDesktopAction(action, desktopApproved);
  };

  const handleLicenseAction = async (mode: 'verify' | 'activate') => {
    if (licenseBusy) {
      return;
    }
    const trimmed = licenseKeyInput.trim();
    if (!trimmed) {
      setLicenseError('Paste an offline Ed25519 license key or choose a sample key first.');
      return;
    }
    setLicenseBusy(mode);
    setLicenseError(null);
    try {
      const result =
        mode === 'verify'
          ? await daemonClient.verifyLicenseKey(trimmed)
          : await daemonClient.activateLicenseKey(trimmed);
      setLicenseResult(result);
      if (mode === 'activate' && result.valid && result.activated) {
        onLicenseActivated?.(result);
        void loadRbacStatus();
      }
    } catch (err) {
      setLicenseError(
        err instanceof Error
          ? err.message
          : mode === 'verify'
            ? 'License verification failed.'
            : 'License activation failed.'
      );
    } finally {
      setLicenseBusy(null);
    }
  };

  const handleRegisterFleetNode = async (event: FormEvent<HTMLFormElement>) => {
    event.preventDefault();
    if (fleetFormBusy) {
      return;
    }
    const nodeId = nodeIdDraft.trim();
    const region = nodeRegionDraft.trim();
    const endpointUrl = nodeEndpointDraft.trim();
    const totalRamMb = Number(nodeRamDraft);
    const maxHands = Number(nodeMaxHandsDraft);

    if (!nodeId || !region || !endpointUrl) {
      setFleetFormMessage({
        ok: false,
        text: 'Node ID, region, and endpoint URL are required.',
      });
      return;
    }
    if (!/^https?:\/\//i.test(endpointUrl)) {
      setFleetFormMessage({
        ok: false,
        text: 'Endpoint URL must start with http:// or https://.',
      });
      return;
    }
    if (!Number.isFinite(totalRamMb) || totalRamMb < 512) {
      setFleetFormMessage({
        ok: false,
        text: 'Total RAM (MiB) must be at least 512.',
      });
      return;
    }
    if (!Number.isFinite(maxHands) || maxHands < 1) {
      setFleetFormMessage({
        ok: false,
        text: 'Max Hands must be at least 1.',
      });
      return;
    }

    const req: RegisterFleetNodeRequestDto = {
      node_id: nodeId,
      region,
      endpoint_url: endpointUrl,
      total_ram_mb: Math.round(totalRamMb),
      max_hands: Math.round(maxHands),
      supported_engines: ['chromium', 'obscura'],
      health: 'healthy',
    };

    setFleetFormBusy(true);
    setFleetFormMessage(null);
    try {
      const updated = await daemonClient.registerFleetNode(req);
      setFleetSnapshot(updated);
      setFleetFormMessage({
        ok: true,
        text: `Registered fleet node ${nodeId} (${region}) · ${updated.total_nodes} nodes total.`,
      });
      const nextNum = updated.total_nodes + 1;
      setNodeIdDraft(`cloud-edge-${String(nextNum).padStart(2, '0')}`);
      setNodeEndpointDraft(
        `https://edge-${String(nextNum).padStart(2, '0')}.fleet.sahasra.local`
      );
    } catch (err) {
      setFleetFormMessage({
        ok: false,
        text: err instanceof Error ? err.message : 'Failed to register cloud fleet node.',
      });
    } finally {
      setFleetFormBusy(false);
    }
  };

  const engineStats = useMemo(() => {
    const entries = engineMatrix?.entries ?? [];
    const availableCount = entries.filter((entry) => entry.available).length;
    const byobAgplEntries = entries.filter((entry) => entry.byob_agpl_external);
    return {
      total: entries.length,
      availableCount,
      byobAgplEntries,
    };
  }, [engineMatrix]);

  const fleetSummary = useMemo(() => {
    if (!fleetSnapshot) {
      return { ramPct: 0, totalMaxHands: 0, handPct: 0 };
    }
    const ramPct =
      fleetSnapshot.total_ram_mb > 0
        ? (fleetSnapshot.used_ram_mb / fleetSnapshot.total_ram_mb) * 100
        : 0;
    const totalMaxHands = fleetSnapshot.nodes.reduce((sum, node) => sum + node.max_hands, 0);
    const handPct =
      totalMaxHands > 0 ? (fleetSnapshot.total_active_hands / totalMaxHands) * 100 : 0;
    return { ramPct, totalMaxHands, handPct };
  }, [fleetSnapshot]);

  const displayedEdition: Edition =
    !onLicenseActivated && licenseResult?.activated
      ? licenseResult.edition
      : licenseStatus.edition;

  const displayedFeatures = useMemo(() => {
    if (licenseResult && licenseResult.enabled_features.length > 0) {
      return licenseResult.enabled_features;
    }
    return licenseStatus.capabilities.filter((cap) => cap.enabled).map((cap) => cap.label);
  }, [licenseResult, licenseStatus]);

  if (!open) {
    return null;
  }

  return (
    <div
      className="drawer-backdrop"
      role="dialog"
      aria-modal="true"
      aria-labelledby="ecosystem-drawer-title"
      onClick={onClose}
    >
      <aside
        className="commercial-drawer ecosystem-drawer"
        onClick={(event) => event.stopPropagation()}
      >
        <div className="drawer-header eco-header">
          <div className="eco-header-meta">
            <div className="eco-title-row">
              <h2 id="ecosystem-drawer-title" className="drawer-title">
                Phase 5–7 · Ecosystem, Isolation &amp; Commercial Plane
              </h2>
              <span className={`ep-mode-badge ep-mode-badge--${connectionMode}`}>
                {connectionModeLabel(connectionMode)}
              </span>
              <span className={`edition-pill edition-pill--${displayedEdition} eco-edition-chip`}>
                <span className="edition-pill-dot" />
                <span>{formatEditionLabel(displayedEdition)}</span>
              </span>
            </div>
            <p className="drawer-subtitle">
              Multi-Engine Matrix · L1/L2/L3 Isolation &amp; SHA-256 Audit Chain · API / MCP /
              Desktop Hands · Ed25519 Licensing, RBAC &amp; Cloud Fleet
            </p>
          </div>

          <div className="eco-header-actions">
            {activeTab !== 'hands' && (
              <button
                type="button"
                className="btn btn--xs btn--jade"
                onClick={handleRefreshActiveTab}
                disabled={
                  engineLoading || isolationLoading || auditLoading || rbacLoading || fleetLoading
                }
              >
                Refresh Tab
              </button>
            )}
            <button type="button" className="btn btn--xs" onClick={onClose}>
              Close (Esc)
            </button>
          </div>
        </div>

        {/* Accessible 4-tab switcher */}
        <div
          className="eco-tablist"
          role="tablist"
          aria-label="Phase 5 to 7 Ecosystem and Commercial sections"
        >
          {ECOSYSTEM_TABS.map((tab, index) => {
            const selected = activeTab === tab.id;
            return (
              <button
                key={tab.id}
                id={`eco-tab-${tab.id}`}
                type="button"
                role="tab"
                aria-selected={selected}
                aria-controls={`eco-panel-${tab.id}`}
                tabIndex={selected ? 0 : -1}
                className={`eco-tab ${selected ? 'eco-tab--active' : ''}`}
                onClick={() => setActiveTab(tab.id)}
                onKeyDown={(event) => handleTabKeyDown(event, index)}
              >
                <span className="eco-tab-phase">{tab.phase}</span>
                <span>{tab.label}</span>
              </button>
            );
          })}
        </div>

        <div className="drawer-content eco-drawer-content">
          {copyNotice && (
            <div className="eco-toast-banner" role="status" aria-live="polite">
              {copyNotice}
            </div>
          )}

          {/* =================================================================
              TAB 1: ENGINES (Phase 5 Multi-Engine Capability Matrix)
              ================================================================= */}
          {activeTab === 'engines' && (
            <div
              id="eco-panel-engines"
              role="tabpanel"
              aria-labelledby="eco-tab-engines"
              tabIndex={0}
              className="eco-tabpanel"
            >
              <section className="drawer-card eco-card">
                <div className="drawer-card-header">
                  <div>
                    <h3 className="drawer-section-heading">
                      Phase 5 · Multi-Engine Capability Matrix
                    </h3>
                    <p className="drawer-subtitle">
                      Runtime engine discovery, zero-restart takeover eligibility, and BYOB
                      licensing boundaries
                    </p>
                  </div>
                  <button
                    type="button"
                    className="btn btn--xs btn--jade"
                    disabled={engineLoading}
                    onClick={() => {
                      void loadEngineMatrix();
                    }}
                  >
                    {engineLoading ? 'Probing…' : 'Refresh Matrix'}
                  </button>
                </div>

                {engineError && (
                  <div className="ep-action-error" role="alert">
                    {engineError}
                  </div>
                )}

                {engineMatrix ? (
                  <>
                    <div className="eco-summary-grid">
                      <div className="eco-metric-tile">
                        <span className="eco-metric-label">Host Target</span>
                        <span className="eco-metric-value">
                          {engineMatrix.host_os} / {engineMatrix.host_arch}
                        </span>
                      </div>
                      <div className="eco-metric-tile">
                        <span className="eco-metric-label">Default Full Engine</span>
                        <span className="eco-metric-value eco-text-gold">
                          {engineMatrix.default_full_engine}
                        </span>
                      </div>
                      <div className="eco-metric-tile">
                        <span className="eco-metric-label">Default Eco Engine</span>
                        <span className="eco-metric-value eco-text-jade">
                          {engineMatrix.default_eco_engine}
                        </span>
                      </div>
                      <div className="eco-metric-tile">
                        <span className="eco-metric-label">Detected Engines</span>
                        <span className="eco-metric-value">
                          {engineStats.availableCount} / {engineStats.total} available
                        </span>
                      </div>
                    </div>

                    {engineStats.byobAgplEntries.length > 0 && (
                      <div className="eco-agpl-notice" role="note">
                        <div className="eco-agpl-notice-head">
                          <span className="eco-pill eco-pill--violet">BYOB · AGPL-3.0 EXTERNAL</span>
                          <span className="eco-agpl-notice-title">
                            Out-of-process licensing boundary enforced for{' '}
                            {engineStats.byobAgplEntries
                              .map((entry) => entry.engine_id)
                              .join(', ')}
                          </span>
                        </div>
                        <p className="eco-agpl-notice-body">
                          Sahasra core remains strictly Apache-2.0. AGPL-3.0 engines such as{' '}
                          <code>lightpanda</code> are never bundled or statically linked — operators
                          bring their own external binary (BYOB) executed strictly out-of-process
                          over local protocol boundaries.
                        </p>
                      </div>
                    )}

                    <div className="eco-table-wrap">
                      <table className="eco-table">
                        <thead>
                          <tr>
                            <th>Engine &amp; Mode</th>
                            <th>Status</th>
                            <th>Distribution &amp; License</th>
                            <th>Takeover / Cold Start</th>
                            <th>Binary Path, Discovery &amp; Notes</th>
                          </tr>
                        </thead>
                        <tbody>
                          {engineMatrix.entries.map((entry) => (
                            <tr
                              key={entry.engine_id}
                              className={
                                entry.byob_agpl_external
                                  ? 'eco-table-row--byob'
                                  : entry.available
                                    ? ''
                                    : 'eco-table-row--muted'
                              }
                            >
                              <td>
                                <div className="eco-engine-cell">
                                  <div className="eco-inline-group">
                                    <code className="eco-engine-id">{entry.engine_id}</code>
                                    <span
                                      className={`eco-pill ${
                                        entry.engine_mode === 'full'
                                          ? 'eco-pill--gold'
                                          : 'eco-pill--jade'
                                      }`}
                                    >
                                      {entry.engine_mode.toUpperCase()}
                                    </span>
                                  </div>
                                  {entry.engine && entry.engine !== entry.engine_id && (
                                    <span className="eco-sub-mono">adapter: {entry.engine}</span>
                                  )}
                                </div>
                              </td>
                              <td>
                                <span
                                  className={`eco-pill ${
                                    entry.available ? 'eco-pill--emerald' : 'eco-pill--muted'
                                  }`}
                                >
                                  {entry.available ? 'Available' : 'Not Found'}
                                </span>
                              </td>
                              <td>
                                <div className="eco-stack-xs">
                                  <div className="eco-inline-group">
                                    {entry.byob_agpl_external ? (
                                      <span className="eco-pill eco-pill--violet">
                                        BYOB · AGPL-3.0
                                      </span>
                                    ) : entry.built_in ? (
                                      <span className="eco-pill eco-pill--jade">Built-in</span>
                                    ) : (
                                      <span className="eco-pill eco-pill--azure">External</span>
                                    )}
                                  </div>
                                  <span className="eco-sub-mono">{entry.license}</span>
                                </div>
                              </td>
                              <td>
                                <div className="eco-stack-xs">
                                  <span
                                    className={`eco-pill ${
                                      entry.supports_zero_restart_takeover
                                        ? 'eco-pill--jade'
                                        : 'eco-pill--muted'
                                    }`}
                                  >
                                    {entry.supports_zero_restart_takeover
                                      ? 'Zero-Restart Takeover'
                                      : 'No Live Takeover'}
                                  </span>
                                  <span className="eco-sub-mono">{entry.cold_start_class}</span>
                                </div>
                              </td>
                              <td>
                                <div className="eco-stack-xs">
                                  <div className="eco-inline-group">
                                    <code
                                      className="eco-path-code"
                                      title={entry.binary_path ?? 'Not detected on host'}
                                    >
                                      {entry.binary_path ?? 'No binary detected'}
                                    </code>
                                    {entry.discovery_source && (
                                      <span className="eco-pill eco-pill--muted">
                                        {formatDiscoverySource(entry.discovery_source)}
                                      </span>
                                    )}
                                  </div>
                                  <p className="eco-table-note">{entry.notes}</p>
                                </div>
                              </td>
                            </tr>
                          ))}
                        </tbody>
                      </table>
                    </div>
                  </>
                ) : (
                  <p className="ep-empty-note">
                    {engineLoading
                      ? 'Probing daemon engine capability matrix…'
                      : 'No engine matrix loaded yet. Click Refresh Matrix to probe available engines.'}
                  </p>
                )}
              </section>
            </div>
          )}

          {/* =================================================================
              TAB 2: ISOLATION & AUDIT (Phase 6 L1/L2/L3 + SHA-256 Audit Chain)
              ================================================================= */}
          {activeTab === 'isolation_audit' && (
            <div
              id="eco-panel-isolation_audit"
              role="tabpanel"
              aria-labelledby="eco-tab-isolation_audit"
              tabIndex={0}
              className="eco-tabpanel"
            >
              {/* Enclave Isolation Inspector */}
              <section className="drawer-card eco-card">
                <div className="drawer-card-header">
                  <div>
                    <h3 className="drawer-section-heading">
                      Phase 6 · L1 / L2 / L3 Enclave Isolation &amp; Preflight
                    </h3>
                    <p className="drawer-subtitle">
                      Kernel boundary preflight, Linux netns/nftables ruleset, and macOS
                      NetworkExtension / pf advisory verification
                    </p>
                  </div>
                  <div className="eco-controls-inline">
                    <label htmlFor="eco-isolation-enclave" className="eco-field-label-inline">
                      Enclave
                    </label>
                    <select
                      id="eco-isolation-enclave"
                      className="eco-select"
                      value={effectiveEnclave}
                      onChange={(event) => setSelectedEnclave(event.target.value)}
                    >
                      {availableEnclaves.map((enc) => (
                        <option key={enc} value={enc}>
                          {enc}
                        </option>
                      ))}
                    </select>
                    <button
                      type="button"
                      className="btn btn--xs btn--jade"
                      disabled={isolationLoading}
                      onClick={() => {
                        void loadIsolationReport(effectiveEnclave);
                      }}
                    >
                      {isolationLoading ? 'Probing…' : 'Refresh'}
                    </button>
                  </div>
                </div>

                {isolationError && (
                  <div className="ep-action-error" role="alert">
                    {isolationError}
                  </div>
                )}

                {isolationReport ? (
                  <>
                    <div className="eco-summary-grid">
                      <div className="eco-metric-tile">
                        <span className="eco-metric-label">Isolation Level</span>
                        <div className="eco-inline-group">
                          <span className="eco-pill eco-pill--gold">
                            {isolationReport.isolation_level.toUpperCase()}
                          </span>
                          <span className="eco-pill eco-pill--azure">
                            {isolationReport.routing_mode.toUpperCase()}
                          </span>
                          {isolationReport.strict_isolation && (
                            <span className="eco-pill eco-pill--violet">STRICT</span>
                          )}
                        </div>
                      </div>
                      <div className="eco-metric-tile">
                        <span className="eco-metric-label">Preflight Gate</span>
                        <span
                          className={`eco-pill ${
                            isolationReport.preflight_passed
                              ? 'eco-pill--emerald'
                              : 'eco-pill--crimson'
                          }`}
                        >
                          {isolationReport.preflight_passed
                            ? 'PREFLIGHT PASSED'
                            : 'PREFLIGHT ATTENTION'}
                        </span>
                      </div>
                      <div className="eco-metric-tile">
                        <span className="eco-metric-label">Host L3 Backend</span>
                        <span className="eco-metric-value">
                          {formatIsolationBackend(isolationReport.capabilities.backend)}
                        </span>
                        <span className="eco-sub-mono">
                          {isolationReport.os} / {isolationReport.arch}
                        </span>
                      </div>
                      <div className="eco-metric-tile">
                        <span className="eco-metric-label">Loopback Enclave Proxy</span>
                        <code className="eco-metric-code">
                          {isolationReport.plan.loopback_proxy_addr}
                        </code>
                        <span className="eco-sub-mono">
                          Kernel ready:{' '}
                          {isolationReport.capabilities.kernel_enforcement_ready ? 'YES' : 'NO'}
                        </span>
                      </div>
                    </div>

                    {/* Host L3 Capability Chips */}
                    <div className="eco-cap-strip">
                      <span className="eco-sub-heading">Host L3 Capability Probe</span>
                      <div className="eco-chip-wrap">
                        <span
                          className={`eco-pill ${
                            isolationReport.capabilities.kernel_enforcement_ready
                              ? 'eco-pill--emerald'
                              : 'eco-pill--gold'
                          }`}
                        >
                          Kernel Enforcement:{' '}
                          {isolationReport.capabilities.kernel_enforcement_ready
                            ? 'Ready'
                            : 'Advisory'}
                        </span>
                        <span
                          className={`eco-pill ${
                            isolationReport.capabilities.requires_privileged_helper
                              ? 'eco-pill--gold'
                              : 'eco-pill--jade'
                          }`}
                        >
                          Privileged Helper:{' '}
                          {isolationReport.capabilities.requires_privileged_helper
                            ? 'Required'
                            : 'Not Required'}
                        </span>
                        <span className="eco-pill eco-pill--muted">
                          Unprivileged userns:{' '}
                          {isolationReport.capabilities.unprivileged_userns_available === null
                            ? 'N/A'
                            : isolationReport.capabilities.unprivileged_userns_available
                              ? 'Yes'
                              : 'No'}
                        </span>
                        <span
                          className={`eco-pill ${
                            isolationReport.capabilities.nft_binary_available
                              ? 'eco-pill--jade'
                              : 'eco-pill--muted'
                          }`}
                        >
                          nft: {isolationReport.capabilities.nft_binary_available ? 'Found' : 'No'}
                        </span>
                        <span
                          className={`eco-pill ${
                            isolationReport.capabilities.unshare_binary_available
                              ? 'eco-pill--jade'
                              : 'eco-pill--muted'
                          }`}
                        >
                          unshare:{' '}
                          {isolationReport.capabilities.unshare_binary_available ? 'Found' : 'No'}
                        </span>
                        <span className="eco-pill eco-pill--azure">
                          Container Runtime:{' '}
                          {isolationReport.capabilities.container_runtime_available ?? 'None'}
                        </span>
                      </div>
                      {isolationReport.capabilities.advisory_notes.length > 0 && (
                        <ul className="eco-advisory-list">
                          {isolationReport.capabilities.advisory_notes.map((note) => (
                            <li key={note}>{note}</li>
                          ))}
                        </ul>
                      )}
                    </div>

                    {/* Preflight Check Results */}
                    <div className="eco-stack-sm">
                      <span className="eco-sub-heading">
                        Preflight Check Results ({isolationReport.preflight_items.length})
                      </span>
                      <div className="eco-preflight-list">
                        {isolationReport.preflight_items.map((item) => (
                          <div
                            key={item.id}
                            className={`eco-preflight-item eco-preflight-item--${item.status}`}
                          >
                            <div className="eco-preflight-top">
                              <span
                                className={`eco-pill ${
                                  item.status === 'pass'
                                    ? 'eco-pill--emerald'
                                    : item.status === 'warn'
                                      ? 'eco-pill--gold'
                                      : 'eco-pill--crimson'
                                }`}
                              >
                                {preflightStatusLabel(item.status)}
                              </span>
                              <code className="eco-preflight-id">{item.id}</code>
                              <span className="eco-preflight-msg">{item.message}</span>
                            </div>
                            {item.remediation && (
                              <div className="eco-remediation">
                                <span className="eco-remediation-label">Remediation:</span>{' '}
                                <span>{item.remediation}</span>
                              </div>
                            )}
                          </div>
                        ))}
                      </div>
                    </div>

                    {/* Switchable Enforcement Plan / Advisory Code Preview */}
                    <div className="eco-stack-sm">
                      <div className="eco-preview-header">
                        <span className="eco-sub-heading">Generated Rulesets &amp; Advisories</span>
                        <div className="segmented" role="group" aria-label="Isolation ruleset view">
                          <button
                            type="button"
                            className={`segmented-btn ${
                              isolationPreviewTab === 'linux' ? 'segmented-btn--active' : ''
                            }`}
                            onClick={() => setIsolationPreviewTab('linux')}
                          >
                            Linux nftables + unshare
                          </button>
                          <button
                            type="button"
                            className={`segmented-btn ${
                              isolationPreviewTab === 'macos' ? 'segmented-btn--active' : ''
                            }`}
                            onClick={() => setIsolationPreviewTab('macos')}
                          >
                            macOS NEFilter / pf
                          </button>
                          {isolationReport.plan.windows_wfp_advisory && (
                            <button
                              type="button"
                              className={`segmented-btn ${
                                isolationPreviewTab === 'windows' ? 'segmented-btn--active' : ''
                              }`}
                              onClick={() => setIsolationPreviewTab('windows')}
                            >
                              Windows WFP
                            </button>
                          )}
                        </div>
                      </div>

                      {isolationPreviewTab === 'linux' && (
                        <div className="eco-code-panel">
                          <div className="eco-code-toolbar">
                            <div className="eco-inline-group">
                              <span className="eco-sub-mono">
                                table: <strong>{isolationReport.plan.linux_nftables_table}</strong>
                              </span>
                              <code className="eco-inline-cmd">
                                unshare {isolationReport.plan.linux_unshare_args.join(' ')}
                              </code>
                            </div>
                            <button
                              type="button"
                              className="btn btn--xs"
                              onClick={() => {
                                void copyText(
                                  isolationReport.plan.linux_nftables_ruleset,
                                  'Linux nftables ruleset'
                                );
                              }}
                            >
                              Copy Ruleset
                            </button>
                          </div>
                          <pre className="eco-code-pre">
                            {isolationReport.plan.linux_nftables_ruleset}
                          </pre>
                        </div>
                      )}

                      {isolationPreviewTab === 'macos' && (
                        <div className="eco-stack-sm">
                          <div className="eco-code-panel">
                            <div className="eco-code-toolbar">
                              <div className="eco-inline-group">
                                <span className="eco-pill eco-pill--azure">
                                  {isolationReport.plan.macos_advisory.network_extension_class}
                                </span>
                                <span className="eco-sub-mono">
                                  anchor:{' '}
                                  <strong>
                                    {isolationReport.plan.macos_advisory.pf_anchor_name}
                                  </strong>
                                </span>
                                {isolationReport.plan.macos_advisory.requires_apple_entitlement && (
                                  <span className="eco-pill eco-pill--gold">
                                    Apple Entitlement Required
                                  </span>
                                )}
                              </div>
                              <button
                                type="button"
                                className="btn btn--xs"
                                onClick={() => {
                                  void copyText(
                                    isolationReport.plan.macos_advisory.pf_anchor_rules,
                                    'macOS pf anchor rules'
                                  );
                                }}
                              >
                                Copy pf Rules
                              </button>
                            </div>
                            <pre className="eco-code-pre">
                              {isolationReport.plan.macos_advisory.pf_anchor_rules}
                            </pre>
                          </div>

                          {isolationReport.plan.macos_advisory.leak_check_assertions.length > 0 && (
                            <div className="eco-stack-xs">
                              <span className="eco-sub-heading">
                                Leak-Check Assertions (
                                {isolationReport.plan.macos_advisory.leak_check_assertions.length})
                              </span>
                              <div className="eco-assertion-list">
                                {isolationReport.plan.macos_advisory.leak_check_assertions.map(
                                  (assertion) => (
                                    <div key={assertion.id} className="eco-assertion-card">
                                      <div className="eco-assertion-top">
                                        <code className="eco-preflight-id">{assertion.id}</code>
                                        <span
                                          className={`eco-pill ${
                                            assertion.requires_kernel_boundary
                                              ? 'eco-pill--violet'
                                              : 'eco-pill--jade'
                                          }`}
                                        >
                                          {assertion.requires_kernel_boundary
                                            ? 'Kernel Boundary'
                                            : 'Userspace Check'}
                                        </span>
                                        <button
                                          type="button"
                                          className="btn btn--xs eco-ml-auto"
                                          onClick={() => {
                                            void copyText(
                                              assertion.verification_command,
                                              `verification command (${assertion.id})`
                                            );
                                          }}
                                        >
                                          Copy Cmd
                                        </button>
                                      </div>
                                      <p className="eco-table-note">{assertion.description}</p>
                                      <div className="eco-sub-mono">
                                        Expected: <strong>{assertion.expected_outcome}</strong>
                                      </div>
                                      <code className="eco-cmd-block">
                                        {assertion.verification_command}
                                      </code>
                                    </div>
                                  )
                                )}
                              </div>
                            </div>
                          )}
                        </div>
                      )}

                      {isolationPreviewTab === 'windows' &&
                        isolationReport.plan.windows_wfp_advisory && (
                          <div className="eco-code-panel">
                            <div className="eco-code-toolbar">
                              <span className="eco-sub-mono">Windows WFP Advisory</span>
                              <button
                                type="button"
                                className="btn btn--xs"
                                onClick={() => {
                                  if (isolationReport.plan.windows_wfp_advisory) {
                                    void copyText(
                                      isolationReport.plan.windows_wfp_advisory,
                                      'Windows WFP advisory'
                                    );
                                  }
                                }}
                              >
                                Copy Advisory
                              </button>
                            </div>
                            <pre className="eco-code-pre">
                              {isolationReport.plan.windows_wfp_advisory}
                            </pre>
                          </div>
                        )}
                    </div>
                  </>
                ) : (
                  <p className="ep-empty-note">
                    {isolationLoading
                      ? `Probing isolation report for ${effectiveEnclave}…`
                      : 'Select an enclave and click Refresh to inspect L1/L2/L3 isolation.'}
                  </p>
                )}
              </section>

              {/* SHA-256 Tamper-Evident Audit Chain Export */}
              <section className="drawer-card eco-card">
                <div className="drawer-card-header">
                  <div>
                    <h3 className="drawer-section-heading">
                      SHA-256 Tamper-Evident Audit Chain Export
                    </h3>
                    <p className="drawer-subtitle">
                      Cryptographically linked audit trail verification in JSONL or RFC 4180 CSV
                    </p>
                  </div>
                  {auditExport && (
                    <span
                      className={`eco-pill ${
                        auditExport.chain_valid ? 'eco-pill--emerald' : 'eco-pill--crimson'
                      }`}
                    >
                      {auditExport.chain_valid ? 'CHAIN VALID' : 'TAMPER DETECTED'}
                    </span>
                  )}
                </div>

                <div className="eco-audit-controls">
                  <div className="segmented" role="group" aria-label="Audit export format">
                    <button
                      type="button"
                      className={`segmented-btn ${
                        auditFormat === 'jsonl' ? 'segmented-btn--active' : ''
                      }`}
                      onClick={() => {
                        setAuditFormat('jsonl');
                        void runAuditExport({ format: 'jsonl' });
                      }}
                    >
                      JSONL
                    </button>
                    <button
                      type="button"
                      className={`segmented-btn ${
                        auditFormat === 'csv' ? 'segmented-btn--active' : ''
                      }`}
                      onClick={() => {
                        setAuditFormat('csv');
                        void runAuditExport({ format: 'csv' });
                      }}
                    >
                      CSV
                    </button>
                  </div>

                  <label className="checkbox-label eco-inline-check">
                    <input
                      type="checkbox"
                      checked={auditScopeAll}
                      onChange={(event) => {
                        const checked = event.target.checked;
                        setAuditScopeAll(checked);
                        void runAuditExport({ scopeAll: checked });
                      }}
                    />
                    <span>All enclaves (otherwise: {effectiveEnclave})</span>
                  </label>

                  <div className="eco-controls-inline">
                    <label htmlFor="eco-audit-limit" className="eco-field-label-inline">
                      Limit
                    </label>
                    <input
                      id="eco-audit-limit"
                      type="number"
                      min={1}
                      max={5000}
                      className="eco-input eco-input--sm"
                      value={auditLimitInput}
                      onChange={(event) => setAuditLimitInput(event.target.value)}
                    />
                  </div>

                  <button
                    type="button"
                    className="btn btn--xs btn--gold"
                    disabled={auditLoading}
                    onClick={() => {
                      void runAuditExport();
                    }}
                  >
                    {auditLoading ? 'Exporting…' : 'Export Chain'}
                  </button>
                </div>

                {auditError && (
                  <div className="ep-action-error" role="alert">
                    {auditError}
                  </div>
                )}

                {auditExport ? (
                  <>
                    <div className="eco-audit-meta">
                      <div className="eco-inline-group">
                        <span className="eco-pill eco-pill--azure">
                          {auditExport.entry_count} entries
                        </span>
                        <span className="eco-pill eco-pill--muted">
                          scope: {auditExport.enclave ?? 'all'}
                        </span>
                        <span className="eco-sub-mono" title={auditExport.exported_at}>
                          exported {formatShortTimestamp(auditExport.exported_at)}
                        </span>
                      </div>

                      <div className="eco-hash-row">
                        <span className="eco-sub-mono">head_hash:</span>
                        <button
                          type="button"
                          className="eco-hash-badge"
                          title={auditExport.head_hash ?? 'Empty chain'}
                          onClick={() => setShowFullHeadHash((prev) => !prev)}
                        >
                          {showFullHeadHash
                            ? (auditExport.head_hash ?? '—')
                            : truncateHash(auditExport.head_hash)}
                        </button>
                        {auditExport.head_hash && (
                          <button
                            type="button"
                            className="btn btn--xs"
                            onClick={() => {
                              if (auditExport.head_hash) {
                                void copyText(auditExport.head_hash, 'audit head_hash');
                              }
                            }}
                          >
                            Copy Hash
                          </button>
                        )}
                        <button
                          type="button"
                          className="btn btn--xs"
                          onClick={() => {
                            void copyText(
                              auditExport.content,
                              `${auditExport.format.toUpperCase()} audit export`
                            );
                          }}
                        >
                          Copy Export
                        </button>
                        <button
                          type="button"
                          className="btn btn--xs btn--jade"
                          onClick={handleDownloadAuditExport}
                        >
                          Download .{auditExport.format}
                        </button>
                      </div>

                      <div className="eco-sub-mono">
                        genesis: <code>{truncateHash(auditExport.genesis_prev_hash)}</code>
                        {auditExport.first_timestamp && auditExport.last_timestamp && (
                          <>
                            {' '}
                            · window: {formatShortTimestamp(auditExport.first_timestamp)} →{' '}
                            {formatShortTimestamp(auditExport.last_timestamp)}
                          </>
                        )}
                      </div>
                    </div>

                    {auditExport.failures.length > 0 && (
                      <div className="eco-tamper-alert" role="alert">
                        <strong>
                          Chain integrity verification reported {auditExport.failures.length}{' '}
                          failure(s):
                        </strong>
                        <ul className="eco-advisory-list">
                          {auditExport.failures.map((failure) => (
                            <li key={`${failure.index}-${failure.sequence}-${failure.kind}`}>
                              #{failure.sequence} (idx {failure.index}) [{failure.kind}]:{' '}
                              {failure.detail}
                            </li>
                          ))}
                        </ul>
                      </div>
                    )}

                    <pre className="eco-code-pre eco-code-pre--audit">
                      {auditExport.content.trim().length > 0
                        ? auditExport.content
                        : '# No audit entries matched the selected enclave filter.'}
                    </pre>
                  </>
                ) : (
                  <p className="ep-empty-note">
                    {auditLoading
                      ? 'Generating tamper-evident audit chain export…'
                      : 'Click Export Chain to verify and preview the SHA-256 audit log.'}
                  </p>
                )}
              </section>
            </div>
          )}

          {/* =================================================================
              TAB 3: MULTI-KIND HANDS (API, MCP, Desktop)
              ================================================================= */}
          {activeTab === 'hands' && (
            <div
              id="eco-panel-hands"
              role="tabpanel"
              aria-labelledby="eco-tab-hands"
              tabIndex={0}
              className="eco-tabpanel"
            >
              {/* Shared Enclave Selector Bar */}
              <div className="eco-shared-enclave-bar">
                <div className="eco-controls-inline">
                  <label htmlFor="eco-hands-enclave" className="eco-field-label-inline">
                    Active Enclave Context
                  </label>
                  <select
                    id="eco-hands-enclave"
                    className="eco-select"
                    value={effectiveEnclave}
                    onChange={(event) => setSelectedEnclave(event.target.value)}
                  >
                    {availableEnclaves.map((enc) => (
                      <option key={enc} value={enc}>
                        {enc}
                      </option>
                    ))}
                  </select>
                </div>
                <span className="eco-sub-mono">
                  All API, MCP, and Desktop Hand invocations execute under enclave{' '}
                  <strong>{effectiveEnclave}</strong> policy &amp; audit logging
                </span>
              </div>

              {/* Card 1: API Hand (HTTP / GraphQL) */}
              <section className="drawer-card eco-card">
                <div className="drawer-card-header">
                  <div>
                    <h3 className="drawer-section-heading">API Hand · HTTP &amp; GraphQL</h3>
                    <p className="drawer-subtitle">
                      Zero-browser HTTP/GraphQL execution routed through enclave egress &amp; vault
                      policies
                    </p>
                  </div>
                  <div className="segmented" role="group" aria-label="API Hand protocol mode">
                    <button
                      type="button"
                      className={`segmented-btn ${apiMode === 'rest' ? 'segmented-btn--active' : ''}`}
                      onClick={() => setApiMode('rest')}
                    >
                      HTTP / REST
                    </button>
                    <button
                      type="button"
                      className={`segmented-btn ${
                        apiMode === 'graphql' ? 'segmented-btn--active' : ''
                      }`}
                      onClick={() => {
                        setApiMode('graphql');
                        setApiMethod('POST');
                      }}
                    >
                      GraphQL
                    </button>
                  </div>
                </div>

                <form className="eco-form" onSubmit={(event) => void handleInvokeApi(event)}>
                  <div className="eco-form-row eco-form-row--api">
                    <select
                      aria-label="HTTP method"
                      className="eco-select eco-select--method"
                      value={apiMode === 'graphql' ? 'POST' : apiMethod}
                      disabled={apiMode === 'graphql' || apiBusy}
                      onChange={(event) => setApiMethod(event.target.value as ApiHttpMethodDto)}
                    >
                      {API_HTTP_METHODS.map((method) => (
                        <option key={method} value={method}>
                          {method}
                        </option>
                      ))}
                    </select>
                    <input
                      type="text"
                      className="eco-input eco-input--grow"
                      value={apiUrl}
                      onChange={(event) => setApiUrl(event.target.value)}
                      placeholder="https://api.example.com/v1/resource"
                      aria-label="API Hand target URL"
                      disabled={apiBusy}
                    />
                    <button type="submit" className="btn btn--xs btn--jade" disabled={apiBusy}>
                      {apiBusy ? 'Invoking…' : 'Invoke'}
                    </button>
                  </div>

                  <div className="eco-field-group">
                    <label htmlFor="eco-api-headers" className="eco-field-label">
                      Headers (JSON object, optional)
                    </label>
                    <input
                      id="eco-api-headers"
                      type="text"
                      className="eco-input"
                      value={apiHeadersInput}
                      onChange={(event) => setApiHeadersInput(event.target.value)}
                      placeholder='{"Accept": "application/json"}'
                      disabled={apiBusy}
                    />
                  </div>

                  {apiMode === 'graphql' ? (
                    <div className="eco-two-col">
                      <div className="eco-field-group">
                        <label htmlFor="eco-gql-query" className="eco-field-label">
                          GraphQL Query
                        </label>
                        <textarea
                          id="eco-gql-query"
                          className="eco-textarea"
                          rows={4}
                          value={apiGraphqlQuery}
                          onChange={(event) => setApiGraphqlQuery(event.target.value)}
                          disabled={apiBusy}
                        />
                      </div>
                      <div className="eco-field-group">
                        <label htmlFor="eco-gql-vars" className="eco-field-label">
                          GraphQL Variables (JSON)
                        </label>
                        <textarea
                          id="eco-gql-vars"
                          className="eco-textarea"
                          rows={4}
                          value={apiGraphqlVars}
                          onChange={(event) => setApiGraphqlVars(event.target.value)}
                          disabled={apiBusy}
                        />
                      </div>
                    </div>
                  ) : (
                    <div className="eco-field-group">
                      <label htmlFor="eco-api-body" className="eco-field-label">
                        JSON Request Body (optional)
                      </label>
                      <textarea
                        id="eco-api-body"
                        className="eco-textarea"
                        rows={2}
                        value={apiBodyInput}
                        onChange={(event) => setApiBodyInput(event.target.value)}
                        placeholder='{"action": "ping"}'
                        disabled={apiBusy}
                      />
                    </div>
                  )}
                </form>

                {apiError && (
                  <div className="ep-action-error" role="alert">
                    {apiError}
                  </div>
                )}

                {apiResult && (
                  <div className="eco-result-box" role="status" aria-live="polite">
                    <div className="eco-result-header">
                      <div className="eco-inline-group">
                        <span className={`eco-pill ${httpStatusClass(apiResult.status_code)}`}>
                          HTTP {apiResult.status_code}
                        </span>
                        <span className="eco-pill eco-pill--muted">{apiResult.method}</span>
                        <code className="eco-preflight-id">{apiResult.hand_id}</code>
                        {apiResult.truncated && (
                          <span className="eco-pill eco-pill--gold">TRUNCATED</span>
                        )}
                      </div>
                      <span className="eco-sub-mono">{apiResult.latency_ms} ms</span>
                    </div>
                    <div className="eco-sub-mono eco-url-truncate" title={apiResult.url}>
                      {apiResult.url} · {Object.keys(apiResult.headers).length} response headers
                    </div>
                    <pre className="eco-code-pre eco-code-pre--compact">
                      {apiResult.body_json !== null && apiResult.body_json !== undefined
                        ? formatUnknownPayload(apiResult.body_json)
                        : apiResult.body_text}
                    </pre>
                  </div>
                )}
              </section>

              {/* Card 2: MCP Hand */}
              <section className="drawer-card eco-card">
                <div className="drawer-card-header">
                  <div>
                    <h3 className="drawer-section-heading">MCP Hand · Tool Allowlist Bridge</h3>
                    <p className="drawer-subtitle">
                      Invoke external stdio MCP tools with fail-closed enclave allowlists
                    </p>
                  </div>
                  <div className="eco-controls-inline">
                    <button
                      type="button"
                      className="btn btn--xs"
                      onClick={() => {
                        setMcpToolName('inspect_enclave_policy');
                        setMcpAllowedToolsInput('inspect_enclave_policy, list_bookmarks');
                      }}
                    >
                      Preset: Allowed
                    </button>
                    <button
                      type="button"
                      className="btn btn--xs"
                      onClick={() => {
                        setMcpToolName('delete_all_records');
                        setMcpAllowedToolsInput('inspect_enclave_policy, list_bookmarks');
                      }}
                    >
                      Preset: Blocked
                    </button>
                  </div>
                </div>

                <form className="eco-form" onSubmit={(event) => void handleInvokeMcp(event)}>
                  <div className="eco-two-col">
                    <div className="eco-field-group">
                      <label htmlFor="eco-mcp-cmd" className="eco-field-label">
                        Server Command
                      </label>
                      <input
                        id="eco-mcp-cmd"
                        type="text"
                        className="eco-input"
                        value={mcpCommand}
                        onChange={(event) => setMcpCommand(event.target.value)}
                        placeholder="npx"
                        disabled={mcpBusy}
                      />
                    </div>
                    <div className="eco-field-group">
                      <label htmlFor="eco-mcp-args" className="eco-field-label">
                        Server Args (comma-separated)
                      </label>
                      <input
                        id="eco-mcp-args"
                        type="text"
                        className="eco-input"
                        value={mcpArgsInput}
                        onChange={(event) => setMcpArgsInput(event.target.value)}
                        placeholder="-y, @sahasra/mcp-tools"
                        disabled={mcpBusy}
                      />
                    </div>
                  </div>

                  <div className="eco-two-col">
                    <div className="eco-field-group">
                      <label htmlFor="eco-mcp-tool" className="eco-field-label">
                        Tool Name
                      </label>
                      <input
                        id="eco-mcp-tool"
                        type="text"
                        className="eco-input"
                        value={mcpToolName}
                        onChange={(event) => setMcpToolName(event.target.value)}
                        placeholder="inspect_enclave_policy"
                        disabled={mcpBusy}
                      />
                    </div>
                    <div className="eco-field-group">
                      <label htmlFor="eco-mcp-allowlist" className="eco-field-label">
                        Tool Allowlist (optional, comma-separated)
                      </label>
                      <input
                        id="eco-mcp-allowlist"
                        type="text"
                        className="eco-input"
                        value={mcpAllowedToolsInput}
                        onChange={(event) => setMcpAllowedToolsInput(event.target.value)}
                        placeholder="tool_a, tool_b"
                        disabled={mcpBusy}
                      />
                    </div>
                  </div>

                  <div className="eco-field-group">
                    <label htmlFor="eco-mcp-arguments" className="eco-field-label">
                      Tool Arguments (JSON object)
                    </label>
                    <textarea
                      id="eco-mcp-arguments"
                      className="eco-textarea"
                      rows={2}
                      value={mcpArgumentsInput}
                      onChange={(event) => setMcpArgumentsInput(event.target.value)}
                      disabled={mcpBusy}
                    />
                  </div>

                  <div className="eco-form-actions">
                    <button type="submit" className="btn btn--xs btn--jade" disabled={mcpBusy}>
                      {mcpBusy ? 'Calling Tool…' : 'Invoke Tool'}
                    </button>
                  </div>
                </form>

                {mcpError && (
                  <div className="ep-action-error" role="alert">
                    {mcpError}
                  </div>
                )}

                {mcpResult && (
                  <div className="eco-result-box" role="status" aria-live="polite">
                    <div className="eco-result-header">
                      <div className="eco-inline-group">
                        <span
                          className={`eco-pill ${
                            mcpResult.is_error ? 'eco-pill--crimson' : 'eco-pill--emerald'
                          }`}
                        >
                          {mcpResult.is_error ? 'TOOL ERROR' : 'TOOL OK'}
                        </span>
                        <code className="eco-preflight-id">{mcpResult.tool_name}</code>
                        <code className="eco-sub-mono">{mcpResult.hand_id}</code>
                        {mcpResult.simulated && (
                          <span className="eco-pill eco-pill--gold">SIMULATED</span>
                        )}
                      </div>
                      <span className="eco-sub-mono">{mcpResult.latency_ms} ms</span>
                    </div>
                    <pre className="eco-code-pre eco-code-pre--compact">
                      {formatUnknownPayload(mcpResult.content)}
                    </pre>
                  </div>
                )}
              </section>

              {/* Card 3: Desktop Hand */}
              <section className="drawer-card eco-card">
                <div className="drawer-card-header">
                  <div>
                    <h3 className="drawer-section-heading">
                      Desktop Hand · Window Inventory &amp; Supervised Actions
                    </h3>
                    <p className="drawer-subtitle">
                      Read-only window/accessibility inspection plus fail-closed supervised input
                      guard
                    </p>
                  </div>
                  <button
                    type="button"
                    className="btn btn--xs btn--jade"
                    disabled={desktopBusy}
                    onClick={() => {
                      void executeDesktopAction({ kind: 'list_windows' });
                    }}
                  >
                    {desktopBusy ? 'Working…' : 'ListWindows'}
                  </button>
                </div>

                {/* ReadAccessibilityTree quick bar */}
                <div className="eco-subpanel">
                  <span className="eco-sub-heading">ReadAccessibilityTree (Read-Only)</span>
                  <div className="eco-form-row">
                    <input
                      type="text"
                      className="eco-input eco-input--grow"
                      value={desktopA11yApp}
                      onChange={(event) => setDesktopA11yApp(event.target.value)}
                      placeholder="Target app name (e.g. Sahasra Desk)"
                      aria-label="Accessibility tree app name"
                      disabled={desktopBusy}
                    />
                    <div className="eco-controls-inline">
                      <label htmlFor="eco-a11y-depth" className="eco-field-label-inline">
                        Max Depth
                      </label>
                      <input
                        id="eco-a11y-depth"
                        type="number"
                        min={1}
                        max={12}
                        className="eco-input eco-input--xs"
                        value={desktopA11yDepth}
                        onChange={(event) => setDesktopA11yDepth(event.target.value)}
                        disabled={desktopBusy}
                      />
                    </div>
                    <button
                      type="button"
                      className="btn btn--xs"
                      disabled={desktopBusy}
                      onClick={handleReadA11yTree}
                    >
                      Read A11y Tree
                    </button>
                  </div>
                </div>

                {/* Supervised Mutation Preview */}
                <form className="eco-subpanel eco-form" onSubmit={handleRunSupervisedDesktopAction}>
                  <div className="eco-preview-header">
                    <span className="eco-sub-heading">Supervised Action Preview</span>
                    <span
                      className={`eco-pill ${
                        desktopApproved ? 'eco-pill--gold' : 'eco-pill--crimson'
                      }`}
                    >
                      {desktopApproved ? 'APPROVED · MUTATION ALLOWED' : 'FAIL-CLOSED · UNAPPROVED'}
                    </span>
                  </div>

                  <div className="eco-form-row">
                    <select
                      aria-label="Supervised desktop action"
                      className="eco-select"
                      value={desktopSupervisedKind}
                      disabled={desktopBusy}
                      onChange={(event) =>
                        setDesktopSupervisedKind(
                          event.target.value as SupervisedDesktopActionKind
                        )
                      }
                    >
                      <option value="focus_window">FocusWindow</option>
                      <option value="click">Click</option>
                      <option value="type_text">TypeText</option>
                      <option value="press_key">PressKey</option>
                    </select>

                    {desktopSupervisedKind === 'focus_window' && (
                      <input
                        type="text"
                        className="eco-input eco-input--grow"
                        value={desktopFocusApp}
                        onChange={(event) => setDesktopFocusApp(event.target.value)}
                        placeholder="App name (e.g. Chromium)"
                        aria-label="Focus window app name"
                        disabled={desktopBusy}
                      />
                    )}

                    {desktopSupervisedKind === 'click' && (
                      <div className="eco-controls-inline eco-input--grow">
                        <input
                          type="number"
                          className="eco-input eco-input--xs"
                          value={desktopClickX}
                          onChange={(event) => setDesktopClickX(event.target.value)}
                          placeholder="X"
                          aria-label="Click X coordinate"
                          disabled={desktopBusy}
                        />
                        <input
                          type="number"
                          className="eco-input eco-input--xs"
                          value={desktopClickY}
                          onChange={(event) => setDesktopClickY(event.target.value)}
                          placeholder="Y"
                          aria-label="Click Y coordinate"
                          disabled={desktopBusy}
                        />
                        <select
                          aria-label="Mouse button"
                          className="eco-select"
                          value={desktopClickButton}
                          onChange={(event) => setDesktopClickButton(event.target.value)}
                          disabled={desktopBusy}
                        >
                          <option value="left">left</option>
                          <option value="right">right</option>
                          <option value="middle">middle</option>
                        </select>
                      </div>
                    )}

                    {desktopSupervisedKind === 'type_text' && (
                      <input
                        type="text"
                        className="eco-input eco-input--grow"
                        value={desktopTypeText}
                        onChange={(event) => setDesktopTypeText(event.target.value)}
                        placeholder="Text to type"
                        aria-label="Text to type"
                        disabled={desktopBusy}
                      />
                    )}

                    {desktopSupervisedKind === 'press_key' && (
                      <div className="eco-controls-inline eco-input--grow">
                        <input
                          type="text"
                          className="eco-input eco-input--sm"
                          value={desktopPressKey}
                          onChange={(event) => setDesktopPressKey(event.target.value)}
                          placeholder="Key (e.g. Enter)"
                          aria-label="Key name"
                          disabled={desktopBusy}
                        />
                        <input
                          type="text"
                          className="eco-input eco-input--grow"
                          value={desktopModifiersInput}
                          onChange={(event) => setDesktopModifiersInput(event.target.value)}
                          placeholder="Modifiers (e.g. cmd, shift)"
                          aria-label="Key modifiers"
                          disabled={desktopBusy}
                        />
                      </div>
                    )}
                  </div>

                  <div className="eco-supervised-footer">
                    <label className="checkbox-label eco-approval-toggle">
                      <input
                        type="checkbox"
                        checked={desktopApproved}
                        onChange={(event) => setDesktopApproved(event.target.checked)}
                        disabled={desktopBusy}
                      />
                      <span>
                        Supervised Operator Approval (unchecked tests fail-closed policy rejection)
                      </span>
                    </label>
                    <button type="submit" className="btn btn--xs btn--gold" disabled={desktopBusy}>
                      {desktopBusy ? 'Running…' : 'Run Supervised Action'}
                    </button>
                  </div>
                </form>

                {desktopError && (
                  <div className="ep-action-error" role="alert">
                    {desktopError}
                  </div>
                )}

                {desktopResult && (
                  <div className="eco-result-box" role="status" aria-live="polite">
                    <div className="eco-result-header">
                      <div className="eco-inline-group">
                        <span
                          className={`eco-pill ${
                            desktopResult.ok ? 'eco-pill--emerald' : 'eco-pill--crimson'
                          }`}
                        >
                          {desktopResult.ok ? 'ACTION OK' : 'POLICY BLOCKED'}
                        </span>
                        <code className="eco-preflight-id">{desktopResult.action_kind}</code>
                        <code className="eco-sub-mono">{desktopResult.hand_id}</code>
                      </div>
                      <span className="eco-sub-mono">{desktopResult.latency_ms} ms</span>
                    </div>

                    <p className="eco-result-summary">{desktopResult.summary}</p>

                    {desktopResult.windows.length > 0 && (
                      <div className="eco-table-wrap">
                        <table className="eco-table eco-table--compact">
                          <thead>
                            <tr>
                              <th>App</th>
                              <th>Window Title</th>
                              <th>Bounds</th>
                              <th>Focus</th>
                              <th>Inspect</th>
                            </tr>
                          </thead>
                          <tbody>
                            {desktopResult.windows.map((win) => (
                              <tr key={win.window_id}>
                                <td>
                                  <code className="eco-engine-id">{win.app_name}</code>
                                </td>
                                <td>{win.title}</td>
                                <td className="eco-sub-mono">
                                  ({win.bounds.x}, {win.bounds.y}) · {win.bounds.width}×
                                  {win.bounds.height}
                                </td>
                                <td>
                                  <span
                                    className={`eco-pill ${
                                      win.focused ? 'eco-pill--jade' : 'eco-pill--muted'
                                    }`}
                                  >
                                    {win.focused ? 'FOCUSED' : 'Background'}
                                  </span>
                                </td>
                                <td>
                                  <button
                                    type="button"
                                    className="btn btn--xs"
                                    onClick={() => {
                                      setDesktopA11yApp(win.app_name);
                                      setDesktopFocusApp(win.app_name);
                                    }}
                                  >
                                    Target
                                  </button>
                                </td>
                              </tr>
                            ))}
                          </tbody>
                        </table>
                      </div>
                    )}

                    {desktopResult.data !== null && desktopResult.data !== undefined && (
                      <pre className="eco-code-pre eco-code-pre--compact">
                        {formatUnknownPayload(desktopResult.data)}
                      </pre>
                    )}
                  </div>
                )}
              </section>
            </div>
          )}

          {/* =================================================================
              TAB 4: PRO / TEAM / CLOUD (Phase 7 Commercial Plane)
              ================================================================= */}
          {activeTab === 'commercial' && (
            <div
              id="eco-panel-commercial"
              role="tabpanel"
              aria-labelledby="eco-tab-commercial"
              tabIndex={0}
              className="eco-tabpanel"
            >
              {/* Section A: Offline Ed25519 License */}
              <section className="drawer-card eco-card">
                <div className="drawer-card-header">
                  <div>
                    <h3 className="drawer-section-heading">
                      Offline Ed25519 License Verification &amp; Activation
                    </h3>
                    <p className="drawer-subtitle">
                      Air-gapped cryptographic signature verification — zero mandatory phone-home
                    </p>
                  </div>
                  <span className={`edition-pill edition-pill--${displayedEdition}`}>
                    <span className="edition-pill-dot" />
                    <span>{formatEditionLabel(displayedEdition)}</span>
                  </span>
                </div>

                <textarea
                  className="license-textarea"
                  value={licenseKeyInput}
                  onChange={(event) => setLicenseKeyInput(event.target.value)}
                  placeholder="Paste signed key (SHSR-PRO-… or SAHASRA-LIC-V1…)"
                  aria-label="Offline Ed25519 license key"
                  disabled={licenseBusy !== null}
                />

                <div className="sample-keys-row">
                  <span className="drawer-subtitle">Sample keys:</span>
                  {EDITION_CATALOG.filter((tier) => tier.sample_key !== null).map((tier) => (
                    <button
                      key={tier.id}
                      type="button"
                      className="btn btn--xs"
                      disabled={licenseBusy !== null}
                      onClick={() => {
                        if (tier.sample_key) {
                          setLicenseKeyInput(tier.sample_key);
                          setLicenseError(null);
                        }
                      }}
                    >
                      {tier.name} Key
                    </button>
                  ))}
                </div>

                <div className="eco-form-actions">
                  <button
                    type="button"
                    className="btn btn--xs btn--jade"
                    disabled={licenseBusy !== null}
                    onClick={() => {
                      void handleLicenseAction('verify');
                    }}
                  >
                    {licenseBusy === 'verify' ? 'Verifying…' : 'Verify Key'}
                  </button>
                  <button
                    type="button"
                    className="btn btn--xs btn--gold"
                    disabled={licenseBusy !== null}
                    onClick={() => {
                      void handleLicenseAction('activate');
                    }}
                  >
                    {licenseBusy === 'activate' ? 'Activating…' : 'Activate Key'}
                  </button>
                </div>

                {licenseError && (
                  <div className="ep-action-error" role="alert">
                    {licenseError}
                  </div>
                )}

                {licenseResult && (
                  <div
                    className={`validation-banner ${
                      licenseResult.valid ? 'validation-banner--ok' : 'validation-banner--err'
                    }`}
                    role="status"
                    aria-live="polite"
                  >
                    <div className="eco-inline-group">
                      <strong>{licenseResult.valid ? 'VALID' : 'INVALID'}</strong>
                      {licenseResult.activated && (
                        <span className="eco-pill eco-pill--gold">ACTIVATED</span>
                      )}
                      {licenseResult.offline_verified && (
                        <span className="eco-pill eco-pill--jade">OFFLINE ED25519</span>
                      )}
                      <span>{licenseResult.message}</span>
                    </div>
                  </div>
                )}

                <div className="inspector-kv-list eco-kv-grid">
                  <div className="inspector-kv">
                    <span className="inspector-k">Active Edition</span>
                    <span className="inspector-v">{formatEditionLabel(displayedEdition)}</span>
                  </div>
                  <div className="inspector-kv">
                    <span className="inspector-k">License ID</span>
                    <span className="inspector-v">
                      {licenseResult?.license_id ??
                        licenseStatus.license_id ??
                        'Open-Core (Apache-2.0)'}
                    </span>
                  </div>
                  <div className="inspector-kv">
                    <span className="inspector-k">Holder</span>
                    <span className="inspector-v">
                      {licenseResult?.holder ?? licenseStatus.holder ?? 'Local Workstation'}
                    </span>
                  </div>
                  <div className="inspector-kv">
                    <span className="inspector-k">Seats</span>
                    <span className="inspector-v">
                      {licenseResult?.seats ?? licenseStatus.seats ?? 1}
                    </span>
                  </div>
                  <div className="inspector-kv">
                    <span className="inspector-k">Issued / Expires</span>
                    <span className="inspector-v">
                      {formatDateOrDash(licenseResult?.issued_at)} →{' '}
                      {formatDateOrDash(licenseResult?.expires_at ?? licenseStatus.expires_at)}
                    </span>
                  </div>
                  <div className="inspector-kv">
                    <span className="inspector-k">Major Cap / Path</span>
                    <span className="inspector-v">
                      {licenseResult?.major_version_cap != null
                        ? `v${licenseResult.major_version_cap}.x`
                        : 'Current'}{' '}
                      · {licenseResult?.license_path ?? 'In-memory / Local'}
                    </span>
                  </div>
                </div>

                <div className="eco-stack-xs">
                  <span className="eco-sub-heading">
                    Enabled Feature Entitlements ({displayedFeatures.length})
                  </span>
                  <div className="eco-chip-wrap">
                    {displayedFeatures.map((feature) => (
                      <span key={feature} className="eco-pill eco-pill--jade">
                        {feature}
                      </span>
                    ))}
                  </div>
                </div>
              </section>

              {/* Section B: Team RBAC Status */}
              <section className="drawer-card eco-card">
                <div className="drawer-card-header">
                  <div>
                    <h3 className="drawer-section-heading">Team RBAC &amp; Token Metadata</h3>
                    <p className="drawer-subtitle">
                      Role-based enclave access control · Token metadata only (secrets never
                      returned)
                    </p>
                  </div>
                  <button
                    type="button"
                    className="btn btn--xs"
                    disabled={rbacLoading}
                    onClick={() => {
                      void loadRbacStatus();
                    }}
                  >
                    {rbacLoading ? 'Loading…' : 'Refresh RBAC'}
                  </button>
                </div>

                {rbacError && (
                  <div className="ep-action-error" role="alert">
                    {rbacError}
                  </div>
                )}

                {rbacStatus ? (
                  <>
                    <div className="eco-summary-grid">
                      <div className="eco-metric-tile">
                        <span className="eco-metric-label">RBAC Enforcement</span>
                        <span
                          className={`eco-pill ${
                            rbacStatus.enabled ? 'eco-pill--violet' : 'eco-pill--gold'
                          }`}
                        >
                          {rbacStatus.enabled
                            ? 'TEAM RBAC ENABLED'
                            : rbacStatus.fallback_local_community
                              ? 'COMMUNITY LOCAL FALLBACK'
                              : 'DISABLED'}
                        </span>
                      </div>
                      <div className="eco-metric-tile">
                        <span className="eco-metric-label">Active Principal</span>
                        <span className="eco-metric-value">{rbacStatus.active_principal}</span>
                      </div>
                      <div className="eco-metric-tile">
                        <span className="eco-metric-label">Active Role</span>
                        <span className="eco-pill eco-pill--azure">
                          {rbacStatus.active_role.toUpperCase()}
                        </span>
                      </div>
                      <div className="eco-metric-tile">
                        <span className="eco-metric-label">API Tokens</span>
                        <span className="eco-metric-value">
                          {rbacStatus.active_token_count} active / {rbacStatus.token_count} total
                        </span>
                      </div>
                    </div>

                    <div className="eco-stack-xs">
                      <span className="eco-sub-heading">
                        Roles ({rbacStatus.roles.length}) &amp; Effective Permissions (
                        {rbacStatus.permissions.length})
                      </span>
                      <div className="eco-chip-wrap">
                        {rbacStatus.roles.map((role) => (
                          <span
                            key={role}
                            className={`eco-pill ${
                              role === rbacStatus.active_role
                                ? 'eco-pill--azure'
                                : 'eco-pill--muted'
                            }`}
                          >
                            {role.toUpperCase()}
                            {role === rbacStatus.active_role ? ' · ACTIVE' : ''}
                          </span>
                        ))}
                      </div>
                      <div className="eco-chip-wrap">
                        {rbacStatus.permissions.map((perm) => (
                          <code key={perm} className="eco-perm-chip">
                            {perm}
                          </code>
                        ))}
                      </div>
                    </div>

                    {rbacStatus.tokens.length > 0 ? (
                      <div className="eco-table-wrap">
                        <table className="eco-table eco-table--compact">
                          <thead>
                            <tr>
                              <th>Token ID</th>
                              <th>Principal</th>
                              <th>Role</th>
                              <th>Allowed Enclaves</th>
                              <th>Created / Expires</th>
                              <th>Status</th>
                            </tr>
                          </thead>
                          <tbody>
                            {rbacStatus.tokens.map((tok) => (
                              <tr
                                key={tok.token_id}
                                className={tok.revoked ? 'eco-table-row--muted' : ''}
                              >
                                <td>
                                  <code className="eco-preflight-id">{tok.token_id}</code>
                                </td>
                                <td>{tok.principal}</td>
                                <td>
                                  <span className="eco-pill eco-pill--violet">
                                    {tok.role.toUpperCase()}
                                  </span>
                                </td>
                                <td>
                                  <div className="eco-chip-wrap">
                                    {tok.allowed_enclaves.length > 0 ? (
                                      tok.allowed_enclaves.map((enc) => (
                                        <span key={enc} className="ep-enclave-pill">
                                          {enc}
                                        </span>
                                      ))
                                    ) : (
                                      <span className="eco-sub-mono">* (all)</span>
                                    )}
                                  </div>
                                </td>
                                <td className="eco-sub-mono">
                                  {formatDateOrDash(tok.created_at)} →{' '}
                                  {tok.expires_at ? formatDateOrDash(tok.expires_at) : 'No expiry'}
                                </td>
                                <td>
                                  <span
                                    className={`eco-pill ${
                                      tok.revoked ? 'eco-pill--crimson' : 'eco-pill--emerald'
                                    }`}
                                  >
                                    {tok.revoked ? 'REVOKED' : 'ACTIVE'}
                                  </span>
                                </td>
                              </tr>
                            ))}
                          </tbody>
                        </table>
                      </div>
                    ) : (
                      <p className="ep-empty-note">
                        No scoped API tokens provisioned yet (local workstation operator mode).
                      </p>
                    )}
                  </>
                ) : (
                  <p className="ep-empty-note">
                    {rbacLoading ? 'Loading Team RBAC status…' : 'RBAC status unavailable.'}
                  </p>
                )}
              </section>

              {/* Section C: Cloud Overflow Fleet */}
              <section className="drawer-card eco-card">
                <div className="drawer-card-header">
                  <div>
                    <h3 className="drawer-section-heading">Cloud Overflow Fleet</h3>
                    <p className="drawer-subtitle">
                      Local-first burst spillover pools with identical enclave &amp; takeover
                      contracts
                    </p>
                  </div>
                  <div className="eco-controls-inline">
                    {fleetSnapshot && (
                      <span className="eco-pill eco-pill--azure">
                        {formatOverflowMode(fleetSnapshot.overflow_mode)}
                      </span>
                    )}
                    <button
                      type="button"
                      className="btn btn--xs"
                      disabled={fleetLoading}
                      onClick={() => {
                        void loadFleetSnapshot();
                      }}
                    >
                      {fleetLoading ? 'Refreshing…' : 'Refresh Fleet'}
                    </button>
                  </div>
                </div>

                {fleetError && (
                  <div className="ep-action-error" role="alert">
                    {fleetError}
                  </div>
                )}

                {fleetSnapshot ? (
                  <>
                    <div className="eco-summary-grid">
                      <div className="eco-metric-tile">
                        <span className="eco-metric-label">Overflow Policy</span>
                        <span className="eco-metric-value eco-text-azure">
                          {formatOverflowMode(fleetSnapshot.overflow_mode)}
                        </span>
                      </div>
                      <div className="eco-metric-tile">
                        <span className="eco-metric-label">Healthy Nodes</span>
                        <span className="eco-metric-value eco-text-jade">
                          {fleetSnapshot.healthy_nodes} / {fleetSnapshot.total_nodes}
                        </span>
                      </div>
                      <div className="eco-metric-tile">
                        <span className="eco-metric-label">Aggregate Fleet RAM</span>
                        <span className="eco-metric-value">
                          {fleetSnapshot.used_ram_mb} / {fleetSnapshot.total_ram_mb} MiB
                        </span>
                        <span className="eco-sub-mono">{fleetSummary.ramPct.toFixed(1)}% used</span>
                      </div>
                      <div className="eco-metric-tile">
                        <span className="eco-metric-label">Active Cloud Hands</span>
                        <span className="eco-metric-value">
                          {fleetSnapshot.total_active_hands} / {fleetSummary.totalMaxHands}
                        </span>
                        <span className="eco-sub-mono">
                          {fleetSummary.handPct.toFixed(1)}% capacity
                        </span>
                      </div>
                    </div>

                    {fleetSnapshot.nodes.length > 0 ? (
                      <div className="eco-fleet-grid">
                        {fleetSnapshot.nodes.map((node) => {
                          const nodeRamPct =
                            node.total_ram_mb > 0
                              ? (node.used_ram_mb / node.total_ram_mb) * 100
                              : 0;
                          const nodeHandPct =
                            node.max_hands > 0 ? (node.active_hands / node.max_hands) * 100 : 0;
                          const labelEntries = Object.entries(node.labels);

                          return (
                            <article key={node.node_id} className="eco-fleet-node">
                              <div className="eco-fleet-node-top">
                                <div className="eco-inline-group">
                                  <code className="eco-engine-id">{node.node_id}</code>
                                  <span className="eco-pill eco-pill--muted">{node.region}</span>
                                </div>
                                <span className={`eco-pill ${fleetHealthClass(node.health)}`}>
                                  {node.health.toUpperCase()}
                                </span>
                              </div>

                              <div className="eco-fleet-node-endpoint" title={node.endpoint_url}>
                                <span>{node.endpoint_url}</span>
                                <span title={node.last_heartbeat_at}>
                                  hb {formatShortTimestamp(node.last_heartbeat_at)}
                                </span>
                              </div>

                              <div className="eco-bar-group">
                                <div className="eco-bar-meta">
                                  <span>RAM</span>
                                  <span>
                                    {node.used_ram_mb} / {node.total_ram_mb} MiB (
                                    {nodeRamPct.toFixed(0)}%)
                                  </span>
                                </div>
                                <div
                                  className="eco-bar-track"
                                  role="progressbar"
                                  aria-label={`${node.node_id} RAM usage`}
                                  aria-valuenow={Math.round(nodeRamPct)}
                                  aria-valuemin={0}
                                  aria-valuemax={100}
                                >
                                  <div
                                    className={`eco-bar-fill ${pressureFillClass(nodeRamPct)}`}
                                    style={{ width: `${clampPct(nodeRamPct)}%` }}
                                  />
                                </div>
                              </div>

                              <div className="eco-bar-group">
                                <div className="eco-bar-meta">
                                  <span>Hands</span>
                                  <span>
                                    {node.active_hands} / {node.max_hands} (
                                    {nodeHandPct.toFixed(0)}%)
                                  </span>
                                </div>
                                <div
                                  className="eco-bar-track"
                                  role="progressbar"
                                  aria-label={`${node.node_id} Hand capacity`}
                                  aria-valuenow={Math.round(nodeHandPct)}
                                  aria-valuemin={0}
                                  aria-valuemax={100}
                                >
                                  <div
                                    className={`eco-bar-fill ${pressureFillClass(nodeHandPct)}`}
                                    style={{ width: `${clampPct(nodeHandPct)}%` }}
                                  />
                                </div>
                              </div>

                              <div className="eco-chip-wrap">
                                {node.supported_engines.map((engine) => (
                                  <span key={engine} className="eco-pill eco-pill--azure">
                                    {engine}
                                  </span>
                                ))}
                                {labelEntries.map(([k, v]) => (
                                  <span key={k} className="eco-pill eco-pill--muted">
                                    {k}={v}
                                  </span>
                                ))}
                              </div>
                            </article>
                          );
                        })}
                      </div>
                    ) : (
                      <p className="ep-empty-note">
                        No remote cloud overflow nodes registered yet.
                      </p>
                    )}
                  </>
                ) : (
                  <p className="ep-empty-note">
                    {fleetLoading ? 'Loading fleet telemetry…' : 'Fleet telemetry unavailable.'}
                  </p>
                )}

                {/* Compact Register Fleet Node Form */}
                <form
                  className="eco-subpanel eco-form"
                  onSubmit={(event) => void handleRegisterFleetNode(event)}
                >
                  <span className="eco-sub-heading">Register Fleet Node</span>
                  <div className="eco-fleet-form-grid">
                    <div className="eco-field-group">
                      <label htmlFor="eco-fleet-node-id" className="eco-field-label">
                        Node ID
                      </label>
                      <input
                        id="eco-fleet-node-id"
                        type="text"
                        className="eco-input"
                        value={nodeIdDraft}
                        onChange={(event) => setNodeIdDraft(event.target.value)}
                        placeholder="cloud-edge-04"
                        disabled={fleetFormBusy}
                      />
                    </div>
                    <div className="eco-field-group">
                      <label htmlFor="eco-fleet-region" className="eco-field-label">
                        Region
                      </label>
                      <input
                        id="eco-fleet-region"
                        type="text"
                        className="eco-input"
                        value={nodeRegionDraft}
                        onChange={(event) => setNodeRegionDraft(event.target.value)}
                        placeholder="us-east-1"
                        disabled={fleetFormBusy}
                      />
                    </div>
                    <div className="eco-field-group eco-fleet-form-endpoint">
                      <label htmlFor="eco-fleet-endpoint" className="eco-field-label">
                        Endpoint URL
                      </label>
                      <input
                        id="eco-fleet-endpoint"
                        type="text"
                        className="eco-input"
                        value={nodeEndpointDraft}
                        onChange={(event) => setNodeEndpointDraft(event.target.value)}
                        placeholder="https://edge-04.fleet.sahasra.local"
                        disabled={fleetFormBusy}
                      />
                    </div>
                    <div className="eco-field-group">
                      <label htmlFor="eco-fleet-ram" className="eco-field-label">
                        Total RAM (MiB)
                      </label>
                      <input
                        id="eco-fleet-ram"
                        type="number"
                        min={512}
                        step={512}
                        className="eco-input"
                        value={nodeRamDraft}
                        onChange={(event) => setNodeRamDraft(event.target.value)}
                        disabled={fleetFormBusy}
                      />
                    </div>
                    <div className="eco-field-group">
                      <label htmlFor="eco-fleet-hands" className="eco-field-label">
                        Max Hands
                      </label>
                      <input
                        id="eco-fleet-hands"
                        type="number"
                        min={1}
                        className="eco-input"
                        value={nodeMaxHandsDraft}
                        onChange={(event) => setNodeMaxHandsDraft(event.target.value)}
                        disabled={fleetFormBusy}
                      />
                    </div>
                  </div>

                  <div className="eco-form-actions">
                    <button
                      type="submit"
                      className="btn btn--xs btn--jade"
                      disabled={fleetFormBusy}
                    >
                      {fleetFormBusy ? 'Registering…' : '+ Register Fleet Node'}
                    </button>
                  </div>

                  {fleetFormMessage && (
                    <div
                      className={`validation-banner ${
                        fleetFormMessage.ok ? 'validation-banner--ok' : 'validation-banner--err'
                      }`}
                      role="status"
                      aria-live="polite"
                    >
                      {fleetFormMessage.text}
                    </div>
                  )}
                </form>
              </section>
            </div>
          )}

          {/* ============================================================== */}
          {/* Tab 5: Zero-Disruption OTA & Hot-Reload Config                  */}
          {/* ============================================================== */}
          {activeTab === 'updates_reload' && (
            <div
              id="eco-panel-updates_reload"
              role="tabpanel"
              aria-labelledby="eco-tab-updates_reload"
              className="eco-tab-panel"
            >
              {otaError && (
                <div className="validation-banner validation-banner--err" role="alert">
                  {otaError}
                </div>
              )}

              {/* Section 1: Zero-Disruption OTA Updater */}
              <section className="eco-card" aria-label="Zero-disruption OTA updater">
                <div className="eco-card-header">
                  <div>
                    <h3 className="eco-card-title">Zero-Disruption OTA Updater</h3>
                    <p className="eco-card-subtitle">
                      Background download with SHA-256 + Ed25519 signature verification, active-work
                      busy guard, and instant previous-binary rollback.
                    </p>
                  </div>
                  <div className="eco-inline-group">
                    <span className="eco-pill eco-pill--azure">
                      v{otaStatus?.current_version ?? '1.0.1'}
                    </span>
                    <span
                      className={`eco-pill ${otaStatePillClass(otaStatus?.state ?? 'idle')}`}
                    >
                      {(otaStatus?.state ?? 'idle').toUpperCase()}
                    </span>
                  </div>
                </div>

                {/* Channel Selector & Check Controls */}
                <div className="eco-subpanel">
                  <div className="ota-channel-row">
                    <div className="eco-field-group">
                      <span className="eco-field-label">Release Channel</span>
                      <div className="segmented" role="group" aria-label="OTA release channel">
                        {OTA_CHANNELS.map((ch) => (
                          <button
                            key={ch}
                            type="button"
                            className={`segmented-btn ${
                              otaChannel === ch ? 'segmented-btn--active' : ''
                            }`}
                            onClick={() => setOtaChannel(ch)}
                            aria-pressed={otaChannel === ch}
                            disabled={otaActionBusy !== null}
                          >
                            {ch}
                          </button>
                        ))}
                      </div>
                    </div>

                    <div className="eco-field-group ota-manifest-field">
                      <label htmlFor="ota-manifest-url" className="eco-field-label">
                        Optional Manifest URL Override
                      </label>
                      <input
                        id="ota-manifest-url"
                        type="text"
                        className="eco-input"
                        value={otaManifestUrl}
                        onChange={(e) => setOtaManifestUrl(e.target.value)}
                        placeholder="Default signed release channel manifest"
                        disabled={otaActionBusy !== null}
                      />
                    </div>
                  </div>

                  <div className="eco-form-actions">
                    <button
                      type="button"
                      className="btn btn--xs btn--jade"
                      onClick={() => void handleOtaCheck()}
                      disabled={otaActionBusy !== null || otaLoading}
                    >
                      {otaActionBusy === 'check' ? 'Checking…' : 'Check for Updates'}
                    </button>
                    <button
                      type="button"
                      className="btn btn--xs btn--gold"
                      onClick={() => void handleOtaStage()}
                      disabled={otaActionBusy !== null || otaLoading}
                    >
                      {otaActionBusy === 'stage' ? 'Staging in Background…' : 'Background Stage'}
                    </button>
                    {otaStatus?.last_checked_at && (
                      <span className="eco-meta-label">
                        Last checked {formatShortTimestamp(otaStatus.last_checked_at)}
                      </span>
                    )}
                  </div>

                  {otaStatus?.available_version && (
                    <div className="ota-release-banner">
                      <div className="eco-inline-group">
                        <span className="eco-pill eco-pill--jade">
                          UPDATE AVAILABLE · v{otaStatus.available_version}
                        </span>
                        <span className="eco-meta-label">Channel: {otaStatus.channel}</span>
                      </div>
                      {otaCheckResult?.release_notes && (
                        <p className="eco-result-summary">{otaCheckResult.release_notes}</p>
                      )}
                    </div>
                  )}
                </div>

                {/* Staged Artifact Verification (SHA-256 & Ed25519) */}
                {(otaStatus?.staged_version || otaStageResult) && (
                  <div className="eco-subpanel ota-staged-box">
                    <div className="eco-result-header">
                      <div className="eco-inline-group">
                        <span className="eco-sub-heading">Staged Binary Artifact</span>
                        <span className="eco-pill eco-pill--emerald">
                          v{otaStatus?.staged_version ?? otaStageResult?.staged_version}
                        </span>
                      </div>
                      <div className="eco-inline-group">
                        <span
                          className={`eco-pill ${
                            (otaStatus?.signature_verified ?? otaStageResult?.signature_verified)
                              ? 'eco-pill--emerald'
                              : 'eco-pill--gold'
                          }`}
                        >
                          {(otaStatus?.signature_verified ?? otaStageResult?.signature_verified)
                            ? 'Ed25519 SIGNATURE VERIFIED'
                            : 'Ed25519 UNVERIFIED'}
                        </span>
                      </div>
                    </div>

                    <div className="eco-hash-row">
                      <span className="eco-meta-label">SHA-256:</span>
                      <button
                        type="button"
                        className="eco-hash-badge"
                        onClick={() =>
                          void copyText(
                            otaStatus?.staged_sha256 ?? otaStageResult?.staged_sha256 ?? '',
                            'SHA-256 digest'
                          )
                        }
                        title="Click to copy full SHA-256 checksum"
                      >
                        {truncateHash(
                          otaStatus?.staged_sha256 ?? otaStageResult?.staged_sha256 ?? null
                        )}
                      </button>
                      {(otaStatus?.staged_path ?? otaStageResult?.staged_path) && (
                        <code className="eco-preflight-id">
                          {otaStatus?.staged_path ?? otaStageResult?.staged_path}
                        </code>
                      )}
                    </div>
                    {otaStageResult?.message && (
                      <p className="eco-result-summary">{otaStageResult.message}</p>
                    )}
                  </div>
                )}

                {/* Active Work Busy Guard */}
                <div
                  className={`ota-busy-guard ${
                    (otaStatus?.busy_sessions ?? 0) > 0
                      ? 'ota-busy-guard--active'
                      : 'ota-busy-guard--idle'
                  }`}
                >
                  <div className="eco-result-header">
                    <div className="eco-inline-group">
                      <span className="eco-sub-heading">Active Work Busy Guard</span>
                      <span
                        className={`eco-pill ${
                          (otaStatus?.busy_sessions ?? 0) > 0
                            ? 'eco-pill--gold'
                            : 'eco-pill--emerald'
                        }`}
                      >
                        {otaStatus?.busy_sessions ?? 0} BUSY SESSION(S)
                      </span>
                      {otaStatus?.deferred_apply && (
                        <span className="eco-pill eco-pill--violet">DEFERRED UNTIL IDLE</span>
                      )}
                    </div>
                  </div>
                  <p className="eco-result-summary">
                    {(otaStatus?.busy_sessions ?? 0) > 0
                      ? (otaStatus?.busy_reason ??
                        'Active Hands, Focus Takeover, or Watch tasks are running. "Apply on Idle" defers binary swap until all sessions settle.')
                      : 'No busy sessions blocking swap. Safe to apply staged update immediately with seamless Desk auto-reconnect.'}
                  </p>

                  <div className="eco-form-actions">
                    <button
                      type="button"
                      className="btn btn--xs btn--jade"
                      onClick={() => void handleOtaApply('apply_idle')}
                      disabled={otaActionBusy !== null}
                      title="Defers hot-swap automatically if active sessions or Takeover are in progress"
                    >
                      {otaActionBusy === 'apply_idle' ? 'Applying…' : 'Apply on Idle'}
                    </button>
                    <button
                      type="button"
                      className="btn btn--xs"
                      onClick={() => void handleOtaApply('apply_dry')}
                      disabled={otaActionBusy !== null}
                    >
                      {otaActionBusy === 'apply_dry' ? 'Checking…' : 'Dry Run'}
                    </button>
                    <button
                      type="button"
                      className="btn btn--xs btn--danger-subtle"
                      onClick={() => void handleOtaApply('apply_force')}
                      disabled={otaActionBusy !== null}
                      title="Bypass Active Work Busy Guard and swap immediately (Desk reconnects automatically)"
                    >
                      {otaActionBusy === 'apply_force' ? 'Force Swapping…' : 'Force Apply'}
                    </button>
                    <button
                      type="button"
                      className="btn btn--xs"
                      onClick={() => void handleOtaRollback()}
                      disabled={otaActionBusy !== null || !otaStatus?.rollback_available}
                      title={
                        otaStatus?.previous_binary_path
                          ? `Restore ${otaStatus.previous_binary_path}`
                          : 'No previous binary backup available'
                      }
                    >
                      {otaActionBusy === 'rollback'
                        ? 'Rolling Back…'
                        : 'Rollback Previous Binary'}
                    </button>
                  </div>

                  {otaStatus?.previous_binary_path && (
                    <div className="eco-hash-row">
                      <span className="eco-meta-label">Rollback backup:</span>
                      <code className="eco-preflight-id">{otaStatus.previous_binary_path}</code>
                    </div>
                  )}

                  {otaApplyResult && (
                    <div
                      className={`validation-banner ${
                        otaApplyResult.deferred ? 'validation-banner--warn' : 'validation-banner--ok'
                      }`}
                      role="status"
                    >
                      {otaApplyResult.message}
                    </div>
                  )}

                  {otaRollbackResult && (
                    <div className="validation-banner validation-banner--ok" role="status">
                      {otaRollbackResult.message}
                    </div>
                  )}

                  {otaStatus?.last_error && (
                    <div className="validation-banner validation-banner--err" role="alert">
                      OTA Error: {otaStatus.last_error}
                    </div>
                  )}
                </div>

                {/* Last Hot-Upgrade Recovery Banner / Card */}
                {otaStatus?.last_recovery && (
                  <div className="eco-subpanel ota-recovery-card" role="status">
                    <div className="eco-result-header">
                      <div className="eco-inline-group">
                        <span className="eco-sub-heading">Last Hot-Upgrade Recovery</span>
                        <span
                          className={`eco-pill ${
                            otaStatus.last_recovery.recovered &&
                            otaStatus.last_recovery.hands_failed === 0
                              ? 'eco-pill--emerald'
                              : 'eco-pill--gold'
                          }`}
                        >
                          {otaStatus.last_recovery.recovered ? 'RECOVERED' : 'PARTIAL RECOVERY'}
                        </span>
                        <span className="eco-pill eco-pill--azure">
                          v{otaStatus.last_recovery.from_version} → v
                          {otaStatus.last_recovery.to_version}
                        </span>
                      </div>
                      {otaStatus.last_recovery.recovered_at && (
                        <span className="eco-meta-label">
                          Recovered {formatShortTimestamp(otaStatus.last_recovery.recovered_at)}
                        </span>
                      )}
                    </div>
                    <div className="eco-chip-wrap">
                      <span className="eco-pill eco-pill--jade">
                        {otaStatus.last_recovery.hands_restored} Hands Restored
                      </span>
                      <span className="eco-pill eco-pill--jade">
                        {otaStatus.last_recovery.schedules_restored} Schedules Restored
                      </span>
                      {otaStatus.last_recovery.hands_failed > 0 && (
                        <span className="eco-pill eco-pill--crimson">
                          {otaStatus.last_recovery.hands_failed} Hands Failed
                        </span>
                      )}
                    </div>
                  </div>
                )}

                {/* Auto-OTA Background Policy Controls */}
                <form
                  className="eco-subpanel eco-form ota-policy-card"
                  onSubmit={(event) => void handleSaveOtaPolicy(event)}
                  aria-label="Auto-OTA background policy"
                >
                  <div className="eco-result-header">
                    <div>
                      <span className="eco-sub-heading">Auto-OTA Background Policy</span>
                      <p className="eco-card-subtitle">
                        Configure unattended background update checks, silent staging, idle-only
                        apply deferral, and fail-closed Ed25519 signature enforcement.
                      </p>
                    </div>
                    <span
                      className={`eco-pill ${
                        otaPolicy.enabled ? 'eco-pill--emerald' : 'eco-pill--muted'
                      }`}
                    >
                      {otaPolicy.enabled ? 'AUTO-CHECK ON' : 'AUTO-CHECK OFF'}
                    </span>
                  </div>

                  <div className="ota-policy-toggles">
                    <label className="eco-inline-check">
                      <input
                        type="checkbox"
                        checked={otaPolicy.enabled}
                        onChange={(e) =>
                          setOtaPolicy((prev) => ({ ...prev, enabled: e.target.checked }))
                        }
                        disabled={otaActionBusy !== null}
                      />
                      <span>Background Auto-Check</span>
                    </label>
                    <label className="eco-inline-check">
                      <input
                        type="checkbox"
                        checked={otaPolicy.auto_stage}
                        onChange={(e) =>
                          setOtaPolicy((prev) => ({ ...prev, auto_stage: e.target.checked }))
                        }
                        disabled={otaActionBusy !== null}
                      />
                      <span>Silent Background Stage</span>
                    </label>
                    <label className="eco-inline-check">
                      <input
                        type="checkbox"
                        checked={otaPolicy.auto_apply_when_idle}
                        onChange={(e) =>
                          setOtaPolicy((prev) => ({
                            ...prev,
                            auto_apply_when_idle: e.target.checked,
                          }))
                        }
                        disabled={otaActionBusy !== null}
                      />
                      <span>Auto-Apply Only When Idle</span>
                    </label>
                    <label className="eco-inline-check">
                      <input
                        type="checkbox"
                        checked={otaPolicy.require_ed25519_signature}
                        onChange={(e) =>
                          setOtaPolicy((prev) => ({
                            ...prev,
                            require_ed25519_signature: e.target.checked,
                          }))
                        }
                        disabled={otaActionBusy !== null}
                      />
                      <span>Require Ed25519 Signature</span>
                    </label>
                  </div>

                  <div className="ota-policy-footer">
                    <div className="eco-field-group ota-interval-field">
                      <label htmlFor="ota-check-interval" className="eco-field-label">
                        Check Interval
                      </label>
                      <select
                        id="ota-check-interval"
                        className="eco-select"
                        value={String(otaPolicy.check_interval_secs)}
                        onChange={(e) =>
                          setOtaPolicy((prev) => ({
                            ...prev,
                            check_interval_secs: Number(e.target.value) || 3600,
                          }))
                        }
                        disabled={otaActionBusy !== null}
                      >
                        {!OTA_CHECK_INTERVAL_OPTIONS.some(
                          (opt) => opt.secs === otaPolicy.check_interval_secs
                        ) && (
                          <option value={String(otaPolicy.check_interval_secs)}>
                            Custom ({otaPolicy.check_interval_secs}s)
                          </option>
                        )}
                        {OTA_CHECK_INTERVAL_OPTIONS.map((opt) => (
                          <option key={opt.secs} value={String(opt.secs)}>
                            {opt.label}
                          </option>
                        ))}
                      </select>
                    </div>

                    <button
                      type="submit"
                      className="btn btn--xs btn--jade"
                      disabled={otaActionBusy !== null}
                    >
                      {otaActionBusy === 'policy_save' ? 'Saving Policy…' : 'Save Auto-OTA Policy'}
                    </button>
                  </div>

                  {otaPolicyNotice && (
                    <div className="validation-banner validation-banner--ok" role="status">
                      {otaPolicyNotice}
                    </div>
                  )}
                </form>
              </section>

              {/* Section 2: Zero-Downtime Hot-Reload Config & Scripts */}
              <section className="eco-card" aria-label="Zero-downtime config and scripts hot-reload">
                <div className="eco-card-header">
                  <div>
                    <h3 className="eco-card-title">
                      Hot-Reload Config &amp; Scripts (Zero Downtime)
                    </h3>
                    <p className="eco-card-subtitle">
                      Reload <code>config.toml</code>, Enclave policies, and hot-reloadable{' '}
                      <code>~/.sahasra/scripts/</code> live without restarting{' '}
                      <code>sahasrad</code> or dropping any active Browser / CLI Hands.
                    </p>
                  </div>
                  <div className="eco-inline-group">
                    <span className="eco-pill eco-pill--jade">
                      HOT RELOADS: {otaStatus?.hot_reloads_count ?? 0}
                    </span>
                    <span className="eco-pill eco-pill--emerald">
                      PRESERVED HANDS: {lastConfigReload?.preserved_hands ?? activeHandsCount}
                    </span>
                    {lastConfigReload?.scripts_loaded !== undefined && (
                      <span className="eco-pill eco-pill--azure">
                        SCRIPTS LOADED: {lastConfigReload.scripts_loaded}
                      </span>
                    )}
                  </div>
                </div>

                <form
                  className="eco-subpanel eco-form"
                  onSubmit={(event) => void handleReloadSystemConfig(event)}
                >
                  <div className="eco-kv-grid">
                    <div className="eco-field-group">
                      <label htmlFor="ota-config-path" className="eco-field-label">
                        Optional Config Path Override
                      </label>
                      <input
                        id="ota-config-path"
                        type="text"
                        className="eco-input"
                        value={reloadConfigPath}
                        onChange={(e) => setReloadConfigPath(e.target.value)}
                        placeholder="~/.sahasra/config.toml (default)"
                        disabled={otaActionBusy !== null}
                      />
                    </div>
                    <div className="eco-field-group">
                      <label htmlFor="ota-enclaves-dir" className="eco-field-label">
                        Optional Enclaves Directory Override
                      </label>
                      <input
                        id="ota-enclaves-dir"
                        type="text"
                        className="eco-input"
                        value={reloadEnclavesDir}
                        onChange={(e) => setReloadEnclavesDir(e.target.value)}
                        placeholder="~/.sahasra/enclaves (default)"
                        disabled={otaActionBusy !== null}
                      />
                    </div>
                  </div>

                  <div className="eco-form-actions">
                    <button
                      type="submit"
                      className="btn btn--xs btn--gold"
                      disabled={otaActionBusy !== null}
                    >
                      {otaActionBusy === 'reload'
                        ? 'Hot-Reloading Config & Scripts…'
                        : 'Hot-Reload Config & Scripts (Zero Downtime)'}
                    </button>
                  </div>
                </form>

                {lastConfigReload && (
                  <div className="eco-result-box" role="status">
                    <div className="eco-result-header">
                      <div className="eco-inline-group">
                        <span className="eco-pill eco-pill--emerald">ZERO DOWNTIME</span>
                        <span className="eco-pill eco-pill--jade">
                          Reload #{lastConfigReload.hot_reloads_count}
                        </span>
                        <span className="eco-pill eco-pill--azure">
                          {lastConfigReload.preserved_hands} Hands preserved
                        </span>
                        <span className="eco-pill eco-pill--muted">
                          {lastConfigReload.enclaves_reloaded} Enclaves reloaded
                        </span>
                        {lastConfigReload.scripts_loaded !== undefined && (
                          <span className="eco-pill eco-pill--emerald">
                            {lastConfigReload.scripts_loaded} Scripts loaded
                          </span>
                        )}
                      </div>
                      <span className="eco-meta-label">
                        {formatShortTimestamp(lastConfigReload.reloaded_at)}
                      </span>
                    </div>
                    <p className="eco-result-summary">{lastConfigReload.message}</p>
                    {lastConfigReload.changed_keys.length > 0 && (
                      <div className="eco-chip-wrap">
                        {lastConfigReload.changed_keys.map((key) => (
                          <span key={key} className="eco-perm-chip">
                            {key}
                          </span>
                        ))}
                      </div>
                    )}
                  </div>
                )}
              </section>
            </div>
          )}
        </div>
      </aside>
    </div>
  );
}
