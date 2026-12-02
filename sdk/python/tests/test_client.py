"""Comprehensive sync, async, UDS, transport, and error-handling tests for `sahasra_sdk`.

Uses Python 3.10+ standard library only (`unittest`, `http.server`, `socketserver`,
`threading`, `tempfile`, `asyncio`, `json`, `os`, `urllib.parse`, etc.).
"""

from __future__ import annotations

import http.server
import json
import os
from pathlib import Path
import socket
import socketserver
import tempfile
import threading
import time
import unittest
from typing import Any, Optional
from unittest import mock
from urllib.parse import parse_qs, unquote, urlsplit

from sahasra_sdk import (
    COMMERCIAL_FEATURES,
    ERROR_CODES,
    ActRequest,
    ActResponse,
    ApiEnvelope,
    ApiErrorBody,
    ApiMeta,
    AsyncSahasraClient,
    AuditRecord,
    CreateHandRequest,
    CreateMultiCursorGroupRequest,
    DagApproveRequest,
    DagNodeSpec,
    DagRunRequest,
    DagRunSummary,
    EnclaveConfig,
    EnclaveProxyStatus,
    HandSummary,
    HealthResponse,
    HibernateResponse,
    HumanInputResponse,
    HumanKeyInputRequest,
    HumanPointerInputRequest,
    LicenseStatusResponse,
    MigrateRequest,
    MigrationReport,
    MultiCursorBroadcastRequest,
    MultiCursorBroadcastSummary,
    MultiCursorFollowerSpec,
    MultiCursorGroupInfo,
    NavigateRequest,
    NavigateResponse,
    RamGovernorEnforceResponse,
    RamGovernorStatus,
    ResumeResponse,
    SahasraApiError,
    SahasraClient,
    SahasraError,
    ShutdownResponse,
    SnapshotResponse,
    StartProxyRequest,
    SwarmRunRequest,
    SwarmRunStatus,
    SwarmTaskSpec,
    TakeoverResponse,
    UnixHTTPConnection,
    __version__,
    act_click,
    act_eval,
    act_key,
    act_navigate,
    act_type,
    act_wait_ms,
    api_error_from_response,
    build_request_target,
    encode_path_segment,
    extract_request_id,
    fallback_error_code_for_status,
    is_sahasra_api_error,
    resolve_transport_config,
    unwrap_api_envelope,
)


NOW_ISO = "2026-12-02T13:00:00Z"


def _sample_enclave(name: str = "default") -> dict[str, Any]:
    return {
        "schema_version": 1,
        "enclave": {
            "name": name,
            "description": "Default enclave",
            "tags": ["local"],
            "locale": "en-US",
            "timezone": "UTC",
            "cow_clone_from": None,
        },
        "engine": {
            "engine_mode": "full",
            "driver": "chromium",
            "interaction_mode": "headless",
            "migration_policy": "allow_best_effort",
            "ram_limit_mb": 1024,
            "idle_hibernate_secs": 600,
            "pin": False,
        },
        "network": {
            "isolation_level": "l1",
            "routing_mode": "direct",
            "upstream_proxy_ref": None,
            "strict_isolation": False,
            "shared_asset_cache": False,
            "disable_non_proxied_udp": True,
            "preflight_check": False,
            "allow_domains": ["example.com"],
            "deny_domains": ["blocked.invalid"],
            "audit_log": "metadata",
        },
        "policy": {
            "mode": "autonomous",
            "pause_on_urls": [],
            "pause_on_actions": [],
            "allow_multi_cursor": True,
            "allow_multi_cursor_under_strict_isolation": False,
            "vault_slots": {"email": "vault://default/email"},
        },
    }


def _sample_hand(
    hand_id: str = "h1",
    name: str = "worker-1",
    enclave: str = "default",
    *,
    state: str = "running",
    url: Optional[str] = "https://example.com",
    engine_mode: str = "full",
    interaction_mode: str = "headless",
) -> dict[str, Any]:
    return {
        "hand_id": hand_id,
        "name": name,
        "enclave": enclave,
        "kind": "browser",
        "engine_mode": engine_mode,
        "engine": "chromium" if engine_mode == "full" else "obscura",
        "interaction_mode": interaction_mode,
        "state": state,
        "url": url,
        "title": "Example Domain",
        "rss_mb": 160 if engine_mode == "full" else 48,
        "pid": 42001,
        "snapshot_rev": 2,
        "created_at": NOW_ISO,
        "updated_at": NOW_ISO,
    }


class MockControlPlaneState:
    """Thread-safe recorder and configurable response state for the local `/v1` server."""

    def __init__(self) -> None:
        self.lock = threading.Lock()
        self.requests: list[dict[str, Any]] = []
        self.next_override: Optional[dict[str, Any]] = None
        self.sleep_on_path: dict[str, float] = {}

    def record(
        self,
        method: str,
        raw_path: str,
        path: str,
        query: dict[str, list[str]],
        headers: dict[str, str],
        body: Any,
    ) -> None:
        with self.lock:
            self.requests.append(
                {
                    "method": method,
                    "raw_path": raw_path,
                    "path": path,
                    "query": query,
                    "headers": {k.lower(): v for k, v in headers.items()},
                    "body": body,
                }
            )

    def last_request(self) -> dict[str, Any]:
        with self.lock:
            assert self.requests, "Expected at least one recorded HTTP request"
            return self.requests[-1]

    def pop_override(self) -> Optional[dict[str, Any]]:
        with self.lock:
            ov = self.next_override
            self.next_override = None
            return ov


