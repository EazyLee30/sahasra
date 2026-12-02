"""Zero-dependency RFC 6455 WebSocket client (sync & asyncio) for Sahasra (`sahasrad`).

Supports TCP (`ws://`, `wss://`, plus automatic `http://`/`https://` scheme mapping)
and local Unix Domain Sockets (`AF_UNIX`) over stdlib sockets and `asyncio` streams.
"""

from __future__ import annotations

import asyncio
import base64
import hashlib
import json
import os
import socket
import ssl
import struct
from dataclasses import dataclass
from typing import Any, AsyncIterator, Iterator, Mapping, Optional, Sequence, Union
from urllib.parse import parse_qsl, urlencode, urlsplit

from .errors import SahasraApiError, api_error_from_response
from .transport import build_request_target, encode_path_segment, resolve_transport_config
from .types import DaemonEvent, ScreencastWireFrame, parse_daemon_event, parse_screencast_frame

WS_GUID = "258EAFA5-E914-47DA-95CA-C5AB0DC85B11"

OPCODE_CONT = 0x0
OPCODE_TEXT = 0x1
OPCODE_BINARY = 0x2
OPCODE_CLOSE = 0x8
OPCODE_PING = 0x9
OPCODE_PONG = 0xA

_MAX_HANDSHAKE_HEADER_BYTES = 64 * 1024
_MAX_ERROR_BODY_BYTES = 2 * 1024 * 1024
_MAX_FRAME_PAYLOAD_BYTES = 64 * 1024 * 1024
_RESERVED_HANDSHAKE_HEADERS = frozenset(
    {
        "host",
        "upgrade",
        "connection",
        "sec-websocket-key",
        "sec-websocket-version",
    }
)


@dataclass(frozen=True)
class _ResolvedWsTarget:
    unix_path: Optional[str]
    host: str
    port: int
    use_tls: bool
    host_header: str
    request_target: str
    display_url: str


def _validate_header_component(name: str, value: str) -> None:
    if "\r" in name or "\n" in name or ":" in name or not name.strip():
        raise SahasraApiError(
            "INVALID_CONFIG",
            f"Invalid WebSocket HTTP header name: {name!r}",
            http_status=0,
        )
    if "\r" in value or "\n" in value:
        raise SahasraApiError(
            "INVALID_CONFIG",
            f"Invalid WebSocket HTTP header value for {name!r}",
            http_status=0,
        )


def _format_query_value(value: Any) -> str:
    if isinstance(value, bool):
        return "true" if value else "false"
    return str(value)


def _merge_query_params(
    existing_query: str,
    extra_query: Optional[Mapping[str, Any]],
) -> str:
    pairs = list(parse_qsl(existing_query, keep_blank_values=True)) if existing_query else []
    if extra_query:
        override_keys = {k for k, v in extra_query.items() if v is not None}
        if override_keys:
            pairs = [(k, v) for k, v in pairs if k not in override_keys]
            for key, value in extra_query.items():
                if value is not None:
                    pairs.append((str(key), _format_query_value(value)))
    return urlencode(pairs)


def _format_host_header(host: str, port: int, use_tls: bool) -> str:
    formatted_host = f"[{host}]" if ":" in host and not host.startswith("[") else host
    default_port = 443 if use_tls else 80
    if port == default_port:
        return formatted_host
    return f"{formatted_host}:{port}"


def _resolve_ws_target(
    *,
    url: Optional[str] = None,
    base_url: Optional[str] = None,
    socket_path: Optional[str] = None,
    path: Optional[str] = None,
    query: Optional[Mapping[str, Any]] = None,
) -> _ResolvedWsTarget:
    raw_url = url.strip() if isinstance(url, str) and url.strip() else None
    raw_socket = (
        os.path.expanduser(socket_path.strip())
        if isinstance(socket_path, str) and socket_path.strip()
        else None
    )
    raw_base = (
        base_url.strip()
        if isinstance(base_url, str) and base_url.strip()
        else None
    )

    if raw_url is None and raw_socket is None and raw_base is None:
        cfg = resolve_transport_config()
        raw_socket = cfg.socket_path
        raw_base = cfg.base_url

    if raw_url is not None:
        parsed = urlsplit(raw_url)
        scheme = parsed.scheme.lower()
        if scheme in ("ws", "http"):
            use_tls = False
            ws_scheme = "ws"
        elif scheme in ("wss", "https"):
            use_tls = True
            ws_scheme = "wss"
        else:
            raise SahasraApiError(
                "INVALID_CONFIG",
                f"Unsupported WebSocket URL scheme {parsed.scheme!r} in {raw_url!r}",
                http_status=0,
            )

        host = parsed.hostname
        if not host:
            raise SahasraApiError(
                "INVALID_CONFIG",
                f"WebSocket URL is missing a hostname: {raw_url!r}",
                http_status=0,
            )
        try:
            port = parsed.port if parsed.port is not None else (443 if use_tls else 80)
        except ValueError as exc:
            raise SahasraApiError(
                "INVALID_CONFIG",
                f"Invalid port in WebSocket URL {raw_url!r}: {exc}",
                http_status=0,
            ) from exc

        effective_path = parsed.path or (path if path else "/")
        if not effective_path.startswith("/"):
            effective_path = f"/{effective_path}"
        merged_query = _merge_query_params(parsed.query, query)
        request_target = f"{effective_path}?{merged_query}" if merged_query else effective_path
        host_header = _format_host_header(host, port, use_tls)

        if raw_socket is not None:
            return _ResolvedWsTarget(
                unix_path=raw_socket,
                host=host,
                port=port,
                use_tls=False,
                host_header=host_header,
                request_target=request_target,
                display_url=f"unix://{raw_socket}{request_target}",
            )

        return _ResolvedWsTarget(
            unix_path=None,
            host=host,
            port=port,
            use_tls=use_tls,
            host_header=host_header,
            request_target=request_target,
            display_url=f"{ws_scheme}://{host_header}{request_target}",
        )

    effective_path = path if path else "/"
    if not effective_path.startswith("/"):
        effective_path = f"/{effective_path}"

    if raw_socket is not None:
        base_path = ""
        host_header = "localhost"
        if raw_base is not None:
            parsed_base = urlsplit(raw_base)
            if parsed_base.hostname:
                use_tls_base = parsed_base.scheme.lower() in ("https", "wss")
                try:
                    base_port = (
                        parsed_base.port
                        if parsed_base.port is not None
                        else (443 if use_tls_base else 80)
                    )
                except ValueError as exc:
                    raise SahasraApiError(
                        "INVALID_CONFIG",
                        f"Invalid port in base_url {raw_base!r}: {exc}",
                        http_status=0,
                    ) from exc
                host_header = _format_host_header(
                    parsed_base.hostname, base_port, use_tls_base
                )
            base_path = parsed_base.path or ""

        request_target = build_request_target(base_path, effective_path, query)
        return _ResolvedWsTarget(
            unix_path=raw_socket,
            host="localhost",
            port=0,
            use_tls=False,
            host_header=host_header,
            request_target=request_target,
            display_url=f"unix://{raw_socket}{request_target}",
        )

    assert raw_base is not None
    parsed = urlsplit(raw_base)
    scheme = parsed.scheme.lower()
    if scheme in ("ws", "http"):
        use_tls = False
        ws_scheme = "ws"
    elif scheme in ("wss", "https"):
        use_tls = True
        ws_scheme = "wss"
    else:
        raise SahasraApiError(
            "INVALID_CONFIG",
            f"Unsupported WebSocket base_url scheme {parsed.scheme!r} in {raw_base!r}",
            http_status=0,
        )

    host = parsed.hostname
    if not host:
        raise SahasraApiError(
            "INVALID_CONFIG",
            f"WebSocket base_url is missing a hostname: {raw_base!r}",
            http_status=0,
        )
    try:
        port = parsed.port if parsed.port is not None else (443 if use_tls else 80)
    except ValueError as exc:
        raise SahasraApiError(
            "INVALID_CONFIG",
            f"Invalid port in base_url {raw_base!r}: {exc}",
            http_status=0,
        ) from exc

    request_target = build_request_target(parsed.path or "", effective_path, query)
    host_header = _format_host_header(host, port, use_tls)
    return _ResolvedWsTarget(
        unix_path=None,
        host=host,
        port=port,
        use_tls=use_tls,
        host_header=host_header,
        request_target=request_target,
        display_url=f"{ws_scheme}://{host_header}{request_target}",
    )


