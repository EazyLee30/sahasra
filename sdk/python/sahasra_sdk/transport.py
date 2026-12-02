"""Zero-dependency HTTP/1.1 & Unix Domain Socket transport layer for the Sahasra Python SDK.

Supports local Unix Domain Sockets via :class:`UnixHTTPConnection` as well as loopback/remote
HTTP and HTTPS via Python's standard library ``http.client``, ``socket``, ``ssl``, and ``asyncio``.
"""

from __future__ import annotations

import asyncio
from collections.abc import Mapping
from dataclasses import dataclass, field
import http.client
import json
import math
import os
from pathlib import Path
import socket
import ssl
from typing import Any, Optional
from urllib.parse import quote, urlencode, urlsplit

from .errors import (
    SahasraApiError,
    api_error_from_response,
    extract_request_id,
)

_DEFAULT_TIMEOUT_SECS = 30.0
_GLOBAL_DEFAULT_TIMEOUT = getattr(socket, "_GLOBAL_DEFAULT_TIMEOUT", object())


class UnixHTTPConnection(http.client.HTTPConnection):
    """``http.client.HTTPConnection`` subclass communicating over a local Unix Domain Socket."""

    socket_path: str

    def __init__(
        self,
        socket_path: str,
        host: str = "localhost",
        timeout: Optional[float] = None,
    ) -> None:
        if not socket_path or not socket_path.strip():
            raise SahasraApiError(
                "INVALID_CONFIG",
                "socket_path must not be empty",
                http_status=0,
                retryable=False,
            )
        super().__init__(host=host or "localhost", timeout=timeout)
        self.socket_path = socket_path

    def connect(self) -> None:
        if not hasattr(socket, "AF_UNIX"):
            raise SahasraApiError(
                "INVALID_CONFIG",
                "Unix domain sockets (AF_UNIX) are not supported on this platform",
                http_status=0,
                retryable=False,
            )
        sock = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
        try:
            if (
                self.timeout is not None
                and self.timeout is not _GLOBAL_DEFAULT_TIMEOUT
            ):
                sock.settimeout(self.timeout)
            sock.connect(self.socket_path)
        except Exception:
            sock.close()
            raise
        self.sock = sock


@dataclass
class TransportConfig:
    """Resolved transport settings for connecting to ``sahasrad``."""

    socket_path: Optional[str] = None
    base_url: Optional[str] = None
    bearer_token: Optional[str] = None
    timeout: float = _DEFAULT_TIMEOUT_SECS
    headers: dict[str, str] = field(default_factory=dict)


def _normalize_base_url(raw: str, *, allow_implicit_http: bool = False) -> str:
    trimmed = raw.strip()
    if not trimmed:
        raise SahasraApiError(
            "INVALID_CONFIG",
            "base_url must not be empty",
            http_status=0,
            retryable=False,
        )
    if allow_implicit_http and "://" not in trimmed:
        trimmed = f"http://{trimmed}"

    parsed = urlsplit(trimmed)
    scheme = parsed.scheme.lower()
    if scheme not in ("http", "https"):
        raise SahasraApiError(
            "INVALID_CONFIG",
            f"Unsupported HTTP base_url scheme {parsed.scheme!r}; expected 'http' or 'https'",
            http_status=0,
            retryable=False,
        )
    if not parsed.hostname:
        raise SahasraApiError(
            "INVALID_CONFIG",
            f"Invalid base_url {raw!r}: missing hostname",
            http_status=0,
            retryable=False,
        )
    try:
        _ = parsed.port
    except ValueError as exc:
        raise SahasraApiError(
            "INVALID_CONFIG",
            f"Invalid port in base_url {raw!r}: {exc}",
            http_status=0,
            retryable=False,
        ) from exc
    return trimmed.rstrip("/")


def _validate_timeout(timeout: float) -> float:
    if isinstance(timeout, bool) or not isinstance(timeout, (int, float)):
        raise SahasraApiError(
            "INVALID_CONFIG",
            f"timeout must be a positive number, got {timeout!r}",
            http_status=0,
            retryable=False,
        )
    value = float(timeout)
    if not math.isfinite(value) or value <= 0.0:
        raise SahasraApiError(
            "INVALID_CONFIG",
            f"timeout must be a positive finite number, got {timeout!r}",
            http_status=0,
            retryable=False,
        )
    return value