def _make_handler_class(
    state: MockControlPlaneState,
    *,
    path_prefix: str = "",
) -> type[http.server.BaseHTTPRequestHandler]:
    class ControlPlaneHandler(http.server.BaseHTTPRequestHandler):
        protocol_version = "HTTP/1.1"

        def log_message(self, format: str, *args: Any) -> None:  # noqa: A002
            # Silence stdlib HTTP server stderr logs during unittest runs.
            return

        def _send_raw(
            self,
            status: int,
            body_bytes: bytes,
            *,
            content_type: str = "application/json",
            extra_headers: Optional[dict[str, str]] = None,
        ) -> None:
            self.send_response(status)
            self.send_header("Content-Type", content_type)
            self.send_header("Content-Length", str(len(body_bytes)))
            self.send_header("Connection", "close")
            if extra_headers:
                for key, val in extra_headers.items():
                    self.send_header(key, val)
            self.end_headers()
            try:
                self.wfile.write(body_bytes)
            except (BrokenPipeError, ConnectionResetError):
                return

        def _send_ok(
            self,
            data: Any,
            *,
            status: int = 200,
            request_id: str = "req-ok-001",
        ) -> None:
            envelope = {
                "ok": True,
                "data": data,
                "error": None,
                "meta": {"request_id": request_id, "daemon_version": "0.2.0"},
            }
            payload = json.dumps(envelope).encode("utf-8")
            self._send_raw(
                status,
                payload,
                extra_headers={"X-Request-Id": request_id},
            )

        def _send_api_error(
            self,
            status: int,
            code: str,
            message: str,
            *,
            retryable: bool = False,
            hint: Optional[str] = None,
            details: Any = None,
            meta_request_id: Optional[str] = None,
            header_request_id: Optional[str] = None,
        ) -> None:
            err_body: dict[str, Any] = {
                "code": code,
                "message": message,
                "retryable": retryable,
            }
            if hint is not None:
                err_body["hint"] = hint
            if details is not None:
                err_body["details"] = details
            envelope: dict[str, Any] = {
                "ok": False,
                "data": None,
                "error": err_body,
            }
            if meta_request_id is not None:
                envelope["meta"] = {"request_id": meta_request_id}
            extra_headers = {}
            if header_request_id is not None:
                extra_headers["X-Request-Id"] = header_request_id
            self._send_raw(
                status,
                json.dumps(envelope).encode("utf-8"),
                extra_headers=extra_headers,
            )

        def _dispatch(self, method: str) -> None:
            parsed = urlsplit(self.path)
            raw_path = parsed.path
            effective_path = raw_path
            if path_prefix and effective_path.startswith(path_prefix):
                effective_path = effective_path[len(path_prefix) :] or "/"

            query = parse_qs(parsed.query, keep_blank_values=True)
            content_length = int(self.headers.get("Content-Length", "0") or "0")
            raw_body = self.rfile.read(content_length) if content_length > 0 else b""
            body: Any = None
            if raw_body:
                try:
                    body = json.loads(raw_body.decode("utf-8"))
                except json.JSONDecodeError:
                    body = raw_body.decode("utf-8", errors="replace")

            state.record(
                method,
                raw_path,
                effective_path,
                query,
                dict(self.headers.items()),
                body,
            )

            delay = state.sleep_on_path.get(effective_path)
            if delay:
                time.sleep(delay)

            override = state.pop_override()
            if override is not None:
                self._send_raw(
                    override.get("status", 500),
                    override.get("body", b""),
                    content_type=override.get("content_type", "application/json"),
                    extra_headers=override.get("headers"),
                )
                return

            self._route(method, effective_path, query, body)

        def _route(
            self,
            method: str,
            path: str,
            query: dict[str, list[str]],
            body: Any,
        ) -> None:
            # 1. Health, license, enclaves
            if method == "GET" and path == "/v1/health":
                self._send_ok(
                    {
                        "status": "ok",
                        "version": "0.2.0",
                        "pid": 12345,
                        "uptime_secs": 900,
                        "edition": "community",
                        "active_hands": 2,
                        "total_rss_mb": 320,
                        "max_ram_mb": 2048,
                        "socket_path": "/tmp/sahasrad.sock",
                        "extra_server_field": "ignored-safely",
                    }
                )
                return

            if method == "GET" and path == "/v1/license":
                self._send_ok(
                    {
                        "edition": "pro",
                        "valid": True,
                        "license_id": "lic_01TEST",
                        "holder": "qa@example.com",
                        "seats": 2,
                        "issued_at": NOW_ISO,
                        "expires_at": None,
                        "major_version_cap": 1,
                        "enabled_features": list(COMMERCIAL_FEATURES[:9]),
                        "license_path": "/etc/sahasra/license.key",
                    }
                )
                return

            if method == "GET" and path == "/v1/enclaves":
                self._send_ok([_sample_enclave("default"), _sample_enclave("research")])
                return

            # 2. Enclave proxy routes
            if path.startswith("/v1/enclaves/"):
                rest = path[len("/v1/enclaves/") :]
                parts = rest.split("/")
                if len(parts) == 3 and parts[1] == "proxy":
                    enclave_name = unquote(parts[0])
                    action = parts[2]
                    if method == "POST" and action == "start":
                        self._send_ok(
                            {
                                "enclave": enclave_name,
                                "running": True,
                                "listen_addr": "127.0.0.1:41001",
                                "routing_mode": (body or {}).get("routing_mode")
                                or "proxy",
                                "fail_closed": True,
                                "upstream_configured": bool(
                                    (body or {}).get("upstream_endpoint")
                                ),
                                "upstream_healthy": True,
                                "requests_allowed": 5,
                                "requests_blocked": 1,
                                "fail_closed_blocks": 0,
                                "active_tunnels": 2,
                            }
                        )
                        return
                    if method == "POST" and action == "stop":
                        self._send_ok(
                            {
                                "enclave": enclave_name,
                                "running": False,
                                "listen_addr": None,
                                "routing_mode": "proxy",
                                "fail_closed": True,
                                "upstream_configured": True,
                                "upstream_healthy": False,
                                "requests_allowed": 5,
                                "requests_blocked": 1,
                                "fail_closed_blocks": 0,
                                "active_tunnels": 0,
                            }
                        )
                        return
                    if method == "GET" and action == "status":
                        self._send_ok(
                            {
                                "enclave": enclave_name,
                                "running": True,
                                "listen_addr": "127.0.0.1:41001",
                                "routing_mode": "direct",
                                "fail_closed": False,
                                "upstream_configured": False,
                                "upstream_healthy": False,
                                "requests_allowed": 12,
                                "requests_blocked": 0,
                                "fail_closed_blocks": 0,
                                "active_tunnels": 1,
                            }
                        )
                        return

            # 3. Hands collection
            if path == "/v1/hands":
                if method == "GET":
                    enclave_filter = (query.get("enclave") or ["default"])[0]
                    state_filter = (query.get("state") or ["running"])[0]
                    self._send_ok(
                        [_sample_hand("h1", "alpha", enclave_filter, state=state_filter)]
                    )
                    return
                if method == "POST":
                    req = body or {}
                    self._send_ok(
                        _sample_hand(
                            "h-created",
                            req.get("name", "unnamed"),
                            req.get("enclave", "default"),
                            url=req.get("url"),
                            engine_mode=req.get("engine_mode", "full"),
                            interaction_mode=req.get("interaction_mode", "headless"),
                        ),
                        status=201,
                    )
                    return

            # 4. Individual hand routes
            if path.startswith("/v1/hands/"):
                rest = path[len("/v1/hands/") :]
                parts = rest.split("/")
                hand_id = unquote(parts[0])
                if len(parts) == 1:
                    if method == "GET":
                        if hand_id == "missing":
                            self._send_api_error(
                                404,
                                "HAND_NOT_FOUND",
                                f"hand not found: {hand_id}",
                                retryable=False,
                                hint="Run list_hands() to see active hands.",
                                details={"hand_id": hand_id},
                                meta_request_id="req-meta-404",
                                header_request_id="req-hdr-404",
                            )
                            return
                        self._send_ok(_sample_hand(hand_id, f"name-{hand_id}"))
                        return
                    if method == "DELETE":
                        self._send_ok(
                            _sample_hand(hand_id, f"name-{hand_id}", state="closed")
                        )
                        return

                if len(parts) == 2 and method == "POST":
                    sub = parts[1]
                    req = body or {}
                    if sub == "navigate":
                        self._send_ok(
                            {
                                "hand_id": hand_id,
                                "url": req.get("url") or "https://example.org",
                                "title": "Navigated Page",
                                "snapshot_rev": 3,
                            }
                        )
                        return
                    if sub == "snapshot":
                        self._send_ok(
                            {
                                "hand_id": hand_id,
                                "rev": 4,
                                "url": "https://example.org",
                                "title": "Navigated Page",
                                "changed": True,
                                "mode": req.get("mode", "full"),
                                "nodes": [
                                    {
                                        "handle": f"@{hand_id}:e1",
                                        "role": "textbox",
                                        "name": "Search",
                                        "value": "",
                                        "focusable": True,
                                    },
                                    {
                                        "handle": f"@{hand_id}:e2",
                                        "role": "button",
                                        "name": "Submit",
                                        "value": None,
                                        "focusable": True,
                                    },
                                ],
                                "removed_handles": [f"@{hand_id}:e0"],
                                "text": f"@{hand_id}:e1 textbox 'Search'",
                            }
                        )
                        return
                    if sub in ("act", "batch"):
                        actions = req.get("actions", [])
                        self._send_ok(
                            {
                                "hand_id": hand_id,
                                "applied": len(actions),
                                "url": "https://example.org/done",
                                "snapshot_rev": 5 if sub == "act" else 6,
                            }
                        )
                        return
                    if sub == "takeover":
                        self._send_ok(
                            {
                                "hand_id": hand_id,
                                "state": "paused",
                                "interaction_mode": "takeover",
                                "takeover_token": "tok_takeover_123",
                                "agent_queue_frozen": True,
                                "zero_restart": True,
                                "reason": req.get("reason") or "human requested",
                                "url": "https://example.org/mfa",
                            }
                        )
                        return
                    if sub == "resume":
                        self._send_ok(
                            {
                                "hand_id": hand_id,
                                "previous_state": "paused",
                                "state": "running",
                                "interaction_mode": "headless",
                                "url": "https://example.org/dashboard",
                                "snapshot_rev": 7,
                                "human_note": req.get("human_note"),
                                "agent_queue_frozen": False,
                                "restored_from_checkpoint": True,
                                "cookies_restored": 4,
                                "local_storage_restored": 2,
                            }
                        )
                        return
                    if sub == "hibernate":
                        self._send_ok(
                            {
                                "hand_id": hand_id,
                                "previous_state": "running",
                                "state": "hibernated",
                                "child_processes": 0,
                                "rss_mb": 0,
                                "checkpoint_saved": True,
                                "url": "https://example.org/dashboard",
                                "cookies_saved": 4,
                                "local_storage_keys": 2,
                            }
                        )
                        return
                    if sub == "migrate":
                        to_mode = req.get("target_mode", "full")
                        to_engine = req.get("target_engine") or (
                            "chromium" if to_mode == "full" else "obscura"
                        )
                        self._send_ok(
                            {
                                "hand_id": hand_id,
                                "from_mode": "eco",
                                "to_mode": to_mode,
                                "from_engine": "obscura",
                                "to_engine": to_engine,
                                "url": "https://example.org/app",
                                "url_preserved": True,
                                "cookies_migrated": 6,
                                "cookies_total": 6,
                                "local_storage_migrated": 3,
                                "local_storage_total": 4,
                                "dom_state_preserved": False,
                                "duration_ms": 84,
                                "fallback_reason": None,
                                "warnings": [
                                    "IndexedDB and ServiceWorker registrations are not migrated"
                                ],
                                "non_migratable_items": [
                                    "indexeddb",
                                    "service_worker",
                                ],
                            }
                        )
                        return
                    if sub == "input":
                        self._send_ok(
                            {
                                "hand_id": hand_id,
                                "accepted": True,
                                "kind": req.get("kind", "pointer"),
                                "rtt_ms": 3,
                            }
                        )
                        return

            # 5. Swarms
            if path == "/v1/swarms":
                if method == "POST":
                    tasks = (body or {}).get("tasks", [])
                    self._send_ok(
                        {
                            "swarm_id": "sw-01",
                            "total": len(tasks),
                            "completed": len(tasks),
                            "failed": 0,
                            "running": 0,
                            "results": [
                                {
                                    "task_id": t["id"],
                                    "hand_id": f"h-{idx + 1}",
                                    "state": "succeeded",
                                    "url": t["url"],
                                    "elapsed_ms": 120,
                                    "snapshot_rev": 2,
                                    "output": "ok",
                                    "error": None,
                                }
                                for idx, t in enumerate(tasks)
                            ],
                        },
                        status=201,
                    )
                    return
                if method == "GET":
                    self._send_ok(
                        [
                            {
                                "swarm_id": "sw-01",
                                "total": 1,
                                "completed": 1,
                                "failed": 0,
                                "running": 0,
                                "results": [],
                            }
                        ]
                    )
                    return

            if method == "GET" and path.startswith("/v1/swarms/"):
                swarm_id = unquote(path[len("/v1/swarms/") :])
                self._send_ok(
                    {
                        "swarm_id": swarm_id,
                        "total": 2,
                        "completed": 1,
                        "failed": 0,
                        "running": 1,
                        "results": [
                            {
                                "task_id": "t1",
                                "hand_id": "h1",
                                "state": "succeeded",
                                "url": "https://example.com",
                                "elapsed_ms": 95,
                                "snapshot_rev": 2,
                                "output": "done",
                                "error": None,
                            }
                        ],
                    }
                )
                return

            # 6. Workflow DAGs
            if path == "/v1/dags/runs":
                if method == "POST":
                    req = body or {}
                    nodes = req.get("nodes", [])
                    self._send_ok(
                        {
                            "run_id": "dag-run-1",
                            "workflow_name": req.get("name", "workflow"),
                            "state": "paused_for_approval",
                            "pending_gates": ["gate-1"],
                            "failed_nodes": [],
                            "rejected_gate": None,
                            "rejection_reason": None,
                            "total_nodes": len(nodes),
                            "completed_nodes": 1,
                            "executed_waves": [["open"]],
                            "nodes": [
                                {
                                    "node_id": "open",
                                    "kind": "browser",
                                    "status": "succeeded",
                                    "depends_on": [],
                                    "hand_id": "dag-h1",
                                    "output": "ok: https://example.com",
                                    "error": None,
                                    "attempts": 1,
                                    "started_at": NOW_ISO,
                                    "finished_at": NOW_ISO,
                                },
                                {
                                    "node_id": "gate-1",
                                    "kind": "approval",
                                    "status": "waiting_approval",
                                    "depends_on": ["open"],
                                    "hand_id": None,
                                    "output": None,
                                    "error": None,
                                    "attempts": 0,
                                    "started_at": None,
                                    "finished_at": None,
                                },
                            ],
                            "checkpoint": {
                                "schema_version": 1,
                                "run_id": "dag-run-1",
                                "workflow_name": req.get("name", "workflow"),
                                "created_at": NOW_ISO,
                                "updated_at": NOW_ISO,
                                "nodes": {},
                                "approvals": {},
                            },
                            "created_at": NOW_ISO,
                            "updated_at": NOW_ISO,
                        },
                        status=201,
                    )
                    return
                if method == "GET":
                    self._send_ok(
                        [
                            {
                                "run_id": "dag-run-1",
                                "workflow_name": "deploy",
                                "state": "completed",
                                "pending_gates": [],
                                "failed_nodes": [],
                                "total_nodes": 1,
                                "completed_nodes": 1,
                                "executed_waves": [["open"]],
                                "nodes": [],
                                "checkpoint": {},
                                "created_at": NOW_ISO,
                                "updated_at": NOW_ISO,
                            }
                        ]
                    )
                    return

            if path.startswith("/v1/dags/runs/"):
                rest = path[len("/v1/dags/runs/") :]
                parts = rest.split("/")
                run_id = unquote(parts[0])
                if len(parts) == 1 and method == "GET":
                    self._send_ok(
                        {
                            "run_id": run_id,
                            "workflow_name": "deploy",
                            "state": "paused_for_approval",
                            "pending_gates": ["gate-1"],
                            "failed_nodes": [],
                            "total_nodes": 2,
                            "completed_nodes": 1,
                            "executed_waves": [["open"]],
                            "nodes": [],
                            "checkpoint": {"schema_version": 1, "run_id": run_id},
                            "created_at": NOW_ISO,
                            "updated_at": NOW_ISO,
                        }
                    )
                    return
                if len(parts) == 2 and parts[1] == "approve" and method == "POST":
                    req = body or {}
                    approved = bool(req.get("approved", True))
                    self._send_ok(
                        {
                            "run_id": run_id,
                            "workflow_name": "deploy",
                            "state": "completed" if approved else "rejected",
                            "pending_gates": [],
                            "failed_nodes": [],
                            "rejected_gate": None if approved else req.get("node_id"),
                            "rejection_reason": None if approved else req.get("note"),
                            "total_nodes": 2,
                            "completed_nodes": 2 if approved else 1,
                            "executed_waves": [["open"], ["gate-1"]],
                            "nodes": [],
                            "checkpoint": {"schema_version": 1, "run_id": run_id},
                            "created_at": NOW_ISO,
                            "updated_at": NOW_ISO,
                        }
                    )
                    return

            # 7. Multi-Cursor sync groups
            if path == "/v1/multicursor/groups":
                if method == "POST":
                    req = body or {}
                    followers = [f["hand_id"] for f in req.get("followers", [])]
                    self._send_ok(
                        {
                            "group_id": req.get("group_id") or "mc-1",
                            "leader": req.get("leader", "h1"),
                            "followers": followers,
                            "jitter_min_ms": req.get("jitter_min_ms", 0),
                            "jitter_max_ms": req.get("jitter_max_ms", 0),
                            "broadcasts_sent": 0,
                            "created_at": NOW_ISO,
                        },
                        status=201,
                    )
                    return
                if method == "GET":
                    self._send_ok(
                        [
                            {
                                "group_id": "mc-1",
                                "leader": "h1",
                                "followers": ["h2", "h3"],
                                "jitter_min_ms": 10,
                                "jitter_max_ms": 40,
                                "broadcasts_sent": 1,
                                "created_at": NOW_ISO,
                            }
                        ]
                    )
                    return

            if (
                method == "POST"
                and path.startswith("/v1/multicursor/groups/")
                and path.endswith("/broadcast")
            ):
                group_id = unquote(
                    path[len("/v1/multicursor/groups/") : -len("/broadcast")]
                )
                self._send_ok(
                    {
                        "seq": 1,
                        "group_id": group_id,
                        "leader": "h1",
                        "total_followers": 2,
                        "delivered": 1,
                        "skipped": 1,
                        "failed": 0,
                        "deliveries": [
                            {
                                "hand_id": "h2",
                                "status": "delivered",
                                "redacted_summary": "type [REDACTED] into Email",
                                "error": None,
                                "jitter_ms": 15,
                            },
                            {
                                "hand_id": "h3",
                                "status": "skipped_takeover",
                                "redacted_summary": None,
                                "error": None,
                                "jitter_ms": 0,
                            },
                        ],
                        "timestamp": NOW_ISO,
                    }
                )
                return

            # 8. RAM Governor
            if method == "GET" and path == "/v1/governor/status":
                self._send_ok(
                    {
                        "watermark": "warn",
                        "used_mb": 1600,
                        "limit_mb": 2048,
                        "utilization_pct": 78,
                        "overshoot_pct": 0.0,
                        "active_hands": 4,
                        "hibernated_hands": 2,
                        "recommended_evictions": ["h2", "h4"],
                    }
                )
                return

            if method == "POST" and path == "/v1/governor/enforce":
                req = body or {}
                dry_run = bool(req.get("dry_run", False))
                self._send_ok(
                    {
                        "watermark_before": "critical",
                        "watermark_after": "critical" if dry_run else "normal",
                        "used_mb_before": 1900,
                        "used_mb_after": 1900 if dry_run else 1200,
                        "limit_mb": 2048,
                        "overshoot_pct": 0.0,
                        "evicted_hands": ["h2", "h4"],
                        "enforcement_ms": 14,
                        "dry_run": dry_run,
                    }
                )
                return

            # 9. Audit & Shutdown
            if method == "GET" and path == "/v1/audit":
                self._send_ok(
                    [
                        {
                            "id": "00000000-0000-4000-8000-000000000001",
                            "timestamp": NOW_ISO,
                            "enclave": (query.get("enclave") or ["default"])[0],
                            "hand_id": (query.get("hand_id") or ["h1"])[0],
                            "actor": "local-user",
                            "action": "hand.create",
                            "outcome": "ok",
                            "metadata": {"url": "https://example.com"},
                        }
                    ]
                )
                return

            if method == "POST" and path == "/v1/shutdown":
                self._send_ok({"shutting_down": True, "closed_hands": 3})
                return

            self._send_api_error(
                404,
                "HAND_NOT_FOUND",
                f"route not found: {method} {path}",
                header_request_id="req-fallback-404",
            )

        def do_GET(self) -> None:
            self._dispatch("GET")

        def do_POST(self) -> None:
            self._dispatch("POST")

        def do_DELETE(self) -> None:
            self._dispatch("DELETE")

    return ControlPlaneHandler


