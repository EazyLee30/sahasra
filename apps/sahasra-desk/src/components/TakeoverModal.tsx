import {
  useCallback,
  useEffect,
  useRef,
  useState,
  type FormEvent,
  type KeyboardEvent,
  type MouseEvent,
} from 'react';
import { createDaemonClient, type DaemonControlClient } from '../lib/daemon-client';
import type {
  ConnectionMode,
  ConsoleLogResponse,
  ConsoleQuery,
  CursorColorToken,
  EnclavePolicy,
  HandSummary,
  HumanInputRequestDto,
  HumanInputResponseDto,
  NetworkLogResponse,
  NetworkQuery,
  PdfExportRequest,
  PdfExportResponse,
  ScreencastQualityPreset,
  ScreencastSubscribeOptions,
  ScreencastWireFrameDto,
  ScreenshotRequest,
  ScreenshotResponse,
} from '../types/control-plane';
import { DevToolsInspectorPanel } from './DevToolsInspectorPanel';

export interface TakeoverModalProps {
  hand: HandSummary | null;
  connectionMode: ConnectionMode;
  error?: string | null;
  busy?: boolean;
  onResume: (handId: string, humanNote: string, refreshSnapshot: boolean) => void | Promise<void>;
  onDismiss: () => void;
  onSendInputEvent?: (handId: string, summary: string) => void;
  subscribeScreencast?: (
    handId: string,
    opts: ScreencastSubscribeOptions,
    onFrame: (frame: ScreencastWireFrameDto) => void,
    onError?: (message: string) => void
  ) => () => void;
  onSendHandInput?: (
    handId: string,
    input: HumanInputRequestDto
  ) => Promise<HumanInputResponseDto>;
  daemonClient?: DaemonControlClient;
  onGetConsoleLogs?: (handId: string, query?: ConsoleQuery) => Promise<ConsoleLogResponse>;
  onGetNetworkLogs?: (handId: string, query?: NetworkQuery) => Promise<NetworkLogResponse>;
  onCaptureScreenshot?: (handId: string, req?: ScreenshotRequest) => Promise<ScreenshotResponse>;
  onCapturePdf?: (handId: string, req?: PdfExportRequest) => Promise<PdfExportResponse>;
}

interface StageClickBurst {
  id: number;
  xPct: number;
  yPct: number;
}

interface MappedStagePoint {
  x: number;
  y: number;
  xPct: number;
  yPct: number;
}

const DEFAULT_FRAME_WIDTH = 1280;
const DEFAULT_FRAME_HEIGHT = 720;
const MOUSE_MOVE_THROTTLE_MS = 60;
const WHEEL_THROTTLE_MS = 50;

const QUALITY_PRESETS: Record<
  ScreencastQualityPreset,
  { label: string; fps: number; quality: number }
> = {
  low: { label: 'Low', fps: 8, quality: 50 },
  balanced: { label: 'Balanced', fps: 16, quality: 70 },
  high: { label: 'High', fps: 24, quality: 85 },
};

const QUALITY_PRESET_ORDER: readonly ScreencastQualityPreset[] = ['low', 'balanced', 'high'];

const BARE_MODIFIER_KEYS = new Set([
  'Shift',
  'Control',
  'Alt',
  'Meta',
  'CapsLock',
  'Dead',
  'Process',
]);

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

