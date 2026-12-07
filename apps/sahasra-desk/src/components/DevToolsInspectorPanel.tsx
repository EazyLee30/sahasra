import { useCallback, useEffect, useMemo, useRef, useState } from 'react';
import type {
  ConnectionMode,
  ConsoleEntry,
  ConsoleLogResponse,
  ConsoleQuery,
  NetworkEntry,
  NetworkLogResponse,
  NetworkQuery,
  PdfExportRequest,
  PdfExportResponse,
  ScreenshotRequest,
  ScreenshotResponse,
} from '../types/control-plane';

export type DevToolsTab = 'console' | 'network';
export type ConsoleLevelFilter = 'all' | 'error' | 'warn';
export type NetworkStatusFilter = 'all' | 'failed';

export interface DevToolsExportStatus {
  kind: 'success' | 'error';
  message: string;
  detail?: string;
}

export interface DevToolsInspectorPanelProps {
  handId: string;
  connectionMode: ConnectionMode;
  onGetConsoleLogs: (handId: string, query?: ConsoleQuery) => Promise<ConsoleLogResponse>;
  onGetNetworkLogs: (handId: string, query?: NetworkQuery) => Promise<NetworkLogResponse>;
  onCaptureScreenshot: (handId: string, req?: ScreenshotRequest) => Promise<ScreenshotResponse>;
  onCapturePdf: (handId: string, req?: PdfExportRequest) => Promise<PdfExportResponse>;
  onTelemetry?: (entry: string) => void;
  /** Optional test/SSR overrides — drawer stays collapsed by default in production. */
  initialOpen?: boolean;
  initialTab?: DevToolsTab;
  initialConsoleEntries?: ConsoleEntry[];
  initialNetworkEntries?: NetworkEntry[];
}

export function normalizeConsoleLevelTag(level: string): 'error' | 'warn' | 'info' | 'debug' | 'log' {
  const lowered = level.trim().toLowerCase();
  if (lowered === 'error' || lowered === 'assert' || lowered === 'exception') {
    return 'error';
  }
  if (lowered === 'warn' || lowered === 'warning') {
    return 'warn';
  }
  if (lowered === 'info') {
    return 'info';
  }
  if (lowered === 'debug' || lowered === 'trace' || lowered === 'verbose') {
    return 'debug';
  }
  return 'log';
}

export function countConsoleErrors(entries: readonly ConsoleEntry[]): number {
  let count = 0;
  for (const entry of entries) {
    if (normalizeConsoleLevelTag(entry.level) === 'error') {
      count += 1;
    }
  }
  return count;
}

export function countConsoleWarnings(entries: readonly ConsoleEntry[]): number {
  let count = 0;
  for (const entry of entries) {
    if (normalizeConsoleLevelTag(entry.level) === 'warn') {
      count += 1;
    }
  }
  return count;
}

export function filterConsoleEntries(
  entries: readonly ConsoleEntry[],
  levelFilter: ConsoleLevelFilter
): ConsoleEntry[] {
  if (levelFilter === 'all') {
    return [...entries];
  }
  return entries.filter((entry) => normalizeConsoleLevelTag(entry.level) === levelFilter);
}

export function isNetworkEntryError(entry: NetworkEntry): boolean {
  return entry.failed === true || (typeof entry.status === 'number' && entry.status >= 400);
}

export function countNetworkErrors(entries: readonly NetworkEntry[]): number {
  let count = 0;
  for (const entry of entries) {
    if (isNetworkEntryError(entry)) {
      count += 1;
    }
  }
  return count;
}

export function filterNetworkEntries(
  entries: readonly NetworkEntry[],
  statusFilter: NetworkStatusFilter,
  urlQuery: string
): NetworkEntry[] {
  const needle = urlQuery.trim().toLowerCase();
  return entries.filter((entry) => {
    if (statusFilter === 'failed' && !isNetworkEntryError(entry)) {
      return false;
    }
    if (needle && !entry.url.toLowerCase().includes(needle)) {
      return false;
    }
    return true;
  });
}