class _ThreadingUnixHTTPServer(
    socketserver.ThreadingMixIn, socketserver.UnixStreamServer
):
    daemon_threads = True
    allow_reuse_address = True


class _LocalHTTPServerFixture:
    def __init__(self, *, path_prefix: str = "") -> None:
        self.state = MockControlPlaneState()
        handler = _make_handler_class(self.state, path_prefix=path_prefix)
        self.server = http.server.ThreadingHTTPServer(("127.0.0.1", 0), handler)
        self.port = self.server.server_address[1]
        self.base_url = f"http://127.0.0.1:{self.port}{path_prefix}"
        self._thread = threading.Thread(
            target=self.server.serve_forever,
            kwargs={"poll_interval": 0.02},
            daemon=True,
        )

    def start(self) -> _LocalHTTPServerFixture:
        self._thread.start()
        return self

    def close(self) -> None:
        self.server.shutdown()
        self.server.server_close()
        self._thread.join(timeout=3.0)


class _LocalUnixHTTPServerFixture:
    def __init__(self) -> None:
        self.state = MockControlPlaneState()
        self._tmpdir = tempfile.TemporaryDirectory(prefix="sahasra_uds_")
        self.socket_path = str(Path(self._tmpdir.name) / "cp.sock")
        handler = _make_handler_class(self.state)
        self.server = _ThreadingUnixHTTPServer(self.socket_path, handler)
        self._thread = threading.Thread(
            target=self.server.serve_forever,
            kwargs={"poll_interval": 0.02},
            daemon=True,
        )

    def start(self) -> _LocalUnixHTTPServerFixture:
        self._thread.start()
        return self

    def close(self) -> None:
        self.server.shutdown()
        self.server.server_close()
        self._thread.join(timeout=3.0)
        self._tmpdir.cleanup()


