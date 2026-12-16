import { useState, type ReactNode } from 'react';
import {
  GRID_PREVIEW_LIMIT,
  GridPreview,
  previewSlots,
  useVisibleWindow,
  type PreviewSubscription,
} from './GridPreview';
import type {
  CursorColorToken,
  Edition,
  GridLayout,
  HandSummary,
  MultiCursorGroupDto,
} from '../types/control-plane';
import { editionRank } from '../data/demo-fixtures';

export type HandFilter = 'all' | 'takeover' | 'running' | 'hibernated';

export interface SwarmGridProps {
  demo: boolean;
  subscribePreview?: PreviewSubscription;
  previewsPaused?: boolean;
  hands: HandSummary[];
  visibleHands: HandSummary[];
  gridLayout: GridLayout;
  filter: HandFilter;
  page: number;
  totalPages: number;
  selectedHandId: string | null;
  busyHandId?: string | null;
  allPaused: boolean;
  edition: Edition;
  multiCursorOpen: boolean;
  multiCursorGroup: MultiCursorGroupDto;
  multiCursorBar?: ReactNode;
  onNewHand: () => void;
  onInspectHand: (handId: string) => void;
  onRefresh?: () => void;
  onFilterChange: (filter: HandFilter) => void;
  onPageChange: (page: number) => void;
  onSelectHand: (handId: string) => void;
  onTakeover: (handId: string) => void;
  onResume: (handId: string, humanNote: string, refreshSnapshot: boolean) => void;
  onWakeHand: (handId: string) => void;
  onHibernateHand: (handId: string) => void;
  onMigrateHand: (handId: string, targetMode: 'eco' | 'full') => void;
  onTogglePauseAll: () => void;
  onToggleMultiCursor: () => void;
  onOpenCommercialDrawer: () => void;
}

function formatHostPath(url: string): string {
  if (url.startsWith('exec://')) {
    return url;
  }
  try {
    const parsed = new URL(url);
    const path = parsed.pathname === '/' ? '' : parsed.pathname;
    return parsed.host ? `${parsed.host}${path}` : url;
  } catch {
    return url;
  }
}

function statusDotClass(hand: HandSummary): string {
  if (
    hand.state === 'Paused' &&
    (hand.pause_reason === 'Takeover' || hand.pause_reason === 'Approval')
  ) {
    return 'status-dot--amber';
  }
  if (hand.state === 'Running') {
    return 'status-dot--jade';
  }
  if (hand.state === 'Failed') {
    return 'status-dot--crimson';
  }
  return 'status-dot--slate';
}

function actionChipTone(hand: HandSummary): CursorColorToken | 'muted' {
  if (hand.state === 'Paused' && hand.pause_reason === 'Takeover') {
    return 'amber';
  }
  if (hand.state === 'Hibernated') {
    return 'muted';
  }
  if (hand.engine_mode === 'cli') {
    return 'jade';
  }
  return hand.cursor?.color_token ?? 'jade';
}

function policyShortLabel(policy: HandSummary['policy']): string {
  switch (policy) {
    case 'autonomous':
      return 'AUTO';
    case 'supervised':
      return 'SUPV';
    case 'human_only':
      return 'HUMAN';
  }
}

function engineBadgeLabel(mode: HandSummary['engine_mode']): string {
  switch (mode) {
    case 'full':
      return 'FULL';
    case 'eco':
      return 'ECO';
    case 'cli':
      return 'CLI';
  }
}

function VirtualCursor({
  xPct,
  yPct,
  colorToken,
  label,
}: {
  xPct: number;
  yPct: number;
  colorToken: CursorColorToken;
  label: string;
}) {
  return (
    <div
      className={`virtual-cursor cursor-color--${colorToken}`}
      style={{
        left: `${Math.max(6, Math.min(86, xPct))}%`,
        top: `${Math.max(10, Math.min(82, yPct))}%`,
      }}
      aria-hidden="true"
    >
      <span className="virtual-cursor-ripple" />
      <svg className="virtual-cursor-arrow" viewBox="0 0 14 16" fill="none">
        <path d="M1 1l4 13 3-4.5 5-1.5L1 1Z" fill="currentColor" />
      </svg>
      <span className="virtual-cursor-tag">{label}</span>
    </div>
  );
}

