"""Comprehensive RFC 6455 WebSocket (TCP + UDS) and AI Agent Tool tests for `sahasra_sdk`.

Uses Python 3.10+ standard library only (`unittest`, `socket`, `threading`,
`tempfile`, `asyncio`, `hashlib`, `base64`, `struct`, `json`, `urllib.parse`).
"""

from __future__ import annotations

import base64
import hashlib
import json
from pathlib import Path
import socket
import struct
import sys
import tempfile
import threading
import unittest
from typing import Any, Callable, Optional
from urllib.parse import parse_qs, urlsplit

_SDK_ROOT = str(Path(__file__).resolve().parent.parent)
if _SDK_ROOT not in sys.path:
    sys.path.insert(0, _SDK_ROOT)

from sahasra_sdk import (
    AsyncSahasraClient,
    AsyncWebSocketClient,
    AuditLoggedEvent,
    CursorMovedEvent,
    HandStateChangedEvent,
    RamPressureWarningEvent,
    SahasraApiError,
    SahasraClient,
    ScreencastFrameEvent,
    ScreencastWireFrame,
    TakeoverRequestedEvent,
    WebSocketClient,
    act_check,
    act_clear,
    act_double_click,
    act_drag,
    act_fill,
    act_focus,
    act_uncheck,
    async_dispatch_tool_call,
    async_record_script_tool,
    async_run_script_tool,
    async_subscribe_events,
    async_subscribe_screencast,
    dispatch_tool_call,
    get_anthropic_tool_schemas,
    get_mcp_tool_descriptors,
    get_openai_tool_schemas,
    parse_daemon_event,
    parse_screencast_frame,
    record_script_tool,
    run_script_tool,
    subscribe_events,
    subscribe_screencast,
)
from sahasra_sdk.tools import (
    ALL_READ_ONLY_TOOL_NAMES,
    CANONICAL_TOOL_NAMES,
    EXTENDED_READ_ONLY_TOOL_NAMES,
    EXTENDED_TOOL_NAMES,
    READ_ONLY_TOOL_NAMES,
    normalize_action_step,
)

try:
    from .test_client import NOW_ISO, _LocalHTTPServerFixture
except ImportError:
    from test_client import NOW_ISO, _LocalHTTPServerFixture  # type: ignore[no-redef]


WS_GUID = "258EAFA5-E914-47DA-95CA-C5AB0DC85B11"

OPCODE_CONT = 0x0
OPCODE_TEXT = 0x1
OPCODE_BINARY = 0x2
OPCODE_CLOSE = 0x8
OPCODE_PING = 0x9
OPCODE_PONG = 0xA


def _ws_accept(key: str) -> str:
    return base64.b64encode(
        hashlib.sha1((key + WS_GUID).encode("ascii")).digest()
    ).decode("ascii")


def _encode_server_frame(
    opcode: int,
    payload: bytes,
    *,
    fin: bool = True,
) -> bytes:
    """Encode an unmasked RFC 6455 server-to-client WebSocket frame."""
    first = (0x80 if fin else 0x00) | (opcode & 0x0F)
    length = len(payload)
    if length < 126:
        header = struct.pack("!BB", first, length)
    elif length < 65536:
        header = struct.pack("!BBH", first, 126, length)
    else:
        header = struct.pack("!BBQ", first, 127, length)
    return header + payload


def _recv_exact(conn: socket.socket, n: int) -> bytes:
    buf = bytearray()
    while len(buf) < n:
        chunk = conn.recv(n - len(buf))
        if not chunk:
            raise EOFError("Client socket closed mid-frame")
        buf.extend(chunk)
    return bytes(buf)


def _read_client_frame(conn: socket.socket) -> tuple[bool, int, bool, bytes]:
    """Read and unmask a single RFC 6455 client-to-server frame."""
    hdr = _recv_exact(conn, 2)
    b0, b1 = hdr[0], hdr[1]
    fin = bool(b0 & 0x80)
    opcode = b0 & 0x0F
    masked = bool(b1 & 0x80)
    length = b1 & 0x7F
    if length == 126:
        length = struct.unpack("!H", _recv_exact(conn, 2))[0]
    elif length == 127:
        length = struct.unpack("!Q", _recv_exact(conn, 8))[0]
    mask_key = _recv_exact(conn, 4) if masked else b""
    payload = _recv_exact(conn, length)
    if masked and payload:
        payload = bytes(b ^ mask_key[i % 4] for i, b in enumerate(payload))
    return fin, opcode, masked, payload


class _MockWSServer:
    """Real local stdlib RFC 6455 WebSocket server supporting both TCP and AF_UNIX."""

    def __init__(
        self,
        handler: Callable[[socket.socket, dict[str, Any]], None],
        *,
        unix: bool = False,
    ) -> None:
        self._handler = handler
        self._unix = unix
        self._stop = threading.Event()
        self.received_handshakes: list[dict[str, Any]] = []
        self.errors: list[BaseException] = []
        self._lock = threading.Lock()
        self._tmpdir: Optional[tempfile.TemporaryDirectory[str]] = None
        self.socket_path: Optional[str] = None
        self.port: int = 0
        self.base_url: Optional[str] = None

        if unix:
            self._tmpdir = tempfile.TemporaryDirectory(prefix="sahasra_ws_uds_")
            self.socket_path = str(Path(self._tmpdir.name) / "ws.sock")
            self._sock = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
            self._sock.bind(self.socket_path)
            self._sock.listen(16)
        else:
            self._sock = socket.socket(socket.AF_INET, socket.SOCK_STREAM)
            self._sock.setsockopt(socket.SOL_SOCKET, socket.SO_REUSEADDR, 1)
            self._sock.bind(("127.0.0.1", 0))
            self._sock.listen(16)
            self.port = self._sock.getsockname()[1]
            self.base_url = f"http://127.0.0.1:{self.port}"

        self._sock.settimeout(0.01)
        self._thread = threading.Thread(target=self._accept_loop, daemon=True)
        self._client_threads: list[threading.Thread] = []

    def start(self) -> _MockWSServer:
        self._thread.start()
        return self

    def close(self) -> None:
        self._stop.set()
        try:
            self._sock.close()
        except OSError:
            pass
        self._thread.join(timeout=3.0)
        for t in self._client_threads:
            t.join(timeout=2.0)
        if self._tmpdir is not None:
            self._tmpdir.cleanup()

    def _accept_loop(self) -> None:
        while not self._stop.is_set():
            try:
                conn, _ = self._sock.accept()
            except socket.timeout:
                continue
            except OSError:
                break
            t = threading.Thread(target=self._serve_client, args=(conn,), daemon=True)
            self._client_threads.append(t)
            t.start()

    def _serve_client(self, conn: socket.socket) -> None:
        conn.settimeout(5.0)
        try:
            raw = bytearray()
            while b"\r\n\r\n" not in raw:
                chunk = conn.recv(4096)
                if not chunk:
                    return
                raw.extend(chunk)
            head_end = raw.index(b"\r\n\r\n")
            head_text = raw[:head_end].decode("latin-1")
            lines = head_text.split("\r\n")
            req_parts = lines[0].split(" ")
            method = req_parts[0]
            target = req_parts[1]
            parsed = urlsplit(target)
            headers: dict[str, str] = {}
            for line in lines[1:]:
                if ":" in line:
                    k, v = line.split(":", 1)
                    headers[k.strip().lower()] = v.strip()

            info = {
                "method": method,
                "target": target,
                "path": parsed.path,
                "query": parse_qs(parsed.query, keep_blank_values=True),
                "headers": headers,
            }
            with self._lock:
                self.received_handshakes.append(info)

            self._handler(conn, info)
        except BaseException as exc:  # noqa: BLE001
            with self._lock:
                self.errors.append(exc)
        finally:
            try:
                conn.close()
            except OSError:
                pass


def _accept_ws_handshake(conn: socket.socket, info: dict[str, Any]) -> None:
    key = info["headers"]["sec-websocket-key"]
    accept = _ws_accept(key)
    resp = (
        "HTTP/1.1 101 Switching Protocols\r\n"
        "Upgrade: websocket\r\n"
        "Connection: Upgrade\r\n"
        f"Sec-WebSocket-Accept: {accept}\r\n"
        "\r\n"
    ).encode("latin-1")
    conn.sendall(resp)


