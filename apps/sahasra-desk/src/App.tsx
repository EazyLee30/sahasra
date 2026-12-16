import { useCallback, useEffect, useMemo, useRef, useState } from 'react';
import { CommercialDrawer } from './components/CommercialDrawer';
import { DagWorkflowDrawer } from './components/DagWorkflowDrawer';
import { EcosystemDrawer, type EcosystemTabId } from './components/EcosystemDrawer';
import { EngineProxyDrawer } from './components/EngineProxyDrawer';
import { EventTimeline } from './components/EventTimeline';
import { HandDetailsModal, NewHandModal } from './components/HandControls';
import { HeaderBar } from './components/HeaderBar';
import { MultiCursorBar } from './components/MultiCursorBar';
import { ScriptStudioDrawer } from './components/ScriptStudioDrawer';
import { SwarmGrid, type HandFilter } from './components/SwarmGrid';
import { SwarmLauncherModal } from './components/SwarmLauncherModal';
import { TakeoverModal } from './components/TakeoverModal';
import { WatchOrderDrawer } from './components/WatchOrderDrawer';
import {
  buildLicenseStatus,
  computeDemoHealth,
  INITIAL_DEMO_AUDIT_RECORDS,
  INITIAL_DEMO_DAG_RUNS,
  INITIAL_DEMO_ENCLAVE_PROXIES,
  INITIAL_DEMO_EVENTS,
  INITIAL_DEMO_HANDS,
  INITIAL_DEMO_MULTI_CURSOR_GROUP,
  INITIAL_DEMO_OTA_STATUS,
  INITIAL_DEMO_SCHEDULES,
  INITIAL_DEMO_SCRIPTS,
  INITIAL_DEMO_SWARM_RUN,
  scriptRecordToSummary,
} from './data/demo-fixtures';
import {
  buildDefaultDeskDagNodes,
  createDaemonClient,
  daemonEventToDto,
  defaultDaemonConfig,
  extractErrorMessage,
  isTauriRuntime,
  type DaemonClientConfig,
  type DaemonControlClient,
} from './lib/daemon-client';
import type {
  AuditRecordDto,
  CompleteScheduleRequestDto,
  ConnectionMode,
  CreateScheduleRequestDto,
  CreateHandRequestDto,
  HandNavigationRequest,
  HandSnapshot,
  DaemonConnectionState,
  DaemonEventDto,
  DagRunSummaryDto,
  DataSourceMode,
  Edition,
  EnclaveProxyStatusDto,
  GridLayout,
  HandSummary,
  HealthResponse,
  HumanInputRequestDto,
  HumanInputResponseDto,
  LicenseStatusResponse,
  LicenseVerifyResponseDto,
  MigrationReportDto,
  MultiCursorActionKind,
  MultiCursorDispatchResult,
  MultiCursorGroupDto,
  OtaStatusResponseDto,
  RamGovernorEnforceResponseDto,
  RamGovernorStatusDto,
  ScheduleTaskSummaryDto,
  ScreencastSubscribeOptions,
  ScreencastWireFrameDto,
  ScreenshotResponse,
  ScriptRunResultDto,
  ScriptSummaryDto,
  SwarmRunDto,
  SwarmRunRequestDto,
} from './types/control-plane';

const LAYOUT_CAPACITY: Record<GridLayout, number> = {
  '2x2': 4,
  '3x2': 6,
  '3x3': 9,
};

const LAYOUT_SEQUENCE: readonly GridLayout[] = ['2x2', '3x2', '3x3'];

const DEFAULT_ENCLAVES: readonly string[] = ['research', 'work', 'staging', 'default'];

function collectTrackedEnclaves(handList: HandSummary[]): string[] {
  const seen = new Set<string>();
  const enclaves: string[] = [];
  for (const name of DEFAULT_ENCLAVES) {
    seen.add(name);
    enclaves.push(name);
  }
  for (const hand of handList) {
    const cleaned = hand.enclave.trim();
    if (cleaned.length > 0 && !seen.has(cleaned)) {
      seen.add(cleaned);
      enclaves.push(cleaned);
    }
  }
  return enclaves;
}

function isEditableElement(target: EventTarget | null): boolean {
  if (!(target instanceof HTMLElement)) {
    return false;
  }
  const tag = target.tagName;
  return tag === 'INPUT' || tag === 'TEXTAREA' || tag === 'SELECT' || target.isContentEditable;
}

