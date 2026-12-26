import { useEffect, useMemo, useRef, useState, type FormEvent } from 'react';
import type {
  ConnectionMode,
  Edition,
  SwarmRunDto,
  SwarmRunRequestDto,
  SwarmTaskDraft,
  SwarmTaskResultDto,
} from '../types/control-plane';
import { editionDisplayName, editionMaxSwarmConcurrency } from '../data/demo-fixtures';

export interface SwarmLauncherModalProps {
  open: boolean;
  edition: Edition;
  activeRun: SwarmRunDto | null;
  connectionMode: ConnectionMode;
  onClose: () => void;
  onLaunch: (request: SwarmRunRequestDto) => void | Promise<void>;
}

const ENCLAVE_OPTIONS = ['research', 'work', 'staging', 'default'] as const;

const PRICING_SCAN_PRESET: readonly Omit<SwarmTaskDraft, 'id'>[] = [
  {
    url: 'https://vendor-a.example.com/pricing',
    goal: 'Extract Pro & Enterprise pricing tiers and annual discount',
  },
  {
    url: 'https://vendor-b.example.com/plans',
    goal: 'Capture seat limits, SSO tier gating, and API quotas',
  },
  {
    url: 'https://vendor-c.example.com/enterprise',
    goal: 'Verify self-hosted deployment options and SLA notes',
  },
];

