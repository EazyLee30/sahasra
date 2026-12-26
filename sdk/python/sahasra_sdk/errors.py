"""Unified error taxonomy and HTTP response error mapping for the Sahasra Python SDK.

Mirrors ``crates/sahasra-core/src/error.rs`` and ``sdk/typescript/src/errors.ts``.
Zero external dependencies (Python 3.10+ stdlib only).
"""

from __future__ import annotations

from collections.abc import Iterable, Mapping
from typing import TYPE_CHECKING, Any, Literal, Optional

if TYPE_CHECKING:
    from .types import ExecutionProgress

ERROR_CODES: tuple[str, ...] = (
    "INVALID_CONFIG",
    "ENCLAVE_NOT_FOUND",
    "HAND_NOT_FOUND",
    "NETWORK_REQUEST_NOT_FOUND",
    "TARGET_NOT_ACTIONABLE",
    "VALUE_MISMATCH",
    "CONFIRMATION_FAILED",
    "PRECONDITION_FAILED",
    "OPERATION_CONFLICT",
    "OPERATION_NOT_FOUND",
    "INVALID_STATE_TRANSITION",
    "RAM_BUDGET_EXCEEDED",
    "BROWSER_NOT_FOUND",
    "PROTOCOL_ERROR",
    "VAULT_ERROR",
    "NETWORK_BLOCKED",
    "POLICY_DENIED",
    "LICENSE_REQUIRED",
    "INVALID_LICENSE",
    "INTERNAL",
)

ErrorCode = Literal[
    "INVALID_CONFIG",
    "ENCLAVE_NOT_FOUND",
    "HAND_NOT_FOUND",
    "NETWORK_REQUEST_NOT_FOUND",
    "TARGET_NOT_ACTIONABLE",
    "VALUE_MISMATCH",
    "CONFIRMATION_FAILED",
    "PRECONDITION_FAILED",
    "OPERATION_CONFLICT",
    "OPERATION_NOT_FOUND",
    "INVALID_STATE_TRANSITION",
    "RAM_BUDGET_EXCEEDED",
    "BROWSER_NOT_FOUND",
    "PROTOCOL_ERROR",
    "VAULT_ERROR",
    "NETWORK_BLOCKED",
    "POLICY_DENIED",
    "LICENSE_REQUIRED",
    "INVALID_LICENSE",
    "INTERNAL",
]

_STATUS_TO_FALLBACK_CODE: dict[int, str] = {
    400: "INVALID_CONFIG",
    401: "INVALID_LICENSE",
    402: "LICENSE_REQUIRED",
    403: "POLICY_DENIED",
    404: "HAND_NOT_FOUND",
    409: "INVALID_STATE_TRANSITION",
    429: "RAM_BUDGET_EXCEEDED",
    502: "PROTOCOL_ERROR",
    503: "BROWSER_NOT_FOUND",
    504: "PROTOCOL_ERROR",
}

_RETRYABLE_STATUSES: frozenset[int] = frozenset({429, 502, 503, 504})


class SahasraError(Exception):
    """Base exception for all errors raised by the Sahasra Python SDK."""


class SahasraApiError(SahasraError):
    """Structured error raised when ``sahasrad`` returns an API error or a transport/protocol failure occurs."""

    code: str
    message: str
    http_status: int
    retryable: bool
    hint: Optional[str]
    request_id: Optional[str]
    details: Any
    execution: Optional[ExecutionProgress]

    def __init__(
        self,
        code: str,
        message: str,
        http_status: int = 0,
        *,
        retryable: bool = False,
        hint: Optional[str] = None,
        request_id: Optional[str] = None,
        details: Any = None,
        execution: Optional[ExecutionProgress] = None,
    ) -> None:
        super().__init__(message)
        self.code = code
        self.message = message
        self.http_status = int(http_status)
        self.retryable = bool(retryable)
        self.hint = hint if isinstance(hint, str) and hint.strip() else None
        self.request_id = (
            request_id.strip()
            if isinstance(request_id, str) and request_id.strip()
            else None
        )
        self.details = details
        self.execution = execution

    def __repr__(self) -> str:
        parts = [
            f"code={self.code!r}",
            f"message={self.message!r}",
            f"http_status={self.http_status!r}",
            f"retryable={self.retryable!r}",
        ]
        if self.hint is not None:
            parts.append(f"hint={self.hint!r}")
        if self.request_id is not None:
            parts.append(f"request_id={self.request_id!r}")
        if self.details is not None:
            parts.append(f"details={self.details!r}")
        return f"SahasraApiError({', '.join(parts)})"


