import { type FormEvent, useMemo, useState } from 'react';
import { parseKeyValueLines } from './ScriptStudioDrawer';
import type {
  CompleteScheduleRequestDto,
  ConnectionMode,
  CreateScheduleRequestDto,
  ScheduleExecutionProfile,
  ScheduleHandoffMode,
  ScheduleTaskState,
  ScheduleTaskSummaryDto,
  ScheduleTrigger,
  ScheduleWatchCondition,
  ScriptSummaryDto,
} from '../types/control-plane';

export interface WatchOrderDrawerProps {
  open: boolean;
  schedules: ScheduleTaskSummaryDto[];
  scripts?: ScriptSummaryDto[];
  enclaves: string[];
  connectionMode: ConnectionMode;
  busy?: boolean;
  onClose: () => void;
  onRefresh: () => Promise<void> | void;
  onCreateSchedule: (req: CreateScheduleRequestDto) => Promise<void> | void;
  onTriggerSchedule: (scheduleId: string) => Promise<void> | void;
  onCompleteSchedule: (
    scheduleId: string,
    req?: CompleteScheduleRequestDto
  ) => Promise<void> | void;
  onCancelSchedule: (scheduleId: string) => Promise<void> | void;
  onTakeoverScheduleHand: (task: ScheduleTaskSummaryDto) => Promise<void> | void;
}

type TriggerKindDraft = 'at' | 'poll';
type ConditionKindDraft = ScheduleWatchCondition['kind'];

function connectionModeLabel(mode: ConnectionMode): string {
  switch (mode) {
    case 'live-tauri':
      return 'LIVE · TAURI IPC';
    case 'live-http':
      return 'LIVE · HTTP';
    case 'demo-simulation':
      return 'DEMO · SIM';
  }
}

function profileLabel(profile: ScheduleExecutionProfile): string {
  switch (profile) {
    case 'standard_browser':
      return 'Standard Browser';
    case 'turbo_browser':
      return 'Turbo Browser';
    case 'hybrid_protocol':
      return 'Hybrid Protocol';
    case 'script_pipeline':
      return 'Script Pipeline (0-Browser)';
  }
}

function profilePillClass(profile: ScheduleExecutionProfile): string {
  switch (profile) {
    case 'hybrid_protocol':
      return 'eco-pill--jade';
    case 'script_pipeline':
      return 'eco-pill--emerald';
    case 'turbo_browser':
      return 'eco-pill--gold';
    case 'standard_browser':
      return 'eco-pill--azure';
  }
}

function stateLabel(state: ScheduleTaskState): string {
  switch (state) {
    case 'scheduled':
      return 'Scheduled';
    case 'prewarming':
      return 'Pre-warming';
    case 'watching':
      return 'Watching';
    case 'executing':
      return 'Executing';
    case 'waiting_human_verification':
      return 'Waiting Human Verification';
    case 'waiting_human_payment':
      return 'Waiting Human Payment';
    case 'completed':
      return 'Completed';
    case 'cancelled':
      return 'Cancelled';
    case 'failed':
      return 'Failed';
  }
}

function statePillClass(state: ScheduleTaskState): string {
  switch (state) {
    case 'waiting_human_payment':
      return 'eco-pill--gold';
    case 'waiting_human_verification':
      return 'eco-pill--crimson';
    case 'watching':
    case 'prewarming':
      return 'eco-pill--jade';
    case 'executing':
      return 'eco-pill--violet';
    case 'completed':
      return 'eco-pill--emerald';
    case 'failed':
      return 'eco-pill--crimson';
    case 'cancelled':
      return 'eco-pill--muted';
    case 'scheduled':
      return 'eco-pill--azure';
  }
}

