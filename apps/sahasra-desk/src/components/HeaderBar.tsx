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
    <svg
      className="brand-emblem"
      viewBox="0 0 78 78"
      fill="none"
      aria-hidden="true"
    >
      <defs>
        <linearGradient id="sahasra-gold" x1="0" y1="0" x2="1" y2="1">
          <stop offset="0%" stopColor="#f6d88b" />
          <stop offset="100%" stopColor="#c9923d" />
        </linearGradient>
      </defs>
      <rect
        width="78"
        height="78"
        rx="18"
        fill="#131720"
        stroke="#2e3644"
        strokeWidth="2"
      />
      <g stroke="url(#sahasra-gold)" strokeLinecap="round" strokeWidth="2.4" opacity="0.82">
        <path d="M39 11v8" />
        <path d="M39 59v8" />
        <path d="M11 39h8" />
        <path d="M59 39h8" />
        <path d="M19.2 19.2l5.7 5.7" />
        <path d="M53.1 53.1l5.7 5.7" />
        <path d="M58.8 19.2l-5.7 5.7" />
        <path d="M24.9 53.1l-5.7 5.7" />
      </g>
      <g stroke="#e8b65a" strokeLinecap="round" strokeWidth="1.4" opacity="0.45">
        <path d="M28.3 13.1l2.4 5.9" />
        <path d="M49.7 13.1l-2.4 5.9" />
        <path d="M13.1 28.3l5.9 2.4" />
        <path d="M64.9 28.3l-5.9 2.4" />
        <path d="M13.1 49.7l5.9-2.4" />
        <path d="M64.9 49.7l-5.9-2.4" />
        <path d="M28.3 64.9l2.4-5.9" />
        <path d="M49.7 64.9l-2.4-5.9" />
      </g>
      <circle cx="39" cy="39" r="15" fill="#0d1117" stroke="url(#sahasra-gold)" strokeWidth="2" />
      <path
        d="M27.5 39c3.2-5.4 7.4-8 11.5-8s8.3 2.6 11.5 8c-3.2 5.4-7.4 8-11.5 8s-8.3-2.6-11.5-8Z"
        stroke="#f6d88b"
        strokeWidth="1.7"
      />
      <circle cx="39" cy="39" r="3.6" fill="#58c7bc" />
    </svg>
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

    if (connectionMode === 'live-tauri') {
      return {
        pillClass: 'status-pill--online',
        dotClass: 'status-dot--jade',
        label: `LIVE · TAURI IPC · ${health.latency_ms.toFixed(1)}ms`,
        transport: 'UDS / TCP',
      };
    }

    if (connectionMode === 'live-http') {
      return {
        pillClass: 'status-pill--online',
        dotClass: 'status-dot--jade',
        label: `LIVE · HTTP · ${health.latency_ms.toFixed(1)}ms`,
        transport: 'LOOPBACK',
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
        label: 'DEMO · SIM',
        transport: 'OFFLINE FALLBACK',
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

        <div className="header-telemetry">
          <div className="telemetry-group" aria-label="Active hands telemetry">
            <span className="telemetry-label">Hands</span>
            <span className="counter-chip">
              <strong>{String(activeTotal).padStart(2, '0')}</strong>/{health.max_hands}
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
        </div>

        <div className="header-controls">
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

          <div className="segmented" role="group" aria-label="Data source mode">
            <button
              type="button"
              className={`segmented-btn ${dataSourceMode === 'demo' ? 'segmented-btn--active' : ''}`}
              onClick={() => onDataSourceModeChange('demo')}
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
              aria-pressed={dataSourceMode === 'live'}
            >
              Live
            </button>
          </div>
        </div>
      </div>

      {dataSourceMode === 'live' && (
        <div className="live-config-bar">
          <div className="live-config-fields">
            {isTauri ? (
              <span className="live-config-label">
                Native Tauri UDS Bridge → <code>{health.socket_path}</code>
              </span>
            ) : (
              <>
                <span className="live-config-label">Debug HTTP Loopback:</span>
                <input
                  type="text"
                  className="compact-input"
                  value={daemonConfig.baseUrl}
                  onChange={(e) =>
                    onDaemonConfigChange({ ...daemonConfig, baseUrl: e.target.value })
                  }
                  placeholder="http://127.0.0.1:47821"
                  aria-label="Daemon loopback base URL"
                />
                <input
                  type="password"
                  className="compact-input compact-input--token"
                  value={daemonConfig.bearerToken}
                  onChange={(e) =>
                    onDaemonConfigChange({ ...daemonConfig, bearerToken: e.target.value })
                  }
                  placeholder="Optional Bearer token"
                  aria-label="Daemon bearer token"
                />
              </>
            )}
            <button type="button" className="btn btn--jade btn--xs" onClick={onRetryLive}>
              Probe /v1/health
            </button>
          </div>

          {liveError ? (
            <div className="live-config-fields">
              <span className="live-fallback-note" role="status">
                Daemon offline — running interactive DEMO · SIM fallback ({liveError})
              </span>
              <button
                type="button"
                className="btn btn--xs"
                onClick={() => onDataSourceModeChange('demo')}
              >
                Stay in Demo
              </button>
            </div>
          ) : (
            <span className="live-config-label">
              {connectionMode === 'live-tauri'
                ? 'Connected via local Tauri UDS IPC (zero public TCP exposure).'
                : connectionMode === 'live-http'
                  ? 'Connected via local loopback HTTP + WebSocket event stream.'
                  : 'Probing local sahasrad control plane…'}
            </span>
          )}
        </div>
      )}
    </header>
  );
}
