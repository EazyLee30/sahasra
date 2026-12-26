import type { ApiEnvelope, ErrorCode, ExecutionProgress } from './types.ts';

/** Constructor options for {@link SahasraApiError}. */
export interface SahasraApiErrorOptions {
  code: ErrorCode | string;
  message: string;
  httpStatus: number;
  retryable?: boolean;
  hint?: string | null;
  details?: unknown;
  execution?: ExecutionProgress;
  requestId?: string | null;
  cause?: unknown;
}

/**
 * Structured error thrown by {@link SahasraClient} and {@link subscribeEvents}
 * when the control plane returns a non-2xx HTTP status, an error envelope
 * (`ok: false`), or a protocol/transport violation.
 */
export class SahasraApiError extends Error {
  readonly code: ErrorCode | string;
  override readonly message: string;
  readonly details?: unknown;
  readonly execution?: ExecutionProgress;
  readonly httpStatus: number;
  readonly requestId?: string;
  readonly hint?: string;
  readonly retryable: boolean;

  constructor(options: SahasraApiErrorOptions) {
    super(options.message, options.cause !== undefined ? { cause: options.cause } : undefined);
    this.name = 'SahasraApiError';
    this.code = options.code;
    this.message = options.message;
    this.httpStatus = options.httpStatus;
    this.retryable = options.retryable ?? false;

    if (options.execution !== undefined) {
      this.execution = options.execution;
    }
    if (options.details !== undefined) {
      this.details = options.details;
    }
    if (typeof options.requestId === 'string' && options.requestId.trim().length > 0) {
      this.requestId = options.requestId.trim();
    }
    if (typeof options.hint === 'string' && options.hint.trim().length > 0) {
      this.hint = options.hint;
    }

    Object.setPrototypeOf(this, new.target.prototype);
  }
}

/** Type guard checking whether an unknown thrown value is a {@link SahasraApiError}. */
export function isSahasraApiError(err: unknown): err is SahasraApiError {
  return err instanceof SahasraApiError;
}

/** Maps an HTTP status code to a fallback Sahasra {@link ErrorCode}. */
export function fallbackErrorCodeForStatus(status: number): ErrorCode {
  switch (status) {
    case 400:
      return 'INVALID_CONFIG';
    case 401:
      return 'INVALID_LICENSE';
    case 402:
      return 'LICENSE_REQUIRED';
    case 403:
      return 'POLICY_DENIED';
    case 404:
      return 'HAND_NOT_FOUND';
    case 409:
      return 'INVALID_STATE_TRANSITION';
    case 429:
      return 'RAM_BUDGET_EXCEEDED';
    case 502:
    case 504:
      return 'PROTOCOL_ERROR';
    case 503:
      return 'BROWSER_NOT_FOUND';
    default:
      return 'INTERNAL';
  }
}

/** Extracts a request correlation ID from an `ApiEnvelope` or HTTP response headers. */
export function extractRequestId(
  envelope: Pick<ApiEnvelope<unknown>, 'meta'> | null | undefined,
  headers?: Headers | null,
): string | undefined {
  const fromMeta = envelope?.meta?.request_id;
  if (typeof fromMeta === 'string' && fromMeta.trim().length > 0) {
    return fromMeta.trim();
  }
  const fromHeader = headers?.get('x-request-id');
  if (typeof fromHeader === 'string' && fromHeader.trim().length > 0) {
    return fromHeader.trim();
  }
  return undefined;
}

/** Builds a {@link SahasraApiError} from an HTTP `Response` and optional parsed `ApiEnvelope`. */
export function apiErrorFromResponse(
  response: Response,
  envelope?: ApiEnvelope<unknown> | null,
  rawBody?: string,
  allowRetry = true,
): SahasraApiError {
  const bodyError = envelope?.error ?? null;
  const requestId = extractRequestId(envelope, response.headers);

  const code: ErrorCode | string =
    typeof bodyError?.code === 'string' && bodyError.code.length > 0
      ? bodyError.code
      : fallbackErrorCodeForStatus(response.status);

  const trimmedRaw = rawBody?.trim();
  const message =
    typeof bodyError?.message === 'string' && bodyError.message.length > 0
      ? bodyError.message
      : trimmedRaw && trimmedRaw.length > 0
        ? trimmedRaw
        : `Sahasra API request failed with HTTP ${response.status}${response.statusText ? ` ${response.statusText}` : ''}`;

  const retryable =
    typeof bodyError?.retryable === 'boolean'
      ? bodyError.retryable
      : response.status === 429 || response.status === 502 || response.status === 503 || response.status === 504;

  return new SahasraApiError({
    code,
    message,
    httpStatus: response.status,
    retryable: allowRetry && retryable && (!bodyError?.execution || bodyError.execution.outcome === 'not_started'),
    hint: bodyError?.hint,
    details: bodyError?.details,
    execution: bodyError?.execution,
    requestId,
  });
}
