import { useState, type MouseEvent } from 'react';
import type {
  CursorColorToken,
  Edition,
  GridLayout,
  HandSummary,
} from '../types/control-plane';
import { editionRank } from '../data/demo-fixtures';

export type HandFilter = 'all' | 'takeover' | 'running' | 'hibernated';

export interface SwarmGridProps {
  hands: HandSummary[];
  visibleHands: HandSummary[];
  gridLayout: GridLayout;
  filter: HandFilter;
  page: number;
  totalPages: number;
  selectedHandId: string | null;
  focusedTakeoverHand: HandSummary | null;
  allPaused: boolean;
  edition: Edition;
  onFilterChange: (filter: HandFilter) => void;
  onPageChange: (page: number) => void;
  onSelectHand: (handId: string) => void;
  onTakeover: (handId: string) => void;
  onResume: (handId: string, humanNote: string, refreshSnapshot: boolean) => void;
  onDismissTakeoverModal: () => void;
  onWakeHand: (handId: string) => void;
  onTogglePauseAll: () => void;
  onOpenCommercialDrawer: () => void;
}

interface StageClickBurst {
  id: number;
  xPct: number;
  yPct: number;
}

function formatHostPath(url: string): string {
  if (url.startsWith('exec://')) {
    return url;
  }
  try {
    const parsed = new URL(url);
    const path = parsed.pathname === '/' ? '' : parsed.pathname;
    return `${parsed.host}${path}`;
  } catch {
    return url;
  }
}