def resolve_transport_config(
    socket_path: Optional[str] = None,
    base_url: Optional[str] = None,
    bearer_token: Optional[str] = None,
    timeout: float = _DEFAULT_TIMEOUT_SECS,
    headers: Optional[Mapping[str, str]] = None,
) -> TransportConfig:
    """Resolve effective transport configuration using Sahasra's canonical precedence.

    Precedence:
      1. Explicit ``socket_path``
      2. Explicit ``base_url``
      3. ``SAHASRA_SOCKET`` environment variable
      4. ``SAHASRA_BASE_URL`` environment variable
      5. ``SAHASRA_DEBUG_HTTP`` environment variable
      6. ``$SAHASRA_HOME/sahasrad.sock``
      7. ``~/.sahasra/sahasrad.sock``
    """
    resolved_timeout = _validate_timeout(timeout)
    resolved_headers = dict(headers) if headers is not None else {}
    resolved_token = (
        bearer_token.strip()
        if isinstance(bearer_token, str) and bearer_token.strip()
        else None
    )

    if isinstance(socket_path, str) and socket_path.strip():
        resolved_socket = os.path.expanduser(socket_path.strip())
        resolved_base = (
            _normalize_base_url(base_url)
            if isinstance(base_url, str) and base_url.strip()
            else "http://localhost"
        )
        return TransportConfig(
            socket_path=resolved_socket,
            base_url=resolved_base,
            bearer_token=resolved_token,
            timeout=resolved_timeout,
            headers=resolved_headers,
        )

    if isinstance(base_url, str) and base_url.strip():
        return TransportConfig(
            socket_path=None,
            base_url=_normalize_base_url(base_url),
            bearer_token=resolved_token,
            timeout=resolved_timeout,
            headers=resolved_headers,
        )

    env_socket = os.environ.get("SAHASRA_SOCKET", "").strip()
    if env_socket:
        return TransportConfig(
            socket_path=os.path.expanduser(env_socket),
            base_url="http://localhost",
            bearer_token=resolved_token,
            timeout=resolved_timeout,
            headers=resolved_headers,
        )

    env_base_url = os.environ.get("SAHASRA_BASE_URL", "").strip()
    if env_base_url:
        return TransportConfig(
            socket_path=None,
            base_url=_normalize_base_url(env_base_url),
            bearer_token=resolved_token,
            timeout=resolved_timeout,
            headers=resolved_headers,
        )

    env_debug_http = os.environ.get("SAHASRA_DEBUG_HTTP", "").strip()
    if env_debug_http:
        return TransportConfig(
            socket_path=None,
            base_url=_normalize_base_url(env_debug_http, allow_implicit_http=True),
            bearer_token=resolved_token,
            timeout=resolved_timeout,
            headers=resolved_headers,
        )

    env_home = os.environ.get("SAHASRA_HOME", "").strip()
    if env_home:
        sock = str(Path(os.path.expanduser(env_home)) / "sahasrad.sock")
        return TransportConfig(
            socket_path=sock,
            base_url="http://localhost",
            bearer_token=resolved_token,
            timeout=resolved_timeout,
            headers=resolved_headers,
        )

    default_sock = str(Path.home() / ".sahasra" / "sahasrad.sock")
    return TransportConfig(
        socket_path=default_sock,
        base_url="http://localhost",
        bearer_token=resolved_token,
        timeout=resolved_timeout,
        headers=resolved_headers,
    )


def encode_path_segment(value: str, label: str = "segment") -> str:
    """Percent-encode a single URL path segment, rejecting empty strings."""
    if not isinstance(value, str) or not value:
        raise SahasraApiError(
            "INVALID_CONFIG",
            f"{label} must not be empty",
            http_status=0,
            retryable=False,
        )
    return quote(value, safe="")


def _stringify_query_value(value: Any) -> str:
    if isinstance(value, bool):
        return "true" if value else "false"
    return str(value)


def build_request_target(
    base_path: str,
    path: str,
    query: Optional[Mapping[str, Any]] = None,
) -> str:
    """Combine a base path, endpoint path, and optional query parameters into an HTTP request target."""
    clean_base = base_path.rstrip("/") if base_path else ""
    if clean_base and not clean_base.startswith("/"):
        clean_base = f"/{clean_base}"

    if path:
        clean_path = path if path.startswith("/") else f"/{path}"
    else:
        clean_path = ""

    target = f"{clean_base}{clean_path}" or "/"

    if query:
        pairs: list[tuple[str, str]] = []
        for key, value in query.items():
            if value is None:
                continue
            if isinstance(value, (list, tuple)):
                for item in value:
                    if item is not None:
                        pairs.append((str(key), _stringify_query_value(item)))
            else:
                pairs.append((str(key), _stringify_query_value(value)))
        if pairs:
            encoded = urlencode(pairs)
            separator = "&" if "?" in target else "?"
            target = f"{target}{separator}{encoded}"

    return target


