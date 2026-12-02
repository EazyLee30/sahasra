import { type FormEvent, useMemo, useState } from 'react';
import type {
  ConnectionMode,
  DagNodeStatusDto,
  DagRunSummaryDto,
} from '../types/control-plane';

export interface DagWorkflowDrawerProps {
  open: boolean;
  runs: DagRunSummaryDto[];
  connectionMode: ConnectionMode;
  busy?: boolean;
  onClose: () => void;
  onRefresh: () => Promise<void> | void;
  onStartDemoDag: (workflowName?: string) => Promise<void> | void;
  onDecideApproval: (
    runId: string,
    nodeId: string,
    approved: boolean,
    note: string
  ) => Promise<void> | void;
  onResumeRun?: (runId: string, concurrency?: number) => Promise<void> | void;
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

function kindLabel(kind: DagNodeStatusDto['kind']): string {
  switch (kind) {
    case 'browser':
      return 'Browser';
    case 'cli':
      return 'CLI';
    case 'approval':
      return 'Approval';
  }
}

function nodeStatusLabel(status: DagNodeStatusDto['status']): string {
  switch (status) {
    case 'pending':
      return 'Pending';
    case 'running':
      return 'Running';
    case 'waiting_approval':
      return 'Waiting Approval';
    case 'approved':
      return 'Approved';
    case 'rejected':
      return 'Rejected';
    case 'succeeded':
      return 'Succeeded';
    case 'failed':
      return 'Failed';
    case 'skipped':
      return 'Skipped';
  }
}

function runStatusLabel(status: DagRunSummaryDto['status']): string {
  switch (status) {
    case 'running':
      return 'Running';
    case 'paused_for_approval':
      return 'Paused · Approval Gate';
    case 'completed':
      return 'Completed';
    case 'failed':
      return 'Failed';
    case 'rejected':
      return 'Rejected';
  }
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

export function DagWorkflowDrawer({
  open,
  runs,
  connectionMode,
  busy = false,
  onClose,
  onRefresh,
  onStartDemoDag,
  onDecideApproval,
  onResumeRun,
}: DagWorkflowDrawerProps) {
  const [selectedRunId, setSelectedRunId] = useState<string | null>(null);
  const [workflowNameInput, setWorkflowNameInput] = useState('');
  const [gateNotes, setGateNotes] = useState<Record<string, string>>({});
  const [refreshing, setRefreshing] = useState(false);
  const [launching, setLaunching] = useState(false);
  const [resumingRunId, setResumingRunId] = useState<string | null>(null);
  const [decidingKey, setDecidingKey] = useState<string | null>(null);
  const [actionError, setActionError] = useState<string | null>(null);

  const totalPendingApprovals = useMemo(() => {
    let count = 0;
    for (const run of runs) {
      const waitingInNodes = run.nodes.filter((n) => n.status === 'waiting_approval').length;
      count += Math.max(run.pending_approval_nodes.length, waitingInNodes);
    }
    return count;
  }, [runs]);

  const selectedRun = useMemo(() => {
    if (runs.length === 0) {
      return null;
    }
    if (selectedRunId) {
      const matched = runs.find((run) => run.run_id === selectedRunId);
      if (matched) {
        return matched;
      }
    }
    const pendingRun = runs.find((run) => run.pending_approval_nodes.length > 0);
    return pendingRun ?? runs[0] ?? null;
  }, [runs, selectedRunId]);

  const nodeById = useMemo(() => {
    const map = new Map<string, DagNodeStatusDto>();
    if (!selectedRun) {
      return map;
    }
    for (const node of selectedRun.nodes) {
      map.set(node.node_id, node);
    }
    return map;
  }, [selectedRun]);

  const groupedWaves = useMemo(() => {
    if (!selectedRun) {
      return [] as Array<{ wave: number; nodes: DagNodeStatusDto[] }>;
    }
    const waveMap = new Map<number, DagNodeStatusDto[]>();
    for (const node of selectedRun.nodes) {
      const existing = waveMap.get(node.wave);
      if (existing) {
        existing.push(node);
      } else {
        waveMap.set(node.wave, [node]);
      }
    }
    return Array.from(waveMap.entries())
      .sort(([waveA], [waveB]) => waveA - waveB)
      .map(([wave, nodes]) => ({ wave, nodes }));
  }, [selectedRun]);

  if (!open) {
    return null;
  }

  const isGlobalBusy = busy || refreshing || launching || resumingRunId !== null;

  const handleRefresh = async () => {
    if (refreshing || busy) {
      return;
    }
    setActionError(null);
    setRefreshing(true);
    try {
      await onRefresh();
    } catch (err) {
      setActionError(err instanceof Error ? err.message : 'Failed to refresh DAG runs.');
    } finally {
      setRefreshing(false);
    }
  };

  const handleStartDag = async (customName?: string) => {
    if (launching || busy) {
      return;
    }
    const cleanedName = customName?.trim() || undefined;
    setActionError(null);
    setLaunching(true);
    try {
      await onStartDemoDag(cleanedName);
      setWorkflowNameInput('');
      setSelectedRunId(null);
    } catch (err) {
      setActionError(err instanceof Error ? err.message : 'Failed to launch mixed DAG run.');
    } finally {
      setLaunching(false);
    }
  };

  const handleQuickLaunchSubmit = (event: FormEvent<HTMLFormElement>) => {
    event.preventDefault();
    void handleStartDag(workflowNameInput);
  };

  const handleResumeRun = async (runId: string) => {
    if (!onResumeRun || resumingRunId !== null || busy || decidingKey !== null) {
      return;
    }
    setActionError(null);
    setResumingRunId(runId);
    try {
      await onResumeRun(runId);
    } catch (err) {
      setActionError(
        err instanceof Error ? err.message : 'Failed to resume DAG run from checkpoint.'
      );
    } finally {
      setResumingRunId(null);
    }
  };

  const handleDecide = async (runId: string, nodeId: string, approved: boolean) => {
    const key = `${runId}:${nodeId}`;
    if (decidingKey !== null || busy) {
      return;
    }
    const note = (gateNotes[key] ?? '').trim();
    setActionError(null);
    setDecidingKey(key);
    try {
      await onDecideApproval(runId, nodeId, approved, note);
      setGateNotes((prev) => {
        const next = { ...prev };
        delete next[key];
        return next;
      });
    } catch (err) {
      setActionError(err instanceof Error ? err.message : 'Failed to submit approval decision.');
    } finally {
      setDecidingKey(null);
    }
  };

  const progressRatio =
    selectedRun && selectedRun.total_nodes > 0
      ? Math.min(100, Math.round((selectedRun.completed_nodes / selectedRun.total_nodes) * 100))
      : 0;

  return (
    <div
      className="drawer-backdrop"
      role="dialog"
      aria-modal="true"
      aria-labelledby="dag-drawer-title"
      onClick={onClose}
    >
      <aside className="commercial-drawer dag-drawer" onClick={(e) => e.stopPropagation()}>
        <div className="drawer-header dag-header">
          <div className="dag-header-meta">
            <div className="dag-title-row">
              <h2 id="dag-drawer-title" className="drawer-title">
                Phase 4 · DAG Workflows &amp; Approval Gates
              </h2>
              <span className={`dag-mode-badge dag-mode-badge--${connectionMode}`}>
                {connectionModeLabel(connectionMode)}
              </span>
            </div>
            <p className="drawer-subtitle">
              {connectionModeLabel(connectionMode)} · {runs.length}{' '}
              {runs.length === 1 ? 'run' : 'runs'} ·{' '}
              {totalPendingApprovals === 1
                ? '1 pending approval gate'
                : `${totalPendingApprovals} pending approval gates`}
            </p>
          </div>

          <div className="dag-header-actions">
            <button
              type="button"
              className="btn btn--xs"
              onClick={() => {
                void handleRefresh();
              }}
              disabled={isGlobalBusy}
            >
              {refreshing ? 'Refreshing…' : 'Refresh'}
            </button>
            <button
              type="button"
              className="btn btn--xs btn--gold"
              onClick={() => {
                void handleStartDag(workflowNameInput);
              }}
              disabled={isGlobalBusy}
            >
              {launching ? 'Launching…' : '+ Launch Mixed DAG'}
            </button>
            <button type="button" className="btn btn--xs" onClick={onClose}>
              Close (Esc)
            </button>
          </div>
        </div>

        <div className="drawer-content">
          {actionError && (
            <div className="dag-action-error" role="alert">
              {actionError}
            </div>
          )}

          {/* Run Switcher Strip when multiple runs exist */}
          {runs.length > 1 && (
            <nav className="dag-run-switcher" aria-label="DAG workflow runs">
              {runs.map((run) => {
                const isActive = selectedRun?.run_id === run.run_id;
                const pendingCount = run.pending_approval_nodes.length;
                return (
                  <button
                    key={run.run_id}
                    type="button"
                    className={[
                      'dag-run-tab',
                      isActive ? 'dag-run-tab--active' : '',
                      pendingCount > 0 ? 'dag-run-tab--pending' : '',
                    ]
                      .filter(Boolean)
                      .join(' ')}
                    onClick={() => setSelectedRunId(run.run_id)}
                    aria-current={isActive ? 'true' : undefined}
                  >
                    <span className="dag-run-tab-name">{run.workflow_name}</span>
                    <span className="dag-run-tab-meta">
                      {run.completed_nodes}/{run.total_nodes}
                    </span>
                    {pendingCount > 0 && (
                      <span className="dag-pending-badge">
                        {pendingCount} {pendingCount === 1 ? 'gate' : 'gates'}
                      </span>
                    )}
                  </button>
                );
              })}
            </nav>
          )}

          {selectedRun ? (
            <>
              {/* Selected Run Summary & Quick Launch */}
              <section className="drawer-card dag-summary-card">
                <div className="drawer-card-header">
                  <div className="dag-summary-title-row">
                    <h3 className="drawer-section-heading dag-summary-workflow">
                      {selectedRun.workflow_name}
                    </h3>
                    <code className="dag-run-id">{selectedRun.run_id}</code>
                  </div>
                  <span className={`dag-run-status dag-run-status--${selectedRun.status}`}>
                    {runStatusLabel(selectedRun.status)}
                  </span>
                </div>

                <div className="dag-progress-row">
                  <span className="dag-progress-text">
                    {selectedRun.completed_nodes} / {selectedRun.total_nodes} nodes completed (
                    {progressRatio}%)
                  </span>
                  <div className="dag-progress-track" aria-hidden="true">
                    <div
                      className="dag-progress-fill"
                      style={{ width: `${progressRatio}%` }}
                    />
                  </div>
                </div>

                <div className="dag-summary-timestamps">
                  <span title={selectedRun.created_at}>
                    Created {formatShortTimestamp(selectedRun.created_at)}
                  </span>
                  <span title={selectedRun.updated_at}>
                    Updated {formatShortTimestamp(selectedRun.updated_at)}
                  </span>
                  {selectedRun.pending_approval_nodes.length > 0 && (
                    <span className="dag-pending-badge">
                      {selectedRun.pending_approval_nodes.length} awaiting operator sign-off
                    </span>
                  )}
                </div>

                {onResumeRun &&
                  (selectedRun.status === 'failed' ||
                    selectedRun.status === 'paused_for_approval') && (
                    <div className="dag-resume-row">
                      <span className="dag-progress-text">
                        {selectedRun.status === 'failed'
                          ? 'Checkpoint persisted for succeeded waves — resume to retry failed/pending nodes.'
                          : 'Run paused at approval checkpoint — resume once gates are cleared or retry stalled wave.'}
                      </span>
                      <button
                        type="button"
                        className="btn btn--xs btn--jade"
                        onClick={() => {
                          void handleResumeRun(selectedRun.run_id);
                        }}
                        disabled={isGlobalBusy || decidingKey !== null}
                      >
                        {resumingRunId === selectedRun.run_id ? 'Resuming…' : 'Resume Checkpoint'}
                      </button>
                    </div>
                  )}

                <form className="dag-quick-launch" onSubmit={handleQuickLaunchSubmit}>
                  <input
                    type="text"
                    className="dag-launch-input"
                    value={workflowNameInput}
                    onChange={(e) => setWorkflowNameInput(e.target.value)}
                    placeholder="Optional custom workflow name (e.g. release-check-v2)..."
                    aria-label="Custom DAG workflow name"
                    disabled={isGlobalBusy}
                  />
                  <button
                    type="submit"
                    className="btn btn--xs btn--gold"
                    disabled={isGlobalBusy}
                  >
                    {launching ? 'Launching…' : 'Start Run'}
                  </button>
                </form>
              </section>

              {/* Topological Waves */}
              <div className="dag-waves-list">
                {groupedWaves.map(({ wave, nodes }) => {
                  const wavePendingApprovals = nodes.filter(
                    (n) => n.status === 'waiting_approval'
                  ).length;
                  return (
                    <section key={wave} className="drawer-card dag-wave-card">
                      <div className="drawer-card-header dag-wave-header">
                        <div className="dag-wave-title-group">
                          <span className="dag-wave-badge">Wave {wave}</span>
                          <span className="dag-wave-count">
                            {nodes.length} {nodes.length === 1 ? 'node' : 'nodes'}
                          </span>
                        </div>
                        {wavePendingApprovals > 0 && (
                          <span className="dag-wave-alert">
                            {wavePendingApprovals} Human Gate
                            {wavePendingApprovals === 1 ? '' : 's'} Pending
                          </span>
                        )}
                      </div>

                      <div className="dag-wave-nodes">
                        {nodes.map((node) => {
                          const gateKey = `${selectedRun.run_id}:${node.node_id}`;
                          const noteValue = gateNotes[gateKey] ?? '';
                          const isDecidingThisGate = decidingKey === gateKey;
                          const isGateDisabled = isDecidingThisGate || busy || decidingKey !== null;

                          const upstreamNodes = node.depends_on
                            .map((depId) => nodeById.get(depId))
                            .filter((dep): dep is DagNodeStatusDto => dep !== undefined);

                          const upstreamArtifacts = upstreamNodes.filter(
                            (dep) => Boolean(dep.output?.trim()) || Boolean(dep.error?.trim())
                          );

                          const hasContextLine = Boolean(
                            node.enclave || node.hand_id || node.command_or_url
                          );
                          const showDecisionMeta =
                            node.status === 'approved' ||
                            node.status === 'rejected' ||
                            Boolean(node.reviewer || node.approval_note || node.decided_at);

                          return (
                            <article
                              key={node.node_id}
                              className={`dag-node-card dag-node-card--${node.status} dag-node-card--kind-${node.kind}`}
                            >
                              <div className="dag-node-top">
                                <div className="dag-node-chips">
                                  <span
                                    className={`dag-kind-chip dag-kind-chip--${node.kind}`}
                                  >
                                    {kindLabel(node.kind)}
                                  </span>
                                  <span
                                    className={`dag-status-chip dag-status-chip--${node.status}`}
                                  >
                                    {nodeStatusLabel(node.status)}
                                  </span>
                                </div>
                                <code className="dag-node-id">{node.node_id}</code>
                              </div>

                              <div className="dag-node-identity">
                                <div className="dag-node-name">{node.name}</div>
                              </div>

                              {node.depends_on.length > 0 && (
                                <div className="dag-deps-row">
                                  <span className="dag-deps-label">depends_on</span>
                                  {node.depends_on.map((depId) => {
                                    const depNode = nodeById.get(depId);
                                    return (
                                      <span
                                        key={depId}
                                        className="dag-dep-pill"
                                        title={
                                          depNode
                                            ? `${depNode.name} (${depNode.status})`
                                            : depId
                                        }
                                      >
                                        {depId}
                                      </span>
                                    );
                                  })}
                                </div>
                              )}

                              {hasContextLine && (
                                <div className="dag-node-context">
                                  {node.enclave && (
                                    <span className="dag-context-pill">
                                      enclave:{node.enclave}
                                    </span>
                                  )}
                                  {node.hand_id && (
                                    <span className="dag-context-pill">
                                      hand:{node.hand_id}
                                    </span>
                                  )}
                                  {node.command_or_url && (
                                    <code className="dag-node-cmd">{node.command_or_url}</code>
                                  )}
                                </div>
                              )}

                              {node.output && (
                                <div className="dag-node-output">{node.output}</div>
                              )}

                              {node.error && (
                                <div className="dag-node-error">{node.error}</div>
                              )}

                              {showDecisionMeta && (
                                <div className="dag-decision-meta">
                                  <div className="inspector-kv-list">
                                    {node.reviewer && (
                                      <div className="inspector-kv">
                                        <span className="inspector-k">Reviewer</span>
                                        <span className="inspector-v">{node.reviewer}</span>
                                      </div>
                                    )}
                                    {node.decided_at && (
                                      <div className="inspector-kv">
                                        <span className="inspector-k">Decided</span>
                                        <span
                                          className="inspector-v"
                                          title={node.decided_at}
                                        >
                                          {formatShortTimestamp(node.decided_at)}
                                        </span>
                                      </div>
                                    )}
                                  </div>
                                  {node.approval_note && (
                                    <div className="dag-decision-note">
                                      Note: {node.approval_note}
                                    </div>
                                  )}
                                </div>
                              )}

                              {/* Interactive Human Approval Gate Panel */}
                              {node.status === 'waiting_approval' && (
                                <div
                                  className="dag-approval-panel"
                                  role="region"
                                  aria-label={`Human approval gate for ${node.name}`}
                                >
                                  <div className="dag-approval-header">
                                    <span className="dag-approval-eyebrow">
                                      Human Approval Gate Required
                                    </span>
                                  </div>

                                  <p className="dag-approval-prompt">
                                    {node.prompt?.trim() ||
                                      'Review upstream verification outputs before allowing downstream workflow nodes to proceed.'}
                                  </p>

                                  <div className="dag-upstream-preview">
                                    <div className="dag-upstream-heading">
                                      Upstream Output Preview
                                    </div>

                                    {node.upstream_preview && (
                                      <pre className="dag-upstream-pre">
                                        <code>{node.upstream_preview}</code>
                                      </pre>
                                    )}

                                    {upstreamArtifacts.length > 0 && (
                                      <div className="dag-upstream-list">
                                        {upstreamArtifacts.map((dep) => (
                                          <div
                                            key={dep.node_id}
                                            className="dag-upstream-item"
                                          >
                                            <div className="dag-upstream-item-head">
                                              <span
                                                className={`dag-kind-chip dag-kind-chip--${dep.kind}`}
                                              >
                                                {kindLabel(dep.kind)}
                                              </span>
                                              <span>{dep.name}</span>
                                              <code className="dag-node-id">
                                                {dep.node_id}
                                              </code>
                                            </div>
                                            <div className="dag-upstream-item-output">
                                              {dep.output ?? dep.error}
                                            </div>
                                          </div>
                                        ))}
                                      </div>
                                    )}

                                    {!node.upstream_preview &&
                                      upstreamArtifacts.length === 0 && (
                                        <div className="dag-upstream-item-output">
                                          No upstream outputs attached yet.
                                        </div>
                                      )}
                                  </div>

                                  <div className="dag-approval-form">
                                    <input
                                      type="text"
                                      className="dag-approval-note-input"
                                      value={noteValue}
                                      onChange={(e) => {
                                        const value = e.target.value;
                                        setGateNotes((prev) => ({
                                          ...prev,
                                          [gateKey]: value,
                                        }));
                                      }}
                                      placeholder="Optional operator note (e.g. Verified staging diff & tests)..."
                                      aria-label={`Operator note for ${node.name}`}
                                      disabled={isGateDisabled}
                                    />
                                    <div className="dag-approval-actions">
                                      <button
                                        type="button"
                                        className="btn btn--jade"
                                        disabled={isGateDisabled}
                                        onClick={() => {
                                          void handleDecide(
                                            selectedRun.run_id,
                                            node.node_id,
                                            true
                                          );
                                        }}
                                      >
                                        {isDecidingThisGate
                                          ? 'Submitting…'
                                          : 'Approve & Continue'}
                                      </button>
                                      <button
                                        type="button"
                                        className="btn btn--danger"
                                        disabled={isGateDisabled}
                                        onClick={() => {
                                          void handleDecide(
                                            selectedRun.run_id,
                                            node.node_id,
                                            false
                                          );
                                        }}
                                      >
                                        {isDecidingThisGate ? 'Submitting…' : 'Reject Gate'}
                                      </button>
                                    </div>
                                  </div>
                                </div>
                              )}
                            </article>
                          );
                        })}
                      </div>
                    </section>
                  );
                })}
              </div>
            </>
          ) : (
            <section className="drawer-card dag-empty-state">
              <h3 className="dag-empty-title">No DAG Runs Recorded</h3>
              <p className="dag-empty-desc">
                Launch a mixed Browser + CLI + Human Approval Gate DAG to inspect topological
                wave orchestration and one-click sign-off.
              </p>
              <form className="dag-quick-launch" onSubmit={handleQuickLaunchSubmit}>
                <input
                  type="text"
                  className="dag-launch-input"
                  value={workflowNameInput}
                  onChange={(e) => setWorkflowNameInput(e.target.value)}
                  placeholder="Optional custom workflow name (e.g. release-check-dag)..."
                  aria-label="Custom DAG workflow name"
                  disabled={isGlobalBusy}
                />
                <button
                  type="submit"
                  className="btn btn--gold"
                  disabled={isGlobalBusy}
                >
                  {launching ? 'Launching…' : '+ Launch Mixed DAG'}
                </button>
              </form>
            </section>
          )}
        </div>
      </aside>
    </div>
  );
}
