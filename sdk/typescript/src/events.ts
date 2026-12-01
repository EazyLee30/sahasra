import { SahasraApiError } from './errors.ts';
import type { DaemonEvent, EventSubscribeFrame, HandId } from './types.ts';

/** Options forwarded to a custom {@link SubscribeEventsOptions.webSocketFactory}. */
export interface WebSocketFactoryOptions {
  headers?: Record<string, string>;
  protocols?: string | string[];
}

/** Configuration for subscribing to `sahasrad`'s `/v1/events` WebSocket stream. */
export interface SubscribeEventsOptions {
  /** Explicit WebSocket endpoint URL (e.g. `ws://127.0.0.1:8787/v1/events`). */
  url?: string;
  /** HTTP or WebSocket base URL (e.g. `http://127.0.0.1:8787`). `/v1/events` is appended automatically. */
  baseUrl?: string;
  /** Optional bearer token sent on the WebSocket upgrade request. */
  bearerToken?: string;
  /**
   * How `bearerToken` is transmitted during the WebSocket handshake:
   * - `'header'` (default): `Authorization: Bearer <token>` upgrade header (native in Bun)
   * - `'query'`: `?token=<token>` query parameter
   * - `'both'`: both upgrade header and query parameter
   */
  authTransport?: 'header' | 'query' | 'both';
  /** Extra HTTP headers attached to the WebSocket upgrade request (supported in Bun). */
  headers?: Record<string, string>;
  /** Optional WebSocket subprotocols. */
  protocols?: string | string[];
  /** Optional topic filter sent in an initial `{ type: "subscribe" }` control frame upon open. */
  topics?: string[];
  /** Optional Hand ID filter sent in the initial subscribe frame (`hand_ids`). */
  handIds?: HandId[];
  /** Snake-case alias for {@link handIds}. */
  hand_ids?: HandId[];
  /** AbortSignal to cleanly terminate iteration and close the underlying WebSocket. */
  signal?: AbortSignal;
  /** Optional custom WebSocket factory for custom transports or test injection. */
  webSocketFactory?: (url: string, options?: WebSocketFactoryOptions) => WebSocket;
}

type BunWebSocketCtor = new (
  url: string | URL,
  options?:
    | string
    | string[]
    | {
        headers?: Record<string, string>;
        protocols?: string | string[];
      },
) => WebSocket;

interface IteratorWaiter {
  resolve: (result: IteratorResult<DaemonEvent>) => void;
  reject: (err: unknown) => void;
}

function isRecord(value: unknown): value is Record<string, unknown> {
  return typeof value === 'object' && value !== null && !Array.isArray(value);
}

function isOptionalString(value: unknown): boolean {
  return value === undefined || value === null || typeof value === 'string';
}

function isStringArray(value: unknown): value is string[] {
  return Array.isArray(value) && value.every((item) => typeof item === 'string');
}

/** Validates that an unknown decoded JSON value matches the `DaemonEvent` wire schema. */
export function isDaemonEvent(value: unknown): value is DaemonEvent {
  if (!isRecord(value) || typeof value['type'] !== 'string') {
    return false;
  }

  switch (value['type']) {
    case 'hand_state_changed':
      return (
        typeof value['hand_id'] === 'string' &&
        typeof value['from'] === 'string' &&
        typeof value['to'] === 'string' &&
        typeof value['interaction_mode'] === 'string' &&
        isOptionalString(value['url']) &&
        typeof value['rss_mb'] === 'number' &&
        isOptionalString(value['reason']) &&
        typeof value['timestamp'] === 'string'
      );

    case 'cursor_moved':
      return (
        typeof value['hand_id'] === 'string' &&
        typeof value['actor'] === 'string' &&
        typeof value['color_token'] === 'string' &&
        typeof value['x'] === 'number' &&
        typeof value['y'] === 'number' &&
        typeof value['viewport_width'] === 'number' &&
        typeof value['viewport_height'] === 'number' &&
        isOptionalString(value['target_handle']) &&
        isOptionalString(value['label']) &&
        typeof value['timestamp'] === 'string'
      );

    case 'screencast_frame':
      return (
        typeof value['hand_id'] === 'string' &&
        typeof value['frame_id'] === 'number' &&
        typeof value['format'] === 'string' &&
        typeof value['width'] === 'number' &&
        typeof value['height'] === 'number' &&
        typeof value['data_b64'] === 'string' &&
        typeof value['timestamp'] === 'string'
      );

    case 'takeover_requested':
      return (
        typeof value['hand_id'] === 'string' &&
        typeof value['requested_by'] === 'string' &&
        typeof value['reason'] === 'string' &&
        isOptionalString(value['url']) &&
        typeof value['timestamp'] === 'string'
      );

    case 'ram_pressure_warning':
      return (
        typeof value['used_mb'] === 'number' &&
        typeof value['limit_mb'] === 'number' &&
        typeof value['active_hands'] === 'number' &&
        typeof value['watermark'] === 'string' &&
        isStringArray(value['affected_hands']) &&
        typeof value['timestamp'] === 'string'
      );

    case 'audit_logged': {
      const record = value['record'];
      return (
        isRecord(record) &&
        typeof record['id'] === 'string' &&
        typeof record['timestamp'] === 'string' &&
        typeof record['enclave'] === 'string' &&
        isOptionalString(record['hand_id']) &&
        typeof record['actor'] === 'string' &&
        typeof record['action'] === 'string' &&
        typeof record['outcome'] === 'string'
      );
    }

    default:
      return false;
  }
}

