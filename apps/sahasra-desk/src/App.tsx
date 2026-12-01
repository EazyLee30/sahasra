import { useCallback, useEffect, useMemo, useRef, useState } from 'react';
import { CommercialDrawer } from './components/CommercialDrawer';
import { EventTimeline } from './components/EventTimeline';
import { HeaderBar } from './components/HeaderBar';
import { MultiCursorBar } from './components/MultiCursorBar';
import { SwarmGrid, type HandFilter } from './components/SwarmGrid';
import { SwarmLauncherModal } from './components/SwarmLauncherModal';
import { TakeoverModal } from './components/TakeoverModal';
import {
  buildLicenseStatus,
  computeDemoHealth,
  INITIAL_DEMO_AUDIT_RECORDS,
  INITIAL_DEMO_EVENTS,
  INITIAL_DEMO_HANDS,
  INITIAL_DEMO_MULTI_CURSOR_GROUP,
  INITIAL_DEMO_SWARM_RUN,
} from './data/demo-fixtures';
import {
  createDaemonClient,
  daemonEventToDto,
  defaultDaemonConfig,
  isTauriRuntime,
  type DaemonClientConfig,
  type DaemonControlClient,
} from './lib/daemon-client';
import type {
  AuditRecordDto,
  ConnectionMode,
  DaemonConnectionState,
  DaemonEventDto,
  DataSourceMode,
  Edition,
  GridLayout,
  HandSummary,
  HealthResponse,
  LicenseStatusResponse,
  MultiCursorActionKind,
  MultiCursorDispatchResult,
  MultiCursorGroupDto,
  SwarmRunDto,
  SwarmRunRequestDto,
} from './types/control-plane';

const LAYOUT_CAPACITY: Record<GridLayout, number> = {
  '2x2': 4,
  '3x2': 6,
  '3x3': 9,
};

