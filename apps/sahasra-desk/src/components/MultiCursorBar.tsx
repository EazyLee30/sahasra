import { useMemo, useState, type FormEvent } from 'react';
import type {
  Edition,
  EnclavePolicy,
  HandSummary,
  MultiCursorActionKind,
  MultiCursorDispatchResult,
  MultiCursorGroupDto,
} from '../types/control-plane';
import { editionDisplayName, editionRank } from '../data/demo-fixtures';
import { buildMultiCursorTargets } from '../lib/daemon-client';

export interface MultiCursorBarProps {
  hands: HandSummary[];
  edition: Edition;
  group: MultiCursorGroupDto;
  lastResult: MultiCursorDispatchResult | null;
  onGroupChange: (next: MultiCursorGroupDto) => void;
  onBroadcast: (actionKind: MultiCursorActionKind, template: string) => void | Promise<void>;
  onOpenCommercialDrawer: () => void;
}

const JITTER_OPTIONS = [0, 60, 140] as const;

const ACTION_KIND_OPTIONS: readonly { value: MultiCursorActionKind; label: string }[] = [
  { value: 'fill', label: 'fill' },
  { value: 'click', label: 'click' },
  { value: 'type', label: 'type' },
  { value: 'press', label: 'press' },
  { value: 'navigate', label: 'navigate' },
];

const QUICK_TEMPLATE_VARS = ['{{email}}', '{{totp}}', '{{env}}'] as const;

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

function handDotClass(hand: HandSummary): string {
  if (hand.policy === 'human_only') {
    return 'status-dot--crimson';
  }
  if (hand.state === 'Paused' && (hand.pause_reason === 'Takeover' || hand.pause_reason === 'Approval')) {
    return 'status-dot--amber';
  }
  if (hand.state === 'Running') {
    return 'status-dot--jade';
  }
  return 'status-dot--slate';
}

function formatShortTime(ts: string): string {
  const date = new Date(ts);
  if (Number.isNaN(date.getTime())) {
    return ts;
  }
  const hh = String(date.getHours()).padStart(2, '0');
  const mm = String(date.getMinutes()).padStart(2, '0');
  const ss = String(date.getSeconds()).padStart(2, '0');
  return `${hh}:${mm}:${ss}`;
}