def unwrap_api_envelope(
    http_status: int,
    raw_body: str,
    headers: Any,
    method: str,
    path: str,
    reason: str = "",
) -> Any:
    """Parse and unwrap a Sahasra ``ApiEnvelope`` HTTP response, raising :class:`SahasraApiError` on failure."""
    parsed: Any = None
    json_valid = False
    if raw_body and raw_body.strip():
        try:
            parsed = json.loads(raw_body)
            json_valid = True
        except json.JSONDecodeError:
            json_valid = False

    envelope = (
        parsed
        if json_valid and isinstance(parsed, dict) and isinstance(parsed.get("ok"), bool)
        else None
    )

    if http_status < 200 or http_status >= 300:
        raise api_error_from_response(
            http_status=http_status,
            envelope=envelope,
            raw_body=raw_body,
            headers=headers,
            reason=reason,
        )

    if envelope is None:
        raise SahasraApiError(
            "PROTOCOL_ERROR",
            f"Invalid ApiEnvelope JSON returned by {method} {path}",
            http_status=http_status,
            retryable=False,
            request_id=extract_request_id(None, headers),
            details=raw_body,
        )

    if not envelope["ok"]:
        raise api_error_from_response(
            http_status=http_status,
            envelope=envelope,
            raw_body=raw_body,
            headers=headers,
            reason=reason,
        )

    data = envelope.get("data")
    if data is None:
        raise SahasraApiError(
            "PROTOCOL_ERROR",
            f"Control plane returned ok=true with empty data payload for {method} {path}",
            http_status=http_status,
            retryable=False,
            request_id=extract_request_id(envelope, headers),
        )

    return data


def _merge_headers(
    default_headers: Mapping[str, str],
    bearer_token: Optional[str],
    call_headers: Optional[Mapping[str, str]],
    has_body: bool,
) -> dict[str, str]:
    merged: dict[str, str] = {}
    lower_to_key: dict[str, str] = {}

    def _set(key: str, value: str) -> None:
        lk = key.lower()
        existing = lower_to_key.get(lk)
        if existing is not None and existing != key:
            merged.pop(existing, None)
        merged[key] = value
        lower_to_key[lk] = key

    _set("Accept", "application/json")
    for k, v in default_headers.items():
        _set(k, v)
    if bearer_token:
        _set("Authorization", f"Bearer {bearer_token}")
    if call_headers:
        for k, v in call_headers.items():
            _set(k, v)
    if has_body and "content-type" not in lower_to_key:
        _set("Content-Type", "application/json")
    return merged


def _prepare_json_body(body: Any) -> Optional[bytes]:
    if body is None:
        return None
    to_dict = getattr(body, "to_dict", None)
    payload = to_dict() if callable(to_dict) else body
    try:
        return json.dumps(payload, separators=(",", ":")).encode("utf-8")
    except (TypeError, ValueError) as exc:
        raise SahasraApiError(
            "INVALID_CONFIG",
            f"Failed to serialize request body as JSON: {exc}",
            http_status=0,
            retryable=False,
        ) from exc


