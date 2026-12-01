import { useEffect, useRef, useState, type FormEvent, type MouseEvent } from 'react';
import type {
  ConnectionMode,
  CursorColorToken,
  EnclavePolicy,
  HandSummary,
} from '../types/control-plane';

export interface TakeoverModalProps {
  hand: HandSummary | null;
  connectionMode: ConnectionMode;
  onResume: (handId: string, humanNote: string, refreshSnapshot: boolean) => void | Promise<void>;
  onDismiss: () => void;
  onSendInputEvent?: (handId: string, summary: string) => void;
}

interface StageClickBurst {
  id: number;
  xPct: number;
  yPct: number;
}

function policyShortLabel(policy: EnclavePolicy): string {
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

function TakeoverVirtualCursor({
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
        left: `${Math.max(4, Math.min(90, xPct))}%`,
        top: `${Math.max(6, Math.min(88, yPct))}%`,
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

export function TakeoverModal({
  hand,
  connectionMode,
  onResume,
  onDismiss,
  onSendInputEvent,
}: TakeoverModalProps) {
  const [humanNote, setHumanNote] = useState('');
  const [refreshSnapshot, setRefreshSnapshot] = useState(true);
  const [humanCursor, setHumanCursor] = useState({ xPct: 54, yPct: 56 });
  const [bursts, setBursts] = useState<StageClickBurst[]>([]);
  const [inputLog, setInputLog] = useState<string[]>([]);
  const [copyFeedback, setCopyFeedback] = useState<'idle' | 'copied' | 'error'>('idle');
  const [resuming, setResuming] = useState(false);

  const copyTimerRef = useRef<ReturnType<typeof setTimeout> | null>(null);

  const handId = hand?.hand_id ?? null;
  const takeoverToken = hand?.takeover_token ?? 'tk_live';

  useEffect(() => {
    if (!handId) {
      return;
    }
    setHumanNote('');
    setRefreshSnapshot(true);
    setHumanCursor({ xPct: 54, yPct: 56 });
    setBursts([]);
    setCopyFeedback('idle');
    setResuming(false);
    setInputLog([
      `takeover.acquired token=${takeoverToken} zero_restart=true`,
      'CDP Page.startScreencast profile=focus (24fps, q=80)',
    ]);
  }, [handId, takeoverToken]);

  useEffect(() => {
    return () => {
      if (copyTimerRef.current !== null) {
        clearTimeout(copyTimerRef.current);
      }
    };
  }, []);

  if (!hand) {
    return null;
  }

  const queueDepth = hand.agent_queue_depth ?? 1;

  const appendInputEvent = (entry: string) => {
    setInputLog((prev) => [entry, ...prev].slice(0, 12));
    onSendInputEvent?.(hand.hand_id, entry);
  };

  const handleCopyToken = async () => {
    if (copyTimerRef.current !== null) {
      clearTimeout(copyTimerRef.current);
    }

    try {
      if (
        typeof navigator !== 'undefined' &&
        typeof navigator.clipboard?.writeText === 'function'
      ) {
        await navigator.clipboard.writeText(takeoverToken);
        setCopyFeedback('copied');
      } else {
        setCopyFeedback('error');
      }
    } catch {
      setCopyFeedback('error');
    }

    copyTimerRef.current = setTimeout(() => {
      setCopyFeedback('idle');
      copyTimerRef.current = null;
    }, 1800);
  };

  const handleStageMove = (event: MouseEvent<HTMLDivElement>) => {
    const rect = event.currentTarget.getBoundingClientRect();
    if (rect.width <= 0 || rect.height <= 0) {
      return;
    }
    const xPct = ((event.clientX - rect.left) / rect.width) * 100;
    const yPct = ((event.clientY - rect.top) / rect.height) * 100;
    setHumanCursor({ xPct, yPct });
  };

  const handleStageClick = (event: MouseEvent<HTMLDivElement>) => {
    const rect = event.currentTarget.getBoundingClientRect();
    if (rect.width <= 0 || rect.height <= 0) {
      return;
    }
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

  const triggerResume = async () => {
    if (resuming) {
      return;
    }
    setResuming(true);
    try {
      await onResume(hand.hand_id, humanNote, refreshSnapshot);
    } finally {
      setResuming(false);
    }
  };

  const handleFooterSubmit = (event: FormEvent<HTMLFormElement>) => {
    event.preventDefault();
    void triggerResume();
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
            <span className="takeover-badge takeover-badge--queue">
              Agent Queue Frozen · {queueDepth} held
            </span>
            <span className="takeover-badge takeover-badge--pid">
              Zero-restart ·{' '}
              {hand.chromium_pid ? `PID ${hand.chromium_pid} preserved` : 'Session preserved'}
            </span>
            <span className={`takeover-badge takeover-badge--mode takeover-badge--mode-${connectionMode}`}>
              {connectionModeLabel(connectionMode)}
            </span>
          </div>

          <div className="takeover-banner-right">
            <div className="takeover-token-chip" title="Explicit takeover ownership token">
              <span className="takeover-token-label">Token</span>
              <code className="takeover-token-value">{takeoverToken}</code>
              <button
                type="button"
                className="btn btn--xs takeover-token-copy"
                onClick={() => {
                  void handleCopyToken();
                }}
                aria-label="Copy takeover token"
              >
                {copyFeedback === 'copied'
                  ? 'Copied'
                  : copyFeedback === 'error'
                    ? 'Unavailable'
                    : 'Copy'}
              </button>
            </div>

            <span className="takeover-banner-meta">
              <span className="kbd">Esc</span> to hand back control
            </span>
          </div>
        </div>

        <div className="takeover-body">
          <div className="takeover-canvas-pane">
            <div className="takeover-address-bar">
              <span className="takeover-address-url" title={hand.url}>
                {hand.url}
              </span>
              <div className="takeover-address-meta">
                <span className={`policy-badge policy-badge--${hand.policy}`}>
                  {hand.enclave} · {policyShortLabel(hand.policy)}
                </span>
                <span className={`engine-badge engine-badge--${hand.engine_mode}`}>
                  {engineBadgeLabel(hand.engine_mode)}
                </span>
                <span className="takeover-rev-tag">rev #{hand.snapshot_rev}</span>
              </div>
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
                        'Approve & Continue',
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
                        'Simulate 2FA Passed',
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

              <TakeoverVirtualCursor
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
                  <span className="inspector-v">
                    Paused ({hand.pause_reason ?? 'Takeover'})
                  </span>
                </div>
                <div className="inspector-kv">
                  <span className="inspector-k">Takeover Token</span>
                  <span className="inspector-v">{takeoverToken}</span>
                </div>
                <div className="inspector-kv">
                  <span className="inspector-k">Control Link</span>
                  <span className="inspector-v">{connectionModeLabel(connectionMode)}</span>
                </div>
                <div className="inspector-kv">
                  <span className="inspector-k">Agent Queue</span>
                  <span className="inspector-v">Frozen ({queueDepth} held)</span>
                </div>
                <div className="inspector-kv">
                  <span className="inspector-k">Engine</span>
                  <span className="inspector-v">{engineBadgeLabel(hand.engine_mode)}</span>
                </div>
                <div className="inspector-kv">
                  <span className="inspector-k">Enclave</span>
                  <span className="inspector-v">
                    {hand.enclave} ({hand.policy})
                  </span>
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
              <div className="cdp-log" role="log" aria-live="polite">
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

        <form className="takeover-footer" onSubmit={handleFooterSubmit}>
          <div className="handoff-input-group">
            <div className="takeover-note-field">
              <label htmlFor="takeover-human-note" className="takeover-note-label">
                Handoff Note
              </label>
              <input
                id="takeover-human-note"
                type="text"
                className="handoff-input"
                value={humanNote}
                onChange={(e) => setHumanNote(e.target.value)}
                placeholder='Optional handoff note for Agent (e.g. "2FA completed, now on dashboard")'
                aria-label="Handoff note for agent"
              />
            </div>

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
            <button type="button" className="btn" onClick={onDismiss} disabled={resuming}>
              Keep Frozen
            </button>
            <button type="submit" className="btn btn--gold" disabled={resuming}>
              {resuming ? 'Resuming…' : 'Resume Agent (Esc)'}
            </button>
          </div>
        </form>
      </div>
    </div>
  );
}
