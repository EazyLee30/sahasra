import { useEffect, useMemo, useRef, useState } from 'react';
import type {
  AuditRecordDto,
  ConnectionMode,
  DaemonEventCategory,
  DaemonEventDto,
  DaemonEventLevel,
} from '../types/control-plane';
import { auditRecordToEventDto } from '../lib/daemon-client';

export interface EventTimelineProps {
  open: boolean;
  events: DaemonEventDto[];
  auditRecords: AuditRecordDto[];
  connectionMode: ConnectionMode;
  onClose: () => void;
  onRefreshAudit?: () => void | Promise<void>;
  onClearEvents?: () => void;
}

type CategoryFilter = 'all' | DaemonEventCategory;
type LevelFilter = 'all' | DaemonEventLevel;

const CATEGORY_OPTIONS: readonly { id: CategoryFilter; label: string }[] = [
  { id: 'all', label: 'All' },
  { id: 'hand', label: 'Hand' },
  { id: 'takeover', label: 'Takeover' },
  { id: 'swarm', label: 'Swarm' },
  { id: 'dag', label: 'DAG' },
  { id: 'schedule', label: 'Schedule' },
  { id: 'script', label: 'Scripts' },
  { id: 'system', label: 'OTA / Reload' },
  { id: 'engine', label: 'Engine' },
  { id: 'proxy', label: 'Proxy' },
  { id: 'audit', label: 'Audit' },
  { id: 'ram', label: 'RAM' },
  { id: 'cursor', label: 'Cursor' },
];

const LEVEL_OPTIONS: readonly { id: LevelFilter; label: string }[] = [
  { id: 'all', label: 'All' },
  { id: 'info', label: 'Info' },
  { id: 'warn', label: 'Warn' },
  { id: 'error', label: 'Error' },
];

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

function parseTimestampMs(ts: string): number {
  const parsed = Date.parse(ts);
  return Number.isNaN(parsed) ? 0 : parsed;
}

function formatEventTime(ts: string): string {
  const date = new Date(ts);
  if (Number.isNaN(date.getTime())) {
    return ts;
  }
  const hh = String(date.getHours()).padStart(2, '0');
  const mm = String(date.getMinutes()).padStart(2, '0');
  const ss = String(date.getSeconds()).padStart(2, '0');
  const ms = String(date.getMilliseconds()).padStart(3, '0');
  return `${hh}:${mm}:${ss}.${ms}`;
}

