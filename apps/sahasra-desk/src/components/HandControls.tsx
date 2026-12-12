import { useEffect, useRef, useState, type FormEvent, type ReactNode } from 'react';
import { DevToolsInspectorPanel } from './DevToolsInspectorPanel';
import type { DaemonControlClient } from '../lib/daemon-client';
import type {
  ConnectionMode,
  CreateHandRequestDto,
  HandNavigationRequest,
  HandPageDetails,
  HandSnapshot,
  HandSummary,
  ScreenshotResponse,
} from '../types/control-plane';

interface ModalProps {
  busy: boolean;
  error: string | null;
  onDismiss: () => void;
}

function HandDialog({ title, busy, error, onDismiss, children }: ModalProps & {
  title: string;
  children: ReactNode;
}) {
  const ref = useRef<HTMLDialogElement>(null);
  useEffect(() => {
    const dialog = ref.current;
    dialog?.showModal();
    return () => dialog?.close();
  }, []);

  return (
    <dialog ref={ref} className="hand-dialog" aria-labelledby="hand-dialog-title"
      onCancel={(event) => { event.preventDefault(); if (!busy) onDismiss(); }}>
      <header className="hand-dialog-header">
        <h2 id="hand-dialog-title">{title}</h2>
        <button type="button" className="btn btn--xs" disabled={busy} onClick={onDismiss}>Dismiss</button>
      </header>
      {error && <p className="hand-operation-error" role="alert">{error}</p>}
      {children}
    </dialog>
  );
}

export function NewHandModal({ onCreate, ...modal }: ModalProps & {
  onCreate: (request: CreateHandRequestDto) => Promise<void>;
}) {
  const submit = (event: FormEvent<HTMLFormElement>) => {
    event.preventDefault();
    const fields = new FormData(event.currentTarget);
    const name = String(fields.get('name')).trim();
    if (!name) return;
    void onCreate({
      name,
      enclave: String(fields.get('enclave')).trim() || 'default',
      url: String(fields.get('url')).trim() || undefined,
    });
  };

  return (
    <HandDialog title="New Browser Hand" {...modal}>
      <form className="hand-dialog-form" onSubmit={submit}>
        <label>Name<input className="compact-input" name="name" required autoFocus /></label>
        <label>Enclave<input className="compact-input" name="enclave" defaultValue="default" /></label>
        <label>Start URL<input className="compact-input" name="url" type="url" placeholder="about:blank" /></label>
        <button type="submit" className="btn btn--jade" disabled={modal.busy}>
          {modal.busy ? 'Creating…' : 'Create Hand'}
        </button>
      </form>
    </HandDialog>
  );
}