/** Parses and validates a JSON text payload into a strongly typed {@link DaemonEvent}. */
export function parseDaemonEvent(rawText: string): DaemonEvent {
  let parsed: unknown;
  try {
    parsed = JSON.parse(rawText);
  } catch (err) {
    throw new SahasraApiError({
      code: 'PROTOCOL_ERROR',
      message: `Failed to parse WebSocket event JSON: ${err instanceof Error ? err.message : String(err)}`,
      httpStatus: 502,
      retryable: false,
      cause: err,
    });
  }

  if (!isDaemonEvent(parsed)) {
    throw new SahasraApiError({
      code: 'PROTOCOL_ERROR',
      message: 'Received WebSocket message does not match the Sahasra DaemonEvent schema',
      httpStatus: 502,
      retryable: false,
      details: parsed,
    });
  }

  return parsed;
}

/** Resolves the `/v1/events` WebSocket URL from `SubscribeEventsOptions`. */
export function resolveEventsUrl(options: SubscribeEventsOptions): URL {
  const authTransport = options.authTransport ?? 'header';
  let parsed: URL;

  if (options.url) {
    parsed = new URL(options.url);
    if (parsed.protocol === 'http:') {
      parsed.protocol = 'ws:';
    } else if (parsed.protocol === 'https:') {
      parsed.protocol = 'wss:';
    }
  } else if (options.baseUrl) {
    parsed = new URL(options.baseUrl);
    if (parsed.protocol === 'http:') {
      parsed.protocol = 'ws:';
    } else if (parsed.protocol === 'https:') {
      parsed.protocol = 'wss:';
    }
    const basePath = parsed.pathname.replace(/\/+$/, '');
    parsed.pathname = `${basePath}/v1/events`;
  } else {
    throw new SahasraApiError({
      code: 'INVALID_CONFIG',
      message: 'subscribeEvents requires either `url`, `baseUrl`, or a custom `webSocketFactory`',
      httpStatus: 0,
      retryable: false,
      hint: 'Pass `baseUrl` (e.g. `http://127.0.0.1:8787`) or `url` (e.g. `ws://127.0.0.1:8787/v1/events`) when subscribing to WebSocket events.',
    });
  }

  if (parsed.protocol !== 'ws:' && parsed.protocol !== 'wss:') {
    throw new SahasraApiError({
      code: 'INVALID_CONFIG',
      message: `Unsupported WebSocket protocol "${parsed.protocol}" for event subscription`,
      httpStatus: 0,
      retryable: false,
    });
  }

  if (options.bearerToken && (authTransport === 'query' || authTransport === 'both')) {
    parsed.searchParams.set('token', options.bearerToken);
  }

  return parsed;
}