export function EventTimeline({
  open,
  events,
  auditRecords,
  connectionMode,
  onClose,
  onRefreshAudit,
  onClearEvents,
}: EventTimelineProps) {
  const [categoryFilter, setCategoryFilter] = useState<CategoryFilter>('all');
  const [levelFilter, setLevelFilter] = useState<LevelFilter>('all');
  const [searchQuery, setSearchQuery] = useState('');
  const [paused, setPaused] = useState(false);
  const [pausedSnapshot, setPausedSnapshot] = useState<DaemonEventDto[] | null>(null);
  const [selectedEventId, setSelectedEventId] = useState<string | null>(null);
  const [refreshingAudit, setRefreshingAudit] = useState(false);
  const [copiedPayload, setCopiedPayload] = useState(false);

  const copyTimerRef = useRef<ReturnType<typeof setTimeout> | null>(null);

  useEffect(() => {
    if (!open) {
      setPaused(false);
      setPausedSnapshot(null);
    }
  }, [open]);

  useEffect(() => {
    return () => {
      if (copyTimerRef.current !== null) {
        clearTimeout(copyTimerRef.current);
      }
    };
  }, []);

  const mergedEvents = useMemo(() => {
    const byId = new Map<string, DaemonEventDto>();

    for (const ev of events) {
      byId.set(ev.id, ev);
    }

    auditRecords.forEach((record, index) => {
      const converted = auditRecordToEventDto(record, -(index + 1));
      if (!byId.has(converted.id)) {
        byId.set(converted.id, converted);
      }
    });

    return Array.from(byId.values()).sort((a, b) => {
      const timeDiff = parseTimestampMs(b.ts) - parseTimestampMs(a.ts);
      if (timeDiff !== 0) {
        return timeDiff;
      }
      return b.seq - a.seq;
    });
  }, [events, auditRecords]);

  const displayedEvents = paused && pausedSnapshot ? pausedSnapshot : mergedEvents;

  const queuedWhilePausedCount = useMemo(() => {
    if (!paused || !pausedSnapshot) {
      return 0;
    }
    const frozenIds = new Set(pausedSnapshot.map((ev) => ev.id));
    let count = 0;
    for (const ev of mergedEvents) {
      if (!frozenIds.has(ev.id)) {
        count += 1;
      }
    }
    return count;
  }, [paused, pausedSnapshot, mergedEvents]);

  const categoryCounts = useMemo(() => {
    const counts: Record<CategoryFilter, number> = {
      all: displayedEvents.length,
      hand: 0,
      takeover: 0,
      swarm: 0,
      dag: 0,
      schedule: 0,
      script: 0,
      system: 0,
      engine: 0,
      proxy: 0,
      audit: 0,
      ram: 0,
      cursor: 0,
    };
    for (const ev of displayedEvents) {
      counts[ev.category] += 1;
    }
    return counts;
  }, [displayedEvents]);

  const filteredEvents = useMemo(() => {
    const query = searchQuery.trim().toLowerCase();
    return displayedEvents.filter((ev) => {
      if (categoryFilter !== 'all' && ev.category !== categoryFilter) {
        return false;
      }
      if (levelFilter !== 'all' && ev.level !== levelFilter) {
        return false;
      }
      if (!query) {
        return true;
      }
      const handMatch = (ev.hand_id ?? '').toLowerCase().includes(query);
      const typeMatch = ev.type.toLowerCase().includes(query);
      const summaryMatch = ev.summary.toLowerCase().includes(query);
      return handMatch || typeMatch || summaryMatch;
    });
  }, [displayedEvents, categoryFilter, levelFilter, searchQuery]);

  const selectedEvent = useMemo(() => {
    if (filteredEvents.length === 0) {
      return null;
    }
    if (selectedEventId) {
      const found = filteredEvents.find((ev) => ev.id === selectedEventId);
      if (found) {
        return found;
      }
    }
    return filteredEvents[0] ?? null;
  }, [filteredEvents, selectedEventId]);

  if (!open) {
    return null;
  }

  const handleTogglePause = () => {
    if (paused) {
      setPaused(false);
      setPausedSnapshot(null);
    } else {
      setPausedSnapshot(mergedEvents);
      setPaused(true);
    }
  };

  const handleRefreshAudit = async () => {
    if (!onRefreshAudit || refreshingAudit) {
      return;
    }
    setRefreshingAudit(true);
    try {
      await onRefreshAudit();
    } finally {
      setRefreshingAudit(false);
    }
  };

  const handleClear = () => {
    if (!onClearEvents) {
      return;
    }
    setPaused(false);
    setPausedSnapshot(null);
    setSelectedEventId(null);
    onClearEvents();
  };

  const handleCopyPayload = async () => {
    if (!selectedEvent) {
      return;
    }
    if (copyTimerRef.current !== null) {
      clearTimeout(copyTimerRef.current);
    }
    try {
      if (
        typeof navigator !== 'undefined' &&
        typeof navigator.clipboard?.writeText === 'function'
      ) {
        await navigator.clipboard.writeText(JSON.stringify(selectedEvent.payload, null, 2));
        setCopiedPayload(true);
        copyTimerRef.current = setTimeout(() => {
          setCopiedPayload(false);
          copyTimerRef.current = null;
        }, 1600);
      }
    } catch {
      setCopiedPayload(false);
    }
  };

  const hasActiveFilters =
    categoryFilter !== 'all' || levelFilter !== 'all' || searchQuery.trim().length > 0;

  return (
    <div
      className="drawer-backdrop"
      role="dialog"
      aria-modal="true"
      aria-labelledby="event-timeline-title"
      onClick={onClose}
    >
      <aside className="event-timeline-drawer" onClick={(e) => e.stopPropagation()}>
        <div className="drawer-header event-timeline-header">
          <div>
            <div className="event-timeline-title-row">
              <h2 id="event-timeline-title" className="drawer-title">
                Event &amp; Audit Timeline
              </h2>
              <span
                className={`event-timeline-mode-badge event-timeline-mode-badge--${connectionMode}`}
              >
                {connectionModeLabel(connectionMode)}
              </span>
            </div>
            <p className="drawer-subtitle">
              {displayedEvents.length} merged events · {auditRecords.length} audit records
              {paused ? ' · Stream paused for inspection' : ' · Live tail'}
            </p>
          </div>

          <div className="event-timeline-header-actions">
            <button
              type="button"
              className={`btn btn--xs ${paused ? 'btn--gold' : ''}`}
              onClick={handleTogglePause}
              aria-pressed={paused}
            >
              <span>{paused ? 'Resume Stream' : 'Pause Stream'}</span>
              {paused && queuedWhilePausedCount > 0 && (
                <span className="event-timeline-queued-badge">+{queuedWhilePausedCount}</span>
              )}
            </button>

            {onRefreshAudit && (
              <button
                type="button"
                className="btn btn--xs btn--jade"
                onClick={() => {
                  void handleRefreshAudit();
                }}
                disabled={refreshingAudit}
              >
                {refreshingAudit ? 'Refreshing…' : 'Refresh Audit'}
              </button>
            )}

            {onClearEvents && (
              <button type="button" className="btn btn--xs" onClick={handleClear}>
                Clear
              </button>
            )}

            <button type="button" className="btn btn--xs" onClick={onClose}>
              Close (Esc)
            </button>
          </div>
        </div>

        <div className="event-timeline-controls">
          <div
            className="event-timeline-categories"
            role="group"
            aria-label="Filter events by category"
          >
            {CATEGORY_OPTIONS.map((opt) => (
              <button
                key={opt.id}
                type="button"
                className={`filter-pill ${
                  categoryFilter === opt.id ? 'filter-pill--active' : ''
                }`}
                onClick={() => setCategoryFilter(opt.id)}
                aria-pressed={categoryFilter === opt.id}
              >
                <span>{opt.label}</span>
                <span className="event-timeline-pill-count">{categoryCounts[opt.id]}</span>
              </button>
            ))}
          </div>

          <div className="event-timeline-filter-row">
            <div className="segmented" role="group" aria-label="Filter events by level">
              {LEVEL_OPTIONS.map((opt) => (
                <button
                  key={opt.id}
                  type="button"
                  className={`segmented-btn ${
                    levelFilter === opt.id ? 'segmented-btn--active' : ''
                  }`}
                  onClick={() => setLevelFilter(opt.id)}
                  aria-pressed={levelFilter === opt.id}
                >
                  {opt.label}
                </button>
              ))}
            </div>

            <div className="event-timeline-search-wrap">
              <input
                type="search"
                className="event-timeline-search"
                value={searchQuery}
                onChange={(e) => setSearchQuery(e.target.value)}
                placeholder="Search hand_id, type, or summary…"
                aria-label="Search timeline events"
              />
              {searchQuery && (
                <button
                  type="button"
                  className="btn btn--xs event-timeline-search-clear"
                  onClick={() => setSearchQuery('')}
                  aria-label="Clear search query"
                >
                  ×
                </button>
              )}
            </div>
          </div>
        </div>

        <div className="event-timeline-body">
          <div className="event-timeline-list" role="list" aria-label="Timeline entries">
            {filteredEvents.length === 0 ? (
              <div className="event-timeline-empty">
                <p className="event-timeline-empty-title">No matching events</p>
                <p className="event-timeline-empty-desc">
                  {hasActiveFilters
                    ? 'Adjust your category, level, or search query to inspect more control-plane traffic.'
                    : 'Events from hands, takeovers, swarms, and audit logs will stream here automatically.'}
                </p>
                {hasActiveFilters && (
                  <button
                    type="button"
                    className="btn btn--xs btn--gold"
                    onClick={() => {
                      setCategoryFilter('all');
                      setLevelFilter('all');
                      setSearchQuery('');
                    }}
                  >
                    Reset Filters
                  </button>
                )}
              </div>
            ) : (
              filteredEvents.map((ev) => {
                const isSelected = selectedEvent?.id === ev.id;
                return (
                  <button
                    key={ev.id}
                    type="button"
                    role="listitem"
                    className={[
                      'event-timeline-row',
                      `event-timeline-row--level-${ev.level}`,
                      isSelected ? 'event-timeline-row--selected' : '',
                    ]
                      .filter(Boolean)
                      .join(' ')}
                    onClick={() => setSelectedEventId(ev.id)}
                    aria-current={isSelected ? 'true' : undefined}
                  >
                    <div className="event-timeline-row-top">
                      <span
                        className={`event-level-badge event-level-badge--${ev.level}`}
                      >
                        {ev.level.toUpperCase()}
                      </span>
                      <span
                        className={`event-category-badge event-category-badge--${ev.category}`}
                      >
                        {ev.category}
                      </span>
                      <code className="event-type-code">{ev.type}</code>
                      {ev.hand_id && (
                        <span className="event-hand-chip">{ev.hand_id}</span>
                      )}
                      <span className="event-ts">{formatEventTime(ev.ts)}</span>
                    </div>
                    <div className="event-summary">{ev.summary}</div>
                  </button>
                );
              })
            )}
          </div>

          <section
            className="event-timeline-inspector"
            aria-label="Selected event payload preview"
          >
            <div className="event-timeline-inspector-header">
              <h3 className="inspector-section-title">Structured Payload</h3>
              {selectedEvent && (
                <button
                  type="button"
                  className="btn btn--xs"
                  onClick={() => {
                    void handleCopyPayload();
                  }}
                >
                  {copiedPayload ? 'Copied JSON' : 'Copy JSON'}
                </button>
              )}
            </div>

            {selectedEvent ? (
              <>
                <div className="inspector-kv-list event-timeline-kv">
                  <div className="inspector-kv">
                    <span className="inspector-k">Event ID</span>
                    <span className="inspector-v">{selectedEvent.id}</span>
                  </div>
                  <div className="inspector-kv">
                    <span className="inspector-k">Type</span>
                    <span className="inspector-v">{selectedEvent.type}</span>
                  </div>
                  <div className="inspector-kv">
                    <span className="inspector-k">Category / Level</span>
                    <span className="inspector-v">
                      {selectedEvent.category} · {selectedEvent.level}
                    </span>
                  </div>
                  <div className="inspector-kv">
                    <span className="inspector-k">Hand</span>
                    <span className="inspector-v">{selectedEvent.hand_id ?? 'global'}</span>
                  </div>
                  <div className="inspector-kv">
                    <span className="inspector-k">Timestamp</span>
                    <span className="inspector-v">{selectedEvent.ts}</span>
                  </div>
                </div>

                <pre className="event-payload-pre">
                  <code>{JSON.stringify(selectedEvent.payload, null, 2)}</code>
                </pre>
              </>
            ) : (
              <div className="event-timeline-inspector-empty">
                Select a timeline row to inspect its structured JSON payload.
              </div>
            )}
          </section>
        </div>
      </aside>
    </div>
  );
}