class SyncTransport:
    """Synchronous stdlib HTTP/UDS transport for ``SahasraClient``."""

    config: TransportConfig

    def __init__(self, config: TransportConfig) -> None:
        self.config = config

    def close(self) -> None:
        """Close transport resources (connections are scoped per request)."""

    def _open_connection(
        self, effective_timeout: float
    ) -> tuple[http.client.HTTPConnection, str]:
        if self.config.socket_path:
            parsed = urlsplit(self.config.base_url or "http://localhost")
            host = parsed.netloc or parsed.hostname or "localhost"
            conn: http.client.HTTPConnection = UnixHTTPConnection(
                self.config.socket_path,
                host=host,
                timeout=effective_timeout,
            )
            return conn, parsed.path

        if not self.config.base_url:
            raise SahasraApiError(
                "INVALID_CONFIG",
                "Either socket_path or base_url must be configured",
                http_status=0,
                retryable=False,
            )

        parsed = urlsplit(self.config.base_url)
        scheme = parsed.scheme.lower()
        hostname = parsed.hostname
        if not hostname:
            raise SahasraApiError(
                "INVALID_CONFIG",
                f"Invalid base_url {self.config.base_url!r}: missing hostname",
                http_status=0,
                retryable=False,
            )

        if scheme == "https":
            conn = http.client.HTTPSConnection(
                hostname,
                port=parsed.port or 443,
                timeout=effective_timeout,
                context=ssl.create_default_context(),
            )
        elif scheme == "http":
            conn = http.client.HTTPConnection(
                hostname,
                port=parsed.port or 80,
                timeout=effective_timeout,
            )
        else:
            raise SahasraApiError(
                "INVALID_CONFIG",
                f"Unsupported base_url scheme {scheme!r}; expected 'http' or 'https'",
                http_status=0,
                retryable=False,
            )
        return conn, parsed.path

    def request(
        self,
        method: str,
        path: str,
        *,
        query: Optional[Mapping[str, Any]] = None,
        body: Any = None,
        headers: Optional[Mapping[str, str]] = None,
        timeout: Optional[float] = None,
    ) -> Any:
        """Execute an HTTP request against ``sahasrad`` and unwrap the ``ApiEnvelope`` payload."""
        method_upper = method.upper()
        effective_timeout = (
            self.config.timeout if timeout is None else _validate_timeout(timeout)
        )
        payload_bytes = _prepare_json_body(body)
        req_headers = _merge_headers(
            self.config.headers,
            self.config.bearer_token,
            headers,
            has_body=payload_bytes is not None,
        )

        conn, base_path = self._open_connection(effective_timeout)
        target = build_request_target(base_path, path, query)

        try:
            conn.request(
                method_upper,
                target,
                body=payload_bytes,
                headers=req_headers,
            )
            response = conn.getresponse()
            raw_bytes = response.read()
            status = response.status
            reason = response.reason or ""
            resp_headers = response.headers
        except (TimeoutError, socket.timeout) as exc:
            raise SahasraApiError(
                "PROTOCOL_ERROR",
                f"Sahasra API request {method_upper} {path} timed out after {effective_timeout}s",
                http_status=504,
                retryable=True,
            ) from exc
        except (OSError, http.client.HTTPException) as exc:
            hint = (
                f'Verify sahasrad is running and listening on Unix socket "{self.config.socket_path}".'
                if self.config.socket_path
                else f'Verify sahasrad is reachable at "{self.config.base_url}".'
            )
            raise SahasraApiError(
                "PROTOCOL_ERROR",
                f"Sahasra API transport error on {method_upper} {path}: {exc}",
                http_status=0,
                retryable=True,
                hint=hint,
            ) from exc
        finally:
            conn.close()

        raw_body = raw_bytes.decode("utf-8", errors="replace")
        return unwrap_api_envelope(
            http_status=status,
            raw_body=raw_body,
            headers=resp_headers,
            method=method_upper,
            path=path,
            reason=reason,
        )


class AsyncTransport:
    """Asynchronous transport delegating stdlib HTTP/UDS requests via ``asyncio.to_thread``."""

    config: TransportConfig

    def __init__(self, config: TransportConfig) -> None:
        self.config = config
        self._sync = SyncTransport(config)

    async def aclose(self) -> None:
        """Close transport resources cleanly."""
        self._sync.close()

    async def request(
        self,
        method: str,
        path: str,
        *,
        query: Optional[Mapping[str, Any]] = None,
        body: Any = None,
        headers: Optional[Mapping[str, str]] = None,
        timeout: Optional[float] = None,
    ) -> Any:
        """Execute an asynchronous HTTP/UDS request with timeout enforcement."""
        method_upper = method.upper()
        effective_timeout = (
            self.config.timeout if timeout is None else _validate_timeout(timeout)
        )
        try:
            return await asyncio.wait_for(
                asyncio.to_thread(
                    self._sync.request,
                    method_upper,
                    path,
                    query=query,
                    body=body,
                    headers=headers,
                    timeout=effective_timeout,
                ),
                timeout=effective_timeout,
            )
        except (asyncio.TimeoutError, TimeoutError) as exc:
            raise SahasraApiError(
                "PROTOCOL_ERROR",
                f"Sahasra API request {method_upper} {path} timed out after {effective_timeout}s",
                http_status=504,
                retryable=True,
            ) from exc