def _all_six_daemon_event_payloads() -> list[dict[str, Any]]:
    return [
        {
            "type": "hand_state_changed",
            "hand_id": "h1",
            "from": "starting",
            "to": "running",
            "interaction_mode": "headless",
            "url": "https://example.com",
            "rss_mb": 144,
            "reason": None,
            "timestamp": NOW_ISO,
        },
        {
            "type": "cursor_moved",
            "hand_id": "h1",
            "actor": "claude-code",
            "color_token": "cyan-500",
            "x": 642.5,
            "y": 418.0,
            "viewport_width": 1280,
            "viewport_height": 800,
            "target_handle": "@h1:e14",
            "label": "Place Order",
            "timestamp": NOW_ISO,
        },
        {
            "type": "screencast_frame",
            "hand_id": "h1",
            "frame_id": 7,
            "format": "jpeg",
            "width": 640,
            "height": 360,
            "data_b64": "A" * 200,  # >125 bytes payload!
            "timestamp": NOW_ISO,
        },
        {
            "type": "takeover_requested",
            "hand_id": "h1",
            "requested_by": "claude-code",
            "reason": "MFA challenge",
            "url": "https://app.example.com/2fa",
            "timestamp": NOW_ISO,
        },
        {
            "type": "ram_pressure_warning",
            "used_mb": 1850,
            "limit_mb": 2048,
            "active_hands": 6,
            "watermark": "critical",
            "affected_hands": ["h4", "h5"],
            "timestamp": NOW_ISO,
        },
        {
            "type": "audit_logged",
            "record": {
                "id": "00000000-0000-4000-8000-000000000002",
                "timestamp": NOW_ISO,
                "enclave": "default",
                "hand_id": "h1",
                "actor": "local-user",
                "action": "hand.takeover",
                "outcome": "ok",
                "metadata": {"reason": "MFA"},
            },
        },
    ]