export function SwarmGrid({
  demo,
  subscribePreview,
  previewsPaused = false,
  hands,
  visibleHands,
  gridLayout,
  filter,
  page,
  totalPages,
  selectedHandId,
  busyHandId = null,
  allPaused,
  edition,
  multiCursorOpen,
  multiCursorGroup,
  multiCursorBar,
  onNewHand,
  onInspectHand,
  onRefresh,
  onFilterChange,
  onPageChange,
  onSelectHand,
  onTakeover,
  onResume,
  onWakeHand,
  onHibernateHand,
  onMigrateHand,
  onTogglePauseAll,
  onToggleMultiCursor,
  onOpenCommercialDrawer,
}: SwarmGridProps) {
  const [previewsEnabled, setPreviewsEnabled] = useState(false);
  const windowVisible = useVisibleWindow();
  const slots = previewSlots(visibleHands);
  const showPreviews = !demo && previewsEnabled && windowVisible && !previewsPaused;
  const takeoverTotal = hands.filter(
    (h) => h.state === 'Paused' && (h.pause_reason === 'Takeover' || h.pause_reason === 'Approval')
  ).length;
  const runningTotal = hands.filter((h) => h.state === 'Running').length;
  const hibernatedTotal = hands.filter((h) => h.state === 'Hibernated').length;

  const hasPro = editionRank(edition) >= editionRank('pro');
  const hasTeam = editionRank(edition) >= editionRank('team');
  const syncEnabled = multiCursorGroup.sync_enabled;
  const showSyncMarkers = multiCursorOpen || syncEnabled;

  return (
    <>
      <section className="swarm-toolbar" aria-label="Swarm grid controls">
        <div className="toolbar-left">
          <button
            type="button"
            className={`filter-pill ${filter === 'all' ? 'filter-pill--active' : ''}`}
            onClick={() => onFilterChange('all')}
          >
            All ({hands.length})
          </button>
          <button
            type="button"
            className={`filter-pill ${
              filter === 'takeover'
                ? 'filter-pill--active'
                : takeoverTotal > 0
                  ? 'filter-pill--alert'
                  : ''
            }`}
            onClick={() => onFilterChange(filter === 'takeover' ? 'all' : 'takeover')}
          >
            Takeover ({takeoverTotal})
          </button>
          <button
            type="button"
            className={`filter-pill ${filter === 'running' ? 'filter-pill--active' : ''}`}
            onClick={() => onFilterChange('running')}
          >
            Running ({runningTotal})
          </button>
          <button
            type="button"
            className={`filter-pill ${filter === 'hibernated' ? 'filter-pill--active' : ''}`}
            onClick={() => onFilterChange('hibernated')}
          >
            Hibernated ({hibernatedTotal})
          </button>
        </div>

        <div className="toolbar-right">
          {!demo && subscribePreview && (
            <button
              type="button"
              className={`btn${previewsEnabled ? ' btn--jade' : ''}`}
              aria-pressed={previewsEnabled}
              disabled={!previewsEnabled && slots.size === 0}
              onClick={() => setPreviewsEnabled(on => !on)}
              title={`Show up to ${GRID_PREVIEW_LIMIT} running Chromium sessions on this page`}
            >
              Live previews{previewsEnabled ? (showPreviews ? ` · ${slots.size}` : ' · Paused') : ''}
            </button>
          )}
          <button type="button" className="btn btn--jade" disabled={busyHandId !== null} onClick={onNewHand}>
            + New Hand
          </button>
          {onRefresh && (
            <button type="button" className="btn" disabled={busyHandId !== null} onClick={onRefresh}>
              Refresh Hands
            </button>
          )}
          {demo && (
          <button
            type="button"
            className={`tier-preview-chip ${
              multiCursorOpen || syncEnabled ? 'tier-preview-chip--active' : ''
            }`}
            onClick={onToggleMultiCursor}
            aria-expanded={multiCursorOpen}
            title="Toggle Semantic Multi-Cursor broadcast toolbar"
          >
            <span>Multi-Cursor Sync</span>
            {syncEnabled ? (
              <span className="tier-tag tier-tag--sync-on">
                SYNC · {multiCursorGroup.follower_hand_ids.length}
              </span>
            ) : (
              <span className={`tier-tag ${hasPro ? 'tier-tag--unlocked' : 'tier-tag--pro'}`}>
                {hasPro ? 'READY' : 'PRO'}
              </span>
            )}
          </button>
          )}

          <button
            type="button"
            className="tier-preview-chip"
            onClick={onOpenCommercialDrawer}
            title="Team enclave compliance & policy packs (Team edition)"
          >
            <span>Policy Audit</span>
            <span className={`tier-tag ${hasTeam ? 'tier-tag--unlocked' : 'tier-tag--team'}`}>
              {hasTeam ? 'READY' : 'TEAM'}
            </span>
          </button>

          {totalPages > 1 && (
            <div className="segmented" aria-label="Grid pagination">
              <button
                type="button"
                className="segmented-btn"
                disabled={page <= 0}
                onClick={() => onPageChange(Math.max(0, page - 1))}
              >
                Prev
              </button>
              <span className="segmented-btn" style={{ cursor: 'default' }}>
                {page + 1}/{totalPages}
              </span>
              <button
                type="button"
                className="segmented-btn"
                disabled={page >= totalPages - 1}
                onClick={() => onPageChange(Math.min(totalPages - 1, page + 1))}
              >
                Next
              </button>
            </div>
          )}

          {demo && <button
            type="button"
            className={`btn ${allPaused ? 'btn--jade' : 'btn--danger'}`}
            onClick={onTogglePauseAll}
          >
            {allPaused ? 'Resume All' : 'Pause All'}
          </button>}
        </div>
      </section>

      {multiCursorBar}

      {visibleHands.length === 0 ? (
        <div className="empty-grid-state">
          <h3 className="empty-grid-title">{hands.length ? 'No Hands match this filter' : 'No Hands yet'}</h3>
          {hands.length ? (
            <button
              type="button"
              className="btn btn--gold"
              onClick={() => onFilterChange('all')}
            >
              Show All Hands
            </button>
          ) : <p className="empty-grid-desc">Create a browser Hand to open a page.</p>}
        </div>
      ) : (
        <section
          className={`swarm-grid swarm-grid--${gridLayout}`}
          aria-label="Swarm Grid"
        >
          {visibleHands.map((hand, index) => {
            const slotNumber = index + 1;
            const isTakeover =
              hand.state === 'Paused' &&
              (hand.pause_reason === 'Takeover' || hand.pause_reason === 'Approval');
            const isHibernated = hand.state === 'Hibernated';
            const isCli = hand.engine_mode === 'cli';
            const canTakeover = hand.kind === 'browser' && (hand.state === 'Running' || isTakeover);
            const isSelected = selectedHandId === hand.hand_id;
            const isSyncLeader =
              showSyncMarkers && multiCursorGroup.leader_hand_id === hand.hand_id;
            const isSyncFollower =
              showSyncMarkers && multiCursorGroup.follower_hand_ids.includes(hand.hand_id);

            return (
              <article
                key={hand.hand_id}
                className={[
                  'hand-card',
                  isTakeover ? 'hand-card--takeover' : '',
                  isHibernated ? 'hand-card--hibernated' : '',
                  isSelected ? 'hand-card--selected' : '',
                ]
                  .filter(Boolean)
                  .join(' ')}
                onClick={() => onSelectHand(hand.hand_id)}
              >
                <div className="hand-card-header">
                  <div className="hand-card-title-group">
                    {slotNumber <= 9 && (
                      <span className="slot-key" title={`Press ${slotNumber} to take over`}>
                        {slotNumber}
                      </span>
                    )}
                    <span className={`status-dot ${statusDotClass(hand)}`} />
                    <span className="hand-name">
                      {hand.hand_id.toUpperCase()} · {hand.name}
                    </span>
                  </div>

                  <div className="hand-card-badges">
                    {isSyncLeader ? (
                      <span className="sync-member-pill sync-member-pill--leader">LEADER</span>
                    ) : isSyncFollower ? (
                      <span className="sync-member-pill">SYNC</span>
                    ) : null}
                    {isTakeover && <span className="takeover-pill">TAKEOVER</span>}
                    <span className={`engine-badge engine-badge--${hand.engine_mode}`}>
                      {engineBadgeLabel(hand.engine_mode)}
                    </span>
                  </div>
                </div>

                <div className="hand-card-meta">
                  <span className="hand-url" title={hand.url}>
                    {formatHostPath(hand.url)}
                  </span>
                  <span className="hand-meta-right">
                    <span className="policy-badge">
                      {hand.enclave}{demo ? ` · ${policyShortLabel(hand.policy)}` : ''}
                    </span>
                    <span>{isHibernated ? '0 MB' : `${hand.rss_mb} MB`}</span>
                  </span>
                </div>

                <div className="hand-viewport">
                  {showPreviews && subscribePreview && slots.get(hand.hand_id) === index ? (
                    <GridPreview
                      key={JSON.stringify([hand.uuid, hand.enclave, hand.chromium_pid, hand.url])}
                      hand={hand}
                      subscribe={subscribePreview}
                    />
                  ) : !demo ? (
                    <div className="hand-live-summary">
                      <strong>{hand.title}</strong>
                      <span>{hand.state}{hand.chromium_pid ? ` · PID ${hand.chromium_pid}` : ''}</span>
                    </div>
                  ) : isCli ? (
                    <div className="cli-viewport">
                      {(hand.cli_command ?? [
                        '$ sahasra exec',
                        `  --enclave ${hand.enclave}`,
                        '  -- claude -p …',
                      ]).map((line, lineIdx) => (
                        <div
                          key={`${hand.hand_id}-cli-${lineIdx}`}
                          className={
                            lineIdx === 0
                              ? 'cli-line--cmd'
                              : lineIdx === 2
                                ? 'cli-line--accent'
                                : undefined
                          }
                        >
                          {line}
                          {lineIdx === 2 && <span className="cli-caret" />}
                        </div>
                      ))}
                    </div>
                  ) : isHibernated ? (
                    <div className="hibernated-viewport">
                      <span className="hibernated-badge">HIBERNATED</span>
                      <span>
                        Session Resume checkpoint rev #{hand.checkpoint_rev ?? hand.snapshot_rev}
                      </span>
                      <span style={{ fontSize: '10px', color: 'var(--text-dim)' }}>
                        Process terminated · RAM freed
                      </span>
                    </div>
                  ) : (
                    <>
                      <div className="viewport-wireframe">
                        <span className="wire-title">{hand.title}</span>
                        <div className="wire-bar" style={{ width: '68%' }} />
                        <div className="wire-bar" style={{ width: '88%' }} />
                        {isTakeover ? (
                          <>
                            <div className="takeover-alert-copy">
                              {hand.takeover_reason ??
                                'Agent paused — awaiting human intervention.'}
                            </div>
                            <span className="wire-target-btn">Approve · Press {slotNumber}</span>
                          </>
                        ) : (
                          <div className="wire-bar" style={{ width: '54%' }} />
                        )}
                      </div>

                      {hand.cursor && (
                        <VirtualCursor
                          xPct={(hand.cursor.x / Math.max(1, hand.cursor.viewport_w)) * 100}
                          yPct={(hand.cursor.y / Math.max(1, hand.cursor.viewport_h)) * 100}
                          colorToken={isTakeover ? 'amber' : hand.cursor.color_token}
                          label={`${hand.cursor.agent_label} · ${hand.hand_id}`}
                        />
                      )}
                    </>
                  )}
                </div>

                <div className="hand-card-footer">
                  <span className={`action-chip action-chip--${actionChipTone(hand)}`}>
                    {isTakeover
                      ? 'Agent paused'
                      : hand.last_action ?? `rev #${hand.snapshot_rev}`}
                  </span>

                  <div className="card-actions">
                    <button type="button" className="btn btn--xs" disabled={busyHandId !== null}
                      onClick={(event) => { event.stopPropagation(); onInspectHand(hand.hand_id); }}>
                      Inspect
                    </button>
                    {hand.state === 'Running' && !isCli && (
                      <>
                        {hand.engine_mode === 'full' || hand.engine_mode === 'eco' ? (
                          <button
                            type="button"
                            className="btn btn--xs card-quick-btn card-quick-btn--migrate"
                            disabled={busyHandId !== null}
                            title={
                              hand.engine_mode === 'full'
                                ? 'Migrate Hand to Eco engine (~68 MiB)'
                                : 'Migrate Hand to Full Chromium CDP engine'
                            }
                            onClick={(e) => {
                              e.stopPropagation();
                              onMigrateHand(
                                hand.hand_id,
                                hand.engine_mode === 'full' ? 'eco' : 'full'
                              );
                            }}
                          >
                            {hand.engine_mode === 'full' ? '→ Eco' : '→ Full'}
                          </button>
                        ) : null}
                        <button
                          type="button"
                          className="btn btn--xs card-quick-btn card-quick-btn--hib"
                          disabled={busyHandId !== null}
                          title="Hibernate Hand to 0 MiB checkpoint"
                          onClick={(e) => {
                            e.stopPropagation();
                            onHibernateHand(hand.hand_id);
                          }}
                        >
                          Hibernate
                        </button>
                      </>
                    )}
                    {isHibernated ? (
                      <button
                        type="button"
                        className="btn btn--jade btn--xs"
                        disabled={busyHandId !== null}
                        onClick={(e) => {
                          e.stopPropagation();
                          onWakeHand(hand.hand_id);
                        }}
                      >
                        Wake
                      </button>
                    ) : isTakeover ? (
                      <>
                        <button
                          type="button"
                          className="btn btn--gold btn--xs"
                          disabled={busyHandId !== null}
                          onClick={(e) => {
                            e.stopPropagation();
                            onTakeover(hand.hand_id);
                          }}
                        >
                          Focus
                        </button>
                        <button
                          type="button"
                          className="btn btn--xs"
                          disabled={busyHandId !== null}
                          onClick={(e) => {
                            e.stopPropagation();
                            onResume(hand.hand_id, '', true);
                          }}
                        >
                          Resume
                        </button>
                      </>
                    ) : canTakeover ? (
                      <button
                        type="button"
                        className="btn btn--xs"
                        disabled={busyHandId !== null}
                        onClick={(e) => {
                          e.stopPropagation();
                          onTakeover(hand.hand_id);
                        }}
                      >
                        Takeover
                      </button>
                    ) : null}
                  </div>
                </div>
              </article>
            );
          })}
        </section>
      )}
    </>
  );
}
