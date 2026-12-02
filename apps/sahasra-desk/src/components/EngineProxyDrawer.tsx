import { useMemo, useState } from 'react';
import type {
  ConnectionMode,
  EnclaveProxyStatusDto,
  HandState,
  HandSummary,
  MigrationReportDto,
  RamGovernorEnforceResponseDto,
  RamGovernorStatusDto,
} from '../types/control-plane';

export interface EngineProxyDrawerProps {
  open: boolean;
  hands: HandSummary[];
  proxies: EnclaveProxyStatusDto[];
  latestMigration: MigrationReportDto | null;
  connectionMode: ConnectionMode;
  busyHandId?: string | null;
  busyEnclave?: string | null;
  governorStatus?: RamGovernorStatusDto | null;
  lastGovernorEnforce?: RamGovernorEnforceResponseDto | null;
  governorBusy?: boolean;
  onClose: () => void;
  onHibernateHand: (handId: string, reason?: string) => Promise<void> | void;
  onWakeHand: (handId: string) => void;
  onMigrateHand: (
    handId: string,
    targetMode: 'eco' | 'full',
    reason?: string
  ) => Promise<void> | void;
  onToggleProxy: (
    enclave: string,
    start: boolean,
    options?: { upstreamUrl?: string; failClosed?: boolean }
  ) => Promise<void> | void;
  onRefreshProxies: () => Promise<void> | void;
  onRefreshGovernor?: () => Promise<void> | void;
  onEnforceGovernor?: (
    dryRun: boolean,
    forceTargetMb?: number | null
  ) => Promise<RamGovernorEnforceResponseDto | void> | void;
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

function stateDotClass(state: HandState): string {
  switch (state) {
    case 'Running':
      return 'status-dot--jade';
    case 'Paused':
    case 'Starting':
      return 'status-dot--amber';
    case 'Failed':
      return 'status-dot--crimson';
    case 'Hibernated':
    case 'Closed':
    case 'Created':
      return 'status-dot--slate';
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

function clampPct(value: number): number {
  if (!Number.isFinite(value)) {
    return 0;
  }
  return Math.max(0, Math.min(100, value));
}

export function EngineProxyDrawer({
  open,
  hands,
  proxies,
  latestMigration,
  connectionMode,
  busyHandId = null,
  busyEnclave = null,
  governorStatus = null,
  lastGovernorEnforce = null,
  governorBusy = false,
  onClose,
  onHibernateHand,
  onWakeHand,
  onMigrateHand,
  onToggleProxy,
  onRefreshProxies,
  onRefreshGovernor,
  onEnforceGovernor,
}: EngineProxyDrawerProps) {
  const [upstreamDrafts, setUpstreamDrafts] = useState<Record<string, string>>({});
  const [failClosedDrafts, setFailClosedDrafts] = useState<Record<string, boolean>>({});
  const [refreshingProxies, setRefreshingProxies] = useState(false);
  const [localBusyHandId, setLocalBusyHandId] = useState<string | null>(null);
  const [localBusyEnclave, setLocalBusyEnclave] = useState<string | null>(null);
  const [localGovernorBusy, setLocalGovernorBusy] = useState(false);
  const [targetCeilingDraft, setTargetCeilingDraft] = useState('');
  const [localEnforceResult, setLocalEnforceResult] =
    useState<RamGovernorEnforceResponseDto | null>(null);
  const [actionError, setActionError] = useState<string | null>(null);

  const handStats = useMemo(() => {
    let activeCount = 0;
    let hibernatedCount = 0;
    let totalRssMb = 0;
    for (const hand of hands) {
      if (hand.state === 'Hibernated') {
        hibernatedCount += 1;
      } else if (hand.state !== 'Closed') {
        activeCount += 1;
        totalRssMb += hand.rss_mb;
      }
    }
    return { activeCount, hibernatedCount, totalRssMb };
  }, [hands]);

  const activeProxyCount = useMemo(
    () => proxies.filter((proxy) => proxy.running).length,
    [proxies]
  );

  const recommendedEvictionSet = useMemo(
    () => new Set(governorStatus?.recommended_evictions ?? []),
    [governorStatus]
  );

  const protectedHandSet = useMemo(
    () => new Set(governorStatus?.protected_hands ?? []),
    [governorStatus]
  );

  const displayedEnforceResult = useMemo(() => {
    if (lastGovernorEnforce && localEnforceResult) {
      return lastGovernorEnforce.enforced_at >= localEnforceResult.enforced_at
        ? lastGovernorEnforce
        : localEnforceResult;
    }
    return lastGovernorEnforce ?? localEnforceResult;
  }, [lastGovernorEnforce, localEnforceResult]);

  if (!open) {
    return null;
  }

  const isGovernorBusy = Boolean(governorBusy || localGovernorBusy);
  const governorWatermark = governorStatus?.watermark ?? 'normal';
  const presetTargetMb = governorStatus
    ? governorStatus.used_mb > 0
      ? Math.max(128, Math.floor((governorStatus.used_mb * 0.6) / 32) * 32)
      : Math.round(governorStatus.limit_mb * 0.5)
    : 512;

  const parseTargetCeiling = ():
    | { ok: true; value: number | null }
    | { ok: false; error: string } => {
    const trimmed = targetCeilingDraft.trim();
    if (trimmed.length === 0) {
      return { ok: true, value: null };
    }
    const parsed = Number(trimmed);
    if (!Number.isFinite(parsed) || parsed < 0) {
      return {
        ok: false,
        error: 'Target Ceiling (MiB) must be a valid non-negative number.',
      };
    }
    return { ok: true, value: Math.round(parsed) };
  };

  const handleRefreshGovernor = async () => {
    if (!onRefreshGovernor || isGovernorBusy) {
      return;
    }
    setActionError(null);
    setLocalGovernorBusy(true);
    try {
      await onRefreshGovernor();
    } catch (err) {
      setActionError(
        err instanceof Error ? err.message : 'Failed to refresh RAM Governor status.'
      );
    } finally {
      setLocalGovernorBusy(false);
    }
  };

  const handleEnforceGovernor = async (dryRun: boolean) => {
    if (!onEnforceGovernor || isGovernorBusy) {
      return;
    }
    const parsedTarget = parseTargetCeiling();
    if (!parsedTarget.ok) {
      setActionError(parsedTarget.error);
      return;
    }

    setActionError(null);
    setLocalGovernorBusy(true);
    try {
      const result = await onEnforceGovernor(dryRun, parsedTarget.value);
      if (result && typeof result === 'object' && 'enforced_at' in result) {
        setLocalEnforceResult(result);
      }
    } catch (err) {
      setActionError(
        err instanceof Error
          ? err.message
          : dryRun
            ? 'Failed to run RAM Governor dry-run preview.'
            : 'Failed to enforce RAM Governor LRU eviction.'
      );
    } finally {
      setLocalGovernorBusy(false);
    }
  };

  const handleRefreshProxies = async () => {
    if (refreshingProxies) {
      return;
    }
    setActionError(null);
    setRefreshingProxies(true);
    try {
      await onRefreshProxies();
    } catch (err) {
      setActionError(
        err instanceof Error ? err.message : 'Failed to refresh enclave proxy statuses.'
      );
    } finally {
      setRefreshingProxies(false);
    }
  };

  const handleHibernate = async (handId: string) => {
    if (busyHandId === handId || localBusyHandId === handId) {
      return;
    }
    setActionError(null);
    setLocalBusyHandId(handId);
    try {
      await onHibernateHand(handId, 'Manual Control Deck hibernation');
    } catch (err) {
      setActionError(err instanceof Error ? err.message : `Failed to hibernate ${handId}.`);
    } finally {
      setLocalBusyHandId(null);
    }
  };

  const handleMigrate = async (handId: string, targetMode: 'eco' | 'full') => {
    if (busyHandId === handId || localBusyHandId === handId) {
      return;
    }
    setActionError(null);
    setLocalBusyHandId(handId);
    try {
      await onMigrateHand(handId, targetMode, 'Manual Control Deck engine migration');
    } catch (err) {
      setActionError(
        err instanceof Error
          ? err.message
          : `Failed to migrate ${handId} to ${targetMode.toUpperCase()}.`
      );
    } finally {
      setLocalBusyHandId(null);
    }
  };

  const handleProxyToggle = async (
    proxy: EnclaveProxyStatusDto,
    upstreamUrl: string,
    failClosed: boolean
  ) => {
    if (busyEnclave === proxy.enclave || localBusyEnclave === proxy.enclave) {
      return;
    }
    const cleanedUpstream = upstreamUrl.trim();
    setActionError(null);
    setLocalBusyEnclave(proxy.enclave);
    try {
      await onToggleProxy(proxy.enclave, !proxy.running, {
        upstreamUrl: cleanedUpstream.length > 0 ? cleanedUpstream : undefined,
        failClosed,
      });
      setUpstreamDrafts((prev) => {
        if (!(proxy.enclave in prev)) {
          return prev;
        }
        const next = { ...prev };
        delete next[proxy.enclave];
        return next;
      });
      setFailClosedDrafts((prev) => {
        if (!(proxy.enclave in prev)) {
          return prev;
        }
        const next = { ...prev };
        delete next[proxy.enclave];
        return next;
      });
    } catch (err) {
      setActionError(
        err instanceof Error
          ? err.message
          : `Failed to update proxy for enclave ${proxy.enclave}.`
      );
    } finally {
      setLocalBusyEnclave(null);
    }
  };

  const rssDelta = latestMigration
    ? latestMigration.new_rss_mb - latestMigration.previous_rss_mb
    : 0;
  const rssDeltaClass =
    rssDelta < 0
      ? 'migration-rss-delta--saved'
      : rssDelta > 0
        ? 'migration-rss-delta--increased'
        : 'migration-rss-delta--neutral';

  return (
    <div
      className="drawer-backdrop"
      role="dialog"
      aria-modal="true"
      aria-labelledby="engine-proxy-drawer-title"
      onClick={onClose}
    >
      <aside
        className="commercial-drawer engine-proxy-drawer"
        onClick={(e) => e.stopPropagation()}
      >
        <div className="drawer-header ep-header">
          <div className="ep-header-meta">
            <div className="ep-title-row">
              <h2 id="engine-proxy-drawer-title" className="drawer-title">
                Phase 5–6 · Engines, RAM Governor &amp; Enclave Proxy
              </h2>
              <span className={`ep-mode-badge ep-mode-badge--${connectionMode}`}>
                {connectionModeLabel(connectionMode)}
              </span>
            </div>
            <p className="drawer-subtitle">
              {handStats.activeCount} active · {handStats.hibernatedCount} hibernated (0 MiB) ·{' '}
              {activeProxyCount}/{proxies.length} proxies active
            </p>
          </div>

          <div className="ep-header-actions">
            <button
              type="button"
              className="btn btn--xs btn--jade"
              onClick={() => {
                void handleRefreshProxies();
              }}
              disabled={refreshingProxies}
            >
              {refreshingProxies ? 'Refreshing…' : 'Refresh Proxies'}
            </button>
            <button type="button" className="btn btn--xs" onClick={onClose}>
              Close (Esc)
            </button>
          </div>
        </div>

        <div className="drawer-content">
          {actionError && (
            <div className="ep-action-error" role="alert">
              {actionError}
            </div>
          )}

          {/* Top Section: RAM Governor Pressure & LRU Auto-Evict */}
          <section id="ram-governor-section" className="drawer-card governor-section-card">
            <div className="drawer-card-header">
              <h3 className="drawer-section-heading">
                RAM Governor Pressure &amp; LRU Auto-Evict
              </h3>
              <div className="governor-header-meta">
                <span
                  className={`governor-watermark-pill governor-watermark-pill--${governorWatermark}`}
                >
                  {governorWatermark.toUpperCase()}
                </span>
                {governorStatus && (
                  <span
                    className="governor-sampled-at"
                    title={`Sampled at ${governorStatus.sampled_at}`}
                  >
                    {formatShortTimestamp(governorStatus.sampled_at)}
                  </span>
                )}
              </div>
            </div>

            {governorStatus ? (
              <>
                <div className="governor-bar-block">
                  <div className="governor-bar-labels">
                    <span className="governor-bar-usage">
                      {governorStatus.used_mb} / {governorStatus.limit_mb} MiB (
                      {governorStatus.utilization_pct.toFixed(1)}%)
                    </span>
                    <span className="governor-bar-thresholds">
                      Warn {governorStatus.warn_threshold_pct}% · Critical{' '}
                      {governorStatus.critical_threshold_pct}% · Hyst ±
                      {governorStatus.hysteresis_pct}%
                    </span>
                  </div>
                  <div
                    className="governor-bar-track"
                    role="progressbar"
                    aria-label="RAM Governor memory utilization"
                    aria-valuenow={Math.round(governorStatus.utilization_pct)}
                    aria-valuemin={0}
                    aria-valuemax={100}
                  >
                    <div
                      className={`governor-bar-fill governor-bar-fill--${governorWatermark}`}
                      style={{ width: `${clampPct(governorStatus.utilization_pct)}%` }}
                    />
                    <span
                      className="governor-bar-tick governor-bar-tick--warn"
                      style={{ left: `${clampPct(governorStatus.warn_threshold_pct)}%` }}
                      title={`Warn threshold: ${governorStatus.warn_threshold_pct}%`}
                    />
                    <span
                      className="governor-bar-tick governor-bar-tick--critical"
                      style={{ left: `${clampPct(governorStatus.critical_threshold_pct)}%` }}
                      title={`Critical threshold: ${governorStatus.critical_threshold_pct}%`}
                    />
                  </div>
                </div>

                <div className="governor-metrics-grid">
                  <div className="governor-metric-tile">
                    <span className="governor-metric-label">Used / Limit</span>
                    <span className="governor-metric-value">
                      {governorStatus.used_mb} / {governorStatus.limit_mb} MiB
                    </span>
                    <span className="governor-metric-sub">
                      {governorStatus.utilization_pct.toFixed(1)}% utilization
                    </span>
                  </div>

                  <div className="governor-metric-tile">
                    <span className="governor-metric-label">Overshoot</span>
                    <span
                      className={`governor-metric-value ${
                        governorStatus.overshoot_pct > 0 || governorStatus.overshoot_mb > 0
                          ? `governor-metric-value--${governorWatermark}`
                          : ''
                      }`}
                    >
                      {governorStatus.overshoot_pct.toFixed(1)}%
                      {governorStatus.overshoot_mb > 0
                        ? ` (+${governorStatus.overshoot_mb} MiB)`
                        : ''}
                    </span>
                    <span className="governor-metric-sub">
                      {governorStatus.overshoot_mb > 0
                        ? 'Above warn ceiling'
                        : 'Within warn ceiling'}
                    </span>
                  </div>

                  <div className="governor-metric-tile">
                    <span className="governor-metric-label">Thresholds</span>
                    <span className="governor-metric-value">
                      Warn {governorStatus.warn_threshold_pct}% / Critical{' '}
                      {governorStatus.critical_threshold_pct}%
                    </span>
                    <span className="governor-metric-sub">
                      Hysteresis {governorStatus.hysteresis_pct}%
                    </span>
                  </div>

                  <div className="governor-metric-tile">
                    <span className="governor-metric-label">Fleet Status</span>
                    <span className="governor-metric-value">
                      {governorStatus.active_hands} active · {governorStatus.hibernated_hands}{' '}
                      hibernated
                    </span>
                    <span className="governor-metric-sub">
                      {governorStatus.protected_hands.length} protected
                    </span>
                  </div>
                </div>

                <div className="governor-candidates-block">
                  <div className="governor-candidates-header">
                    <span className="governor-sub-heading">
                      Recommended Eviction Candidates (LRU · {governorStatus.candidates.length})
                    </span>
                    {governorStatus.last_eviction_hand_id && (
                      <span className="governor-last-eviction-note">
                        Last evicted:{' '}
                        <code className="governor-hand-chip governor-hand-chip--evicted">
                          {governorStatus.last_eviction_hand_id}
                        </code>
                      </span>
                    )}
                  </div>

                  {governorStatus.candidates.length === 0 ? (
                    <p className="ep-empty-note">
                      No active hands registered for LRU eviction evaluation.
                    </p>
                  ) : (
                    <div className="governor-candidate-list">
                      {governorStatus.candidates.map((candidate) => {
                        const isRecommended = recommendedEvictionSet.has(candidate.hand_id);
                        const isTakeoverProtected = candidate.in_takeover;
                        const isPinnedProtected = candidate.pinned;
                        const isProtected =
                          isTakeoverProtected ||
                          isPinnedProtected ||
                          protectedHandSet.has(candidate.hand_id) ||
                          !candidate.eligible;

                        return (
                          <div
                            key={candidate.hand_id}
                            className={[
                              'governor-candidate-row',
                              isRecommended ? 'governor-candidate-row--evict' : '',
                              isProtected ? 'governor-candidate-row--protected' : '',
                            ]
                              .filter(Boolean)
                              .join(' ')}
                          >
                            <div className="governor-candidate-info">
                              <div className="governor-candidate-top">
                                <span
                                  className={`status-dot ${stateDotClass(candidate.state)}`}
                                />
                                <span className="governor-candidate-name">
                                  {candidate.name ?? candidate.hand_id}
                                </span>
                                <code className="governor-candidate-id">
                                  {candidate.hand_id}
                                </code>
                                {candidate.enclave && (
                                  <span className="ep-enclave-pill">{candidate.enclave}</span>
                                )}
                              </div>
                              <div className="governor-candidate-meta">
                                <span className="governor-candidate-rss">
                                  {candidate.rss_mb} MiB
                                </span>
                                <span title={candidate.last_active_at}>
                                  LRU {formatShortTimestamp(candidate.last_active_at)}
                                </span>
                                {candidate.reason && (
                                  <span className="governor-candidate-reason">
                                    {candidate.reason}
                                  </span>
                                )}
                              </div>
                            </div>

                            <div className="governor-candidate-badges">
                              {isTakeoverProtected ? (
                                <span className="governor-badge governor-badge--protected-takeover">
                                  PROTECTED · TAKEOVER
                                </span>
                              ) : isPinnedProtected ? (
                                <span className="governor-badge governor-badge--protected">
                                  PROTECTED · PINNED
                                </span>
                              ) : isProtected ? (
                                <span className="governor-badge governor-badge--protected">
                                  PROTECTED
                                </span>
                              ) : isRecommended ? (
                                <span className="governor-badge governor-badge--evict">
                                  EVICT NEXT
                                </span>
                              ) : (
                                <span className="governor-badge governor-badge--eligible">
                                  LRU ELIGIBLE
                                </span>
                              )}
                            </div>
                          </div>
                        );
                      })}
                    </div>
                  )}
                </div>

                <div className="governor-controls-row">
                  <div className="governor-target-field">
                    <label htmlFor="governor-target-mb" className="governor-target-label">
                      Target Ceiling (MiB)
                    </label>
                    <input
                      id="governor-target-mb"
                      type="number"
                      min={0}
                      max={governorStatus.limit_mb}
                      step={32}
                      className="governor-target-input"
                      value={targetCeilingDraft}
                      onChange={(e) => setTargetCeilingDraft(e.target.value)}
                      placeholder="Auto (<warn)"
                      aria-label="Target ceiling in MiB"
                      disabled={isGovernorBusy}
                    />
                    <button
                      type="button"
                      className="governor-preset-chip"
                      disabled={isGovernorBusy}
                      onClick={() =>
                        setTargetCeilingDraft((prev) =>
                          prev.trim() === String(presetTargetMb) ? '' : String(presetTargetMb)
                        )
                      }
                      title={
                        targetCeilingDraft.trim() === String(presetTargetMb)
                          ? 'Reset to automatic (<warn) target'
                          : `Fill ${presetTargetMb} MiB target ceiling to test LRU pressure`
                      }
                    >
                      {targetCeilingDraft.trim() === String(presetTargetMb)
                        ? 'Auto'
                        : `${presetTargetMb} MiB`}
                    </button>
                  </div>

                  <div className="governor-action-buttons">
                    <button
                      type="button"
                      className="btn btn--xs btn--jade"
                      disabled={isGovernorBusy || !onEnforceGovernor}
                      onClick={() => {
                        void handleEnforceGovernor(true);
                      }}
                    >
                      {isGovernorBusy ? 'Working…' : 'Dry-Run Preview'}
                    </button>
                    <button
                      type="button"
                      className="btn btn--xs btn--gold"
                      disabled={isGovernorBusy || !onEnforceGovernor}
                      onClick={() => {
                        void handleEnforceGovernor(false);
                      }}
                    >
                      {isGovernorBusy ? 'Working…' : 'Enforce LRU Eviction'}
                    </button>
                    <button
                      type="button"
                      className="btn btn--xs"
                      disabled={isGovernorBusy || !onRefreshGovernor}
                      onClick={() => {
                        void handleRefreshGovernor();
                      }}
                    >
                      Refresh
                    </button>
                  </div>
                </div>

                {displayedEnforceResult && (
                  <div
                    className={`governor-result-panel ${
                      displayedEnforceResult.dry_run
                        ? 'governor-result-panel--dry-run'
                        : 'governor-result-panel--applied'
                    }`}
                    role="status"
                    aria-live="polite"
                  >
                    <div className="governor-result-header">
                      <span
                        className={`governor-result-badge ${
                          displayedEnforceResult.dry_run
                            ? 'governor-result-badge--dry-run'
                            : 'governor-result-badge--applied'
                        }`}
                      >
                        {displayedEnforceResult.dry_run
                          ? 'DRY-RUN PREVIEW'
                          : 'LRU EVICTION APPLIED'}
                      </span>
                      <span
                        className="governor-sampled-at"
                        title={displayedEnforceResult.enforced_at}
                      >
                        {displayedEnforceResult.enforcement_ms} ms ·{' '}
                        {formatShortTimestamp(displayedEnforceResult.enforced_at)}
                      </span>
                    </div>

                    <div className="governor-result-summary">
                      <span className="governor-result-rss">
                        {displayedEnforceResult.used_mb_before} →{' '}
                        {displayedEnforceResult.used_mb_after} MiB (target{' '}
                        {displayedEnforceResult.target_mb} MiB)
                      </span>
                      <span className="governor-reclaimed-chip">
                        {displayedEnforceResult.reclaimed_mb} MiB reclaimed
                      </span>
                      <span className="governor-result-watermark-transition">
                        <span
                          className={`governor-watermark-pill governor-watermark-pill--${displayedEnforceResult.watermark_before}`}
                        >
                          {displayedEnforceResult.watermark_before.toUpperCase()}
                        </span>
                        <span aria-hidden="true">→</span>
                        <span
                          className={`governor-watermark-pill governor-watermark-pill--${displayedEnforceResult.watermark_after}`}
                        >
                          {displayedEnforceResult.watermark_after.toUpperCase()}
                        </span>
                      </span>
                    </div>

                    <div className="governor-result-chips-group">
                      <div className="governor-result-chip-row">
                        <span className="governor-result-chip-label">
                          {displayedEnforceResult.dry_run ? 'Would Evict' : 'Evicted'} (
                          {displayedEnforceResult.evicted_hands.length})
                        </span>
                        {displayedEnforceResult.evicted_hands.length > 0 ? (
                          <div className="governor-chip-list">
                            {displayedEnforceResult.evicted_hands.map((id) => (
                              <code
                                key={id}
                                className="governor-hand-chip governor-hand-chip--evicted"
                              >
                                {id}
                              </code>
                            ))}
                          </div>
                        ) : (
                          <span className="governor-chip-none">None (within target)</span>
                        )}
                      </div>

                      <div className="governor-result-chip-row">
                        <span className="governor-result-chip-label">
                          Protected / Skipped (
                          {displayedEnforceResult.skipped_hand_ids.length})
                        </span>
                        {displayedEnforceResult.skipped_hand_ids.length > 0 ? (
                          <div className="governor-chip-list">
                            {displayedEnforceResult.skipped_hand_ids.map((id) => (
                              <code
                                key={id}
                                className="governor-hand-chip governor-hand-chip--skipped"
                              >
                                {id}
                              </code>
                            ))}
                          </div>
                        ) : (
                          <span className="governor-chip-none">None</span>
                        )}
                      </div>
                    </div>
                  </div>
                )}
              </>
            ) : (
              <div className="governor-empty-state">
                <p className="ep-empty-note">
                  RAM Governor telemetry not loaded yet. Click Refresh to sample memory
                  pressure and LRU eviction candidates.
                </p>
                {onRefreshGovernor && (
                  <button
                    type="button"
                    className="btn btn--xs btn--jade"
                    disabled={isGovernorBusy}
                    onClick={() => {
                      void handleRefreshGovernor();
                    }}
                  >
                    {isGovernorBusy ? 'Refreshing…' : 'Refresh'}
                  </button>
                )}
              </div>
            )}
          </section>

          {/* Section 1: Latest Engine MigrationReport Fidelity Card */}
          <section className="drawer-card migration-report-card">
            <div className="drawer-card-header">
              <h3 className="drawer-section-heading">Latest Engine MigrationReport Fidelity</h3>
              {latestMigration ? (
                <div className="migration-header-meta">
                  <code className="migration-hand-chip">{latestMigration.hand_id}</code>
                  <span
                    className="migration-timestamp"
                    title={latestMigration.migrated_at}
                  >
                    {formatShortTimestamp(latestMigration.migrated_at)}
                  </span>
                </div>
              ) : (
                <span className="drawer-subtitle">Best-Effort State Transfer</span>
              )}
            </div>

            {latestMigration ? (
              <>
                <div className="migration-transition-row">
                  <div className="migration-engine-side">
                    <span
                      className={`engine-badge engine-badge--${latestMigration.from_mode}`}
                    >
                      {latestMigration.from_mode.toUpperCase()}
                    </span>
                    <code className="migration-engine-name">
                      ({latestMigration.from_engine})
                    </code>
                  </div>
                  <span className="migration-arrow" aria-hidden="true">
                    →
                  </span>
                  <div className="migration-engine-side">
                    <span
                      className={`engine-badge engine-badge--${latestMigration.to_mode}`}
                    >
                      {latestMigration.to_mode.toUpperCase()}
                    </span>
                    <code className="migration-engine-name">
                      ({latestMigration.to_engine})
                    </code>
                  </div>
                </div>

                <div className="migration-url-row">
                  <code className="migration-url-text" title={latestMigration.url}>
                    {latestMigration.url}
                  </code>
                  <span
                    className={`migration-bool-badge ${
                      latestMigration.url_preserved
                        ? 'migration-bool-badge--ok'
                        : 'migration-bool-badge--warn'
                    }`}
                  >
                    {latestMigration.url_preserved ? 'URL Preserved' : 'URL Changed'}
                  </span>
                </div>

                <div className="migration-metrics-grid">
                  <div className="migration-metric-tile">
                    <span className="migration-metric-label">Cookies</span>
                    <span className="migration-metric-value">
                      {latestMigration.cookies_migrated}
                    </span>
                  </div>
                  <div className="migration-metric-tile">
                    <span className="migration-metric-label">localStorage Keys</span>
                    <span className="migration-metric-value">
                      {latestMigration.local_storage_keys_migrated}
                    </span>
                  </div>
                  <div className="migration-metric-tile">
                    <span className="migration-metric-label">Form Fields</span>
                    <span className="migration-metric-value">
                      {latestMigration.form_fields_migrated}
                    </span>
                  </div>
                  <div className="migration-metric-tile">
                    <span className="migration-metric-label">Duration ms</span>
                    <span className="migration-metric-value">
                      {latestMigration.duration_ms} ms
                    </span>
                  </div>
                  <div className="migration-metric-tile">
                    <span className="migration-metric-label">RSS Delta</span>
                    <span className="migration-metric-value">
                      {latestMigration.previous_rss_mb} → {latestMigration.new_rss_mb} MiB{' '}
                      <span className={`migration-rss-delta ${rssDeltaClass}`}>
                        ({rssDelta > 0 ? `+${rssDelta}` : rssDelta} MiB)
                      </span>
                    </span>
                  </div>
                  <div className="migration-metric-tile">
                    <span className="migration-metric-label">Snapshot Rev</span>
                    <span className="migration-metric-value">
                      #{latestMigration.snapshot_rev}
                    </span>
                  </div>
                  <div className="migration-metric-tile">
                    <span className="migration-metric-label">Runtime Rehydrated</span>
                    <span
                      className={`migration-bool-badge ${
                        latestMigration.runtime_rehydrated
                          ? 'migration-bool-badge--ok'
                          : 'migration-bool-badge--warn'
                      }`}
                    >
                      {latestMigration.runtime_rehydrated ? 'Rehydrated' : 'Cold Start'}
                    </span>
                  </div>
                </div>

                <div className="migration-degradations-block">
                  <div className="migration-sub-heading">
                    Non-Migrated State &amp; Degradations (
                    {latestMigration.degradations.length})
                  </div>
                  {latestMigration.degradations.length > 0 ? (
                    <div className="migration-degradations-chips">
                      {latestMigration.degradations.map((deg) => (
                        <code key={deg} className="migration-degradation-chip">
                          {deg}
                        </code>
                      ))}
                    </div>
                  ) : (
                    <span className="migration-none-note">No degradations reported.</span>
                  )}
                </div>

                {latestMigration.warnings.length > 0 && (
                  <div className="migration-warnings-block">
                    <div className="migration-sub-heading">Operator Warnings</div>
                    <ul className="migration-warnings-list">
                      {latestMigration.warnings.map((warning) => (
                        <li key={warning} className="migration-warning-item">
                          {warning}
                        </li>
                      ))}
                    </ul>
                  </div>
                )}
              </>
            ) : (
              <div className="migration-empty-state">
                <p className="migration-empty-lead">
                  Trigger <strong>Migrate → Eco</strong> or <strong>Migrate → Full</strong> on
                  any active Browser Hand below to inspect its live{' '}
                  <code>MigrationReport</code>.
                </p>
                <p className="migration-empty-compare">
                  <strong>Best-Effort Eco ↔ Full Migration</strong> swaps runtime engines by
                  rehydrating URL, cookies, <code>localStorage</code>, and form fields while
                  explicitly reporting non-migrated state (<code>js_heap_not_migrated</code>,
                  IndexedDB, Service Workers). By contrast,{' '}
                  <strong>Zero-restart Takeover</strong> attaches directly to the running
                  browser process with zero state loss or process restart.
                </p>
              </div>
            )}
          </section>

          {/* Section 2: Per-Hand Hibernation (0 MiB) & Eco <-> Full Controls */}
          <section className="drawer-card ep-hands-card">
            <div className="drawer-card-header">
              <h3 className="drawer-section-heading">
                Per-Hand Hibernation (0 MiB) &amp; Eco ↔ Full Controls
              </h3>
              <span className="drawer-subtitle">
                {handStats.totalRssMb} MiB active RSS · {hands.length} total hands
              </span>
            </div>

            {hands.length === 0 ? (
              <p className="ep-empty-note">No hands registered in the active workspace.</p>
            ) : (
              <div className="ep-hand-list">
                {hands.map((hand) => {
                  const isHibernated = hand.state === 'Hibernated';
                  const isHandBusy =
                    busyHandId === hand.hand_id || localBusyHandId === hand.hand_id;
                  const canManageBrowser =
                    hand.kind === 'browser' && !isHibernated && hand.state !== 'Closed';
                  const migrateTarget: 'eco' | 'full' | null =
                    hand.engine_mode === 'full'
                      ? 'eco'
                      : hand.engine_mode === 'eco'
                        ? 'full'
                        : null;

                  return (
                    <div
                      key={hand.hand_id}
                      className={`ep-hand-row ${isHibernated ? 'ep-hand-row--hibernated' : ''}`}
                    >
                      <div className="ep-hand-info">
                        <div className="ep-hand-top">
                          <span className={`status-dot ${stateDotClass(hand.state)}`} />
                          <span className="ep-hand-name">{hand.name}</span>
                          <code className="ep-hand-id">{hand.hand_id}</code>
                          <span className="ep-enclave-pill">{hand.enclave}</span>
                        </div>
                        <div className="ep-hand-meta">
                          <span
                            className={`ep-state-badge ep-state-badge--${hand.state.toLowerCase()}`}
                          >
                            {hand.state}
                          </span>
                          <span
                            className={`engine-badge engine-badge--${hand.engine_mode}`}
                          >
                            {hand.engine_mode.toUpperCase()}
                          </span>
                          <span
                            className={`ep-rss-readout ${
                              isHibernated ? 'ep-rss-readout--zero' : ''
                            }`}
                          >
                            {isHibernated ? '0 MiB' : `${hand.rss_mb} MiB`}
                          </span>
                          {isHibernated && hand.checkpoint_rev != null && (
                            <span className="ep-checkpoint-chip">
                              ckpt #{hand.checkpoint_rev}
                            </span>
                          )}
                        </div>
                      </div>

                      <div className="ep-hand-actions">
                        {isHibernated ? (
                          <button
                            type="button"
                            className="btn btn--jade btn--xs"
                            disabled={isHandBusy}
                            onClick={() => onWakeHand(hand.hand_id)}
                          >
                            Wake
                          </button>
                        ) : canManageBrowser ? (
                          <>
                            <button
                              type="button"
                              className="btn btn--xs"
                              disabled={isHandBusy}
                              onClick={() => {
                                void handleHibernate(hand.hand_id);
                              }}
                            >
                              {isHandBusy ? 'Working…' : 'Hibernate (0 MiB)'}
                            </button>
                            {migrateTarget && (
                              <button
                                type="button"
                                className="btn btn--gold btn--xs"
                                disabled={isHandBusy}
                                onClick={() => {
                                  void handleMigrate(hand.hand_id, migrateTarget);
                                }}
                              >
                                {isHandBusy
                                  ? 'Migrating…'
                                  : migrateTarget === 'eco'
                                    ? 'Migrate → Eco'
                                    : 'Migrate → Full'}
                              </button>
                            )}
                          </>
                        ) : (
                          <span className="ep-hand-static-note">
                            {hand.kind === 'cli' ? 'CLI PTY' : hand.state}
                          </span>
                        )}
                      </div>
                    </div>
                  );
                })}
              </div>
            )}
          </section>

          {/* Section 3: Phase 6 Enclave Proxy Fail-Closed Inspector */}
          <section className="drawer-card proxy-section-card">
            <div className="drawer-card-header">
              <h3 className="drawer-section-heading">
                Phase 6 · Enclave Proxy Fail-Closed Inspector
              </h3>
              <span className="drawer-subtitle">
                {activeProxyCount} / {proxies.length} enclaves enforcing local proxy
              </span>
            </div>

            {proxies.length === 0 ? (
              <p className="ep-empty-note">
                No enclave proxies reported yet. Click Refresh Proxies to probe daemon status.
              </p>
            ) : (
              <div className="proxy-list">
                {proxies.map((proxy) => {
                  const isEnclaveBusy =
                    busyEnclave === proxy.enclave || localBusyEnclave === proxy.enclave;
                  const draftUpstream = upstreamDrafts[proxy.enclave];
                  const upstreamValue =
                    draftUpstream !== undefined
                      ? draftUpstream
                      : (proxy.upstream_url ?? '');
                  const draftFailClosed = failClosedDrafts[proxy.enclave];
                  const failClosedValue =
                    draftFailClosed !== undefined ? draftFailClosed : proxy.fail_closed;

                  return (
                    <article
                      key={proxy.enclave}
                      className={[
                        'proxy-card',
                        proxy.running ? 'proxy-card--running' : 'proxy-card--stopped',
                        !proxy.fail_closed ? 'proxy-card--fail-open' : '',
                      ]
                        .filter(Boolean)
                        .join(' ')}
                    >
                      <div className="proxy-card-header">
                        <div className="proxy-card-title-group">
                          <span className="proxy-enclave-name">{proxy.enclave}</span>
                          <span
                            className={`proxy-status-pill ${
                              proxy.running
                                ? 'proxy-status-pill--active'
                                : 'proxy-status-pill--stopped'
                            }`}
                          >
                            {proxy.running ? 'ACTIVE' : 'STOPPED'}
                          </span>
                        </div>
                        <span
                          className={`proxy-fail-badge ${
                            proxy.fail_closed
                              ? 'proxy-fail-badge--closed'
                              : 'proxy-fail-badge--open'
                          }`}
                        >
                          {proxy.fail_closed ? 'FAIL-CLOSED' : 'FAIL-OPEN WARN'}
                        </span>
                      </div>

                      <div className="inspector-kv-list proxy-meta-kv">
                        <div className="inspector-kv">
                          <span className="inspector-k">Listen Addr</span>
                          <span className="inspector-v">
                            {proxy.listen_addr ?? 'Not bound (stopped)'}
                          </span>
                        </div>
                        <div className="inspector-kv">
                          <span className="inspector-k">Routing Mode</span>
                          <span className="inspector-v">
                            {proxy.routing_mode.toUpperCase()}
                          </span>
                        </div>
                        <div className="inspector-kv">
                          <span className="inspector-k">Upstream URL</span>
                          <span className="inspector-v">
                            {proxy.upstream_url ?? 'Direct / Policy Only'}
                          </span>
                        </div>
                        <div className="inspector-kv">
                          <span className="inspector-k">Last Checked</span>
                          <span className="inspector-v" title={proxy.last_checked_at}>
                            {formatShortTimestamp(proxy.last_checked_at)}
                          </span>
                        </div>
                      </div>

                      {proxy.last_error && (
                        <div className="proxy-error-banner">{proxy.last_error}</div>
                      )}

                      <div className="proxy-telemetry-grid">
                        <div className="proxy-counter-tile proxy-counter-tile--allowed">
                          <span className="proxy-counter-label">Allowed</span>
                          <span className="proxy-counter-value">
                            {proxy.allowed_requests}
                          </span>
                        </div>
                        <div className="proxy-counter-tile proxy-counter-tile--blocked">
                          <span className="proxy-counter-label">Blocked</span>
                          <span className="proxy-counter-value">
                            {proxy.blocked_requests}
                          </span>
                        </div>
                        <div className="proxy-counter-tile proxy-counter-tile--fail-closed">
                          <span className="proxy-counter-label">Fail-Closed Blocks</span>
                          <span className="proxy-counter-value">
                            {proxy.fail_closed_blocks}
                          </span>
                        </div>
                        <div className="proxy-counter-tile proxy-counter-tile--tunnels">
                          <span className="proxy-counter-label">Active Tunnels</span>
                          <span className="proxy-counter-value">
                            {proxy.active_tunnels}
                          </span>
                        </div>
                      </div>

                      <div className="proxy-controls-row">
                        <input
                          type="text"
                          className="proxy-upstream-input"
                          value={upstreamValue}
                          onChange={(e) => {
                            const val = e.target.value;
                            setUpstreamDrafts((prev) => ({
                              ...prev,
                              [proxy.enclave]: val,
                            }));
                          }}
                          placeholder="Optional upstream URL (e.g. vault://proxies/work)..."
                          aria-label={`Upstream proxy URL for ${proxy.enclave}`}
                          disabled={isEnclaveBusy}
                        />

                        <label className="checkbox-label proxy-fail-closed-toggle">
                          <input
                            type="checkbox"
                            checked={failClosedValue}
                            onChange={(e) => {
                              const checked = e.target.checked;
                              setFailClosedDrafts((prev) => ({
                                ...prev,
                                [proxy.enclave]: checked,
                              }));
                            }}
                            disabled={isEnclaveBusy}
                          />
                          <span>Fail-Closed</span>
                        </label>

                        <button
                          type="button"
                          className={`btn btn--xs ${
                            proxy.running ? 'btn--danger' : 'btn--jade'
                          }`}
                          disabled={isEnclaveBusy}
                          onClick={() => {
                            void handleProxyToggle(proxy, upstreamValue, failClosedValue);
                          }}
                        >
                          {isEnclaveBusy
                            ? 'Updating…'
                            : proxy.running
                              ? 'Stop Proxy'
                              : 'Start Fail-Closed Proxy'}
                        </button>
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