function isTerminalState(state: ScheduleTaskState): boolean {
  return state === 'completed' || state === 'cancelled' || state === 'failed';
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

function formatSignedMs(ms: number | null): string {
  if (ms === null || !Number.isFinite(ms)) {
    return '—';
  }
  const rounded = Math.round(ms);
  return `${rounded >= 0 ? '+' : ''}${rounded} ms`;
}

function defaultRunAtLocalInput(offsetSeconds = 120): string {
  const target = new Date(Date.now() + offsetSeconds * 1000);
  const pad = (n: number) => String(n).padStart(2, '0');
  return `${target.getFullYear()}-${pad(target.getMonth() + 1)}-${pad(target.getDate())}T${pad(
    target.getHours()
  )}:${pad(target.getMinutes())}:${pad(target.getSeconds())}`;
}

export function WatchOrderDrawer({
  open,
  schedules,
  scripts = [],
  enclaves,
  connectionMode,
  busy = false,
  onClose,
  onRefresh,
  onCreateSchedule,
  onTriggerSchedule,
  onCompleteSchedule,
  onCancelSchedule,
  onTakeoverScheduleHand,
}: WatchOrderDrawerProps) {
  const enclaveOptions = useMemo(() => {
    const merged = new Set<string>(['shop', ...enclaves.map((e) => e.trim()).filter(Boolean)]);
    return Array.from(merged);
  }, [enclaves]);

  // Create form state
  const [name, setName] = useState('Limited Drop');
  const [url, setUrl] = useState('https://shop.example.com/item/limited-drop');
  const [enclave, setEnclave] = useState('shop');
  const [executionProfile, setExecutionProfile] =
    useState<ScheduleExecutionProfile>('hybrid_protocol');
  const [calibrateServerClock, setCalibrateServerClock] = useState(true);
  const [triggerKind, setTriggerKind] = useState<TriggerKindDraft>('at');

  // Countdown At trigger fields
  const [runAtInput, setRunAtInput] = useState(() => defaultRunAtLocalInput(120));
  const [prewarmSecsInput, setPrewarmSecsInput] = useState('15');

  // Restock Poll trigger fields
  const [intervalMsInput, setIntervalMsInput] = useState('2000');
  const [maxAttemptsInput, setMaxAttemptsInput] = useState('100');
  const [watchMode, setWatchMode] = useState<'eco' | 'full'>('eco');
  const [conditionKind, setConditionKind] = useState<ConditionKindDraft>('text_contains');
  const [conditionNeedle, setConditionNeedle] = useState('立即购买');
  const [conditionRole, setConditionRole] = useState('button');
  const [conditionCaseSensitive, setConditionCaseSensitive] = useState(false);

  // Hybrid protocol optional probe & action fields
  const [probeUrl, setProbeUrl] = useState('https://shop.example.com/api/stock?sku=A1');
  const [probeMethod, setProbeMethod] = useState('GET');
  const [probeMatchJsonPath, setProbeMatchJsonPath] = useState('in_stock');
  const [probeMatchContains, setProbeMatchContains] = useState('true');
  const [probeRespectEtag, setProbeRespectEtag] = useState(true);

  const [actionUrl, setActionUrl] = useState('https://shop.example.com/api/order');
  const [actionMethod, setActionMethod] = useState('POST');
  const [actionBody, setActionBody] = useState('{"sku":"A1"}');
  const [extractCheckoutPath, setExtractCheckoutPath] = useState('data.checkout_url');
  const [extractOrderIdPath, setExtractOrderIdPath] = useState('data.order_id');

  // Script Pipeline (0-Browser) profile fields
  const [selectedScriptName, setSelectedScriptName] = useState('builtin-order-pipeline');
  const [scriptVarsInput, setScriptVarsInput] = useState('sku=KEYCAP-A1\nqty=1');

  // Pre-payment & handoff fields
  const [prePaymentClickText, setPrePaymentClickText] = useState('立即购买');
  const [handoffMode, setHandoffMode] = useState<ScheduleHandoffMode>('wait_for_human_payment');
  const [notifyDesktop, setNotifyDesktop] = useState(true);

  // UI feedback & per-task state
  const [formBusy, setFormBusy] = useState(false);
  const [refreshing, setRefreshing] = useState(false);
  const [busyTaskId, setBusyTaskId] = useState<string | null>(null);
  const [formError, setFormError] = useState<string | null>(null);
  const [formNotice, setFormNotice] = useState<string | null>(null);
  const [completeNotes, setCompleteNotes] = useState<Record<string, string>>({});
  const [copiedLabel, setCopiedLabel] = useState<string | null>(null);

  const summaryCounts = useMemo(() => {
    let waitingHuman = 0;
    let active = 0;
    let completed = 0;
    for (const task of schedules) {
      if (
        task.state === 'waiting_human_payment' ||
        task.state === 'waiting_human_verification'
      ) {
        waitingHuman += 1;
        active += 1;
      } else if (!isTerminalState(task.state)) {
        active += 1;
      } else if (task.state === 'completed') {
        completed += 1;
      }
    }
    return { waitingHuman, active, completed };
  }, [schedules]);

  if (!open) {
    return null;
  }

  const copyValue = async (text: string, label: string) => {
    try {
      if (typeof navigator !== 'undefined' && navigator.clipboard?.writeText) {
        await navigator.clipboard.writeText(text);
        setCopiedLabel(`Copied ${label}`);
        window.setTimeout(() => setCopiedLabel(null), 2000);
      }
    } catch {
      // Ignore clipboard permission errors in restricted contexts.
    }
  };

  const handleRefresh = async () => {
    if (refreshing || busy) {
      return;
    }
    setRefreshing(true);
    setFormError(null);
    try {
      await onRefresh();
    } catch (err) {
      setFormError(err instanceof Error ? err.message : 'Failed to refresh Watch & Order tasks.');
    } finally {
      setRefreshing(false);
    }
  };

  const handleCreateSubmit = async (event: FormEvent<HTMLFormElement>) => {
    event.preventDefault();
    if (formBusy || busy) {
      return;
    }

    const trimmedName = name.trim();
    const trimmedUrl = url.trim();
    if (!trimmedName) {
      setFormError('Task name is required.');
      return;
    }
    if (!trimmedUrl || !/^https?:\/\//i.test(trimmedUrl)) {
      setFormError('Target URL must start with http:// or https://.');
      return;
    }

    let trigger: ScheduleTrigger;
    if (triggerKind === 'at') {
      const parsedDate = new Date(runAtInput);
      if (Number.isNaN(parsedDate.getTime())) {
        setFormError('Countdown target timestamp is invalid.');
        return;
      }
      const prewarmSecs = Math.max(0, Math.round(Number(prewarmSecsInput) || 0));
      trigger = {
        kind: 'at',
        run_at: parsedDate.toISOString(),
        prewarm_secs: prewarmSecs,
      };
    } else {
      const intervalMs = Math.round(Number(intervalMsInput));
      if (!Number.isFinite(intervalMs) || intervalMs < 500) {
        setFormError('Restock poll interval must be at least 500 ms (safety rate limit).');
        return;
      }
      const rawMax = maxAttemptsInput.trim();
      let maxAttempts: number | null = null;
      if (rawMax.length > 0) {
        const parsedMax = Math.round(Number(rawMax));
        if (!Number.isFinite(parsedMax) || parsedMax < 1) {
          setFormError('Max attempts must be a positive integer or blank.');
          return;
        }
        maxAttempts = parsedMax;
      }

      const trimmedNeedle = conditionNeedle.trim();
      let condition: ScheduleWatchCondition;
      if (conditionKind === 'always') {
        condition = { kind: 'always' };
      } else if (conditionKind === 'text_contains') {
        if (!trimmedNeedle) {
          setFormError('Condition needle text is required for text_contains.');
          return;
        }
        condition = {
          kind: 'text_contains',
          needle: trimmedNeedle,
          case_sensitive: conditionCaseSensitive,
        };
      } else if (conditionKind === 'text_absent') {
        if (!trimmedNeedle) {
          setFormError('Condition needle text is required for text_absent.');
          return;
        }
        condition = {
          kind: 'text_absent',
          needle: trimmedNeedle,
          case_sensitive: conditionCaseSensitive,
        };
      } else {
        if (!trimmedNeedle) {
          setFormError('Element accessible name is required for element_present.');
          return;
        }
        condition = {
          kind: 'element_present',
          name_contains: trimmedNeedle,
          ...(conditionRole.trim() ? { role: conditionRole.trim() } : {}),
        };
      }

      trigger = {
        kind: 'poll',
        interval_ms: intervalMs,
        max_attempts: maxAttempts,
        watch_mode: watchMode,
        condition,
      };
    }

    const prePaymentClicks = prePaymentClickText
      .split(',')
      .map((s) => s.trim())
      .filter(Boolean)
      .map((nameContains) => ({ kind: 'click_text' as const, name_contains: nameContains }));

    const req: CreateScheduleRequestDto = {
      name: trimmedName,
      enclave: enclave.trim() || 'shop',
      url: trimmedUrl,
      execution_profile: executionProfile,
      calibrate_server_clock: calibrateServerClock,
      trigger,
      pre_payment_actions: prePaymentClicks,
      handoff_mode: handoffMode,
      notify_desktop: notifyDesktop,
    };

    if (executionProfile === 'hybrid_protocol') {
      const trimmedProbeUrl = probeUrl.trim();
      if (trimmedProbeUrl) {
        req.protocol_probe = {
          url: trimmedProbeUrl,
          method: probeMethod.trim().toUpperCase() || 'GET',
          ...(probeMatchJsonPath.trim() ? { match_json_path: probeMatchJsonPath.trim() } : {}),
          ...(probeMatchContains.trim() ? { match_contains: probeMatchContains.trim() } : {}),
          respect_etag: probeRespectEtag,
        };
      }
      const trimmedActionUrl = actionUrl.trim();
      if (trimmedActionUrl) {
        req.protocol_action = {
          url: trimmedActionUrl,
          method: actionMethod.trim().toUpperCase() || 'POST',
          ...(actionBody.trim() ? { body: actionBody.trim() } : {}),
          ...(extractCheckoutPath.trim()
            ? { extract_checkout_url_json_path: extractCheckoutPath.trim() }
            : {}),
          ...(extractOrderIdPath.trim()
            ? { extract_order_id_json_path: extractOrderIdPath.trim() }
            : {}),
        };
      }
    }

    if (executionProfile === 'script_pipeline') {
      const effectiveScript =
        selectedScriptName.trim() || scripts[0]?.name || '';
      if (!effectiveScript) {
        setFormError('Select a saved script for the Script Pipeline (0-Browser) execution profile.');
        return;
      }
      req.script_name = effectiveScript;
      const parsedScriptVars = parseKeyValueLines(scriptVarsInput);
      if (Object.keys(parsedScriptVars).length > 0) {
        req.script_vars = parsedScriptVars;
      }
    }

    setFormBusy(true);
    setFormError(null);
    setFormNotice(null);
    try {
      await onCreateSchedule(req);
      setFormNotice(
        `Armed "${trimmedName}" (${profileLabel(executionProfile)}) — will pause safely for human verification & payment.`
      );
    } catch (err) {
      setFormError(err instanceof Error ? err.message : 'Failed to create Watch & Order task.');
    } finally {
      setFormBusy(false);
    }
  };

  const runTaskAction = async (taskId: string, action: () => Promise<void> | void) => {
    if (busyTaskId !== null || busy) {
      return;
    }
    setBusyTaskId(taskId);
    setFormError(null);
    try {
      await action();
    } catch (err) {
      setFormError(err instanceof Error ? err.message : 'Schedule action failed.');
    } finally {
      setBusyTaskId(null);
    }
  };

  return (
    <div
      className="drawer-backdrop"
      role="presentation"
      onClick={(event) => {
        if (event.target === event.currentTarget) {
          onClose();
        }
      }}
    >
      <aside
        className="drawer-panel watch-drawer-panel"
        role="dialog"
        aria-modal="true"
        aria-labelledby="watch-order-drawer-title"
      >
        <div className="drawer-header">
          <div className="drawer-title-group">
            <span className="drawer-kicker">WAVE E · TURBO WATCH-AND-ORDER · HUMAN HANDOFF</span>
            <h2 id="watch-order-drawer-title" className="drawer-title">
              Scheduled Watch &amp; Order
            </h2>
          </div>
          <div className="drawer-header-actions">
            <span className="eco-mode-chip">{connectionModeLabel(connectionMode)}</span>
            <button
              type="button"
              className="btn btn--xs"
              onClick={() => void handleRefresh()}
              disabled={refreshing || busy}
            >
              {refreshing ? 'Refreshing…' : 'Refresh'}
            </button>
            <button type="button" className="btn btn--xs" onClick={onClose}>
              Close
            </button>
          </div>
        </div>

        <div className="drawer-body watch-drawer-body">
          {/* Mandatory Human-in-the-Loop Safety Guard Banner */}
          <div className="watch-safety-banner" role="note">
            <span className="watch-safety-badge">HUMAN-IN-THE-LOOP GUARD</span>
            <p className="watch-safety-copy">
              <strong>Always pauses for human verification &amp; payment.</strong> Anti-bot or
              CAPTCHA challenges halt immediately in{' '}
              <code>waiting_human_verification</code> for manual takeover, and checkout stops in{' '}
              <code>waiting_human_payment</code> for you to confirm &amp; pay. Sahasra never
              auto-pays or bypasses verification.
            </p>
          </div>

          {/* Summary Strip */}
          <div className="watch-summary-strip">
            <div className="watch-summary-card">
              <span className="eco-meta-label">Waiting Human</span>
              <strong
                className={`watch-summary-num ${
                  summaryCounts.waitingHuman > 0 ? 'watch-summary-num--alert' : ''
                }`}
              >
                {summaryCounts.waitingHuman}
              </strong>
            </div>
            <div className="watch-summary-card">
              <span className="eco-meta-label">Active / Armed</span>
              <strong className="watch-summary-num">{summaryCounts.active}</strong>
            </div>
            <div className="watch-summary-card">
              <span className="eco-meta-label">Completed</span>
              <strong className="watch-summary-num watch-summary-num--ok">
                {summaryCounts.completed}
              </strong>
            </div>
            <div className="watch-summary-card">
              <span className="eco-meta-label">Total Persisted</span>
              <strong className="watch-summary-num">{schedules.length}</strong>
            </div>
          </div>

          {copiedLabel && (
            <div className="validation-banner validation-banner--ok" role="status">
              {copiedLabel}
            </div>
          )}

          {formError && (
            <div className="validation-banner validation-banner--err" role="alert">
              {formError}
            </div>
          )}

          {formNotice && (
            <div className="validation-banner validation-banner--ok" role="status">
              {formNotice}
            </div>
          )}

          {/* Create Watch / Countdown / Hybrid-Protocol Form */}
          <form className="eco-card eco-form" onSubmit={(event) => void handleCreateSubmit(event)}>
            <div className="eco-card-header">
              <div>
                <h3 className="eco-card-title">Arm New Watch / Countdown Task</h3>
                <p className="eco-card-subtitle">
                  Configure Standard Browser, Turbo Browser, sub-20ms Hybrid Protocol, or
                  Zero-Browser Script Pipeline execution with server clock calibration.
                </p>
              </div>
              <span className="eco-pill eco-pill--gold">NEVER AUTO-PAYS</span>
            </div>

            <div className="watch-form-grid">
              <div className="eco-field-group">
                <label htmlFor="watch-name" className="eco-field-label">
                  Task Name
                </label>
                <input
                  id="watch-name"
                  type="text"
                  className="eco-input"
                  value={name}
                  onChange={(e) => setName(e.target.value)}
                  placeholder="Limited Drop"
                  disabled={formBusy}
                />
              </div>

              <div className="eco-field-group">
                <label htmlFor="watch-enclave" className="eco-field-label">
                  Enclave (Isolated Session)
                </label>
                <select
                  id="watch-enclave"
                  className="eco-select"
                  value={enclave}
                  onChange={(e) => setEnclave(e.target.value)}
                  disabled={formBusy}
                >
                  {enclaveOptions.map((enc) => (
                    <option key={enc} value={enc}>
                      {enc}
                    </option>
                  ))}
                </select>
              </div>

              <div className="eco-field-group watch-form-span-2">
                <label htmlFor="watch-url" className="eco-field-label">
                  Target Product / Event URL
                </label>
                <input
                  id="watch-url"
                  type="url"
                  className="eco-input"
                  value={url}
                  onChange={(e) => setUrl(e.target.value)}
                  placeholder="https://example.com/item"
                  disabled={formBusy}
                />
              </div>
            </div>

            {/* Execution Profile Selector */}
            <div className="eco-field-group">
              <span className="eco-field-label">Execution Profile</span>
              <div className="watch-profile-grid" role="radiogroup" aria-label="Execution Profile">
                {(
                  [
                    {
                      id: 'standard_browser',
                      title: 'Standard Browser',
                      desc: 'Full Chromium AXTree flow + pre-warm',
                    },
                    {
                      id: 'turbo_browser',
                      title: 'Turbo Browser',
                      desc: 'Pre-warmed pool + clock-calibrated burst',
                    },
                    {
                      id: 'hybrid_protocol',
                      title: 'Hybrid Protocol',
                      desc: 'HTTP probe + API order → Chromium handoff',
                    },
                    {
                      id: 'script_pipeline',
                      title: 'Script Pipeline (0-Browser)',
                      desc: 'Hot-reloaded script (~2–8 MiB, 0 Chromium unless handoff)',
                    },
                  ] as const
                ).map((option) => (
                  <button
                    key={option.id}
                    type="button"
                    role="radio"
                    aria-checked={executionProfile === option.id}
                    className={`watch-profile-card ${
                      executionProfile === option.id ? 'watch-profile-card--active' : ''
                    }`}
                    onClick={() => setExecutionProfile(option.id)}
                    disabled={formBusy}
                  >
                    <strong>{option.title}</strong>
                    <span>{option.desc}</span>
                  </button>
                ))}
              </div>
            </div>

            {/* Trigger Mode Toggle */}
            <div className="watch-trigger-header">
              <div className="segmented" role="group" aria-label="Trigger mode">
                <button
                  type="button"
                  className={`segmented-btn ${triggerKind === 'at' ? 'segmented-btn--active' : ''}`}
                  onClick={() => setTriggerKind('at')}
                  aria-pressed={triggerKind === 'at'}
                >
                  Countdown At
                </button>
                <button
                  type="button"
                  className={`segmented-btn ${
                    triggerKind === 'poll' ? 'segmented-btn--active' : ''
                  }`}
                  onClick={() => setTriggerKind('poll')}
                  aria-pressed={triggerKind === 'poll'}
                >
                  Restock Poll
                </button>
              </div>

              <label className="eco-inline-check">
                <input
                  type="checkbox"
                  checked={calibrateServerClock}
                  onChange={(e) => setCalibrateServerClock(e.target.checked)}
                  disabled={formBusy}
                />
                <span>Calibrate Server Clock</span>
              </label>
            </div>

            {triggerKind === 'at' ? (
              <div className="eco-subpanel">
                <div className="watch-form-grid">
                  <div className="eco-field-group">
                    <label htmlFor="watch-run-at" className="eco-field-label">
                      Launch Time (Local → UTC ISO-8601)
                    </label>
                    <input
                      id="watch-run-at"
                      type="datetime-local"
                      step={1}
                      className="eco-input"
                      value={runAtInput}
                      onChange={(e) => setRunAtInput(e.target.value)}
                      disabled={formBusy}
                    />
                  </div>
                  <div className="eco-field-group">
                    <label htmlFor="watch-prewarm" className="eco-field-label">
                      Pre-warm Seconds
                    </label>
                    <input
                      id="watch-prewarm"
                      type="number"
                      min={0}
                      max={600}
                      className="eco-input"
                      value={prewarmSecsInput}
                      onChange={(e) => setPrewarmSecsInput(e.target.value)}
                      disabled={formBusy}
                    />
                  </div>
                </div>
                <div className="watch-preset-row">
                  <span className="eco-meta-label">Quick offset:</span>
                  {[30, 120, 600].map((sec) => (
                    <button
                      key={sec}
                      type="button"
                      className="btn btn--xs"
                      onClick={() => setRunAtInput(defaultRunAtLocalInput(sec))}
                    >
                      +{sec < 60 ? `${sec}s` : `${sec / 60}m`}
                    </button>
                  ))}
                </div>
              </div>
            ) : (
              <div className="eco-subpanel">
                <div className="watch-form-grid">
                  <div className="eco-field-group">
                    <label htmlFor="watch-interval" className="eco-field-label">
                      Poll Interval (ms, min 500)
                    </label>
                    <input
                      id="watch-interval"
                      type="number"
                      min={500}
                      step={100}
                      className="eco-input"
                      value={intervalMsInput}
                      onChange={(e) => setIntervalMsInput(e.target.value)}
                      disabled={formBusy}
                    />
                  </div>
                  <div className="eco-field-group">
                    <label htmlFor="watch-max-attempts" className="eco-field-label">
                      Max Attempts
                    </label>
                    <input
                      id="watch-max-attempts"
                      type="number"
                      min={1}
                      className="eco-input"
                      value={maxAttemptsInput}
                      onChange={(e) => setMaxAttemptsInput(e.target.value)}
                      placeholder="100"
                      disabled={formBusy}
                    />
                  </div>
                  <div className="eco-field-group">
                    <label htmlFor="watch-mode" className="eco-field-label">
                      Watch Mode
                    </label>
                    <select
                      id="watch-mode"
                      className="eco-select"
                      value={watchMode}
                      onChange={(e) => setWatchMode(e.target.value === 'full' ? 'full' : 'eco')}
                      disabled={formBusy}
                    >
                      <option value="eco">Eco (~2 MiB HTTP, escalate on match)</option>
                      <option value="full">Full (Live Chromium)</option>
                    </select>
                  </div>
                  <div className="eco-field-group">
                    <label htmlFor="watch-cond-kind" className="eco-field-label">
                      Match Condition
                    </label>
                    <select
                      id="watch-cond-kind"
                      className="eco-select"
                      value={conditionKind}
                      onChange={(e) => setConditionKind(e.target.value as ConditionKindDraft)}
                      disabled={formBusy}
                    >
                      <option value="text_contains">Text Contains</option>
                      <option value="text_absent">Text Absent (Sold Out disappears)</option>
                      <option value="element_present">AXTree Element Present</option>
                      <option value="always">Always Match</option>
                    </select>
                  </div>
                </div>

                {conditionKind !== 'always' && (
                  <div className="watch-form-grid">
                    <div className="eco-field-group">
                      <label htmlFor="watch-needle" className="eco-field-label">
                        {conditionKind === 'element_present' ? 'Element Name Contains' : 'Needle'}
                      </label>
                      <input
                        id="watch-needle"
                        type="text"
                        className="eco-input"
                        value={conditionNeedle}
                        onChange={(e) => setConditionNeedle(e.target.value)}
                        placeholder="立即购买"
                        disabled={formBusy}
                      />
                    </div>
                    {conditionKind === 'element_present' ? (
                      <div className="eco-field-group">
                        <label htmlFor="watch-role" className="eco-field-label">
                          Optional ARIA Role
                        </label>
                        <input
                          id="watch-role"
                          type="text"
                          className="eco-input"
                          value={conditionRole}
                          onChange={(e) => setConditionRole(e.target.value)}
                          placeholder="button"
                          disabled={formBusy}
                        />
                      </div>
                    ) : (
                      <div className="eco-field-group watch-align-end">
                        <label className="eco-inline-check">
                          <input
                            type="checkbox"
                            checked={conditionCaseSensitive}
                            onChange={(e) => setConditionCaseSensitive(e.target.checked)}
                            disabled={formBusy}
                          />
                          <span>Case Sensitive</span>
                        </label>
                      </div>
                    )}
                  </div>
                )}
              </div>
            )}

            {/* Hybrid Protocol Probe & Action Subpanel */}
            {executionProfile === 'hybrid_protocol' && (
              <div className="eco-subpanel watch-hybrid-panel">
                <div className="eco-inline-group">
                  <span className="eco-sub-heading">Hybrid Protocol Probe &amp; Action</span>
                  <span className="eco-pill eco-pill--jade">ETag + JSON Path</span>
                </div>
                <div className="watch-form-grid">
                  <div className="eco-field-group watch-form-span-2">
                    <label htmlFor="watch-probe-url" className="eco-field-label">
                      Protocol Probe URL (Stock / Availability API)
                    </label>
                    <input
                      id="watch-probe-url"
                      type="text"
                      className="eco-input"
                      value={probeUrl}
                      onChange={(e) => setProbeUrl(e.target.value)}
                      placeholder="https://example.com/api/stock"
                      disabled={formBusy}
                    />
                  </div>
                  <div className="eco-field-group">
                    <label htmlFor="watch-probe-method" className="eco-field-label">
                      Probe Method
                    </label>
                    <select
                      id="watch-probe-method"
                      className="eco-select"
                      value={probeMethod}
                      onChange={(e) => setProbeMethod(e.target.value)}
                      disabled={formBusy}
                    >
                      <option value="GET">GET</option>
                      <option value="POST">POST</option>
                    </select>
                  </div>
                  <div className="eco-field-group watch-align-end">
                    <label className="eco-inline-check">
                      <input
                        type="checkbox"
                        checked={probeRespectEtag}
                        onChange={(e) => setProbeRespectEtag(e.target.checked)}
                        disabled={formBusy}
                      />
                      <span>Respect ETag / 304</span>
                    </label>
                  </div>
                  <div className="eco-field-group">
                    <label htmlFor="watch-probe-path" className="eco-field-label">
                      Match JSON Path
                    </label>
                    <input
                      id="watch-probe-path"
                      type="text"
                      className="eco-input"
                      value={probeMatchJsonPath}
                      onChange={(e) => setProbeMatchJsonPath(e.target.value)}
                      placeholder="in_stock"
                      disabled={formBusy}
                    />
                  </div>
                  <div className="eco-field-group">
                    <label htmlFor="watch-probe-contains" className="eco-field-label">
                      Match Contains
                    </label>
                    <input
                      id="watch-probe-contains"
                      type="text"
                      className="eco-input"
                      value={probeMatchContains}
                      onChange={(e) => setProbeMatchContains(e.target.value)}
                      placeholder="true"
                      disabled={formBusy}
                    />
                  </div>
                </div>

                <div className="watch-form-grid">
                  <div className="eco-field-group">
                    <label htmlFor="watch-action-url" className="eco-field-label">
                      Protocol Action URL (Pre-Payment Reservation)
                    </label>
                    <input
                      id="watch-action-url"
                      type="text"
                      className="eco-input"
                      value={actionUrl}
                      onChange={(e) => setActionUrl(e.target.value)}
                      placeholder="https://example.com/api/order"
                      disabled={formBusy}
                    />
                  </div>
                  <div className="eco-field-group">
                    <label htmlFor="watch-action-method" className="eco-field-label">
                      Action Method
                    </label>
                    <select
                      id="watch-action-method"
                      className="eco-select"
                      value={actionMethod}
                      onChange={(e) => setActionMethod(e.target.value)}
                      disabled={formBusy}
                    >
                      <option value="POST">POST</option>
                      <option value="PUT">PUT</option>
                    </select>
                  </div>
                  <div className="eco-field-group watch-form-span-2">
                    <label htmlFor="watch-action-body" className="eco-field-label">
                      Action Request Body (JSON)
                    </label>
                    <input
                      id="watch-action-body"
                      type="text"
                      className="eco-input"
                      value={actionBody}
                      onChange={(e) => setActionBody(e.target.value)}
                      placeholder='{"sku":"A1"}'
                      disabled={formBusy}
                    />
                  </div>
                  <div className="eco-field-group">
                    <label htmlFor="watch-checkout-path" className="eco-field-label">
                      Extract Checkout URL JSON Path
                    </label>
                    <input
                      id="watch-checkout-path"
                      type="text"
                      className="eco-input"
                      value={extractCheckoutPath}
                      onChange={(e) => setExtractCheckoutPath(e.target.value)}
                      placeholder="data.checkout_url"
                      disabled={formBusy}
                    />
                  </div>
                  <div className="eco-field-group">
                    <label htmlFor="watch-order-path" className="eco-field-label">
                      Extract Order ID JSON Path
                    </label>
                    <input
                      id="watch-order-path"
                      type="text"
                      className="eco-input"
                      value={extractOrderIdPath}
                      onChange={(e) => setExtractOrderIdPath(e.target.value)}
                      placeholder="data.order_id"
                      disabled={formBusy}
                    />
                  </div>
                </div>
              </div>
            )}

            {/* Script Pipeline (0-Browser) Subpanel */}
            {executionProfile === 'script_pipeline' && (
              <div className="eco-subpanel watch-script-panel">
                <div className="eco-inline-group">
                  <span className="eco-sub-heading">Zero-Browser Script Pipeline</span>
                  <span className="eco-pill eco-pill--emerald">~2–8 MiB RAM · 0 CHROMIUM</span>
                </div>
                <p className="eco-card-subtitle">
                  Runs at ~2–8 MiB RAM without Chromium; only opens a browser window if human
                  verification or payment handoff is needed — never bypasses CAPTCHAs or auto-pays.
                </p>
                <div className="watch-form-grid">
                  <div className="eco-field-group watch-form-span-2">
                    <label htmlFor="watch-script-select" className="eco-field-label">
                      Script (from Live Registry)
                    </label>
                    <select
                      id="watch-script-select"
                      className="eco-select"
                      value={
                        scripts.some((s) => s.name === selectedScriptName)
                          ? selectedScriptName
                          : (scripts[0]?.name ?? selectedScriptName)
                      }
                      onChange={(e) => setSelectedScriptName(e.target.value)}
                      disabled={formBusy}
                    >
                      {scripts.length === 0 ? (
                        <option value={selectedScriptName}>{selectedScriptName}</option>
                      ) : (
                        scripts.map((script) => (
                          <option key={script.name} value={script.name}>
                            {script.name} · {script.kind} ({script.source})
                          </option>
                        ))
                      )}
                    </select>
                  </div>
                  <div className="eco-field-group watch-form-span-2">
                    <label htmlFor="watch-script-vars" className="eco-field-label">
                      Script Variables (one <code>key=value</code> per line)
                    </label>
                    <textarea
                      id="watch-script-vars"
                      className="eco-textarea script-vars-textarea"
                      rows={3}
                      spellCheck={false}
                      value={scriptVarsInput}
                      onChange={(e) => setScriptVarsInput(e.target.value)}
                      placeholder={'sku=KEYCAP-A1\nqty=1'}
                      disabled={formBusy}
                    />
                  </div>
                </div>
              </div>
            )}

            {/* Pre-Payment Actions & Handoff Options */}
            <div className="watch-form-grid">
              <div className="eco-field-group">
                <label htmlFor="watch-click-text" className="eco-field-label">
                  Pre-Payment Click Text (comma-separated)
                </label>
                <input
                  id="watch-click-text"
                  type="text"
                  className="eco-input"
                  value={prePaymentClickText}
                  onChange={(e) => setPrePaymentClickText(e.target.value)}
                  placeholder="立即购买, 提交订单"
                  disabled={formBusy}
                />
              </div>
              <div className="eco-field-group">
                <label htmlFor="watch-handoff-mode" className="eco-field-label">
                  Mandatory Human Handoff Mode
                </label>
                <select
                  id="watch-handoff-mode"
                  className="eco-select"
                  value={handoffMode}
                  onChange={(e) => setHandoffMode(e.target.value as ScheduleHandoffMode)}
                  disabled={formBusy}
                >
                  <option value="wait_for_human_payment">
                    Wait for Human Payment (Takeover)
                  </option>
                  <option value="wait_for_human_review">Wait for Human Review (Takeover)</option>
                </select>
              </div>
            </div>

            <div className="watch-submit-footer">
              <div className="eco-inline-group">
                <label className="eco-inline-check">
                  <input
                    type="checkbox"
                    checked={notifyDesktop}
                    onChange={(e) => setNotifyDesktop(e.target.checked)}
                    disabled={formBusy}
                  />
                  <span>OS Desktop Notification on Handoff</span>
                </label>
                <span className="watch-handoff-pledge">
                  Always pauses for human verification &amp; payment
                </span>
              </div>

              <button type="submit" className="btn btn--gold btn--xs" disabled={formBusy || busy}>
                {formBusy ? 'Arming…' : '+ Arm Watch Task'}
              </button>
            </div>
          </form>

          {/* Live Scheduled Tasks List */}
          <section className="eco-card" aria-label="Live scheduled watch tasks">
            <div className="eco-card-header">
              <div>
                <h3 className="eco-card-title">Live Watch-and-Order Queue</h3>
                <p className="eco-card-subtitle">
                  Real-time daemon schedules with calibrated clock offset, RTT, and sub-20ms
                  dispatch telemetry.
                </p>
              </div>
              <span className="eco-pill eco-pill--muted">{schedules.length} task(s)</span>
            </div>

            {schedules.length === 0 ? (
              <p className="ep-empty-note">
                No scheduled Watch-and-Order tasks armed yet. Create one above to monitor a drop or
                restock.
              </p>
            ) : (
              <div className="watch-task-list">
                {schedules.map((task) => {
                  const isBusy = busyTaskId === task.id;
                  const terminal = isTerminalState(task.state);
                  const needsPayment = task.state === 'waiting_human_payment';
                  const needsVerify = task.state === 'waiting_human_verification';
                  const sub20ms =
                    task.trigger_dispatch_latency_ms !== null &&
                    task.trigger_dispatch_latency_ms < 20;

                  return (
                    <article
                      key={task.id}
                      className={`watch-task-card ${
                        needsPayment
                          ? 'watch-task-card--payment'
                          : needsVerify
                            ? 'watch-task-card--verify'
                            : ''
                      }`}
                    >
                      <div className="watch-task-top">
                        <div className="eco-inline-group">
                          <strong className="watch-task-name">{task.name}</strong>
                          <code className="eco-engine-id">{task.id}</code>
                          <span className="eco-pill eco-pill--muted">{task.enclave}</span>
                          {task.persisted && (
                            <span className="eco-pill eco-pill--muted" title="SQLite persisted">
                              PERSISTED
                            </span>
                          )}
                        </div>
                        <div className="eco-inline-group">
                          <span className={`eco-pill ${profilePillClass(task.execution_profile)}`}>
                            {profileLabel(task.execution_profile)}
                          </span>
                          <span className={`eco-pill ${statePillClass(task.state)}`}>
                            {stateLabel(task.state)}
                          </span>
                        </div>
                      </div>

                      <div className="watch-task-url" title={task.url}>
                        {task.url}
                      </div>

                      {/* Latency & Telemetry Strip */}
                      <div className="watch-telemetry-grid">
                        <div className="watch-metric-cell">
                          <span className="eco-meta-label">Clock Offset</span>
                          <span className="watch-metric-val">
                            {formatSignedMs(task.clock_offset_ms)}
                          </span>
                        </div>
                        <div className="watch-metric-cell">
                          <span className="eco-meta-label">Probe RTT</span>
                          <span className="watch-metric-val">
                            {task.probe_rtt_ms !== null ? `${Math.round(task.probe_rtt_ms)} ms` : '—'}
                          </span>
                        </div>
                        <div
                          className={`watch-metric-cell ${
                            sub20ms ? 'watch-metric-cell--turbo' : ''
                          }`}
                        >
                          <span className="eco-meta-label">Trigger Dispatch</span>
                          <span className="watch-metric-val">
                            {task.trigger_dispatch_latency_ms !== null
                              ? `${Math.round(task.trigger_dispatch_latency_ms)} ms`
                              : '—'}
                            {sub20ms && (
                              <span className="watch-sub20-tag" title="Sub-20ms Turbo dispatch">
                                &lt;20ms
                              </span>
                            )}
                          </span>
                        </div>
                        <div className="watch-metric-cell">
                          <span className="eco-meta-label">Attempts / Match</span>
                          <span className="watch-metric-val">
                            #{task.attempts} · {task.last_condition_matched ? 'Matched' : 'Waiting'}
                          </span>
                        </div>
                      </div>

                      {/* Order / Checkout / Hand Binding Metadata */}
                      {(task.order_id || task.checkout_url || task.hand_id || task.script_name) && (
                        <div className="watch-handoff-meta">
                          {task.script_name && (
                            <span className="eco-pill eco-pill--emerald">
                              Script: {task.script_name}
                            </span>
                          )}
                          {task.hand_id && (
                            <span className="eco-pill eco-pill--azure">
                              Hand: {task.hand_id}
                            </span>
                          )}
                          {task.order_id && (
                            <button
                              type="button"
                              className="eco-hash-badge"
                              onClick={() => void copyValue(task.order_id!, 'order ID')}
                              title="Click to copy Order ID"
                            >
                              Order: {task.order_id}
                            </button>
                          )}
                          {task.checkout_url && (
                            <button
                              type="button"
                              className="eco-inline-cmd watch-checkout-chip"
                              onClick={() => void copyValue(task.checkout_url!, 'checkout URL')}
                              title={`Click to copy checkout URL: ${task.checkout_url}`}
                            >
                              Checkout: {task.checkout_url}
                            </button>
                          )}
                        </div>
                      )}

                      {task.last_note && <p className="watch-task-note">{task.last_note}</p>}
                      {task.last_error && (
                        <p className="watch-task-error" role="alert">
                          Error: {task.last_error}
                        </p>
                      )}

                      {/* Completion Note + Action Buttons */}
                      <div className="watch-task-footer">
                        <div className="watch-task-timestamps">
                          <span>Updated {formatShortTimestamp(task.updated_at)}</span>
                          {task.handoff_at && (
                            <span>· Handoff {formatShortTimestamp(task.handoff_at)}</span>
                          )}
                          {task.completed_at && (
                            <span>· Done {formatShortTimestamp(task.completed_at)}</span>
                          )}
                        </div>

                        <div className="watch-task-actions">
                          {needsPayment && (
                            <button
                              type="button"
                              className="btn btn--gold btn--xs watch-takeover-cta"
                              disabled={isBusy}
                              onClick={() =>
                                void runTaskAction(task.id, () => onTakeoverScheduleHand(task))
                              }
                            >
                              Takeover &amp; Pay{task.hand_id ? ` (${task.hand_id})` : ''}
                            </button>
                          )}

                          {needsVerify && (
                            <>
                              <button
                                type="button"
                                className="btn btn--crimson btn--xs watch-takeover-cta"
                                disabled={isBusy}
                                onClick={() =>
                                  void runTaskAction(task.id, () => onTakeoverScheduleHand(task))
                                }
                              >
                                Resolve Verification{task.hand_id ? ` (${task.hand_id})` : ''}
                              </button>
                              <button
                                type="button"
                                className="btn btn--jade btn--xs"
                                disabled={isBusy}
                                onClick={() =>
                                  void runTaskAction(task.id, () =>
                                    onCompleteSchedule(task.id, {
                                      note:
                                        completeNotes[task.id]?.trim() ||
                                        'Verification completed by human operator',
                                      resume_after_verification: true,
                                    })
                                  )
                                }
                              >
                                Resume to Checkout
                              </button>
                            </>
                          )}

                          {!terminal && !needsPayment && !needsVerify && (
                            <button
                              type="button"
                              className="btn btn--jade btn--xs"
                              disabled={isBusy}
                              onClick={() =>
                                void runTaskAction(task.id, () => onTriggerSchedule(task.id))
                              }
                            >
                              Trigger Now
                            </button>
                          )}

                          {!terminal && (
                            <>
                              <input
                                type="text"
                                className="eco-input watch-note-input"
                                value={completeNotes[task.id] ?? ''}
                                onChange={(e) =>
                                  setCompleteNotes((prev) => ({
                                    ...prev,
                                    [task.id]: e.target.value,
                                  }))
                                }
                                placeholder="Optional completion note…"
                                aria-label={`Completion note for ${task.name}`}
                                disabled={isBusy}
                              />
                              <button
                                type="button"
                                className="btn btn--xs"
                                disabled={isBusy}
                                onClick={() =>
                                  void runTaskAction(task.id, () =>
                                    onCompleteSchedule(task.id, {
                                      note: completeNotes[task.id]?.trim() || undefined,
                                    })
                                  )
                                }
                              >
                                Mark Completed
                              </button>
                              <button
                                type="button"
                                className="btn btn--xs btn--danger-subtle"
                                disabled={isBusy}
                                onClick={() =>
                                  void runTaskAction(task.id, () => onCancelSchedule(task.id))
                                }
                              >
                                Cancel
                              </button>
                            </>
                          )}
                        </div>
                      </div>
                    </article>
                  );
                })}
              </div>
            )}
          </section>
        </div>
      </aside>
    </div>
  );
}