const DOCS_AUDIT_PRESET: readonly Omit<SwarmTaskDraft, 'id'>[] = [
  {
    url: 'https://docs.rs/rmcp/latest/rmcp/',
    goal: 'Check MCP ToolRouter breaking changes and transport flags',
  },
  {
    url: 'https://tauri.app/release/tauri-2/',
    goal: 'Audit Tauri v2 capability permissions and IPC command ergonomics',
  },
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

function isValidTaskUrl(raw: string): boolean {
  const trimmed = raw.trim();
  if (!trimmed) {
    return false;
  }
  try {
    const parsed = new URL(trimmed);
    return parsed.protocol === 'http:' || parsed.protocol === 'https:';
  } catch {
    return false;
  }
}

function formatElapsedMs(ms: number): string {
  if (ms < 1000) {
    return `${Math.round(ms)}ms`;
  }
  return `${(ms / 1000).toFixed(1)}s`;
}

function taskStateLabel(state: SwarmTaskResultDto['state']): string {
  return state.toUpperCase();
}

export function SwarmLauncherModal({
  open,
  edition,
  activeRun,
  connectionMode,
  onClose,
  onLaunch,
}: SwarmLauncherModalProps) {
  const demo = connectionMode === 'demo-simulation';
  const maxConcurrency = Math.max(1, editionMaxSwarmConcurrency(edition));
  const nextTaskIdRef = useRef(4);

  const [swarmName, setSwarmName] = useState(demo ? 'pricing-scan' : '');
  const [enclave, setEnclave] = useState<string>(demo ? 'research' : 'default');
  const [concurrency, setConcurrency] = useState<number>(() => Math.min(4, maxConcurrency));
  const [engineMode, setEngineMode] = useState<'full' | 'eco'>('full');
  const [tasks, setTasks] = useState<SwarmTaskDraft[]>(() =>
    demo ? PRICING_SCAN_PRESET.map((preset, index) => ({
      id: `task-${index + 1}`,
      url: preset.url,
      goal: preset.goal,
    })) : [{ id: 'task-1', url: '', goal: '' }]
  );
  const [launching, setLaunching] = useState(false);
  const [errorMessage, setErrorMessage] = useState<string | null>(null);

  useEffect(() => {
    setConcurrency((prev) => Math.max(1, Math.min(prev, maxConcurrency)));
  }, [maxConcurrency]);

  const validTasks = useMemo(
    () => tasks.filter((task) => isValidTaskUrl(task.url)),
    [tasks]
  );

  if (!open) {
    return null;
  }

  const effectiveConcurrency = Math.max(1, Math.min(concurrency, maxConcurrency));

  const handleApplyPreset = (
    name: string,
    defaultEnclave: string,
    presetRows: readonly Omit<SwarmTaskDraft, 'id'>[]
  ) => {
    const base = nextTaskIdRef.current;
    nextTaskIdRef.current = base + presetRows.length;
    setSwarmName(name);
    setEnclave(defaultEnclave);
    setTasks(
      presetRows.map((row, idx) => ({
        id: `task-${base + idx}`,
        url: row.url,
        goal: row.goal,
      }))
    );
    setErrorMessage(null);
  };

  const handleAddTask = () => {
    const id = `task-${nextTaskIdRef.current}`;
    nextTaskIdRef.current += 1;
    setTasks((prev) => [...prev, { id, url: '', goal: '' }]);
    setErrorMessage(null);
  };

  const handleRemoveTask = (taskId: string) => {
    setTasks((prev) => prev.filter((task) => task.id !== taskId));
  };

  const handleUpdateTask = (
    taskId: string,
    field: 'url' | 'goal' | 'enclave',
    value: string
  ) => {
    setTasks((prev) =>
      prev.map((task) => {
        if (task.id !== taskId) {
          return task;
        }
        if (field === 'enclave') {
          const nextTask: SwarmTaskDraft = {
            id: task.id,
            url: task.url,
            goal: task.goal,
          };
          if (value) {
            nextTask.enclave = value;
          }
          return nextTask;
        }
        return {
          ...task,
          [field]: value,
        };
      })
    );
    setErrorMessage(null);
  };

  const handleSubmit = async (event: FormEvent<HTMLFormElement>) => {
    event.preventDefault();
    if (launching) {
      return;
    }
    if (validTasks.length === 0) {
      setErrorMessage('Add at least one valid http:// or https:// task URL before launching.');
      return;
    }

    const request: SwarmRunRequestDto = {
      name: swarmName.trim() || 'swarm-run',
      concurrency: effectiveConcurrency,
      engine_mode: engineMode,
      enclave,
      tasks: validTasks.map((task) => {
        const cleaned: SwarmTaskDraft = {
          id: task.id,
          url: task.url.trim(),
          goal: task.goal.trim() || 'Inspect target page',
        };
        if (task.enclave) {
          cleaned.enclave = task.enclave;
        }
        return cleaned;
      }),
    };

    setLaunching(true);
    setErrorMessage(null);
    try {
      await onLaunch(request);
    } catch (err) {
      setErrorMessage(
        err instanceof Error ? err.message : 'Failed to launch parallel swarm run.'
      );
    } finally {
      setLaunching(false);
    }
  };

  const progressPct = activeRun
    ? Math.round((activeRun.completed / Math.max(1, activeRun.total)) * 100)
    : 0;

  return (
    <div
      className="modal-backdrop"
      role="dialog"
      aria-modal="true"
      aria-labelledby="swarm-launcher-title"
      onClick={onClose}
    >
      <div
        className={`swarm-launcher-modal ${
          activeRun ? 'swarm-launcher-modal--with-run' : ''
        }`}
        onClick={(e) => e.stopPropagation()}
      >
        <div className="swarm-launcher-header">
          <div>
            <h2 id="swarm-launcher-title" className="drawer-title">
              Parallel Swarm Launcher
            </h2>
            <p className="drawer-subtitle">
              Orchestrate concurrent browser Hands under RAM Budget Governor &amp; Enclave isolation
            </p>
          </div>

          <div className="swarm-launcher-header-right">
            <span className={`swarm-mode-badge swarm-mode-badge--${connectionMode}`}>
              {connectionModeLabel(connectionMode)}
            </span>
            <button type="button" className="btn btn--xs" onClick={onClose}>
              Close (Esc)
            </button>
          </div>
        </div>

        <div className="swarm-launcher-body">
          <form
            className="swarm-launcher-form"
            noValidate
            onSubmit={(e) => {
              void handleSubmit(e);
            }}
          >
            <div className="swarm-field-row">
              <label className="swarm-field">
                <span className="swarm-field-label">Swarm Name</span>
                <input
                  type="text"
                  className="swarm-input"
                  value={swarmName}
                  onChange={(e) => setSwarmName(e.target.value)}
                  placeholder="market-brief"
                  aria-label="Swarm run name"
                />
              </label>

              <label className="swarm-field swarm-field--enclave">
                <span className="swarm-field-label">Default Enclave</span>
                <select
                  className="swarm-select"
                  value={enclave}
                  onChange={(e) => setEnclave(e.target.value)}
                  aria-label="Default swarm enclave"
                >
                  {ENCLAVE_OPTIONS.map((opt) => (
                    <option key={opt} value={opt}>
                      {opt}
                    </option>
                  ))}
                </select>
              </label>
            </div>

            <div className="swarm-field-block">
              <div className="swarm-field-top">
                <label htmlFor="swarm-concurrency-range" className="swarm-field-label">
                  Max Concurrency
                </label>
                <span className="swarm-concurrency-readout">
                  {effectiveConcurrency} / {maxConcurrency} hands
                </span>
              </div>
              <input
                id="swarm-concurrency-range"
                type="range"
                className="swarm-range"
                min={1}
                max={maxConcurrency}
                step={1}
                value={effectiveConcurrency}
                onChange={(e) => setConcurrency(Number(e.target.value))}
              />
              <div className="swarm-cap-note">
                {editionDisplayName(edition)} cap: {maxConcurrency} concurrent hands
              </div>
            </div>

            {demo && <div className="swarm-field-block">
              <div className="swarm-field-top">
                <span className="swarm-field-label">Browser Engine Mode</span>
                <span className={`engine-badge engine-badge--${engineMode}`}>
                  {engineMode === 'full' ? 'FULL' : 'ECO'}
                </span>
              </div>

              <div className="segmented swarm-engine-toggle" role="group" aria-label="Engine mode">
                <button
                  type="button"
                  className={`segmented-btn ${
                    engineMode === 'full' ? 'segmented-btn--active' : ''
                  }`}
                  onClick={() => setEngineMode('full')}
                  aria-pressed={engineMode === 'full'}
                >
                  Full (Chromium CDP)
                </button>
                <button
                  type="button"
                  className={`segmented-btn ${
                    engineMode === 'eco' ? 'segmented-btn--active' : ''
                  }`}
                  onClick={() => setEngineMode('eco')}
                  aria-pressed={engineMode === 'eco'}
                >
                  Eco (Lightweight — Phase 5 preview)
                </button>
              </div>

              <p className="swarm-engine-note">
                {engineMode === 'full'
                  ? 'MVP production engine: isolated full Chromium CDP contexts with AXTree snapshots and zero-restart human takeover.'
                  : 'Phase 5 preview: lightweight Eco engine is simulated in Control Deck preview; MVP live daemons run Full Chromium CDP.'}
              </p>
            </div>}

            <div className="swarm-tasks-section">
              <div className="swarm-tasks-header">
                <span className="swarm-field-label">
                  Task URLs &amp; Goals ({validTasks.length}/{tasks.length} valid)
                </span>
                <div className="swarm-presets-row">
                  <button
                    type="button"
                    className="btn btn--xs"
                    onClick={() =>
                      handleApplyPreset('pricing-scan', 'research', PRICING_SCAN_PRESET)
                    }
                  >
                    Pricing Scan (3 URLs)
                  </button>
                  <button
                    type="button"
                    className="btn btn--xs"
                    onClick={() =>
                      handleApplyPreset('docs-audit', 'research', DOCS_AUDIT_PRESET)
                    }
                  >
                    Docs Audit (2 URLs)
                  </button>
                  <button
                    type="button"
                    className="btn btn--xs btn--jade"
                    onClick={handleAddTask}
                  >
                    + Add Task
                  </button>
                </div>
              </div>

              {tasks.length === 0 ? (
                <div className="swarm-tasks-empty">
                  <span>No tasks queued. Add a URL row or load a preset above.</span>
                  <button
                    type="button"
                    className="btn btn--xs btn--jade"
                    onClick={handleAddTask}
                  >
                    + Add Task
                  </button>
                </div>
              ) : (
                <div className="swarm-task-list">
                  {tasks.map((task, idx) => {
                    const urlValid = !task.url.trim() || isValidTaskUrl(task.url);
                    return (
                      <div key={task.id} className="swarm-task-row">
                        <span className="swarm-task-index">#{idx + 1}</span>
                        <input
                          type="url"
                          className={`swarm-input swarm-input--url ${
                            urlValid ? '' : 'swarm-input--invalid'
                          }`}
                          value={task.url}
                          onChange={(e) => handleUpdateTask(task.id, 'url', e.target.value)}
                          placeholder="https://example.com/target"
                          aria-label={`Task ${idx + 1} URL`}
                        />
                        <input
                          type="text"
                          className="swarm-input swarm-input--goal"
                          value={task.goal}
                          onChange={(e) => handleUpdateTask(task.id, 'goal', e.target.value)}
                          placeholder="Extraction or verification goal…"
                          aria-label={`Task ${idx + 1} goal`}
                        />
                        <select
                          className="swarm-select swarm-select--task-enclave"
                          value={task.enclave ?? ''}
                          onChange={(e) =>
                            handleUpdateTask(task.id, 'enclave', e.target.value)
                          }
                          aria-label={`Task ${idx + 1} enclave override`}
                        >
                          <option value="">{enclave} (inherit)</option>
                          {ENCLAVE_OPTIONS.map((opt) => (
                            <option key={opt} value={opt}>
                              {opt}
                            </option>
                          ))}
                        </select>
                        <button
                          type="button"
                          className="btn btn--xs btn--danger swarm-task-remove"
                          onClick={() => handleRemoveTask(task.id)}
                          aria-label={`Remove task ${idx + 1}`}
                        >
                          Remove
                        </button>
                      </div>
                    );
                  })}
                </div>
              )}
            </div>

            {errorMessage && (
              <div className="validation-banner validation-banner--err" role="alert">
                {errorMessage}
              </div>
            )}

            <div className="swarm-launcher-actions">
              <span className="swarm-launch-summary">
                {validTasks.length} valid task{validTasks.length === 1 ? '' : 's'} · ×
                {effectiveConcurrency} concurrency · {enclave}
              </span>
              <div className="card-actions">
                <button type="button" className="btn" onClick={onClose} disabled={launching}>
                  Cancel
                </button>
                <button
                  type="submit"
                  className="btn btn--gold"
                  disabled={launching || validTasks.length === 0}
                >
                  {launching ? 'Launching Swarm…' : 'Launch Swarm'}
                </button>
              </div>
            </div>
          </form>

          {activeRun && (
            <aside className="swarm-run-panel" aria-label="Live swarm run progress">
              <div className="swarm-run-header">
                <div>
                  <h3 className="inspector-section-title">Live Run Progress</h3>
                  <div className="swarm-run-title">
                    <span>{activeRun.name}</span>
                    <code className="swarm-run-id">{activeRun.swarm_id}</code>
                  </div>
                </div>
                <span
                  className={`swarm-status-badge swarm-status-badge--${activeRun.status.toLowerCase()}`}
                >
                  {activeRun.status.toUpperCase()}
                </span>
              </div>

              <div className="swarm-run-progress">
                <div className="swarm-run-progress-top">
                  <span>
                    Completed {activeRun.completed} / {activeRun.total}
                  </span>
                  <span className="swarm-progress-count">{progressPct}%</span>
                </div>
                <div className="swarm-progress-bar swarm-run-progress-bar">
                  <div
                    className="swarm-progress-fill"
                    style={{ width: `${Math.min(100, progressPct)}%` }}
                  />
                </div>
              </div>

              <div className="swarm-run-chips">
                <span className="swarm-stat-chip swarm-stat-chip--running">
                  Running {activeRun.running}
                </span>
                <span className="swarm-stat-chip swarm-stat-chip--paused">
                  Paused {activeRun.paused}
                </span>
                <span className="swarm-stat-chip swarm-stat-chip--failed">
                  Failed {activeRun.failed}
                </span>
                {demo && <span className={`engine-badge engine-badge--${activeRun.engine_mode}`}>
                  {activeRun.engine_mode.toUpperCase()}
                </span>}
                <span className="policy-badge">
                  {activeRun.enclave} · ×{activeRun.concurrency}
                </span>
              </div>

              <div className="swarm-results-section">
                <h4 className="inspector-section-title">
                  Task Results ({activeRun.results.length})
                </h4>
                <div className="swarm-results-list" role="list">
                  {activeRun.results.map((result) => (
                    <div
                      key={result.task_id}
                      role="listitem"
                      className={`swarm-result-row swarm-result-row--${result.state}`}
                    >
                      <div className="swarm-result-top">
                        <div className="swarm-result-ids">
                          <code className="swarm-result-task-id">{result.task_id}</code>
                          {result.hand_id && (
                            <span className="swarm-result-hand">{result.hand_id}</span>
                          )}
                          <span
                            className={`swarm-task-state swarm-task-state--${result.state}`}
                          >
                            {taskStateLabel(result.state)}
                          </span>
                        </div>
                        <span className="swarm-result-elapsed">
                          {formatElapsedMs(result.elapsed_ms)}
                        </span>
                      </div>

                      <div className="swarm-result-url" title={result.url ?? undefined}>
                        <span>{result.url ?? '—'}</span>
                        {result.snapshot_rev !== null && (
                          <span className="swarm-result-rev">rev #{result.snapshot_rev}</span>
                        )}
                      </div>

                      {result.error ? (
                        <div className="swarm-result-error">{result.error}</div>
                      ) : result.output ? (
                        <div className="swarm-result-output">{result.output}</div>
                      ) : null}
                    </div>
                  ))}
                </div>
              </div>
            </aside>
          )}
        </div>
      </div>
    </div>
  );
}