class TestSyncClientAllRoutes(unittest.TestCase):
    """Verifies all 33 `/v1` HTTP routes on synchronous `SahasraClient`."""

    fixture: _LocalHTTPServerFixture
    client: SahasraClient

    @classmethod
    def setUpClass(cls) -> None:
        cls.fixture = _LocalHTTPServerFixture().start()

    @classmethod
    def tearDownClass(cls) -> None:
        cls.fixture.close()

    def setUp(self) -> None:
        self.client = SahasraClient(
            base_url=self.fixture.base_url,
            bearer_token="secret-sync-token",
            headers={"X-Custom-Client": "py-test-sync"},
            timeout=5.0,
        )

    def tearDown(self) -> None:
        self.client.close()

    def test_version_and_context_manager(self) -> None:
        self.assertEqual(__version__, "0.2.0")
        with SahasraClient(base_url=self.fixture.base_url) as cli:
            self.assertEqual(cli.base_url, self.fixture.base_url)
            self.assertIsNone(cli.socket_path)
            health = cli.health()
            self.assertIsInstance(health, HealthResponse)
            self.assertEqual(health.status, "ok")

    def test_all_33_v1_routes_sync(self) -> None:
        # 1. health
        health = self.client.health()
        self.assertEqual(health.status, "ok")
        self.assertEqual(health.edition, "community")
        self.assertEqual(health.active_hands, 2)
        req = self.fixture.state.last_request()
        self.assertEqual(req["headers"]["authorization"], "Bearer secret-sync-token")
        self.assertEqual(req["headers"]["x-custom-client"], "py-test-sync")

        # 2. license
        lic = self.client.license()
        self.assertIsInstance(lic, LicenseStatusResponse)
        self.assertEqual(lic.edition, "pro")
        self.assertTrue(lic.valid)
        self.assertEqual(lic.seats, 2)
        self.assertEqual(len(lic.enabled_features), 9)

        # 3. list_enclaves
        enclaves = self.client.list_enclaves()
        self.assertEqual(len(enclaves), 2)
        self.assertIsInstance(enclaves[0], EnclaveConfig)
        self.assertEqual(enclaves[0].enclave.name, "default")
        self.assertEqual(enclaves[1].enclave.name, "research")

        # 4. list_hands with query params
        hands = self.client.list_hands(
            state="paused",
            enclave="research",
            include_hibernated=False,
        )
        self.assertEqual(len(hands), 1)
        self.assertIsInstance(hands[0], HandSummary)
        self.assertEqual(hands[0].state, "paused")
        req = self.fixture.state.last_request()
        self.assertEqual(req["query"]["state"], ["paused"])
        self.assertEqual(req["query"]["enclave"], ["research"])
        self.assertEqual(req["query"]["include_hibernated"], ["false"])

        # 5. create_hand (kwargs + CreateHandRequest)
        created = self.client.create_hand(
            "checkout-bot",
            enclave="research",
            url="https://example.com/start",
            engine_mode="eco",
            interaction_mode="observe",
        )
        self.assertEqual(created.hand_id, "h-created")
        self.assertEqual(created.engine_mode, "eco")
        self.assertEqual(created.engine, "obscura")
        created_from_dto = self.client.create_hand(
            CreateHandRequest(name="dto-hand", enclave="default", url="https://example.com")
        )
        self.assertEqual(created_from_dto.name, "dto-hand")

        # 6. get_hand (with special chars verifying percent-encoding)
        got = self.client.get_hand("hand/alpha 1")
        self.assertEqual(got.hand_id, "hand/alpha 1")
        self.assertEqual(
            self.fixture.state.last_request()["raw_path"],
            "/v1/hands/hand%2Falpha%201",
        )

        # 7. delete_hand
        deleted = self.client.delete_hand("h1")
        self.assertEqual(deleted.state, "closed")
        self.assertEqual(self.fixture.state.last_request()["method"], "DELETE")

        # 8. navigate (kwargs + NavigateRequest)
        nav = self.client.navigate("h1", "https://example.org", action="goto")
        self.assertIsInstance(nav, NavigateResponse)
        self.assertEqual(nav.url, "https://example.org")
        self.assertEqual(nav.snapshot_rev, 3)
        nav2 = self.client.navigate("h1", NavigateRequest(action="reload"))
        self.assertEqual(nav2.hand_id, "h1")
        self.assertEqual(self.fixture.state.last_request()["body"]["action"], "reload")

        # 9. snapshot
        snap = self.client.snapshot("h1", mode="diff", since_rev=2, max_nodes=25)
        self.assertIsInstance(snap, SnapshotResponse)
        self.assertEqual(snap.mode, "diff")
        self.assertEqual(len(snap.nodes), 2)
        self.assertEqual(snap.nodes[0].handle, "@h1:e1")
        self.assertEqual(
            self.fixture.state.last_request()["body"],
            {"mode": "diff", "since_rev": 2, "max_nodes": 25},
        )

        # 10. act (all 6 action builders + ActRequest)
        act_steps = [
            act_navigate("https://example.org"),
            act_click("@h1:e2"),
            act_type("@h1:e1", "hello", submit=True),
            act_key("Enter"),
            act_wait_ms(50),
            act_eval("document.title"),
        ]
        act_res = self.client.act("h1", ActRequest(actions=act_steps))
        self.assertIsInstance(act_res, ActResponse)
        self.assertEqual(act_res.applied, 6)
        self.assertEqual(self.fixture.state.last_request()["path"], "/v1/hands/h1/act")

        # 11. batch
        batch_res = self.client.batch("h1", [act_click("@h1:e2"), act_wait_ms(10)])
        self.assertEqual(batch_res.applied, 2)
        self.assertEqual(batch_res.snapshot_rev, 6)
        self.assertEqual(self.fixture.state.last_request()["path"], "/v1/hands/h1/batch")

        # 12. takeover
        to = self.client.takeover("h1", reason="MFA challenge")
        self.assertIsInstance(to, TakeoverResponse)
        self.assertEqual(to.state, "paused")
        self.assertEqual(to.interaction_mode, "takeover")
        self.assertTrue(to.agent_queue_frozen)
        self.assertTrue(to.zero_restart)
        self.assertEqual(to.reason, "MFA challenge")

        # 13. resume (human_note + note alias)
        resumed = self.client.resume("h1", human_note="MFA solved", snapshot=True)
        self.assertIsInstance(resumed, ResumeResponse)
        self.assertEqual(resumed.state, "running")
        self.assertTrue(resumed.restored_from_checkpoint)
        self.assertEqual(resumed.human_note, "MFA solved")
        resumed_alias = self.client.resume("h1", note="via-alias", snapshot=False)
        self.assertEqual(resumed_alias.human_note, "via-alias")
        self.assertEqual(
            self.fixture.state.last_request()["body"],
            {"human_note": "via-alias", "snapshot": False},
        )

        # 14. hibernate_hand
        hib = self.client.hibernate_hand("h1", reason="idle")
        self.assertIsInstance(hib, HibernateResponse)
        self.assertEqual(hib.state, "hibernated")
        self.assertTrue(hib.checkpoint_saved)
        self.assertEqual(hib.cookies_saved, 4)

        # 15. migrate_hand
        mig = self.client.migrate_hand(
            "h1",
            "full",
            target_engine="chromium",
            reason="needs-webgl",
        )
        self.assertIsInstance(mig, MigrationReport)
        self.assertEqual(mig.from_mode, "eco")
        self.assertEqual(mig.to_mode, "full")
        self.assertEqual(mig.from_engine, "obscura")
        self.assertEqual(mig.to_engine, "chromium")
        self.assertTrue(mig.url_preserved)
        self.assertEqual(mig.cookies_migrated, 6)
        self.assertEqual(mig.local_storage_migrated, 3)
        self.assertEqual(mig.local_storage_total, 4)
        self.assertEqual(mig.duration_ms, 84)
        self.assertEqual(mig.non_migratable_items, ["indexeddb", "service_worker"])
        # Also verify MigrateRequest DTO path
        mig2 = self.client.migrate_hand("h1", MigrateRequest(target_mode="eco"))
        self.assertEqual(mig2.to_mode, "eco")

        # 16. send_hand_input (pointer + key)
        ptr_res = self.client.send_hand_input(
            "h1",
            HumanPointerInputRequest(
                event="down",
                x=120.5,
                y=240.25,
                button="left",
                click_count=1,
            ),
        )
        self.assertIsInstance(ptr_res, HumanInputResponse)
        self.assertTrue(ptr_res.accepted)
        self.assertEqual(ptr_res.kind, "pointer")
        self.assertEqual(
            self.fixture.state.last_request()["body"],
            {
                "kind": "pointer",
                "event": "down",
                "x": 120.5,
                "y": 240.25,
                "button": "left",
                "click_count": 1,
            },
        )
        key_res = self.client.send_hand_input(
            "h1",
            HumanKeyInputRequest(
                event="down",
                key="Enter",
                code="Enter",
                text="\r",
                modifiers=2,
            ),
        )
        self.assertTrue(key_res.accepted)
        self.assertEqual(key_res.kind, "key")
        self.assertEqual(self.fixture.state.last_request()["body"]["modifiers"], 2)

        # 17-19. start_swarm_run, list_swarm_runs, get_swarm_run
        sw = self.client.start_swarm_run(
            [SwarmTaskSpec(id="t1", url="https://example.com", actions=[act_wait_ms(10)])],
            concurrency=2,
            enclave="research",
        )
        self.assertIsInstance(sw, SwarmRunStatus)
        self.assertEqual(sw.swarm_id, "sw-01")
        self.assertEqual(sw.total, 1)
        self.assertEqual(sw.results[0].state, "succeeded")
        sw_dto = self.client.start_swarm_run(
            SwarmRunRequest(
                tasks=[SwarmTaskSpec(id="t2", url="https://example.org")],
                concurrency=3,
                enclave="default",
            )
        )
        self.assertEqual(sw_dto.total, 1)

        sw_list = self.client.list_swarm_runs()
        self.assertEqual(len(sw_list), 1)
        sw_get = self.client.get_swarm_run("sw-01")
        self.assertEqual(sw_get.swarm_id, "sw-01")
        self.assertEqual(sw_get.running, 1)

        # 20-23. start_dag_run, list_dag_runs, get_dag_run, approve_dag_node
        dag = self.client.start_dag_run(
            "checkout-flow",
            [
                DagNodeSpec(id="open", kind="browser", url="https://example.com"),
                DagNodeSpec(
                    id="gate-1",
                    kind="approval",
                    prompt="Approve checkout?",
                    depends_on=["open"],
                ),
            ],
            concurrency=2,
            enclave="default",
        )
        self.assertIsInstance(dag, DagRunSummary)
        self.assertEqual(dag.state, "paused_for_approval")
        self.assertEqual(dag.pending_gates, ["gate-1"])
        self.assertEqual(len(dag.nodes), 2)
        self.assertEqual(dag.nodes[1].status, "waiting_approval")

        dag_from_req = self.client.start_dag_run(
            DagRunRequest(
                name="req-flow",
                nodes=[DagNodeSpec(id="n1", kind="cli", command=["echo", "hi"])],
            )
        )
        self.assertEqual(dag_from_req.workflow_name, "req-flow")

        dags = self.client.list_dag_runs()
        self.assertEqual(len(dags), 1)
        dag_got = self.client.get_dag_run("dag-run-1")
        self.assertEqual(dag_got.run_id, "dag-run-1")

        dag_approved = self.client.approve_dag_node(
            "dag-run-1",
            "gate-1",
            approved=True,
            reviewer="alice",
            note="LGTM",
        )
        self.assertEqual(dag_approved.state, "completed")
        dag_rejected = self.client.approve_dag_node(
            "dag-run-1",
            DagApproveRequest(
                node_id="gate-1",
                approved=False,
                reviewer="bob",
                note="Wait",
            ),
        )
        self.assertEqual(dag_rejected.state, "rejected")
        self.assertEqual(dag_rejected.rejected_gate, "gate-1")

        # 24-26. Multi-cursor create, list, broadcast + secret redaction in repr
        follower_spec = MultiCursorFollowerSpec(
            hand_id="h3",
            enclave="default",
            vars={"email": "b@example.com"},
            secrets={"totp": "super-secret-123"},
        )
        self.assertNotIn("super-secret-123", repr(follower_spec))
        self.assertIn("[REDACTED]", repr(follower_spec))

        mc_group = self.client.create_multicursor_group(
            "h1",
            ["h2", follower_spec],
            group_id="mc-custom",
            jitter_min_ms=5,
            jitter_max_ms=25,
        )
        self.assertIsInstance(mc_group, MultiCursorGroupInfo)
        self.assertEqual(mc_group.group_id, "mc-custom")
        self.assertEqual(mc_group.followers, ["h2", "h3"])
        self.assertEqual(
            self.fixture.state.last_request()["body"]["followers"][0],
            {"hand_id": "h2"},
        )

        mc_list = self.client.list_multicursor_groups()
        self.assertEqual(len(mc_list), 1)

        bcast_req = MultiCursorBroadcastRequest(
            action={"kind": "key", "key": "Enter"},
            extra_vars={"env": "prod"},
            extra_secrets={"api_key": "top-secret-key"},
        )
        self.assertNotIn("top-secret-key", repr(bcast_req))
        bcast = self.client.broadcast_multicursor(
            "mc-custom",
            {
                "kind": "type",
                "target": {"role": "textbox", "name": "Email"},
                "text_template": "{{email}}",
            },
            extra_vars={"domain": "example.com"},
            extra_secrets={"otp": "999999"},
        )
        self.assertIsInstance(bcast, MultiCursorBroadcastSummary)
        self.assertEqual(bcast.delivered, 1)
        self.assertEqual(bcast.skipped, 1)
        self.assertEqual(bcast.deliveries[1].status, "skipped_takeover")

        # 27-29. Enclave proxy start, status, stop + password redaction in repr
        proxy_req = StartProxyRequest(
            port=0,
            upstream_endpoint="127.0.0.1:8080",
            upstream_username="proxyuser",
            upstream_password="my-proxy-password",
            routing_mode="proxy",
        )
        self.assertNotIn("my-proxy-password", repr(proxy_req))
        self.assertIn("[REDACTED]", repr(proxy_req))

        p_start = self.client.start_enclave_proxy(
            "default",
            port=0,
            upstream_endpoint="127.0.0.1:8080",
            upstream_username="u",
            upstream_password="p",
            routing_mode="proxy",
            upstream_healthy=True,
            deny_domains=["evil.invalid"],
            allow_domains=["example.com"],
        )
        self.assertIsInstance(p_start, EnclaveProxyStatus)
        self.assertTrue(p_start.running)
        self.assertTrue(p_start.upstream_configured)
        self.assertEqual(p_start.routing_mode, "proxy")

        p_status = self.client.get_enclave_proxy_status("default")
        self.assertTrue(p_status.running)
        self.assertEqual(p_status.requests_allowed, 12)

        p_stop = self.client.stop_enclave_proxy("default")
        self.assertFalse(p_stop.running)
        self.assertIsNone(p_stop.listen_addr)

        # 30-31. Governor status & enforce
        gov = self.client.get_governor_status()
        self.assertIsInstance(gov, RamGovernorStatus)
        self.assertEqual(gov.watermark, "warn")
        self.assertEqual(gov.utilization_pct, 78)
        self.assertEqual(gov.recommended_evictions, ["h2", "h4"])

        enforced = self.client.enforce_governor(dry_run=True, force_target_mb=1024)
        self.assertIsInstance(enforced, RamGovernorEnforceResponse)
        self.assertTrue(enforced.dry_run)
        self.assertEqual(enforced.used_mb_after, 1900)
        self.assertEqual(
            self.fixture.state.last_request()["body"],
            {"dry_run": True, "force_target_mb": 1024},
        )

        # 32. Audit
        audits = self.client.list_audit(limit=10, enclave="research", hand_id="h1")
        self.assertEqual(len(audits), 1)
        self.assertIsInstance(audits[0], AuditRecord)
        self.assertEqual(audits[0].enclave, "research")
        req = self.fixture.state.last_request()
        self.assertEqual(req["query"]["limit"], ["10"])
        self.assertEqual(req["query"]["enclave"], ["research"])
        self.assertEqual(req["query"]["hand_id"], ["h1"])

        # 33. Shutdown
        sd = self.client.shutdown_daemon(reason="maintenance", force=True)
        self.assertIsInstance(sd, ShutdownResponse)
        self.assertTrue(sd.shutting_down)
        self.assertEqual(sd.closed_hands, 3)
        self.assertEqual(
            self.fixture.state.last_request()["body"],
            {"reason": "maintenance", "force": True},
        )

    def test_base_url_path_prefix(self) -> None:
        prefixed = _LocalHTTPServerFixture(path_prefix="/sahasra-cp").start()
        try:
            with SahasraClient(base_url=prefixed.base_url) as cli:
                health = cli.health()
                self.assertEqual(health.status, "ok")
                self.assertEqual(
                    prefixed.state.last_request()["raw_path"],
                    "/sahasra-cp/v1/health",
                )
        finally:
            prefixed.close()