function statusDotClass(hand: HandSummary): string {
  if (hand.state === 'Paused' && (hand.pause_reason === 'Takeover' || hand.pause_reason === 'Approval')) {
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

interface TakeoverModalProps {
  hand: HandSummary;
  onResume: (handId: string, humanNote: string, refreshSnapshot: boolean) => void;
  onDismiss: () => void;
}

function FocusedTakeoverModal({ hand, onResume, onDismiss }: TakeoverModalProps) {
  const [humanNote, setHumanNote] = useState('');
  const [refreshSnapshot, setRefreshSnapshot] = useState(true);
  const [humanCursor, setHumanCursor] = useState({ xPct: 54, yPct: 56 });
  const [bursts, setBursts] = useState<StageClickBurst[]>([]);
  const [inputLog, setInputLog] = useState<string[]>([
    `takeover.acquired token=${hand.takeover_token ?? 'tk_live'} zero_restart=true`,
    `CDP Page.startScreencast profile=focus (24fps, q=80)`,
  ]);

  const appendInputEvent = (entry: string) => {
    setInputLog((prev) => [entry, ...prev].slice(0, 10));
  };

  const handleStageMove = (event: MouseEvent<HTMLDivElement>) => {
    const rect = event.currentTarget.getBoundingClientRect();
    const xPct = ((event.clientX - rect.left) / rect.width) * 100;
    const yPct = ((event.clientY - rect.top) / rect.height) * 100;
    setHumanCursor({ xPct, yPct });
  };

  const handleStageClick = (event: MouseEvent<HTMLDivElement>) => {
    const rect = event.currentTarget.getBoundingClientRect();
    const xPct = ((event.clientX - rect.left) / rect.width) * 100;
    const yPct = ((event.clientY - rect.top) / rect.height) * 100;
    const vx = Math.round((xPct / 100) * 1280);
    const vy = Math.round((yPct / 100) * 720);
    const burstId = Date.now() + Math.random();

    setBursts((prev) => [...prev.slice(-4), { id: burstId, xPct, yPct }]);
    appendInputEvent(`Input.dispatchMouseEvent click (${vx}, ${vy})`);
  };

  const handleSimulatedPageAction = (label: string, suggestedNote: string) => {
    appendInputEvent(`human action -> "${label}" (${hand.hand_id})`);
    if (!humanNote.trim()) {
      setHumanNote(suggestedNote);
    }
  };

  return (
    <div
      className="modal-backdrop"
      role="dialog"
      aria-modal="true"
      aria-labelledby="takeover-modal-title"
    >
      <div className="takeover-modal">
        <div className="takeover-banner">
          <div className="takeover-banner-left">
            <span className="status-dot status-dot--amber" />
            <span id="takeover-modal-title" className="takeover-banner-title">
              HUMAN TAKEOVER ACTIVE — {hand.hand_id.toUpperCase()} · {hand.name}
            </span>
            <span className="takeover-banner-meta">
              Zero-restart · {hand.chromium_pid ? `PID ${hand.chromium_pid} preserved` : 'Session preserved'} ·{' '}
              Agent queue frozen ({hand.agent_queue_depth ?? 1} held)
            </span>
          </div>
          <span className="takeover-banner-meta">
            <span className="kbd">Esc</span> to hand back control
          </span>
        </div>

        <div className="takeover-body">
          <div className="takeover-canvas-pane">
            <div className="takeover-address-bar">
              <span>{hand.url}</span>
              <span>
                rev #{hand.snapshot_rev} · {engineBadgeLabel(hand.engine_mode)} · {hand.enclave}
              </span>
            </div>

            <div
              className="takeover-interactive-stage"
              onMouseMove={handleStageMove}
              onClick={handleStageClick}
            >
              <div className="stage-mock-page">
                <span className="stage-mock-eyebrow">
                  Live CDP Screencast Focus Viewport ({hand.policy})
                </span>
                <h3 className="stage-mock-heading">{hand.title}</h3>
                <p className="stage-mock-desc">
                  {hand.takeover_reason ||
                    'Move pointer or click anywhere on this focus canvas to verify zero-restart human input forwarding while the external Agent command queue stays cleanly frozen.'}
                </p>
                <div className="stage-mock-actions">
                  <button
                    type="button"
                    className="btn btn--gold"
                    onClick={(e) => {
                      e.stopPropagation();
                      handleSimulatedPageAction(
                        'Approve & Confirm',
                        'Approval completed in focus viewport; safe to continue'
                      );
                    }}
                  >
                    Approve &amp; Continue
                  </button>
                  <button
                    type="button"
                    className="btn btn--jade"
                    onClick={(e) => {
                      e.stopPropagation();
                      handleSimulatedPageAction(
                        'Complete 2FA Verification',
                        '2FA login verified; redirected to workspace'
                      );
                    }}
                  >
                    Simulate 2FA Passed
                  </button>
                </div>
              </div>

              {bursts.map((burst) => (
                <span
                  key={burst.id}
                  className="stage-click-ripple"
                  style={{ left: `${burst.xPct}%`, top: `${burst.yPct}%` }}
                />
              ))}

              <VirtualCursor
                xPct={humanCursor.xPct}
                yPct={humanCursor.yPct}
                colorToken="amber"
                label={`Human · ${hand.hand_id}`}
              />
            </div>
          </div>

          <aside className="takeover-inspector" aria-label="Takeover session telemetry">
            <div>
              <h4 className="inspector-section-title">Session Invariants</h4>
              <div className="inspector-kv-list">
                <div className="inspector-kv">
                  <span className="inspector-k">Hand ID</span>
                  <span className="inspector-v">{hand.hand_id}</span>
                </div>
                <div className="inspector-kv">
                  <span className="inspector-k">State</span>
                  <span className="inspector-v">Paused (Takeover)</span>
                </div>
                <div className="inspector-kv">
                  <span className="inspector-k">Engine</span>
                  <span className="inspector-v">{engineBadgeLabel(hand.engine_mode)}</span>
                </div>
                <div className="inspector-kv">
                  <span className="inspector-k">Enclave</span>
                  <span className="inspector-v">{hand.enclave}</span>
                </div>
                <div className="inspector-kv">
                  <span className="inspector-k">RSS Footprint</span>
                  <span className="inspector-v">{hand.rss_mb} MB</span>
                </div>
                <div className="inspector-kv">
                  <span className="inspector-k">Snapshot Rev</span>
                  <span className="inspector-v">rev #{hand.snapshot_rev}</span>
                </div>
                <div className="inspector-kv">
                  <span className="inspector-k">Agent Owner</span>
                  <span className="inspector-v">{hand.agent_label ?? 'mcp-client'}</span>
                </div>
              </div>
            </div>

            <div>
              <h4 className="inspector-section-title">Input Forward Telemetry</h4>
              <div className="cdp-log">
                {inputLog.map((line, index) => (
                  <div
                    key={`${line}-${index}`}
                    className={index === 0 ? 'cdp-log-entry' : undefined}
                  >
                    {line}
                  </div>
                ))}
              </div>
            </div>
          </aside>
        </div>

        <div className="takeover-footer">
          <div className="handoff-input-group">
            <input
              type="text"
              className="handoff-input"
              value={humanNote}
              onChange={(e) => setHumanNote(e.target.value)}
              placeholder='Optional handoff note for Agent (e.g. "2FA completed, now on dashboard")'
              aria-label="Handoff note for agent"
            />
            <label className="checkbox-label">
              <input
                type="checkbox"
                checked={refreshSnapshot}
                onChange={(e) => setRefreshSnapshot(e.target.checked)}
              />
              <span>Refresh AXTree (+1 rev)</span>
            </label>
          </div>

          <div className="card-actions">
            <button type="button" className="btn" onClick={onDismiss}>
              Keep Frozen
            </button>
            <button
              type="button"
              className="btn btn--gold"
              onClick={() => onResume(hand.hand_id, humanNote, refreshSnapshot)}
            >
              Resume Agent (Esc)
            </button>
          </div>
        </div>
      </div>
    </div>
  );
}

export function SwarmGrid({
  hands,
  visibleHands,
  gridLayout,
  filter,
  page,
  totalPages,
  selectedHandId,
  focusedTakeoverHand,
  allPaused,
  edition,
  onFilterChange,
  onPageChange,
  onSelectHand,
  onTakeover,
  onResume,
  onDismissTakeoverModal,
  onWakeHand,
  onTogglePauseAll,
  onOpenCommercialDrawer,
}: SwarmGridProps) {
  const takeoverTotal = hands.filter(
    (h) => h.state === 'Paused' && (h.pause_reason === 'Takeover' || h.pause_reason === 'Approval')
  ).length;
  const runningTotal = hands.filter((h) => h.state === 'Running').length;
  const hibernatedTotal = hands.filter((h) => h.state === 'Hibernated').length;

  const hasPro = editionRank(edition) >= editionRank('pro');
  const hasTeam = editionRank(edition) >= editionRank('team');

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
          <button
            type="button"
            className="tier-preview-chip"
            onClick={onOpenCommercialDrawer}
            title="Semantic multi-cursor sync preview (Pro edition)"
          >
            <span>Multi-Cursor Sync</span>
            <span className={`tier-tag ${hasPro ? 'tier-tag--unlocked' : 'tier-tag--pro'}`}>
              {hasPro ? 'READY' : 'PRO'}
            </span>
          </button>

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

          <button
            type="button"
            className={`btn ${allPaused ? 'btn--jade' : 'btn--danger'}`}
            onClick={onTogglePauseAll}
          >
            {allPaused ? 'Resume All' : 'Pause All'}
          </button>
        </div>
      </section>

      {visibleHands.length === 0 ? (
        <div className="empty-grid-state">
          <h3 className="empty-grid-title">No Hands match the current filter</h3>
          <p className="empty-grid-desc">
            Switch back to All Hands or launch a new Hand via{' '}
            <code>sahasra hand create --name research</code>.
          </p>
          <button
            type="button"
            className="btn btn--gold"
            onClick={() => onFilterChange('all')}
          >
            Show All Hands
          </button>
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
            const isSelected = selectedHandId === hand.hand_id;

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
                    <span className={`policy-badge policy-badge--${hand.policy}`}>
                      {hand.enclave} · {policyShortLabel(hand.policy)}
                    </span>
                    <span>{isHibernated ? '0 MB' : `${hand.rss_mb} MB`}</span>
                  </span>
                </div>

                <div className="hand-viewport">
                  {isCli ? (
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
                      <span>Session Resume checkpoint rev #{hand.checkpoint_rev ?? hand.snapshot_rev}</span>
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
                      ? 'Esc to hand back'
                      : hand.last_action ?? `rev #${hand.snapshot_rev}`}
                  </span>

                  <div className="card-actions">
                    {isHibernated ? (
                      <button
                        type="button"
                        className="btn btn--jade btn--xs"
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
                          onClick={(e) => {
                            e.stopPropagation();
                            onResume(hand.hand_id, '', true);
                          }}
                        >
                          Resume
                        </button>
                      </>
                    ) : (
                      <button
                        type="button"
                        className="btn btn--xs"
                        onClick={(e) => {
                          e.stopPropagation();
                          onTakeover(hand.hand_id);
                        }}
                      >
                        {isCli ? 'Inspect' : 'Takeover'}
                      </button>
                    )}
                  </div>
                </div>
              </article>
            );
          })}
        </section>
      )}

      {focusedTakeoverHand && (
        <FocusedTakeoverModal
          hand={focusedTakeoverHand}
          onResume={onResume}
          onDismiss={onDismissTakeoverModal}
        />
      )}
    </>
  );
}