export function HandDetailsModal({
  hand, connectionMode, daemonClient, busy, error, onDismiss, onNavigate, onSnapshot, onPreview, onCloseHand,
}: ModalProps & {
  hand: HandSummary;
  connectionMode: ConnectionMode;
  daemonClient: DaemonControlClient;
  onNavigate: (hand: HandSummary, request: HandNavigationRequest) => Promise<HandPageDetails | undefined>;
  onSnapshot: (hand: HandSummary) => Promise<HandSnapshot | undefined>;
  onPreview: (handId: string) => Promise<ScreenshotResponse | undefined>;
  onCloseHand: (handId: string) => Promise<void>;
}) {
  const [address, setAddress] = useState<string | null>(null);
  const [snapshot, setSnapshot] = useState<HandSnapshot | null>(null);
  const [preview, setPreview] = useState<{ url: string; src: string } | null>(null);
  const [confirmClose, setConfirmClose] = useState(false);
  const demo = connectionMode === 'demo-simulation';
  const activeBrowser = hand.kind === 'browser' && (hand.state === 'Running' || hand.state === 'Paused');
  const canNavigate = activeBrowser && hand.state === 'Running';
  const currentSnapshot = snapshot?.url === hand.url && snapshot.snapshot_rev === hand.snapshot_rev
    ? snapshot : null;

  const navigate = async (request: HandNavigationRequest) => {
    const page = await onNavigate(hand, request);
    if (page) {
      setAddress(null);
      setSnapshot(null);
      setPreview(null);
    }
  };

  return (
    <HandDialog title={`${hand.name} · ${hand.hand_id}`} busy={busy} error={error} onDismiss={onDismiss}>
      <p className="hand-details-meta">
        {hand.state} · {hand.enclave} · {hand.engine_mode} · {hand.rss_mb} MB · rev {hand.snapshot_rev}
        {hand.chromium_pid ? ` · PID ${hand.chromium_pid}` : ''}
      </p>
      {hand.kind === 'browser' && (
        <form className="hand-navigation" onSubmit={(event) => {
          event.preventDefault();
          const url = (address ?? hand.url).trim();
          if (url) void navigate({ action: 'goto', url });
        }}>
          {!demo && (['back', 'forward', 'reload'] as const).map((action) => (
            <button key={action} type="button" className="btn btn--xs"
              disabled={busy || !canNavigate} onClick={() => void navigate({ action })}>
              {action === 'back' ? 'Back' : action === 'forward' ? 'Forward' : 'Reload'}
            </button>
          ))}
          <input type="url" className="compact-input" aria-label="Page URL" required autoFocus
            value={address ?? hand.url} disabled={busy || !canNavigate}
            onChange={(event) => setAddress(event.target.value)} />
          <button type="submit" className="btn btn--jade btn--xs" disabled={busy || !canNavigate}>Go</button>
        </form>
      )}
      <p className="hand-details-meta">{hand.title}</p>
      {activeBrowser && (
        <>
          <div className="card-actions">
            <button type="button" className="btn btn--xs" disabled={busy}
              onClick={async () => {
                const shot = await onPreview(hand.hand_id);
                if (shot) setPreview({ url: hand.url, src: `data:${shot.mime_type};base64,${shot.data_b64}` });
              }}>
              Capture page preview
            </button>
            <button type="button" className="btn btn--xs" disabled={busy || !canNavigate}
              onClick={async () => { const next = await onSnapshot(hand); if (next) setSnapshot(next); }}>
              Capture accessibility snapshot
            </button>
          </div>
          {hand.state === 'Paused' && <p className="hand-details-meta">Resume the Hand to navigate or capture an accessibility snapshot.</p>}
          {preview?.url === hand.url && (
            <img className="hand-page-preview" src={preview.src} alt={`Captured page for ${hand.name}`} />
          )}
          {currentSnapshot && (
            <pre className="hand-snapshot" aria-label="Accessibility snapshot">{currentSnapshot.text}</pre>
          )}
          <DevToolsInspectorPanel
            handId={hand.hand_id}
            connectionMode={connectionMode}
            onGetConsoleLogs={(id, query) => daemonClient.getConsoleLogs(id, query)}
            onGetNetworkLogs={(id, query) => daemonClient.getNetworkLogs(id, query)}
            onCaptureScreenshot={(id, request) => daemonClient.captureScreenshot(id, request)}
            onCapturePdf={(id, request) => daemonClient.capturePdf(id, request)}
          />
        </>
      )}
      <div className="card-actions hand-dialog-actions">
        {confirmClose && <span>End this Hand’s browser session?</span>}
        {confirmClose && (
          <button type="button" className="btn btn--xs" disabled={busy} onClick={() => setConfirmClose(false)}>Cancel</button>
        )}
        <button type="button" className="btn btn--danger btn--xs" disabled={busy || hand.state === 'Closed'}
          onClick={() => confirmClose ? void onCloseHand(hand.hand_id) : setConfirmClose(true)}>
          {confirmClose ? 'Confirm Close Hand' : 'Close Hand'}
        </button>
      </div>
    </HandDialog>
  );
}