export function MultiCursorBar({
  hands,
  edition,
  group,
  lastResult,
  onGroupChange,
  onBroadcast,
  onOpenCommercialDrawer,
}: MultiCursorBarProps) {
  const [actionKind, setActionKind] = useState<MultiCursorActionKind>('fill');
  const [template, setTemplate] = useState(
    () => group.last_action_template ?? 'fill @email={{email}} otp={{totp}}'
  );
  const [broadcasting, setBroadcasting] = useState(false);

  const hasPro = editionRank(edition) >= editionRank('pro');

  const targets = useMemo(
    () => buildMultiCursorTargets(hands, group.follower_hand_ids, template, actionKind),
    [hands, group.follower_hand_ids, template, actionKind]
  );

  const allowedCount = useMemo(
    () => targets.filter((t) => t.allowed).length,
    [targets]
  );
  const blockedCount = targets.length - allowedCount;

  const handleToggleSync = () => {
    onGroupChange({
      ...group,
      sync_enabled: !group.sync_enabled,
    });
  };

  const handleSelectJitter = (jitterMs: number) => {
    onGroupChange({
      ...group,
      jitter_ms: jitterMs,
    });
  };

  const handleToggleFollower = (handId: string) => {
    const exists = group.follower_hand_ids.includes(handId);
    const nextFollowers = exists
      ? group.follower_hand_ids.filter((id) => id !== handId)
      : [...group.follower_hand_ids, handId];

    onGroupChange({
      ...group,
      follower_hand_ids: nextFollowers,
    });
  };

  const handleSelectEligible = () => {
    const eligibleIds = hands
      .filter(
        (h) =>
          h.policy !== 'human_only' &&
          h.state !== 'Hibernated' &&
          h.state !== 'Closed'
      )
      .map((h) => h.hand_id);

    onGroupChange({
      ...group,
      follower_hand_ids: eligibleIds,
    });
  };

  const handleClearFollowers = () => {
    onGroupChange({
      ...group,
      follower_hand_ids: [],
    });
  };

  const handleInsertVar = (token: string) => {
    setTemplate((prev) => {
      const trimmed = prev.trimEnd();
      if (!trimmed) {
        return token;
      }
      return `${trimmed} ${token}`;
    });
  };

  const handleBroadcastSubmit = async (event: FormEvent<HTMLFormElement>) => {
    event.preventDefault();
    const cleaned = template.trim();
    if (!cleaned || group.follower_hand_ids.length === 0 || broadcasting) {
      return;
    }
    setBroadcasting(true);
    try {
      await onBroadcast(actionKind, cleaned);
    } finally {
      setBroadcasting(false);
    }
  };

  return (
    <section
      className={`multicursor-bar ${group.sync_enabled ? 'multicursor-bar--active' : ''}`}
      aria-label="Semantic multi-cursor broadcast toolbar"
    >
      <div className="multicursor-header">
        <div className="multicursor-header-left">
          <span
            className={`status-dot ${
              group.sync_enabled ? 'status-dot--jade' : 'status-dot--slate'
            }`}
          />
          <span className="multicursor-title">Semantic Multi-Cursor</span>

          <button
            type="button"
            role="switch"
            aria-checked={group.sync_enabled}
            className={`multicursor-switch ${
              group.sync_enabled ? 'multicursor-switch--on' : ''
            }`}
            onClick={handleToggleSync}
          >
            <span className="multicursor-switch-track" aria-hidden="true">
              <span className="multicursor-switch-thumb" />
            </span>
            <span>{group.sync_enabled ? 'Sync ON' : 'Sync OFF'}</span>
          </button>

          <div className="multicursor-jitter">
            <span className="multicursor-label">Jitter</span>
            <div className="segmented" role="group" aria-label="Broadcast jitter">
              {JITTER_OPTIONS.map((ms) => (
                <button
                  key={ms}
                  type="button"
                  className={`segmented-btn ${
                    group.jitter_ms === ms ? 'segmented-btn--active' : ''
                  }`}
                  onClick={() => handleSelectJitter(ms)}
                  aria-pressed={group.jitter_ms === ms}
                >
                  {ms}ms
                </button>
              ))}
            </div>
          </div>
        </div>

        <div className="multicursor-header-right">
          <span className="multicursor-summary-pill">
            <span className="multicursor-count--ready">{allowedCount} ready</span>
            <span className="counter-divider">·</span>
            <span
              className={
                blockedCount > 0
                  ? 'multicursor-count--blocked'
                  : 'multicursor-count--muted'
              }
            >
              {blockedCount} blocked
            </span>
          </span>

          <button
            type="button"
            className="tier-preview-chip multicursor-pro-chip"
            onClick={onOpenCommercialDrawer}
            title={
              hasPro
                ? `${editionDisplayName(edition)} entitlement active for semantic multi-cursor sync`
                : 'Previewing redacted multi-cursor dispatch in Community. Upgrade to Pro for live sahasra sync.'
            }
          >
            <span>{hasPro ? `${editionDisplayName(edition)} Sync` : 'Preview / Pro'}</span>
            <span className={`tier-tag ${hasPro ? 'tier-tag--unlocked' : 'tier-tag--pro'}`}>
              {hasPro ? 'ACTIVE' : 'PRO'}
            </span>
          </button>
        </div>
      </div>

      <div className="multicursor-followers">
        <div className="multicursor-followers-meta">
          <span className="multicursor-label">
            Followers ({group.follower_hand_ids.length}/{hands.length})
          </span>
          <div className="multicursor-follower-actions">
            <button
              type="button"
              className="btn btn--xs"
              onClick={handleSelectEligible}
            >
              Select Active
            </button>
            <button
              type="button"
              className="btn btn--xs"
              onClick={handleClearFollowers}
              disabled={group.follower_hand_ids.length === 0}
            >
              Clear
            </button>
          </div>
        </div>

        <div className="multicursor-chip-list" role="group" aria-label="Follower hand targets">
          {hands.map((hand) => {
            const isFollower = group.follower_hand_ids.includes(hand.hand_id);
            const isLeader = group.leader_hand_id === hand.hand_id;
            const isHumanOnly = hand.policy === 'human_only';
            const isInactive = hand.state === 'Hibernated' || hand.state === 'Closed';
            const isLocked = isHumanOnly || isInactive;

            return (
              <button
                key={hand.hand_id}
                type="button"
                className={[
                  'multicursor-hand-chip',
                  isFollower ? 'multicursor-hand-chip--selected' : '',
                  isLocked ? 'multicursor-hand-chip--locked' : '',
                ]
                  .filter(Boolean)
                  .join(' ')}
                onClick={() => handleToggleFollower(hand.hand_id)}
                aria-pressed={isFollower}
                title={
                  isHumanOnly
                    ? `${hand.name} (${hand.enclave}) uses human_only policy — blocked from multi-cursor broadcast`
                    : isInactive
                      ? `${hand.name} is ${hand.state} — blocked until woken`
                      : `Toggle ${hand.hand_id} (${hand.name}) as follower target`
                }
              >
                <span className={`status-dot ${handDotClass(hand)}`} />
                <span className="multicursor-hand-name">
                  {hand.hand_id.toUpperCase()} · {hand.name}
                </span>
                {isLeader && <span className="multicursor-leader-badge">LEADER</span>}
                {isHumanOnly && <span className="multicursor-lock-badge">LOCK · HUMAN</span>}
                {!isHumanOnly && isInactive && (
                  <span className="multicursor-lock-badge">LOCK · HIB</span>
                )}
              </button>
            );
          })}
        </div>
      </div>

      <form className="multicursor-action-form" onSubmit={(e) => void handleBroadcastSubmit(e)}>
        <select
          className="multicursor-select"
          value={actionKind}
          onChange={(e) => setActionKind(e.target.value as MultiCursorActionKind)}
          aria-label="Multi-cursor action kind"
        >
          {ACTION_KIND_OPTIONS.map((opt) => (
            <option key={opt.value} value={opt.value}>
              {opt.label}
            </option>
          ))}
        </select>

        <input
          type="text"
          className="multicursor-template-input"
          value={template}
          onChange={(e) => setTemplate(e.target.value)}
          placeholder="fill @email={{email}} otp={{totp}}"
          aria-label="Semantic multi-cursor template"
        />

        <div className="multicursor-var-chips" aria-label="Insert template variables">
          {QUICK_TEMPLATE_VARS.map((token) => (
            <button
              key={token}
              type="button"
              className="btn btn--xs multicursor-var-chip"
              onClick={() => handleInsertVar(token)}
            >
              +{token}
            </button>
          ))}
        </div>

        <button
          type="submit"
          className="btn btn--gold multicursor-broadcast-btn"
          disabled={broadcasting || !template.trim() || group.follower_hand_ids.length === 0}
        >
          {broadcasting
            ? 'Broadcasting…'
            : hasPro
              ? 'Broadcast'
              : 'Broadcast (Dry-Run)'}
        </button>
      </form>

      <div className="multicursor-targets" aria-label="Redacted dispatch target preview">
        <div className="multicursor-targets-header">
          <span className="multicursor-label">Redacted Dispatch Targets</span>
          <span className="multicursor-targets-hint">
            Secrets &amp; enclave tokens are redacted before preview and audit logging
          </span>
        </div>

        {targets.length === 0 ? (
          <div className="multicursor-targets-empty">
            Select one or more follower hands above to inspect redacted per-enclave dispatch targets.
          </div>
        ) : (
          <div className="multicursor-target-grid">
            {targets.map((target) => (
              <div
                key={target.hand_id}
                className={`multicursor-target-card ${
                  target.allowed
                    ? 'multicursor-target-card--allowed'
                    : 'multicursor-target-card--blocked'
                }`}
              >
                <div className="multicursor-target-top">
                  <span className="multicursor-target-name">
                    {target.hand_id.toUpperCase()} · {target.hand_name}
                  </span>
                  <div className="multicursor-target-badges">
                    <span className={`policy-badge policy-badge--${target.policy}`}>
                      {target.enclave} · {policyShortLabel(target.policy)}
                    </span>
                    <span
                      className={`multicursor-status-badge ${
                        target.allowed
                          ? 'multicursor-status-badge--ready'
                          : 'multicursor-status-badge--blocked'
                      }`}
                    >
                      {target.allowed ? 'READY' : 'BLOCKED'}
                    </span>
                  </div>
                </div>

                {target.allowed ? (
                  <code className="multicursor-target-preview">{target.redacted_preview}</code>
                ) : (
                  <div className="multicursor-blocked-reason">
                    {target.blocked_reason ?? 'Blocked by enclave policy'}
                  </div>
                )}

                {target.resolved_vars.length > 0 && (
                  <div className="multicursor-resolved-vars">
                    vars: {target.resolved_vars.join(', ')}
                  </div>
                )}
              </div>
            ))}
          </div>
        )}
      </div>

      {lastResult && (
        <div className="multicursor-last-result" role="status" aria-live="polite">
          <span className="multicursor-label">Last Dispatch</span>
          <code className="multicursor-last-action">{lastResult.action_kind}</code>
          <span className="multicursor-count--ready">
            {lastResult.dispatched_count} dispatched
          </span>
          <span className="counter-divider">·</span>
          <span
            className={
              lastResult.blocked_count > 0
                ? 'multicursor-count--blocked'
                : 'multicursor-count--muted'
            }
          >
            {lastResult.blocked_count} blocked
          </span>
          <span className="multicursor-last-time">
            {formatShortTime(lastResult.timestamp)}
          </span>
        </div>
      )}
    </section>
  );
}