class TestAsyncClientAllRoutes(unittest.IsolatedAsyncioTestCase):
    """Verifies all 33 `/v1` HTTP routes on asynchronous `AsyncSahasraClient`."""

    fixture: _LocalHTTPServerFixture

    @classmethod
    def setUpClass(cls) -> None:
        cls.fixture = _LocalHTTPServerFixture().start()

    @classmethod
    def tearDownClass(cls) -> None:
        cls.fixture.close()

    async def test_all_33_v1_routes_async(self) -> None:
        async with AsyncSahasraClient(
            base_url=self.fixture.base_url,
            bearer_token="secret-async-token",
            headers={"X-Custom-Client": "py-test-async"},
            timeout=5.0,
        ) as client:
            self.assertEqual(client.base_url, self.fixture.base_url)
            self.assertIsNone(client.socket_path)

            health = await client.health()
            self.assertEqual(health.status, "ok")
            req = self.fixture.state.last_request()
            self.assertEqual(req["headers"]["authorization"], "Bearer secret-async-token")
            self.assertEqual(req["headers"]["x-custom-client"], "py-test-async")

            lic = await client.license()
            self.assertEqual(lic.edition, "pro")

            enclaves = await client.list_enclaves()
            self.assertEqual(len(enclaves), 2)

            hands = await client.list_hands(state="running", enclave="default", include_hibernated=True)
            self.assertEqual(len(hands), 1)

            created = await client.create_hand("async-bot", url="https://example.com")
            self.assertEqual(created.hand_id, "h-created")

            got = await client.get_hand("h1")
            self.assertEqual(got.hand_id, "h1")

            deleted = await client.delete_hand("h1")
            self.assertEqual(deleted.state, "closed")

            nav = await client.navigate("h1", "https://example.org")
            self.assertEqual(nav.snapshot_rev, 3)

            snap = await client.snapshot("h1", mode="full", max_nodes=10)
            self.assertEqual(snap.rev, 4)

            act_res = await client.act("h1", [act_click("@h1:e2")])
            self.assertEqual(act_res.applied, 1)

            batch_res = await client.batch("h1", [act_type("@h1:e1", "x"), act_key("Enter")])
            self.assertEqual(batch_res.applied, 2)

            to = await client.takeover("h1", reason="2FA")
            self.assertEqual(to.takeover_token, "tok_takeover_123")

            resumed = await client.resume("h1", human_note="done")
            self.assertEqual(resumed.state, "running")

            hib = await client.hibernate_hand("h1", reason="mem")
            self.assertEqual(hib.state, "hibernated")

            mig = await client.migrate_hand("h1", "full")
            self.assertEqual(mig.to_engine, "chromium")

            inp_ptr = await client.send_hand_input(
                "h1", HumanPointerInputRequest(event="move", x=10.0, y=20.0)
            )
            self.assertEqual(inp_ptr.kind, "pointer")
            inp_key = await client.send_hand_input(
                "h1", HumanKeyInputRequest(event="char", key="a")
            )
            self.assertEqual(inp_key.kind, "key")

            sw = await client.start_swarm_run([{"id": "t1", "url": "https://example.com"}])
            self.assertEqual(sw.swarm_id, "sw-01")
            self.assertEqual(len(await client.list_swarm_runs()), 1)
            self.assertEqual((await client.get_swarm_run("sw-01")).total, 2)

            dag = await client.start_dag_run(
                "async-dag",
                [{"id": "open", "kind": "browser", "url": "https://example.com"}],
            )
            self.assertEqual(dag.run_id, "dag-run-1")
            self.assertEqual(len(await client.list_dag_runs()), 1)
            self.assertEqual((await client.get_dag_run("dag-run-1")).run_id, "dag-run-1")
            approved = await client.approve_dag_node("dag-run-1", "gate-1", approved=True)
            self.assertEqual(approved.state, "completed")

            mc = await client.create_multicursor_group("h1", ["h2", "h3"])
            self.assertEqual(mc.followers, ["h2", "h3"])
            self.assertEqual(len(await client.list_multicursor_groups()), 1)
            bcast = await client.broadcast_multicursor(
                mc.group_id,
                {"kind": "key", "key": "Enter"},
                extra_vars={"k": "v"},
            )
            self.assertEqual(bcast.delivered, 1)

            self.assertTrue((await client.start_enclave_proxy("default")).running)
            self.assertTrue((await client.get_enclave_proxy_status("default")).running)
            self.assertFalse((await client.stop_enclave_proxy("default")).running)

            self.assertEqual((await client.get_governor_status()).watermark, "warn")
            self.assertFalse((await client.enforce_governor(dry_run=False)).dry_run)

            self.assertEqual(len(await client.list_audit(limit=5)), 1)
            self.assertTrue((await client.shutdown_daemon(reason="bye")).shutting_down)


