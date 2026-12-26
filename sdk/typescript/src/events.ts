import { SahasraApiError } from './errors.ts';
import type {
  DaemonEvent,
  EventSubscribeFrame,
  HandId,
  ScreencastOptions,
  ScreencastWireFrame,
} from './types.ts';

/** Options forwarded to a custom {@link SubscribeEventsOptions.webSocketFactory}. */
export interface WebSocketFactoryOptions {
  headers?: Record<string, string>;
  protocols?: string | string[];
  /** Optional Unix Domain Socket path for custom UDS WebSocket transports. */
  unix?: string;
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

/** Configuration for subscribing to `sahasrad`'s `/v1/hands/{id}/stream` screencast WebSocket. */
export interface SubscribeScreencastOptions extends ScreencastOptions {
  /** Explicit WebSocket endpoint URL (e.g. `ws://127.0.0.1:8787/v1/hands/h1/stream`). */
  url?: string;
  /** HTTP or WebSocket base URL (e.g. `http://127.0.0.1:8787`). `/v1/hands/{id}/stream` is appended automatically. */
  baseUrl?: string;
  /**
   * Optional Unix Domain Socket path.
   *
   * Resolves to `ws://localhost/v1/hands/{id}/stream` and forwards `{ unix: socketPath }`
   * when used with a custom {@link webSocketFactory}. Standard and Bun native `WebSocket`
   * constructors do not support UDS connections directly.
   */
  socketPath?: string;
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
  /** AbortSignal to cleanly terminate iteration and close the underlying WebSocket. */
  signal?: AbortSignal;
  /** Optional custom WebSocket factory for custom transports (including UDS) or test injection. */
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

interface WebSocketConnectionOptions {
  bearerToken?: string;
  authTransport?: 'header' | 'query' | 'both';
  headers?: Record<string, string>;
  protocols?: string | string[];
  unix?: string;
  webSocketFactory?: (url: string, options?: WebSocketFactoryOptions) => WebSocket;
}

interface IteratorWaiter<T> {
  resolve: (result: IteratorResult<T>) => void;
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
    case 'hand_download_changed': {
      const download = value['download'];
      return (
        typeof value['hand_id'] === 'string' &&
        typeof value['timestamp'] === 'string' &&
        isRecord(download) &&
        typeof download['download_id'] === 'string' &&
        (download['state'] === 'armed' || download['state'] === 'in_progress' ||
          download['state'] === 'completed' || download['state'] === 'canceled') &&
        typeof download['received_bytes'] === 'number' &&
        (download['total_bytes'] === null || typeof download['total_bytes'] === 'number') &&
        isOptionalString(download['suggested_name']) &&
        isOptionalString(download['reason'])
      );
    }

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

function isFiniteNumber(value: unknown): value is number {
  return typeof value === 'number' && Number.isFinite(value);
}

/** Validates that an unknown decoded JSON value matches the `ScreencastWireFrame` wire schema. */
export function isScreencastWireFrame(value: unknown): value is ScreencastWireFrame {
  if (!isRecord(value)) {
    return false;
  }

  const format = value['format'];
  return (
    typeof value['hand_id'] === 'string' &&
    isFiniteNumber(value['seq']) &&
    (format === 'jpeg' || format === 'png') &&
    typeof value['data_base64'] === 'string' &&
    isFiniteNumber(value['width']) &&
    isFiniteNumber(value['height']) &&
    isFiniteNumber(value['timestamp_ms']) &&
    isFiniteNumber(value['fps_target'])
  );
}

/** Parses and validates a JSON text payload into a strongly typed {@link ScreencastWireFrame}. */
export function parseScreencastWireFrame(rawText: string): ScreencastWireFrame {
  let parsed: unknown;
  try {
    parsed = JSON.parse(rawText);
  } catch (err) {
    throw new SahasraApiError({
      code: 'PROTOCOL_ERROR',
      message: `Failed to parse WebSocket screencast frame JSON: ${err instanceof Error ? err.message : String(err)}`,
      httpStatus: 502,
      retryable: false,
      cause: err,
    });
  }

  if (!isScreencastWireFrame(parsed)) {
    throw new SahasraApiError({
      code: 'PROTOCOL_ERROR',
      message: 'Received WebSocket message does not match the Sahasra ScreencastWireFrame schema',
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

/** Resolves the `/v1/hands/{id}/stream` WebSocket URL from `handId` and `SubscribeScreencastOptions`. */
export function resolveScreencastUrl(
  handId: HandId,
  options: SubscribeScreencastOptions,
): URL {
  if (handId.trim().length === 0) {
    throw new SahasraApiError({
      code: 'INVALID_CONFIG',
      message: 'handId must not be empty',
      httpStatus: 0,
      retryable: false,
    });
  }

  const encodedHandId = encodeURIComponent(handId);
  const authTransport = options.authTransport ?? 'header';
  const trimmedUrl = options.url?.trim();
  const trimmedBaseUrl = options.baseUrl?.trim();
  const trimmedSocketPath = options.socketPath?.trim();
  let parsed: URL;

  if (trimmedUrl) {
    parsed = new URL(trimmedUrl);
    if (parsed.protocol === 'http:') {
      parsed.protocol = 'ws:';
    } else if (parsed.protocol === 'https:') {
      parsed.protocol = 'wss:';
    }
  } else if (trimmedBaseUrl) {
    parsed = new URL(trimmedBaseUrl);
    if (parsed.protocol === 'http:') {
      parsed.protocol = 'ws:';
    } else if (parsed.protocol === 'https:') {
      parsed.protocol = 'wss:';
    }
    const basePath = parsed.pathname.replace(/\/+$/, '');
    parsed.pathname = `${basePath}/v1/hands/${encodedHandId}/stream`;
  } else if (trimmedSocketPath) {
    parsed = new URL(`ws://localhost/v1/hands/${encodedHandId}/stream`);
  } else {
    throw new SahasraApiError({
      code: 'INVALID_CONFIG',
      message:
        'subscribeScreencast requires `url`, `baseUrl`, or `socketPath` (with a custom `webSocketFactory`)',
      httpStatus: 0,
      retryable: false,
      hint: 'Pass `baseUrl` (e.g. `http://127.0.0.1:8787`) or `url` (e.g. `ws://127.0.0.1:8787/v1/hands/h1/stream`) when subscribing to screencast frames.',
    });
  }

  if (parsed.protocol !== 'ws:' && parsed.protocol !== 'wss:') {
    throw new SahasraApiError({
      code: 'INVALID_CONFIG',
      message: `Unsupported WebSocket protocol "${parsed.protocol}" for screencast subscription`,
      httpStatus: 0,
      retryable: false,
    });
  }

  if (options.fps !== undefined) {
    parsed.searchParams.set('fps', String(options.fps));
  }
  if (options.quality !== undefined) {
    parsed.searchParams.set('quality', String(options.quality));
  }
  if (options.max_width !== undefined) {
    parsed.searchParams.set('max_width', String(options.max_width));
  }
  if (options.max_height !== undefined) {
    parsed.searchParams.set('max_height', String(options.max_height));
  }
  if (options.bearerToken && (authTransport === 'query' || authTransport === 'both')) {
    parsed.searchParams.set('token', options.bearerToken);
  }

  return parsed;
}

function createWebSocketConnection(
  url: URL,
  options: WebSocketConnectionOptions,
): WebSocket {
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
      ...(options.unix !== undefined ? { unix: options.unix } : {}),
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

interface JsonWebSocketStreamConfig<T> {
  wsUrl: URL;
  connectionOptions: WebSocketConnectionOptions;
  signal?: AbortSignal;
  parseMessage: (rawText: string) => T;
  onSocketOpen?: (ws: WebSocket) => void;
}

function createJsonWebSocketIterable<T>(
  config: JsonWebSocketStreamConfig<T>,
): AsyncIterable<T> {
  const { wsUrl, connectionOptions, signal, parseMessage, onSocketOpen } = config;

  return {
    [Symbol.asyncIterator](): AsyncIterator<T> {
      if (signal?.aborted) {
        return {
          next(): Promise<IteratorResult<T>> {
            return Promise.resolve({ value: undefined, done: true });
          },
          return(): Promise<IteratorResult<T>> {
            return Promise.resolve({ value: undefined, done: true });
          },
        };
      }

      const queue: T[] = [];
      const waiters: IteratorWaiter<T>[] = [];
      let closed = false;
      let pendingError: unknown = undefined;

      const ws = createWebSocketConnection(wsUrl, connectionOptions);

      const detachListeners = (): void => {
        ws.removeEventListener('open', onOpen);
        ws.removeEventListener('message', onMessage);
        ws.removeEventListener('error', onError);
        ws.removeEventListener('close', onClose);
        signal?.removeEventListener('abort', onAbort);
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

      const pushItem = (item: T): void => {
        if (closed) {
          return;
        }
        const waiter = waiters.shift();
        if (waiter) {
          waiter.resolve({ value: item, done: false });
        } else {
          queue.push(item);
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
          const item = parseMessage(rawText);
          pushItem(item);
        } catch (err) {
          failStream(err);
        }
      };

      const onOpen = (): void => {
        if (closed || !onSocketOpen) {
          return;
        }
        try {
          onSocketOpen(ws);
        } catch (err) {
          failStream(err);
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
        // Server closed the socket: preserve any already-buffered frames in `queue`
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
      signal?.addEventListener('abort', onAbort, { once: true });

      return {
        next(): Promise<IteratorResult<T>> {
          if (queue.length > 0) {
            const item = queue.shift() as T;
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

          return new Promise<IteratorResult<T>>((resolve, reject) => {
            waiters.push({ resolve, reject });
          });
        },

        return(): Promise<IteratorResult<T>> {
          teardownCleanly('consumer_closed');
          return Promise.resolve({ value: undefined, done: true });
        },
      };
    },
  };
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
  const handIds = options.handIds ?? options.hand_ids;
  const shouldSendSubscribe = options.topics !== undefined || handIds !== undefined;

  return createJsonWebSocketIterable<DaemonEvent>({
    wsUrl,
    connectionOptions: {
      bearerToken: options.bearerToken,
      authTransport: options.authTransport,
      headers: options.headers,
      protocols: options.protocols,
      webSocketFactory: options.webSocketFactory,
    },
    signal: options.signal,
    parseMessage: parseDaemonEvent,
    onSocketOpen: shouldSendSubscribe
      ? (ws: WebSocket): void => {
          const frame: EventSubscribeFrame = {
            type: 'subscribe',
            ...(options.topics !== undefined ? { topics: options.topics } : {}),
            ...(handIds !== undefined ? { hand_ids: handIds } : {}),
          };
          try {
            ws.send(JSON.stringify(frame));
          } catch (err) {
            throw new SahasraApiError({
              code: 'PROTOCOL_ERROR',
              message: `Failed to send WebSocket subscribe frame: ${err instanceof Error ? err.message : String(err)}`,
              httpStatus: 502,
              retryable: true,
              cause: err,
            });
          }
        }
      : undefined,
  });
}

/**
 * Opens a WebSocket subscription to `sahasrad`'s `/v1/hands/{id}/stream` endpoint
 * and yields validated {@link ScreencastWireFrame} messages as an `AsyncIterable`.
 *
 * Cleanly closes the WebSocket and clears queued frames/waiters on `break`,
 * iterator `return()`, or `AbortSignal` cancellation without unhandled rejections.
 *
 * Note: Standard and Bun native `WebSocket` constructors do not support Unix Domain
 * Sockets (`{ unix }`). Pass `baseUrl`/`url`, or supply a custom `webSocketFactory`
 * to handle `{ unix: socketPath }`.
 */
export function subscribeScreencast(
  handId: HandId,
  options: SubscribeScreencastOptions,
): AsyncIterable<ScreencastWireFrame> {
  // Eagerly validate handId and transport/URL configuration before returning the iterable.
  const wsUrl = resolveScreencastUrl(handId, options);
  const hasNetworkTarget =
    Boolean(options.url?.trim()) || Boolean(options.baseUrl?.trim());
  const trimmedSocketPath = options.socketPath?.trim();

  if (!hasNetworkTarget && trimmedSocketPath && !options.webSocketFactory) {
    throw new SahasraApiError({
      code: 'INVALID_CONFIG',
      message:
        'Screencast WebSocket streaming over Unix Domain Socket is not supported by standard or Bun native WebSocket clients',
      httpStatus: 0,
      retryable: false,
      hint: 'Pass an HTTP/WS `baseUrl` (e.g. `http://127.0.0.1:8787`), an explicit `url`, or a custom `webSocketFactory` that handles `options.unix`.',
      details: {
        socket_path: trimmedSocketPath,
        resolved_url: wsUrl.toString(),
      },
    });
  }

  return createJsonWebSocketIterable<ScreencastWireFrame>({
    wsUrl,
    connectionOptions: {
      bearerToken: options.bearerToken,
      authTransport: options.authTransport,
      headers: options.headers,
      protocols: options.protocols,
      unix: !hasNetworkTarget && trimmedSocketPath ? trimmedSocketPath : undefined,
      webSocketFactory: options.webSocketFactory,
    },
    signal: options.signal,
    parseMessage: parseScreencastWireFrame,
  });
}