export function formatConsoleEntryLocation(entry: Pick<ConsoleEntry, 'url' | 'line'>): string | null {
  const url = entry.url?.trim();
  if (!url) {
    return null;
  }
  if (typeof entry.line === 'number' && Number.isFinite(entry.line) && entry.line >= 0) {
    return `${url}:${Math.round(entry.line)}`;
  }
  return url;
}

export function sanitizeDownloadHandSegment(handId: string): string {
  const cleaned = handId.trim().replace(/[^a-zA-Z0-9._-]+/g, '-').replace(/^-+|-+$/g, '');
  return cleaned || 'hand';
}

export function buildScreenshotFilename(handId: string, format = 'png'): string {
  const ext = format.trim().toLowerCase() === 'jpeg' ? 'jpg' : format.trim().toLowerCase() || 'png';
  return `sahasra-${sanitizeDownloadHandSegment(handId)}-screenshot.${ext}`;
}

export function buildPdfFilename(handId: string): string {
  return `sahasra-${sanitizeDownloadHandSegment(handId)}.pdf`;
}

export function decodeBase64ToBytes(dataB64: string): Uint8Array {
  const clean = dataB64.replace(/\s+/g, '');
  if (!clean) {
    return new Uint8Array(0);
  }
  const binary = atob(clean);
  const bytes = new Uint8Array(binary.length);
  for (let i = 0; i < binary.length; i += 1) {
    bytes[i] = binary.charCodeAt(i);
  }
  return bytes;
}

export function triggerBase64BlobDownload(
  dataB64: string,
  mimeType: string,
  filename: string
): { byteLength: number; triggered: boolean } {
  const bytes = decodeBase64ToBytes(dataB64);
  if (
    typeof document === 'undefined' ||
    typeof Blob === 'undefined' ||
    typeof URL === 'undefined' ||
    typeof URL.createObjectURL !== 'function'
  ) {
    return { byteLength: bytes.byteLength, triggered: false };
  }

  const copy = new Uint8Array(bytes.byteLength);
  copy.set(bytes);
  const blob = new Blob([copy.buffer], { type: mimeType || 'application/octet-stream' });
  const objectUrl = URL.createObjectURL(blob);
  const anchor = document.createElement('a');
  anchor.href = objectUrl;
  anchor.download = filename;
  anchor.rel = 'noopener';
  anchor.style.display = 'none';
  document.body.appendChild(anchor);
  anchor.click();
  anchor.remove();

  globalThis.setTimeout(() => {
    try {
      URL.revokeObjectURL(objectUrl);
    } catch {
      // Ignore revoke failures on synthetic/stubbed URL implementations.
    }
  }, 1000);

  return { byteLength: bytes.byteLength, triggered: true };
}

export async function executeScreenshotExport(
  handId: string,
  captureScreenshot: (handId: string, req?: ScreenshotRequest) => Promise<ScreenshotResponse>
): Promise<{ status: DevToolsExportStatus; filename?: string; telemetry: string }> {
  try {
    const res = await captureScreenshot(handId, { format: 'png' });
    const filename = buildScreenshotFilename(handId, res.format || 'png');
    triggerBase64BlobDownload(res.data_b64, res.mime_type || 'image/png', filename);
    const formatLabel = (res.format || 'png').toUpperCase();
    const message = `Saved ${res.width}×${res.height} ${formatLabel}`;
    return {
      status: {
        kind: 'success',
        message,
        detail: `${filename} · ${formatByteSize(res.byte_len)}`,
      },
      filename,
      telemetry: `export.screenshot ${filename} (${res.width}×${res.height}, ${formatByteSize(res.byte_len)})`,
    };
  } catch (err: unknown) {
    const reason = err instanceof Error ? err.message : 'Screenshot export failed';
    return {
      status: { kind: 'error', message: `PNG failed: ${reason}` },
      telemetry: `export.screenshot error (${reason})`,
    };
  }
}