@unittest.skipUnless(hasattr(socket, "AF_UNIX"), "AF_UNIX not supported on this platform")
class TestUnixDomainSocketTransport(unittest.IsolatedAsyncioTestCase):
    """End-to-end UDS tests via real `UnixStreamServer`, `UnixHTTPConnection`, sync & async clients."""

    fixture: _LocalUnixHTTPServerFixture

    @classmethod
    def setUpClass(cls) -> None:
        cls.fixture = _LocalUnixHTTPServerFixture().start()

    @classmethod
    def tearDownClass(cls) -> None:
        cls.fixture.close()

    def test_unix_http_connection_direct(self) -> None:
        conn = UnixHTTPConnection(self.fixture.socket_path, timeout=5.0)
        try:
            conn.request("GET", "/v1/health", headers={"Accept": "application/json"})
            resp = conn.getresponse()
            self.assertEqual(resp.status, 200)
            payload = json.loads(resp.read().decode("utf-8"))
            self.assertTrue(payload["ok"])
            self.assertEqual(payload["data"]["status"], "ok")
        finally:
            conn.close()

    def test_sync_client_over_unix_socket(self) -> None:
        with SahasraClient(
            socket_path=self.fixture.socket_path,
            bearer_token="uds-token",
            timeout=5.0,
        ) as client:
            self.assertEqual(client.socket_path, self.fixture.socket_path)
            health = client.health()
            self.assertEqual(health.status, "ok")
            hand = client.create_hand("uds-hand", url="https://example.com")
            self.assertEqual(hand.name, "uds-hand")
            gov = client.get_governor_status()
            self.assertEqual(gov.watermark, "warn")
            self.assertEqual(
                self.fixture.state.last_request()["headers"]["authorization"],
                "Bearer uds-token",
            )

    async def test_async_client_over_unix_socket(self) -> None:
        async with AsyncSahasraClient(
            socket_path=self.fixture.socket_path,
            bearer_token="uds-async-token",
            timeout=5.0,
        ) as client:
            self.assertEqual(client.socket_path, self.fixture.socket_path)
            health = await client.health()
            self.assertEqual(health.version, "0.2.0")
            hands = await client.list_hands(enclave="default")
            self.assertEqual(len(hands), 1)
            inp = await client.send_hand_input(
                "h1", HumanKeyInputRequest(event="down", key="Escape")
            )
            self.assertTrue(inp.accepted)
            self.assertEqual(
                self.fixture.state.last_request()["headers"]["authorization"],
                "Bearer uds-async-token",
            )


