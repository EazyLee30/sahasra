import { useCallback, useEffect, useMemo, useState } from 'react';
import { CommercialDrawer } from './components/CommercialDrawer';
import { HeaderBar } from './components/HeaderBar';
import { SwarmGrid, type HandFilter } from './components/SwarmGrid';
import {
  buildLicenseStatus,
  computeDemoHealth,
  INITIAL_DEMO_EVENTS,
  INITIAL_DEMO_HANDS,
  INITIAL_DEMO_SWARM,
} from './data/demo-fixtures';
import {
  defaultDaemonConfig,
  fetchLiveDaemonSnapshot,
  isTauriRuntime,
  requestLiveResume,
  requestLiveTakeover,
  type DaemonClientConfig,
} from './lib/daemon-client';
import type {
  DaemonConnectionState,
  DaemonEvent,
  DataSourceMode,
  Edition,
  GridLayout,
  HandSummary,
  HealthResponse,
  LicenseStatusResponse,
  SwarmSummary,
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

function formatEventSummary(event: DaemonEvent | undefined): string {
  if (!event) {
    return 'Waiting for control plane events…';
  }
  const handPrefix = event.hand_id ? `${event.hand_id} · ` : '';
  switch (event.type) {
    case 'takeover.acquired':
      return `${handPrefix}takeover.acquired (zero_restart=${String(event.payload.zero_restart)})`;
    case 'takeover.released':
      return `${handPrefix}takeover.released → rev #${event.payload.new_snapshot_rev}${
        event.payload.human_note ? ` · "${event.payload.human_note}"` : ''
      }`;
    case 'takeover.requested':
      return `${handPrefix}takeover.requested (${event.payload.category}: ${event.payload.reason})`;
    case 'hand.state_changed':
      return `${handPrefix}${event.payload.from_state} → ${event.payload.to_state}${
        event.payload.reason ? ` (${event.payload.reason})` : ''
      }`;
    case 'cursor.action':
      return `${handPrefix}${event.payload.agent_label} ${event.payload.action} ${
        event.payload.target_ref ?? ''
      }`;
    case 'cursor.moved':
      return `${handPrefix}${event.payload.agent_label} cursor (${event.payload.x}, ${event.payload.y})`;
    case 'swarm.progress':
      return `swarm ${event.payload.swarm_id} ${event.payload.completed}/${event.payload.total} (${event.payload.status})`;
    case 'budget.warning':
    case 'budget.critical':
    case 'budget.action_taken':
      return `ram ${event.payload.used_mb}/${event.payload.limit_mb} MB (${event.payload.watermark})`;
  }
}

export function App() {
  const initialLiveConfigured = Boolean(import.meta.env.VITE_SAHASRA_DAEMON_URL?.trim());

  const [dataSourceMode, setDataSourceMode] = useState<DataSourceMode>(
    initialLiveConfigured ? 'live' : 'demo'
  );
  const [daemonConfig, setDaemonConfig] = useState<DaemonClientConfig>(() =>
    defaultDaemonConfig()
  );
  const [connectionState, setConnectionState] = useState<DaemonConnectionState>(
    initialLiveConfigured ? 'reconnecting' : 'demo'
  );
  const [liveError, setLiveError] = useState<string | null>(null);

  const [hands, setHands] = useState<HandSummary[]>(INITIAL_DEMO_HANDS);
  const [liveHealth, setLiveHealth] = useState<HealthResponse | null>(null);
  const [swarm] = useState<SwarmSummary>(INITIAL_DEMO_SWARM);
  const [events, setEvents] = useState<DaemonEvent[]>(INITIAL_DEMO_EVENTS);

  const [licenseStatus, setLicenseStatus] = useState<LicenseStatusResponse>(() =>
    buildLicenseStatus('community')
  );
  const [commercialDrawerOpen, setCommercialDrawerOpen] = useState(false);

  const [gridLayout, setGridLayout] = useState<GridLayout>('3x2');
  const [filter, setFilter] = useState<HandFilter>('all');
  const [page, setPage] = useState(0);
  const [selectedHandId, setSelectedHandId] = useState<string | null>('h1');
  const [focusedTakeoverHandId, setFocusedTakeoverHandId] = useState<string | null>(null);
  const [allPaused, setAllPaused] = useState(false);

  const pushEvent = useCallback((event: Omit<DaemonEvent, 'seq' | 'ts'>) => {
    setEvents((prev) => {
      const nextSeq = (prev[0]?.seq ?? 1090) + 1;
      const stamped = {
        ...event,
        seq: nextSeq,
        ts: new Date().toISOString(),
      } as DaemonEvent;
      return [stamped, ...prev].slice(0, 24);
    });
  }, []);

  const probeLiveDaemon = useCallback(async () => {
    setConnectionState((prev) => (prev === 'online' ? 'online' : 'reconnecting'));
    try {
      const snapshot = await fetchLiveDaemonSnapshot(daemonConfig);
      setLiveHealth(snapshot.health);
      if (snapshot.hands && snapshot.hands.length > 0) {
        setHands(snapshot.hands);
      }
      if (snapshot.license) {
        setLicenseStatus(snapshot.license);
      }
      setConnectionState('online');
      setLiveError(null);
    } catch (err) {
      const message = err instanceof Error ? err.message : 'Unable to reach sahasrad';
      const endpointLabel = isTauriRuntime()
        ? 'local UDS socket'
        : `${daemonConfig.baseUrl}/v1/health`;
      setConnectionState('offline');
      setLiveError(
        `Daemon unreachable via ${endpointLabel} (${message}). Showing cached state.`
      );
    }
  }, [daemonConfig]);

  useEffect(() => {
    if (dataSourceMode === 'demo') {
      setConnectionState('demo');
      setLiveError(null);
      return;
    }

    void probeLiveDaemon();
    const timer = window.setInterval(() => {
      void probeLiveDaemon();
    }, 5000);

    return () => window.clearInterval(timer);
  }, [dataSourceMode, probeLiveDaemon]);

  // Subtle live cursor telemetry simulation in local preview fixture mode
  useEffect(() => {
    if (dataSourceMode !== 'demo' || allPaused || focusedTakeoverHandId) {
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
  }, [dataSourceMode, allPaused, focusedTakeoverHandId]);

  const health: HealthResponse = useMemo(() => {
    if (dataSourceMode === 'live' && liveHealth) {
      return {
        ...liveHealth,
        edition: licenseStatus.edition,
      };
    }
    return computeDemoHealth(hands, licenseStatus.edition);
  }, [dataSourceMode, liveHealth, hands, licenseStatus.edition]);

  const filteredHands = useMemo(() => {
    const filtered = hands.filter((hand) => {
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

    // Prioritize Takeover/Approval cards cleanly when viewing the Takeover filter
    return filtered;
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

  const handleTakeover = useCallback(
    async (handId: string) => {
      const target = hands.find((h) => h.hand_id === handId);
      if (!target) {
        return;
      }

      if (target.state === 'Hibernated') {
        // Wake first, then enter takeover seamlessly
        setHands((prev) =>
          prev.map((h) =>
            h.hand_id === handId
              ? {
                  ...h,
                  state: 'Paused',
                  pause_reason: 'Takeover',
                  interaction_mode: 'takeover',
                  rss_mb: h.rss_mb > 0 ? h.rss_mb : 148,
                  takeover_token: h.takeover_token ?? `tk_${handId}_${Date.now().toString(36)}`,
                  takeover_reason: 'Session resumed directly into Zero-restart Takeover.',
                  updated_at: new Date().toISOString(),
                }
              : h
          )
        );
      } else {
        const token = target.takeover_token ?? `tk_${handId}_${Date.now().toString(36)}`;
        setHands((prev) =>
          prev.map((h) =>
            h.hand_id === handId
              ? {
                  ...h,
                  state: 'Paused',
                  pause_reason: 'Takeover',
                  interaction_mode: 'takeover',
                  takeover_token: token,
                  agent_queue_depth: h.agent_queue_depth ?? 1,
                  updated_at: new Date().toISOString(),
                }
              : h
          )
        );
      }

      setSelectedHandId(handId);
      setFocusedTakeoverHandId(handId);

      pushEvent({
        type: 'takeover.acquired',
        hand_id: handId,
        payload: {
          owner_client: 'sahasra-desk',
          takeover_token: target.takeover_token ?? `tk_${handId}`,
          agent_queue_depth: target.agent_queue_depth ?? 1,
          zero_restart: true,
        },
      });

      if (dataSourceMode === 'live' && connectionState === 'online') {
        try {
          await requestLiveTakeover(daemonConfig, handId);
        } catch (err) {
          setLiveError(
            err instanceof Error ? `Takeover API warning: ${err.message}` : 'Takeover API failed'
          );
        }
      }
    },
    [hands, dataSourceMode, connectionState, daemonConfig, pushEvent]
  );

  const handleResume = useCallback(
    async (handId: string, humanNote: string, refreshSnapshot: boolean) => {
      const target = hands.find((h) => h.hand_id === handId);
      if (!target) {
        return;
      }

      const nextRev = refreshSnapshot ? target.snapshot_rev + 1 : target.snapshot_rev;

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
                snapshot_rev: nextRev,
                last_action: humanNote.trim()
                  ? `resumed · rev #${nextRev}`
                  : `snapshot rev #${nextRev}`,
                updated_at: new Date().toISOString(),
              }
            : h
        )
      );

      setFocusedTakeoverHandId((current) => (current === handId ? null : current));

      pushEvent({
        type: 'takeover.released',
        hand_id: handId,
        payload: {
          released_by: 'sahasra-desk',
          human_note: humanNote.trim() || null,
          new_snapshot_rev: nextRev,
          url: target.url,
        },
      });

      if (dataSourceMode === 'live' && connectionState === 'online') {
        try {
          await requestLiveResume(daemonConfig, handId, humanNote, refreshSnapshot);
        } catch (err) {
          setLiveError(
            err instanceof Error ? `Resume API warning: ${err.message}` : 'Resume API failed'
          );
        }
      }
    },
    [hands, dataSourceMode, connectionState, daemonConfig, pushEvent]
  );

  const handleWakeHand = useCallback(
    async (handId: string) => {
      const target = hands.find((h) => h.hand_id === handId);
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

      pushEvent({
        type: 'hand.state_changed',
        hand_id: handId,
        payload: {
          from_state: 'Hibernated',
          to_state: 'Running',
          engine_mode: target.engine_mode,
          interaction_mode: 'observe',
          url: target.url,
          rss_mb: 146,
          reason: 'Session Resume checkpoint restored',
        },
      });

      if (dataSourceMode === 'live' && connectionState === 'online') {
        try {
          await requestLiveResume(daemonConfig, handId, '', true);
        } catch (err) {
          setLiveError(
            err instanceof Error ? `Wake API warning: ${err.message}` : 'Wake API failed'
          );
        }
      }
    },
    [hands, dataSourceMode, connectionState, daemonConfig, pushEvent]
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
      return next;
    });
  }, []);

  const handlePreviewEdition = useCallback(
    (edition: Edition, options?: { licenseId?: string | null; note?: string }) => {
      setLicenseStatus(buildLicenseStatus(edition, options));
    },
    []
  );

  // Global Control Deck keyboard shortcuts (1-9 Takeover, Esc Resume/Close, [/] density, f filter, Space pause)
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
        if (focusedTakeoverHandId) {
          event.preventDefault();
          void handleResume(focusedTakeoverHandId, '', true);
          return;
        }
        return;
      }

      if (commercialDrawerOpen || focusedTakeoverHandId || isEditableElement(event.target)) {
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
        const selected = hands.find((h) => h.hand_id === selectedHandId);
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
    focusedTakeoverHandId,
    visibleHands,
    gridLayout,
    selectedHandId,
    hands,
    handleTakeover,
    handleResume,
  ]);

  const swarmPct = Math.round((swarm.completed / Math.max(1, swarm.total)) * 100);

  return (
    <div className="desk-shell">
      <HeaderBar
        health={health}
        connectionState={connectionState}
        runningCount={runningCount}
        takeoverCount={takeoverCount}
        hibernatedCount={hibernatedCount}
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
        onDaemonConfigChange={setDaemonConfig}
        onRetryLive={() => {
          void probeLiveDaemon();
        }}
        onOpenCommercialDrawer={() => setCommercialDrawerOpen(true)}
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
          focusedTakeoverHand={focusedTakeoverHand}
          allPaused={allPaused}
          edition={licenseStatus.edition}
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
          onDismissTakeoverModal={() => setFocusedTakeoverHandId(null)}
          onWakeHand={(handId) => {
            void handleWakeHand(handId);
          }}
          onTogglePauseAll={handleTogglePauseAll}
          onOpenCommercialDrawer={() => setCommercialDrawerOpen(true)}
        />
      </main>

      <footer className="desk-footer">
        <div className="swarm-progress-strip">
          <span className="swarm-progress-label">SWARM / {swarm.name}</span>
          <div className="swarm-progress-bar" aria-label="Swarm progress">
            <div className="swarm-progress-fill" style={{ width: `${swarmPct}%` }} />
          </div>
          <span className="swarm-progress-count">
            {swarm.completed} / {swarm.total}
          </span>
        </div>

        <div className="event-ticker" title={formatEventSummary(events[0])}>
          {formatEventSummary(events[0])}
        </div>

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
        </div>
      </footer>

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
