import { useState } from 'react';
import type {
  ConnectionMode,
  DaemonConnectionState,
  DataSourceMode,
  Edition,
  GovernorWatermark,
  GridLayout,
  HealthResponse,
  RamGovernorStatusDto,
} from '../types/control-plane';
import { editionDisplayName } from '../data/demo-fixtures';
import { isTauriRuntime, type DaemonClientConfig } from '../lib/daemon-client';

export interface HeaderBarProps {
  health: HealthResponse;
  connectionState: DaemonConnectionState;
  connectionMode: ConnectionMode;
  runningCount: number;
  takeoverCount: number;
  hibernatedCount: number;
  eventCount: number;
  pendingApprovalCount: number;
  activeProxyCount: number;
  watchActionCount?: number;
  watchActiveCount?: number;
  scriptsCount?: number;
  hotSwapReconnecting?: boolean;
  hotSwapNotice?: string | null;
  otaUpdateAvailableVersion?: string | null;
  edition: Edition;
  gridLayout: GridLayout;
  dataSourceMode: DataSourceMode;
  daemonConfig: DaemonClientConfig;
  liveError: string | null;
  controlsBusy?: boolean;
  governorStatus?: RamGovernorStatusDto | null;
  onGridLayoutChange: (layout: GridLayout) => void;
  onDataSourceModeChange: (mode: DataSourceMode) => void;
  onDaemonConfigChange: (config: DaemonClientConfig) => void;
  onRetryLive: () => void;
  onDismissHotSwapNotice?: () => void;
  onOpenCommercialDrawer: () => void;
  onOpenSwarmLauncher: () => void;
  onOpenEventTimeline: () => void;
  onOpenDagDrawer: () => void;
  onOpenEngineProxyDrawer: () => void;
  onOpenEcosystemDrawer: () => void;
  onOpenWatchOrderDrawer?: () => void;
  onOpenScriptStudioDrawer?: () => void;
  onOpenUpdatesTab?: () => void;
  onOpenGovernor?: () => void;
}

const GRID_LAYOUTS: readonly GridLayout[] = ['2x2', '3x2', '3x3'];

function SahasraEmblem() {
  return (
    <img
      className="brand-emblem"
      src="/icon.png"
      alt=""
      aria-hidden="true"
    />
  );
}