def _compute_accept_key(sec_websocket_key: str) -> str:
    digest = hashlib.sha1((sec_websocket_key + WS_GUID).encode("ascii")).digest()
    return base64.b64encode(digest).decode("ascii")


def _build_handshake_request(
    target: _ResolvedWsTarget,
    *,
    sec_websocket_key: str,
    bearer_token: Optional[str],
    headers: Optional[Mapping[str, str]],
) -> bytes:
    if "\r" in target.request_target or "\n" in target.request_target:
        raise SahasraApiError(
            "INVALID_CONFIG",
            f"Invalid WebSocket request target: {target.request_target!r}",
            http_status=0,
        )

    lines = [
        f"GET {target.request_target} HTTP/1.1",
        f"Host: {target.host_header}",
        "Upgrade: websocket",
        "Connection: Upgrade",
        f"Sec-WebSocket-Key: {sec_websocket_key}",
        "Sec-WebSocket-Version: 13",
    ]

    has_auth = False
    if headers:
        for name, value in headers.items():
            name_str = str(name)
            val_str = str(value)
            _validate_header_component(name_str, val_str)
            lower = name_str.lower()
            if lower in _RESERVED_HANDSHAKE_HEADERS:
                continue
            if lower == "authorization":
                has_auth = True
            lines.append(f"{name_str}: {val_str}")

    if bearer_token and not has_auth:
        token_val = f"Bearer {bearer_token}"
        _validate_header_component("Authorization", token_val)
        lines.append(f"Authorization: {token_val}")

    lines.append("")
    lines.append("")
    return "\r\n".join(lines).encode("latin-1")


def _parse_http_response_head(
    head_bytes: bytes,
) -> tuple[int, str, dict[str, str], dict[str, str]]:
    try:
        head_text = head_bytes.decode("latin-1")
    except Exception as exc:
        raise SahasraApiError(
            "PROTOCOL_ERROR",
            f"Malformed HTTP upgrade response header encoding: {exc}",
            http_status=502,
        ) from exc

    lines = head_text.split("\r\n")
    if not lines or not lines[0]:
        raise SahasraApiError(
            "PROTOCOL_ERROR",
            "Empty HTTP status line during WebSocket handshake",
            http_status=502,
        )

    status_parts = lines[0].split(" ", 2)
    if len(status_parts) < 2 or not status_parts[0].upper().startswith("HTTP/"):
        raise SahasraApiError(
            "PROTOCOL_ERROR",
            f"Malformed HTTP status line during WebSocket handshake: {lines[0]!r}",
            http_status=502,
        )
    try:
        status_code = int(status_parts[1])
    except ValueError as exc:
        raise SahasraApiError(
            "PROTOCOL_ERROR",
            f"Invalid HTTP status code during WebSocket handshake: {lines[0]!r}",
            http_status=502,
        ) from exc

    reason = status_parts[2] if len(status_parts) > 2 else ""
    headers: dict[str, str] = {}
    headers_lower: dict[str, str] = {}

    for line in lines[1:]:
        if not line:
            continue
        if ":" not in line:
            continue
        name, val = line.split(":", 1)
        clean_name = name.strip()
        clean_val = val.strip()
        lower_name = clean_name.lower()
        if lower_name in headers_lower:
            headers_lower[lower_name] = f"{headers_lower[lower_name]}, {clean_val}"
            for existing_key in list(headers.keys()):
                if existing_key.lower() == lower_name:
                    headers[existing_key] = headers_lower[lower_name]
                    break
        else:
            headers[clean_name] = clean_val
            headers_lower[lower_name] = clean_val

    return status_code, reason, headers, headers_lower


def _validate_upgrade_response(
    headers_lower: Mapping[str, str],
    expected_accept: str,
) -> None:
    upgrade = headers_lower.get("upgrade", "").strip().lower()
    if upgrade != "websocket":
        raise SahasraApiError(
            "PROTOCOL_ERROR",
            f"WebSocket handshake missing or invalid Upgrade header: {upgrade!r}",
            http_status=502,
        )

    connection_tokens = {
        tok.strip().lower()
        for tok in headers_lower.get("connection", "").split(",")
        if tok.strip()
    }
    if "upgrade" not in connection_tokens:
        raise SahasraApiError(
            "PROTOCOL_ERROR",
            f"WebSocket handshake missing Upgrade token in Connection header: {headers_lower.get('connection', '')!r}",
            http_status=502,
        )

    actual_accept = headers_lower.get("sec-websocket-accept", "").strip()
    if actual_accept != expected_accept:
        raise SahasraApiError(
            "PROTOCOL_ERROR",
            "WebSocket handshake Sec-WebSocket-Accept mismatch",
            http_status=502,
            details={"expected": expected_accept, "actual": actual_accept},
        )


