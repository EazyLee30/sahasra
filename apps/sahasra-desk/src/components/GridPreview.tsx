import { useEffect, useState, useSyncExternalStore } from 'react';
import type {
  HandSummary,
  ScreencastSubscribeOptions,
  ScreencastWireFrameDto,
} from '../types/control-plane';

export const GRID_PREVIEW_LIMIT = 6;
export type PreviewSubscription = (
  handId: string,
  options: ScreencastSubscribeOptions,
  frame: (value: ScreencastWireFrameDto) => void,
  error: (message: string) => void,
) => () => void;

export function previewSlots(hands: readonly HandSummary[]): Map<string, number> {
  const slots = new Map<string, number>();
  for (const [index, hand] of hands.entries()) {
    if (!hand.hand_id.trim() || slots.has(hand.hand_id)) continue;
    if (hand.kind !== 'browser' || hand.engine_mode !== 'full' || hand.state !== 'Running') continue;
    if (hand.engine && hand.engine !== 'chromium') continue;
    slots.set(hand.hand_id, index);
    if (slots.size === GRID_PREVIEW_LIMIT) break;
  }
  return slots;
}

function subscribeVisibility(notify: () => void) {
  document.addEventListener('visibilitychange', notify);
  return () => document.removeEventListener('visibilitychange', notify);
}

export function useVisibleWindow(): boolean {
  return useSyncExternalStore(subscribeVisibility, () => !document.hidden, () => false);
}

interface PreviewFrame {
  src: string;
  source: 'ws' | 'screenshot';
}

// A stream may invoke either callback before returning its disposer. Never let
// a late callback replace a different Hand's preview or restart a closed feed.
export function connectPreview(
  handId: string,
  subscribe: PreviewSubscription,
  publish: (frame: PreviewFrame | null) => void,
): () => void {
  let active = true;
  let stop: (() => void) | undefined;
  let timeout: ReturnType<typeof globalThis.setTimeout>;
  const close = () => {
    if (!active) return;
    active = false;
    globalThis.clearTimeout(timeout);
    stop?.();
  };
  const failed = () => {
    if (!active) return;
    close();
    publish(null);
  };
  const refreshTimeout = () => {
    globalThis.clearTimeout(timeout);
    timeout = globalThis.setTimeout(failed, 8000);
  };
  refreshTimeout();
  try {
    stop = subscribe(
      handId,
      { fps: 2, quality: 50, max_width: 640, max_height: 360, profile: 'grid' },
      frame => {
        if (!active || frame.hand_id !== handId) return;
        if ((frame.source !== 'ws' && frame.source !== 'screenshot') ||
            !['jpeg', 'png', 'webp'].includes(frame.format) || !frame.data_base64) {
          failed();
          return;
        }
        refreshTimeout();
        publish({ src: `data:image/${frame.format};base64,${frame.data_base64}`, source: frame.source });
      },
      failed,
    );
    if (!active) stop();
  } catch {
    failed();
  }
  return close;
}

export function GridPreview({ hand, subscribe }: { hand: HandSummary; subscribe: PreviewSubscription }) {
  const [frame, setFrame] = useState<PreviewFrame | null>();
  const failed = frame === null;
  useEffect(() => {
    if (!failed) return connectPreview(hand.hand_id, subscribe, setFrame);
  }, [hand.hand_id, subscribe, failed]);

  if (!frame) {
    return (
      <div className="hand-live-summary">
        <strong>{hand.title}</strong>
        {failed ? (
          <button type="button" className="btn" onClick={event => {
            event.stopPropagation();
            setFrame(undefined);
          }}>
            Preview unavailable · Retry
          </button>
        ) : <span>Waiting for preview…</span>}
      </div>
    );
  }

  return (
    <div className="hand-preview" data-hand-id={hand.hand_id} data-source={frame.source}>
      <img src={frame.src} alt={`Preview of ${hand.name} · ${hand.title}`} draggable={false}
        onError={() => setFrame(null)} />
      <span>{frame.source === 'ws' ? 'Live' : 'Screenshot'}</span>
    </div>
  );
}