function engineBadgeLabel(mode: HandSummary['engine_mode']): string {
  switch (mode) {
    case 'full':
      return 'FULL';
    case 'eco':
      return 'ECO';
    case 'cli':
      return 'CLI';
  }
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

type FrameRect = Pick<DOMRect, 'left' | 'top' | 'width' | 'height'>;

export function mapClientPointToFrame(
  clientX: number,
  clientY: number,
  stageRect: FrameRect,
  mediaRect: FrameRect,
  frameWidth: number,
  frameHeight: number,
  frameAspect = frameWidth / frameHeight,
): MappedStagePoint | null {
  const targetRect = mediaRect;
  if (
    stageRect.width <= 0 ||
    stageRect.height <= 0 ||
    targetRect.width <= 0 ||
    targetRect.height <= 0 ||
    frameWidth <= 0 ||
    frameHeight <= 0 ||
    !(frameAspect > 0 && Number.isFinite(frameAspect))
  ) {
    return null;
  }

  const containerAspect = targetRect.width / targetRect.height;

  let contentWidth = targetRect.width;
  let contentHeight = targetRect.height;
  let offsetX = 0;
  let offsetY = 0;

  if (containerAspect > frameAspect) {
    contentHeight = targetRect.height;
    contentWidth = contentHeight * frameAspect;
    offsetX = (targetRect.width - contentWidth) / 2;
  } else if (containerAspect < frameAspect) {
    contentWidth = targetRect.width;
    contentHeight = contentWidth / frameAspect;
    offsetY = (targetRect.height - contentHeight) / 2;
  }

  const contentLeft = targetRect.left + offsetX;
  const contentTop = targetRect.top + offsetY;
  const relX = (clientX - contentLeft) / contentWidth;
  const relY = (clientY - contentTop) / contentHeight;
  if (!(relX >= 0 && relX < 1 && relY >= 0 && relY < 1)) return null;

  const x = Math.min(frameWidth - 1, Math.round(relX * frameWidth));
  const y = Math.min(frameHeight - 1, Math.round(relY * frameHeight));
  const xPct = ((clientX - stageRect.left) / stageRect.width) * 100;
  const yPct = ((clientY - stageRect.top) / stageRect.height) * 100;

  return { x, y, xPct, yPct };
}

function mapStagePoint(
  clientX: number, clientY: number, stage: HTMLElement, image: HTMLImageElement | null,
  frameWidth: number, frameHeight: number,
): MappedStagePoint | null {
  if (!image?.naturalWidth || !image.naturalHeight) return null;
  return mapClientPointToFrame(
    clientX, clientY, stage.getBoundingClientRect(), image.getBoundingClientRect(),
    frameWidth, frameHeight, image.naturalWidth / image.naturalHeight,
  );
}

function extractModifierBits(event: {
  altKey: boolean;
  ctrlKey: boolean;
  metaKey: boolean;
  shiftKey: boolean;
}): number {
  let mask = 0;
  if (event.altKey) {
    mask |= 1;
  }
  if (event.ctrlKey) {
    mask |= 2;
  }
  if (event.metaKey) {
    mask |= 4;
  }
  if (event.shiftKey) {
    mask |= 8;
  }
  return mask;
}

function mouseButtonFromEvent(buttonCode: number): 'left' | 'middle' | 'right' | 'none' {
  switch (buttonCode) {
    case 0:
      return 'left';
    case 1:
      return 'middle';
    case 2:
      return 'right';
    default:
      return 'none';
  }
}

type StageButton = ReturnType<typeof mouseButtonFromEvent>;

// A drag may enter the stage after starting elsewhere. Forward a held
// button only if this viewport also saw its original press.
export function heldStageButton(pressed: ReadonlySet<StageButton>, buttons: number): StageButton {
  if ((buttons & 1) && pressed.has('left')) return 'left';
  if ((buttons & 2) && pressed.has('right')) return 'right';
  if ((buttons & 4) && pressed.has('middle')) return 'middle';
  return 'none';
}

function formatKeyTelemetry(event: KeyboardEvent<HTMLDivElement>): string {
  const parts: string[] = [];
  if (event.ctrlKey) {
    parts.push('Ctrl');
  }
  if (event.metaKey) {
    parts.push('Meta');
  }
  if (event.altKey) {
    parts.push('Alt');
  }
  if (event.shiftKey && event.key.length > 1) {
    parts.push('Shift');
  }
  parts.push(event.key === ' ' ? 'Space' : event.key);
  return parts.join('+');
}

function TakeoverVirtualCursor({
  xPct,
  yPct,
  colorToken,
  label,
}: {
  xPct: number;
  yPct: number;
  colorToken: CursorColorToken;
  label: string;
}) {
  return (
    <div
      className={`virtual-cursor cursor-color--${colorToken}`}
      style={{
        left: `${Math.max(1, Math.min(98, xPct))}%`,
        top: `${Math.max(1, Math.min(97, yPct))}%`,
      }}
      aria-hidden="true"
    >
      <span className="virtual-cursor-ripple" />
      <svg className="virtual-cursor-arrow" viewBox="0 0 14 16" fill="none">
        <path d="M1 1l4 13 3-4.5 5-1.5L1 1Z" fill="currentColor" />
      </svg>
      <span className="virtual-cursor-tag">{label}</span>
    </div>
  );
}

export function TakeoverModal({
  hand,
  connectionMode,
  error,
  busy = false,
  onResume,
  onDismiss,
  onSendInputEvent,
  subscribeScreencast,
  onSendHandInput,
  daemonClient,
  onGetConsoleLogs,
  onGetNetworkLogs,
  onCaptureScreenshot,
  onCapturePdf,
}: TakeoverModalProps) {
  const [humanNote, setHumanNote] = useState('');
  const [refreshSnapshot, setRefreshSnapshot] = useState(true);
  const [humanCursor, setHumanCursor] = useState({ xPct: 54, yPct: 56 });
  const [bursts, setBursts] = useState<StageClickBurst[]>([]);
  const [inputLog, setInputLog] = useState<string[]>([]);
  const [copyFeedback, setCopyFeedback] = useState<'idle' | 'copied' | 'error'>('idle');
  const [resuming, setResuming] = useState(false);

  const [qualityPreset, setQualityPreset] = useState<ScreencastQualityPreset>('balanced');
  const [streamError, setStreamError] = useState<string | null>(null);
  const [inputError, setInputError] = useState<string | null>(null);
  const [latestFrame, setLatestFrame] = useState<ScreencastWireFrameDto | null>(null);
  const [lastRttMs, setLastRttMs] = useState<number | null>(null);
  const [lastDispatchedTo, setLastDispatchedTo] = useState<
    HumanInputResponseDto['dispatched_to'] | null
  >(null);
  const [viewportFocused, setViewportFocused] = useState(false);

  const mountedRef = useRef(true);
  const copyTimerRef = useRef<ReturnType<typeof setTimeout> | null>(null);
  const viewportRef = useRef<HTMLDivElement | null>(null);
  const frameImgRef = useRef<HTMLImageElement | null>(null);
  const lastMoveSentAtRef = useRef(0);
  const lastWheelSentAtRef = useRef(0);
  const fallbackClientRef = useRef<DaemonControlClient | null>(null);

  const resolveClient = useCallback((): DaemonControlClient => {
    if (daemonClient) {
      return daemonClient;
    }
    if (!fallbackClientRef.current) {
      fallbackClientRef.current = createDaemonClient();
    }
    return fallbackClientRef.current;
  }, [daemonClient]);

  const handleGetConsoleLogs = useCallback(
    (targetHandId: string, query?: ConsoleQuery): Promise<ConsoleLogResponse> => {
      if (onGetConsoleLogs) {
        return onGetConsoleLogs(targetHandId, query);
      }
      return resolveClient().getConsoleLogs(targetHandId, query);
    },
    [onGetConsoleLogs, resolveClient]
  );

  const handleGetNetworkLogs = useCallback(
    (targetHandId: string, query?: NetworkQuery): Promise<NetworkLogResponse> => {
      if (onGetNetworkLogs) {
        return onGetNetworkLogs(targetHandId, query);
      }
      return resolveClient().getNetworkLogs(targetHandId, query);
    },
    [onGetNetworkLogs, resolveClient]
  );

  const handleCaptureScreenshot = useCallback(
    (targetHandId: string, req?: ScreenshotRequest): Promise<ScreenshotResponse> => {
      if (onCaptureScreenshot) {
        return onCaptureScreenshot(targetHandId, req);
      }
      return resolveClient().captureScreenshot(targetHandId, req);
    },
    [onCaptureScreenshot, resolveClient]
  );

  const handleCapturePdf = useCallback(
    (targetHandId: string, req?: PdfExportRequest): Promise<PdfExportResponse> => {
      if (onCapturePdf) {
        return onCapturePdf(targetHandId, req);
      }
      return resolveClient().capturePdf(targetHandId, req);
    },
    [onCapturePdf, resolveClient]
  );

  const handId = hand?.hand_id ?? null;
  const takeoverToken = hand?.takeover_token;
  const demo = connectionMode === 'demo-simulation';
  const frameWidth =
    latestFrame && latestFrame.width > 0 ? latestFrame.width : DEFAULT_FRAME_WIDTH;
  const frameHeight =
    latestFrame && latestFrame.height > 0 ? latestFrame.height : DEFAULT_FRAME_HEIGHT;

  const handRef = useRef(hand);
  handRef.current = hand;
  const activeHandIdRef = useRef(handId);
  activeHandIdRef.current = handId;
  const canSendInputRef = useRef(false);
  canSendInputRef.current = !busy && (demo || latestFrame?.hand_id === handId);
  const inputQueueRef = useRef<Promise<void>>(Promise.resolve());
  const inputPendingRef = useRef(0);
  const frameDimensionsRef = useRef({ width: frameWidth, height: frameHeight });
  frameDimensionsRef.current = { width: frameWidth, height: frameHeight };

  useEffect(() => {
    mountedRef.current = true;
    return () => {
      mountedRef.current = false;
      if (copyTimerRef.current !== null) {
        clearTimeout(copyTimerRef.current);
      }
    };
  }, []);

  useEffect(() => {
    if (!handId) {
      setLatestFrame(null);
      setLastRttMs(null);
      setLastDispatchedTo(null);
      setViewportFocused(false);
      return;
    }

    setHumanNote('');
    setRefreshSnapshot(true);
    setHumanCursor({ xPct: 54, yPct: 56 });
    setBursts([]);
    setCopyFeedback('idle');
    setResuming(false);
    setLatestFrame(null);
    setLastRttMs(null);
    setLastDispatchedTo(null);
    setViewportFocused(false);
    lastMoveSentAtRef.current = 0;
    lastWheelSentAtRef.current = 0;
    setStreamError(null);
    setInputError(null);
    setInputLog([]);
  }, [handId]);

  useEffect(() => {
    if (handId) viewportRef.current?.focus();
  }, [handId]);

  useEffect(() => {
    const currentHand = handRef.current;
    if (!handId || !currentHand || !subscribeScreencast) {
      return;
    }

    const preset = QUALITY_PRESETS[qualityPreset];
    const handMeta: ScreencastSubscribeOptions['hand'] = {
      hand_id: currentHand.hand_id,
      name: currentHand.name,
      title: currentHand.title,
      url: currentHand.url,
      enclave: currentHand.enclave,
      policy: currentHand.policy,
      engine_mode: currentHand.engine_mode,
    };

    let active = true;
    const unsubscribe = subscribeScreencast(
      handId,
      {
        fps: preset.fps,
        quality: preset.quality,
        max_width: DEFAULT_FRAME_WIDTH,
        max_height: DEFAULT_FRAME_HEIGHT,
        profile: 'focus',
        hand: handMeta,
      },
      (frame) => {
        if (!active || !mountedRef.current || frame.hand_id !== handId) {
          return;
        }
        setStreamError(null);
        setLatestFrame(frame);
      },
      (message) => {
        if (!active) return;
        setLatestFrame(null);
        setStreamError(message);
      }
    );

    return () => {
      active = false;
      unsubscribe();
    };
  }, [handId, qualityPreset, connectionMode, subscribeScreencast]);

  const appendTelemetry = useCallback(
    (targetHandId: string, entry: string, emitLegacyCallback: boolean) => {
      setInputLog((prev) => [entry, ...prev].slice(0, 14));
      if (emitLegacyCallback) {
        onSendInputEvent?.(targetHandId, entry);
      }
    },
    [onSendInputEvent]
  );

  const dispatchHandInput = useCallback(
    (
      input: HumanInputRequestDto,
      telemetryLabel: string,
      options?: { logTelemetry?: boolean }
    ) => {
      const targetHandId = activeHandIdRef.current;
      if (!targetHandId || !canSendInputRef.current) {
        return;
      }

      const shouldLog = options?.logTelemetry !== false;

      if (!onSendHandInput) {
        if (shouldLog) {
          appendTelemetry(targetHandId, telemetryLabel, true);
        }
        return;
      }

      if (!shouldLog && input.kind === 'pointer' && input.event === 'move') {
        // Keep the first drag movement even while its press is in flight.
        const maxPending = input.button === 'none' ? 0 : 1;
        if (inputPendingRef.current > maxPending) return;
      }
      inputPendingRef.current++;
      inputQueueRef.current = inputQueueRef.current.then(async () => {
          if (!mountedRef.current || activeHandIdRef.current !== targetHandId || !canSendInputRef.current) return;
          const res = await onSendHandInput(targetHandId, input);
          if (!mountedRef.current || activeHandIdRef.current !== targetHandId) {
            return;
          }
          if (res.accepted) {
            if (shouldLog) setInputError(null);
          } else {
            setInputError(res.error || 'The daemon rejected the input.');
          }
          setLastRttMs(res.rtt_ms);
          setLastDispatchedTo(res.dispatched_to);
          if (shouldLog) {
            const statusSuffix =
              !res.accepted && res.error ? ` [rejected: ${res.error}]` : '';
            appendTelemetry(
              targetHandId,
              `${telemetryLabel} · ${res.rtt_ms.toFixed(1)}ms [${res.dispatched_to}]${statusSuffix}`,
              false
            );
          }
        })
        .catch((err: unknown) => {
          if (!mountedRef.current || activeHandIdRef.current !== targetHandId) {
            return;
          }
          const message = err instanceof Error ? err.message : 'Input dispatch failed';
          setInputError(message);
          if (shouldLog) {
            appendTelemetry(targetHandId, `${telemetryLabel} · error (${message})`, false);
          }
        }).finally(() => { inputPendingRef.current--; });
    },
    [appendTelemetry, onSendHandInput]
  );

  const dispatchHandInputRef = useRef(dispatchHandInput);
  dispatchHandInputRef.current = dispatchHandInput;

  // A native mouseup may land outside the image or the whole stage. Only
  // release buttons actually pressed here, never turn a bar into an edge hit.
  const pressedButtonsRef = useRef(new Set<StageButton>());
  useEffect(() => {
    if (!handId) return;
    const pressed = pressedButtonsRef.current;
    const release = (
      button: StageButton, event?: globalThis.MouseEvent,
    ) => {
      if (!pressed.delete(button) || activeHandIdRef.current !== handId) return;
      const el = viewportRef.current;
      const { width, height } = frameDimensionsRef.current;
      const hit = event && el && event.target instanceof Node && el.contains(event.target)
        ? mapStagePoint(event.clientX, event.clientY, el, frameImgRef.current, width, height)
        : null;
      // A release beyond the page clears Chromium's held button without
      // clicking the last in-bounds pixel or the original down target.
      const { x, y } = hit ?? { x: width + 1, y: height + 1 };
      dispatchHandInputRef.current(
        { kind: 'pointer', event: 'up', x, y, button, click_count: Math.min(10, Math.max(1, event?.detail || 1)) },
        `pointer up (${x}, ${y})`,
        { logTelemetry: false },
      );
    };
    const onUp = (event: globalThis.MouseEvent) => release(mouseButtonFromEvent(event.button), event);
    const releaseAll = () => { for (const button of pressed) release(button); };
    window.addEventListener('mouseup', onUp, true);
    window.addEventListener('pointercancel', releaseAll, true);
    window.addEventListener('blur', releaseAll);
    return () => {
      window.removeEventListener('mouseup', onUp, true);
      window.removeEventListener('pointercancel', releaseAll, true);
      window.removeEventListener('blur', releaseAll);
      pressed.clear();
    };
  }, [handId]);

  // Non-passive native wheel listener so background page scroll is reliably prevented over the canvas
  useEffect(() => {
    if (!handId) {
      return;
    }
    const el = viewportRef.current;
    if (!el) {
      return;
    }

    const onNativeWheel = (event: WheelEvent) => {
      event.preventDefault();

      const now = typeof performance !== 'undefined' ? performance.now() : Date.now();
      if (now - lastWheelSentAtRef.current < WHEEL_THROTTLE_MS) {
        return;
      }
      lastWheelSentAtRef.current = now;

      const dims = frameDimensionsRef.current;
      const mapped = mapStagePoint(
        event.clientX, event.clientY, el, frameImgRef.current, dims.width, dims.height,
      );
      if (!mapped) {
        return;
      }

      const deltaX = Math.round(event.deltaX);
      const deltaY = Math.round(event.deltaY);

      dispatchHandInputRef.current(
        {
          kind: 'pointer',
          event: 'wheel',
          x: mapped.x,
          y: mapped.y,
          delta_x: deltaX,
          delta_y: deltaY,
        },
        `pointer wheel (${deltaX}, ${deltaY}) @ (${mapped.x}, ${mapped.y})`
      );
    };

    el.addEventListener('wheel', onNativeWheel, { passive: false });
    return () => {
      el.removeEventListener('wheel', onNativeWheel);
    };
  }, [handId]);

  if (!hand) {
    return null;
  }

  const queueDepth = hand.agent_queue_depth;
  const queueCount = queueDepth === undefined ? '' : ` · ${queueDepth} held`;
  const activePreset = QUALITY_PRESETS[qualityPreset];
  const frameDataUrl = latestFrame
    ? `data:image/${latestFrame.format === 'svg' ? 'svg+xml' : latestFrame.format};base64,${latestFrame.data_base64}`
    : null;

  const handleCopyToken = async () => {
    if (!takeoverToken) return;
    if (copyTimerRef.current !== null) {
      clearTimeout(copyTimerRef.current);
    }

    try {
      if (
        typeof navigator !== 'undefined' &&
        typeof navigator.clipboard?.writeText === 'function'
      ) {
        await navigator.clipboard.writeText(takeoverToken);
        setCopyFeedback('copied');
      } else {
        setCopyFeedback('error');
      }
    } catch {
      setCopyFeedback('error');
    }

    copyTimerRef.current = setTimeout(() => {
      setCopyFeedback('idle');
      copyTimerRef.current = null;
    }, 1800);
  };

  const handleSelectQuality = (nextPreset: ScreencastQualityPreset) => {
    if (nextPreset === qualityPreset) {
      return;
    }
    const spec = QUALITY_PRESETS[nextPreset];
    setQualityPreset(nextPreset);
    appendTelemetry(
      hand.hand_id,
      `screencast.quality preset=${nextPreset} (${spec.fps}fps, q=${spec.quality})`,
      false
    );
  };

  const handleStageMove = (event: MouseEvent<HTMLDivElement>) => {
    const mapped = mapStagePoint(
      event.clientX, event.clientY, event.currentTarget, frameImgRef.current, frameWidth, frameHeight,
    );
    if (!mapped) {
      return;
    }

    setHumanCursor({ xPct: mapped.xPct, yPct: mapped.yPct });

    const now = typeof performance !== 'undefined' ? performance.now() : Date.now();
    if (now - lastMoveSentAtRef.current < MOUSE_MOVE_THROTTLE_MS) {
      return;
    }
    lastMoveSentAtRef.current = now;

    dispatchHandInput(
      {
        kind: 'pointer',
        event: 'move',
        x: mapped.x,
        y: mapped.y,
        button: heldStageButton(pressedButtonsRef.current, event.buttons),
      },
      `pointer move (${mapped.x}, ${mapped.y})`,
      { logTelemetry: false }
    );
  };

  const handleStageMouseDown = (event: MouseEvent<HTMLDivElement>) => {
    // Local text selection can turn the next remote drag into a native
    // dragstart / pointercancel sequence with no matching mouseup.
    event.preventDefault();
    const mapped = mapStagePoint(
      event.clientX, event.clientY, event.currentTarget, frameImgRef.current, frameWidth, frameHeight,
    );
    if (!mapped) {
      return;
    }

    const button = mouseButtonFromEvent(event.button);
    if (button === 'none' || !canSendInputRef.current) return;
    viewportRef.current?.focus({ preventScroll: true });
    pressedButtonsRef.current.add(button);
    const clickCount = Math.min(10, Math.max(1, event.detail || 1));

    setHumanCursor({ xPct: mapped.xPct, yPct: mapped.yPct });

    const burstId = Date.now() + Math.random();
    setBursts((prev) => [...prev.slice(-4), { id: burstId, xPct: mapped.xPct, yPct: mapped.yPct }]);

    const label =
      button === 'left'
        ? `pointer down (${mapped.x}, ${mapped.y})`
        : `pointer ${button}-down (${mapped.x}, ${mapped.y})`;

    dispatchHandInput(
      {
        kind: 'pointer',
        event: 'down',
        x: mapped.x,
        y: mapped.y,
        button,
        click_count: clickCount,
      },
      label
    );
  };

  const handleStageContextMenu = (event: MouseEvent<HTMLDivElement>) => {
    event.preventDefault();
  };

  const handleStageKeyDown = (event: KeyboardEvent<HTMLDivElement>) => {
    // Never steal keyboard events from inputs or nested interactive controls
    if (event.target !== event.currentTarget) {
      return;
    }

    // Let Escape reach the takeover dialog so it can include the handoff note.
    if (event.key === 'Escape') {
      return;
    }

    if (BARE_MODIFIER_KEYS.has(event.key)) {
      return;
    }

    const modifiers = extractModifierBits(event);
    const isPrintable =
      event.key.length === 1 && !event.ctrlKey && !event.metaKey && !event.altKey;

    event.preventDefault();

    if (isPrintable) {
      const displayChar = event.key === ' ' ? 'Space' : event.key;
      dispatchHandInput(
        {
          kind: 'key',
          event: 'char',
          key: event.key,
          code: event.code,
          text: event.key,
          modifiers,
        },
        `key char "${displayChar}"`
      );
      return;
    }

    dispatchHandInput(
      {
        kind: 'key',
        event: 'down',
        key: event.key,
        code: event.code,
        ...(event.key === 'Enter' ? { text: '\r' } : {}),
        modifiers,
      },
      `key down ${formatKeyTelemetry(event)}`
    );
  };

  const handleStageKeyUp = (event: KeyboardEvent<HTMLDivElement>) => {
    if (event.target !== event.currentTarget) {
      return;
    }
    if (event.key === 'Escape' || BARE_MODIFIER_KEYS.has(event.key)) {
      return;
    }
    event.preventDefault();
    dispatchHandInput(
      {
        kind: 'key',
        event: 'up',
        key: event.key,
        code: event.code,
        modifiers: extractModifierBits(event),
      },
      `key up ${formatKeyTelemetry(event)}`,
      { logTelemetry: false }
    );
  };

  const handleSimulatedPageAction = (label: string, suggestedNote: string) => {
    appendTelemetry(hand.hand_id, `human action -> "${label}" (${hand.hand_id})`, true);
    if (!humanNote.trim()) {
      setHumanNote(suggestedNote);
    }
  };

  const triggerResume = async () => {
    if (resuming || busy) {
      return;
    }
    setResuming(true);
    try {
      await onResume(hand.hand_id, humanNote, refreshSnapshot);
    } finally {
      setResuming(false);
    }
  };

  const handleFooterSubmit = (event: FormEvent<HTMLFormElement>) => {
    event.preventDefault();
    void triggerResume();
  };

  return (
    <div
      className="modal-backdrop"
      role="dialog"
      aria-modal="true"
      aria-labelledby="takeover-modal-title"
      onKeyDown={(event) => {
        if (event.key !== 'Escape') return;
        event.preventDefault();
        event.stopPropagation();
        void triggerResume();
      }}
    >
      <div className="takeover-modal">
        <div className="takeover-banner">
          <div className="takeover-banner-left">
            <span className="status-dot status-dot--amber" />
            <span id="takeover-modal-title" className="takeover-banner-title">
              HUMAN TAKEOVER ACTIVE — {hand.hand_id.toUpperCase()} · {hand.name}
            </span>
            <span className="takeover-badge takeover-badge--queue">
              Agent Queue Frozen{queueCount}
            </span>
            <span className="takeover-badge takeover-badge--pid">
              Zero-restart ·{' '}
              {hand.chromium_pid ? `PID ${hand.chromium_pid} preserved` : 'Session preserved'}
            </span>
            <span
              className={`takeover-badge takeover-badge--mode takeover-badge--mode-${connectionMode}`}
            >
              {connectionModeLabel(connectionMode)}
            </span>
          </div>

          <div className="takeover-banner-right">
            {takeoverToken && <div className="takeover-token-chip" title="Explicit takeover ownership token">
              <span className="takeover-token-label">Token</span>
              <code className="takeover-token-value">{takeoverToken}</code>
              <button
                type="button"
                className="btn btn--xs takeover-token-copy"
                onClick={() => {
                  void handleCopyToken();
                }}
                aria-label="Copy takeover token"
              >
                {copyFeedback === 'copied'
                  ? 'Copied'
                  : copyFeedback === 'error'
                    ? 'Unavailable'
                    : 'Copy'}
              </button>
            </div>}

            <span className="takeover-banner-meta">
              <span className="kbd">Esc</span> to hand back control
            </span>
          </div>
        </div>

        {(error || inputError || streamError) && (
          <p role="alert" className="hand-operation-error">{error || inputError || streamError}</p>
        )}
        <div className="takeover-body">
          <div className="takeover-canvas-pane">
            <div className="takeover-address-bar">
              <span className="takeover-address-url" title={hand.url}>
                {hand.url}
              </span>
              <div className="takeover-address-meta">
                <span className={`policy-badge policy-badge--${hand.policy}`}>
                  {hand.enclave} · {policyShortLabel(hand.policy)}
                </span>
                <span className={`engine-badge engine-badge--${hand.engine_mode}`}>
                  {engineBadgeLabel(hand.engine_mode)}
                </span>
                <span className="takeover-rev-tag">rev #{hand.snapshot_rev}</span>
              </div>
            </div>

            <div className="screencast-hud" aria-label="Screencast telemetry and stream quality">
              <div className="screencast-hud-left">
                <span className="screencast-hud-pill screencast-hud-pill--fps">
                  {latestFrame ? `${latestFrame.measured_fps.toFixed(1)} FPS` : '— FPS'}
                </span>
                <span className="screencast-hud-pill screencast-hud-pill--rtt">
                  {lastRttMs !== null ? `RTT ${lastRttMs.toFixed(1)} ms` : 'RTT —'}
                </span>
                <span
                  className={`screencast-hud-pill screencast-hud-pill--source ${
                    latestFrame
                      ? latestFrame.source !== 'demo'
                        ? 'screencast-hud-pill--ws'
                        : 'screencast-hud-pill--demo'
                      : 'screencast-hud-pill--standby'
                  }`}
                >
                  {latestFrame ? latestFrame.source.toUpperCase() : 'STANDBY'}
                </span>
                <span className="screencast-hud-pill screencast-hud-pill--meta">
                  {frameWidth}×{frameHeight} · #{latestFrame ? latestFrame.seq : 0}
                </span>
              </div>

              <div className="screencast-hud-right">
                <span
                  className={`screencast-capture-indicator ${
                    viewportFocused ? 'screencast-capture-indicator--active' : ''
                  }`}
                >
                  {viewportFocused ? 'KEYBOARD CAPTURED' : 'Click viewport to capture keyboard'}
                </span>
                <div
                  className="screencast-quality-group"
                  role="group"
                  aria-label="Stream quality"
                >
                  {QUALITY_PRESET_ORDER.map((presetKey) => {
                    const preset = QUALITY_PRESETS[presetKey];
                    const isActive = qualityPreset === presetKey;
                    return (
                      <button
                        key={presetKey}
                        type="button"
                        className={`screencast-quality-btn ${
                          isActive ? 'screencast-quality-btn--active' : ''
                        }`}
                        aria-pressed={isActive}
                        title={`${preset.label} (${preset.fps} FPS · Q${preset.quality})`}
                        onClick={() => handleSelectQuality(presetKey)}
                      >
                        {preset.label}
                      </button>
                    );
                  })}
                </div>
              </div>
            </div>

            <div className="screencast-stage-wrap">
              <div
                ref={viewportRef}
                className={`takeover-interactive-stage screencast-viewport ${
                  viewportFocused ? 'screencast-viewport--focused' : ''
                }`}
                tabIndex={0}
                role="application"
                aria-label="Focus Takeover interactive screencast viewport"
                style={{ aspectRatio: `${frameWidth} / ${frameHeight}` }}
                onFocus={() => setViewportFocused(true)}
                onBlur={() => setViewportFocused(false)}
                onMouseMove={handleStageMove}
                onMouseDown={handleStageMouseDown}
                onDragStart={(event) => event.preventDefault()}
                onContextMenu={handleStageContextMenu}
                onKeyDown={handleStageKeyDown}
                onKeyUp={handleStageKeyUp}
              >
                {frameDataUrl && latestFrame ? (
                  <img
                    ref={frameImgRef}
                    className="screencast-frame-img"
                    src={frameDataUrl}
                    alt={`Browser viewport for ${hand.name}`}
                    draggable={false}
                  />
                ) : (
                  <div className="screencast-fallback">
                    <span className="stage-mock-eyebrow">
                      Browser viewport
                    </span>
                    <h3 className="stage-mock-heading">{hand.title}</h3>
                    <p className="stage-mock-desc">
                      {streamError ? 'Waiting for the viewport to recover.' : 'Waiting for the browser viewport.'}
                    </p>
                    <span className="screencast-fallback-status">
                      Awaiting live frame · {activePreset.label} ({activePreset.fps} FPS, Q
                      {activePreset.quality})
                    </span>
                  </div>
                )}

                {bursts.map((burst) => (
                  <span
                    key={burst.id}
                    className="stage-click-ripple"
                    style={{ left: `${burst.xPct}%`, top: `${burst.yPct}%` }}
                  />
                ))}

                <TakeoverVirtualCursor
                  xPct={humanCursor.xPct}
                  yPct={humanCursor.yPct}
                  colorToken="amber"
                  label={`Human · ${hand.hand_id}`}
                />
              </div>
            </div>

            <DevToolsInspectorPanel
              handId={hand.hand_id}
              connectionMode={connectionMode}
              onGetConsoleLogs={handleGetConsoleLogs}
              onGetNetworkLogs={handleGetNetworkLogs}
              onCaptureScreenshot={handleCaptureScreenshot}
              onCapturePdf={handleCapturePdf}
              onTelemetry={(entry) => appendTelemetry(hand.hand_id, entry, false)}
            />

            {demo && <div className="screencast-quickbar">
              <span className="screencast-quickbar-hint" title={hand.takeover_reason ?? undefined}>
                {hand.takeover_reason ||
                  'Click canvas to focus · Pointer, wheel & keyboard forwarded live.'}
              </span>
              <div className="screencast-quickbar-actions">
                <button
                  type="button"
                  className="btn btn--xs btn--gold"
                  onClick={() =>
                    handleSimulatedPageAction(
                      'Approve & Continue',
                      'Approval completed in focus viewport; safe to continue'
                    )
                  }
                >
                  Approve &amp; Continue
                </button>
                <button
                  type="button"
                  className="btn btn--xs btn--jade"
                  onClick={() =>
                    handleSimulatedPageAction(
                      'Simulate 2FA Passed',
                      '2FA login verified; redirected to workspace'
                    )
                  }
                >
                  Simulate 2FA Passed
                </button>
              </div>
            </div>}
          </div>

          <aside className="takeover-inspector" aria-label="Takeover session telemetry">
            <div>
              <h4 className="inspector-section-title">Session Invariants</h4>
              <div className="inspector-kv-list">
                <div className="inspector-kv">
                  <span className="inspector-k">Hand ID</span>
                  <span className="inspector-v">{hand.hand_id}</span>
                </div>
                <div className="inspector-kv">
                  <span className="inspector-k">State</span>
                  <span className="inspector-v">
                    Paused ({hand.pause_reason ?? 'Takeover'})
                  </span>
                </div>
                <div className="inspector-kv">
                  <span className="inspector-k">Takeover Token</span>
                  <span className="inspector-v">{takeoverToken ?? '—'}</span>
                </div>
                <div className="inspector-kv">
                  <span className="inspector-k">Control Link</span>
                  <span className="inspector-v">{connectionModeLabel(connectionMode)}</span>
                </div>
                <div className="inspector-kv">
                  <span className="inspector-k">Stream FPS</span>
                  <span className="inspector-v">
                    {latestFrame
                      ? `${latestFrame.measured_fps.toFixed(1)} fps (${activePreset.label})`
                      : `Waiting (${activePreset.fps} fps)`}
                  </span>
                </div>
                <div className="inspector-kv">
                  <span className="inspector-k">Input RTT</span>
                  <span className="inspector-v">
                    {lastRttMs !== null
                      ? `${lastRttMs.toFixed(1)} ms${lastDispatchedTo ? ` · ${lastDispatchedTo}` : ''}`
                      : '—'}
                  </span>
                </div>
                <div className="inspector-kv">
                  <span className="inspector-k">Stream Source</span>
                  <span className="inspector-v">
                    {latestFrame
                      ? `${latestFrame.source.toUpperCase()} · ${latestFrame.format.toUpperCase()} (${frameWidth}×${frameHeight})`
                      : 'Standby'}
                  </span>
                </div>
                <div className="inspector-kv">
                  <span className="inspector-k">Agent Queue</span>
                  <span className="inspector-v">Frozen{queueCount}</span>
                </div>
                <div className="inspector-kv">
                  <span className="inspector-k">Engine</span>
                  <span className="inspector-v">{engineBadgeLabel(hand.engine_mode)}</span>
                </div>
                <div className="inspector-kv">
                  <span className="inspector-k">Enclave</span>
                  <span className="inspector-v">
                    {hand.enclave}
                  </span>
                </div>
                <div className="inspector-kv">
                  <span className="inspector-k">RSS Footprint</span>
                  <span className="inspector-v">{hand.rss_mb} MB</span>
                </div>
                <div className="inspector-kv">
                  <span className="inspector-k">Snapshot Rev</span>
                  <span className="inspector-v">rev #{hand.snapshot_rev}</span>
                </div>
                <div className="inspector-kv">
                  <span className="inspector-k">Agent Owner</span>
                  <span className="inspector-v">{hand.agent_label ?? '—'}</span>
                </div>
              </div>
            </div>

            <div>
              <h4 className="inspector-section-title">Input Forward Telemetry</h4>
              <div className="cdp-log" role="log" aria-live="polite">
                {inputLog.map((line, index) => (
                  <div
                    key={`${line}-${index}`}
                    className={index === 0 ? 'cdp-log-entry' : undefined}
                  >
                    {line}
                  </div>
                ))}
              </div>
            </div>
          </aside>
        </div>

        <form className="takeover-footer" onSubmit={handleFooterSubmit}>
          <div className="handoff-input-group">
            <div className="takeover-note-field">
              <label htmlFor="takeover-human-note" className="takeover-note-label">
                Handoff Note
              </label>
              <input
                id="takeover-human-note"
                type="text"
                className="handoff-input"
                value={humanNote}
                onChange={(e) => setHumanNote(e.target.value)}
                placeholder='Optional handoff note for Agent (e.g. "2FA completed, now on dashboard")'
                aria-label="Handoff note for agent"
              />
            </div>

            <label className="checkbox-label">
              <input
                type="checkbox"
                checked={refreshSnapshot}
                onChange={(e) => setRefreshSnapshot(e.target.checked)}
              />
              <span>Refresh snapshot on resume</span>
            </label>
          </div>

          <div className="card-actions">
            <button type="button" className="btn" onClick={onDismiss} disabled={resuming || busy}>
              Keep Frozen
            </button>
            <button type="submit" className="btn btn--gold" disabled={resuming || busy}>
              {resuming ? 'Resuming…' : 'Resume Agent (Esc)'}
            </button>
          </div>
        </form>
      </div>
    </div>
  );
}