export async function executePdfExport(
  handId: string,
  capturePdf: (handId: string, req?: PdfExportRequest) => Promise<PdfExportResponse>
): Promise<{ status: DevToolsExportStatus; filename?: string; telemetry: string }> {
  try {
    const res = await capturePdf(handId, { print_background: true });
    const filename = buildPdfFilename(handId);
    triggerBase64BlobDownload(res.data_b64, res.mime_type || 'application/pdf', filename);
    return {
      status: {
        kind: 'success',
        message: 'Saved PDF',
        detail: `${filename} · ${formatByteSize(res.byte_len)}`,
      },
      filename,
      telemetry: `export.pdf ${filename} (${formatByteSize(res.byte_len)})`,
    };
  } catch (err: unknown) {
    const reason = err instanceof Error ? err.message : 'PDF export failed';
    return {
      status: { kind: 'error', message: `PDF failed: ${reason}` },
      telemetry: `export.pdf error (${reason})`,
    };
  }
}

function networkStatusTone(entry: NetworkEntry): 'ok' | 'redirect' | 'error' {
  if (entry.failed || typeof entry.status !== 'number') {
    return 'error';
  }
  if (entry.status >= 400) {
    return 'error';
  }
  if (entry.status >= 300) {
    return 'redirect';
  }
  return 'ok';
}

function formatByteSize(bytes: number): string {
  if (bytes < 1024) {
    return `${bytes} B`;
  }
  if (bytes < 1024 * 1024) {
    return `${(bytes / 1024).toFixed(1)} KB`;
  }
  return `${(bytes / (1024 * 1024)).toFixed(2)} MB`;
}