function createWebSocketConnection(url: URL, options: SubscribeEventsOptions): WebSocket {
  const authTransport = options.authTransport ?? 'header';
  const mergedHeaders: Record<string, string> = {
    ...(options.headers ?? {}),
  };

  if (
    options.bearerToken &&
    (authTransport === 'header' || authTransport === 'both') &&
    !Object.keys(mergedHeaders).some((k) => k.toLowerCase() === 'authorization')
  ) {
    mergedHeaders['Authorization'] = `Bearer ${options.bearerToken}`;
  }

  const hasHeaders = Object.keys(mergedHeaders).length > 0;
  const href = url.toString();

  if (options.webSocketFactory) {
    return options.webSocketFactory(href, {
      ...(hasHeaders ? { headers: mergedHeaders } : {}),
      ...(options.protocols !== undefined ? { protocols: options.protocols } : {}),
    });
  }

  if (!hasHeaders) {
    return options.protocols !== undefined
      ? new WebSocket(href, options.protocols)
      : new WebSocket(href);
  }

  const BunWS = WebSocket as unknown as BunWebSocketCtor;
  try {
    return new BunWS(href, {
      headers: mergedHeaders,
      ...(options.protocols !== undefined ? { protocols: options.protocols } : {}),
    });
  } catch {
    // Fallback for strict browser runtimes where WebSocket only accepts subprotocols.
    const fallbackUrl = new URL(href);
    if (options.bearerToken && !fallbackUrl.searchParams.has('token')) {
      fallbackUrl.searchParams.set('token', options.bearerToken);
    }
    return options.protocols !== undefined
      ? new WebSocket(fallbackUrl.toString(), options.protocols)
      : new WebSocket(fallbackUrl.toString());
  }
}

function decodeSyncMessageData(data: unknown): string | Blob | null {
  if (typeof data === 'string') {
    return data;
  }
  if (data instanceof ArrayBuffer) {
    return new TextDecoder().decode(new Uint8Array(data));
  }
  if (ArrayBuffer.isView(data)) {
    return new TextDecoder().decode(
      new Uint8Array(data.buffer, data.byteOffset, data.byteLength),
    );
  }
  if (typeof Blob !== 'undefined' && data instanceof Blob) {
    return data;
  }
  return null;
}

/**
 * Opens a WebSocket subscription to `sahasrad`'s `/v1/events` endpoint and yields
 * validated {@link DaemonEvent} frames as an `AsyncIterable`.
 *
 * Cleanly closes the WebSocket and clears queued events/waiters on `break`,
 * iterator `return()`, or `AbortSignal` cancellation without unhandled rejections.
 */