def is_sahasra_api_error(err: Any) -> bool:
    """Return ``True`` if ``err`` is an instance of :class:`SahasraApiError`."""
    return isinstance(err, SahasraApiError)


def fallback_error_code_for_status(status: int) -> str:
    """Map an HTTP status code to its canonical fallback Sahasra error code."""
    return _STATUS_TO_FALLBACK_CODE.get(status, "INTERNAL")


def _get_field(obj: Any, key: str) -> Any:
    if obj is None:
        return None
    if isinstance(obj, Mapping):
        return obj.get(key)
    return getattr(obj, key, None)


def _lookup_header_case_insensitive(headers: Any, target: str) -> Optional[str]:
    if headers is None:
        return None

    target_lower = target.lower()

    if isinstance(headers, Mapping):
        for k, v in headers.items():
            if isinstance(k, str) and k.lower() == target_lower and isinstance(v, str):
                stripped = v.strip()
                if stripped:
                    return stripped
        return None

    # http.client.HTTPMessage and email.message.Message expose case-insensitive .get()
    getter = getattr(headers, "get", None)
    if callable(getter):
        val = getter(target_lower)
        if not isinstance(val, str) or not val.strip():
            val = getter(target)
        if isinstance(val, str) and val.strip():
            return val.strip()

    items_fn = getattr(headers, "items", None)
    if callable(items_fn):
        for item in items_fn():
            if isinstance(item, tuple) and len(item) == 2:
                k, v = item
                if isinstance(k, str) and k.lower() == target_lower and isinstance(v, str):
                    stripped = v.strip()
                    if stripped:
                        return stripped
        return None

    if isinstance(headers, Iterable) and not isinstance(headers, (str, bytes)):
        for item in headers:
            if isinstance(item, tuple) and len(item) == 2:
                k, v = item
                if isinstance(k, str) and k.lower() == target_lower and isinstance(v, str):
                    stripped = v.strip()
                    if stripped:
                        return stripped

    return None


def extract_request_id(envelope: Any, headers: Any = None) -> Optional[str]:
    """Extract a request correlation ID from an ``ApiEnvelope`` (or dict) or HTTP headers."""
    meta = _get_field(envelope, "meta")
    from_meta = _get_field(meta, "request_id")
    if isinstance(from_meta, str) and from_meta.strip():
        return from_meta.strip()

    return _lookup_header_case_insensitive(headers, "X-Request-Id")


def api_error_from_response(
    http_status: int,
    envelope: Any = None,
    raw_body: str = "",
    headers: Any = None,
    reason: str = "",
) -> SahasraApiError:
    """Build a :class:`SahasraApiError` from an HTTP status, optional envelope, body, and headers."""
    body_error = _get_field(envelope, "error")
    request_id = extract_request_id(envelope, headers)

    raw_code = _get_field(body_error, "code")
    code = (
        raw_code
        if isinstance(raw_code, str) and raw_code.strip()
        else fallback_error_code_for_status(http_status)
    )

    raw_message = _get_field(body_error, "message")
    trimmed_raw = raw_body.strip() if isinstance(raw_body, str) else ""
    if isinstance(raw_message, str) and raw_message.strip():
        message = raw_message
    elif trimmed_raw:
        message = trimmed_raw
    else:
        suffix = f" {reason}" if reason else ""
        message = f"Sahasra API request failed with HTTP {http_status}{suffix}"

    raw_retryable = _get_field(body_error, "retryable")
    if isinstance(raw_retryable, bool):
        retryable = raw_retryable
    else:
        retryable = http_status in _RETRYABLE_STATUSES

    raw_hint = _get_field(body_error, "hint")
    hint = raw_hint if isinstance(raw_hint, str) and raw_hint.strip() else None

    details = _get_field(body_error, "details")
    execution = _get_field(body_error, "execution")
    if execution is not None:
        from .types import ExecutionProgress

        execution = ExecutionProgress.from_dict(execution)

    return SahasraApiError(
        code=code,
        message=message,
        http_status=http_status,
        retryable=retryable,
        hint=hint,
        request_id=request_id,
        details=details,
        execution=execution,
    )