const LAYOUT_SEQUENCE: readonly GridLayout[] = ['2x2', '3x2', '3x3'];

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

  const [daemonClient] = useState<DaemonControlClient>(() => createDaemonClient());
  const [dataSourceMode, setDataSourceMode] = useState<DataSourceMode>(
    initialLiveConfigured ? 'live' : 'demo'
  );
  const [daemonConfig, setDaemonConfig] = useState<DaemonClientConfig>(() =>
    defaultDaemonConfig()
  );
  const [connectionMode, setConnectionMode] = useState<ConnectionMode>('demo-simulation');
  const [connectionState, setConnectionState] = useState<DaemonConnectionState>(
    initialLiveConfigured ? 'reconnecting' : 'demo'
  );
  const [liveError, setLiveError] = useState<string | null>(null);

  const [hands, setHands] = useState<HandSummary[]>(INITIAL_DEMO_HANDS);
  const [liveHealth, setLiveHealth] = useState<HealthResponse | null>(null);
  const [activeSwarmRun, setActiveSwarmRun] = useState<SwarmRunDto>(INITIAL_DEMO_SWARM_RUN);
  const [auditRecords, setAuditRecords] = useState<AuditRecordDto[]>(INITIAL_DEMO_AUDIT_RECORDS);
  const [events, setEvents] = useState<DaemonEventDto[]>(() =>
    INITIAL_DEMO_EVENTS.map(daemonEventToDto).reverse()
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

  const [gridLayout, setGridLayout] = useState<GridLayout>('3x2');
  const [filter, setFilter] = useState<HandFilter>('all');
  const [page, setPage] = useState(0);
  const [selectedHandId, setSelectedHandId] = useState<string | null>('h1');
  const [focusedTakeoverHandId, setFocusedTakeoverHandId] = useState<string | null>(null);
  const [allPaused, setAllPaused] = useState(false);

  const handsRef = useRef(hands);
  handsRef.current = hands;
  const editionRef = useRef(licenseStatus.edition);
  editionRef.current = licenseStatus.edition;
  const auditRecordsRef = useRef(auditRecords);
  auditRecordsRef.current = auditRecords;

  // Subscribe to DaemonControlClient live event bus
  useEffect(() => {
    return daemonClient.subscribeEvents((event) => {
      setEvents((prev) => [event, ...prev.filter((item) => item.id !== event.id)].slice(0, 200));
    });
  }, [daemonClient]);

  // Connect live WebSocket event stream whenever operating over live HTTP loopback
  useEffect(() => {
    if (connectionMode !== 'live-http') {
      return;
    }
    return daemonClient.connectEventStream();
  }, [daemonClient, connectionMode, daemonConfig]);

  const handleDaemonConfigChange = useCallback(
    (nextConfig: DaemonClientConfig) => {
      daemonClient.setConfig(nextConfig);
      setDaemonConfig(nextConfig);
    },
    [daemonClient]
  );

  const probeDaemon = useCallback(
    async (preferLive: boolean) => {
      if (preferLive) {
        setConnectionState((prev) => (prev === 'online' ? 'online' : 'reconnecting'));
      }
      const snapshot = await daemonClient.fetchSnapshot(
        preferLive,
        handsRef.current,
        editionRef.current
      );
      setConnectionMode(snapshot.mode);

      if (snapshot.daemonConnected) {
        setLiveHealth(snapshot.health);
        if (snapshot.hands.length > 0) {
          setHands(snapshot.hands);
        }
        setLicenseStatus(snapshot.license);
        setAuditRecords(snapshot.auditRecords);
        setConnectionState('online');
        setLiveError(null);
      } else {
        setLiveHealth(null);
        setConnectionState(preferLive ? 'offline' : 'demo');
        setLiveError(snapshot.fallbackReason);
        if (snapshot.auditRecords.length > 0 && auditRecordsRef.current.length === 0) {
          setAuditRecords(snapshot.auditRecords);
        }
      }
    },
    [daemonClient]
  );

  useEffect(() => {
    if (dataSourceMode === 'demo') {
      void probeDaemon(false);
      return;
    }

    void probeDaemon(true);
    const timer = window.setInterval(() => {
      void probeDaemon(true);
    }, 5000);

    return () => window.clearInterval(timer);
  }, [dataSourceMode, daemonConfig, probeDaemon]);

  // Subtle live cursor telemetry simulation whenever running in demo-simulation (explicit or fallback)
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
    () => hands.find((h) => h.hand_id === focusedTakeoverHandId) ?? null,
    [hands, focusedTakeoverHandId]
  );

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

  const handleTakeover = useCallback(
    async (handId: string) => {
      const target = handsRef.current.find((h) => h.hand_id === handId);
      if (!target) {
        return;
      }

      const fallbackToken = target.takeover_token ?? `tk_${handId}_${Date.now().toString(36)}`;
      const isHibernated = target.state === 'Hibernated';

      setHands((prev) =>
        prev.map((h) =>
          h.hand_id === handId
            ? {
                ...h,
                state: 'Paused',
                pause_reason: 'Takeover',
                interaction_mode: 'takeover',
                rss_mb: isHibernated && h.rss_mb <= 0 ? 148 : h.rss_mb,
                takeover_token: fallbackToken,
                takeover_reason: isHibernated
                  ? 'Session resumed directly into Zero-restart Takeover.'
                  : h.takeover_reason,
                agent_queue_depth: h.agent_queue_depth ?? 1,
                updated_at: new Date().toISOString(),
              }
            : h
        )
      );

      setSelectedHandId(handId);
      setFocusedTakeoverHandId(handId);

      const ack = await daemonClient.takeoverHand(
        handId,
        target.takeover_reason ?? 'Control Deck keyboard takeover'
      );

      setHands((prev) =>
        prev.map((h) =>
          h.hand_id === handId
            ? {
                ...h,
                state: ack.state,
                pause_reason: ack.pause_reason,
                takeover_token: ack.takeover_token,
                updated_at: new Date().toISOString(),
              }
            : h
        )
      );
    },
    [daemonClient]
  );

  const handleResume = useCallback(
    async (handId: string, humanNote: string, refreshSnapshot: boolean) => {
      const target = handsRef.current.find((h) => h.hand_id === handId);
      if (!target) {
        return;
      }

      const trimmedNote = humanNote.trim();
      const localNextRev = refreshSnapshot ? target.snapshot_rev + 1 : target.snapshot_rev;

      setHands((prev) =>
        prev.map((h) =>
          h.hand_id === handId
            ? {
                ...h,
                state: 'Running',
                pause_reason: null,
                interaction_mode: 'observe',
                takeover_token: null,
                takeover_reason: null,
                agent_queue_depth: 0,
                snapshot_rev: localNextRev,
                last_action: trimmedNote
                  ? `resumed · rev #${localNextRev}`
                  : `snapshot rev #${localNextRev}`,
                updated_at: new Date().toISOString(),
              }
            : h
        )
      );

      setFocusedTakeoverHandId((current) => (current === handId ? null : current));

      const res = await daemonClient.resumeHand(handId, trimmedNote, refreshSnapshot);

      if (res.snapshot_rev > localNextRev) {
        setHands((prev) =>
          prev.map((h) =>
            h.hand_id === handId
              ? {
                  ...h,
                  snapshot_rev: res.snapshot_rev,
                  last_action: trimmedNote
                    ? `resumed · rev #${res.snapshot_rev}`
                    : `snapshot rev #${res.snapshot_rev}`,
                }
              : h
          )
        );
      }
    },
    [daemonClient]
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

  const handleWakeHand = useCallback(
    (handId: string) => {
      const target = handsRef.current.find((h) => h.hand_id === handId);
      if (!target) {
        return;
      }
      const restoredRev = (target.checkpoint_rev ?? target.snapshot_rev) + 1;
      setHands((prev) =>
        prev.map((h) =>
          h.hand_id === handId
            ? {
                ...h,
                state: 'Running',
                interaction_mode: 'observe',
                rss_mb: 146,
                snapshot_rev: restoredRev,
                last_action: `resumed ckpt #${restoredRev}`,
                chromium_pid: 48410,
                updated_at: new Date().toISOString(),
              }
            : h
        )
      );

      daemonClient.emitEvent({
        type: 'hand.state_changed',
        category: 'hand',
        level: 'info',
        hand_id: handId,
        summary: `${handId} · Hibernated → Running (Session Resume checkpoint restored)`,
        payload: {
          from_state: 'Hibernated',
          to_state: 'Running',
          engine_mode: target.engine_mode,
          interaction_mode: 'observe',
          url: target.url,
          rss_mb: 146,
          checkpoint_rev: restoredRev,
        },
      });
    },
    [daemonClient]
  );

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

  // Global Control Deck keyboard shortcuts (1-9 Takeover, Esc Resume/Close, [/] density, f filter, e events, Space pause)
  useEffect(() => {
    const onKeyDown = (event: KeyboardEvent) => {
      if (event.metaKey || event.ctrlKey || event.altKey) {
        return;
      }

      if (event.key === 'Escape') {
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
        if (focusedTakeoverHandId) {
          event.preventDefault();
          void handleResume(focusedTakeoverHandId, '', true);
          return;
        }
        return;
      }

      if (
        event.key.toLowerCase() === 'e' &&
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

      if (event.key === ' ' && selectedHandId) {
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

  const swarmPct = Math.round(
    (activeSwarmRun.completed / Math.max(1, activeSwarmRun.total)) * 100
  );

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
        edition={licenseStatus.edition}
        gridLayout={gridLayout}
        dataSourceMode={dataSourceMode}
        daemonConfig={daemonConfig}
        liveError={liveError}
        onGridLayoutChange={(layout) => {
          setGridLayout(layout);
          setPage(0);
        }}
        onDataSourceModeChange={setDataSourceMode}
        onDaemonConfigChange={handleDaemonConfigChange}
        onRetryLive={() => {
          void probeDaemon(true);
        }}
        onOpenCommercialDrawer={() => setCommercialDrawerOpen(true)}
        onOpenSwarmLauncher={() => setSwarmLauncherOpen(true)}
        onOpenEventTimeline={() => setEventTimelineOpen(true)}
      />

      <main className="desk-main">
        <SwarmGrid
          hands={hands}
          visibleHands={visibleHands}
          gridLayout={gridLayout}
          filter={filter}
          page={safePage}
          totalPages={totalPages}
          selectedHandId={selectedHandId}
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
          onTogglePauseAll={handleTogglePauseAll}
          onToggleMultiCursor={() => setMultiCursorOpen((prev) => !prev)}
          onOpenSwarmLauncher={() => setSwarmLauncherOpen(true)}
          onOpenCommercialDrawer={() => setCommercialDrawerOpen(true)}
        />
      </main>

      <footer className="desk-footer">
        <button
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
        </button>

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
          <span>
            <span className="kbd">Space</span>Pause
          </span>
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
      </footer>

      <TakeoverModal
        hand={focusedTakeoverHand}
        connectionMode={connectionMode}
        onResume={handleResume}
        onDismiss={() => setFocusedTakeoverHandId(null)}
        onSendInputEvent={handleTakeoverInputEvent}
      />

      <EventTimeline
        open={eventTimelineOpen}
        events={events}
        auditRecords={auditRecords}
        connectionMode={connectionMode}
        onClose={() => setEventTimelineOpen(false)}
        onRefreshAudit={handleRefreshAudit}
        onClearEvents={handleClearEvents}
      />

      <SwarmLauncherModal
        open={swarmLauncherOpen}
        edition={licenseStatus.edition}
        activeRun={activeSwarmRun}
        connectionMode={connectionMode}
        onClose={() => setSwarmLauncherOpen(false)}
        onLaunch={handleLaunchSwarm}
      />

      <CommercialDrawer
        open={commercialDrawerOpen}
        licenseStatus={licenseStatus}
        onClose={() => setCommercialDrawerOpen(false)}
        onPreviewEdition={handlePreviewEdition}
      />
    </div>
  );
}

export default App;