export function HeaderBar({
  health,
  connectionState,
  connectionMode,
  runningCount,
  takeoverCount,
  hibernatedCount,
  eventCount,
  pendingApprovalCount,
  activeProxyCount,
  watchActionCount = 0,
  watchActiveCount = 0,
  scriptsCount = 0,
  hotSwapReconnecting = false,
  hotSwapNotice = null,
  otaUpdateAvailableVersion = null,
  edition,
  gridLayout,
  dataSourceMode,
  daemonConfig,
  liveError,
  controlsBusy = false,
  governorStatus = null,
  onGridLayoutChange,
  onDataSourceModeChange,
  onDaemonConfigChange,
  onRetryLive,
  onDismissHotSwapNotice,
  onOpenCommercialDrawer,
  onOpenSwarmLauncher,
  onOpenEventTimeline,
  onOpenDagDrawer,
  onOpenEngineProxyDrawer,
  onOpenEcosystemDrawer,
  onOpenWatchOrderDrawer,
  onOpenScriptStudioDrawer,
  onOpenUpdatesTab,
  onOpenGovernor,
}: HeaderBarProps) {
  const [connectionDraft, setConnectionDraft] = useState(daemonConfig);
  const connectionChanged = connectionDraft.baseUrl.trim() !== daemonConfig.baseUrl ||
    connectionDraft.bearerToken !== daemonConfig.bearerToken;
  const controlsAvailable = dataSourceMode === 'demo' || connectionState === 'online';
  const usedMb = governorStatus ? governorStatus.used_mb : health.ram_budget.used_mb;
  const limitMb = governorStatus ? governorStatus.limit_mb : health.ram_budget.limit_mb;
  const ramPct = governorStatus
    ? Math.round(governorStatus.utilization_pct)
    : Math.round(health.ram_budget.ratio * 100);
  const warnTickPct = governorStatus ? governorStatus.warn_threshold_pct : 75;
  const criticalTickPct = governorStatus ? governorStatus.critical_threshold_pct : 85;
  const governorWatermark: GovernorWatermark = governorStatus
    ? governorStatus.watermark
    : health.ram_budget.watermark === 'hard'
      ? 'critical'
      : health.ram_budget.watermark === 'soft'
        ? 'warn'
        : 'normal';
  const overshootPct = governorStatus
    ? governorStatus.overshoot_pct
    : Math.max(0, Number((health.ram_budget.ratio * 100 - warnTickPct).toFixed(1)));
  const ramTone: 'normal' | 'soft' | 'hard' =
    governorWatermark === 'critical'
      ? 'hard'
      : governorWatermark === 'warn'
        ? 'soft'
        : 'normal';
  const handleOpenGovernor = onOpenGovernor ?? onOpenEngineProxyDrawer;
  const activeTotal = runningCount + takeoverCount;
  const isTauri = isTauriRuntime();

  const statusMeta = (() => {
    if (hotSwapReconnecting) {
      return {
        pillClass: 'status-pill--hotswap',
        dotClass: 'status-dot--jade',
        label: 'Hot-Swap Reconnecting…',
        transport: 'OTA SWAP',
      };
    }

    if (connectionState === 'online' && connectionMode === 'live-tauri') {
      return {
        pillClass: 'status-pill--online',
        dotClass: 'status-dot--jade',
        label: `LIVE · TAURI IPC · ${health.latency_ms.toFixed(1)}ms`,
        transport: health.driver === 'simulated' ? 'SIMULATED DAEMON' : 'UDS / TCP',
      };
    }

    if (connectionState === 'online' && connectionMode === 'live-http') {
      return {
        pillClass: 'status-pill--online',
        dotClass: 'status-dot--jade',
        label: `LIVE · HTTP · ${health.latency_ms.toFixed(1)}ms`,
        transport: health.driver === 'simulated' ? 'SIMULATED DAEMON' : 'LOOPBACK',
      };
    }

    if (connectionState === 'reconnecting') {
      return {
        pillClass: 'status-pill--reconnecting',
        dotClass: 'status-dot--amber',
        label: 'CONNECTING…',
        transport: isTauri ? 'TAURI IPC' : 'HTTP',
      };
    }

    if (dataSourceMode === 'live' && connectionState === 'offline') {
      return {
        pillClass: 'status-pill--fallback',
        dotClass: 'status-dot--amber',
        label: 'LIVE · UNAVAILABLE',
        transport: isTauri ? 'TAURI IPC' : 'HTTP',
      };
    }

    return {
      pillClass: 'status-pill--demo',
      dotClass: 'status-dot--jade',
      label: `DEMO · SIM · ${health.latency_ms.toFixed(1)}ms`,
      transport: 'LOCAL FIXTURE',
    };
  })();

  return (
    <header className="header-bar">
      <div className="header-main">
        <div className="header-left">
          <div className="brand-lockup">
            <SahasraEmblem />
            <div className="brand-text">
              <div className="brand-title-row">
                <span className="brand-name">Sahasra</span>
                <span className="brand-hanzi">千手</span>
              </div>
              <span className="brand-subtitle">Control Deck</span>
            </div>
          </div>

          <div className={`status-pill ${statusMeta.pillClass}`} role="status" aria-live="polite">
            <span className={`status-dot ${statusMeta.dotClass}`} />
            <span>{statusMeta.label}</span>
            <span className="transport-chip">{statusMeta.transport}</span>
          </div>

          {hotSwapNotice && (
            <button
              type="button"
              className="hotswap-toast-pill"
              onClick={onDismissHotSwapNotice}
              title="Click to dismiss hot-swap confirmation"
              role="status"
              aria-live="polite"
            >
              <span className="status-dot status-dot--jade" aria-hidden="true" />
              <span>{hotSwapNotice}</span>
              <span className="hotswap-toast-dismiss" aria-hidden="true">
                ×
              </span>
            </button>
          )}
        </div>

        {controlsAvailable && <div className="header-telemetry">
          <div className="telemetry-group" aria-label="Active hands telemetry">
            <span className="telemetry-label">Hands</span>
            <span className="counter-chip">
              <strong>{String(activeTotal).padStart(2, '0')}</strong>
              {dataSourceMode === 'demo' ? `/${health.max_hands}` : ''}
            </span>
            <span className="counter-divider">·</span>
            <span className="counter-chip counter-chip--run">{runningCount} Run</span>
            {takeoverCount > 0 ? (
              <span className="counter-chip counter-chip--takeover">
                {takeoverCount} Takeover
              </span>
            ) : (
              <span className="counter-chip counter-chip--hib">0 Takeover</span>
            )}
            <span className="counter-chip counter-chip--hib">{hibernatedCount} Hib</span>
          </div>

          <div className="ram-budget" aria-label="Global RAM budget">
            <div className="ram-budget-top">
              <div className="ram-budget-label-row">
                <span className="telemetry-label">RAM</span>
                <button
                  type="button"
                  className={`ram-watermark-badge ram-watermark-badge--${governorWatermark}`}
                  onClick={handleOpenGovernor}
                  title={`RAM Governor: ${governorWatermark.toUpperCase()} (${usedMb}/${limitMb} MB${
                    overshootPct > 0 ? `, +${overshootPct.toFixed(1)}% overshoot` : ''
                  }) — Click to open RAM Governor & LRU Auto-Evict drawer`}
                  aria-label={`RAM watermark ${governorWatermark}${
                    overshootPct > 0 ? `, overshoot ${overshootPct.toFixed(1)} percent` : ''
                  }. Open RAM Governor drawer`}
                >
                  <span className="ram-watermark-dot" aria-hidden="true" />
                  <span>{governorWatermark.toUpperCase()}</span>
                  {overshootPct > 0 && (
                    <span className="ram-watermark-overshoot">+{overshootPct.toFixed(1)}%</span>
                  )}
                </button>
              </div>
              <span
                className={`ram-value ${
                  ramTone === 'hard'
                    ? 'ram-value--hard'
                    : ramTone === 'soft'
                      ? 'ram-value--soft'
                      : ''
                }`}
              >
                {usedMb} / {limitMb} MB ({ramPct}%)
              </span>
            </div>
            <div className="ram-track">
              <div
                className={`ram-fill ram-fill--${ramTone}`}
                style={{ width: `${Math.min(100, Math.max(0, ramPct))}%` }}
              />
              <span
                className="ram-tick"
                style={{ left: `${warnTickPct}%` }}
                title={`${warnTickPct}% warn watermark`}
              />
              <span
                className="ram-tick"
                style={{ left: `${criticalTickPct}%` }}
                title={`${criticalTickPct}% critical watermark`}
              />
            </div>
          </div>
        </div>}

        <div className="header-controls">
          {controlsAvailable && <>
          <button
            type="button"
            className="btn btn--gold btn--xs header-action-btn"
            onClick={onOpenSwarmLauncher}
            title="Launch a parallel Swarm Run"
          >
            + Swarm Run
          </button>

          <button
            type="button"
            className={`btn btn--xs header-action-btn ${
              pendingApprovalCount > 0 ? 'header-action-btn--alert' : ''
            }`}
            onClick={onOpenDagDrawer}
            title="Open Phase 4 DAG Workflows & Human Approval Gates"
          >
            <span>DAG Workflows</span>
            <span
              className={`header-count-badge ${
                pendingApprovalCount > 0
                  ? 'header-count-badge--alert'
                  : 'header-count-badge--muted'
              }`}
            >
              {pendingApprovalCount}
            </span>
          </button>

          <button
            type="button"
            className="btn btn--xs header-action-btn"
            onClick={onOpenEngineProxyDrawer}
            title="Open Phase 5–6 Engines, Hibernation & Enclave Proxy Inspector"
          >
            <span>Engines &amp; Proxy</span>
            <span
              className={`header-count-badge ${
                activeProxyCount > 0 ? '' : 'header-count-badge--muted'
              }`}
            >
              {activeProxyCount}
            </span>
          </button>

          {onOpenWatchOrderDrawer && (
            <button
              type="button"
              className={`btn btn--xs header-action-btn ${
                watchActionCount > 0 ? 'header-action-btn--alert' : ''
              }`}
              onClick={onOpenWatchOrderDrawer}
              title={
                watchActionCount > 0
                  ? `${watchActionCount} Watch & Order task(s) waiting for human verification or payment takeover`
                  : 'Open Turbo Watch-and-Order scheduler (always pauses for human verification & payment)'
              }
            >
              <span>Watch &amp; Order</span>
              <span
                className={`header-count-badge ${
                  watchActionCount > 0
                    ? 'header-count-badge--alert'
                    : watchActiveCount > 0
                      ? ''
                      : 'header-count-badge--muted'
                }`}
              >
                {watchActionCount > 0 ? watchActionCount : watchActiveCount}
              </span>
            </button>
          )}

          {onOpenScriptStudioDrawer && (
            <button
              type="button"
              className="btn btn--xs header-action-btn"
              onClick={onOpenScriptStudioDrawer}
              title="Open Zero-Browser Script Studio (~2–8 MiB RAM without Chromium; only opens browser on human handoff)"
            >
              <span>Scripts</span>
              <span
                className={`header-count-badge ${
                  scriptsCount > 0 ? '' : 'header-count-badge--muted'
                }`}
              >
                {scriptsCount}
              </span>
            </button>
          )}

          <button
            type="button"
            className="btn btn--xs header-action-btn"
            onClick={onOpenEcosystemDrawer}
            title="Open Ecosystem, Isolation, Multi-Kind Hands, Commercial Plane & OTA Updates"
          >
            <span>Ecosystem</span>
            <span className="header-count-badge">P5–7</span>
          </button>

          {otaUpdateAvailableVersion && onOpenUpdatesTab && (
            <button
              type="button"
              className="ota-update-pill"
              onClick={onOpenUpdatesTab}
              title={`Sahasra v${otaUpdateAvailableVersion} available — open Zero-Disruption OTA & Hot-Reload panel`}
            >
              <span className="ota-update-dot" aria-hidden="true" />
              <span>↑ v{otaUpdateAvailableVersion}</span>
            </button>
          )}

          <button
            type="button"
            className="btn btn--xs header-action-btn"
            onClick={onOpenEventTimeline}
            title="Open Event & Audit Timeline (shortcut: e)"
          >
            <span>Events</span>
            <span className="header-count-badge">{eventCount}</span>
          </button>

          <button
            type="button"
            className={`edition-pill edition-pill--${edition}`}
            onClick={onOpenCommercialDrawer}
            title="Inspect Open-Core edition capabilities and offline license status"
          >
            <span className="edition-pill-dot" />
            <span>{editionDisplayName(edition)}</span>
          </button>

          <div className="segmented" role="group" aria-label="Grid layout">
            {GRID_LAYOUTS.map((layout) => (
              <button
                key={layout}
                type="button"
                className={`segmented-btn ${gridLayout === layout ? 'segmented-btn--active' : ''}`}
                onClick={() => onGridLayoutChange(layout)}
                aria-pressed={gridLayout === layout}
              >
                {layout}
              </button>
            ))}
          </div>
          </>}

          <div className="segmented" role="group" aria-label="Data source mode">
            <button
              type="button"
              className={`segmented-btn ${dataSourceMode === 'demo' ? 'segmented-btn--active' : ''}`}
              onClick={() => onDataSourceModeChange('demo')}
              disabled={controlsBusy}
              aria-pressed={dataSourceMode === 'demo'}
            >
              Demo
            </button>
            <button
              type="button"
              className={`segmented-btn ${
                dataSourceMode === 'live' ? 'segmented-btn--live-active' : ''
              }`}
              onClick={() => onDataSourceModeChange('live')}
              disabled={controlsBusy}
              aria-pressed={dataSourceMode === 'live'}
            >
              Live
            </button>
          </div>
        </div>
      </div>

      {dataSourceMode === 'live' && (
        <div className="live-config-bar">
          <form className="live-config-fields" onSubmit={(event) => {
            event.preventDefault();
            if (controlsBusy) return;
            if (!isTauri && connectionChanged) {
              onDaemonConfigChange({ ...connectionDraft, baseUrl: connectionDraft.baseUrl.trim() });
            } else {
              onRetryLive();
            }
          }}>
            {isTauri ? (
              <span className="live-config-label">
                Native Tauri UDS Bridge → <code>{health.socket_path}</code>
              </span>
            ) : (
              <>
                <span className="live-config-label">Daemon HTTP</span>
                <input
                  type="url"
                  required
                  className="compact-input"
                  value={connectionDraft.baseUrl}
                  onChange={(e) =>
                    setConnectionDraft({ ...connectionDraft, baseUrl: e.target.value })
                  }
                  aria-label="Daemon HTTP base URL"
                />
                <input
                  type="password"
                  className="compact-input compact-input--token"
                  value={connectionDraft.bearerToken}
                  onChange={(e) =>
                    setConnectionDraft({ ...connectionDraft, bearerToken: e.target.value })
                  }
                  placeholder="Optional Bearer token"
                  aria-label="Daemon bearer token"
                />
              </>
            )}
            <button type="submit" className="btn btn--jade btn--xs" disabled={controlsBusy}>
              {!isTauri && connectionChanged ? 'Apply Connection' : 'Refresh Connection'}
            </button>
          </form>

          {liveError ? (
            <div className="live-config-fields">
              <span className="live-fallback-note" role="alert">{liveError}</span>
            </div>
          ) : (
            <span className="live-config-label">
              {connectionState === 'online' ? `sahasrad v${health.daemon_version}` : 'Connecting to sahasrad…'}
            </span>
          )}
        </div>
      )}
    </header>
  );
}