def _raise_http_upgrade_error(
    status_code: int,
    reason: str,
    headers: Mapping[str, str],
    raw_body_bytes: bytes,
) -> None:
    raw_body = raw_body_bytes.decode("utf-8", errors="replace")
    envelope: Optional[Mapping[str, Any]] = None
    stripped = raw_body.strip()
    if stripped:
        try:
            parsed = json.loads(stripped)
            if isinstance(parsed, Mapping):
                envelope = parsed
        except json.JSONDecodeError:
            envelope = None

    raise api_error_from_response(
        status_code,
        envelope=envelope,
        raw_body=raw_body,
        headers=headers,
        reason=reason,
    )


def _xor_mask(payload: bytes, mask_key: bytes) -> bytes:
    n = len(payload)
    if n == 0:
        return b""
    repeated = (mask_key * ((n // 4) + 1))[:n]
    masked_int = int.from_bytes(payload, "big") ^ int.from_bytes(repeated, "big")
    return masked_int.to_bytes(n, "big")


def _encode_client_frame(opcode: int, payload: bytes, *, fin: bool = True) -> bytes:
    if opcode >= 0x8 and len(payload) > 125:
        raise SahasraApiError(
            "INVALID_CONFIG",
            f"WebSocket control frame payload must be <= 125 bytes (got {len(payload)})",
            http_status=0,
        )

    first_byte = (0x80 if fin else 0x00) | (opcode & 0x0F)
    length = len(payload)
    if length < 126:
        header = struct.pack("!BB", first_byte, 0x80 | length)
    elif length < 65536:
        header = struct.pack("!BBH", first_byte, 0x80 | 126, length)
    else:
        header = struct.pack("!BBQ", first_byte, 0x80 | 127, length)

    mask_key = os.urandom(4)
    return header + mask_key + _xor_mask(payload, mask_key)


def _encode_close_payload(code: int, reason: str) -> bytes:
    reason_bytes = reason.encode("utf-8")[:123]
    return struct.pack("!H", code & 0xFFFF) + reason_bytes


def _parse_close_payload(payload: bytes) -> tuple[Optional[int], str]:
    if len(payload) >= 2:
        code = struct.unpack("!H", payload[:2])[0]
        reason = payload[2:].decode("utf-8", errors="replace")
        return code, reason
    return None, ""


class WebSocketClient:
    """Synchronous zero-dependency RFC 6455 WebSocket client over TCP/TLS or AF_UNIX."""

    def __init__(
        self,
        url: Optional[str] = None,
        *,
        base_url: Optional[str] = None,
        socket_path: Optional[str] = None,
        path: Optional[str] = None,
        query: Optional[Mapping[str, Any]] = None,
        bearer_token: Optional[str] = None,
        headers: Optional[Mapping[str, str]] = None,
        timeout: Optional[float] = 30.0,
    ) -> None:
        self._target = _resolve_ws_target(
            url=url,
            base_url=base_url,
            socket_path=socket_path,
            path=path,
            query=query,
        )
        self._bearer_token = bearer_token
        self._headers = dict(headers) if headers else {}
        self.timeout = timeout

        self._sock: Optional[socket.socket] = None
        self._buf = bytearray()
        self._buf_pos = 0
        self._closed = False
        self._close_sent = False
        self.close_code: Optional[int] = None
        self.close_reason: str = ""

    @property
    def closed(self) -> bool:
        return self._closed or self._sock is None

    def __enter__(self) -> WebSocketClient:
        if self._sock is None and not self._closed:
            self.connect()
        return self

    def __exit__(self, exc_type: Any, exc: Any, tb: Any) -> None:
        self.close()

    def connect(self) -> WebSocketClient:
        if self._sock is not None and not self._closed:
            return self

        self._closed = False
        self._close_sent = False
        self._buf.clear()
        self._buf_pos = 0

        sock = self._open_socket()
        self._sock = sock

        try:
            key = base64.b64encode(os.urandom(16)).decode("ascii")
            expected_accept = _compute_accept_key(key)
            req_bytes = _build_handshake_request(
                self._target,
                sec_websocket_key=key,
                bearer_token=self._bearer_token,
                headers=self._headers,
            )
            sock.sendall(req_bytes)

            head_bytes = self._read_http_head()
            status_code, reason, resp_headers, resp_headers_lower = (
                _parse_http_response_head(head_bytes)
            )
            if status_code != 101:
                body_bytes = self._read_http_error_body(status_code, resp_headers_lower)
                self._force_close_socket()
                _raise_http_upgrade_error(status_code, reason, resp_headers, body_bytes)

            _validate_upgrade_response(resp_headers_lower, expected_accept)
        except SahasraApiError:
            self._force_close_socket()
            raise
        except (socket.timeout, TimeoutError) as exc:
            self._force_close_socket()
            raise SahasraApiError(
                "PROTOCOL_ERROR",
                f"WebSocket handshake timed out for {self._target.display_url}",
                http_status=504,
                retryable=True,
            ) from exc
        except OSError as exc:
            self._force_close_socket()
            raise SahasraApiError(
                "PROTOCOL_ERROR",
                f"WebSocket transport error connecting to {self._target.display_url}: {exc}",
                http_status=0,
                retryable=True,
            ) from exc

        return self

    def _open_socket(self) -> socket.socket:
        try:
            if self._target.unix_path is not None:
                if not hasattr(socket, "AF_UNIX"):
                    raise SahasraApiError(
                        "INVALID_CONFIG",
                        "Unix Domain Sockets are not supported on this platform",
                        http_status=0,
                    )
                sock = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
                sock.settimeout(self.timeout)
                try:
                    sock.connect(self._target.unix_path)
                except Exception:
                    sock.close()
                    raise
                return sock

            sock = socket.create_connection(
                (self._target.host, self._target.port),
                timeout=self.timeout,
            )
            sock.settimeout(self.timeout)
            if self._target.use_tls:
                ctx = ssl.create_default_context()
                try:
                    sock = ctx.wrap_socket(sock, server_hostname=self._target.host)
                except Exception:
                    sock.close()
                    raise
            return sock
        except SahasraApiError:
            raise
        except (socket.timeout, TimeoutError) as exc:
            raise SahasraApiError(
                "PROTOCOL_ERROR",
                f"Timed out opening WebSocket connection to {self._target.display_url}",
                http_status=504,
                retryable=True,
            ) from exc
        except OSError as exc:
            raise SahasraApiError(
                "PROTOCOL_ERROR",
                f"Failed to connect WebSocket to {self._target.display_url}: {exc}",
                http_status=0,
                retryable=True,
            ) from exc

    def _force_close_socket(self) -> None:
        self._closed = True
        sock = self._sock
        self._sock = None
        if sock is not None:
            try:
                sock.close()
            except OSError:
                pass

    def _compact_buf(self) -> None:
        if self._buf_pos > 0:
            del self._buf[: self._buf_pos]
            self._buf_pos = 0

    def _read_http_head(self) -> bytes:
        assert self._sock is not None
        while True:
            idx = self._buf.find(b"\r\n\r\n", self._buf_pos)
            if idx != -1:
                head = bytes(self._buf[self._buf_pos : idx])
                self._buf_pos = idx + 4
                if self._buf_pos == len(self._buf):
                    self._buf.clear()
                    self._buf_pos = 0
                return head
            if len(self._buf) - self._buf_pos > _MAX_HANDSHAKE_HEADER_BYTES:
                raise SahasraApiError(
                    "PROTOCOL_ERROR",
                    "WebSocket HTTP upgrade response headers exceeded maximum size",
                    http_status=502,
                )
            chunk = self._sock.recv(4096)
            if not chunk:
                raise SahasraApiError(
                    "PROTOCOL_ERROR",
                    "Connection closed before completing WebSocket HTTP handshake",
                    http_status=502,
                    retryable=True,
                )
            self._buf.extend(chunk)

    def _read_line_crlf(self) -> bytes:
        assert self._sock is not None
        while True:
            idx = self._buf.find(b"\r\n", self._buf_pos)
            if idx != -1:
                line = bytes(self._buf[self._buf_pos : idx])
                self._buf_pos = idx + 2
                if self._buf_pos == len(self._buf):
                    self._buf.clear()
                    self._buf_pos = 0
                return line
            chunk = self._sock.recv(4096)
            if not chunk:
                remaining = bytes(self._buf[self._buf_pos :])
                self._buf.clear()
                self._buf_pos = 0
                return remaining
            self._buf.extend(chunk)

    def _read_http_error_body(
        self,
        status_code: int,
        headers_lower: Mapping[str, str],
    ) -> bytes:
        if status_code in (204, 304) or (100 <= status_code < 200):
            return b""

        transfer_encoding = headers_lower.get("transfer-encoding", "").lower()
        if "chunked" in transfer_encoding:
            out = bytearray()
            try:
                while len(out) < _MAX_ERROR_BODY_BYTES:
                    size_line = self._read_line_crlf().split(b";", 1)[0].strip()
                    if not size_line:
                        break
                    chunk_size = int(size_line, 16)
                    if chunk_size == 0:
                        break
                    data = self._recv_exact(min(chunk_size, _MAX_ERROR_BODY_BYTES - len(out)))
                    out.extend(data)
                    self._recv_exact(2)
            except Exception:
                pass
            return bytes(out)

        content_length_raw = headers_lower.get("content-length")
        if content_length_raw is not None:
            try:
                content_length = max(0, int(content_length_raw.strip()))
            except ValueError:
                content_length = 0
            if content_length == 0:
                return b""
            to_read = min(content_length, _MAX_ERROR_BODY_BYTES)
            try:
                return self._recv_exact(to_read)
            except Exception:
                out = bytes(self._buf[self._buf_pos : self._buf_pos + to_read])
                return out

        assert self._sock is not None
        out = bytearray(self._buf[self._buf_pos :])
        self._buf.clear()
        self._buf_pos = 0
        prev_timeout = self._sock.gettimeout()
        try:
            # Avoid hanging indefinitely if a server forgot Content-Length and kept the socket open.
            self._sock.settimeout(min(self.timeout, 1.0) if self.timeout else 1.0)
            while len(out) < _MAX_ERROR_BODY_BYTES:
                chunk = self._sock.recv(4096)
                if not chunk:
                    break
                out.extend(chunk)
        except OSError:
            pass
        finally:
            try:
                self._sock.settimeout(prev_timeout)
            except OSError:
                pass
        return bytes(out)

    def _recv_exact(self, n: int, *, allow_eof_at_start: bool = False) -> bytes:
        if n == 0:
            return b""
        assert self._sock is not None
        while len(self._buf) - self._buf_pos < n:
            self._compact_buf()
            need = n - len(self._buf)
            try:
                chunk = self._sock.recv(max(4096, need))
            except (socket.timeout, TimeoutError) as exc:
                raise SahasraApiError(
                    "PROTOCOL_ERROR",
                    f"WebSocket read timed out on {self._target.display_url}",
                    http_status=504,
                    retryable=True,
                ) from exc
            except OSError as exc:
                raise SahasraApiError(
                    "PROTOCOL_ERROR",
                    f"WebSocket read failed on {self._target.display_url}: {exc}",
                    http_status=0,
                    retryable=True,
                ) from exc

            if not chunk:
                if allow_eof_at_start and len(self._buf) == 0:
                    return b""
                raise SahasraApiError(
                    "PROTOCOL_ERROR",
                    "Unexpected EOF while reading WebSocket frame",
                    http_status=502,
                    retryable=True,
                )
            self._buf.extend(chunk)

        out = bytes(self._buf[self._buf_pos : self._buf_pos + n])
        self._buf_pos += n
        if self._buf_pos == len(self._buf):
            self._buf.clear()
            self._buf_pos = 0
        return out

    def _send_frame(self, opcode: int, payload: bytes, *, fin: bool = True) -> None:
        if self._sock is None or self._closed:
            raise SahasraApiError(
                "PROTOCOL_ERROR",
                "Cannot send WebSocket frame on a closed connection",
                http_status=0,
            )
        frame = _encode_client_frame(opcode, payload, fin=fin)
        try:
            self._sock.sendall(frame)
        except (socket.timeout, TimeoutError) as exc:
            raise SahasraApiError(
                "PROTOCOL_ERROR",
                f"WebSocket write timed out on {self._target.display_url}",
                http_status=504,
                retryable=True,
            ) from exc
        except OSError as exc:
            raise SahasraApiError(
                "PROTOCOL_ERROR",
                f"WebSocket write failed on {self._target.display_url}: {exc}",
                http_status=0,
                retryable=True,
            ) from exc

    def send_text(self, text: str) -> None:
        self._send_frame(OPCODE_TEXT, text.encode("utf-8"))

    def send_bytes(self, data: bytes) -> None:
        self._send_frame(OPCODE_BINARY, data)

    def send_json(self, payload: Any) -> None:
        self.send_text(json.dumps(payload, separators=(",", ":")))

    def ping(self, payload: bytes = b"") -> None:
        self._send_frame(OPCODE_PING, payload)

    def pong(self, payload: bytes = b"") -> None:
        self._send_frame(OPCODE_PONG, payload)

    def recv(self) -> Optional[Union[str, bytes]]:
        if self._sock is None or self._closed:
            return None

        frag_opcode: Optional[int] = None
        frag_chunks: list[bytes] = []

        while True:
            header = self._recv_exact(2, allow_eof_at_start=(frag_opcode is None))
            if not header:
                self._force_close_socket()
                return None

            b0, b1 = header[0], header[1]
            fin = bool(b0 & 0x80)
            rsv = b0 & 0x70
            if rsv != 0:
                self._force_close_socket()
                raise SahasraApiError(
                    "PROTOCOL_ERROR",
                    f"Unsupported non-zero WebSocket RSV bits: 0x{rsv:x}",
                    http_status=502,
                )

            opcode = b0 & 0x0F
            masked = bool(b1 & 0x80)
            length = b1 & 0x7F

            if length == 126:
                length = struct.unpack("!H", self._recv_exact(2))[0]
            elif length == 127:
                length = struct.unpack("!Q", self._recv_exact(8))[0]
                if length >= (1 << 63):
                    self._force_close_socket()
                    raise SahasraApiError(
                        "PROTOCOL_ERROR",
                        "Invalid 64-bit WebSocket payload length with MSB set",
                        http_status=502,
                    )

            if length > _MAX_FRAME_PAYLOAD_BYTES:
                self._force_close_socket()
                raise SahasraApiError(
                    "PROTOCOL_ERROR",
                    f"WebSocket frame payload length {length} exceeds maximum allowed size",
                    http_status=502,
                )

            mask_key = self._recv_exact(4) if masked else b""
            payload = self._recv_exact(length)
            if masked:
                payload = _xor_mask(payload, mask_key)

            # Control frames may appear between fragmented data frames.
            if opcode >= 0x8:
                if not fin or len(payload) > 125:
                    self._force_close_socket()
                    raise SahasraApiError(
                        "PROTOCOL_ERROR",
                        "Received invalid fragmented or oversized WebSocket control frame",
                        http_status=502,
                    )

                if opcode == OPCODE_PING:
                    self._send_frame(OPCODE_PONG, payload)
                    continue

                if opcode == OPCODE_PONG:
                    continue

                if opcode == OPCODE_CLOSE:
                    code, reason = _parse_close_payload(payload)
                    self.close_code = code
                    self.close_reason = reason
                    if not self._close_sent and self._sock is not None:
                        reply_payload = (
                            struct.pack("!H", code) if code is not None else b""
                        )
                        try:
                            self._close_sent = True
                            self._sock.sendall(
                                _encode_client_frame(OPCODE_CLOSE, reply_payload)
                            )
                        except OSError:
                            pass
                    self._force_close_socket()
                    return None

                self._force_close_socket()
                raise SahasraApiError(
                    "PROTOCOL_ERROR",
                    f"Unsupported WebSocket control opcode: 0x{opcode:x}",
                    http_status=502,
                )

            if opcode in (OPCODE_TEXT, OPCODE_BINARY):
                if frag_opcode is not None:
                    self._force_close_socket()
                    raise SahasraApiError(
                        "PROTOCOL_ERROR",
                        "Received new WebSocket data frame while fragmented message is incomplete",
                        http_status=502,
                    )
                if fin:
                    if opcode == OPCODE_TEXT:
                        try:
                            return payload.decode("utf-8")
                        except UnicodeDecodeError as exc:
                            raise SahasraApiError(
                                "PROTOCOL_ERROR",
                                f"Invalid UTF-8 in WebSocket text frame: {exc}",
                                http_status=502,
                            ) from exc
                    return payload
                frag_opcode = opcode
                frag_chunks = [payload]
                continue

            if opcode == OPCODE_CONT:
                if frag_opcode is None:
                    self._force_close_socket()
                    raise SahasraApiError(
                        "PROTOCOL_ERROR",
                        "Received unexpected WebSocket continuation frame",
                        http_status=502,
                    )
                frag_chunks.append(payload)
                if fin:
                    combined = b"".join(frag_chunks)
                    final_opcode = frag_opcode
                    frag_opcode = None
                    frag_chunks = []
                    if final_opcode == OPCODE_TEXT:
                        try:
                            return combined.decode("utf-8")
                        except UnicodeDecodeError as exc:
                            raise SahasraApiError(
                                "PROTOCOL_ERROR",
                                f"Invalid UTF-8 in fragmented WebSocket text message: {exc}",
                                http_status=502,
                            ) from exc
                    return combined
                continue

            self._force_close_socket()
            raise SahasraApiError(
                "PROTOCOL_ERROR",
                f"Unsupported WebSocket data opcode: 0x{opcode:x}",
                http_status=502,
            )

    def close(self, code: int = 1000, reason: str = "") -> None:
        if self._sock is not None and not self._closed and not self._close_sent:
            self._close_sent = True
            try:
                self._sock.sendall(
                    _encode_client_frame(
                        OPCODE_CLOSE, _encode_close_payload(code, reason)
                    )
                )
            except OSError:
                pass
        self._force_close_socket()


class AsyncWebSocketClient:
    """Asyncio zero-dependency RFC 6455 WebSocket client over TCP/TLS or AF_UNIX."""

    def __init__(
        self,
        url: Optional[str] = None,
        *,
        base_url: Optional[str] = None,
        socket_path: Optional[str] = None,
        path: Optional[str] = None,
        query: Optional[Mapping[str, Any]] = None,
        bearer_token: Optional[str] = None,
        headers: Optional[Mapping[str, str]] = None,
        timeout: Optional[float] = 30.0,
    ) -> None:
        self._target = _resolve_ws_target(
            url=url,
            base_url=base_url,
            socket_path=socket_path,
            path=path,
            query=query,
        )
        self._bearer_token = bearer_token
        self._headers = dict(headers) if headers else {}
        self.timeout = timeout

        self._reader: Optional[asyncio.StreamReader] = None
        self._writer: Optional[asyncio.StreamWriter] = None
        self._closed = False
        self._close_sent = False
        self.close_code: Optional[int] = None
        self.close_reason: str = ""

    @property
    def closed(self) -> bool:
        return self._closed or self._writer is None

    async def __aenter__(self) -> AsyncWebSocketClient:
        if self._writer is None and not self._closed:
            await self.connect()
        return self

    async def __aexit__(self, exc_type: Any, exc: Any, tb: Any) -> None:
        await self.close()

    async def connect(self) -> AsyncWebSocketClient:
        if self._writer is not None and not self._closed:
            return self

        self._closed = False
        self._close_sent = False

        reader, writer = await self._open_streams()
        self._reader = reader
        self._writer = writer

        try:
            key = base64.b64encode(os.urandom(16)).decode("ascii")
            expected_accept = _compute_accept_key(key)
            req_bytes = _build_handshake_request(
                self._target,
                sec_websocket_key=key,
                bearer_token=self._bearer_token,
                headers=self._headers,
            )
            writer.write(req_bytes)
            await self._with_timeout(writer.drain())

            head_bytes = await self._read_http_head()
            status_code, reason, resp_headers, resp_headers_lower = (
                _parse_http_response_head(head_bytes)
            )
            if status_code != 101:
                body_bytes = await self._read_http_error_body(
                    status_code, resp_headers_lower
                )
                await self._force_close_streams()
                _raise_http_upgrade_error(status_code, reason, resp_headers, body_bytes)

            _validate_upgrade_response(resp_headers_lower, expected_accept)
        except SahasraApiError:
            await self._force_close_streams()
            raise
        except (asyncio.TimeoutError, TimeoutError) as exc:
            await self._force_close_streams()
            raise SahasraApiError(
                "PROTOCOL_ERROR",
                f"WebSocket handshake timed out for {self._target.display_url}",
                http_status=504,
                retryable=True,
            ) from exc
        except OSError as exc:
            await self._force_close_streams()
            raise SahasraApiError(
                "PROTOCOL_ERROR",
                f"WebSocket transport error connecting to {self._target.display_url}: {exc}",
                http_status=0,
                retryable=True,
            ) from exc

        return self

    async def _with_timeout(self, awaitable: Any) -> Any:
        if self.timeout is not None:
            return await asyncio.wait_for(awaitable, timeout=self.timeout)
        return await awaitable

    async def _open_streams(
        self,
    ) -> tuple[asyncio.StreamReader, asyncio.StreamWriter]:
        try:
            if self._target.unix_path is not None:
                if not hasattr(asyncio, "open_unix_connection"):
                    raise SahasraApiError(
                        "INVALID_CONFIG",
                        "Unix Domain Sockets are not supported on this platform",
                        http_status=0,
                    )
                return await self._with_timeout(
                    asyncio.open_unix_connection(
                        self._target.unix_path,
                        limit=_MAX_HANDSHAKE_HEADER_BYTES,
                    )
                )

            ssl_ctx = ssl.create_default_context() if self._target.use_tls else None
            return await self._with_timeout(
                asyncio.open_connection(
                    self._target.host,
                    self._target.port,
                    ssl=ssl_ctx,
                    server_hostname=self._target.host if self._target.use_tls else None,
                    limit=_MAX_HANDSHAKE_HEADER_BYTES,
                )
            )
        except SahasraApiError:
            raise
        except (asyncio.TimeoutError, TimeoutError) as exc:
            raise SahasraApiError(
                "PROTOCOL_ERROR",
                f"Timed out opening WebSocket connection to {self._target.display_url}",
                http_status=504,
                retryable=True,
            ) from exc
        except OSError as exc:
            raise SahasraApiError(
                "PROTOCOL_ERROR",
                f"Failed to connect WebSocket to {self._target.display_url}: {exc}",
                http_status=0,
                retryable=True,
            ) from exc

    async def _force_close_streams(self) -> None:
        self._closed = True
        writer = self._writer
        self._writer = None
        self._reader = None
        if writer is not None:
            try:
                writer.close()
                await writer.wait_closed()
            except Exception:
                pass

    async def _read_http_head(self) -> bytes:
        assert self._reader is not None
        try:
            raw = await self._with_timeout(self._reader.readuntil(b"\r\n\r\n"))
            return raw[:-4]
        except asyncio.LimitOverrunError as exc:
            raise SahasraApiError(
                "PROTOCOL_ERROR",
                "WebSocket HTTP upgrade response headers exceeded maximum size",
                http_status=502,
            ) from exc
        except asyncio.IncompleteReadError as exc:
            raise SahasraApiError(
                "PROTOCOL_ERROR",
                "Connection closed before completing WebSocket HTTP handshake",
                http_status=502,
                retryable=True,
            ) from exc

    async def _read_http_error_body(
        self,
        status_code: int,
        headers_lower: Mapping[str, str],
    ) -> bytes:
        assert self._reader is not None
        if status_code in (204, 304) or (100 <= status_code < 200):
            return b""

        transfer_encoding = headers_lower.get("transfer-encoding", "").lower()
        if "chunked" in transfer_encoding:
            out = bytearray()
            try:
                while len(out) < _MAX_ERROR_BODY_BYTES:
                    size_line = await self._with_timeout(self._reader.readline())
                    if not size_line:
                        break
                    chunk_size_str = size_line.split(b";", 1)[0].strip()
                    if not chunk_size_str:
                        break
                    chunk_size = int(chunk_size_str, 16)
                    if chunk_size == 0:
                        break
                    chunk = await self._with_timeout(
                        self._reader.readexactly(
                            min(chunk_size, _MAX_ERROR_BODY_BYTES - len(out))
                        )
                    )
                    out.extend(chunk)
                    await self._with_timeout(self._reader.readexactly(2))
            except Exception:
                pass
            return bytes(out)

        content_length_raw = headers_lower.get("content-length")
        if content_length_raw is not None:
            try:
                content_length = max(0, int(content_length_raw.strip()))
            except ValueError:
                content_length = 0
            if content_length == 0:
                return b""
            to_read = min(content_length, _MAX_ERROR_BODY_BYTES)
            try:
                return await self._with_timeout(self._reader.readexactly(to_read))
            except asyncio.IncompleteReadError as exc:
                return exc.partial
            except Exception:
                return b""

        out = bytearray()
        read_timeout = min(self.timeout, 1.0) if self.timeout else 1.0
        try:
            while len(out) < _MAX_ERROR_BODY_BYTES:
                chunk = await asyncio.wait_for(
                    self._reader.read(4096), timeout=read_timeout
                )
                if not chunk:
                    break
                out.extend(chunk)
        except Exception:
            pass
        return bytes(out)

    async def _recv_exact(self, n: int, *, allow_eof_at_start: bool = False) -> bytes:
        if n == 0:
            return b""
        assert self._reader is not None
        try:
            return await self._with_timeout(self._reader.readexactly(n))
        except asyncio.IncompleteReadError as exc:
            if allow_eof_at_start and len(exc.partial) == 0:
                return b""
            raise SahasraApiError(
                "PROTOCOL_ERROR",
                "Unexpected EOF while reading WebSocket frame",
                http_status=502,
                retryable=True,
            ) from exc
        except (asyncio.TimeoutError, TimeoutError) as exc:
            raise SahasraApiError(
                "PROTOCOL_ERROR",
                f"WebSocket read timed out on {self._target.display_url}",
                http_status=504,
                retryable=True,
            ) from exc
        except OSError as exc:
            raise SahasraApiError(
                "PROTOCOL_ERROR",
                f"WebSocket read failed on {self._target.display_url}: {exc}",
                http_status=0,
                retryable=True,
            ) from exc

    async def _send_frame(
        self, opcode: int, payload: bytes, *, fin: bool = True
    ) -> None:
        if self._writer is None or self._closed:
            raise SahasraApiError(
                "PROTOCOL_ERROR",
                "Cannot send WebSocket frame on a closed connection",
                http_status=0,
            )
        frame = _encode_client_frame(opcode, payload, fin=fin)
        try:
            self._writer.write(frame)
            await self._with_timeout(self._writer.drain())
        except (asyncio.TimeoutError, TimeoutError) as exc:
            raise SahasraApiError(
                "PROTOCOL_ERROR",
                f"WebSocket write timed out on {self._target.display_url}",
                http_status=504,
                retryable=True,
            ) from exc
        except OSError as exc:
            raise SahasraApiError(
                "PROTOCOL_ERROR",
                f"WebSocket write failed on {self._target.display_url}: {exc}",
                http_status=0,
                retryable=True,
            ) from exc

    async def send_text(self, text: str) -> None:
        await self._send_frame(OPCODE_TEXT, text.encode("utf-8"))

    async def send_bytes(self, data: bytes) -> None:
        await self._send_frame(OPCODE_BINARY, data)

    async def send_json(self, payload: Any) -> None:
        await self.send_text(json.dumps(payload, separators=(",", ":")))

    async def ping(self, payload: bytes = b"") -> None:
        await self._send_frame(OPCODE_PING, payload)

    async def pong(self, payload: bytes = b"") -> None:
        await self._send_frame(OPCODE_PONG, payload)

    async def recv(self) -> Optional[Union[str, bytes]]:
        if self._reader is None or self._closed:
            return None

        frag_opcode: Optional[int] = None
        frag_chunks: list[bytes] = []

        while True:
            header = await self._recv_exact(2, allow_eof_at_start=(frag_opcode is None))
            if not header:
                await self._force_close_streams()
                return None

            b0, b1 = header[0], header[1]
            fin = bool(b0 & 0x80)
            rsv = b0 & 0x70
            if rsv != 0:
                await self._force_close_streams()
                raise SahasraApiError(
                    "PROTOCOL_ERROR",
                    f"Unsupported non-zero WebSocket RSV bits: 0x{rsv:x}",
                    http_status=502,
                )

            opcode = b0 & 0x0F
            masked = bool(b1 & 0x80)
            length = b1 & 0x7F

            if length == 126:
                length = struct.unpack("!H", await self._recv_exact(2))[0]
            elif length == 127:
                length = struct.unpack("!Q", await self._recv_exact(8))[0]
                if length >= (1 << 63):
                    await self._force_close_streams()
                    raise SahasraApiError(
                        "PROTOCOL_ERROR",
                        "Invalid 64-bit WebSocket payload length with MSB set",
                        http_status=502,
                    )

            if length > _MAX_FRAME_PAYLOAD_BYTES:
                await self._force_close_streams()
                raise SahasraApiError(
                    "PROTOCOL_ERROR",
                    f"WebSocket frame payload length {length} exceeds maximum allowed size",
                    http_status=502,
                )

            mask_key = await self._recv_exact(4) if masked else b""
            payload = await self._recv_exact(length)
            if masked:
                payload = _xor_mask(payload, mask_key)

            if opcode >= 0x8:
                if not fin or len(payload) > 125:
                    await self._force_close_streams()
                    raise SahasraApiError(
                        "PROTOCOL_ERROR",
                        "Received invalid fragmented or oversized WebSocket control frame",
                        http_status=502,
                    )

                if opcode == OPCODE_PING:
                    await self._send_frame(OPCODE_PONG, payload)
                    continue

                if opcode == OPCODE_PONG:
                    continue

                if opcode == OPCODE_CLOSE:
                    code, reason = _parse_close_payload(payload)
                    self.close_code = code
                    self.close_reason = reason
                    if not self._close_sent and self._writer is not None:
                        reply_payload = (
                            struct.pack("!H", code) if code is not None else b""
                        )
                        try:
                            self._close_sent = True
                            self._writer.write(
                                _encode_client_frame(OPCODE_CLOSE, reply_payload)
                            )
                            await self._with_timeout(self._writer.drain())
                        except Exception:
                            pass
                    await self._force_close_streams()
                    return None

                await self._force_close_streams()
                raise SahasraApiError(
                    "PROTOCOL_ERROR",
                    f"Unsupported WebSocket control opcode: 0x{opcode:x}",
                    http_status=502,
                )

            if opcode in (OPCODE_TEXT, OPCODE_BINARY):
                if frag_opcode is not None:
                    await self._force_close_streams()
                    raise SahasraApiError(
                        "PROTOCOL_ERROR",
                        "Received new WebSocket data frame while fragmented message is incomplete",
                        http_status=502,
                    )
                if fin:
                    if opcode == OPCODE_TEXT:
                        try:
                            return payload.decode("utf-8")
                        except UnicodeDecodeError as exc:
                            raise SahasraApiError(
                                "PROTOCOL_ERROR",
                                f"Invalid UTF-8 in WebSocket text frame: {exc}",
                                http_status=502,
                            ) from exc
                    return payload
                frag_opcode = opcode
                frag_chunks = [payload]
                continue

            if opcode == OPCODE_CONT:
                if frag_opcode is None:
                    await self._force_close_streams()
                    raise SahasraApiError(
                        "PROTOCOL_ERROR",
                        "Received unexpected WebSocket continuation frame",
                        http_status=502,
                    )
                frag_chunks.append(payload)
                if fin:
                    combined = b"".join(frag_chunks)
                    final_opcode = frag_opcode
                    frag_opcode = None
                    frag_chunks = []
                    if final_opcode == OPCODE_TEXT:
                        try:
                            return combined.decode("utf-8")
                        except UnicodeDecodeError as exc:
                            raise SahasraApiError(
                                "PROTOCOL_ERROR",
                                f"Invalid UTF-8 in fragmented WebSocket text message: {exc}",
                                http_status=502,
                            ) from exc
                    return combined
                continue

            await self._force_close_streams()
            raise SahasraApiError(
                "PROTOCOL_ERROR",
                f"Unsupported WebSocket data opcode: 0x{opcode:x}",
                http_status=502,
            )

    async def close(self, code: int = 1000, reason: str = "") -> None:
        try:
            if self._writer is not None and not self._closed and not self._close_sent:
                self._close_sent = True
                try:
                    self._writer.write(
                        _encode_client_frame(
                            OPCODE_CLOSE, _encode_close_payload(code, reason)
                        )
                    )
                    await self._with_timeout(self._writer.drain())
                except Exception:
                    pass
        finally:
            await self._force_close_streams()


def _decode_ws_text_frame(msg: Union[str, bytes], label: str) -> str:
    if isinstance(msg, str):
        return msg
    try:
        return msg.decode("utf-8")
    except UnicodeDecodeError as exc:
        raise SahasraApiError(
            "PROTOCOL_ERROR",
            f"Invalid UTF-8 in {label} WebSocket frame: {exc}",
            http_status=502,
        ) from exc


def _build_subscribe_payload(
    topics: Optional[Sequence[str]],
    hand_ids: Optional[Sequence[str]],
) -> Optional[dict[str, Any]]:
    if topics is None and hand_ids is None:
        return None
    payload: dict[str, Any] = {"type": "subscribe"}
    if topics is not None:
        payload["topics"] = list(topics)
    if hand_ids is not None:
        payload["hand_ids"] = list(hand_ids)
    return payload


def _build_screencast_query(
    *,
    fps: Optional[int],
    quality: Optional[int],
    max_width: Optional[int],
    max_height: Optional[int],
) -> Optional[dict[str, Any]]:
    query: dict[str, Any] = {}
    if fps is not None:
        query["fps"] = fps
    if quality is not None:
        query["quality"] = quality
    if max_width is not None:
        query["max_width"] = max_width
    if max_height is not None:
        query["max_height"] = max_height
    return query or None


def subscribe_events(
    *,
    base_url: Optional[str] = None,
    socket_path: Optional[str] = None,
    url: Optional[str] = None,
    bearer_token: Optional[str] = None,
    headers: Optional[Mapping[str, str]] = None,
    topics: Optional[Sequence[str]] = None,
    hand_ids: Optional[Sequence[str]] = None,
    timeout: float = 30.0,
) -> Iterator[DaemonEvent]:
    """Subscribes synchronously to `GET /v1/events` and yields typed `DaemonEvent` items."""
    client = WebSocketClient(
        url=url,
        base_url=base_url,
        socket_path=socket_path,
        path="/v1/events",
        bearer_token=bearer_token,
        headers=headers,
        timeout=timeout,
    )
    subscribe_frame = _build_subscribe_payload(topics, hand_ids)

    def _iterator() -> Iterator[DaemonEvent]:
        with client as ws:
            if subscribe_frame is not None:
                ws.send_json(subscribe_frame)
            while True:
                msg = ws.recv()
                if msg is None:
                    break
                yield parse_daemon_event(_decode_ws_text_frame(msg, "event"))

    return _iterator()


def subscribe_screencast(
    hand_id: str,
    *,
    base_url: Optional[str] = None,
    socket_path: Optional[str] = None,
    url: Optional[str] = None,
    bearer_token: Optional[str] = None,
    headers: Optional[Mapping[str, str]] = None,
    fps: Optional[int] = None,
    quality: Optional[int] = None,
    max_width: Optional[int] = None,
    max_height: Optional[int] = None,
    timeout: float = 30.0,
) -> Iterator[ScreencastWireFrame]:
    """Subscribes synchronously to `GET /v1/hands/{id}/stream` and yields `ScreencastWireFrame` items."""
    encoded_id = encode_path_segment(hand_id, "hand_id")
    query = _build_screencast_query(
        fps=fps,
        quality=quality,
        max_width=max_width,
        max_height=max_height,
    )
    client = WebSocketClient(
        url=url,
        base_url=base_url,
        socket_path=socket_path,
        path=f"/v1/hands/{encoded_id}/stream",
        query=query,
        bearer_token=bearer_token,
        headers=headers,
        timeout=timeout,
    )

    def _iterator() -> Iterator[ScreencastWireFrame]:
        with client as ws:
            while True:
                msg = ws.recv()
                if msg is None:
                    break
                yield parse_screencast_frame(_decode_ws_text_frame(msg, "screencast"))

    return _iterator()


def async_subscribe_events(
    *,
    base_url: Optional[str] = None,
    socket_path: Optional[str] = None,
    url: Optional[str] = None,
    bearer_token: Optional[str] = None,
    headers: Optional[Mapping[str, str]] = None,
    topics: Optional[Sequence[str]] = None,
    hand_ids: Optional[Sequence[str]] = None,
    timeout: float = 30.0,
) -> AsyncIterator[DaemonEvent]:
    """Subscribes asynchronously to `GET /v1/events` and yields typed `DaemonEvent` items."""
    client = AsyncWebSocketClient(
        url=url,
        base_url=base_url,
        socket_path=socket_path,
        path="/v1/events",
        bearer_token=bearer_token,
        headers=headers,
        timeout=timeout,
    )
    subscribe_frame = _build_subscribe_payload(topics, hand_ids)

    async def _iterator() -> AsyncIterator[DaemonEvent]:
        async with client as ws:
            if subscribe_frame is not None:
                await ws.send_json(subscribe_frame)
            while True:
                msg = await ws.recv()
                if msg is None:
                    break
                yield parse_daemon_event(_decode_ws_text_frame(msg, "event"))

    return _iterator()


def async_subscribe_screencast(
    hand_id: str,
    *,
    base_url: Optional[str] = None,
    socket_path: Optional[str] = None,
    url: Optional[str] = None,
    bearer_token: Optional[str] = None,
    headers: Optional[Mapping[str, str]] = None,
    fps: Optional[int] = None,
    quality: Optional[int] = None,
    max_width: Optional[int] = None,
    max_height: Optional[int] = None,
    timeout: float = 30.0,
) -> AsyncIterator[ScreencastWireFrame]:
    """Subscribes asynchronously to `GET /v1/hands/{id}/stream` and yields `ScreencastWireFrame` items."""
    encoded_id = encode_path_segment(hand_id, "hand_id")
    query = _build_screencast_query(
        fps=fps,
        quality=quality,
        max_width=max_width,
        max_height=max_height,
    )
    client = AsyncWebSocketClient(
        url=url,
        base_url=base_url,
        socket_path=socket_path,
        path=f"/v1/hands/{encoded_id}/stream",
        query=query,
        bearer_token=bearer_token,
        headers=headers,
        timeout=timeout,
    )

    async def _iterator() -> AsyncIterator[ScreencastWireFrame]:
        async with client as ws:
            while True:
                msg = await ws.recv()
                if msg is None:
                    break
                yield parse_screencast_frame(_decode_ws_text_frame(msg, "screencast"))

    return _iterator()


__all__ = [
    "WS_GUID",
    "OPCODE_CONT",
    "OPCODE_TEXT",
    "OPCODE_BINARY",
    "OPCODE_CLOSE",
    "OPCODE_PING",
    "OPCODE_PONG",
    "WebSocketClient",
    "AsyncWebSocketClient",
    "subscribe_events",
    "subscribe_screencast",
    "async_subscribe_events",
    "async_subscribe_screencast",
]