class TestRFC6455WebSocketClient(unittest.IsolatedAsyncioTestCase):
    """Tests RFC 6455 framing, PING->PONG, >125B/64KiB/fragmented frames, events, screencast, errors, TCP & UDS."""

    def test_low_level_framing_ping_pong_large_and_fragmented_sync_and_async(self) -> None:
        observed_pongs: list[tuple[bool, bytes]] = []
        observed_client_texts: list[tuple[bool, str]] = []
        observed_close: list[tuple[bool, bytes]] = []
        handler_done = threading.Event()

        big_text_payload = "🚀" * 20000  # 80,000 UTF-8 bytes (>65535 -> 64-bit extended len 127!)
        frag_utf8_text = "こんにちは Sahasra — fragmented multi-byte UTF-8 " + ("Z" * 180)
        frag_bytes = frag_utf8_text.encode("utf-8")
        # Split intentionally right inside a multi-byte UTF-8 character (index 2 of 'こ' = 3 bytes)
        part1 = frag_bytes[:2]
        part2 = frag_bytes[2:40]
        part3 = frag_bytes[40:]

        def handler(conn: socket.socket, info: dict[str, Any]) -> None:
            _accept_ws_handshake(conn, info)

            # 1. Read client's masked >125 byte text message
            fin, opcode, masked, payload = _read_client_frame(conn)
            assert fin and opcode == OPCODE_TEXT and masked
            observed_client_texts.append((masked, payload.decode("utf-8")))

            # 2. Send fragmented TEXT frame with interleaved PING between fragments!
            conn.sendall(_encode_server_frame(OPCODE_TEXT, part1, fin=False))
            conn.sendall(_encode_server_frame(OPCODE_PING, b"ping-mid-frag"))
            # Expect client to automatically respond with masked PONG echoing payload
            p_fin, p_op, p_masked, p_payload = _read_client_frame(conn)
            assert p_fin and p_op == OPCODE_PONG
            observed_pongs.append((p_masked, p_payload))

            conn.sendall(_encode_server_frame(OPCODE_CONT, part2, fin=False))
            conn.sendall(_encode_server_frame(OPCODE_PONG, b"unsolicited-pong"))
            conn.sendall(_encode_server_frame(OPCODE_CONT, part3, fin=True))

            # 3. Send a >65535 byte 64-bit length payload
            conn.sendall(_encode_server_frame(OPCODE_TEXT, big_text_payload.encode("utf-8")))

            # 4. Send a binary frame (>125 bytes)
            conn.sendall(_encode_server_frame(OPCODE_BINARY, bytes(range(200))))

            # 5. Send server CLOSE frame and verify client echoes CLOSE frame cleanly
            close_payload = struct.pack("!H", 1000) + b"normal-done"
            conn.sendall(_encode_server_frame(OPCODE_CLOSE, close_payload))
            c_fin, c_op, c_masked, c_payload = _read_client_frame(conn)
            assert c_fin and c_op == OPCODE_CLOSE
            observed_close.append((c_masked, c_payload))
            handler_done.set()

        srv = _MockWSServer(handler, unix=False).start()
        try:
            # Sync WebSocketClient
            with WebSocketClient(
                base_url=srv.base_url,
                path="/v1/custom",
                query={"foo": "bar", "flag": True},
                bearer_token="ws-tok-sync",
                headers={"X-Trace": "trace-1"},
                timeout=5.0,
            ) as ws:
                ws.send_text("hello-" + ("X" * 200))
                self.assertEqual(ws.recv(), frag_utf8_text)
                self.assertEqual(ws.recv(), big_text_payload)
                self.assertEqual(ws.recv(), bytes(range(200)))
                self.assertIsNone(ws.recv())
                self.assertEqual(ws.close_code, 1000)
                self.assertEqual(ws.close_reason, "normal-done")

            self.assertTrue(handler_done.wait(timeout=3.0))
            self.assertEqual(srv.errors, [])
            hs = srv.received_handshakes[-1]
            self.assertEqual(hs["path"], "/v1/custom")
            self.assertEqual(hs["query"]["foo"], ["bar"])
            self.assertEqual(hs["query"]["flag"], ["true"])
            self.assertEqual(hs["headers"]["authorization"], "Bearer ws-tok-sync")
            self.assertEqual(hs["headers"]["x-trace"], "trace-1")
            self.assertEqual(hs["headers"]["sec-websocket-version"], "13")
            self.assertEqual(observed_pongs[-1], (True, b"ping-mid-frag"))
            self.assertTrue(observed_client_texts[-1][0])
            self.assertTrue(observed_close[-1][0])
            self.assertEqual(struct.unpack("!H", observed_close[-1][1][:2])[0], 1000)
        finally:
            srv.close()

    async def test_low_level_framing_async_and_client_initiated_close(self) -> None:
        observed_pongs: list[bytes] = []
        observed_close: list[tuple[int, str]] = []
        handler_done = threading.Event()

        def handler(conn: socket.socket, info: dict[str, Any]) -> None:
            _accept_ws_handshake(conn, info)
            # Send PING then >125 byte message, then wait for client-initiated close
            conn.sendall(_encode_server_frame(OPCODE_PING, b"async-ping-42"))
            _, op, masked, payload = _read_client_frame(conn)
            assert op == OPCODE_PONG and masked
            observed_pongs.append(payload)

            msg = json.dumps({"hello": "async", "pad": "P" * 300}).encode("utf-8")
            conn.sendall(_encode_server_frame(OPCODE_TEXT, msg[:50], fin=False))
            conn.sendall(_encode_server_frame(OPCODE_CONT, msg[50:], fin=True))

            _, c_op, c_masked, c_payload = _read_client_frame(conn)
            assert c_op == OPCODE_CLOSE and c_masked
            code = struct.unpack("!H", c_payload[:2])[0]
            reason = c_payload[2:].decode("utf-8")
            observed_close.append((code, reason))
            handler_done.set()

        srv = _MockWSServer(handler, unix=False).start()
        try:
            async with AsyncWebSocketClient(
                base_url=srv.base_url,
                path="/v1/events",
                bearer_token="ws-tok-async",
                timeout=5.0,
            ) as ws:
                raw = await ws.recv()
                self.assertIsInstance(raw, str)
                assert isinstance(raw, str)
                parsed = json.loads(raw)
                self.assertEqual(parsed["hello"], "async")
                self.assertEqual(len(parsed["pad"]), 300)
                await ws.close(code=1001, reason="client-bye")

            self.assertTrue(handler_done.wait(timeout=3.0))
            self.assertEqual(srv.errors, [])
            self.assertEqual(observed_pongs, [b"async-ping-42"])
            self.assertEqual(observed_close, [(1001, "client-bye")])
        finally:
            srv.close()

    async def test_events_stream_all_6_variants_tcp_and_uds(self) -> None:
        events_payloads = _all_six_daemon_event_payloads()
        received_subscribes: list[dict[str, Any]] = []

        def handler(conn: socket.socket, info: dict[str, Any]) -> None:
            _accept_ws_handshake(conn, info)
            # Client sends {"type": "subscribe", "topics": [...], "hand_ids": [...]}
            fin, op, masked, payload = _read_client_frame(conn)
            assert fin and op == OPCODE_TEXT and masked
            received_subscribes.append(json.loads(payload.decode("utf-8")))

            # Send PING before events
            conn.sendall(_encode_server_frame(OPCODE_PING, b"evt-ping"))
            _, p_op, p_masked, p_payload = _read_client_frame(conn)
            assert p_op == OPCODE_PONG and p_masked and p_payload == b"evt-ping"

            for evt in events_payloads:
                conn.sendall(
                    _encode_server_frame(OPCODE_TEXT, json.dumps(evt).encode("utf-8"))
                )
            conn.sendall(_encode_server_frame(OPCODE_CLOSE, struct.pack("!H", 1000)))
            try:
                _read_client_frame(conn)
            except EOFError:
                pass

        # 1) TCP: sync subscribe_events + AsyncSahasraClient.subscribe_events
        tcp_srv = _MockWSServer(handler, unix=False).start()
        try:
            sync_events = list(
                subscribe_events(
                    base_url=tcp_srv.base_url,
                    bearer_token="evt-token",
                    topics=["hand", "cursor", "takeover", "ram", "audit"],
                    hand_ids=["h1"],
                    timeout=5.0,
                )
            )
            self._assert_all_6_events(sync_events)
            self.assertEqual(
                received_subscribes[-1],
                {
                    "type": "subscribe",
                    "topics": ["hand", "cursor", "takeover", "ram", "audit"],
                    "hand_ids": ["h1"],
                },
            )

            async with AsyncSahasraClient(
                base_url=tcp_srv.base_url,
                bearer_token="evt-async-token",
                timeout=5.0,
            ) as acli:
                async_events = [
                    evt
                    async for evt in acli.subscribe_events(
                        topics=["hand"],
                        hand_ids=["h1"],
                    )
                ]
            self._assert_all_6_events(async_events)
            self.assertEqual(tcp_srv.errors, [])
        finally:
            tcp_srv.close()

        # 2) AF_UNIX UDS: SahasraClient.subscribe_events + async_subscribe_events
        if hasattr(socket, "AF_UNIX"):
            uds_srv = _MockWSServer(handler, unix=True).start()
            try:
                assert uds_srv.socket_path is not None
                with SahasraClient(
                    socket_path=uds_srv.socket_path,
                    bearer_token="uds-evt-token",
                    timeout=5.0,
                ) as cli:
                    uds_sync = list(cli.subscribe_events(topics=["hand"], hand_ids=["h1"]))
                self._assert_all_6_events(uds_sync)

                uds_async = [
                    evt
                    async for evt in async_subscribe_events(
                        socket_path=uds_srv.socket_path,
                        topics=["ram"],
                        hand_ids=["h1"],
                        timeout=5.0,
                    )
                ]
                self._assert_all_6_events(uds_async)
                self.assertEqual(uds_srv.errors, [])
            finally:
                uds_srv.close()

    def _assert_all_6_events(self, events: list[Any]) -> None:
        self.assertEqual(len(events), 6)
        self.assertIsInstance(events[0], HandStateChangedEvent)
        self.assertEqual(events[0].from_state, "starting")
        self.assertEqual(events[0].to, "running")
        self.assertEqual(events[0].to_dict()["from"], "starting")

        self.assertIsInstance(events[1], CursorMovedEvent)
        self.assertEqual(events[1].actor, "claude-code")
        self.assertEqual(events[1].x, 642.5)

        self.assertIsInstance(events[2], ScreencastFrameEvent)
        self.assertEqual(events[2].frame_id, 7)
        self.assertEqual(len(events[2].data_b64), 200)

        self.assertIsInstance(events[3], TakeoverRequestedEvent)
        self.assertEqual(events[3].reason, "MFA challenge")

        self.assertIsInstance(events[4], RamPressureWarningEvent)
        self.assertEqual(events[4].affected_hands, ["h4", "h5"])

        self.assertIsInstance(events[5], AuditLoggedEvent)
        self.assertEqual(events[5].record.action, "hand.takeover")

    async def test_screencast_stream_tcp_and_uds_query_params(self) -> None:
        frames_wire = [
            {
                "hand_id": "hand/1",
                "seq": 1,
                "format": "jpeg",
                "data_base64": "/9j/" + ("A" * 240),
                "width": 640,
                "height": 360,
                "timestamp_ms": 1700000000001,
                "fps_target": 12,
            },
            {
                "hand_id": "hand/1",
                "seq": 2,
                "format": "png",
                "data_base64": "iVBORw0KGgo" + ("B" * 240),
                "width": 640,
                "height": 360,
                "timestamp_ms": 1700000000084,
                "fps_target": 12,
            },
        ]

        def handler(conn: socket.socket, info: dict[str, Any]) -> None:
            _accept_ws_handshake(conn, info)
            for f in frames_wire:
                conn.sendall(
                    _encode_server_frame(OPCODE_TEXT, json.dumps(f).encode("utf-8"))
                )
            conn.sendall(_encode_server_frame(OPCODE_CLOSE, struct.pack("!H", 1000)))
            try:
                _read_client_frame(conn)
            except EOFError:
                pass

        # TCP: standalone + SahasraClient.stream_hand_screencast + AsyncSahasraClient
        tcp_srv = _MockWSServer(handler, unix=False).start()
        try:
            sync_frames = list(
                subscribe_screencast(
                    "hand/1",
                    base_url=tcp_srv.base_url,
                    fps=12,
                    quality=80,
                    max_width=640,
                    max_height=360,
                    timeout=5.0,
                )
            )
            self.assertEqual(len(sync_frames), 2)
            self.assertIsInstance(sync_frames[0], ScreencastWireFrame)
            self.assertEqual(sync_frames[0].format, "jpeg")
            self.assertEqual(sync_frames[1].format, "png")

            hs = tcp_srv.received_handshakes[-1]
            self.assertEqual(hs["path"], "/v1/hands/hand%2F1/stream")
            self.assertEqual(hs["query"]["fps"], ["12"])
            self.assertEqual(hs["query"]["quality"], ["80"])
            self.assertEqual(hs["query"]["max_width"], ["640"])
            self.assertEqual(hs["query"]["max_height"], ["360"])

            with SahasraClient(base_url=tcp_srv.base_url, timeout=5.0) as cli:
                via_client = list(
                    cli.stream_hand_screencast("hand/1", fps=12, quality=80)
                )
                via_alias = list(cli.subscribe_screencast("hand/1", fps=12))
                self.assertEqual(len(via_client), 2)
                self.assertEqual(len(via_alias), 2)

            async with AsyncSahasraClient(base_url=tcp_srv.base_url, timeout=5.0) as acli:
                async_frames = [
                    f
                    async for f in acli.stream_hand_screencast(
                        "hand/1",
                        fps=12,
                        quality=80,
                        max_width=640,
                        max_height=360,
                    )
                ]
            self.assertEqual(len(async_frames), 2)
            self.assertEqual(tcp_srv.errors, [])
        finally:
            tcp_srv.close()

        # AF_UNIX UDS screencast (sync + async)
        if hasattr(socket, "AF_UNIX"):
            uds_srv = _MockWSServer(handler, unix=True).start()
            try:
                assert uds_srv.socket_path is not None
                with SahasraClient(socket_path=uds_srv.socket_path, timeout=5.0) as cli:
                    uds_frames = list(
                        cli.stream_hand_screencast(
                            "hand/1",
                            fps=12,
                            quality=80,
                            max_width=640,
                            max_height=360,
                        )
                    )
                self.assertEqual(len(uds_frames), 2)

                uds_async_frames = [
                    f
                    async for f in async_subscribe_screencast(
                        "hand/1",
                        socket_path=uds_srv.socket_path,
                        fps=12,
                        quality=80,
                        timeout=5.0,
                    )
                ]
                self.assertEqual(len(uds_async_frames), 2)
                self.assertEqual(uds_srv.errors, [])
            finally:
                uds_srv.close()

    async def test_ws_non_101_errors_and_bad_accept_key(self) -> None:
        def error_handler(conn: socket.socket, info: dict[str, Any]) -> None:
            path = info["path"]
            if path.endswith("/missing/stream"):
                body = json.dumps(
                    {
                        "ok": False,
                        "data": None,
                        "error": {
                            "code": "HAND_NOT_FOUND",
                            "message": "hand not found: missing",
                            "retryable": False,
                        },
                    }
                ).encode("utf-8")
                resp = (
                    "HTTP/1.1 404 Not Found\r\n"
                    "Content-Type: application/json\r\n"
                    "X-Request-Id: ws-req-404\r\n"
                    f"Content-Length: {len(body)}\r\n"
                    "Connection: close\r\n\r\n"
                ).encode("latin-1") + body
                conn.sendall(resp)
                return

            if path.endswith("/hibernated/stream"):
                body = json.dumps(
                    {
                        "ok": False,
                        "data": None,
                        "error": {
                            "code": "INVALID_STATE_TRANSITION",
                            "message": "cannot stream hibernated hand",
                            "retryable": False,
                            "hint": "Resume the hand first.",
                        },
                    }
                ).encode("utf-8")
                chunk = f"{len(body):x}\r\n".encode("ascii") + body + b"\r\n0\r\n\r\n"
                resp = (
                    "HTTP/1.1 409 Conflict\r\n"
                    "Content-Type: application/json\r\n"
                    "Transfer-Encoding: chunked\r\n"
                    "X-Request-Id: ws-req-409\r\n"
                    "Connection: close\r\n\r\n"
                ).encode("latin-1") + chunk
                conn.sendall(resp)
                return

            if path == "/bad-accept":
                resp = (
                    "HTTP/1.1 101 Switching Protocols\r\n"
                    "Upgrade: websocket\r\n"
                    "Connection: Upgrade\r\n"
                    "Sec-WebSocket-Accept: definitely-invalid-accept==\r\n\r\n"
                ).encode("latin-1")
                conn.sendall(resp)

        srv = _MockWSServer(error_handler, unix=False).start()
        try:
            # Sync 404 HAND_NOT_FOUND
            with self.assertRaises(SahasraApiError) as ctx_404:
                next(subscribe_screencast("missing", base_url=srv.base_url, timeout=5.0))
            self.assertEqual(ctx_404.exception.code, "HAND_NOT_FOUND")
            self.assertEqual(ctx_404.exception.http_status, 404)
            self.assertEqual(ctx_404.exception.request_id, "ws-req-404")

            # Async 409 INVALID_STATE_TRANSITION (chunked body)
            with self.assertRaises(SahasraApiError) as ctx_409:
                async for _ in async_subscribe_screencast(
                    "hibernated", base_url=srv.base_url, timeout=5.0
                ):
                    pass
            self.assertEqual(ctx_409.exception.code, "INVALID_STATE_TRANSITION")
            self.assertEqual(ctx_409.exception.http_status, 409)
            self.assertEqual(ctx_409.exception.request_id, "ws-req-409")
            self.assertEqual(ctx_409.exception.hint, "Resume the hand first.")

            # Sync & async bad Sec-WebSocket-Accept -> PROTOCOL_ERROR (502)
            with self.assertRaises(SahasraApiError) as ctx_bad:
                WebSocketClient(base_url=srv.base_url, path="/bad-accept", timeout=5.0).connect()
            self.assertEqual(ctx_bad.exception.code, "PROTOCOL_ERROR")
            self.assertEqual(ctx_bad.exception.http_status, 502)

            with self.assertRaises(SahasraApiError) as ctx_bad_async:
                await AsyncWebSocketClient(
                    base_url=srv.base_url, path="/bad-accept", timeout=5.0
                ).connect()
            self.assertEqual(ctx_bad_async.exception.code, "PROTOCOL_ERROR")
            self.assertEqual(ctx_bad_async.exception.http_status, 502)
        finally:
            srv.close()

    def test_event_and_screencast_parser_strict_validation(self) -> None:
        with self.assertRaises(SahasraApiError) as bad_json:
            parse_daemon_event("{broken")
        self.assertEqual(bad_json.exception.code, "PROTOCOL_ERROR")
        self.assertEqual(bad_json.exception.http_status, 502)

        with self.assertRaises(SahasraApiError) as unknown_type:
            parse_daemon_event({"type": "future_unknown_event"})
        self.assertEqual(unknown_type.exception.code, "PROTOCOL_ERROR")
        self.assertEqual(unknown_type.exception.http_status, 502)

        with self.assertRaises(SahasraApiError) as bad_frame:
            parse_screencast_frame({"hand_id": "h1", "seq": "not-an-int"})
        self.assertEqual(bad_frame.exception.code, "PROTOCOL_ERROR")
        self.assertEqual(bad_frame.exception.http_status, 502)