export function subscribeEvents(options: SubscribeEventsOptions): AsyncIterable<DaemonEvent> {
  // Eagerly validate configuration/URL before returning the iterable.
  const wsUrl = resolveEventsUrl(options);

  return {
    [Symbol.asyncIterator](): AsyncIterator<DaemonEvent> {
      if (options.signal?.aborted) {
        return {
          next(): Promise<IteratorResult<DaemonEvent>> {
            return Promise.resolve({ value: undefined, done: true });
          },
          return(): Promise<IteratorResult<DaemonEvent>> {
            return Promise.resolve({ value: undefined, done: true });
          },
        };
      }

      const queue: DaemonEvent[] = [];
      const waiters: IteratorWaiter[] = [];
      let closed = false;
      let pendingError: unknown = undefined;

      const ws = createWebSocketConnection(wsUrl, options);
      const handIds = options.handIds ?? options.hand_ids;
      const shouldSendSubscribe =
        options.topics !== undefined || handIds !== undefined;

      const detachListeners = (): void => {
        ws.removeEventListener('open', onOpen);
        ws.removeEventListener('message', onMessage);
        ws.removeEventListener('error', onError);
        ws.removeEventListener('close', onClose);
        options.signal?.removeEventListener('abort', onAbort);
      };

      const closeSocketSilently = (reason: string): void => {
        try {
          if (ws.readyState === WebSocket.CONNECTING || ws.readyState === WebSocket.OPEN) {
            ws.close(1000, reason);
          }
        } catch {
          // Ignore close errors during teardown.
        }
      };

      const resolveAllWaitersDone = (): void => {
        while (waiters.length > 0) {
          const waiter = waiters.shift();
          waiter?.resolve({ value: undefined, done: true });
        }
      };

      const pushEvent = (event: DaemonEvent): void => {
        if (closed) {
          return;
        }
        const waiter = waiters.shift();
        if (waiter) {
          waiter.resolve({ value: event, done: false });
        } else {
          queue.push(event);
        }
      };

      const failStream = (err: unknown): void => {
        if (closed) {
          return;
        }
        closed = true;
        detachListeners();
        closeSocketSilently('protocol_error');

        const firstWaiter = waiters.shift();
        if (firstWaiter) {
          firstWaiter.reject(err);
          resolveAllWaitersDone();
        } else {
          pendingError = err;
        }
      };

      const teardownCleanly = (reason: string): void => {
        if (closed) {
          queue.length = 0;
          pendingError = undefined;
          resolveAllWaitersDone();
          return;
        }
        closed = true;
        pendingError = undefined;
        queue.length = 0;
        detachListeners();
        closeSocketSilently(reason);
        resolveAllWaitersDone();
      };

      const handleRawText = (rawText: string): void => {
        if (closed) {
          return;
        }
        try {
          const event = parseDaemonEvent(rawText);
          pushEvent(event);
        } catch (err) {
          failStream(err);
        }
      };

      const onOpen = (): void => {
        if (closed || !shouldSendSubscribe) {
          return;
        }
        const frame: EventSubscribeFrame = {
          type: 'subscribe',
          ...(options.topics !== undefined ? { topics: options.topics } : {}),
          ...(handIds !== undefined ? { hand_ids: handIds } : {}),
        };
        try {
          ws.send(JSON.stringify(frame));
        } catch (err) {
          failStream(
            new SahasraApiError({
              code: 'PROTOCOL_ERROR',
              message: `Failed to send WebSocket subscribe frame: ${err instanceof Error ? err.message : String(err)}`,
              httpStatus: 502,
              retryable: true,
              cause: err,
            }),
          );
        }
      };

      const onMessage = (ev: MessageEvent): void => {
        if (closed) {
          return;
        }
        const decoded = decodeSyncMessageData(ev.data);
        if (typeof decoded === 'string') {
          handleRawText(decoded);
          return;
        }
        if (decoded !== null) {
          void decoded.text().then(
            (text) => handleRawText(text),
            (err) =>
              failStream(
                new SahasraApiError({
                  code: 'PROTOCOL_ERROR',
                  message: `Failed to read WebSocket binary blob frame: ${err instanceof Error ? err.message : String(err)}`,
                  httpStatus: 502,
                  retryable: false,
                  cause: err,
                }),
              ),
          );
          return;
        }
        failStream(
          new SahasraApiError({
            code: 'PROTOCOL_ERROR',
            message: 'Unsupported WebSocket frame payload type',
            httpStatus: 502,
            retryable: false,
          }),
        );
      };

      const onError = (ev: Event): void => {
        if (closed) {
          return;
        }
        const message =
          'message' in ev && typeof (ev as { message?: unknown }).message === 'string'
            ? (ev as { message: string }).message
            : `WebSocket error on ${wsUrl.toString()}`;
        failStream(
          new SahasraApiError({
            code: 'PROTOCOL_ERROR',
            message,
            httpStatus: 502,
            retryable: true,
            cause: ev,
          }),
        );
      };

      const onClose = (): void => {
        if (closed) {
          return;
        }
        // Server closed the socket: preserve any already-buffered events in `queue`
        // so the consumer can finish draining them before receiving `done: true`.
        closed = true;
        detachListeners();
        resolveAllWaitersDone();
      };

      const onAbort = (): void => {
        teardownCleanly('aborted');
      };

      ws.addEventListener('open', onOpen);
      ws.addEventListener('message', onMessage);
      ws.addEventListener('error', onError);
      ws.addEventListener('close', onClose);
      options.signal?.addEventListener('abort', onAbort, { once: true });

      return {
        next(): Promise<IteratorResult<DaemonEvent>> {
          if (queue.length > 0) {
            const item = queue.shift() as DaemonEvent;
            return Promise.resolve({ value: item, done: false });
          }

          if (pendingError !== undefined) {
            const err = pendingError;
            pendingError = undefined;
            return Promise.reject(err);
          }

          if (closed) {
            return Promise.resolve({ value: undefined, done: true });
          }

          return new Promise<IteratorResult<DaemonEvent>>((resolve, reject) => {
            waiters.push({ resolve, reject });
          });
        },

        return(): Promise<IteratorResult<DaemonEvent>> {
          teardownCleanly('consumer_closed');
          return Promise.resolve({ value: undefined, done: true });
        },
      };
    },
  };
}