export function DevToolsInspectorPanel({
  handId,
  connectionMode,
  onGetConsoleLogs,
  onGetNetworkLogs,
  onCaptureScreenshot,
  onCapturePdf,
  onTelemetry,
  initialOpen = false,
  initialTab = 'console',
  initialConsoleEntries,
  initialNetworkEntries,
}: DevToolsInspectorPanelProps) {
  const [open, setOpen] = useState(initialOpen);
  const [activeTab, setActiveTab] = useState<DevToolsTab>(initialTab);
  const [consoleFilter, setConsoleFilter] = useState<ConsoleLevelFilter>('all');
  const [networkFilter, setNetworkFilter] = useState<NetworkStatusFilter>('all');
  const [networkSearch, setNetworkSearch] = useState('');

  const [consoleEntries, setConsoleEntries] = useState<ConsoleEntry[]>(
    () => initialConsoleEntries ?? []
  );
  const [consoleTotal, setConsoleTotal] = useState<number>(
    () => initialConsoleEntries?.length ?? 0
  );
  const [networkEntries, setNetworkEntries] = useState<NetworkEntry[]>(
    () => initialNetworkEntries ?? []
  );
  const [networkTotal, setNetworkTotal] = useState<number>(
    () => initialNetworkEntries?.length ?? 0
  );

  const [loadingConsole, setLoadingConsole] = useState(false);
  const [loadingNetwork, setLoadingNetwork] = useState(false);
  const [exportingScreenshot, setExportingScreenshot] = useState(false);
  const [exportingPdf, setExportingPdf] = useState(false);
  const [exportStatus, setExportStatus] = useState<DevToolsExportStatus | null>(null);
  const [fetchError, setFetchError] = useState<string | null>(null);

  const mountedRef = useRef(true);
  const activeHandIdRef = useRef(handId);
  activeHandIdRef.current = handId;
  const openRef = useRef(open);
  openRef.current = open;
  const lastHandIdRef = useRef<string | null>(null);
  const statusTimerRef = useRef<ReturnType<typeof setTimeout> | null>(null);

  useEffect(() => {
    mountedRef.current = true;
    return () => {
      mountedRef.current = false;
      if (statusTimerRef.current !== null) {
        clearTimeout(statusTimerRef.current);
      }
    };
  }, []);

  const showTransientStatus = useCallback((status: DevToolsExportStatus) => {
    if (statusTimerRef.current !== null) {
      clearTimeout(statusTimerRef.current);
    }
    setExportStatus(status);
    statusTimerRef.current = setTimeout(() => {
      if (mountedRef.current) {
        setExportStatus(null);
      }
      statusTimerRef.current = null;
    }, 4800);
  }, []);

  const refreshConsole = useCallback(
    async (targetHandId: string) => {
      setLoadingConsole(true);
      setFetchError(null);
      try {
        const res = await onGetConsoleLogs(targetHandId, { limit: 200 });
        if (!mountedRef.current || activeHandIdRef.current !== targetHandId) {
          return;
        }
        setConsoleEntries(res.entries);
        setConsoleTotal(res.total_captured);
      } catch (err: unknown) {
        if (!mountedRef.current || activeHandIdRef.current !== targetHandId) {
          return;
        }
        setFetchError(err instanceof Error ? err.message : 'Failed to load console logs');
      } finally {
        if (mountedRef.current && activeHandIdRef.current === targetHandId) {
          setLoadingConsole(false);
        }
      }
    },
    [onGetConsoleLogs]
  );

  const refreshNetwork = useCallback(
    async (targetHandId: string) => {
      setLoadingNetwork(true);
      setFetchError(null);
      try {
        const res = await onGetNetworkLogs(targetHandId, { limit: 200 });
        if (!mountedRef.current || activeHandIdRef.current !== targetHandId) {
          return;
        }
        setNetworkEntries(res.entries);
        setNetworkTotal(res.total_captured);
      } catch (err: unknown) {
        if (!mountedRef.current || activeHandIdRef.current !== targetHandId) {
          return;
        }
        setFetchError(err instanceof Error ? err.message : 'Failed to load network logs');
      } finally {
        if (mountedRef.current && activeHandIdRef.current === targetHandId) {
          setLoadingNetwork(false);
        }
      }
    },
    [onGetNetworkLogs]
  );

  // Reset UI state only when switching hands; refresh logs whenever handId or connectionMode changes.
  useEffect(() => {
    const handChanged = lastHandIdRef.current !== handId;
    lastHandIdRef.current = handId;

    if (handChanged) {
      setOpen(initialOpen);
      setActiveTab(initialTab);
      setConsoleFilter('all');
      setNetworkFilter('all');
      setNetworkSearch('');
      setExportStatus(null);
      setFetchError(null);
      setConsoleEntries(initialConsoleEntries ?? []);
      setConsoleTotal(initialConsoleEntries?.length ?? 0);
      setNetworkEntries(initialNetworkEntries ?? []);
      setNetworkTotal(initialNetworkEntries?.length ?? 0);
    }

    if (!handChanged || !initialConsoleEntries) {
      void refreshConsole(handId);
    }
    const shouldRefreshNetwork = handChanged
      ? initialOpen && !initialNetworkEntries
      : openRef.current;
    if (shouldRefreshNetwork) {
      void refreshNetwork(handId);
    }
    // Intentionally keyed on handId + connectionMode so switching hands or reconnecting refreshes live telemetry.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [handId, connectionMode]);

  const handleToggleOpen = () => {
    const nextOpen = !open;
    setOpen(nextOpen);
    if (nextOpen) {
      void refreshConsole(handId);
      void refreshNetwork(handId);
    }
  };

  const handleClearConsole = async () => {
    setLoadingConsole(true);
    setFetchError(null);
    try {
      await onGetConsoleLogs(handId, { clear: true });
      if (!mountedRef.current || activeHandIdRef.current !== handId) {
        return;
      }
      setConsoleEntries([]);
      setConsoleTotal(0);
      onTelemetry?.(`devtools.console cleared (${handId})`);
    } catch (err: unknown) {
      if (!mountedRef.current || activeHandIdRef.current !== handId) {
        return;
      }
      setFetchError(err instanceof Error ? err.message : 'Failed to clear console logs');
    } finally {
      if (mountedRef.current && activeHandIdRef.current === handId) {
        setLoadingConsole(false);
      }
    }
  };

  const handleClearNetwork = async () => {
    setLoadingNetwork(true);
    setFetchError(null);
    try {
      await onGetNetworkLogs(handId, { clear: true });
      if (!mountedRef.current || activeHandIdRef.current !== handId) {
        return;
      }
      setNetworkEntries([]);
      setNetworkTotal(0);
      onTelemetry?.(`devtools.network cleared (${handId})`);
    } catch (err: unknown) {
      if (!mountedRef.current || activeHandIdRef.current !== handId) {
        return;
      }
      setFetchError(err instanceof Error ? err.message : 'Failed to clear network logs');
    } finally {
      if (mountedRef.current && activeHandIdRef.current === handId) {
        setLoadingNetwork(false);
      }
    }
  };

  const handleExportScreenshot = async () => {
    if (exportingScreenshot) {
      return;
    }
    setExportingScreenshot(true);
    try {
      const outcome = await executeScreenshotExport(handId, onCaptureScreenshot);
      if (!mountedRef.current || activeHandIdRef.current !== handId) {
        return;
      }
      showTransientStatus(outcome.status);
      onTelemetry?.(outcome.telemetry);
    } finally {
      if (mountedRef.current && activeHandIdRef.current === handId) {
        setExportingScreenshot(false);
      }
    }
  };

  const handleExportPdf = async () => {
    if (exportingPdf) {
      return;
    }
    setExportingPdf(true);
    try {
      const outcome = await executePdfExport(handId, onCapturePdf);
      if (!mountedRef.current || activeHandIdRef.current !== handId) {
        return;
      }
      showTransientStatus(outcome.status);
      onTelemetry?.(outcome.telemetry);
    } finally {
      if (mountedRef.current && activeHandIdRef.current === handId) {
        setExportingPdf(false);
      }
    }
  };

  const errorCount = useMemo(() => countConsoleErrors(consoleEntries), [consoleEntries]);
  const warnCount = useMemo(() => countConsoleWarnings(consoleEntries), [consoleEntries]);
  const networkErrorCount = useMemo(() => countNetworkErrors(networkEntries), [networkEntries]);

  const visibleConsoleEntries = useMemo(
    () => filterConsoleEntries(consoleEntries, consoleFilter),
    [consoleEntries, consoleFilter]
  );

  const visibleNetworkEntries = useMemo(
    () => filterNetworkEntries(networkEntries, networkFilter, networkSearch),
    [networkEntries, networkFilter, networkSearch]
  );

  return (
    <section
      className={`devtools-strip ${open ? 'devtools-strip--open' : ''}`}
      aria-label="Live DevTools and Export controls"
    >
      <div className="devtools-toolbar">
        <div className="devtools-toolbar-left">
          <button
            type="button"
            className={`devtools-toggle-btn ${open ? 'devtools-toggle-btn--open' : ''}`}
            aria-expanded={open}
            aria-controls="takeover-devtools-drawer"
            onClick={handleToggleOpen}
          >
            <span className="devtools-toggle-chevron" aria-hidden="true">
              {open ? '▾' : '▸'}
            </span>
            <span>DevTools &amp; Export</span>
            {errorCount > 0 && (
              <span
                className="devtools-error-badge"
                title={`${errorCount} console ${errorCount === 1 ? 'error' : 'errors'} captured`}
                aria-label={`${errorCount} console ${errorCount === 1 ? 'error' : 'errors'}`}
              >
                {errorCount} {errorCount === 1 ? 'err' : 'errs'}
              </span>
            )}
          </button>

          {open && (
            <div className="devtools-tabs" role="tablist" aria-label="DevTools inspector tabs">
              <button
                type="button"
                role="tab"
                id="devtools-tab-console"
                aria-selected={activeTab === 'console'}
                aria-controls="devtools-panel-console"
                className={`devtools-tab-btn ${activeTab === 'console' ? 'devtools-tab-btn--active' : ''}`}
                onClick={() => setActiveTab('console')}
              >
                <span>Console</span>
                <span className="devtools-tab-count">{consoleTotal}</span>
              </button>
              <button
                type="button"
                role="tab"
                id="devtools-tab-network"
                aria-selected={activeTab === 'network'}
                aria-controls="devtools-panel-network"
                className={`devtools-tab-btn ${activeTab === 'network' ? 'devtools-tab-btn--active' : ''}`}
                onClick={() => {
                  setActiveTab('network');
                  if (networkEntries.length === 0 && !loadingNetwork) {
                    void refreshNetwork(handId);
                  }
                }}
              >
                <span>Network</span>
                <span className="devtools-tab-count">{networkTotal}</span>
                {networkErrorCount > 0 && (
                  <span className="devtools-tab-err-dot" title={`${networkErrorCount} failed or 4xx/5xx`}>
                    {networkErrorCount}
                  </span>
                )}
              </button>
            </div>
          )}
        </div>

        <div className="devtools-toolbar-right">
          {exportStatus && (
            <span
              role="status"
              aria-live="polite"
              title={exportStatus.detail ?? exportStatus.message}
              className={`devtools-export-status ${
                exportStatus.kind === 'error'
                  ? 'devtools-export-status--error'
                  : 'devtools-export-status--ok'
              }`}
            >
              {exportStatus.message}
            </span>
          )}

          <button
            type="button"
            className="btn btn--xs devtools-export-btn"
            disabled={exportingScreenshot}
            title={`Capture PNG screenshot (sahasra-${sanitizeDownloadHandSegment(handId)}-screenshot.png)`}
            onClick={() => {
              void handleExportScreenshot();
            }}
          >
            {exportingScreenshot ? 'Capturing…' : 'Screenshot PNG'}
          </button>

          <button
            type="button"
            className="btn btn--xs devtools-export-btn"
            disabled={exportingPdf}
            title={`Export page as PDF (sahasra-${sanitizeDownloadHandSegment(handId)}.pdf)`}
            onClick={() => {
              void handleExportPdf();
            }}
          >
            {exportingPdf ? 'Exporting…' : 'Export PDF'}
          </button>
        </div>
      </div>

      {open && (
        <div id="takeover-devtools-drawer" className="devtools-drawer">
          {activeTab === 'console' ? (
            <div
              id="devtools-panel-console"
              role="tabpanel"
              aria-labelledby="devtools-tab-console"
              className="devtools-tabpanel"
            >
              <div className="devtools-controls-row">
                <div
                  className="devtools-filter-group"
                  role="group"
                  aria-label="Console level filter"
                >
                  <button
                    type="button"
                    className={`devtools-filter-btn ${consoleFilter === 'all' ? 'devtools-filter-btn--active' : ''}`}
                    aria-pressed={consoleFilter === 'all'}
                    onClick={() => setConsoleFilter('all')}
                  >
                    All ({consoleEntries.length})
                  </button>
                  <button
                    type="button"
                    className={`devtools-filter-btn devtools-filter-btn--error ${consoleFilter === 'error' ? 'devtools-filter-btn--active' : ''}`}
                    aria-pressed={consoleFilter === 'error'}
                    onClick={() => setConsoleFilter('error')}
                  >
                    Errors ({errorCount})
                  </button>
                  <button
                    type="button"
                    className={`devtools-filter-btn devtools-filter-btn--warn ${consoleFilter === 'warn' ? 'devtools-filter-btn--active' : ''}`}
                    aria-pressed={consoleFilter === 'warn'}
                    onClick={() => setConsoleFilter('warn')}
                  >
                    Warn ({warnCount})
                  </button>
                </div>

                <div className="devtools-controls-actions">
                  <button
                    type="button"
                    className="btn btn--xs devtools-action-btn"
                    disabled={loadingConsole}
                    onClick={() => {
                      void refreshConsole(handId);
                    }}
                  >
                    {loadingConsole ? 'Refreshing…' : 'Refresh'}
                  </button>
                  <button
                    type="button"
                    className="btn btn--xs devtools-action-btn"
                    disabled={loadingConsole}
                    onClick={() => {
                      void handleClearConsole();
                    }}
                  >
                    Clear
                  </button>
                </div>
              </div>

              {fetchError && (
                <div className="devtools-inline-error" role="alert">
                  {fetchError}
                </div>
              )}

              <div className="devtools-log-list" role="log" aria-live="polite">
                {visibleConsoleEntries.length === 0 ? (
                  <div className="devtools-empty">
                    {loadingConsole
                      ? 'Loading console logs…'
                      : consoleEntries.length === 0
                        ? 'No console messages captured on this hand.'
                        : 'No console messages match the selected level filter.'}
                  </div>
                ) : (
                  visibleConsoleEntries.map((entry, idx) => {
                    const levelTag = normalizeConsoleLevelTag(entry.level);
                    const location = formatConsoleEntryLocation(entry);
                    return (
                      <div
                        key={`${entry.timestamp_ms}-${levelTag}-${idx}`}
                        className={`devtools-log-row devtools-log-row--${levelTag}`}
                      >
                        <span className={`devtools-level-badge devtools-level-badge--${levelTag}`}>
                          [{entry.level.toUpperCase()}]
                        </span>
                        <span className="devtools-log-text" title={entry.text}>
                          {entry.text}
                        </span>
                        {location && (
                          <span className="devtools-log-loc" title={location}>
                            ({location})
                          </span>
                        )}
                      </div>
                    );
                  })
                )}
              </div>
            </div>
          ) : (
            <div
              id="devtools-panel-network"
              role="tabpanel"
              aria-labelledby="devtools-tab-network"
              className="devtools-tabpanel"
            >
              <div className="devtools-controls-row">
                <div
                  className="devtools-filter-group"
                  role="group"
                  aria-label="Network status filter"
                >
                  <button
                    type="button"
                    className={`devtools-filter-btn ${networkFilter === 'all' ? 'devtools-filter-btn--active' : ''}`}
                    aria-pressed={networkFilter === 'all'}
                    onClick={() => setNetworkFilter('all')}
                  >
                    All ({networkEntries.length})
                  </button>
                  <button
                    type="button"
                    className={`devtools-filter-btn devtools-filter-btn--error ${networkFilter === 'failed' ? 'devtools-filter-btn--active' : ''}`}
                    aria-pressed={networkFilter === 'failed'}
                    onClick={() => setNetworkFilter('failed')}
                  >
                    4xx/5xx &amp; Failed ({networkErrorCount})
                  </button>
                </div>

                <div className="devtools-search-wrap">
                  <input
                    type="text"
                    className="devtools-search-input"
                    value={networkSearch}
                    onChange={(event) => setNetworkSearch(event.target.value)}
                    placeholder="Filter URL…"
                    aria-label="Filter network requests by URL"
                  />
                  {networkSearch && (
                    <button
                      type="button"
                      className="devtools-search-clear"
                      aria-label="Clear URL filter"
                      onClick={() => setNetworkSearch('')}
                    >
                      ×
                    </button>
                  )}
                </div>

                <div className="devtools-controls-actions">
                  <button
                    type="button"
                    className="btn btn--xs devtools-action-btn"
                    disabled={loadingNetwork}
                    onClick={() => {
                      void refreshNetwork(handId);
                    }}
                  >
                    {loadingNetwork ? 'Refreshing…' : 'Refresh'}
                  </button>
                  <button
                    type="button"
                    className="btn btn--xs devtools-action-btn"
                    disabled={loadingNetwork}
                    onClick={() => {
                      void handleClearNetwork();
                    }}
                  >
                    Clear
                  </button>
                </div>
              </div>

              {fetchError && (
                <div className="devtools-inline-error" role="alert">
                  {fetchError}
                </div>
              )}

              <div className="devtools-log-list" role="log" aria-live="polite">
                {visibleNetworkEntries.length === 0 ? (
                  <div className="devtools-empty">
                    {loadingNetwork
                      ? 'Loading network activity…'
                      : networkEntries.length === 0
                        ? 'No network requests captured on this hand.'
                        : 'No network requests match the active filters.'}
                  </div>
                ) : (
                  visibleNetworkEntries.map((entry, idx) => {
                    const tone = networkStatusTone(entry);
                    const statusText =
                      typeof entry.status === 'number'
                        ? String(entry.status)
                        : entry.failed
                          ? 'ERR'
                          : '—';
                    return (
                      <div
                        key={`${entry.request_id}-${idx}`}
                        className={`devtools-net-row devtools-net-row--${tone}`}
                      >
                        <span className="devtools-net-method">{entry.method.toUpperCase()}</span>
                        <span className={`devtools-net-status devtools-net-status--${tone}`}>
                          {statusText}
                        </span>
                        <span className="devtools-net-url" title={entry.url}>
                          {entry.url}
                        </span>
                        {entry.error_text && (
                          <span className="devtools-net-err" title={entry.error_text}>
                            {entry.error_text}
                          </span>
                        )}
                        {typeof entry.duration_ms === 'number' && (
                          <span className="devtools-net-duration">({entry.duration_ms}ms)</span>
                        )}
                      </div>
                    );
                  })
                )}
              </div>
            </div>
          )}
        </div>
      )}
    </section>
  );
}