export function App() {
  const initialLiveConfigured =
    Boolean(import.meta.env.VITE_SAHASRA_DAEMON_URL?.trim()) || isTauriRuntime();

  const [daemonClient] = useState<DaemonControlClient>(() => {
    const client = createDaemonClient();
    client.setDataSource(initialLiveConfigured);
    return client;
  });
  const [dataSourceMode, setDataSourceMode] = useState<DataSourceMode>(
    initialLiveConfigured ? 'live' : 'demo'
  );
  const [daemonConfig, setDaemonConfig] = useState<DaemonClientConfig>(() =>
    defaultDaemonConfig()
  );
  const [connectionMode, setConnectionMode] = useState<ConnectionMode>(daemonClient.connectionMode);
  const [connectionState, setConnectionState] = useState<DaemonConnectionState>(
    initialLiveConfigured ? 'reconnecting' : 'demo'
  );
  const [liveError, setLiveError] = useState<string | null>(null);

  const [hands, setHands] = useState<HandSummary[]>(initialLiveConfigured ? [] : INITIAL_DEMO_HANDS);
  const [liveHealth, setLiveHealth] = useState<HealthResponse | null>(null);
  const [activeSwarmRun, setActiveSwarmRun] = useState<SwarmRunDto | null>(initialLiveConfigured ? null : INITIAL_DEMO_SWARM_RUN);
  const [auditRecords, setAuditRecords] = useState<AuditRecordDto[]>(initialLiveConfigured ? [] : INITIAL_DEMO_AUDIT_RECORDS);
  const [events, setEvents] = useState<DaemonEventDto[]>(() =>
    initialLiveConfigured ? [] : INITIAL_DEMO_EVENTS.map(daemonEventToDto).reverse()
  );

  const [licenseStatus, setLicenseStatus] = useState<LicenseStatusResponse>(() =>
    buildLicenseStatus('community')
  );
  const [multiCursorGroup, setMultiCursorGroup] = useState<MultiCursorGroupDto>(
    INITIAL_DEMO_MULTI_CURSOR_GROUP
  );
  const [multiCursorOpen, setMultiCursorOpen] = useState(false);
  const [lastMultiCursorResult, setLastMultiCursorResult] =
    useState<MultiCursorDispatchResult | null>(null);

  const [commercialDrawerOpen, setCommercialDrawerOpen] = useState(false);
  const [eventTimelineOpen, setEventTimelineOpen] = useState(false);
  const [swarmLauncherOpen, setSwarmLauncherOpen] = useState(false);

  const [dagRuns, setDagRuns] = useState<DagRunSummaryDto[]>(initialLiveConfigured ? [] : INITIAL_DEMO_DAG_RUNS);
  const [enclaveProxies, setEnclaveProxies] = useState<EnclaveProxyStatusDto[]>(() =>
    initialLiveConfigured ? [] : Object.values(INITIAL_DEMO_ENCLAVE_PROXIES)
  );
  const [latestMigration, setLatestMigration] = useState<MigrationReportDto | null>(null);
  const [governorStatus, setGovernorStatus] = useState<RamGovernorStatusDto | null>(null);
  const [lastGovernorEnforce, setLastGovernorEnforce] =
    useState<RamGovernorEnforceResponseDto | null>(null);
  const [governorBusy, setGovernorBusy] = useState(false);
  const [dagDrawerOpen, setDagDrawerOpen] = useState(false);
  const [engineProxyDrawerOpen, setEngineProxyDrawerOpen] = useState(false);
  const [ecosystemDrawerOpen, setEcosystemDrawerOpen] = useState(false);
  const [ecosystemInitialTab, setEcosystemInitialTab] = useState<EcosystemTabId>('engines');
  const [watchOrderDrawerOpen, setWatchOrderDrawerOpen] = useState(false);
  const [scriptStudioDrawerOpen, setScriptStudioDrawerOpen] = useState(false);
  const [schedules, setSchedules] = useState<ScheduleTaskSummaryDto[]>(() => [
    ...(initialLiveConfigured ? [] : INITIAL_DEMO_SCHEDULES),
  ]);
  const [scripts, setScripts] = useState<ScriptSummaryDto[]>(() =>
    initialLiveConfigured ? [] : INITIAL_DEMO_SCRIPTS.map(script => scriptRecordToSummary(script))
  );
  const [watchBusy, setWatchBusy] = useState(false);
  const [otaStatus, setOtaStatus] = useState<OtaStatusResponseDto | null>(initialLiveConfigured ? null : INITIAL_DEMO_OTA_STATUS);
  const [hotSwapReconnecting, setHotSwapReconnecting] = useState(false);
  const [hotSwapNotice, setHotSwapNotice] = useState<string | null>(null);
  const [dagBusy, setDagBusy] = useState(false);
  const [busyHandId, setBusyHandId] = useState<string | null>(null);
  const [busyEnclave, setBusyEnclave] = useState<string | null>(null);

  const [gridLayout, setGridLayout] = useState<GridLayout>('3x2');
  const [filter, setFilter] = useState<HandFilter>('all');
  const [page, setPage] = useState(0);
  const [selectedHandId, setSelectedHandId] = useState<string | null>(initialLiveConfigured ? null : 'h1');
  const [focusedTakeoverHandId, setFocusedTakeoverHandId] = useState<string | null>(null);
  const [allPaused, setAllPaused] = useState(false);

  const handsRef = useRef(hands);
  handsRef.current = hands;
  const editionRef = useRef(licenseStatus.edition);
  editionRef.current = licenseStatus.edition;
  const latestProbeRef = useRef(0);
  const handMutationRef = useRef(0);
  const handOperationBusyRef = useRef(false);
  const preferLiveRef = useRef(initialLiveConfigured);
  const [newHandOpen, setNewHandOpen] = useState(false);
  const [detailsHandId, setDetailsHandId] = useState<string | null>(null);
  const [handError, setHandError] = useState<string | null>(null);
  const lastKnownDaemonVersionRef = useRef<string | null>(null);
  const hotSwapGraceFailuresRef = useRef(0);
  const otaSwapExpectedRef = useRef(false);
  const hotSwapReconnectingRef = useRef(hotSwapReconnecting);
  hotSwapReconnectingRef.current = hotSwapReconnecting;

  // Subscribe to DaemonControlClient live event bus
  useEffect(() => {
    return daemonClient.subscribeEvents((event) => {
      setEvents((prev) => [event, ...prev.filter((item) => item.id !== event.id)].slice(0, 200));
    });
  }, [daemonClient]);

  // Connect live WebSocket event stream whenever operating over live HTTP loopback
  useEffect(() => {
    if (connectionMode !== 'live-http' || connectionState !== 'online') {
      return;
    }
    return daemonClient.connectEventStream();
  }, [daemonClient, connectionMode, connectionState, daemonConfig]);

  const handleDaemonConfigChange = useCallback(
    (nextConfig: DaemonClientConfig) => {
      if (handOperationBusyRef.current) return;
      latestProbeRef.current++;
      daemonClient.setConfig(nextConfig);
      daemonClient.setDataSource(true);
      setConnectionState('reconnecting');
      setLiveError(null);
      setHands([]);
      setActiveSwarmRun(null);
      setEvents([]);
      setAuditRecords([]);
      setFocusedTakeoverHandId(null);
      setDetailsHandId(null);
      setNewHandOpen(false);
      lastKnownDaemonVersionRef.current = null;
      setDaemonConfig(nextConfig);
    },
    [daemonClient]
  );

  const changeDataSource = (mode: DataSourceMode) => {
    const preferLive = mode === 'live';
    if (preferLive === preferLiveRef.current || handOperationBusyRef.current) return;
    preferLiveRef.current = preferLive;
    latestProbeRef.current++;
    daemonClient.setDataSource(preferLive);
    daemonClient.clearEvents();
    setDataSourceMode(mode);
    setConnectionMode(daemonClient.connectionMode);
    setConnectionState(preferLive ? 'reconnecting' : 'demo');
    setHands(preferLive ? [] : INITIAL_DEMO_HANDS);
    setEvents(preferLive ? [] : INITIAL_DEMO_EVENTS.map(daemonEventToDto).reverse());
    setAuditRecords(preferLive ? [] : INITIAL_DEMO_AUDIT_RECORDS);
    setActiveSwarmRun(preferLive ? null : INITIAL_DEMO_SWARM_RUN);
    setLicenseStatus(buildLicenseStatus('community'));
    setDagRuns(preferLive ? [] : INITIAL_DEMO_DAG_RUNS);
    setEnclaveProxies(preferLive ? [] : Object.values(INITIAL_DEMO_ENCLAVE_PROXIES));
    setSchedules(preferLive ? [] : [...INITIAL_DEMO_SCHEDULES]);
    setScripts(preferLive ? [] : INITIAL_DEMO_SCRIPTS.map(script => scriptRecordToSummary(script)));
    setOtaStatus(preferLive ? null : INITIAL_DEMO_OTA_STATUS);
    setLiveHealth(null);
    setGovernorStatus(null);
    setHandError(null);
    setLiveError(null);
    setAllPaused(false);
    setMultiCursorOpen(false);
    setFocusedTakeoverHandId(null);
    setDetailsHandId(null);
    setNewHandOpen(false);
    setSelectedHandId(null);
    setFilter('all');
    setPage(0);
    lastKnownDaemonVersionRef.current = null;
  };

  // Auto-dismiss subtle hot-swap confirmation pill after 8s
  useEffect(() => {
    if (!hotSwapNotice) {
      return;
    }
    const timer = window.setTimeout(() => setHotSwapNotice(null), 8000);
    return () => window.clearTimeout(timer);
  }, [hotSwapNotice]);

  const probeDaemon = useCallback(
    async (preferLive: boolean) => {
      if (preferLive !== preferLiveRef.current) return;
      const probeId = ++latestProbeRef.current;
      const mutationAtStart = handMutationRef.current;
      if (!preferLive) {
        otaSwapExpectedRef.current = false;
        hotSwapGraceFailuresRef.current = 0;
        setHotSwapReconnecting(false);
      }

      const snapshot = await daemonClient.fetchSnapshot(
        preferLive,
        handsRef.current,
        editionRef.current
      );

      if (probeId !== latestProbeRef.current) return;

      if (snapshot.daemonConnected) {
        const previousVersion = lastKnownDaemonVersionRef.current;
        const nextVersion = snapshot.health.daemon_version;
        const recoveredFromHotSwap =
          hotSwapReconnectingRef.current ||
          otaSwapExpectedRef.current ||
          (previousVersion !== null && previousVersion !== nextVersion);

        lastKnownDaemonVersionRef.current = nextVersion;
        hotSwapGraceFailuresRef.current = 0;
        otaSwapExpectedRef.current = false;
        setHotSwapReconnecting(false);

        setConnectionMode(snapshot.mode);
        setLiveHealth(snapshot.health);
        if (!handOperationBusyRef.current && mutationAtStart === handMutationRef.current) {
          setHands(prev => snapshot.hands.map(hand => {
            const previous = prev.find(item => item.hand_id === hand.hand_id);
            if (previous?.interaction_mode !== 'takeover' || hand.interaction_mode !== 'takeover') return hand;
            return { ...hand, takeover_token: previous.takeover_token, takeover_reason: previous.takeover_reason };
          }));
        }
        setLicenseStatus(snapshot.license);
        setAuditRecords(snapshot.auditRecords);
        setConnectionState('online');
        setLiveError(null);

        if (recoveredFromHotSwap) {
          const versionChanged = previousVersion !== null && previousVersion !== nextVersion;
          const noticeText = versionChanged
            ? `Hot-Swap complete · v${previousVersion} → v${nextVersion}`
            : `Daemon reconnected · v${nextVersion}`;
          setHotSwapNotice(noticeText);
          daemonClient.emitEvent({
            type: 'system.hotswap_reconnected',
            category: 'system',
            level: 'info',
            hand_id: null,
            summary: noticeText,
            payload: {
              previous_version: previousVersion,
              current_version: nextVersion,
              version_changed: versionChanged,
              transport: snapshot.mode,
            },
          });
        }
      } else if (preferLive) {
        if (otaSwapExpectedRef.current && !snapshot.authError && ++hotSwapGraceFailuresRef.current <= 8) {
          setConnectionState('reconnecting');
          setHotSwapReconnecting(true);
          return;
        }
        otaSwapExpectedRef.current = false;
        setHotSwapReconnecting(false);
        setConnectionMode(snapshot.mode);
        setLiveHealth(null);
        setHands([]);
        setAuditRecords([]);
        setFocusedTakeoverHandId(null);
        setDetailsHandId(null);
        setNewHandOpen(false);
        setConnectionState('offline');
        setLiveError(snapshot.authError ?? snapshot.fallbackReason);
        return;
      }

      const effectiveHands = snapshot.daemonConnected ? snapshot.hands : handsRef.current;
      const trackedEnclaves = collectTrackedEnclaves(effectiveHands);
      const [runsResult, proxiesResult, governorResult, schedulesResult, otaResult, scriptsResult] =
        await Promise.allSettled([
          daemonClient.listDagRuns(),
          daemonClient.listEnclaveProxyStatuses(trackedEnclaves),
          daemonClient.getGovernorStatus(effectiveHands),
          daemonClient.listSchedules(),
          daemonClient.getOtaStatus(),
          daemonClient.listScripts(),
        ]);
      if (probeId !== latestProbeRef.current) return;
      if (runsResult.status === 'fulfilled') {
        setDagRuns(runsResult.value);
      }
      if (proxiesResult.status === 'fulfilled') {
        setEnclaveProxies(proxiesResult.value);
      }
      if (governorResult.status === 'fulfilled') {
        setGovernorStatus(governorResult.value);
      }
      if (schedulesResult.status === 'fulfilled') {
        setSchedules(schedulesResult.value);
      }
      if (otaResult.status === 'fulfilled') {
        setOtaStatus(otaResult.value);
      }
      if (scriptsResult.status === 'fulfilled') {
        setScripts(scriptsResult.value);
      }
    },
    [daemonClient]
  );

  useEffect(() => {
    if (connectionMode !== 'demo-simulation') {
      return;
    }
    let cancelled = false;
    void daemonClient.getGovernorStatus(hands).then((status) => {
      if (!cancelled) {
        setGovernorStatus(status);
      }
    });
    return () => {
      cancelled = true;
    };
  }, [connectionMode, daemonClient, hands]);

  useEffect(() => {
    if (dataSourceMode === 'demo') {
      void probeDaemon(false);
      return;
    }

    const intervalMs = hotSwapReconnecting ? 1200 : 5000;
    let active = true;
    let timer: number;
    const poll = async () => {
      await probeDaemon(true);
      if (active) timer = window.setTimeout(poll, intervalMs);
    };
    timer = window.setTimeout(poll, hotSwapReconnecting ? intervalMs : 0);
    return () => {
      active = false;
      window.clearTimeout(timer);
    };
  }, [dataSourceMode, daemonConfig, hotSwapReconnecting, probeDaemon]);

  // Animate example cursor telemetry only in Demo.
  useEffect(() => {
    if (connectionMode !== 'demo-simulation' || allPaused || focusedTakeoverHandId) {
      return;
    }

    const timer = window.setInterval(() => {
      setHands((prev) =>
        prev.map((hand, idx) => {
          if (hand.state !== 'Running' || !hand.cursor) {
            return hand;
          }
          const t = Date.now() / 1000 + idx * 1.7;
          const nextX = Math.round(
            Math.max(180, Math.min(1060, hand.cursor.x + Math.sin(t) * 62))
          );
          const nextY = Math.round(
            Math.max(170, Math.min(560, hand.cursor.y + Math.cos(t * 0.85) * 38))
          );
          return {
            ...hand,
            cursor: {
              ...hand.cursor,
              x: nextX,
              y: nextY,
              updated_at: new Date().toISOString(),
            },
          };
        })
      );
    }, 2400);

    return () => window.clearInterval(timer);
  }, [connectionMode, allPaused, focusedTakeoverHandId]);

  const health: HealthResponse = useMemo(() => {
    if (connectionMode !== 'demo-simulation' && liveHealth) {
      return {
        ...liveHealth,
        edition: licenseStatus.edition,
      };
    }
    return computeDemoHealth(hands, licenseStatus.edition);
  }, [connectionMode, liveHealth, hands, licenseStatus.edition]);

  const filteredHands = useMemo(() => {
    return hands.filter((hand) => {
      if (filter === 'takeover') {
        return (
          hand.state === 'Paused' &&
          (hand.pause_reason === 'Takeover' || hand.pause_reason === 'Approval')
        );
      }
      if (filter === 'running') {
        return hand.state === 'Running';
      }
      if (filter === 'hibernated') {
        return hand.state === 'Hibernated';
      }
      return true;
    });
  }, [hands, filter]);

  const capacity = LAYOUT_CAPACITY[gridLayout];
  const totalPages = Math.max(1, Math.ceil(filteredHands.length / capacity));
  const safePage = Math.min(page, totalPages - 1);

  useEffect(() => {
    if (page !== safePage) {
      setPage(safePage);
    }
  }, [page, safePage]);

  const visibleHands = useMemo(() => {
    const start = safePage * capacity;
    return filteredHands.slice(start, start + capacity);
  }, [filteredHands, safePage, capacity]);

  const focusedTakeoverHand = useMemo(
    () => hands.find((h) => h.hand_id === focusedTakeoverHandId && h.state === 'Paused') ?? null,
    [hands, focusedTakeoverHandId]
  );

  useEffect(() => {
    if (detailsHandId && !hands.some(hand => hand.hand_id === detailsHandId)) {
      setDetailsHandId(null);
    }
    if (focusedTakeoverHandId && !focusedTakeoverHand) {
      setFocusedTakeoverHandId(null);
    }
  }, [hands, detailsHandId, focusedTakeoverHand, focusedTakeoverHandId]);

  const runningCount = useMemo(
    () => hands.filter((h) => h.state === 'Running').length,
    [hands]
  );
  const takeoverCount = useMemo(
    () =>
      hands.filter(
        (h) =>
          h.state === 'Paused' &&
          (h.pause_reason === 'Takeover' || h.pause_reason === 'Approval')
      ).length,
    [hands]
  );
  const hibernatedCount = useMemo(
    () => hands.filter((h) => h.state === 'Hibernated').length,
    [hands]
  );

  const pendingApprovalCount = useMemo(() => {
    let total = 0;
    for (const run of dagRuns) {
      total += run.nodes.filter((node) => node.status === 'waiting_approval').length;
    }
    return total;
  }, [dagRuns]);

  const activeProxyCount = useMemo(
    () => enclaveProxies.filter((proxy) => proxy.running).length,
    [enclaveProxies]
  );

  const watchActionCount = useMemo(
    () =>
      schedules.filter(
        (task) =>
          task.state === 'waiting_human_payment' || task.state === 'waiting_human_verification'
      ).length,
    [schedules]
  );

  const watchActiveCount = useMemo(
    () =>
      schedules.filter(
        (task) =>
          task.state !== 'completed' && task.state !== 'cancelled' && task.state !== 'failed'
      ).length,
    [schedules]
  );

  const otaUpdateAvailableVersion = useMemo(() => {
    if (!otaStatus) {
      return null;
    }
    const candidate = otaStatus.staged_version ?? otaStatus.available_version;
    if (!candidate || candidate === otaStatus.current_version) {
      return null;
    }
    return candidate;
  }, [otaStatus]);

  const trackedEnclaves = useMemo(() => collectTrackedEnclaves(hands), [hands]);

  const mergedEventCount = useMemo(() => {
    const ids = new Set<string>();
    for (const ev of events) {
      ids.add(ev.id);
    }
    for (const rec of auditRecords) {
      ids.add(`audit-${rec.id}`);
    }
    return ids.size;
  }, [events, auditRecords]);

  const latestEventSummary = useMemo(() => {
    const latest = events[0];
    if (latest) {
      return latest.summary;
    }
    const latestAudit = auditRecords[auditRecords.length - 1];
    if (latestAudit) {
      return `[${latestAudit.enclave}] ${latestAudit.actor} · ${latestAudit.action} → ${latestAudit.outcome}`;
    }
    return 'Waiting for control plane events…';
  }, [events, auditRecords]);

  const runHandOperation = useCallback(async <T,>(key: string, operation: () => Promise<T>) => {
    if (handOperationBusyRef.current) return;
    handOperationBusyRef.current = true;
    handMutationRef.current++;
    setBusyHandId(key);
    setHandError(null);
    try {
      return await operation();
    } catch (err) {
      setHandError(extractErrorMessage(err, 'Hand operation failed'));
    } finally {
      handMutationRef.current++;
      handOperationBusyRef.current = false;
      setBusyHandId(null);
    }
  }, []);

  const updateHand = useCallback((handId: string, details: Partial<HandSummary>) => {
    setHands(prev => prev.map(hand => hand.hand_id === handId ? { ...hand, ...details } : hand));
  }, []);

  const refreshHand = useCallback(async (handId: string) => {
    try {
      updateHand(handId, await daemonClient.getHand(handId));
    } catch (err) {
      setHandError('Operation succeeded. Could not refresh Hand details. ' + extractErrorMessage(err, ''));
    }
  }, [daemonClient, updateHand]);

  const handleCreateHand = async (request: CreateHandRequestDto) => {
    await runHandOperation('new-hand', async () => {
      const hand = await daemonClient.createHand(request);
      setHands(prev => [hand, ...prev.filter(item => item.hand_id !== hand.hand_id)]);
      setNewHandOpen(false);
      setSelectedHandId(hand.hand_id);
      setDetailsHandId(hand.hand_id);
      setFilter('all');
      setPage(0);
    });
  };

  const handleNavigateHand = async (hand: HandSummary, request: HandNavigationRequest) =>
    runHandOperation(hand.hand_id, async () => {
      const page = await daemonClient.navigateHand(hand, request);
      updateHand(hand.hand_id, page);
      return page;
    });

  const handleSnapshotHand = async (hand: HandSummary): Promise<HandSnapshot | undefined> =>
    runHandOperation(hand.hand_id, async () => {
      const snapshot = await daemonClient.snapshotHand(hand);
      updateHand(hand.hand_id, {
        url: snapshot.url, title: snapshot.title, snapshot_rev: snapshot.snapshot_rev,
      });
      return snapshot;
    });

  const handlePreviewHand = (handId: string): Promise<ScreenshotResponse | undefined> =>
    runHandOperation(handId, () => daemonClient.captureScreenshot(handId, { format: 'jpeg', quality: 72 }));

  const handleCloseHand = async (handId: string) => {
    await runHandOperation(handId, async () => {
      await daemonClient.deleteHand(handId);
      setHands(prev => prev.filter(hand => hand.hand_id !== handId));
      setDetailsHandId(null);
      setSelectedHandId(current => current === handId ? null : current);
    });
  };

  const showHandDetails = (handId: string) => {
    setHandError(null);
    setSelectedHandId(handId);
    setDetailsHandId(handId);
  };

  const handleTakeover = useCallback(
    async (handId: string) => {
      const target = handsRef.current.find(h => h.hand_id === handId);
      if (!target || target.kind !== 'browser' ||
          (target.state !== 'Running' && target.state !== 'Paused')) return;
      await runHandOperation(handId, async () => {
        // The daemon authorizes input separately. An existing takeover can be
        // focused without making another takeover request.
        if (target.interaction_mode !== 'takeover') {
          const reason = 'Control Deck takeover';
          const ack = await daemonClient.takeoverHand(handId, reason);
          updateHand(handId, {
            state: ack.state, pause_reason: ack.pause_reason, interaction_mode: 'takeover',
            takeover_token: ack.takeover_token, takeover_reason: reason,
          });
        }
        setDetailsHandId(null);
        setSelectedHandId(handId);
        setFocusedTakeoverHandId(handId);
      });
    },
    [daemonClient, runHandOperation, updateHand]
  );

  const handleResume = useCallback(
    async (handId: string, humanNote: string, refreshSnapshot: boolean) => {
      const target = handsRef.current.find(h => h.hand_id === handId);
      if (!target) return;
      await runHandOperation(handId, async () => {
        const res = await daemonClient.resumeHand(handId, humanNote, refreshSnapshot);
        const demo = daemonClient.connectionMode === 'demo-simulation';
        updateHand(handId, {
          state: res.state, pause_reason: null, interaction_mode: 'observe',
          takeover_token: null, takeover_reason: null, agent_queue_depth: 0,
          url: demo ? target.url : res.url,
          snapshot_rev: demo ? target.snapshot_rev + Number(refreshSnapshot) : res.snapshot_rev,
          ...(demo && target.state === 'Hibernated' ? { rss_mb: 146 } : {}),
        });
        setFocusedTakeoverHandId(current => current === handId ? null : current);
        if (!demo) await refreshHand(handId);
      });
    },
    [daemonClient, refreshHand, runHandOperation, updateHand]
  );

  const handleTakeoverInputEvent = useCallback(
    (handId: string, summary: string) => {
      daemonClient.emitEvent({
        type: 'cursor.action',
        category: 'takeover',
        level: 'info',
        hand_id: handId,
        summary: `${handId} · ${summary}`,
        payload: {
          actor: 'human',
          source: 'takeover-focus-viewport',
          action: summary,
        },
      });
    },
    [daemonClient]
  );

  const handleSendHandInput = useCallback(
    (handId: string, input: HumanInputRequestDto): Promise<HumanInputResponseDto> => {
      return daemonClient.sendHandInput(handId, input);
    },
    [daemonClient]
  );

  const handleSubscribeScreencast = useCallback(
    (
      handId: string,
      opts: ScreencastSubscribeOptions,
      onFrame: (frame: ScreencastWireFrameDto) => void,
      onError?: (message: string) => void
    ): (() => void) => {
      return daemonClient.subscribeScreencast(handId, opts, onFrame, onError);
    },
    [daemonClient]
  );

  const handleWakeHand = (handId: string) =>
    void handleResume(handId, '', true);

  const handleTogglePauseAll = useCallback(() => {
    setAllPaused((prev) => {
      const next = !prev;
      setHands((curr) =>
        curr.map((hand) => {
          if (hand.state === 'Hibernated' || hand.state === 'Closed') {
            return hand;
          }
          if (next) {
            if (hand.state === 'Running') {
              return {
                ...hand,
                state: 'Paused',
                pause_reason: 'Manual',
                last_action: 'paused (global)',
              };
            }
            return hand;
          }
          if (hand.state === 'Paused' && hand.pause_reason === 'Manual') {
            return {
              ...hand,
              state: 'Running',
              pause_reason: null,
              last_action: 'resumed',
            };
          }
          return hand;
        })
      );

      daemonClient.emitEvent({
        type: 'hand.state_changed',
        category: 'hand',
        level: next ? 'warn' : 'info',
        hand_id: null,
        summary: next ? 'Global Pause All engaged across active hands' : 'Global Resume All engaged',
        payload: {
          global_pause: next,
        },
      });

      return next;
    });
  }, [daemonClient]);

  const handleMultiCursorBroadcast = useCallback(
    async (actionKind: MultiCursorActionKind, template: string) => {
      const result = await daemonClient.dispatchMultiCursorBroadcast(
        multiCursorGroup,
        handsRef.current,
        actionKind,
        template
      );

      setLastMultiCursorResult(result);
      setMultiCursorGroup((prev) => ({
        ...prev,
        last_broadcast_at: result.timestamp,
        last_action_template: template,
      }));

      const dispatchedIds = new Set(
        result.targets.filter((target) => target.allowed).map((target) => target.hand_id)
      );
      if (dispatchedIds.size > 0) {
        setHands((prev) =>
          prev.map((hand) =>
            dispatchedIds.has(hand.hand_id)
              ? {
                  ...hand,
                  last_action: `sync ${actionKind}`,
                  updated_at: result.timestamp,
                }
              : hand
          )
        );
      }
    },
    [daemonClient, multiCursorGroup]
  );

  const handleLaunchSwarm = useCallback(
    async (request: SwarmRunRequestDto) => {
      const run = await daemonClient.launchSwarmRun(request);
      setActiveSwarmRun(run);
    },
    [daemonClient]
  );

  const handleRefreshAudit = useCallback(async () => {
    await probeDaemon(dataSourceMode === 'live');
  }, [dataSourceMode, probeDaemon]);

  const handleClearEvents = useCallback(() => {
    daemonClient.clearEvents();
    setEvents([]);
  }, [daemonClient]);

  const handlePreviewEdition = useCallback(
    (edition: Edition, options?: { licenseId?: string | null; note?: string }) => {
      setLicenseStatus(buildLicenseStatus(edition, options));
    },
    []
  );

  const handleLicenseActivated = useCallback(
    (result: LicenseVerifyResponseDto) => {
      if (!result.valid || !result.activated) {
        return;
      }
      const next = buildLicenseStatus(result.edition, {
        licenseId: result.license_id,
        holder: result.holder,
        note: result.message,
      });
      setLicenseStatus({
        ...next,
        seats: result.seats > 0 ? result.seats : next.seats,
        expires_at: result.expires_at,
        offline_verified: result.offline_verified,
        issuer:
          result.edition === 'community'
            ? next.issuer
            : connectionMode !== 'demo-simulation'
              ? 'Sahasra Offline Ed25519'
              : next.issuer,
      });
    },
    [connectionMode]
  );

  const handleHibernateHand = useCallback(
    async (handId: string, reason?: string) => {
      const target = handsRef.current.find(hand => hand.hand_id === handId);
      if (!target) return;
      await runHandOperation(handId, async () => {
        const result = await daemonClient.hibernateHand(handId, reason, target);
        updateHand(handId, {
          state: result.state, rss_mb: result.rss_mb, pause_reason: null,
          takeover_token: null, takeover_reason: null, chromium_pid: null, cursor: null,
          ...(daemonClient.connectionMode === 'demo-simulation' ? { checkpoint_rev: result.checkpoint_rev } : {}),
        });
        setFocusedTakeoverHandId(current => current === handId ? null : current);
      });
    }, [daemonClient, runHandOperation, updateHand]
  );

  const handleMigrateHand = useCallback(
    async (handId: string, targetMode: 'eco' | 'full', reason?: string) => {
      const target = handsRef.current.find(hand => hand.hand_id === handId);
      if (!target) return;
      await runHandOperation(handId, async () => {
        const report = await daemonClient.migrateHand(handId, targetMode, reason, { currentHand: target });
        updateHand(handId, {
          engine_mode: report.to_mode, rss_mb: report.new_rss_mb, snapshot_rev: report.snapshot_rev,
        });
        setLatestMigration(report);
        if (daemonClient.connectionMode !== 'demo-simulation') await refreshHand(handId);
      });
    }, [daemonClient, refreshHand, runHandOperation, updateHand]
  );

  const handleRefreshDagRuns = useCallback(async () => {
    setDagBusy(true);
    try {
      const runs = await daemonClient.listDagRuns();
      setDagRuns(runs);
    } finally {
      setDagBusy(false);
    }
  }, [daemonClient]);

  const handleStartDemoDag = useCallback(
    async (workflowName?: string) => {
      setDagBusy(true);
      try {
        const name = workflowName?.trim() || 'release-check-dag';
        const enclave = 'staging';
        const started = await daemonClient.startDagRun({
          workflow_name: name,
          enclave,
          nodes: buildDefaultDeskDagNodes(name, enclave),
        });
        setDagRuns((prev) => [started, ...prev.filter((r) => r.run_id !== started.run_id)]);
      } finally {
        setDagBusy(false);
      }
    },
    [daemonClient]
  );

  const handleDecideDagApproval = useCallback(
    async (runId: string, nodeId: string, approved: boolean, note: string) => {
      setDagBusy(true);
      try {
        const updatedRun = await daemonClient.approveDagNode(runId, nodeId, approved, note);
        setDagRuns((prev) => {
          const exists = prev.some((r) => r.run_id === updatedRun.run_id);
          if (!exists) {
            return [updatedRun, ...prev];
          }
          return prev.map((r) => (r.run_id === updatedRun.run_id ? updatedRun : r));
        });
      } finally {
        setDagBusy(false);
      }
    },
    [daemonClient]
  );

  const handleResumeDagRun = useCallback(
    async (runId: string, concurrency?: number) => {
      setDagBusy(true);
      try {
        const updatedRun = await daemonClient.resumeDagRun(runId, concurrency);
        setDagRuns((prev) => {
          const exists = prev.some((r) => r.run_id === updatedRun.run_id);
          if (!exists) {
            return [updatedRun, ...prev];
          }
          return prev.map((r) => (r.run_id === updatedRun.run_id ? updatedRun : r));
        });
      } finally {
        setDagBusy(false);
      }
    },
    [daemonClient]
  );

  const handleRefreshProxies = useCallback(async () => {
    const enclaves = collectTrackedEnclaves(handsRef.current);
    const statuses = await daemonClient.listEnclaveProxyStatuses(enclaves);
    setEnclaveProxies(statuses);
  }, [daemonClient]);

  const handleToggleProxy = useCallback(
    async (
      enclave: string,
      start: boolean,
      options?: { upstreamUrl?: string; failClosed?: boolean }
    ) => {
      setBusyEnclave(enclave);
      try {
        const updated = await daemonClient.toggleEnclaveProxy(enclave, start, options);
        setEnclaveProxies((prev) => {
          const exists = prev.some((p) => p.enclave === updated.enclave);
          if (!exists) {
            return [...prev, updated];
          }
          return prev.map((p) => (p.enclave === updated.enclave ? updated : p));
        });
      } finally {
        setBusyEnclave((current) => (current === enclave ? null : current));
      }
    },
    [daemonClient]
  );

  const handleRefreshGovernor = useCallback(async () => {
    setGovernorBusy(true);
    try {
      const status = await daemonClient.getGovernorStatus(handsRef.current);
      setGovernorStatus(status);
    } finally {
      setGovernorBusy(false);
    }
  }, [daemonClient]);

  const handleEnforceGovernor = useCallback(
    async (
      dryRun: boolean,
      forceTargetMb?: number | null
    ): Promise<RamGovernorEnforceResponseDto> => {
      setGovernorBusy(true);
      try {
        const result = await daemonClient.enforceRamGovernor({
          dry_run: dryRun,
          force_target_mb: forceTargetMb ?? null,
          hands: handsRef.current,
        });
        setLastGovernorEnforce(result);

        if (!dryRun) {
          setGovernorStatus(result.status);
          if (result.evicted_hands.length > 0) {
            const evictedSet = new Set(result.evicted_hands);
            setHands((prev) =>
              prev.map((h) =>
                evictedSet.has(h.hand_id)
                  ? {
                      ...h,
                      state: 'Hibernated',
                      rss_mb: 0,
                      pause_reason: null,
                      takeover_token: null,
                      takeover_reason: null,
                      checkpoint_rev: (h.checkpoint_rev ?? h.snapshot_rev) + 1,
                      chromium_pid: null,
                      cursor: null,
                      last_action: 'evicted by RAM governor',
                      updated_at: result.enforced_at,
                    }
                  : h
              )
            );
          }
        } else {
          const currentStatus = await daemonClient.getGovernorStatus(handsRef.current);
          setGovernorStatus(currentStatus);
        }

        return result;
      } finally {
        setGovernorBusy(false);
      }
    },
    [daemonClient]
  );

  const handleOpenDagDrawer = useCallback(() => {
    setDagDrawerOpen(true);
    void handleRefreshDagRuns();
  }, [handleRefreshDagRuns]);

  const handleOpenEngineProxyDrawer = useCallback(() => {
    setEngineProxyDrawerOpen(true);
    void handleRefreshProxies();
    void handleRefreshGovernor();
  }, [handleRefreshProxies, handleRefreshGovernor]);

  const handleRefreshSchedules = useCallback(async () => {
    setWatchBusy(true);
    try {
      const list = await daemonClient.listSchedules();
      setSchedules(list);
    } finally {
      setWatchBusy(false);
    }
  }, [daemonClient]);

  const handleCreateSchedule = useCallback(
    async (req: CreateScheduleRequestDto) => {
      setWatchBusy(true);
      try {
        const created = await daemonClient.createSchedule(req);
        setSchedules((prev) => [created, ...prev.filter((item) => item.id !== created.id)]);
      } finally {
        setWatchBusy(false);
      }
    },
    [daemonClient]
  );

  const handleTriggerSchedule = useCallback(
    async (scheduleId: string) => {
      setWatchBusy(true);
      try {
        const updated = await daemonClient.triggerSchedule(scheduleId);
        setSchedules((prev) => {
          const exists = prev.some((item) => item.id === updated.id);
          return exists
            ? prev.map((item) => (item.id === updated.id ? updated : item))
            : [updated, ...prev];
        });
      } finally {
        setWatchBusy(false);
      }
    },
    [daemonClient]
  );

  const handleCompleteSchedule = useCallback(
    async (scheduleId: string, req?: CompleteScheduleRequestDto) => {
      setWatchBusy(true);
      try {
        const updated = await daemonClient.completeSchedule(scheduleId, req);
        setSchedules((prev) =>
          prev.map((item) => (item.id === updated.id ? updated : item))
        );
      } finally {
        setWatchBusy(false);
      }
    },
    [daemonClient]
  );

  const handleCancelSchedule = useCallback(
    async (scheduleId: string) => {
      setWatchBusy(true);
      try {
        const res = await daemonClient.cancelSchedule(scheduleId);
        setSchedules((prev) =>
          prev.map((item) =>
            item.id === res.id
              ? {
                  ...item,
                  state: res.state,
                  updated_at: new Date().toISOString(),
                }
              : item
          )
        );
      } finally {
        setWatchBusy(false);
      }
    },
    [daemonClient]
  );

  const handleTakeoverScheduleHand = useCallback(
    async (task: ScheduleTaskSummaryDto) => {
      const targetHandId = task.hand_id ?? 'h3';
      const existing = handsRef.current.find((h) => h.hand_id === targetHandId);
      const isVerify = task.state === 'waiting_human_verification';
      const reason =
        task.last_note ??
        (isVerify
          ? `Resolve verification challenge for "${task.name}"`
          : `Human payment handoff for "${task.name}"${task.order_id ? ` (${task.order_id})` : ''}`);

      if (!existing) {
        const synthesized: HandSummary = {
          hand_id: targetHandId,
          uuid: `schedule-hand-${targetHandId}`,
          name: task.name,
          enclave: task.enclave,
          kind: 'browser',
          engine_mode: 'full',
          interaction_mode: 'takeover',
          policy: 'supervised',
          state: 'Paused',
          pause_reason: 'Takeover',
          url: task.checkout_url ?? task.url,
          title: task.name,
          rss_mb: 164,
          snapshot_rev: 1,
          takeover_reason: reason,
          takeover_category: isVerify ? 'captcha' : 'payment',
          takeover_token: task.takeover_token ?? `tk_sched_${task.id}`,
          agent_queue_depth: 1,
          updated_at: new Date().toISOString(),
        };
        handsRef.current = [synthesized, ...handsRef.current];
        setHands((prev) => [synthesized, ...prev]);
      } else {
        setHands((prev) =>
          prev.map((h) =>
            h.hand_id === targetHandId
              ? {
                  ...h,
                  url: task.checkout_url ?? h.url,
                  takeover_reason: reason,
                  takeover_category: isVerify ? 'captcha' : 'payment',
                  takeover_token: task.takeover_token ?? h.takeover_token,
                }
              : h
          )
        );
      }

      setWatchOrderDrawerOpen(false);
      await handleTakeover(targetHandId);
    },
    [handleTakeover]
  );

  const handleRefreshScripts = useCallback(async () => {
    const list = await daemonClient.listScripts();
    setScripts(list);
  }, [daemonClient]);

  const handleOpenWatchOrderDrawer = useCallback(() => {
    setWatchOrderDrawerOpen(true);
    void handleRefreshSchedules();
    void handleRefreshScripts();
  }, [handleRefreshSchedules, handleRefreshScripts]);

  const handleOpenScriptStudioDrawer = useCallback(() => {
    setScriptStudioDrawerOpen(true);
    void handleRefreshScripts();
  }, [handleRefreshScripts]);

  const handleTakeoverScriptHand = useCallback(
    async (result: ScriptRunResultDto) => {
      const targetHandId = result.hand_id ?? 'h3';
      const existing = handsRef.current.find((h) => h.hand_id === targetHandId);
      const isVerify = result.handoff_action === 'halt_verification';
      const label = result.script_name ?? `Script ${result.run_id}`;
      const reason = isVerify
        ? `Human verification required for script "${label}" (never bypasses CAPTCHAs)`
        : `Human payment handoff for script "${label}"${result.order_id ? ` (${result.order_id})` : ''} — never auto-pays`;

      if (!existing) {
        const synthesized: HandSummary = {
          hand_id: targetHandId,
          uuid: `script-hand-${targetHandId}`,
          name: label,
          enclave: result.enclave,
          kind: 'browser',
          engine_mode: 'full',
          interaction_mode: 'takeover',
          policy: 'supervised',
          state: 'Paused',
          pause_reason: 'Takeover',
          url: result.checkout_url ?? 'https://shop.example.com/checkout',
          title: label,
          rss_mb: 164,
          snapshot_rev: 1,
          takeover_reason: reason,
          takeover_category: isVerify ? 'captcha' : 'payment',
          takeover_token: result.takeover_token ?? `tk_script_${result.run_id}`,
          agent_queue_depth: 1,
          updated_at: new Date().toISOString(),
        };
        handsRef.current = [synthesized, ...handsRef.current];
        setHands((prev) => [synthesized, ...prev]);
      } else {
        setHands((prev) =>
          prev.map((h) =>
            h.hand_id === targetHandId
              ? {
                  ...h,
                  url: result.checkout_url ?? h.url,
                  takeover_reason: reason,
                  takeover_category: isVerify ? 'captcha' : 'payment',
                  takeover_token: result.takeover_token ?? h.takeover_token,
                }
              : h
          )
        );
      }

      setScriptStudioDrawerOpen(false);
      await handleTakeover(targetHandId);
    },
    [handleTakeover]
  );

  const handleOpenEcosystemDrawer = useCallback((tab: EcosystemTabId = 'engines') => {
    setEcosystemInitialTab(tab);
    setEcosystemDrawerOpen(true);
  }, []);

  const handleOtaSwapInitiated = useCallback(
    (info: { fromVersion: string; toVersion: string | null; action: 'apply' | 'rollback' }) => {
      if (dataSourceMode === 'live' && connectionMode !== 'demo-simulation') {
        otaSwapExpectedRef.current = true;
        hotSwapGraceFailuresRef.current = 0;
        setHotSwapReconnecting(true);
        setConnectionState('reconnecting');
        window.setTimeout(() => {
          void probeDaemon(true);
        }, 700);
      } else {
        const verb = info.action === 'rollback' ? 'Rollback' : 'Hot-Swap';
        const suffix = info.toVersion
          ? `v${info.fromVersion} → v${info.toVersion}`
          : `v${info.fromVersion}`;
        setHotSwapNotice(`${verb} complete (Demo) · ${suffix}`);
      }
    },
    [connectionMode, dataSourceMode, probeDaemon]
  );

  const canUseControls = dataSourceMode === 'demo' || connectionState === 'online';
  const isDemo = dataSourceMode === 'demo';
  const detailsHand = hands.find(hand => hand.hand_id === detailsHandId);

  // Global Control Deck keyboard shortcuts (1-9 Takeover, Esc Resume/Close, [/] density, f filter, e events, Space pause)
  useEffect(() => {
    const onKeyDown = (event: KeyboardEvent) => {
      if (event.defaultPrevented || event.metaKey || event.ctrlKey || event.altKey) {
        return;
      }

      if (event.key === 'Escape') {
        if (newHandOpen || detailsHandId) {
          if (!handOperationBusyRef.current) {
            setNewHandOpen(false);
            setDetailsHandId(null);
            setHandError(null);
          }
          return;
        }
        if (scriptStudioDrawerOpen) {
          event.preventDefault();
          setScriptStudioDrawerOpen(false);
          return;
        }
        if (watchOrderDrawerOpen) {
          event.preventDefault();
          setWatchOrderDrawerOpen(false);
          return;
        }
        if (ecosystemDrawerOpen) {
          event.preventDefault();
          setEcosystemDrawerOpen(false);
          return;
        }
        if (dagDrawerOpen) {
          event.preventDefault();
          setDagDrawerOpen(false);
          return;
        }
        if (engineProxyDrawerOpen) {
          event.preventDefault();
          setEngineProxyDrawerOpen(false);
          return;
        }
        if (commercialDrawerOpen) {
          event.preventDefault();
          setCommercialDrawerOpen(false);
          return;
        }
        if (eventTimelineOpen) {
          event.preventDefault();
          setEventTimelineOpen(false);
          return;
        }
        if (swarmLauncherOpen) {
          event.preventDefault();
          setSwarmLauncherOpen(false);
          return;
        }
        return;
      }

      if (
        event.key.toLowerCase() === 'e' && canUseControls && !newHandOpen && !detailsHandId &&
        !scriptStudioDrawerOpen &&
        !watchOrderDrawerOpen &&
        !ecosystemDrawerOpen &&
        !dagDrawerOpen &&
        !engineProxyDrawerOpen &&
        !commercialDrawerOpen &&
        !swarmLauncherOpen &&
        !focusedTakeoverHandId &&
        !isEditableElement(event.target)
      ) {
        event.preventDefault();
        setEventTimelineOpen((prev) => !prev);
        return;
      }

      if (
        !canUseControls || newHandOpen || detailsHandId || scriptStudioDrawerOpen ||
        watchOrderDrawerOpen ||
        ecosystemDrawerOpen ||
        dagDrawerOpen ||
        engineProxyDrawerOpen ||
        commercialDrawerOpen ||
        eventTimelineOpen ||
        swarmLauncherOpen ||
        focusedTakeoverHandId ||
        isEditableElement(event.target)
      ) {
        return;
      }

      if (event.key >= '1' && event.key <= '9') {
        const slotIndex = Number(event.key) - 1;
        const slotHand = visibleHands[slotIndex];
        if (slotHand) {
          event.preventDefault();
          void handleTakeover(slotHand.hand_id);
        }
        return;
      }

      if (event.key === '[' || event.key === ']') {
        event.preventDefault();
        const currentIndex = LAYOUT_SEQUENCE.indexOf(gridLayout);
        const delta = event.key === ']' ? 1 : -1;
        const nextIndex = (currentIndex + delta + LAYOUT_SEQUENCE.length) % LAYOUT_SEQUENCE.length;
        const nextLayout = LAYOUT_SEQUENCE[nextIndex];
        if (nextLayout) {
          setGridLayout(nextLayout);
        }
        return;
      }

      if (event.key.toLowerCase() === 'f') {
        event.preventDefault();
        setFilter((prev) => (prev === 'takeover' ? 'all' : 'takeover'));
        setPage(0);
        return;
      }

      if (event.key === ' ' && selectedHandId && dataSourceMode === 'demo' &&
          !(event.target instanceof HTMLButtonElement)) {
        const selected = handsRef.current.find((h) => h.hand_id === selectedHandId);
        if (selected && selected.state !== 'Hibernated') {
          event.preventDefault();
          if (selected.state === 'Paused') {
            void handleResume(selected.hand_id, '', true);
          } else {
            setHands((prev) =>
              prev.map((h) =>
                h.hand_id === selected.hand_id
                  ? {
                      ...h,
                      state: 'Paused',
                      pause_reason: 'Manual',
                      last_action: 'paused (Space)',
                    }
                  : h
              )
            );
          }
        }
      }
    };

    window.addEventListener('keydown', onKeyDown);
    return () => window.removeEventListener('keydown', onKeyDown);
  }, [
    canUseControls, dataSourceMode, newHandOpen, detailsHandId,
    scriptStudioDrawerOpen,
    watchOrderDrawerOpen,
    ecosystemDrawerOpen,
    dagDrawerOpen,
    engineProxyDrawerOpen,
    commercialDrawerOpen,
    eventTimelineOpen,
    swarmLauncherOpen,
    focusedTakeoverHandId,
    visibleHands,
    gridLayout,
    selectedHandId,
    handleTakeover,
    handleResume,
  ]);

  const swarmPct = activeSwarmRun
    ? Math.round((activeSwarmRun.completed / Math.max(1, activeSwarmRun.total)) * 100)
    : 0;

  return (
    <div className="desk-shell">
      <HeaderBar
        health={health}
        connectionState={connectionState}
        connectionMode={connectionMode}
        runningCount={runningCount}
        takeoverCount={takeoverCount}
        hibernatedCount={hibernatedCount}
        eventCount={mergedEventCount}
        pendingApprovalCount={pendingApprovalCount}
        activeProxyCount={activeProxyCount}
        watchActionCount={watchActionCount}
        watchActiveCount={watchActiveCount}
        scriptsCount={scripts.length}
        hotSwapReconnecting={hotSwapReconnecting}
        hotSwapNotice={hotSwapNotice}
        otaUpdateAvailableVersion={otaUpdateAvailableVersion}
        edition={licenseStatus.edition}
        gridLayout={gridLayout}
        dataSourceMode={dataSourceMode}
        daemonConfig={daemonConfig}
        liveError={liveError}
        governorStatus={governorStatus}
        onGridLayoutChange={(layout) => {
          setGridLayout(layout);
          setPage(0);
        }}
        onDataSourceModeChange={changeDataSource}
        controlsBusy={busyHandId !== null}
        onDaemonConfigChange={handleDaemonConfigChange}
        onRetryLive={() => {
          void probeDaemon(true);
        }}
        onDismissHotSwapNotice={() => setHotSwapNotice(null)}
        onOpenCommercialDrawer={() => setCommercialDrawerOpen(true)}
        onOpenSwarmLauncher={() => setSwarmLauncherOpen(true)}
        onOpenEventTimeline={() => setEventTimelineOpen(true)}
        onOpenDagDrawer={handleOpenDagDrawer}
        onOpenEngineProxyDrawer={handleOpenEngineProxyDrawer}
        onOpenEcosystemDrawer={() => handleOpenEcosystemDrawer('engines')}
        onOpenWatchOrderDrawer={handleOpenWatchOrderDrawer}
        onOpenScriptStudioDrawer={handleOpenScriptStudioDrawer}
        onOpenUpdatesTab={() => handleOpenEcosystemDrawer('updates_reload')}
        onOpenGovernor={handleOpenEngineProxyDrawer}
      />

      <main className="desk-main">
        {handError && !newHandOpen && !detailsHand && !focusedTakeoverHand && (
          <p className="hand-operation-error" role="alert">{handError}</p>
        )}
        {!canUseControls ? (
          <div className="empty-grid-state">
            <h2>{connectionState === 'offline' ? 'Daemon connection unavailable' : 'Connecting to Sahasra'}</h2>
            <p>{isTauriRuntime()
              ? 'Start the local daemon with sahasra start, then refresh. Launch Desk with SAHASRA_SOCKET or SAHASRA_TOKEN when your daemon uses a custom socket or token.'
              : 'Start sahasrad --listen-tcp 127.0.0.1:47821 for the local Desk proxy, then refresh.'}</p>
          </div>
        ) : <SwarmGrid
          key={`${connectionMode}:${liveHealth?.pid ?? ''}`}
          demo={isDemo}
          subscribePreview={isDemo || liveHealth?.driver !== 'chromium' ? undefined : handleSubscribeScreencast}
          previewsPaused={focusedTakeoverHandId !== null || allPaused}
          onNewHand={() => { setHandError(null); setNewHandOpen(true); }}
          onInspectHand={showHandDetails}
          onRefresh={isDemo ? undefined : () => { void probeDaemon(true); }}
          hands={hands}
          visibleHands={visibleHands}
          gridLayout={gridLayout}
          filter={filter}
          page={safePage}
          totalPages={totalPages}
          selectedHandId={selectedHandId}
          busyHandId={busyHandId}
          allPaused={allPaused}
          edition={licenseStatus.edition}
          multiCursorOpen={multiCursorOpen}
          multiCursorGroup={multiCursorGroup}
          multiCursorBar={
            multiCursorOpen ? (
              <MultiCursorBar
                hands={hands}
                edition={licenseStatus.edition}
                group={multiCursorGroup}
                lastResult={lastMultiCursorResult}
                onGroupChange={setMultiCursorGroup}
                onBroadcast={handleMultiCursorBroadcast}
                onOpenCommercialDrawer={() => setCommercialDrawerOpen(true)}
              />
            ) : null
          }
          onFilterChange={(nextFilter) => {
            setFilter(nextFilter);
            setPage(0);
          }}
          onPageChange={setPage}
          onSelectHand={setSelectedHandId}
          onTakeover={(handId) => {
            void handleTakeover(handId);
          }}
          onResume={(handId, note, refresh) => {
            void handleResume(handId, note, refresh);
          }}
          onWakeHand={handleWakeHand}
          onHibernateHand={(handId) => {
            void handleHibernateHand(handId, 'Quick hibernation from Swarm Grid');
          }}
          onMigrateHand={(handId, targetMode) => {
            void handleMigrateHand(handId, targetMode, 'Quick engine migration from Swarm Grid');
          }}
          onTogglePauseAll={handleTogglePauseAll}
          onToggleMultiCursor={() => setMultiCursorOpen((prev) => !prev)}
          onOpenCommercialDrawer={() => setCommercialDrawerOpen(true)}
        />}
      </main>

      {canUseControls && <footer className="desk-footer">
        {activeSwarmRun && <button
          type="button"
          className="swarm-progress-strip swarm-progress-strip--btn"
          onClick={() => setSwarmLauncherOpen(true)}
          title="Inspect or launch Parallel Swarm Run"
        >
          <span className="swarm-progress-label">SWARM / {activeSwarmRun.name}</span>
          <div className="swarm-progress-bar" aria-label="Swarm progress">
            <div className="swarm-progress-fill" style={{ width: `${swarmPct}%` }} />
          </div>
          <span className="swarm-progress-count">
            {activeSwarmRun.completed} / {activeSwarmRun.total}
          </span>
        </button>}

        <button
          type="button"
          className="event-ticker event-ticker--btn"
          onClick={() => setEventTimelineOpen(true)}
          title={`${latestEventSummary} — Click to open Event & Audit Timeline (e)`}
        >
          <span className="event-ticker-dot" aria-hidden="true" />
          <span className="event-ticker-text">{latestEventSummary}</span>
        </button>

        <div className="shortcut-legend" aria-label="Keyboard shortcuts">
          <span>
            <span className="kbd">1–9</span>Takeover
          </span>
          <span>
            <span className="kbd">Esc</span>Resume
          </span>
          {isDemo && <span>
            <span className="kbd">Space</span>Pause
          </span>}
          <span>
            <span className="kbd">[ ]</span>Density
          </span>
          <span>
            <span className="kbd">f</span>Takeover Only
          </span>
          <span>
            <span className="kbd">e</span>Events
          </span>
        </div>
      </footer>}

      {canUseControls && newHandOpen && (
        <NewHandModal busy={busyHandId !== null} error={handError}
          onCreate={handleCreateHand} onDismiss={() => { setNewHandOpen(false); setHandError(null); }}
        />
      )}
      {canUseControls && detailsHand && (
        <HandDetailsModal key={detailsHand.hand_id} hand={detailsHand}
          connectionMode={connectionMode} daemonClient={daemonClient}
          busy={busyHandId !== null} error={handError}
          onNavigate={handleNavigateHand} onSnapshot={handleSnapshotHand} onPreview={handlePreviewHand}
          onCloseHand={handleCloseHand}
          onDismiss={() => { setDetailsHandId(null); setHandError(null); }}
        />
      )}
      <TakeoverModal
        hand={canUseControls ? focusedTakeoverHand : null}
        error={handError}
        busy={busyHandId !== null}
        connectionMode={connectionMode}
        daemonClient={daemonClient}
        onResume={handleResume}
        onDismiss={() => { setFocusedTakeoverHandId(null); setHandError(null); }}
        onSendInputEvent={handleTakeoverInputEvent}
        subscribeScreencast={handleSubscribeScreencast}
        onSendHandInput={handleSendHandInput}
      />

      <EventTimeline
        open={canUseControls && eventTimelineOpen}
        events={events}
        auditRecords={auditRecords}
        connectionMode={connectionMode}
        onClose={() => setEventTimelineOpen(false)}
        onRefreshAudit={handleRefreshAudit}
        onClearEvents={handleClearEvents}
      />

      <SwarmLauncherModal
        key={connectionMode}
        open={canUseControls && swarmLauncherOpen}
        edition={licenseStatus.edition}
        activeRun={activeSwarmRun}
        connectionMode={connectionMode}
        onClose={() => setSwarmLauncherOpen(false)}
        onLaunch={handleLaunchSwarm}
      />

      <CommercialDrawer
        open={canUseControls && commercialDrawerOpen}
        connectionMode={connectionMode}
        daemonClient={daemonClient}
        licenseStatus={licenseStatus}
        onClose={() => setCommercialDrawerOpen(false)}
        onPreviewEdition={handlePreviewEdition}
        onLicenseActivated={handleLicenseActivated}
      />

      <DagWorkflowDrawer
        open={canUseControls && dagDrawerOpen}
        runs={dagRuns}
        connectionMode={connectionMode}
        busy={dagBusy}
        onClose={() => setDagDrawerOpen(false)}
        onRefresh={handleRefreshDagRuns}
        onStartDemoDag={handleStartDemoDag}
        onDecideApproval={handleDecideDagApproval}
        onResumeRun={handleResumeDagRun}
      />

      <EcosystemDrawer
        open={canUseControls && ecosystemDrawerOpen}
        initialTab={ecosystemInitialTab}
        connectionMode={connectionMode}
        daemonClient={daemonClient}
        enclaves={trackedEnclaves}
        licenseStatus={licenseStatus}
        activeHandsCount={runningCount + takeoverCount}
        otaStatus={otaStatus}
        onClose={() => setEcosystemDrawerOpen(false)}
        onLicenseActivated={handleLicenseActivated}
        onOtaStatusChange={setOtaStatus}
        onOtaSwapInitiated={handleOtaSwapInitiated}
      />

      <WatchOrderDrawer
        open={canUseControls && watchOrderDrawerOpen}
        schedules={schedules}
        scripts={scripts}
        enclaves={trackedEnclaves}
        connectionMode={connectionMode}
        busy={watchBusy}
        onClose={() => setWatchOrderDrawerOpen(false)}
        onRefresh={handleRefreshSchedules}
        onCreateSchedule={handleCreateSchedule}
        onTriggerSchedule={handleTriggerSchedule}
        onCompleteSchedule={handleCompleteSchedule}
        onCancelSchedule={handleCancelSchedule}
        onTakeoverScheduleHand={handleTakeoverScheduleHand}
      />

      <ScriptStudioDrawer
        open={canUseControls && scriptStudioDrawerOpen}
        scripts={scripts}
        hands={hands}
        enclaves={trackedEnclaves}
        connectionMode={connectionMode}
        daemonClient={daemonClient}
        onClose={() => setScriptStudioDrawerOpen(false)}
        onScriptsChanged={setScripts}
        onTakeoverScriptHand={handleTakeoverScriptHand}
      />

      <EngineProxyDrawer
        open={canUseControls && engineProxyDrawerOpen}
        hands={hands}
        proxies={enclaveProxies}
        latestMigration={latestMigration}
        connectionMode={connectionMode}
        busyHandId={busyHandId}
        busyEnclave={busyEnclave}
        governorStatus={governorStatus}
        lastGovernorEnforce={lastGovernorEnforce}
        governorBusy={governorBusy}
        onClose={() => setEngineProxyDrawerOpen(false)}
        onHibernateHand={handleHibernateHand}
        onWakeHand={handleWakeHand}
        onMigrateHand={handleMigrateHand}
        onToggleProxy={handleToggleProxy}
        onRefreshProxies={handleRefreshProxies}
        onRefreshGovernor={handleRefreshGovernor}
        onEnforceGovernor={handleEnforceGovernor}
      />
    </div>
  );
}

export default App;