class TestTransportResolutionErrorsAndDTOs(unittest.IsolatedAsyncioTestCase):
    """Tests env var precedence, URL/query encoding, timeouts, errors, and DTO fidelity."""

    fixture: _LocalHTTPServerFixture

    @classmethod
    def setUpClass(cls) -> None:
        cls.fixture = _LocalHTTPServerFixture().start()

    @classmethod
    def tearDownClass(cls) -> None:
        cls.fixture.close()

    def test_resolve_transport_config_precedence(self) -> None:
        clean_env = {
            "SAHASRA_SOCKET": "",
            "SAHASRA_BASE_URL": "",
            "SAHASRA_DEBUG_HTTP": "",
            "SAHASRA_HOME": "",
        }

        with mock.patch.dict(os.environ, clean_env, clear=False):
            # 7. Default fallback ~/.sahasra/sahasrad.sock
            cfg_default = resolve_transport_config()
            self.assertEqual(
                cfg_default.socket_path,
                str(Path.home() / ".sahasra" / "sahasrad.sock"),
            )

            # 6. SAHASRA_HOME
            with mock.patch.dict(os.environ, {"SAHASRA_HOME": "/tmp/custom-sahasra-home"}):
                cfg_home = resolve_transport_config()
                self.assertEqual(
                    cfg_home.socket_path,
                    str(Path("/tmp/custom-sahasra-home") / "sahasrad.sock"),
                )

            # 5. SAHASRA_DEBUG_HTTP (bare host:port and http://)
            with mock.patch.dict(
                os.environ,
                {
                    "SAHASRA_HOME": "/tmp/ignored-home",
                    "SAHASRA_DEBUG_HTTP": "127.0.0.1:8787",
                },
            ):
                cfg_dbg = resolve_transport_config()
                self.assertIsNone(cfg_dbg.socket_path)
                self.assertEqual(cfg_dbg.base_url, "http://127.0.0.1:8787")

            # 4. SAHASRA_BASE_URL beats SAHASRA_DEBUG_HTTP
            with mock.patch.dict(
                os.environ,
                {
                    "SAHASRA_DEBUG_HTTP": "127.0.0.1:8787",
                    "SAHASRA_BASE_URL": "https://cp.example.com:8443/",
                },
            ):
                cfg_base = resolve_transport_config()
                self.assertIsNone(cfg_base.socket_path)
                self.assertEqual(cfg_base.base_url, "https://cp.example.com:8443")

            # 3. SAHASRA_SOCKET beats SAHASRA_BASE_URL
            with mock.patch.dict(
                os.environ,
                {
                    "SAHASRA_BASE_URL": "https://cp.example.com:8443",
                    "SAHASRA_SOCKET": "/tmp/env-sahasrad.sock",
                },
            ):
                cfg_env_sock = resolve_transport_config()
                self.assertEqual(cfg_env_sock.socket_path, "/tmp/env-sahasrad.sock")

                # 2. Explicit base_url beats SAHASRA_SOCKET
                cfg_exp_base = resolve_transport_config(base_url="http://127.0.0.1:9000/")
                self.assertIsNone(cfg_exp_base.socket_path)
                self.assertEqual(cfg_exp_base.base_url, "http://127.0.0.1:9000")

                # 1. Explicit socket_path beats explicit base_url and all env vars
                cfg_exp_sock = resolve_transport_config(
                    socket_path="/tmp/explicit.sock",
                    base_url="http://127.0.0.1:9000",
                )
                self.assertEqual(cfg_exp_sock.socket_path, "/tmp/explicit.sock")

    def test_path_and_query_encoding(self) -> None:
        self.assertEqual(encode_path_segment("a/b c?d#e", "hand_id"), "a%2Fb%20c%3Fd%23e")
        with self.assertRaises(SahasraApiError) as ctx:
            encode_path_segment("", "hand_id")
        self.assertEqual(ctx.exception.code, "INVALID_CONFIG")

        target = build_request_target(
            "/prefix/",
            "/v1/hands",
            {"state": "running", "include_hibernated": False, "empty": None},
        )
        self.assertEqual(target, "/prefix/v1/hands?state=running&include_hibernated=false")

    def test_api_error_envelope_and_headers(self) -> None:
        self.assertEqual(len(ERROR_CODES), 13)
        self.assertEqual(fallback_error_code_for_status(400), "INVALID_CONFIG")
        self.assertEqual(fallback_error_code_for_status(401), "INVALID_LICENSE")
        self.assertEqual(fallback_error_code_for_status(402), "LICENSE_REQUIRED")
        self.assertEqual(fallback_error_code_for_status(403), "POLICY_DENIED")
        self.assertEqual(fallback_error_code_for_status(404), "HAND_NOT_FOUND")
        self.assertEqual(fallback_error_code_for_status(409), "INVALID_STATE_TRANSITION")
        self.assertEqual(fallback_error_code_for_status(429), "RAM_BUDGET_EXCEEDED")
        self.assertEqual(fallback_error_code_for_status(502), "PROTOCOL_ERROR")
        self.assertEqual(fallback_error_code_for_status(503), "BROWSER_NOT_FOUND")
        self.assertEqual(fallback_error_code_for_status(500), "INTERNAL")

        with SahasraClient(base_url=self.fixture.base_url) as client:
            # Structured JSON ApiEnvelope error: meta.request_id wins over X-Request-Id
            with self.assertRaises(SahasraApiError) as ctx:
                client.get_hand("missing")
            err = ctx.exception
            self.assertIsInstance(err, SahasraError)
            self.assertTrue(is_sahasra_api_error(err))
            self.assertEqual(err.code, "HAND_NOT_FOUND")
            self.assertEqual(err.http_status, 404)
            self.assertIn("missing", err.message)
            self.assertEqual(err.request_id, "req-meta-404")
            self.assertEqual(err.hint, "Run list_hands() to see active hands.")
            self.assertFalse(err.retryable)
            self.assertEqual(err.details, {"hand_id": "missing"})

            # Non-JSON HTTP error fallback with X-Request-Id header
            self.fixture.state.next_override = {
                "status": 502,
                "content_type": "text/plain",
                "body": b"upstream gateway crashed",
                "headers": {"X-Request-Id": "req-plain-502"},
            }
            with self.assertRaises(SahasraApiError) as ctx_plain:
                client.health()
            self.assertEqual(ctx_plain.exception.code, "PROTOCOL_ERROR")
            self.assertEqual(ctx_plain.exception.http_status, 502)
            self.assertEqual(ctx_plain.exception.message, "upstream gateway crashed")
            self.assertEqual(ctx_plain.exception.request_id, "req-plain-502")
            self.assertTrue(ctx_plain.exception.retryable)

            # HTTP 200 with ok=false envelope
            self.fixture.state.next_override = {
                "status": 200,
                "body": json.dumps(
                    {
                        "ok": False,
                        "data": None,
                        "error": {
                            "code": "RAM_BUDGET_EXCEEDED",
                            "message": "RAM limit hit",
                            "hint": "Hibernate a hand",
                            "retryable": True,
                            "details": {"limit_mb": 2048},
                        },
                    }
                ).encode("utf-8"),
                "headers": {"X-Request-Id": "req-ok-false"},
            }
            with self.assertRaises(SahasraApiError) as ctx_false:
                client.health()
            self.assertEqual(ctx_false.exception.code, "RAM_BUDGET_EXCEEDED")
            self.assertEqual(ctx_false.exception.http_status, 200)
            self.assertEqual(ctx_false.exception.request_id, "req-ok-false")
            self.assertTrue(ctx_false.exception.retryable)
            self.assertEqual(ctx_false.exception.hint, "Hibernate a hand")
            self.assertEqual(ctx_false.exception.details, {"limit_mb": 2048})

            # HTTP 200 with ok=true and data=null -> PROTOCOL_ERROR
            self.fixture.state.next_override = {
                "status": 200,
                "body": json.dumps({"ok": True, "data": None, "error": None}).encode("utf-8"),
                "headers": {"X-Request-Id": "req-empty-data"},
            }
            with self.assertRaises(SahasraApiError) as ctx_empty:
                client.health()
            self.assertEqual(ctx_empty.exception.code, "PROTOCOL_ERROR")
            self.assertEqual(ctx_empty.exception.request_id, "req-empty-data")

            # HTTP 200 with non-JSON body -> PROTOCOL_ERROR
            self.fixture.state.next_override = {
                "status": 200,
                "content_type": "text/html",
                "body": b"<html>oops</html>",
                "headers": {"X-Request-Id": "req-bad-json"},
            }
            with self.assertRaises(SahasraApiError) as ctx_bad:
                client.health()
            self.assertEqual(ctx_bad.exception.code, "PROTOCOL_ERROR")
            self.assertEqual(ctx_bad.exception.request_id, "req-bad-json")

        # Direct helper verification
        self.assertEqual(
            extract_request_id({"meta": {"request_id": "m-1"}}, {"X-Request-Id": "h-1"}),
            "m-1",
        )
        self.assertEqual(extract_request_id({}, {"x-request-id": "h-2"}), "h-2")
        direct_err = api_error_from_response(503, raw_body="", reason="Service Unavailable")
        self.assertEqual(direct_err.code, "BROWSER_NOT_FOUND")
        self.assertTrue(direct_err.retryable)
        unwrapped = unwrap_api_envelope(
            200,
            json.dumps({"ok": True, "data": {"x": 1}, "error": None}),
            {},
            "GET",
            "/v1/test",
        )
        self.assertEqual(unwrapped, {"x": 1})

    async def test_timeouts_and_transport_errors(self) -> None:
        self.fixture.state.sleep_on_path["/v1/health"] = 0.35
        try:
            with SahasraClient(base_url=self.fixture.base_url, timeout=0.05) as cli:
                with self.assertRaises(SahasraApiError) as sync_ctx:
                    cli.health()
                self.assertEqual(sync_ctx.exception.code, "PROTOCOL_ERROR")
                self.assertEqual(sync_ctx.exception.http_status, 504)
                self.assertTrue(sync_ctx.exception.retryable)

            async with AsyncSahasraClient(
                base_url=self.fixture.base_url, timeout=0.05
            ) as acli:
                with self.assertRaises(SahasraApiError) as async_ctx:
                    await acli.health()
                self.assertEqual(async_ctx.exception.code, "PROTOCOL_ERROR")
                self.assertEqual(async_ctx.exception.http_status, 504)
                self.assertTrue(async_ctx.exception.retryable)
        finally:
            self.fixture.state.sleep_on_path.pop("/v1/health", None)

        # Missing UDS path -> retryable transport error with http_status=0
        with tempfile.TemporaryDirectory(prefix="sahasra_missing_") as tmpdir:
            missing_sock = str(Path(tmpdir) / "nope.sock")
            with SahasraClient(socket_path=missing_sock, timeout=1.0) as cli:
                with self.assertRaises(SahasraApiError) as conn_ctx:
                    cli.health()
                self.assertEqual(conn_ctx.exception.code, "PROTOCOL_ERROR")
                self.assertEqual(conn_ctx.exception.http_status, 0)
                self.assertTrue(conn_ctx.exception.retryable)
                self.assertIsNotNone(conn_ctx.exception.hint)

    def test_migration_report_rust_and_ts_aliases_and_envelope_roundtrip(self) -> None:
        # Canonical Rust wire format (`phase456.rs`)
        rust_wire = {
            "hand_id": "h7",
            "from_mode": "eco",
            "to_mode": "full",
            "from_engine": "obscura",
            "to_engine": "chromium",
            "url": "https://example.com",
            "url_preserved": True,
            "cookies_migrated": 5,
            "cookies_total": 5,
            "local_storage_migrated": 2,
            "local_storage_total": 3,
            "dom_state_preserved": False,
            "duration_ms": 42,
            "warnings": ["warn-1"],
            "non_migratable_items": ["indexeddb"],
            "unknown_future_field": 999,
        }
        rep_rust = MigrationReport.from_dict(rust_wire)
        self.assertEqual(rep_rust.from_mode, "eco")
        self.assertEqual(rep_rust.to_mode, "full")
        self.assertEqual(rep_rust.source_mode, "eco")
        self.assertEqual(rep_rust.target_mode, "full")
        self.assertEqual(rep_rust.local_storage_migrated, 2)
        self.assertEqual(rep_rust.local_storage_keys_migrated, 2)
        self.assertEqual(rep_rust.local_storage_keys_total, 3)
        self.assertEqual(rep_rust.duration_ms, 42)
        self.assertEqual(rep_rust.elapsed_ms, 42)
        serialized = rep_rust.to_dict()
        self.assertEqual(serialized["from_mode"], "eco")
        self.assertEqual(serialized["duration_ms"], 42)
        self.assertNotIn("unknown_future_field", serialized)

        # TypeScript alias payload compatibility
        ts_wire = {
            "hand_id": "h8",
            "source_mode": "full",
            "target_mode": "eco",
            "source_engine": "chromium",
            "target_engine": "moli",
            "url": "https://example.org",
            "cookies_migrated": 3,
            "local_storage_keys_migrated": 4,
            "local_storage_keys_total": 5,
            "elapsed_ms": 19,
        }
        rep_ts = MigrationReport.from_dict(ts_wire)
        self.assertEqual(rep_ts.from_mode, "full")
        self.assertEqual(rep_ts.to_mode, "eco")
        self.assertEqual(rep_ts.from_engine, "chromium")
        self.assertEqual(rep_ts.to_engine, "moli")
        self.assertEqual(rep_ts.cookies_total, 3)
        self.assertEqual(rep_ts.local_storage_migrated, 4)
        self.assertEqual(rep_ts.local_storage_total, 5)
        self.assertEqual(rep_ts.duration_ms, 19)

        # ApiEnvelope + ApiErrorBody + ApiMeta roundtrip
        env = ApiEnvelope(
            ok=False,
            data=None,
            error=ApiErrorBody(code="POLICY_DENIED", message="blocked", hint="check enclave"),
            meta=ApiMeta(request_id="req-1", daemon_version="0.2.0", timestamp=NOW_ISO),
        )
        env2 = ApiEnvelope.from_dict(env.to_dict())
        self.assertFalse(env2.ok)
        self.assertIsNotNone(env2.error)
        assert env2.error is not None
        self.assertEqual(env2.error.code, "POLICY_DENIED")
        assert env2.meta is not None
        self.assertEqual(env2.meta.request_id, "req-1")


if __name__ == "__main__":
    unittest.main()