class TestAgentToolSchemasAndDispatch(unittest.IsolatedAsyncioTestCase):
    """Tests OpenAI, Anthropic, and MCP tool adapters + sync/async dispatch across all tools."""

    fixture: _LocalHTTPServerFixture

    @classmethod
    def setUpClass(cls) -> None:
        cls.fixture = _LocalHTTPServerFixture().start()

    @classmethod
    def tearDownClass(cls) -> None:
        cls.fixture.close()

    def test_schema_catalogs_formats_filtering_and_deepcopy(self) -> None:
        expected_14 = (
            "hand_create",
            "hand_list",
            "hand_navigate",
            "hand_snapshot",
            "hand_act",
            "hand_batch",
            "swarm_run",
            "swarm_status",
            "hand_request_takeover",
            "hand_close",
            "hand_hibernate",
            "hand_migrate",
            "dag_run",
            "dag_approve",
        )
        self.assertEqual(CANONICAL_TOOL_NAMES, expected_14)
        self.assertEqual(len(CANONICAL_TOOL_NAMES), 14)
        self.assertEqual(len(EXTENDED_TOOL_NAMES), 17)
        self.assertEqual(
            EXTENDED_TOOL_NAMES,
            (
                "hand_resume",
                "governor_status",
                "governor_enforce",
                "hand_send_input",
                "enclave_list",
                "sahasra_engines_matrix",
                "sahasra_audit_export",
                "sahasra_api_invoke",
                "sahasra_fleet_status",
                "sahasra_update_status",
                "sahasra_update_check",
                "sahasra_config_reload",
                "sahasra_schedule_list",
                "sahasra_schedule_create",
                "sahasra_script_run",
                "sahasra_script_record",
                "hand_inspect",
            ),
        )
        self.assertEqual(READ_ONLY_TOOL_NAMES, ("hand_list", "hand_snapshot", "swarm_status"))
        self.assertEqual(
            EXTENDED_READ_ONLY_TOOL_NAMES,
            (
                "governor_status",
                "enclave_list",
                "sahasra_engines_matrix",
                "sahasra_audit_export",
                "sahasra_fleet_status",
                "sahasra_update_status",
                "sahasra_schedule_list",
                "hand_inspect",
            ),
        )
        self.assertEqual(
            ALL_READ_ONLY_TOOL_NAMES,
            (
                "hand_list",
                "hand_snapshot",
                "swarm_status",
                "governor_status",
                "enclave_list",
                "sahasra_engines_matrix",
                "sahasra_audit_export",
                "sahasra_fleet_status",
                "sahasra_update_status",
                "sahasra_schedule_list",
                "hand_inspect",
            ),
        )

        # MCP descriptors
        mcp = get_mcp_tool_descriptors()
        self.assertEqual([t["name"] for t in mcp], list(expected_14))
        for item in mcp:
            self.assertIn("description", item)
            self.assertEqual(item["inputSchema"]["type"], "object")

        # OpenAI / LangGraph / AutoGen / CrewAI schemas
        openai_tools = get_openai_tool_schemas()
        self.assertEqual(len(openai_tools), 14)
        self.assertEqual(
            [t["function"]["name"] for t in openai_tools], list(expected_14)
        )
        for item in openai_tools:
            self.assertEqual(item["type"], "function")
            self.assertEqual(item["function"]["parameters"]["type"], "object")

        # Anthropic schemas
        anthropic_tools = get_anthropic_tool_schemas()
        self.assertEqual(len(anthropic_tools), 14)
        self.assertEqual([t["name"] for t in anthropic_tools], list(expected_14))
        for item in anthropic_tools:
            self.assertEqual(item["input_schema"]["type"], "object")

        # read_only & include_extended combinations
        self.assertEqual(
            [t["name"] for t in get_mcp_tool_descriptors(read_only=True)],
            list(READ_ONLY_TOOL_NAMES),
        )
        openai_extended = get_openai_tool_schemas(include_extended=True)
        self.assertEqual(len(openai_extended), 31)
        extended_names = [t["function"]["name"] for t in openai_extended]
        for new_tool in (
            "sahasra_engines_matrix",
            "sahasra_audit_export",
            "sahasra_api_invoke",
            "sahasra_fleet_status",
            "sahasra_update_status",
            "sahasra_update_check",
            "sahasra_config_reload",
            "sahasra_schedule_list",
            "sahasra_schedule_create",
            "sahasra_script_run",
            "sahasra_script_record",
            "hand_inspect",
        ):
            self.assertIn(new_tool, extended_names)

        inspect_mcp = next(
            t
            for t in get_mcp_tool_descriptors(include_extended=True)
            if t["name"] == "hand_inspect"
        )
        self.assertEqual(
            inspect_mcp["inputSchema"]["properties"]["kind"]["enum"],
            ["console", "network", "screenshot", "pdf", "dialog", "tabs", "downloads", "operation"],
        )
        self.assertEqual(inspect_mcp["inputSchema"]["required"], ["hand_id", "kind"])
        self.assertNotIn("clear", inspect_mcp["inputSchema"]["properties"])

        self.assertEqual(
            [
                t["name"]
                for t in get_anthropic_tool_schemas(
                    read_only=True, include_extended=True
                )
            ],
            list(ALL_READ_ONLY_TOOL_NAMES),
        )
        self.assertNotIn(
            "sahasra_api_invoke",
            [
                t["name"]
                for t in get_mcp_tool_descriptors(
                    read_only=True, include_extended=True
                )
            ],
        )

        # Deep-copy isolation
        mcp[0]["inputSchema"]["properties"]["mutated"] = {"type": "string"}
        fresh_mcp = get_mcp_tool_descriptors()
        self.assertNotIn("mutated", fresh_mcp[0]["inputSchema"]["properties"])

    def test_drag_normalization(self) -> None:
        expected = {"kind": "drag", "handle": "@h1:e1", "target_handle": "@h1:e2"}
        self.assertEqual(act_drag("@h1:e1", "@h1:e2"), expected)
        self.assertEqual(normalize_action_step(expected), expected)
        for destination in ("value", "target_ref"):
            with self.subTest(destination=destination):
                self.assertEqual(
                    normalize_action_step(
                        {"action": "drag", "ref": "@h1:e1", destination: "@h1:e2"}
                    ),
                    expected,
                )
        with self.assertRaises(SahasraApiError):
            normalize_action_step({"action": "drag", "ref": "@h1:e1"})
        with self.assertRaises(SahasraApiError):
            normalize_action_step({**expected, "target_handle": " "})

    def test_shorthand_action_normalization(self) -> None:
        self.assertEqual(
            normalize_action_step({"action": "type", "ref": "@h1:e1", "value": "abc", "submit": True}),
            {"kind": "type", "handle": "@h1:e1", "text": "abc", "submit": True},
        )
        self.assertEqual(
            normalize_action_step({"action": "fill", "ref": "@h1:e1", "value": ""}),
            act_fill("@h1:e1", ""),
        )
        with self.assertRaises(SahasraApiError):
            normalize_action_step({"action": "fill", "ref": "@h1:e1", "value": "abc", "submit": True})
        for helper in (act_clear, act_check, act_uncheck, act_focus, act_double_click):
            with self.subTest(helper=helper.__name__):
                action = helper("@h1:e1")
                self.assertEqual(action, {"kind": helper.__name__[4:], "handle": "@h1:e1"})
                self.assertEqual(normalize_action_step(action), action)
                self.assertEqual(
                    normalize_action_step({"action": action["kind"], "ref": "@h1:e1"}),
                    action,
                )
        self.assertEqual(
            normalize_action_step({"action": "press", "key": "Enter"}),
            {"kind": "key", "key": "Enter"},
        )
        self.assertEqual(
            normalize_action_step({"action": "wait", "ms": 250}),
            {"kind": "wait_ms", "ms": 250},
        )
        self.assertEqual(
            normalize_action_step({"action": "goto", "url": "https://example.com"}),
            {"kind": "navigate", "url": "https://example.com"},
        )
        self.assertEqual(
            normalize_action_step({"action": "click", "handle": "@h1:e2"}),
            {"kind": "click", "handle": "@h1:e2"},
        )
        self.assertEqual(
            normalize_action_step({"action": "eval", "expression": "document.title"}),
            {"kind": "eval", "expression": "document.title"},
        )
        self.assertEqual(
            normalize_action_step({"action": "hover", "ref": "@h1:e4"}),
            {"kind": "hover", "handle": "@h1:e4"},
        )
        self.assertEqual(
            normalize_action_step({"action": "select", "handle": "@h1:e5", "value": "pro"}),
            {"kind": "select", "handle": "@h1:e5", "value": "pro"},
        )
        self.assertEqual(
            normalize_action_step({"action": "scroll", "ref": "@h1:e6", "delta_x": 0, "delta_y": 300}),
            {"kind": "scroll", "handle": "@h1:e6", "delta_x": 0, "delta_y": 300},
        )
        self.assertEqual(
            normalize_action_step({"action": "wait_for_text", "text": "Done", "absent": True, "timeout_ms": 2000}),
            {"kind": "wait_for_text", "text": "Done", "absent": True, "timeout_ms": 2000},
        )
        self.assertEqual(
            normalize_action_step({"action": "wait-url", "pattern": "/home", "timeout_ms": 3000}),
            {"kind": "wait_for_url", "pattern": "/home", "timeout_ms": 3000},
        )
        self.assertEqual(
            normalize_action_step({"action": "wait-selector", "selector": "#main", "timeout_ms": 1500}),
            {"kind": "wait_for_selector", "selector": "#main", "timeout_ms": 1500},
        )
        for state in ("attached", "detached", "visible", "hidden"):
            self.assertEqual(
                normalize_action_step({"action": "wait_for_selector", "selector": ".x", "state": state}),
                {"kind": "wait_for_selector", "selector": ".x", "state": state},
            )
        for invalid_state in (None, False, "", "gone"):
            with self.assertRaises(SahasraApiError):
                normalize_action_step({"action": "wait-selector", "selector": ".x", "state": invalid_state})
        self.assertEqual(
            normalize_action_step({"action": "upload", "ref": "@h1:e7", "files": ["/tmp/a.pdf", "/tmp/b.png"]}),
            {"kind": "upload", "handle": "@h1:e7", "files": ["/tmp/a.pdf", "/tmp/b.png"]},
        )
        self.assertEqual(
            normalize_action_step({"action": "upload", "handle": "@h1:e8", "file": "/tmp/one.txt"}),
            {"kind": "upload", "handle": "@h1:e8", "files": ["/tmp/one.txt"]},
        )
        self.assertEqual(
            normalize_action_step({"action": "upload", "ref": "@h1:e9", "path": "/tmp/two.csv"}),
            {"kind": "upload", "handle": "@h1:e9", "files": ["/tmp/two.csv"]},
        )
        with self.assertRaises(SahasraApiError) as bad_upload:
            normalize_action_step({"action": "upload", "ref": "@h1:e9", "files": []})
        self.assertEqual(bad_upload.exception.code, "INVALID_CONFIG")
        with self.assertRaises(SahasraApiError) as bad_action:
            normalize_action_step({"action": "teleport"})
        self.assertEqual(bad_action.exception.code, "INVALID_CONFIG")

    def test_dispatch_all_14_canonical_and_9_extended_tools_sync(self) -> None:
        with SahasraClient(base_url=self.fixture.base_url, timeout=5.0) as client:
            calls: list[tuple[str, Any]] = [
                # 14 canonical tools (including JSON-string arguments)
                (
                    "hand_create",
                    json.dumps(
                        {
                            "name": "tool-hand",
                            "enclave": "default",
                            "engine": "eco",
                            "interaction": "observe",
                            "url": "https://example.com",
                        }
                    ),
                ),
                ("hand_list", {"state_filter": "running", "enclave": "default", "include_hibernated": True}),
                ("hand_navigate", {"hand_id": "h1", "url": "https://example.org", "return_snapshot": True}),
                ("hand_snapshot", {"hand_id": "h1", "mode": "diff", "since_rev": 1, "max_nodes": 20, "include_text": True, "selector": "#main", "include_iframes": True}),
                (
                    "hand_act",
                    {
                        "hand_id": "h1",
                        "action": "fill",
                        "ref": "@h1:e1",
                        "value": "sahasra",
                        "return_diff": True,
                        "expected_rev": 4,
                    },
                ),
                (
                    "hand_batch",
                    {
                        "hand_id": "h1",
                        "steps": [
                            {"action": "press", "key": "Enter"},
                            {"action": "wait", "ms": 30},
                            {"action": "click", "ref": "@h1:e2"},
                        ],
                        "return_diff": True,
                    },
                ),
                (
                    "swarm_run",
                    {
                        "concurrency": 2,
                        "enclave": "default",
                        "tasks": [
                            {
                                "id": "t1",
                                "url": "https://example.com",
                                "actions": [{"action": "wait", "ms": 10}],
                            }
                        ],
                    },
                ),
                ("swarm_status", '{"swarm_id": "sw-01"}'),
                ("hand_request_takeover", {"hand_id": "h1", "reason": "solve captcha"}),
                ("hand_close", {"hand_id": "h1", "mode": "close"}),
                ("hand_close", {"hand_id": "h1", "mode": "hibernate", "reason": "idle"}),
                ("hand_hibernate", {"hand_id": "h1", "reason": "reclaim"}),
                ("hand_migrate", {"hand_id": "h1", "to": "full", "engine": "chromium", "reason": "webgl"}),
                (
                    "dag_run",
                    {
                        "name": "tool-dag",
                        "max_parallel": 2,
                        "nodes": [
                            {
                                "id": "n1",
                                "kind": "browser",
                                "url": "https://example.com",
                                "actions": [{"action": "wait", "ms": 5}],
                            }
                        ],
                    },
                ),
                ("dag_approve", {"run_id": "dag-run-1", "node": "gate-1", "approved": True, "note": "ok"}),
                # 9 extended tools
                ("hand_resume", {"hand_id": "h1", "note": "human finished"}),
                ("governor_status", None),
                ("governor_enforce", {"dry_run": True, "force_target_mb": 1024}),
                ("hand_send_input", {"hand_id": "h1", "kind": "pointer", "event": "down", "x": 10, "y": 20}),
                ("hand_send_input", {"hand_id": "h1", "kind": "key", "event": "down", "key": "Enter"}),
                ("enclave_list", {}),
                ("sahasra_engines_matrix", None),
                ("sahasra_audit_export", {"format": "csv", "enclave": "research", "limit": 10}),
                (
                    "sahasra_api_invoke",
                    {
                        "enclave": "default",
                        "hand_id": "api-tool-1",
                        "method": "POST",
                        "url": "https://api.example.com/v1/echo",
                        "headers": {"X-Tool": "1"},
                        "body": {"msg": "hello"},
                        "timeout_ms": 5000,
                    },
                ),
                (
                    "sahasra_api_invoke",
                    {
                        "enclave": "research",
                        "request": {
                            "method": "GET",
                            "url": "https://api.example.com/v1/ping",
                        },
                    },
                ),
                ("sahasra_fleet_status", "{}"),
                ("sahasra_update_status", None),
                ("sahasra_update_check", {"channel": "stable"}),
                ("sahasra_config_reload", {"config_path": "/etc/sahasra/config.toml"}),
                ("sahasra_schedule_list", "{}"),
                (
                    "sahasra_schedule_create",
                    {
                        "name": "tool-hybrid-drop",
                        "url": "https://shop.example/item",
                        "trigger": {"kind": "poll", "interval_ms": 1000},
                        "execution_profile": "hybrid_protocol",
                        "calibrate_server_clock": True,
                    },
                ),
                (
                    "sahasra_schedule_create",
                    {
                        "name": "tool-script-drop",
                        "url": "https://shop.example/item",
                        "trigger": {"kind": "poll", "interval_ms": 1000},
                        "execution_profile": "script_pipeline",
                        "script_name": "multi-step-order-pipeline",
                        "script_vars": {"sku": "LIMITED-01"},
                    },
                ),
                (
                    "sahasra_script_run",
                    {
                        "script_name": "multi-step-order-pipeline",
                        "enclave": "shop",
                        "vars": {"sku": "LIMITED-01"},
                        "materialize_browser_on_handoff": False,
                    },
                ),
                (
                    "sahasra_script_record",
                    {
                        "hand_id": "h1",
                        "action": "start",
                        "include_hosts": ["shop.example"],
                        "ignore_static_assets": True,
                        "max_entries": 100,
                    },
                ),
                (
                    "sahasra_script_record",
                    {
                        "hand_id": "h1",
                        "action": "status",
                    },
                ),
                (
                    "sahasra_script_record",
                    {
                        "hand_id": "h1",
                        "action": "stop",
                        "script_name": "recorded-drop",
                        "save_script": True,
                        "save_cookies_to_vault": True,
                    },
                ),
            ]

            for tool_name, arguments in calls:
                out = dispatch_tool_call(client, tool_name, arguments)
                self.assertEqual(out["tool"], tool_name)
                self.assertIn("result", out)
                # Must be strictly JSON-serializable
                json.dumps(out)

            # Spot-check composite return_snapshot / return_diff and shorthand mapping
            nav_out = dispatch_tool_call(
                client,
                "hand_navigate",
                {"hand_id": "h1", "url": "https://example.org", "return_snapshot": True},
            )
            self.assertIn("snapshot", nav_out["result"])

            act_out = dispatch_tool_call(
                client,
                "hand_act",
                {"hand_id": "h1", "action": "fill", "ref": "@h1:e1", "value": "hi"},
            )
            self.assertEqual(act_out["result"]["applied"], 1)
            self.assertEqual(
                self.fixture.state.last_request()["body"],
                {"actions": [{"kind": "fill", "handle": "@h1:e1", "text": "hi"}]},
            )

            # read_only=True allows read-only tools and denies mutating tools with POLICY_DENIED (403)
            ro_ok = dispatch_tool_call(client, "hand_list", "{}", read_only=True)
            self.assertIsInstance(ro_ok["result"], list)

            ro_engines = dispatch_tool_call(
                client, "sahasra_engines_matrix", None, read_only=True
            )
            self.assertEqual(ro_engines["result"]["default_eco_engine"], "native_http_eco")

            ro_audit = dispatch_tool_call(
                client,
                "sahasra_audit_export",
                {"format": "jsonl", "enclave": "default", "limit": 5},
                read_only=True,
            )
            self.assertTrue(ro_audit["result"]["chain_valid"])

            ro_fleet = dispatch_tool_call(
                client, "sahasra_fleet_status", {}, read_only=True
            )
            self.assertEqual(ro_fleet["result"]["total_nodes"], 2)

            ro_update = dispatch_tool_call(
                client, "sahasra_update_status", {}, read_only=True
            )
            self.assertEqual(ro_update["result"]["current_version"], "1.0.1")

            ro_scheds = dispatch_tool_call(
                client, "sahasra_schedule_list", {}, read_only=True
            )
            self.assertIsInstance(ro_scheds["result"], list)

            with self.assertRaises(SahasraApiError) as denied_reload:
                dispatch_tool_call(
                    client, "sahasra_config_reload", {}, read_only=True
                )
            self.assertEqual(denied_reload.exception.code, "POLICY_DENIED")
            self.assertEqual(denied_reload.exception.http_status, 403)

            with self.assertRaises(SahasraApiError) as denied_api:
                dispatch_tool_call(
                    client,
                    "sahasra_api_invoke",
                    {"method": "GET", "url": "https://api.example.com"},
                    read_only=True,
                )
            self.assertEqual(denied_api.exception.code, "POLICY_DENIED")
            self.assertEqual(denied_api.exception.http_status, 403)

            with self.assertRaises(SahasraApiError) as bad_audit_fmt:
                dispatch_tool_call(client, "sahasra_audit_export", {"format": "xml"})
            self.assertEqual(bad_audit_fmt.exception.code, "INVALID_CONFIG")

            with self.assertRaises(SahasraApiError) as bad_api_method:
                dispatch_tool_call(
                    client,
                    "sahasra_api_invoke",
                    {"method": "TRACE", "url": "https://api.example.com"},
                )
            self.assertEqual(bad_api_method.exception.code, "INVALID_CONFIG")

            with self.assertRaises(SahasraApiError) as bad_api_headers:
                dispatch_tool_call(
                    client,
                    "sahasra_api_invoke",
                    {"method": "GET", "url": "https://api.example.com", "headers": ["bad"]},
                )
            self.assertEqual(bad_api_headers.exception.code, "INVALID_CONFIG")

            with self.assertRaises(SahasraApiError) as bad_audit_limit:
                dispatch_tool_call(client, "sahasra_audit_export", {"limit": 0})
            self.assertEqual(bad_audit_limit.exception.code, "INVALID_CONFIG")

            with self.assertRaises(SahasraApiError) as denied:
                dispatch_tool_call(
                    client, "hand_create", {"name": "blocked"}, read_only=True
                )
            self.assertEqual(denied.exception.code, "POLICY_DENIED")
            self.assertEqual(denied.exception.http_status, 403)

            # Unknown tool -> INVALID_CONFIG (400)
            with self.assertRaises(SahasraApiError) as unknown:
                dispatch_tool_call(client, "no_such_tool", {})
            self.assertEqual(unknown.exception.code, "INVALID_CONFIG")
            self.assertEqual(unknown.exception.http_status, 400)

            # Malformed JSON string & non-object JSON -> INVALID_CONFIG (400)
            with self.assertRaises(SahasraApiError) as bad_json:
                dispatch_tool_call(client, "hand_list", "{not-json")
            self.assertEqual(bad_json.exception.code, "INVALID_CONFIG")
            self.assertEqual(bad_json.exception.http_status, 400)

            with self.assertRaises(SahasraApiError) as non_obj:
                dispatch_tool_call(client, "hand_list", "[1, 2, 3]")
            self.assertEqual(non_obj.exception.code, "INVALID_CONFIG")
            self.assertEqual(non_obj.exception.http_status, 400)

    async def test_async_dispatch_all_14_canonical_and_9_extended_tools(self) -> None:
        async with AsyncSahasraClient(
            base_url=self.fixture.base_url, timeout=5.0
        ) as client:
            calls: list[tuple[str, Any]] = [
                ("hand_create", {"name": "async-tool-hand", "url": "https://example.com"}),
                ("hand_list", "{}"),
                ("hand_navigate", {"hand_id": "h1", "url": "https://example.org", "return_snapshot": True}),
                ("hand_snapshot", {"hand_id": "h1", "mode": "full"}),
                ("hand_act", {"hand_id": "h1", "action": "press", "key": "Enter", "return_diff": True}),
                (
                    "hand_batch",
                    {
                        "hand_id": "h1",
                        "actions": [{"action": "wait", "ms": 15}],
                        "return_diff": True,
                    },
                ),
                ("swarm_run", {"tasks": [{"id": "t1", "url": "https://example.com"}]}),
                ("swarm_status", {"swarm_id": "sw-01"}),
                ("hand_request_takeover", {"hand_id": "h1", "reason": "approval"}),
                ("hand_close", {"hand_id": "h1", "mode": "close"}),
                ("hand_close", {"hand_id": "h1", "mode": "hibernate"}),
                ("hand_hibernate", {"hand_id": "h1"}),
                ("hand_migrate", {"hand_id": "h1", "target_mode": "full"}),
                ("dag_run", {"nodes": [{"id": "n1", "kind": "browser", "url": "https://example.com"}]}),
                ("dag_approve", {"run_id": "dag-run-1", "node_id": "gate-1", "approved": True}),
                ("hand_resume", {"hand_id": "h1"}),
                ("governor_status", None),
                ("governor_enforce", {"dry_run": True}),
                ("hand_send_input", {"hand_id": "h1", "kind": "key", "event": "char", "key": "x"}),
                ("enclave_list", None),
                ("sahasra_engines_matrix", None),
                ("sahasra_audit_export", {"format": "jsonl", "limit": 20}),
                (
                    "sahasra_api_invoke",
                    {
                        "enclave": "default",
                        "method": "POST",
                        "url": "https://api.example.com/graphql",
                        "graphql_query": "{ health }",
                    },
                ),
                ("sahasra_fleet_status", None),
                ("sahasra_update_status", None),
                ("sahasra_update_check", {"channel": "beta"}),
                ("sahasra_config_reload", {}),
                ("sahasra_schedule_list", None),
                (
                    "sahasra_schedule_create",
                    {
                        "name": "async-tool-hybrid",
                        "url": "https://shop.example/item",
                        "trigger": {"kind": "poll", "interval_ms": 1000},
                        "execution_profile": "hybrid_protocol",
                        "calibrate_server_clock": True,
                    },
                ),
                (
                    "sahasra_script_run",
                    {
                        "kind": "protocol_pipeline",
                        "pipeline": {
                            "steps": [
                                {
                                    "id": "check_stock",
                                    "method": "GET",
                                    "url": "https://shop.example/api/stock",
                                }
                            ]
                        },
                        "enclave": "shop",
                        "materialize_browser_on_handoff": False,
                    },
                ),
                (
                    "sahasra_script_record",
                    {
                        "hand_id": "h1",
                        "action": "start",
                        "include_hosts": ["shop.example"],
                    },
                ),
                (
                    "sahasra_script_record",
                    {
                        "hand_id": "h1",
                        "action": "status",
                    },
                ),
                (
                    "sahasra_script_record",
                    {
                        "hand_id": "h1",
                        "action": "stop",
                        "script_name": "async-recorded-drop",
                        "save_script": True,
                    },
                ),
            ]

            for tool_name, arguments in calls:
                out = await async_dispatch_tool_call(client, tool_name, arguments)
                self.assertEqual(out["tool"], tool_name)
                json.dumps(out)

            # Policy enforcement & unknown tool on async dispatcher
            gov = await async_dispatch_tool_call(
                client, "governor_status", read_only=True
            )
            self.assertEqual(gov["result"]["watermark"], "warn")

            for ro_tool in (
                "sahasra_engines_matrix",
                "sahasra_audit_export",
                "sahasra_fleet_status",
                "sahasra_update_status",
                "sahasra_schedule_list",
            ):
                ro_res = await async_dispatch_tool_call(
                    client, ro_tool, {}, read_only=True
                )
                self.assertEqual(ro_res["tool"], ro_tool)

            with self.assertRaises(SahasraApiError) as denied_api:
                await async_dispatch_tool_call(
                    client,
                    "sahasra_api_invoke",
                    {"method": "POST", "url": "https://api.example.com/mutate"},
                    read_only=True,
                )
            self.assertEqual(denied_api.exception.code, "POLICY_DENIED")
            self.assertEqual(denied_api.exception.http_status, 403)

            with self.assertRaises(SahasraApiError) as denied:
                await async_dispatch_tool_call(
                    client, "hand_hibernate", {"hand_id": "h1"}, read_only=True
                )
            self.assertEqual(denied.exception.code, "POLICY_DENIED")
            self.assertEqual(denied.exception.http_status, 403)

            with self.assertRaises(SahasraApiError) as unknown:
                await async_dispatch_tool_call(client, "does_not_exist", {})
            self.assertEqual(unknown.exception.code, "INVALID_CONFIG")

    def test_run_script_tool_sync_wrapper_and_validation(self) -> None:
        with SahasraClient(base_url=self.fixture.base_url, timeout=5.0) as client:
            # Keyword arguments form (zero-browser)
            out_kw = run_script_tool(
                client,
                script_name="multi-step-order-pipeline",
                enclave="shop",
                vars={"sku": "TOOL-01"},
                timeout_ms=6000,
                materialize_browser_on_handoff=False,
                notify_desktop=False,
            )
            self.assertEqual(out_kw["tool"], "sahasra_script_run")
            self.assertTrue(out_kw["result"]["ok"])
            self.assertFalse(out_kw["result"]["browser_launched"])
            self.assertEqual(out_kw["result"]["extracted_vars"]["sku"], "TOOL-01")
            json.dumps(out_kw)

            # JSON string arguments form + keyword override (payment handoff)
            out_json = run_script_tool(
                client,
                json.dumps(
                    {
                        "script_name": "restock-watcher",
                        "kind": "python",
                        "enclave": "shop",
                        "materialize_browser_on_handoff": False,
                    }
                ),
                materialize_browser_on_handoff=True,
            )
            self.assertEqual(out_json["tool"], "sahasra_script_run")
            self.assertTrue(out_json["result"]["browser_launched"])
            self.assertEqual(out_json["result"]["handoff_action"], "handoff_payment")
            self.assertEqual(out_json["result"]["hand_id"], "h-script-pay-1")

            # Read-only denial
            with self.assertRaises(SahasraApiError) as denied:
                run_script_tool(
                    client,
                    script_name="multi-step-order-pipeline",
                    read_only=True,
                )
            self.assertEqual(denied.exception.code, "POLICY_DENIED")
            self.assertEqual(denied.exception.http_status, 403)

            # Missing script_name / content / pipeline -> INVALID_CONFIG
            with self.assertRaises(SahasraApiError) as missing:
                run_script_tool(client, {"enclave": "shop"})
            self.assertEqual(missing.exception.code, "INVALID_CONFIG")

            # Invalid kind -> INVALID_CONFIG
            with self.assertRaises(SahasraApiError) as bad_kind:
                run_script_tool(
                    client,
                    script_name="x",
                    kind="ruby",
                )
            self.assertEqual(bad_kind.exception.code, "INVALID_CONFIG")

    async def test_async_run_script_tool_wrapper(self) -> None:
        async with AsyncSahasraClient(
            base_url=self.fixture.base_url, timeout=5.0
        ) as client:
            out = await async_run_script_tool(
                client,
                kind="protocol_pipeline",
                pipeline={
                    "steps": [
                        {
                            "id": "s1",
                            "method": "GET",
                            "url": "https://shop.example/api/stock",
                        }
                    ]
                },
                enclave="shop",
                vars={"sku": "ASYNC-TOOL-1"},
                materialize_browser_on_handoff=False,
            )
            self.assertEqual(out["tool"], "sahasra_script_run")
            self.assertTrue(out["result"]["ok"])
            self.assertFalse(out["result"]["browser_launched"])
            self.assertEqual(out["result"]["extracted_vars"]["sku"], "ASYNC-TOOL-1")

            with self.assertRaises(SahasraApiError) as denied:
                await async_run_script_tool(
                    client,
                    script_name="multi-step-order-pipeline",
                    read_only=True,
                )
            self.assertEqual(denied.exception.code, "POLICY_DENIED")

    def test_record_script_tool_sync_wrapper_and_validation(self) -> None:
        with SahasraClient(base_url=self.fixture.base_url, timeout=5.0) as client:
            # Start via keyword args
            started = record_script_tool(
                client,
                hand_id="h1",
                action="start",
                include_hosts=["shop.example"],
                ignore_static_assets=True,
                max_entries=120,
            )
            self.assertEqual(started["tool"], "sahasra_script_record")
            self.assertTrue(started["result"]["recording"])
            self.assertEqual(started["result"]["max_entries"], 120)
            json.dumps(started)

            # Status via JSON string arguments
            status = record_script_tool(
                client,
                json.dumps({"hand_id": "h1", "action": "status"}),
            )
            self.assertEqual(status["tool"], "sahasra_script_record")
            self.assertEqual(status["result"]["captured_count"], 2)
            self.assertEqual(len(status["result"]["captured_requests"]), 2)
            json.dumps(status)

            # Stop via JSON string arguments + keyword override
            stopped = record_script_tool(
                client,
                json.dumps(
                    {
                        "hand_id": "h1",
                        "action": "stop",
                        "script_name": "initial-name",
                        "save_script": False,
                    }
                ),
                script_name="tool-recorded-flow",
                description="Synthesized via agent tool",
                save_script=True,
                save_cookies_to_vault=True,
                vault_session_key="tool_vault_key",
                min_status=200,
                max_status=299,
            )
            self.assertEqual(stopped["tool"], "sahasra_script_record")
            self.assertEqual(stopped["result"]["saved_script_name"], "tool-recorded-flow")
            self.assertEqual(stopped["result"]["vault_session_key"], "tool_vault_key")
            self.assertEqual(stopped["result"]["synthesized_steps"], 2)
            json.dumps(stopped)

            # Read-only denial
            with self.assertRaises(SahasraApiError) as denied:
                record_script_tool(
                    client,
                    hand_id="h1",
                    action="start",
                    read_only=True,
                )
            self.assertEqual(denied.exception.code, "POLICY_DENIED")
            self.assertEqual(denied.exception.http_status, 403)

            # Validation errors -> INVALID_CONFIG
            with self.assertRaises(SahasraApiError) as bad_action:
                record_script_tool(client, hand_id="h1", action="pause")
            self.assertEqual(bad_action.exception.code, "INVALID_CONFIG")

            with self.assertRaises(SahasraApiError) as bad_hosts:
                record_script_tool(
                    client, {"hand_id": "h1", "action": "start", "include_hosts": "shop.example"}
                )
            self.assertEqual(bad_hosts.exception.code, "INVALID_CONFIG")

            with self.assertRaises(SahasraApiError) as bad_range:
                record_script_tool(
                    client,
                    hand_id="h1",
                    action="stop",
                    min_status=300,
                    max_status=200,
                )
            self.assertEqual(bad_range.exception.code, "INVALID_CONFIG")

    async def test_async_record_script_tool_wrapper(self) -> None:
        async with AsyncSahasraClient(
            base_url=self.fixture.base_url, timeout=5.0
        ) as client:
            started = await async_record_script_tool(
                client,
                hand_id="h1",
                action="start",
                include_hosts=["shop.example"],
                max_entries=80,
            )
            self.assertEqual(started["tool"], "sahasra_script_record")
            self.assertTrue(started["result"]["recording"])
            self.assertEqual(started["result"]["max_entries"], 80)

            status = await async_record_script_tool(
                client,
                hand_id="h1",
                action="status",
            )
            self.assertEqual(status["result"]["captured_count"], 2)

            stopped = await async_record_script_tool(
                client,
                hand_id="h1",
                action="stop",
                script_name="async-tool-recorded",
                save_script=True,
                vault_session_key="async_tool_vault",
            )
            self.assertEqual(stopped["result"]["saved_script_name"], "async-tool-recorded")
            self.assertEqual(stopped["result"]["vault_session_key"], "async_tool_vault")

            with self.assertRaises(SahasraApiError) as denied:
                await async_record_script_tool(
                    client,
                    hand_id="h1",
                    action="stop",
                    read_only=True,
                )
            self.assertEqual(denied.exception.code, "POLICY_DENIED")

    async def test_hand_inspect_sync_and_async_all_kinds_and_validation(self) -> None:
        with SahasraClient(base_url=self.fixture.base_url, timeout=5.0) as client:
            # 1. console (read_only=True allowed)
            con = dispatch_tool_call(
                client,
                "hand_inspect",
                {"hand_id": "h1", "kind": "console", "level": "error", "limit": 5},
                read_only=True,
            )
            self.assertEqual(con["tool"], "hand_inspect")
            self.assertEqual(con["result"]["hand_id"], "h1")
            self.assertEqual(self.fixture.state.last_request()["query"]["clear"], ["false"])
            self.assertEqual(self.fixture.state.last_request()["query"]["level"], ["error"])
            self.assertEqual(self.fixture.state.last_request()["query"]["limit"], ["5"])
            json.dumps(con)

            # 2. network (read_only=True allowed)
            net = dispatch_tool_call(
                client,
                "hand_inspect",
                {
                    "hand_id": "h1",
                    "kind": "network",
                    "status_min": 400,
                    "url_contains": "/api/",
                    "failed_only": True,
                    "limit": 10,
                },
                read_only=True,
            )
            self.assertEqual(net["tool"], "hand_inspect")
            self.assertEqual(net["result"]["hand_id"], "h1")
            self.assertEqual(self.fixture.state.last_request()["query"]["clear"], ["false"])
            self.assertEqual(self.fixture.state.last_request()["query"]["status_min"], ["400"])
            self.assertEqual(self.fixture.state.last_request()["query"]["failed_only"], ["true"])
            json.dumps(net)

            # 3. screenshot
            shot = dispatch_tool_call(
                client,
                "hand_inspect",
                {
                    "hand_id": "h1",
                    "kind": "screenshot",
                    "full_page": True,
                    "format": "jpeg",
                    "quality": 85,
                    "selector": "#app",
                },
                read_only=True,
            )
            self.assertEqual(shot["tool"], "hand_inspect")
            self.assertEqual(shot["result"]["format"], "jpeg")
            self.assertEqual(
                self.fixture.state.last_request()["body"],
                {
                    "full_page": True,
                    "format": "jpeg",
                    "quality": 85,
                    "selector": "#app",
                },
            )
            json.dumps(shot)

            # 4. pdf
            pdf = dispatch_tool_call(
                client,
                "hand_inspect",
                {
                    "hand_id": "h1",
                    "kind": "pdf",
                    "landscape": True,
                    "print_background": False,
                    "scale": 1.25,
                    "page_ranges": "1-2",
                    "prefer_css_page_size": True,
                },
                read_only=True,
            )
            self.assertEqual(pdf["tool"], "hand_inspect")
            self.assertEqual(pdf["result"]["mime_type"], "application/pdf")
            self.assertEqual(
                self.fixture.state.last_request()["body"],
                {
                    "landscape": True,
                    "print_background": False,
                    "scale": 1.25,
                    "page_ranges": "1-2",
                    "prefer_css_page_size": True,
                },
            )
            json.dumps(pdf)

            # 5. Strictly read-only: clear=True rejected; invalid kind / format / scale rejected
            for bad_args in (
                {"hand_id": "h1", "kind": "console", "clear": True},
                {"hand_id": "h1", "kind": "dom"},
                {"hand_id": "h1", "kind": "screenshot", "format": "webp"},
                {"hand_id": "h1", "kind": "screenshot", "quality": 0},
                {"hand_id": "h1", "kind": "pdf", "scale": 3.0},
                {"hand_id": "h1", "kind": "pdf", "scale": 0.05},
                {"hand_id": "h1", "kind": "network", "status_min": 50},
            ):
                with self.assertRaises(SahasraApiError) as err:
                    dispatch_tool_call(client, "hand_inspect", bad_args, read_only=True)
                self.assertEqual(err.exception.code, "INVALID_CONFIG")

        async with AsyncSahasraClient(
            base_url=self.fixture.base_url, timeout=5.0
        ) as aclient:
            for kind in ("console", "network", "screenshot", "pdf"):
                res = await async_dispatch_tool_call(
                    aclient,
                    "hand_inspect",
                    {"hand_id": "h1", "kind": kind},
                    read_only=True,
                )
                self.assertEqual(res["tool"], "hand_inspect")
                self.assertEqual(res["result"]["hand_id"], "h1")
                json.dumps(res)

            with self.assertRaises(SahasraApiError) as bad_clear:
                await async_dispatch_tool_call(
                    aclient,
                    "hand_inspect",
                    {"hand_id": "h1", "kind": "network", "clear": True},
                    read_only=True,
                )
            self.assertEqual(bad_clear.exception.code, "INVALID_CONFIG")

    async def test_swarm_status_include_results_and_pipeline_normalization_sync_async(
        self,
    ) -> None:
        with SahasraClient(base_url=self.fixture.base_url, timeout=5.0) as client:
            # Default include_results=True preserves results
            default_sw = dispatch_tool_call(
                client, "swarm_status", {"swarm_id": "sw-01"}, read_only=True
            )
            self.assertIn("results", default_sw["result"])
            self.assertIsInstance(default_sw["result"]["results"], list)

            # Explicit include_results=True preserves results
            true_sw = dispatch_tool_call(
                client,
                "swarm_status",
                {"swarm_id": "sw-01", "include_results": True},
                read_only=True,
            )
            self.assertIn("results", true_sw["result"])

            # Explicit include_results=False strips results
            false_sw = dispatch_tool_call(
                client,
                "swarm_status",
                {"swarm_id": "sw-01", "include_results": False},
                read_only=True,
            )
            self.assertNotIn("results", false_sw["result"])
            self.assertEqual(false_sw["result"]["swarm_id"], "sw-01")

            # Non-boolean include_results rejected
            with self.assertRaises(SahasraApiError) as bad_inc:
                dispatch_tool_call(
                    client,
                    "swarm_status",
                    {"swarm_id": "sw-01", "include_results": "no"},
                    read_only=True,
                )
            self.assertEqual(bad_inc.exception.code, "INVALID_CONFIG")

            # sahasra_script_run normalizes legacy id -> name & extract_headers -> extract_header
            dispatch_tool_call(
                client,
                "sahasra_script_run",
                {
                    "kind": "protocol_pipeline",
                    "pipeline": {
                        "steps": [
                            {
                                "id": "legacy_step",
                                "method": "GET",
                                "url": "https://shop.example/api/stock",
                                "extract_headers": {"etag": "etag"},
                            }
                        ]
                    },
                    "materialize_browser_on_handoff": False,
                },
            )
            sent_steps = self.fixture.state.last_request()["body"]["pipeline"]["steps"]
            self.assertEqual(
                sent_steps,
                [
                    {
                        "name": "legacy_step",
                        "method": "GET",
                        "url": "https://shop.example/api/stock",
                        "extract_header": {"etag": "etag"},
                    }
                ],
            )

        async with AsyncSahasraClient(
            base_url=self.fixture.base_url, timeout=5.0
        ) as aclient:
            async_true = await async_dispatch_tool_call(
                aclient,
                "swarm_status",
                {"swarm_id": "sw-01", "include_results": True},
                read_only=True,
            )
            self.assertIn("results", async_true["result"])

            async_false = await async_dispatch_tool_call(
                aclient,
                "swarm_status",
                {"swarm_id": "sw-01", "include_results": False},
                read_only=True,
            )
            self.assertNotIn("results", async_false["result"])
            self.assertEqual(async_false["result"]["swarm_id"], "sw-01")


if __name__ == "__main__":
    unittest.main()
