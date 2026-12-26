"""Comprehensive sync, async, UDS, transport, and error-handling tests for `sahasra_sdk`.

Uses Python 3.10+ standard library only (`unittest`, `http.server`, `socketserver`,
`threading`, `tempfile`, `asyncio`, `json`, `os`, `urllib.parse`, etc.).
"""

from __future__ import annotations

import http.server
import json
import os
import re
from pathlib import Path
import socket
import socketserver
import sys
import tempfile
import threading
import time
import unittest
from typing import Any, Optional
from unittest import mock
from urllib.parse import parse_qs, unquote, urlsplit

_SDK_ROOT = str(Path(__file__).resolve().parent.parent)
if _SDK_ROOT not in sys.path:
    sys.path.insert(0, _SDK_ROOT)

from sahasra_sdk import (
    COMMERCIAL_FEATURES,
    ERROR_CODES,
    ActivateLicenseRequest,
    ActRequest,
    ActResponse,
    ApiEnvelope,
    ApiErrorBody,
    ApiMeta,
    ApiRequestSpec,
    ApiResponseResult,
    AsyncSahasraClient,
    AuditExportResponse,
    AuditRecord,
    CallMcpHandRequest,
    CapturedHttpExchangeSummary,
    CloudNodeSpec,
    ConsoleEntry,
    ConsoleLogResponse,
    CreateHandRequest,
    CreateMultiCursorGroupRequest,
    DagApproveRequest,
    DagNodeSpec,
    DagRunRequest,
    DagRunSummary,
    DesktopActionResult,
    DesktopRect,
    DesktopWindowInfo,
    EnclaveConfig,
    EnclaveIsolationReport,
    EnclaveProxyStatus,
    EngineMatrixEntry,
    EngineMatrixReport,
    FleetPlacementDecision,
    FleetSnapshot,
    HandSummary,
    HealthResponse,
    HibernateResponse,
    HostIsolationReport,
    HumanInputResponse,
    HumanKeyInputRequest,
    HumanPointerInputRequest,
    InvokeApiHandRequest,
    IsolationCapability,
    L3CapabilityProbe,
    L3IsolationPlan,
    LeakCheckAssertion,
    LicenseStatusResponse,
    LicenseVerifyResponse,
    MacOsAdvisorySpec,
    McpToolCallResult,
    MigrateRequest,
    MigrationReport,
    MintRbacTokenRequest,
    MintTokenResponse,
    MultiCursorBroadcastRequest,
    MultiCursorBroadcastSummary,
    MultiCursorFollowerSpec,
    MultiCursorGroupInfo,
    NavigateRequest,
    NavigateResponse,
    NetworkEntry,
    NetworkLogResponse,
    PdfExportRequest,
    PdfExportResponse,
    PlanFleetPlacementRequest,
    PreflightCheckItem,
    PreflightCheckReport,
    RamGovernorEnforceResponse,
    RamGovernorStatus,
    RbacStatusResponse,
    RegisterFleetNodeRequest,
    RemoveFleetNodeResponse,
    ResumeDagRunRequest,
    ResumeResponse,
    RunDesktopActionRequest,
    SahasraApiError,
    SahasraClient,
    SahasraError,
    ScreenshotRequest,
    ScreenshotResponse,
    ScriptRecordingStatus,
    ShutdownResponse,
    SnapshotRequest,
    SnapshotResponse,
    StartProxyRequest,
    StartScriptRecordingRequest,
    StopScriptRecordingRequest,
    StopScriptRecordingResponse,
    SwarmRunRequest,
    SwarmRunStatus,
    SwarmTaskSpec,
    TakeoverResponse,
    UnixHTTPConnection,
    VerifyLicenseRequest,
    __version__,
    act_click,
    act_eval,
    act_hover,
    act_key,
    act_navigate,
    act_scroll,
    act_select,
    act_type,
    act_upload,
    act_wait_for_selector,
    act_wait_for_text,
    act_wait_for_url,
    act_wait_ms,
    api_error_from_response,
    build_request_target,
    desktop_click,
    desktop_focus_window,
    desktop_list_windows,
    desktop_press_key,
    desktop_read_accessibility_tree,
    desktop_type_text,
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
    engine: Optional[str] = None,
    interaction_mode: str = "headless",
) -> dict[str, Any]:
    return {
        "hand_id": hand_id,
        "name": name,
        "enclave": enclave,
        "kind": "browser",
        "engine_mode": engine_mode,
        "engine": engine or ("chromium" if engine_mode == "full" else "obscura"),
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
                        "driver": "chromium",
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

            if method == "POST" and path == "/v1/license/activate":
                req = body or {}
                key = str(req.get("license_key", ""))
                self._send_ok(
                    {
                        "edition": "team" if "TEAM" in key else "pro",
                        "valid": True,
                        "license_id": "lic_01ACTIVATED",
                        "holder": "ops@example.com",
                        "seats": 5,
                        "issued_at": NOW_ISO,
                        "expires_at": "2027-12-02T13:00:00Z",
                        "major_version_cap": 1,
                        "enabled_features": list(COMMERCIAL_FEATURES[:13]),
                        "license_path": "/etc/sahasra/license.key",
                    }
                )
                return

            if method == "POST" and path == "/v1/license/verify":
                req = body or {}
                key = str(req.get("license_key", ""))
                if key == "INVALID-KEY":
                    self._send_ok(
                        {
                            "valid": False,
                            "edition": None,
                            "license_id": None,
                            "holder": None,
                            "seats": None,
                            "expires_at": None,
                            "enabled_features": [],
                            "error": "Ed25519 signature verification failed",
                        }
                    )
                else:
                    self._send_ok(
                        {
                            "valid": True,
                            "edition": "cloud_hybrid",
                            "license_id": "lic_01VERIFIED",
                            "holder": "cloud@example.com",
                            "seats": 25,
                            "expires_at": "2028-01-01T00:00:00Z",
                            "enabled_features": list(COMMERCIAL_FEATURES),
                            "error": None,
                        }
                    )
                return

            if method == "GET" and path == "/v1/engines":
                self._send_ok(
                    {
                        "host_os": "macos",
                        "host_arch": "aarch64",
                        "default_full_engine": "chromium",
                        "default_eco_engine": "native_http_eco",
                        "entries": [
                            {
                                "engine_id": "native_http_eco",
                                "engine": None,
                                "engine_mode": "eco",
                                "available": True,
                                "built_in": True,
                                "byob_agpl_external": False,
                                "binary_path": None,
                                "discovery_source": None,
                                "license": "Apache-2.0",
                                "supports_zero_restart_takeover": False,
                                "cold_start_class": "<5ms / ~2 MiB RSS",
                                "notes": "Built-in Rust native HTTP/API Eco engine.",
                            },
                            {
                                "engine_id": "chromium",
                                "engine": "chromium",
                                "engine_mode": "full",
                                "available": True,
                                "built_in": False,
                                "byob_agpl_external": False,
                                "binary_path": "/Applications/Google Chrome.app/Contents/MacOS/Google Chrome",
                                "discovery_source": "standard_path",
                                "license": "BSD-3-Clause",
                                "supports_zero_restart_takeover": True,
                                "cold_start_class": "~400-900ms / ~120-250 MiB RSS",
                                "notes": "Full CDP browser engine with zero-restart takeover.",
                            },
                            {
                                "engine_id": "lightpanda",
                                "engine": "lightpanda",
                                "engine_mode": "eco",
                                "available": False,
                                "built_in": False,
                                "byob_agpl_external": True,
                                "binary_path": None,
                                "discovery_source": None,
                                "license": "AGPL-3.0-only",
                                "supports_zero_restart_takeover": False,
                                "cold_start_class": "~30-100ms / ~25-60 MiB RSS",
                                "notes": "Out-of-process BYOB external Eco engine.",
                            },
                        ],
                    }
                )
                return

            if method == "GET" and path == "/v1/enclaves":
                self._send_ok([_sample_enclave("default"), _sample_enclave("research")])
                return

            # 2. Enclave isolation & proxy routes
            if path.startswith("/v1/enclaves/"):
                rest = path[len("/v1/enclaves/") :]
                parts = rest.split("/")
                if len(parts) == 2 and parts[1] == "isolation" and method == "GET":
                    enclave_name = unquote(parts[0])
                    self._send_ok(
                        {
                            "enclave": enclave_name,
                            "isolation_level": "l2",
                            "host_capabilities": {
                                "os": "macos",
                                "arch": "aarch64",
                                "backend": "mac_os_network_extension",
                                "kernel_enforcement_ready": False,
                                "requires_privileged_helper": True,
                                "unprivileged_userns_available": None,
                                "nft_binary_available": False,
                                "unshare_binary_available": False,
                                "container_runtime_available": "orb",
                                "advisory_notes": [
                                    "macOS requires an Apple-entitled NEFilterDataProvider for native L3."
                                ],
                            },
                            "preflight": {
                                "os": "macos",
                                "arch": "aarch64",
                                "isolation_level": "l2",
                                "routing_mode": "proxy",
                                "host_isolation": {
                                    "os": "macos",
                                    "arch": "aarch64",
                                    "l1": {
                                        "level": "l1",
                                        "status": "supported",
                                        "kernel_enforced": False,
                                        "mechanism": "browser-profile-isolation",
                                        "guarantees": ["separate user-data-dir"],
                                        "limitations": ["shared host network stack"],
                                    },
                                    "l2": {
                                        "level": "l2",
                                        "status": "supported",
                                        "kernel_enforced": False,
                                        "mechanism": "enclave-loopback-proxy",
                                        "guarantees": ["domain policy filtering", "fail-closed proxy"],
                                        "limitations": ["application-layer proxy flags"],
                                    },
                                    "l3_linux": {
                                        "level": "l3_linux",
                                        "status": "unsupported",
                                        "kernel_enforced": False,
                                        "mechanism": "linux-netns-nftables",
                                        "guarantees": [],
                                        "limitations": ["requires Linux host"],
                                    },
                                    "l3_container": {
                                        "level": "l3_container",
                                        "status": "conditional",
                                        "kernel_enforced": True,
                                        "mechanism": "container-network-none-bridge",
                                        "guarantees": ["zero direct container egress"],
                                        "limitations": ["requires container runtime"],
                                    },
                                },
                                "items": [
                                    {
                                        "id": "proxy_routing",
                                        "status": "pass",
                                        "message": "Fail-closed loopback proxy configured",
                                        "remediation": None,
                                    },
                                    {
                                        "id": "macos_l3_advisory",
                                        "status": "warn",
                                        "message": "Running at L2; use l3_container for kernel boundary",
                                        "remediation": "Set isolation_level = \"l3_container\"",
                                    },
                                ],
                            },
                            "l3_plan": {
                                "enclave_name": enclave_name,
                                "isolation_level": "l2",
                                "routing_mode": "proxy",
                                "strict_isolation": False,
                                "backend": "mac_os_network_extension",
                                "loopback_proxy_addr": "127.0.0.1:41001",
                                "linux_nftables_table": f"sahasra_{enclave_name}",
                                "linux_nftables_ruleset": "table inet sahasra { policy drop; }",
                                "linux_unshare_args": [
                                    "--user",
                                    "--map-root-user",
                                    "--net",
                                    "--mount-proc",
                                    "--",
                                ],
                                "macos_advisory": {
                                    "network_extension_class": "NEFilterDataProvider",
                                    "requires_apple_entitlement": True,
                                    "pf_anchor_name": f"com.sahasra.enclave.{enclave_name}",
                                    "pf_anchor_rules": "block drop out all",
                                    "leak_check_assertions": [
                                        {
                                            "id": "dns_leak",
                                            "description": "Prevent direct host UDP/53 resolution",
                                            "expected_outcome": "blocked",
                                            "verification_command": "dig @1.1.1.1 example.com",
                                            "requires_kernel_boundary": True,
                                        }
                                    ],
                                },
                                "windows_wfp_advisory": "Use l3_container or signed WFP callout driver.",
                            },
                        }
                    )
                    return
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
                            engine=req.get("engine"),
                            interaction_mode=req.get("interaction_mode", "headless"),
                        ),
                        status=201,
                    )
                    return

            # 3b. Multi-Kind Hands (API, MCP, Desktop)
            if method == "POST" and path == "/v1/hands/api/invoke":
                req = body or {}
                spec = req.get("request") or {}
                self._send_ok(
                    {
                        "hand_id": req.get("hand_id") or "api-h1",
                        "enclave": req.get("enclave") or "default",
                        "method": str(spec.get("method", "GET")).upper(),
                        "url": spec.get("url", "https://api.example.com"),
                        "status_code": 200,
                        "headers": {"content-type": "application/json"},
                        "body_text": '{"ok":true,"items":[1,2]}',
                        "body_json": {"ok": True, "items": [1, 2]},
                        "truncated": False,
                        "latency_ms": 18,
                    }
                )
                return

            if method == "POST" and path == "/v1/hands/mcp/call":
                req = body or {}
                self._send_ok(
                    {
                        "hand_id": req.get("hand_id") or "mcp-h1",
                        "tool_name": req.get("tool_name", "echo"),
                        "is_error": False,
                        "content": [{"type": "text", "text": "mcp-ok"}],
                        "latency_ms": 11,
                    }
                )
                return

            if method == "POST" and path == "/v1/hands/desktop/action":
                req = body or {}
                act = req.get("action") or {}
                kind = act.get("kind", "list_windows")
                self._send_ok(
                    {
                        "hand_id": req.get("hand_id") or "desk-h1",
                        "action_kind": kind,
                        "ok": True,
                        "summary": f"executed {kind}",
                        "windows": [
                            {
                                "window_id": "Notes:0",
                                "app_name": "Notes",
                                "title": "Release Checklist",
                                "bounds": {"x": 100, "y": 80, "width": 900, "height": 640},
                                "focused": True,
                            }
                        ],
                        "data": {"action": act, "mock": bool(req.get("use_mock", True))},
                        "latency_ms": 7,
                    }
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

                if len(parts) == 2 and method == "GET":
                    sub = parts[1]
                    if sub == "dialog":
                        self._send_ok({"hand_id": hand_id, "pending": {
                            "id": "dlg1", "kind": "prompt", "message": "Name?",
                            "url": "http://localhost/", "default_prompt": "Guest", "frame_id": None,
                        }})
                        return
                    if sub in ("console", "network"):
                        if hand_id == "missing-hand":
                            self._send_api_error(
                                404,
                                "HAND_NOT_FOUND",
                                f"hand not found: {hand_id}",
                                retryable=False,
                                meta_request_id=f"req-wl-{sub}-404",
                            )
                            return
                        if sub == "console":
                            all_entries = [
                                {
                                    "level": "error",
                                    "text": "TypeError: Cannot read properties of undefined",
                                    "timestamp_ms": 1764600001000,
                                    "url": "https://example.org/app.js",
                                    "line": 142,
                                },
                                {
                                    "level": "warn",
                                    "text": "Deprecation notice",
                                    "timestamp_ms": 1764600002000,
                                },
                            ]
                            lvl = query.get("level", [None])[0]
                            entries = (
                                [e for e in all_entries if e["level"] == lvl]
                                if lvl
                                else all_entries
                            )
                            self._send_ok(
                                {
                                    "hand_id": hand_id,
                                    "entries": entries,
                                    "total_captured": len(all_entries),
                                }
                            )
                            return
                        if sub == "network":
                            entries = [
                                {
                                    "request_id": "net-1",
                                    "method": "GET",
                                    "url": "https://example.org/api/orders",
                                    "status": 500,
                                    "mime_type": "application/json",
                                    "resource_type": "fetch",
                                    "duration_ms": 38,
                                    "failed": True,
                                    "error_text": "Internal Server Error",
                                    "timestamp_ms": 1764600003000,
                                },
                                {
                                    "request_id": "net-2",
                                    "method": "POST",
                                    "url": "https://example.org/api/ping",
                                    "status": None,
                                    "mime_type": None,
                                    "resource_type": "xhr",
                                    "duration_ms": None,
                                    "failed": True,
                                    "error_text": "net::ERR_CONNECTION_REFUSED",
                                    "timestamp_ms": 1764600004000,
                                },
                            ]
                            self._send_ok(
                                {
                                    "hand_id": hand_id,
                                    "entries": entries,
                                    "total_captured": 9,
                                }
                            )
                            return

                if len(parts) == 2 and method == "POST":
                    sub = parts[1]
                    req = body or {}
                    if sub == "dialog":
                        self._send_ok({"hand_id": hand_id, "dialog_id": req["dialog_id"], "action": req["action"]})
                        return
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
                    if sub in ("act", "batch", "execute"):
                        actions = req.get("actions", [])
                        eval_results = [
                            f"eval:{step.get('expression')}"
                            for step in actions
                            if isinstance(step, dict) and step.get("kind") == "eval"
                        ]
                        resp_payload: dict[str, Any] = {
                            "hand_id": hand_id,
                            "applied": len(actions),
                            "url": "https://example.org/done",
                            "snapshot_rev": 5 if sub == "act" else 6,
                        }
                        if sub == "execute":
                            resp_payload["execution"] = {
                                "outcome": "dispatched", "completed_steps": len(actions),
                            }
                            if req.get("operation_id"):
                                resp_payload["execution"]["operation_id"] = req["operation_id"]
                            if req.get("return_diff"):
                                resp_payload["diff"] = "Changed"
                            if req.get("return_snapshot"):
                                resp_payload["snapshot"] = {
                                    "hand_id": hand_id, "rev": 6, "url": resp_payload["url"],
                                    "title": "Done", "mode": "diff", "changed": True, "text": "Changed",
                                }
                        if eval_results:
                            resp_payload["eval_results"] = eval_results
                        self._send_ok(resp_payload)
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
                    if sub == "screenshot":
                        if hand_id == "missing-hand":
                            self._send_api_error(
                                404,
                                "HAND_NOT_FOUND",
                                f"hand not found: {hand_id}",
                                retryable=False,
                                meta_request_id="req-wl-shot-404",
                            )
                            return
                        fmt = req.get("format") or "png"
                        mime = (
                            "image/jpeg"
                            if fmt == "jpeg"
                            else "image/webp"
                            if fmt == "webp"
                            else "image/png"
                        )
                        self._send_ok(
                            {
                                "hand_id": hand_id,
                                "format": fmt,
                                "mime_type": mime,
                                "width": 640 if req.get("selector") else 1280,
                                "height": 2400 if req.get("full_page") else 720,
                                "byte_len": 16,
                                "data_b64": "bW9jay1pbWFnZS1ieXRlcw==",
                            }
                        )
                        return
                    if sub == "pdf":
                        if hand_id == "missing-hand":
                            self._send_api_error(
                                404,
                                "HAND_NOT_FOUND",
                                f"hand not found: {hand_id}",
                                retryable=False,
                                meta_request_id="req-wm-pdf-404",
                            )
                            return
                        raw_pdf = (
                            b"%PDF-1.4\nLANDSCAPE\n%%EOF\n"
                            if req.get("landscape")
                            else b"%PDF-1.4\nPORTRAIT\n%%EOF\n"
                        )
                        import base64

                        self._send_ok(
                            {
                                "hand_id": hand_id,
                                "mime_type": "application/pdf",
                                "byte_len": len(raw_pdf),
                                "data_b64": base64.b64encode(raw_pdf).decode("ascii"),
                            }
                        )
                        return

                if len(parts) == 3 and parts[1] == "record":
                    rec_action = parts[2]
                    req = body or {}
                    if hand_id == "missing-hand":
                        self._send_api_error(
                            404,
                            "HAND_NOT_FOUND",
                            f"hand not found: {hand_id}",
                            retryable=False,
                            meta_request_id="req-rec-404",
                        )
                        return
                    if rec_action == "start" and method == "POST":
                        self._send_ok(
                            {
                                "hand_id": hand_id,
                                "recording": True,
                                "started_at": NOW_ISO,
                                "captured_count": 0,
                                "ignored_static_count": 0,
                                "include_hosts": list(req.get("include_hosts") or []),
                                "ignore_static_assets": bool(
                                    req.get("ignore_static_assets", True)
                                ),
                                "max_entries": int(req.get("max_entries", 200)),
                                "captured_requests": [],
                            }
                        )
                        return
                    if rec_action == "status" and method == "GET":
                        self._send_ok(
                            {
                                "hand_id": hand_id,
                                "recording": True,
                                "started_at": NOW_ISO,
                                "captured_count": 2,
                                "ignored_static_count": 9,
                                "include_hosts": ["shop.example"],
                                "ignore_static_assets": True,
                                "max_entries": 150,
                                "captured_requests": [
                                    {
                                        "seq": 1,
                                        "method": "GET",
                                        "url": "https://shop.example/api/session",
                                        "status": 200,
                                        "content_type": "application/json",
                                        "resource_type": "fetch",
                                        "duration_ms": 12,
                                        "captured_at": NOW_ISO,
                                    },
                                    {
                                        "seq": 2,
                                        "method": "POST",
                                        "url": "https://shop.example/api/orders",
                                        "status": 201,
                                        "content_type": "application/json",
                                        "resource_type": "xhr",
                                        "duration_ms": 24,
                                        "captured_at": NOW_ISO,
                                    },
                                ],
                            }
                        )
                        return
                    if rec_action == "stop" and method == "POST":
                        if hand_id == "not-recording":
                            self._send_api_error(
                                409,
                                "INVALID_STATE_TRANSITION",
                                f"hand `{hand_id}` is not recording",
                                retryable=False,
                                meta_request_id="req-rec-409",
                            )
                            return
                        save_script = bool(req.get("save_script", False))
                        save_cookies = bool(req.get("save_cookies_to_vault", True))
                        script_name = req.get("script_name") or "recorded-flow"
                        vault_key = (
                            req.get("vault_session_key")
                            or f"recorded_session:{hand_id}"
                        )
                        self._send_ok(
                            {
                                "hand_id": hand_id,
                                "enclave": "shop",
                                "captured_count": 2,
                                "synthesized_steps": 2,
                                "extracted_variables": [
                                    "csrf_token",
                                    "order_id",
                                    "checkout_url",
                                ],
                                "cookies_captured": 3,
                                "cookies_saved_to_vault": save_cookies,
                                "vault_session_key": vault_key,
                                "saved_script_name": (
                                    script_name if save_script else None
                                ),
                                "pipeline": {
                                    "name": script_name,
                                    "description": req.get("description")
                                    or "Recorded zero-browser pipeline",
                                    "enclave": "shop",
                                    "steps": [
                                        {
                                            "id": "step_1",
                                            "method": "GET",
                                            "url": "https://shop.example/api/session",
                                            "extract": {
                                                "csrf_token": "data.csrf_token"
                                            },
                                        },
                                        {
                                            "id": "step_2",
                                            "method": "POST",
                                            "url": "https://shop.example/api/orders",
                                            "headers": {
                                                "X-CSRF-Token": "{{csrf_token}}"
                                            },
                                            "extract": {
                                                "order_id": "data.order_id",
                                                "checkout_url": "data.checkout_url",
                                            },
                                        },
                                    ],
                                    "handoff_action": "handoff_payment",
                                },
                                "pipeline_toml": f'name = "{script_name}"\n[[steps]]\nid = "step_1"\n',
                                "warnings": ["Filtered 9 static assets"],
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
                if len(parts) == 2 and parts[1] == "resume" and method == "POST":
                    self._send_ok(
                        {
                            "run_id": run_id,
                            "workflow_name": "deploy",
                            "state": "completed",
                            "pending_gates": [],
                            "failed_nodes": [],
                            "rejected_gate": None,
                            "rejection_reason": None,
                            "total_nodes": 2,
                            "completed_nodes": 2,
                            "executed_waves": [["open"], ["finish"]],
                            "nodes": [],
                            "checkpoint": {
                                "schema_version": 1,
                                "run_id": run_id,
                                "resumed_concurrency": (body or {}).get("concurrency"),
                            },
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

            if method == "GET" and path == "/v1/audit/export":
                fmt = (query.get("format") or ["jsonl"])[0]
                enclave_q = (query.get("enclave") or ["default"])[0]
                if fmt == "csv":
                    content = f"id,enclave,action,outcome\n1,{enclave_q},hand.create,ok\n"
                else:
                    content = (
                        json.dumps(
                            {
                                "id": "1",
                                "enclave": enclave_q,
                                "action": "hand.create",
                                "outcome": "ok",
                            }
                        )
                        + "\n"
                    )
                self._send_ok(
                    {
                        "format": fmt,
                        "count": 1,
                        "chain_valid": True,
                        "head_hash": "a" * 64,
                        "content": content,
                    }
                )
                return

            # 10. Team RBAC & Cloud Hybrid Fleet
            if method == "GET" and path == "/v1/rbac/status":
                self._send_ok(
                    {
                        "enabled": True,
                        "mode": "bearer_rbac",
                        "token_count": 3,
                        "current_principal": "alice@example.com",
                        "current_roles": ["admin", "operator"],
                    }
                )
                return

            if method == "POST" and path == "/v1/rbac/tokens":
                req = body or {}
                self._send_ok(
                    {
                        "token_id": "tok_01MINTED",
                        "principal": req.get("principal", "ci-bot"),
                        "role": req.get("role", "operator"),
                        "token": "shs_live_super_secret_bearer_token_01",
                        "created_at": NOW_ISO,
                        "expires_at": "2026-12-03T13:00:00Z" if req.get("ttl_secs") else None,
                    },
                    status=201,
                )
                return

            if path == "/v1/fleet/nodes":
                if method == "GET":
                    self._send_ok(
                        {
                            "overflow_mode": "cloud_on_pressure",
                            "total_nodes": 2,
                            "healthy_nodes": 1,
                            "total_ram_mb": 32768,
                            "used_ram_mb": 8192,
                            "total_active_hands": 6,
                            "nodes": [
                                {
                                    "node_id": "cloud-us-east-1a",
                                    "region": "us-east-1",
                                    "endpoint_url": "https://node-1a.fleet.internal:8443",
                                    "total_ram_mb": 16384,
                                    "used_ram_mb": 4096,
                                    "active_hands": 4,
                                    "max_hands": 32,
                                    "supported_engines": ["chromium", "obscura"],
                                    "health": "healthy",
                                    "labels": {"tier": "gpu-free", "zone": "a"},
                                    "last_heartbeat_at": NOW_ISO,
                                },
                                {
                                    "node_id": "cloud-eu-west-1b",
                                    "region": "eu-west-1",
                                    "endpoint_url": "https://node-1b.fleet.internal:8443",
                                    "total_ram_mb": 16384,
                                    "used_ram_mb": 4096,
                                    "active_hands": 2,
                                    "max_hands": 32,
                                    "supported_engines": ["chromium"],
                                    "health": "degraded",
                                    "labels": {"zone": "b"},
                                    "last_heartbeat_at": NOW_ISO,
                                },
                            ],
                        }
                    )
                    return
                if method == "POST":
                    req = body or {}
                    self._send_ok(
                        {
                            "node_id": req.get("node_id", "node-new"),
                            "region": req.get("region", "us-west-2"),
                            "endpoint_url": req.get("endpoint_url", "https://node-new.internal"),
                            "total_ram_mb": int(req.get("total_ram_mb", 8192)),
                            "used_ram_mb": int(req.get("used_ram_mb", 0)),
                            "active_hands": int(req.get("active_hands", 0)),
                            "max_hands": int(req.get("max_hands", 16)),
                            "supported_engines": req.get("supported_engines") or ["chromium"],
                            "health": req.get("health") or "healthy",
                            "labels": req.get("labels") or {},
                            "last_heartbeat_at": NOW_ISO,
                        },
                        status=201,
                    )
                    return

            if method == "DELETE" and path.startswith("/v1/fleet/nodes/"):
                node_id = unquote(path[len("/v1/fleet/nodes/") :])
                self._send_ok({"removed": True, "node_id": node_id})
                return

            if method == "POST" and path == "/v1/fleet/plan":
                req = body or {}
                mode = req.get("mode") or "cloud_on_pressure"
                if mode == "local_only":
                    self._send_ok(
                        {
                            "target": "local",
                            "selected_node_id": None,
                            "selected_endpoint": None,
                            "reason": "overflow_mode is local_only",
                        }
                    )
                else:
                    self._send_ok(
                        {
                            "target": "cloud",
                            "selected_node_id": "cloud-us-east-1a",
                            "selected_endpoint": "https://node-1a.fleet.internal:8443",
                            "reason": "selected lowest-utilization healthy node in preferred region",
                        }
                    )
                return

            if method == "POST" and path == "/v1/shutdown":
                self._send_ok({"shutting_down": True, "closed_hands": 3})
                return

            # 11. Wave E Scheduled Watch-and-Order (/v1/schedules*)
            if path == "/v1/schedules":
                if method == "POST":
                    req = body or {}
                    self._send_ok(
                        {
                            "schedule_id": "sched-wave-e-1",
                            "name": req.get("name", "drop-watch"),
                            "enclave": req.get("enclave", "default"),
                            "url": req.get("url", "https://shop.example/item"),
                            "state": "waiting_human_payment",
                            "trigger": req.get("trigger", {"kind": "poll"}),
                            "handoff_mode": req.get("handoff_mode", "wait_for_human_payment"),
                            "hand_id": "h-pay-1",
                            "takeover_token": "tok-pay-1",
                            "attempts": 2,
                            "countdown_secs": 0,
                            "last_title": "Checkout Ready",
                            "last_message": "Awaiting human payment review",
                            "error": None,
                            "notify_desktop": bool(req.get("notify_desktop", True)),
                            "execution_profile": req.get("execution_profile", "standard_browser"),
                            "clock_offset_ms": -12.5 if req.get("calibrate_server_clock") else None,
                            "probe_rtt_ms": 1.8,
                            "trigger_dispatch_latency_ms": 5.9,
                            "checkout_url": "https://shop.example/checkout/pay?order_id=ORD-42",
                            "order_id": "ORD-42",
                            "script_name": req.get("script_name"),
                            "persisted": True,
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
                                "schedule_id": "sched-wave-e-1",
                                "name": "drop-watch",
                                "enclave": "shop",
                                "url": "https://shop.example/item",
                                "state": "watching",
                                "trigger": {"kind": "poll", "interval_ms": 1000},
                                "handoff_mode": "wait_for_human_payment",
                                "attempts": 1,
                                "notify_desktop": True,
                                "execution_profile": "hybrid_protocol",
                                "clock_offset_ms": -12.5,
                                "probe_rtt_ms": 1.8,
                                "trigger_dispatch_latency_ms": 5.9,
                                "checkout_url": None,
                                "order_id": None,
                                "persisted": True,
                                "created_at": NOW_ISO,
                                "updated_at": NOW_ISO,
                            }
                        ]
                    )
                    return

            if path.startswith("/v1/schedules/"):
                rest = path[len("/v1/schedules/") :]
                if method == "GET" and "/" not in rest:
                    sched_id = unquote(rest)
                    self._send_ok(
                        {
                            "schedule_id": sched_id,
                            "name": "drop-watch",
                            "enclave": "shop",
                            "url": "https://shop.example/item",
                            "state": "waiting_human_payment",
                            "trigger": {"kind": "poll"},
                            "handoff_mode": "wait_for_human_payment",
                            "attempts": 2,
                            "notify_desktop": True,
                            "execution_profile": "hybrid_protocol",
                            "clock_offset_ms": -12.5,
                            "probe_rtt_ms": 1.8,
                            "trigger_dispatch_latency_ms": 5.9,
                            "checkout_url": "https://shop.example/checkout/pay?order_id=ORD-42",
                            "order_id": "ORD-42",
                            "script_name": req.get("script_name"),
                            "persisted": True,
                            "created_at": NOW_ISO,
                            "updated_at": NOW_ISO,
                        }
                    )
                    return
                if method == "POST" and rest.endswith("/trigger"):
                    sched_id = unquote(rest[: -len("/trigger")])
                    self._send_ok(
                        {
                            "schedule_id": sched_id,
                            "state": "waiting_human_payment",
                            "execution_profile": "hybrid_protocol",
                            "trigger_dispatch_latency_ms": 4.7,
                        }
                    )
                    return
                if method == "POST" and rest.endswith("/complete"):
                    sched_id = unquote(rest[: -len("/complete")])
                    self._send_ok(
                        {
                            "schedule_id": sched_id,
                            "state": "completed",
                            "note": (body or {}).get("note"),
                        }
                    )
                    return
                if method == "DELETE" and "/" not in rest:
                    sched_id = unquote(rest)
                    self._send_ok({"cancelled": True, "schedule_id": sched_id})
                    return

            # 12. Wave E Zero-Disruption OTA Auto-Update & Config Hot-Reload (/v1/system/*)
            if method == "GET" and path == "/v1/system/update/status":
                self._send_ok(
                    {
                        "current_version": "1.0.1",
                        "channel": "stable",
                        "state": "staged",
                        "target_triple": "aarch64-apple-darwin",
                        "latest_version": "1.0.2",
                        "update_available": True,
                        "staged_version": "1.0.2",
                        "staged_path": "/tmp/sahasra/ota/v1.0.2",
                        "staged_sha256": "a" * 64,
                        "signature_verified": True,
                        "rollback_version": "1.0.0",
                        "rollback_available": True,
                        "active_hands": 1,
                        "active_schedules": 1,
                        "deferred_reason": None,
                        "last_checked_at": NOW_ISO,
                        "last_error": None,
                        "last_recovery": {
                            "recovered": True,
                            "from_version": "1.1.0",
                            "to_version": "1.2.0",
                            "hands_restored": 2,
                            "hands_failed": 0,
                            "schedules_restored": 1,
                            "recovered_at": NOW_ISO,
                        },
                    }
                )
                return

            if path == "/v1/system/update/policy":
                if method == "GET":
                    self._send_ok(
                        {
                            "enabled": True,
                            "check_interval_secs": 3600,
                            "auto_stage": True,
                            "auto_apply_when_idle": True,
                            "channel": "stable",
                            "manifest_url": None,
                            "require_ed25519_signature": True,
                        }
                    )
                    return
                if method == "POST":
                    req = body or {}
                    self._send_ok(
                        {
                            "enabled": bool(req.get("enabled", True)),
                            "check_interval_secs": int(req.get("check_interval_secs", 3600)),
                            "auto_stage": bool(req.get("auto_stage", True)),
                            "auto_apply_when_idle": bool(req.get("auto_apply_when_idle", False)),
                            "channel": req.get("channel") or "stable",
                            "manifest_url": req.get("manifest_url"),
                            "require_ed25519_signature": bool(
                                req.get("require_ed25519_signature", True)
                            ),
                        }
                    )
                    return

            if method == "POST" and path == "/v1/system/update/check":
                req = body or {}
                self._send_ok(
                    {
                        "current_version": "1.0.1",
                        "latest_version": "1.0.2",
                        "channel": req.get("channel") or "stable",
                        "update_available": True,
                        "target_triple": "aarch64-apple-darwin",
                        "artifact_url": "https://github.com/EazyLee30/sahasra/releases/download/v1.0.2/sahasra-v1.0.2-darwin-arm64.tar.gz",
                        "sha256": "b" * 64,
                        "signature_b64": "ZWQyNTUxOS1zaWc=",
                        "release_notes": "Wave E Turbo Scheduler & OTA",
                        "published_at": NOW_ISO,
                        "checked_at": NOW_ISO,
                    }
                )
                return

            if method == "POST" and path == "/v1/system/update/stage":
                req = body or {}
                if req.get("sha256") == "bad-sha":
                    self._send_api_error(
                        422,
                        "PROTOCOL_ERROR",
                        "OTA artifact SHA-256 verification failed",
                        header_request_id="req-ota-bad-sha",
                    )
                    return
                self._send_ok(
                    {
                        "staged": True,
                        "version": req.get("version") or "1.0.2",
                        "artifact_path": "/tmp/sahasra/ota/sahasra-v1.0.2-darwin-arm64.tar.gz",
                        "sha256": req.get("sha256") or ("b" * 64),
                        "sha256_verified": True,
                        "signature_verified": bool(
                            req.get("signature_b64") and req.get("public_key_b64")
                        ),
                        "bytes_written": 18000000,
                        "staged_at": NOW_ISO,
                    }
                )
                return

            if method == "POST" and path == "/v1/system/update/apply":
                req = body or {}
                deferred = bool(req.get("defer_while_busy")) and not bool(req.get("force"))
                dry_run = bool(req.get("dry_run"))
                self._send_ok(
                    {
                        "applied": (not deferred) and (not dry_run),
                        "deferred": deferred,
                        "dry_run": dry_run,
                        "previous_version": "1.0.1",
                        "target_version": "1.0.2",
                        "active_hands": 1 if deferred else 0,
                        "active_schedules": 1 if deferred else 0,
                        "checkpoint_saved": not dry_run,
                        "backup_path": "/tmp/sahasra/ota/backup/v1.0.1",
                        "reason": "busy_session" if deferred else None,
                        "message": "deferred" if deferred else ("dry_run" if dry_run else "applied"),
                    }
                )
                return

            if method == "POST" and path == "/v1/system/update/rollback":
                self._send_ok(
                    {
                        "rolled_back": True,
                        "previous_version": "1.0.2",
                        "restored_version": "1.0.1",
                        "backup_path": "/tmp/sahasra/ota/backup/v1.0.1",
                        "message": "Rolled back cleanly",
                    }
                )
                return

            if method == "POST" and path == "/v1/system/reload":
                req = body or {}
                self._send_ok(
                    {
                        "reloaded": True,
                        "config_path": req.get("config_path") or "/etc/sahasra/config.toml",
                        "enclaves_dir": req.get("enclaves_dir") or "/etc/sahasra/enclaves",
                        "enclaves_loaded": 3,
                        "scripts_loaded": 5,
                        "changed_keys": ["governor.max_ram_mb"],
                        "warnings": [],
                        "reloaded_at": NOW_ISO,
                    }
                )
                return

            # 13. Wave F Zero-Browser Script Engine (/v1/scripts*, /v1/hands/script/run)
            if path == "/v1/scripts":
                if method == "GET":
                    self._send_ok(
                        [
                            {
                                "name": "multi-step-order-pipeline",
                                "kind": "protocol_pipeline",
                                "description": "3-step signed order pipeline",
                                "source": "disk",
                                "tags": ["shop", "zero-browser"],
                                "step_count": 3,
                                "updated_at": NOW_ISO,
                            },
                            {
                                "name": "restock-watcher",
                                "kind": "python",
                                "description": "Stdlib Python restock watcher",
                                "source": "api",
                                "tags": ["watcher"],
                                "updated_at": NOW_ISO,
                            },
                        ]
                    )
                    return
                if method == "POST":
                    req = body or {}
                    self._send_ok(
                        {
                            "name": req.get("name", "unnamed"),
                            "kind": req.get("kind", "protocol_pipeline"),
                            "description": req.get("description"),
                            "source": "api",
                            "content": req.get("content"),
                            "pipeline": req.get("pipeline"),
                            "tags": req.get("tags") or [],
                            "sha256": "d" * 64,
                            "created_at": NOW_ISO,
                            "updated_at": NOW_ISO,
                        },
                        status=201,
                    )
                    return

            if path.startswith("/v1/scripts/"):
                script_name = unquote(path[len("/v1/scripts/") :])
                if script_name == "missing-script":
                    self._send_api_error(
                        404,
                        "HAND_NOT_FOUND",
                        f"script not found: {script_name}",
                        header_request_id="req-script-404",
                    )
                    return
                if method == "GET":
                    self._send_ok(
                        {
                            "name": script_name,
                            "kind": "protocol_pipeline",
                            "description": "Loaded from registry",
                            "source": "disk",
                            "content": None,
                            "pipeline": {
                                "name": script_name,
                                "steps": [
                                    {
                                        "id": "fetch_session",
                                        "method": "GET",
                                        "url": "https://shop.example/api/session",
                                    }
                                ],
                                "handoff_action": "handoff_payment",
                            },
                            "tags": ["shop"],
                            "created_at": NOW_ISO,
                            "updated_at": NOW_ISO,
                        }
                    )
                    return
                if method == "DELETE":
                    self._send_ok({"name": script_name, "deleted": True})
                    return

            if method == "POST" and path == "/v1/hands/script/run":
                req = body or {}
                if req.get("script_name") == "blocked-script":
                    self._send_api_error(
                        403,
                        "POLICY_DENIED",
                        "script blocked by enclave policy",
                        header_request_id="req-script-403",
                    )
                    return
                materialize = bool(req.get("materialize_browser_on_handoff", False))
                vars_map = dict(req.get("vars") or {})
                vars_map.setdefault("order_id", "ORD-PY-100")
                vars_map.setdefault(
                    "checkout_url", "https://shop.example/checkout/pay?order_id=ORD-PY-100"
                )
                self._send_ok(
                    {
                        "run_id": "srun-py-01",
                        "script_name": req.get("script_name"),
                        "kind": req.get("kind") or "protocol_pipeline",
                        "enclave": req.get("enclave") or "default",
                        "ok": True,
                        "browser_launched": materialize,
                        "hand_id": "h-script-pay-1" if materialize else None,
                        "takeover_token": "tok-script-pay-1" if materialize else None,
                        "handoff_action": "handoff_payment" if materialize else "done",
                        "checkout_url": "https://shop.example/checkout/pay?order_id=ORD-PY-100",
                        "order_id": "ORD-PY-100",
                        "extracted_vars": vars_map,
                        "steps": [
                            {
                                "step_id": "check_stock",
                                "method": "GET",
                                "url": "https://shop.example/api/stock",
                                "status_code": 200,
                                "ok": True,
                                "latency_ms": 1.2,
                                "extracted_keys": ["sku"],
                            },
                            {
                                "step_id": "create_order",
                                "method": "POST",
                                "url": "https://shop.example/api/order",
                                "status_code": 201,
                                "ok": True,
                                "latency_ms": 2.1,
                                "extracted_keys": ["order_id", "checkout_url"],
                            },
                        ],
                        "stdout": '{"action":"handoff_payment","order_id":"ORD-PY-100"}',
                        "stderr": "",
                        "exit_code": 0,
                        "total_latency_ms": 3.3,
                        "error": None,
                    }
                )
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
        pyproject_text = (Path(__file__).resolve().parent.parent / "pyproject.toml").read_text(
            encoding="utf-8"
        )
        version_match = re.search(r'^version\s*=\s*"([^"]+)"', pyproject_text, re.MULTILINE)
        self.assertIsNotNone(version_match)
        assert version_match is not None
        self.assertEqual(__version__, version_match.group(1))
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
        self.assertEqual(health.driver, "chromium")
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
            engine="native_http_eco",
        )
        self.assertEqual(created.hand_id, "h-created")
        self.assertEqual(created.engine_mode, "eco")
        self.assertEqual(created.engine, "native_http_eco")
        self.assertEqual(self.fixture.state.last_request()["body"]["engine"], "native_http_eco")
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
        self.assertEqual(act_res.eval_results, ["eval:document.title"])
        self.assertEqual(self.fixture.state.last_request()["path"], "/v1/hands/h1/act")

        # 11. batch
        batch_res = self.client.batch("h1", [act_click("@h1:e2"), act_wait_ms(10)])
        self.assertEqual(batch_res.applied, 2)
        self.assertEqual(batch_res.snapshot_rev, 6)
        self.assertEqual(batch_res.eval_results, [])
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

    def test_all_15_phase4567_routes_sync(self) -> None:
        # 1. resume_dag_run (without concurrency -> {}, and with concurrency + percent-encoding)
        resumed_default = self.client.resume_dag_run("run/alpha 1")
        self.assertIsInstance(resumed_default, DagRunSummary)
        self.assertEqual(resumed_default.run_id, "run/alpha 1")
        self.assertEqual(resumed_default.state, "completed")
        req = self.fixture.state.last_request()
        self.assertEqual(req["method"], "POST")
        self.assertEqual(req["raw_path"], "/v1/dags/runs/run%2Falpha%201/resume")
        self.assertEqual(req["body"], {})

        resumed_conc = self.client.resume_dag_run("dag-run-2", concurrency=6)
        self.assertEqual(resumed_conc.checkpoint.get("resumed_concurrency"), 6)
        self.assertEqual(self.fixture.state.last_request()["body"], {"concurrency": 6})

        # 2. get_engine_matrix
        matrix = self.client.get_engine_matrix()
        self.assertIsInstance(matrix, EngineMatrixReport)
        self.assertEqual(matrix.host_os, "macos")
        self.assertEqual(matrix.host_arch, "aarch64")
        self.assertEqual(matrix.default_full_engine, "chromium")
        self.assertEqual(matrix.default_eco_engine, "native_http_eco")
        self.assertEqual(len(matrix.entries), 3)
        self.assertIsInstance(matrix.entries[0], EngineMatrixEntry)
        self.assertTrue(matrix.entries[0].built_in)
        self.assertIsNone(matrix.entries[0].engine)
        self.assertTrue(matrix.entries[1].supports_zero_restart_takeover)
        self.assertTrue(matrix.entries[2].byob_agpl_external)
        self.assertEqual(matrix.entries[2].license, "AGPL-3.0-only")

        # 3. get_enclave_isolation (with percent-encoding)
        iso = self.client.get_enclave_isolation("team/prod 1")
        self.assertIsInstance(iso, EnclaveIsolationReport)
        self.assertEqual(iso.enclave, "team/prod 1")
        self.assertEqual(iso.isolation_level, "l2")
        self.assertEqual(iso.host_capabilities.backend, "mac_os_network_extension")
        self.assertFalse(iso.host_capabilities.kernel_enforcement_ready)
        self.assertIsNone(iso.host_capabilities.unprivileged_userns_available)
        self.assertEqual(iso.host_capabilities.container_runtime_available, "orb")
        self.assertEqual(iso.preflight.host_isolation.l3_linux.status, "unsupported")
        self.assertEqual(iso.preflight.host_isolation.l3_container.status, "conditional")
        self.assertEqual(len(iso.preflight.items), 2)
        self.assertEqual(iso.preflight.items[1].status, "warn")
        self.assertEqual(iso.l3_plan.macos_advisory.network_extension_class, "NEFilterDataProvider")
        self.assertEqual(len(iso.l3_plan.macos_advisory.leak_check_assertions), 1)
        self.assertEqual(
            self.fixture.state.last_request()["raw_path"],
            "/v1/enclaves/team%2Fprod%201/isolation",
        )

        # 4. export_audit (jsonl default & csv with filters)
        exported_jsonl = self.client.export_audit()
        self.assertIsInstance(exported_jsonl, AuditExportResponse)
        self.assertEqual(exported_jsonl.format, "jsonl")
        self.assertEqual(exported_jsonl.count, 1)
        self.assertTrue(exported_jsonl.chain_valid)
        self.assertEqual(exported_jsonl.head_hash, "a" * 64)
        self.assertEqual(self.fixture.state.last_request()["query"], {"format": ["jsonl"]})

        exported_csv = self.client.export_audit(format="csv", enclave="research", limit=50)
        self.assertEqual(exported_csv.format, "csv")
        self.assertIn("research", exported_csv.content)
        req = self.fixture.state.last_request()
        self.assertEqual(req["query"]["format"], ["csv"])
        self.assertEqual(req["query"]["enclave"], ["research"])
        self.assertEqual(req["query"]["limit"], ["50"])

        # 5. invoke_api_hand (ApiRequestSpec, InvokeApiHandRequest, flat mapping, wrapped mapping)
        api_res = self.client.invoke_api_hand(
            ApiRequestSpec(
                method="POST",
                url="https://api.example.com/v1/items",
                headers={"X-Api": "1"},
                body={"name": "widget"},
                timeout_ms=5000,
                max_response_bytes=65536,
            ),
            enclave="research",
            hand_id="api-custom",
        )
        self.assertIsInstance(api_res, ApiResponseResult)
        self.assertEqual(api_res.hand_id, "api-custom")
        self.assertEqual(api_res.enclave, "research")
        self.assertEqual(api_res.method, "POST")
        self.assertEqual(api_res.status_code, 200)
        self.assertEqual(api_res.body_json, {"ok": True, "items": [1, 2]})
        self.assertFalse(api_res.truncated)
        self.assertEqual(
            self.fixture.state.last_request()["body"],
            {
                "enclave": "research",
                "hand_id": "api-custom",
                "request": {
                    "method": "POST",
                    "url": "https://api.example.com/v1/items",
                    "headers": {"X-Api": "1"},
                    "body": {"name": "widget"},
                    "timeout_ms": 5000,
                    "max_response_bytes": 65536,
                },
            },
        )

        api_gql = self.client.invoke_api_hand(
            InvokeApiHandRequest(
                enclave="default",
                request=ApiRequestSpec(
                    method="POST",
                    url="https://api.example.com/graphql",
                    graphql_query="{ viewer { id } }",
                    graphql_variables={"limit": 5},
                ),
            )
        )
        self.assertEqual(api_gql.method, "POST")
        self.assertEqual(
            self.fixture.state.last_request()["body"]["request"]["graphql_query"],
            "{ viewer { id } }",
        )

        api_dict = self.client.invoke_api_hand(
            {"method": "get", "url": "https://api.example.com/health"},
            enclave="default",
        )
        self.assertEqual(api_dict.method, "GET")
        self.assertEqual(self.fixture.state.last_request()["body"]["request"]["method"], "GET")

        # 6. call_mcp_hand (str + kwargs, and CallMcpHandRequest DTO)
        mcp_res = self.client.call_mcp_hand(
            "search_docs",
            {"query": "isolation"},
            enclave="research",
            hand_id="mcp-1",
            server_command="npx",
            server_args=["-y", "@modelcontextprotocol/server-memory"],
            allowed_tools=["search_docs"],
            mock=True,
        )
        self.assertIsInstance(mcp_res, McpToolCallResult)
        self.assertEqual(mcp_res.hand_id, "mcp-1")
        self.assertEqual(mcp_res.tool_name, "search_docs")
        self.assertFalse(mcp_res.is_error)
        self.assertEqual(mcp_res.content, [{"type": "text", "text": "mcp-ok"}])
        self.assertEqual(
            self.fixture.state.last_request()["body"],
            {
                "enclave": "research",
                "hand_id": "mcp-1",
                "server_command": "npx",
                "server_args": ["-y", "@modelcontextprotocol/server-memory"],
                "allowed_tools": ["search_docs"],
                "mock": True,
                "tool_name": "search_docs",
                "arguments": {"query": "isolation"},
            },
        )
        mcp_dto_res = self.client.call_mcp_hand(
            CallMcpHandRequest(tool_name="ping", mock=True)
        )
        self.assertEqual(mcp_dto_res.tool_name, "ping")

        # 7. run_desktop_action (all 6 desktop_* builders + RunDesktopActionRequest)
        for builder_action in (
            desktop_list_windows(),
            desktop_focus_window("Notes"),
            desktop_click(120, 240, "left"),
            desktop_type_text("hello desktop"),
            desktop_press_key("s", ["cmd"]),
            desktop_read_accessibility_tree("Notes", max_depth=3),
        ):
            desk_res = self.client.run_desktop_action(
                builder_action,
                enclave="default",
                hand_id="desk-1",
                approved=True,
                use_mock=True,
            )
            self.assertIsInstance(desk_res, DesktopActionResult)
            self.assertTrue(desk_res.ok)
            self.assertEqual(desk_res.action_kind, builder_action["kind"])
            self.assertEqual(len(desk_res.windows), 1)
            self.assertEqual(desk_res.windows[0].bounds.width, 900)

        desk_dto = self.client.run_desktop_action(
            RunDesktopActionRequest(
                action=desktop_list_windows(),
                enclave="default",
                approved=False,
                use_mock=True,
            )
        )
        self.assertEqual(desk_dto.action_kind, "list_windows")

        # 8. activate_license (str + redacted ActivateLicenseRequest)
        act_req = ActivateLicenseRequest(license_key="SAHASRA-LIC-V1-TEAM-SECRET")
        self.assertNotIn("TEAM-SECRET", repr(act_req))
        self.assertIn("[REDACTED]", repr(act_req))
        lic_act = self.client.activate_license(act_req)
        self.assertIsInstance(lic_act, LicenseStatusResponse)
        self.assertEqual(lic_act.edition, "team")
        self.assertTrue(lic_act.valid)
        self.assertEqual(lic_act.seats, 5)
        self.assertEqual(
            self.fixture.state.last_request()["body"],
            {"license_key": "SAHASRA-LIC-V1-TEAM-SECRET"},
        )

        # 9. verify_license (valid & invalid + redacted VerifyLicenseRequest)
        ver_req = VerifyLicenseRequest(license_key="SAHASRA-LIC-V1-CLOUD-KEY")
        self.assertNotIn("CLOUD-KEY", repr(ver_req))
        self.assertIn("[REDACTED]", repr(ver_req))
        lic_ver = self.client.verify_license(ver_req)
        self.assertIsInstance(lic_ver, LicenseVerifyResponse)
        self.assertTrue(lic_ver.valid)
        self.assertEqual(lic_ver.edition, "cloud_hybrid")
        self.assertEqual(lic_ver.seats, 25)
        self.assertIsNone(lic_ver.error)

        lic_bad = self.client.verify_license("INVALID-KEY")
        self.assertFalse(lic_bad.valid)
        self.assertIsNone(lic_bad.edition)
        self.assertIn("signature", lic_bad.error or "")

        # 10. get_rbac_status
        rbac = self.client.get_rbac_status()
        self.assertIsInstance(rbac, RbacStatusResponse)
        self.assertTrue(rbac.enabled)
        self.assertEqual(rbac.mode, "bearer_rbac")
        self.assertEqual(rbac.token_count, 3)
        self.assertEqual(rbac.current_principal, "alice@example.com")
        self.assertEqual(rbac.current_roles, ["admin", "operator"])

        # 11. mint_rbac_token (str + kwargs, DTO, and token redaction in repr)
        minted = self.client.mint_rbac_token(
            "ci-runner",
            "operator",
            allowed_enclaves=["default", "research"],
            ttl_secs=3600,
        )
        self.assertIsInstance(minted, MintTokenResponse)
        self.assertEqual(minted.token_id, "tok_01MINTED")
        self.assertEqual(minted.principal, "ci-runner")
        self.assertEqual(minted.role, "operator")
        self.assertEqual(minted.token, "shs_live_super_secret_bearer_token_01")
        self.assertNotIn("shs_live_super_secret_bearer_token_01", repr(minted))
        self.assertIn("[REDACTED]", repr(minted))
        self.assertEqual(
            self.fixture.state.last_request()["body"],
            {
                "principal": "ci-runner",
                "role": "operator",
                "allowed_enclaves": ["default", "research"],
                "ttl_secs": 3600,
            },
        )
        minted_dto = self.client.mint_rbac_token(
            MintRbacTokenRequest(principal="auditor", role="viewer")
        )
        self.assertEqual(minted_dto.role, "viewer")

        # 12. get_fleet_snapshot
        fleet = self.client.get_fleet_snapshot()
        self.assertIsInstance(fleet, FleetSnapshot)
        self.assertEqual(fleet.overflow_mode, "cloud_on_pressure")
        self.assertEqual(fleet.total_nodes, 2)
        self.assertEqual(fleet.healthy_nodes, 1)
        self.assertEqual(fleet.total_ram_mb, 32768)
        self.assertEqual(fleet.total_active_hands, 6)
        self.assertEqual(len(fleet.nodes), 2)
        self.assertEqual(fleet.nodes[0].node_id, "cloud-us-east-1a")
        self.assertEqual(fleet.nodes[0].health, "healthy")
        self.assertEqual(fleet.nodes[1].health, "degraded")

        # 13. register_fleet_node (RegisterFleetNodeRequest, mapping, kwargs, validation error)
        reg_dto = self.client.register_fleet_node(
            RegisterFleetNodeRequest(
                node_id="cloud-ap-1",
                region="ap-northeast-1",
                endpoint_url="https://ap1.fleet.internal:8443",
                total_ram_mb=16384,
                max_hands=24,
                used_ram_mb=1024,
                active_hands=2,
                supported_engines=["chromium", "obscura"],
                health="healthy",
                labels={"tier": "std"},
            )
        )
        self.assertIsInstance(reg_dto, CloudNodeSpec)
        self.assertEqual(reg_dto.node_id, "cloud-ap-1")
        self.assertEqual(reg_dto.region, "ap-northeast-1")
        self.assertEqual(reg_dto.supported_engines, ["chromium", "obscura"])

        reg_kw = self.client.register_fleet_node(
            node_id="cloud-us-2",
            region="us-west-2",
            endpoint_url="https://us2.fleet.internal:8443",
            total_ram_mb=8192,
            max_hands=12,
        )
        self.assertEqual(reg_kw.node_id, "cloud-us-2")

        with self.assertRaises(SahasraApiError) as missing_err:
            self.client.register_fleet_node(node_id="incomplete")
        self.assertEqual(missing_err.exception.code, "INVALID_CONFIG")

        # 14. remove_fleet_node (with percent-encoding)
        removed = self.client.remove_fleet_node("cloud/node 1")
        self.assertIsInstance(removed, RemoveFleetNodeResponse)
        self.assertTrue(removed.removed)
        self.assertEqual(removed.node_id, "cloud/node 1")
        req = self.fixture.state.last_request()
        self.assertEqual(req["method"], "DELETE")
        self.assertEqual(req["raw_path"], "/v1/fleet/nodes/cloud%2Fnode%201")

        # 15. plan_fleet_placement (int + kwargs, PlanFleetPlacementRequest, invalid bool)
        decision_cloud = self.client.plan_fleet_placement(
            512,
            enclave="research",
            mode="cloud_on_pressure",
            preferred_region="us-east-1",
        )
        self.assertIsInstance(decision_cloud, FleetPlacementDecision)
        self.assertEqual(decision_cloud.target, "cloud")
        self.assertEqual(decision_cloud.selected_node_id, "cloud-us-east-1a")
        self.assertEqual(
            self.fixture.state.last_request()["body"],
            {
                "enclave": "research",
                "estimated_ram_mb": 512,
                "mode": "cloud_on_pressure",
                "preferred_region": "us-east-1",
            },
        )

        decision_local = self.client.plan_fleet_placement(
            PlanFleetPlacementRequest(estimated_ram_mb=256, mode="local_only")
        )
        self.assertEqual(decision_local.target, "local")
        self.assertIsNone(decision_local.selected_node_id)

        with self.assertRaises(SahasraApiError) as bad_ram:
            self.client.plan_fleet_placement(True)  # type: ignore[arg-type]
        self.assertEqual(bad_ram.exception.code, "INVALID_CONFIG")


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

    async def test_all_15_phase4567_routes_async(self) -> None:
        async with AsyncSahasraClient(
            base_url=self.fixture.base_url,
            bearer_token="secret-async-p7",
            timeout=5.0,
        ) as client:
            # 1. resume_dag_run
            resumed = await client.resume_dag_run("dag-async-1", concurrency=4)
            self.assertIsInstance(resumed, DagRunSummary)
            self.assertEqual(resumed.state, "completed")
            self.assertEqual(resumed.checkpoint.get("resumed_concurrency"), 4)

            resumed_empty = await client.resume_dag_run("dag-async-2")
            self.assertEqual(resumed_empty.run_id, "dag-async-2")
            self.assertEqual(self.fixture.state.last_request()["body"], {})

            # 2. get_engine_matrix
            matrix = await client.get_engine_matrix()
            self.assertIsInstance(matrix, EngineMatrixReport)
            self.assertEqual(matrix.default_eco_engine, "native_http_eco")
            self.assertEqual(len(matrix.entries), 3)

            # 3. get_enclave_isolation
            iso = await client.get_enclave_isolation("research")
            self.assertIsInstance(iso, EnclaveIsolationReport)
            self.assertEqual(iso.enclave, "research")
            self.assertEqual(iso.l3_plan.backend, "mac_os_network_extension")

            # 4. export_audit
            audit_exp = await client.export_audit(format="csv", enclave="research", limit=25)
            self.assertIsInstance(audit_exp, AuditExportResponse)
            self.assertEqual(audit_exp.format, "csv")
            self.assertTrue(audit_exp.chain_valid)

            # 5. invoke_api_hand
            api_res = await client.invoke_api_hand(
                ApiRequestSpec(method="GET", url="https://api.example.com/status"),
                enclave="default",
            )
            self.assertIsInstance(api_res, ApiResponseResult)
            self.assertEqual(api_res.status_code, 200)
            self.assertEqual(api_res.method, "GET")

            # 6. call_mcp_hand
            mcp_res = await client.call_mcp_hand(
                "list_notes",
                {"tag": "ga"},
                enclave="default",
                mock=True,
            )
            self.assertIsInstance(mcp_res, McpToolCallResult)
            self.assertEqual(mcp_res.tool_name, "list_notes")
            self.assertFalse(mcp_res.is_error)

            # 7. run_desktop_action
            desk_res = await client.run_desktop_action(
                desktop_read_accessibility_tree("Notes", max_depth=2),
                enclave="default",
                approved=True,
                use_mock=True,
            )
            self.assertIsInstance(desk_res, DesktopActionResult)
            self.assertEqual(desk_res.action_kind, "read_accessibility_tree")
            self.assertTrue(desk_res.ok)

            # 8. activate_license
            lic_act = await client.activate_license("SAHASRA-LIC-V1-TEAM-ASYNC")
            self.assertIsInstance(lic_act, LicenseStatusResponse)
            self.assertEqual(lic_act.edition, "team")

            # 9. verify_license
            lic_ver = await client.verify_license("SAHASRA-LIC-V1-CLOUD-ASYNC")
            self.assertIsInstance(lic_ver, LicenseVerifyResponse)
            self.assertTrue(lic_ver.valid)
            self.assertEqual(lic_ver.edition, "cloud_hybrid")

            # 10. get_rbac_status
            rbac = await client.get_rbac_status()
            self.assertIsInstance(rbac, RbacStatusResponse)
            self.assertEqual(rbac.mode, "bearer_rbac")

            # 11. mint_rbac_token
            minted = await client.mint_rbac_token(
                "async-ci",
                "admin",
                allowed_enclaves=["default"],
                ttl_secs=1800,
            )
            self.assertIsInstance(minted, MintTokenResponse)
            self.assertEqual(minted.role, "admin")
            self.assertEqual(minted.principal, "async-ci")

            # 12. get_fleet_snapshot
            fleet = await client.get_fleet_snapshot()
            self.assertIsInstance(fleet, FleetSnapshot)
            self.assertEqual(fleet.total_nodes, 2)

            # 13. register_fleet_node
            node = await client.register_fleet_node(
                "cloud-async-1",
                region="eu-central-1",
                endpoint_url="https://eu1.fleet.internal:8443",
                total_ram_mb=16384,
                max_hands=20,
                supported_engines=["chromium"],
                health="healthy",
            )
            self.assertIsInstance(node, CloudNodeSpec)
            self.assertEqual(node.node_id, "cloud-async-1")

            # 14. remove_fleet_node
            removed = await client.remove_fleet_node("cloud-async-1")
            self.assertIsInstance(removed, RemoveFleetNodeResponse)
            self.assertTrue(removed.removed)

            # 15. plan_fleet_placement
            decision = await client.plan_fleet_placement(
                1024,
                enclave="default",
                mode="cloud_only",
                preferred_region="us-east-1",
            )
            self.assertIsInstance(decision, FleetPlacementDecision)
            self.assertEqual(decision.target, "cloud")
            self.assertEqual(decision.selected_node_id, "cloud-us-east-1a")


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

    async def test_all_15_phase4567_routes_sync_and_async_over_unix_socket(self) -> None:
        # Sync client over UDS for all 15 new Phase 4-7 routes
        with SahasraClient(
            socket_path=self.fixture.socket_path,
            bearer_token="uds-p7-sync",
            timeout=5.0,
        ) as cli:
            self.assertEqual(cli.resume_dag_run("dag-uds-1", concurrency=2).state, "completed")
            self.assertEqual(cli.get_engine_matrix().default_eco_engine, "native_http_eco")
            self.assertEqual(cli.get_enclave_isolation("default").isolation_level, "l2")
            self.assertTrue(cli.export_audit(format="jsonl", limit=10).chain_valid)
            self.assertEqual(
                cli.invoke_api_hand(
                    ApiRequestSpec(method="GET", url="https://api.example.com/uds")
                ).status_code,
                200,
            )
            self.assertFalse(
                cli.call_mcp_hand("ping", {"k": "v"}, mock=True).is_error
            )
            self.assertTrue(
                cli.run_desktop_action(desktop_list_windows(), use_mock=True).ok
            )
            self.assertTrue(cli.activate_license("SAHASRA-LIC-V1-PRO-UDS").valid)
            self.assertTrue(cli.verify_license("SAHASRA-LIC-V1-PRO-UDS").valid)
            self.assertTrue(cli.get_rbac_status().enabled)
            self.assertEqual(cli.mint_rbac_token("uds-bot", "viewer").role, "viewer")
            self.assertEqual(cli.get_fleet_snapshot().total_nodes, 2)
            self.assertEqual(
                cli.register_fleet_node(
                    "uds-node-1",
                    region="us-east-1",
                    endpoint_url="https://uds-node.internal",
                    total_ram_mb=8192,
                    max_hands=8,
                ).node_id,
                "uds-node-1",
            )
            self.assertTrue(cli.remove_fleet_node("uds-node-1").removed)
            self.assertEqual(
                cli.plan_fleet_placement(512, mode="cloud_on_pressure").target,
                "cloud",
            )

        # Async client over UDS for all 15 new Phase 4-7 routes
        async with AsyncSahasraClient(
            socket_path=self.fixture.socket_path,
            bearer_token="uds-p7-async",
            timeout=5.0,
        ) as acli:
            self.assertEqual((await acli.resume_dag_run("dag-uds-2")).state, "completed")
            self.assertEqual((await acli.get_engine_matrix()).default_full_engine, "chromium")
            self.assertEqual((await acli.get_enclave_isolation("research")).enclave, "research")
            self.assertEqual((await acli.export_audit(format="csv")).format, "csv")
            self.assertEqual(
                (
                    await acli.invoke_api_hand(
                        {"method": "POST", "url": "https://api.example.com/uds", "body": {"a": 1}}
                    )
                ).method,
                "POST",
            )
            self.assertEqual(
                (await acli.call_mcp_hand("echo", {"x": 1}, mock=True)).tool_name,
                "echo",
            )
            self.assertEqual(
                (
                    await acli.run_desktop_action(
                        desktop_focus_window("Notes"), approved=True, use_mock=True
                    )
                ).action_kind,
                "focus_window",
            )
            self.assertEqual(
                (await acli.activate_license("SAHASRA-LIC-V1-TEAM-UDS")).edition,
                "team",
            )
            self.assertFalse((await acli.verify_license("INVALID-KEY")).valid)
            self.assertEqual((await acli.get_rbac_status()).mode, "bearer_rbac")
            self.assertEqual((await acli.mint_rbac_token("uds-async", "operator")).role, "operator")
            self.assertEqual((await acli.get_fleet_snapshot()).healthy_nodes, 1)
            self.assertEqual(
                (
                    await acli.register_fleet_node(
                        {
                            "node_id": "uds-node-2",
                            "region": "eu-west-1",
                            "endpoint_url": "https://uds-node2.internal",
                            "total_ram_mb": 16384,
                            "max_hands": 16,
                        }
                    )
                ).node_id,
                "uds-node-2",
            )
            self.assertTrue((await acli.remove_fleet_node("uds-node-2")).removed)
            self.assertEqual(
                (await acli.plan_fleet_placement(256, mode="local_only")).target,
                "local",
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
        self.assertEqual(len(ERROR_CODES), 20)
        self.assertIn("TARGET_NOT_ACTIONABLE", ERROR_CODES)
        self.assertIn("NETWORK_REQUEST_NOT_FOUND", ERROR_CODES)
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

    def test_phase4567_dto_roundtrips_and_redaction(self) -> None:
        # ResumeDagRunRequest
        self.assertEqual(ResumeDagRunRequest().to_dict(), {})
        self.assertEqual(
            ResumeDagRunRequest.from_dict({"concurrency": 8}).to_dict(),
            {"concurrency": 8},
        )

        # EngineMatrixReport
        matrix = EngineMatrixReport(
            host_os="linux",
            host_arch="x86_64",
            default_full_engine="chromium",
            default_eco_engine="obscura",
            entries=[
                EngineMatrixEntry(
                    engine_id="obscura",
                    engine="obscura",
                    engine_mode="eco",
                    available=True,
                    built_in=False,
                    byob_agpl_external=False,
                    binary_path="/usr/local/bin/obscura",
                    discovery_source="path_lookup",
                    license="Apache-2.0",
                    supports_zero_restart_takeover=False,
                    cold_start_class="~20-60ms",
                    notes="Eco engine",
                )
            ],
        )
        self.assertEqual(EngineMatrixReport.from_dict(matrix.to_dict()), matrix)

        # EnclaveIsolationReport full nested roundtrip
        l1 = IsolationCapability(level="l1", status="supported", kernel_enforced=False, mechanism="profile")
        l2 = IsolationCapability(level="l2", status="supported", kernel_enforced=False, mechanism="proxy")
        l3l = IsolationCapability(level="l3_linux", status="conditional", kernel_enforced=True, mechanism="netns")
        l3c = IsolationCapability(level="l3_container", status="conditional", kernel_enforced=True, mechanism="oci")
        iso = EnclaveIsolationReport(
            enclave="sec",
            isolation_level="l3_linux",
            host_capabilities=L3CapabilityProbe(
                os="linux",
                arch="x86_64",
                backend="linux_net_ns_nftables",
                kernel_enforcement_ready=True,
                requires_privileged_helper=False,
                unprivileged_userns_available=True,
                nft_binary_available=True,
                unshare_binary_available=True,
                container_runtime_available="docker",
                advisory_notes=["ready"],
            ),
            preflight=PreflightCheckReport(
                os="linux",
                arch="x86_64",
                isolation_level="l3_linux",
                routing_mode="proxy",
                host_isolation=HostIsolationReport(
                    os="linux", arch="x86_64", l1=l1, l2=l2, l3_linux=l3l, l3_container=l3c
                ),
                items=[PreflightCheckItem(id="nft", status="pass", message="ok", remediation=None)],
            ),
            l3_plan=L3IsolationPlan(
                enclave_name="sec",
                isolation_level="l3_linux",
                routing_mode="proxy",
                strict_isolation=True,
                backend="linux_net_ns_nftables",
                loopback_proxy_addr="127.0.0.1:41002",
                linux_nftables_table="sahasra_sec",
                linux_nftables_ruleset="table inet sahasra_sec {}",
                linux_unshare_args=["--user", "--net"],
                macos_advisory=MacOsAdvisorySpec(
                    network_extension_class="NEFilterDataProvider",
                    requires_apple_entitlement=True,
                    pf_anchor_name="com.sahasra.sec",
                    pf_anchor_rules="block drop out all",
                    leak_check_assertions=[
                        LeakCheckAssertion(
                            id="dns_leak",
                            description="DNS check",
                            expected_outcome="blocked",
                            verification_command="dig example.com",
                            requires_kernel_boundary=True,
                        )
                    ],
                ),
                windows_wfp_advisory="WFP advisory",
            ),
        )
        self.assertEqual(EnclaveIsolationReport.from_dict(iso.to_dict()), iso)

        # AuditExportResponse
        audit_exp = AuditExportResponse(
            format="jsonl", count=3, chain_valid=True, head_hash="f" * 64, content="{}\n"
        )
        self.assertEqual(AuditExportResponse.from_dict(audit_exp.to_dict()), audit_exp)

        # Multi-Kind Hand DTOs
        api_req = InvokeApiHandRequest(
            enclave="default",
            hand_id="api-1",
            request=ApiRequestSpec(method="PATCH", url="https://example.com/r", body={"k": 1}),
        )
        self.assertEqual(InvokeApiHandRequest.from_dict(api_req.to_dict()), api_req)

        mcp_req = CallMcpHandRequest(
            tool_name="t",
            arguments={"q": 1},
            enclave="default",
            server_command="mcp-srv",
            server_args=["--stdio"],
            allowed_tools=["t"],
            mock=False,
        )
        self.assertEqual(CallMcpHandRequest.from_dict(mcp_req.to_dict()), mcp_req)

        desk_res = DesktopActionResult(
            hand_id="d1",
            action_kind="list_windows",
            ok=True,
            summary="1 window",
            windows=[
                DesktopWindowInfo(
                    window_id="w1",
                    app_name="Notes",
                    title="Doc",
                    bounds=DesktopRect(x=1, y=2, width=300, height=200),
                    focused=True,
                )
            ],
            data={"count": 1},
            latency_ms=4,
        )
        self.assertEqual(DesktopActionResult.from_dict(desk_res.to_dict()), desk_res)

        # License, RBAC, Fleet DTOs
        ver = LicenseVerifyResponse(
            valid=True,
            edition="pro",
            license_id="l1",
            holder="u@e.com",
            seats=1,
            expires_at=None,
            enabled_features=["core_runtime"],
            error=None,
        )
        self.assertEqual(LicenseVerifyResponse.from_dict(ver.to_dict()), ver)

        rbac_st = RbacStatusResponse(
            enabled=True,
            mode="bearer_rbac",
            token_count=2,
            current_principal="admin",
            current_roles=["owner"],
        )
        self.assertEqual(RbacStatusResponse.from_dict(rbac_st.to_dict()), rbac_st)

        tok = MintTokenResponse(
            token_id="t1",
            principal="svc",
            role="operator",
            token="secret_tok_value",
            created_at=NOW_ISO,
            expires_at=None,
        )
        self.assertNotIn("secret_tok_value", repr(tok))
        self.assertEqual(MintTokenResponse.from_dict(tok.to_dict()), tok)

        snap = FleetSnapshot(
            overflow_mode="cloud_on_pressure",
            total_nodes=1,
            healthy_nodes=1,
            total_ram_mb=16384,
            used_ram_mb=2048,
            total_active_hands=2,
            nodes=[
                CloudNodeSpec(
                    node_id="n1",
                    region="us-east-1",
                    endpoint_url="https://n1.internal",
                    total_ram_mb=16384,
                    used_ram_mb=2048,
                    active_hands=2,
                    max_hands=16,
                    supported_engines=["chromium"],
                    health="healthy",
                    labels={"env": "prod"},
                    last_heartbeat_at=NOW_ISO,
                )
            ],
        )
        self.assertEqual(FleetSnapshot.from_dict(snap.to_dict()), snap)

        dec = FleetPlacementDecision(
            target="cloud",
            selected_node_id="n1",
            selected_endpoint="https://n1.internal",
            reason="ok",
        )
        self.assertEqual(FleetPlacementDecision.from_dict(dec.to_dict()), dec)


class TestWaveEScheduleAndOtaSyncAsync(unittest.IsolatedAsyncioTestCase):
    """Tests Wave E hybrid schedule extensions and all 6 /v1/system/* OTA/reload endpoints (sync & async)."""

    fixture: _LocalHTTPServerFixture

    @classmethod
    def setUpClass(cls) -> None:
        cls.fixture = _LocalHTTPServerFixture().start()

    @classmethod
    def tearDownClass(cls) -> None:
        cls.fixture.close()

    def setUp(self) -> None:
        self.fixture.state.requests.clear()

    def test_sync_hybrid_schedule_and_all_6_system_endpoints(self) -> None:
        with SahasraClient(
            base_url=self.fixture.base_url,
            bearer_token="wave-e-py-sync",
            timeout=5.0,
        ) as client:
            probe = {
                "url": "https://shop.example/api/stock",
                "method": "GET",
                "headers": {"Accept": "application/json"},
                "match_json_path": "status",
                "match_contains": "available",
                "absent_contains": "sold_out",
                "respect_etag": True,
            }
            action = {
                "url": "https://shop.example/api/order",
                "method": "POST",
                "headers": {"Content-Type": "application/json"},
                "body": '{"sku":"DROP-01","qty":1}',
                "extract_checkout_url_json_path": "checkout_url",
                "extract_order_id_json_path": "order_id",
                "expected_status_min": 200,
                "expected_status_max": 299,
            }
            sched = client.create_schedule(
                {
                    "name": "py-hybrid-drop",
                    "enclave": "shop",
                    "url": "https://shop.example/item/drop-01",
                    "trigger": {"kind": "at", "run_at": "2026-12-03T10:00:00+08:00"},
                },
                execution_profile="hybrid_protocol",
                calibrate_server_clock=True,
                protocol_probe=probe,
                protocol_action=action,
            )
            self.assertEqual(sched["execution_profile"], "hybrid_protocol")
            self.assertEqual(sched["clock_offset_ms"], -12.5)
            self.assertEqual(sched["probe_rtt_ms"], 1.8)
            self.assertEqual(sched["trigger_dispatch_latency_ms"], 5.9)
            self.assertEqual(
                sched["checkout_url"],
                "https://shop.example/checkout/pay?order_id=ORD-42",
            )
            self.assertEqual(sched["order_id"], "ORD-42")
            self.assertTrue(sched["persisted"])
            last_sched_req = self.fixture.state.last_request()
            self.assertEqual(last_sched_req["body"]["execution_profile"], "hybrid_protocol")
            self.assertTrue(last_sched_req["body"]["calibrate_server_clock"])
            self.assertEqual(last_sched_req["body"]["protocol_probe"], probe)
            self.assertEqual(last_sched_req["body"]["protocol_action"], action)

            # 1. get_update_status
            status = client.get_update_status()
            self.assertEqual(status["current_version"], "1.0.1")
            self.assertEqual(status["state"], "staged")
            self.assertTrue(status["rollback_available"])

            # 2. check_update
            chk = client.check_update(
                channel="beta",
                manifest_url="https://releases.sahasra.dev/ota-manifest.json",
            )
            self.assertTrue(chk["update_available"])
            self.assertEqual(chk["channel"], "beta")
            self.assertEqual(chk["latest_version"], "1.0.2")

            # 3. stage_update
            stg = client.stage_update(
                version="1.0.2",
                artifact_url=chk["artifact_url"],
                sha256=chk["sha256"],
                signature_b64="ZWQyNTUxOS1zaWc=",
                manifest_url="https://releases.sahasra.dev/ota-manifest.json",
                public_key_b64="cHViLWtleQ==",
            )
            self.assertTrue(stg["staged"])
            self.assertTrue(stg["sha256_verified"])
            self.assertTrue(stg["signature_verified"])

            # 4. apply_update (defer, dry_run, force)
            app_def = client.apply_update(defer_while_busy=True)
            self.assertFalse(app_def["applied"])
            self.assertTrue(app_def["deferred"])

            app_dry = client.apply_update(dry_run=True)
            self.assertFalse(app_dry["applied"])
            self.assertTrue(app_dry["dry_run"])

            app_force = client.apply_update(defer_while_busy=True, force=True)
            self.assertTrue(app_force["applied"])
            self.assertFalse(app_force["deferred"])

            # 5. rollback_update
            rb = client.rollback_update()
            self.assertTrue(rb["rolled_back"])
            self.assertEqual(rb["restored_version"], "1.0.1")

            # 6. reload_config
            rel = client.reload_config(
                config_path="/tmp/config.toml",
                enclaves_dir="/tmp/enclaves",
            )
            self.assertTrue(rel["reloaded"])
            self.assertEqual(rel["config_path"], "/tmp/config.toml")
            self.assertEqual(rel["enclaves_dir"], "/tmp/enclaves")
            self.assertEqual(rel["enclaves_loaded"], 3)

            # Error propagation on bad digest
            with self.assertRaises(SahasraApiError) as err_ctx:
                client.stage_update(version="1.0.2", sha256="bad-sha")
            self.assertEqual(err_ctx.exception.http_status, 422)
            self.assertEqual(err_ctx.exception.code, "PROTOCOL_ERROR")
            self.assertEqual(err_ctx.exception.request_id, "req-ota-bad-sha")

            paths = [(r["method"], r["path"]) for r in self.fixture.state.requests]
            self.assertEqual(
                paths,
                [
                    ("POST", "/v1/schedules"),
                    ("GET", "/v1/system/update/status"),
                    ("POST", "/v1/system/update/check"),
                    ("POST", "/v1/system/update/stage"),
                    ("POST", "/v1/system/update/apply"),
                    ("POST", "/v1/system/update/apply"),
                    ("POST", "/v1/system/update/apply"),
                    ("POST", "/v1/system/update/rollback"),
                    ("POST", "/v1/system/reload"),
                    ("POST", "/v1/system/update/stage"),
                ],
            )

    async def test_async_hybrid_schedule_and_all_6_system_endpoints(self) -> None:
        async with AsyncSahasraClient(
            base_url=self.fixture.base_url,
            bearer_token="wave-e-py-async",
            timeout=5.0,
        ) as client:
            sched = await client.create_schedule(
                {
                    "name": "py-async-hybrid",
                    "url": "https://shop.example/item/drop-02",
                    "trigger": {"kind": "poll", "interval_ms": 1000},
                },
                execution_profile="hybrid_protocol",
                calibrate_server_clock=True,
                protocol_probe={"url": "https://shop.example/api/stock", "respect_etag": True},
                protocol_action={"url": "https://shop.example/api/order", "method": "POST"},
            )
            self.assertEqual(sched["execution_profile"], "hybrid_protocol")
            self.assertEqual(sched["order_id"], "ORD-42")
            self.assertTrue(sched["persisted"])

            status = await client.get_update_status()
            self.assertEqual(status["state"], "staged")

            chk = await client.check_update(channel="stable")
            self.assertTrue(chk["update_available"])

            stg = await client.stage_update(
                version="1.0.2",
                sha256="b" * 64,
                signature_b64="ZWQyNTUxOS1zaWc=",
                public_key_b64="cHViLWtleQ==",
            )
            self.assertTrue(stg["staged"])
            self.assertTrue(stg["signature_verified"])

            app_def = await client.apply_update(defer_while_busy=True)
            self.assertTrue(app_def["deferred"])

            app_ok = await client.apply_update(force=True)
            self.assertTrue(app_ok["applied"])

            rb = await client.rollback_update()
            self.assertTrue(rb["rolled_back"])

            rel = await client.reload_config(config_path="/etc/sahasra/sahasra.toml")
            self.assertTrue(rel["reloaded"])
            self.assertEqual(rel["config_path"], "/etc/sahasra/sahasra.toml")

            paths = [(r["method"], r["path"]) for r in self.fixture.state.requests]
            self.assertEqual(
                paths,
                [
                    ("POST", "/v1/schedules"),
                    ("GET", "/v1/system/update/status"),
                    ("POST", "/v1/system/update/check"),
                    ("POST", "/v1/system/update/stage"),
                    ("POST", "/v1/system/update/apply"),
                    ("POST", "/v1/system/update/apply"),
                    ("POST", "/v1/system/update/rollback"),
                    ("POST", "/v1/system/reload"),
                ],
            )


class TestWaveFScriptEngineAndAutoOtaSyncAsync(unittest.IsolatedAsyncioTestCase):
    """Tests Wave F script registry CRUD, zero-browser script execution, Auto-OTA policy,
    hot-upgrade recovery report, scripts_loaded hot-reload, and script_pipeline schedules."""

    fixture: _LocalHTTPServerFixture

    @classmethod
    def setUpClass(cls) -> None:
        cls.fixture = _LocalHTTPServerFixture().start()

    @classmethod
    def tearDownClass(cls) -> None:
        cls.fixture.close()

    def setUp(self) -> None:
        self.fixture.state.requests.clear()

    def test_sync_scripts_auto_ota_policy_and_script_schedule(self) -> None:
        pipeline = {
            "name": "order-pipeline",
            "steps": [
                {
                    "id": "fetch_session",
                    "method": "GET",
                    "url": "https://shop.example/api/session",
                    "extract": {"csrf_token": "data.csrf_token"},
                    "extract_headers": {"req_id": "x-request-id"},
                },
                {
                    "id": "create_order",
                    "method": "POST",
                    "url": "https://shop.example/api/orders",
                    "body": '{"sku":"{{sku}}"}',
                    "extract": {"order_id": "data.order_id", "checkout_url": "data.checkout_url"},
                },
            ],
            "handoff_action": "handoff_payment",
        }
        expected_normalized_pipeline = {
            "name": "order-pipeline",
            "steps": [
                {
                    "name": "fetch_session",
                    "method": "GET",
                    "url": "https://shop.example/api/session",
                    "extract": {"csrf_token": "data.csrf_token"},
                    "extract_header": {"req_id": "x-request-id"},
                },
                {
                    "name": "create_order",
                    "method": "POST",
                    "url": "https://shop.example/api/orders",
                    "body": '{"sku":"{{sku}}"}',
                    "extract": {"order_id": "data.order_id", "checkout_url": "data.checkout_url"},
                },
            ],
            "handoff_action": "handoff_payment",
        }
        with SahasraClient(
            base_url=self.fixture.base_url,
            bearer_token="wave-f-py-sync",
            timeout=5.0,
        ) as client:
            # 1. list_scripts
            scripts = client.list_scripts()
            self.assertEqual(len(scripts), 2)
            self.assertEqual(scripts[0]["kind"], "protocol_pipeline")
            self.assertEqual(scripts[1]["kind"], "python")

            # 2. save_script (kwargs + mapping)
            saved = client.save_script(
                "shop/drop v1",
                kind="protocol_pipeline",
                description="Signed multi-step pipeline",
                pipeline=pipeline,
                tags=["shop", "zero-browser"],
            )
            self.assertEqual(saved["name"], "shop/drop v1")
            self.assertEqual(saved["kind"], "protocol_pipeline")
            self.assertEqual(saved["tags"], ["shop", "zero-browser"])
            self.assertEqual(
                self.fixture.state.last_request()["body"]["pipeline"],
                expected_normalized_pipeline,
            )

            saved_map = client.save_script(
                {"name": "watcher", "kind": "python", "content": "print('{}')"}
            )
            self.assertEqual(saved_map["name"], "watcher")

            with self.assertRaises(SahasraApiError) as bad_save:
                client.save_script("", kind="python")
            self.assertEqual(bad_save.exception.code, "INVALID_CONFIG")

            # 3. get_script (URL-encoded + 404 error)
            fetched = client.get_script("shop/drop v1")
            self.assertEqual(fetched["name"], "shop/drop v1")
            self.assertEqual(
                self.fixture.state.last_request()["raw_path"],
                "/v1/scripts/shop%2Fdrop%20v1",
            )

            with self.assertRaises(SahasraApiError) as missing_err:
                client.get_script("missing-script")
            self.assertEqual(missing_err.exception.http_status, 404)
            self.assertEqual(missing_err.exception.request_id, "req-script-404")

            # 4. delete_script (URL-encoded)
            deleted = client.delete_script("shop/drop v1")
            self.assertEqual(deleted, {"name": "shop/drop v1", "deleted": True})
            self.assertEqual(
                self.fixture.state.last_request()["raw_path"],
                "/v1/scripts/shop%2Fdrop%20v1",
            )

            # 5. run_script (zero-browser + browser handoff + 403 policy denied)
            zero_run = client.run_script(
                kind="protocol_pipeline",
                pipeline=pipeline,
                enclave="shop",
                vars={"sku": "DROP-77"},
                timeout_ms=5000,
                materialize_browser_on_handoff=False,
                notify_desktop=False,
            )
            self.assertTrue(zero_run["ok"])
            self.assertFalse(zero_run["browser_launched"])
            self.assertIsNone(zero_run["hand_id"])
            self.assertEqual(zero_run["handoff_action"], "done")
            self.assertEqual(zero_run["extracted_vars"]["sku"], "DROP-77")
            self.assertEqual(len(zero_run["steps"]), 2)
            self.assertEqual(
                self.fixture.state.last_request()["body"]["pipeline"],
                expected_normalized_pipeline,
            )

            handoff_run = client.run_script(
                {
                    "script_name": "multi-step-order-pipeline",
                    "enclave": "shop",
                    "source_hand_id": "h1",
                    "materialize_browser_on_handoff": True,
                    "notify_desktop": True,
                }
            )
            self.assertTrue(handoff_run["browser_launched"])
            self.assertEqual(handoff_run["handoff_action"], "handoff_payment")
            self.assertEqual(handoff_run["hand_id"], "h-script-pay-1")
            self.assertEqual(handoff_run["takeover_token"], "tok-script-pay-1")

            with self.assertRaises(SahasraApiError) as denied_err:
                client.run_script(script_name="blocked-script", enclave="strict")
            self.assertEqual(denied_err.exception.http_status, 403)
            self.assertEqual(denied_err.exception.code, "POLICY_DENIED")

            # 6. get_update_policy & set_update_policy
            pol = client.get_update_policy()
            self.assertTrue(pol["enabled"])
            self.assertTrue(pol["require_ed25519_signature"])

            updated_pol = client.set_update_policy(
                enabled=True,
                check_interval_secs=900,
                auto_stage=True,
                auto_apply_when_idle=True,
                channel="beta",
                manifest_url="https://releases.sahasra.dev/beta/ota-manifest.json",
                require_ed25519_signature=True,
            )
            self.assertEqual(updated_pol["check_interval_secs"], 900)
            self.assertEqual(updated_pol["channel"], "beta")
            self.assertEqual(
                updated_pol["manifest_url"],
                "https://releases.sahasra.dev/beta/ota-manifest.json",
            )

            cleared_pol = client.set_update_policy(updated_pol, manifest_url=None)
            self.assertIsNone(cleared_pol["manifest_url"])

            # 7. last_recovery on get_update_status & scripts_loaded on reload_config
            status = client.get_update_status()
            self.assertTrue(status["last_recovery"]["recovered"])
            self.assertEqual(status["last_recovery"]["hands_restored"], 2)
            self.assertEqual(status["last_recovery"]["schedules_restored"], 1)

            reloaded = client.reload_config()
            self.assertEqual(reloaded["scripts_loaded"], 5)

            # 8. create_schedule with script_pipeline profile
            sched = client.create_schedule(
                {
                    "name": "py-script-drop",
                    "enclave": "shop",
                    "url": "https://shop.example/drop",
                    "trigger": {"kind": "poll", "interval_ms": 1000},
                },
                execution_profile="script_pipeline",
                script_name="multi-step-order-pipeline",
                script_pipeline=pipeline,
                script_vars={"sku": "DROP-77"},
            )
            self.assertEqual(sched["execution_profile"], "script_pipeline")
            self.assertEqual(sched["script_name"], "multi-step-order-pipeline")
            last_body = self.fixture.state.last_request()["body"]
            self.assertEqual(last_body["script_vars"], {"sku": "DROP-77"})
            self.assertEqual(
                last_body["script_pipeline"], expected_normalized_pipeline
            )

            # Verify Issue #45 TypedDict schemas for ProtocolPipelineStep & PipelineStepTelemetry
            from sahasra_sdk.types import PipelineStepTelemetry, ProtocolPipelineStep

            self.assertEqual(
                ProtocolPipelineStep.__required_keys__, frozenset({"name", "url"})
            )
            self.assertIn("extract_header", ProtocolPipelineStep.__optional_keys__)
            self.assertEqual(
                PipelineStepTelemetry.__required_keys__,
                frozenset({"name", "method", "url", "latency_ms"}),
            )
            self.assertEqual(
                PipelineStepTelemetry.__optional_keys__,
                frozenset({"status_code", "extracted_keys", "error"}),
            )

    async def test_async_scripts_auto_ota_policy_and_script_schedule(self) -> None:
        async with AsyncSahasraClient(
            base_url=self.fixture.base_url,
            bearer_token="wave-f-py-async",
            timeout=5.0,
        ) as client:
            scripts = await client.list_scripts()
            self.assertEqual(len(scripts), 2)

            saved = await client.save_script(
                "async-watcher",
                kind="python",
                content="print('{\"action\":\"done\"}')",
                tags=["async"],
            )
            self.assertEqual(saved["name"], "async-watcher")

            got = await client.get_script("async-watcher")
            self.assertEqual(got["name"], "async-watcher")

            res = await client.run_script(
                script_name="async-watcher",
                enclave="shop",
                vars={"sku": "ASYNC-1"},
                materialize_browser_on_handoff=False,
            )
            self.assertTrue(res["ok"])
            self.assertFalse(res["browser_launched"])
            self.assertEqual(res["extracted_vars"]["sku"], "ASYNC-1")

            deleted = await client.delete_script("async-watcher")
            self.assertEqual(deleted, {"name": "async-watcher", "deleted": True})

            pol = await client.get_update_policy()
            self.assertTrue(pol["enabled"])

            pol2 = await client.set_update_policy(
                {
                    "enabled": False,
                    "check_interval_secs": 7200,
                    "auto_stage": False,
                    "auto_apply_when_idle": False,
                    "channel": "stable",
                    "manifest_url": None,
                    "require_ed25519_signature": True,
                }
            )
            self.assertFalse(pol2["enabled"])
            self.assertEqual(pol2["check_interval_secs"], 7200)

            sched = await client.create_schedule(
                {
                    "name": "py-async-script-sched",
                    "url": "https://shop.example/drop",
                    "trigger": {"kind": "poll", "interval_ms": 1000},
                },
                execution_profile="script_pipeline",
                script_name="multi-step-order-pipeline",
                script_vars={"sku": "ASYNC-1"},
            )
            self.assertEqual(sched["execution_profile"], "script_pipeline")
            self.assertEqual(sched["script_name"], "multi-step-order-pipeline")


class TestWaveGScriptRecorderSyncAsync(unittest.IsolatedAsyncioTestCase):
    """Tests Wave G Zero-Browser Script Recorder DTOs and sync/async client endpoints."""

    fixture: _LocalHTTPServerFixture

    @classmethod
    def setUpClass(cls) -> None:
        cls.fixture = _LocalHTTPServerFixture().start()

    @classmethod
    def tearDownClass(cls) -> None:
        cls.fixture.close()

    def setUp(self) -> None:
        self.fixture.state.requests.clear()

    def test_recorder_dataclasses_roundtrip(self) -> None:
        start_req = StartScriptRecordingRequest(
            include_hosts=["shop.example"],
            ignore_static_assets=True,
            max_entries=100,
        )
        self.assertEqual(
            StartScriptRecordingRequest.from_dict(start_req.to_dict()),
            start_req,
        )

        exch = CapturedHttpExchangeSummary(
            seq=1,
            method="GET",
            url="https://shop.example/api/session",
            status=200,
            content_type="application/json",
            resource_type="fetch",
            duration_ms=11,
            captured_at=NOW_ISO,
        )
        self.assertEqual(
            CapturedHttpExchangeSummary.from_dict(exch.to_dict()),
            exch,
        )

        status = ScriptRecordingStatus(
            hand_id="h1",
            recording=True,
            started_at=NOW_ISO,
            captured_count=1,
            ignored_static_count=4,
            include_hosts=["shop.example"],
            ignore_static_assets=True,
            max_entries=100,
            captured_requests=[exch],
        )
        self.assertEqual(ScriptRecordingStatus.from_dict(status.to_dict()), status)

        stop_req = StopScriptRecordingRequest(
            script_name="checkout-flow",
            description="Auto-wired flow",
            save_script=True,
            save_cookies_to_vault=True,
            vault_session_key="shop_cookies",
            min_status=200,
            max_status=299,
        )
        self.assertEqual(
            StopScriptRecordingRequest.from_dict(stop_req.to_dict()),
            stop_req,
        )

        stop_resp = StopScriptRecordingResponse(
            hand_id="h1",
            enclave="shop",
            captured_count=2,
            synthesized_steps=2,
            extracted_variables=["csrf_token", "order_id"],
            cookies_captured=3,
            cookies_saved_to_vault=True,
            vault_session_key="shop_cookies",
            saved_script_name="checkout-flow",
            pipeline={"name": "checkout-flow", "steps": []},
            pipeline_toml='name = "checkout-flow"\n',
            warnings=["Filtered static assets"],
        )
        self.assertEqual(
            StopScriptRecordingResponse.from_dict(stop_resp.to_dict()),
            stop_resp,
        )

    def test_sync_script_recorder_lifecycle_and_errors(self) -> None:
        with SahasraClient(
            base_url=self.fixture.base_url,
            bearer_token="wave-g-py-sync",
            timeout=5.0,
        ) as client:
            # 1. start_script_recording (defaults + custom kwargs + DTO + URL encoding)
            st_default = client.start_script_recording("h1")
            self.assertIsInstance(st_default, ScriptRecordingStatus)
            self.assertEqual(st_default.hand_id, "h1")
            self.assertTrue(st_default.recording)
            self.assertTrue(st_default.ignore_static_assets)
            self.assertEqual(st_default.max_entries, 200)
            self.assertEqual(self.fixture.state.last_request()["body"], {})

            st_custom = client.start_script_recording(
                "hand/rec 1",
                include_hosts=["shop.example", "api.shop.example"],
                ignore_static_assets=False,
                max_entries=150,
            )
            self.assertEqual(st_custom.hand_id, "hand/rec 1")
            self.assertEqual(
                st_custom.include_hosts, ["shop.example", "api.shop.example"]
            )
            self.assertFalse(st_custom.ignore_static_assets)
            self.assertEqual(st_custom.max_entries, 150)
            self.assertEqual(
                self.fixture.state.last_request()["raw_path"],
                "/v1/hands/hand%2Frec%201/record/start",
            )

            st_dto = client.start_script_recording(
                "h1",
                StartScriptRecordingRequest(
                    include_hosts=["shop.example"], max_entries=50
                ),
            )
            self.assertEqual(st_dto.max_entries, 50)

            # 2. get_script_recording_status
            live = client.get_script_recording_status("hand/rec 1")
            self.assertIsInstance(live, ScriptRecordingStatus)
            self.assertEqual(live.hand_id, "hand/rec 1")
            self.assertTrue(live.recording)
            self.assertEqual(live.captured_count, 2)
            self.assertEqual(live.ignored_static_count, 9)
            self.assertEqual(len(live.captured_requests), 2)
            self.assertIsInstance(
                live.captured_requests[0], CapturedHttpExchangeSummary
            )
            self.assertEqual(live.captured_requests[0].method, "GET")
            self.assertEqual(live.captured_requests[1].status, 201)
            self.assertEqual(
                self.fixture.state.last_request()["raw_path"],
                "/v1/hands/hand%2Frec%201/record/status",
            )

            # 3. stop_script_recording (defaults + full kwargs + DTO)
            stop_default = client.stop_script_recording("h1")
            self.assertIsInstance(stop_default, StopScriptRecordingResponse)
            self.assertEqual(stop_default.hand_id, "h1")
            self.assertIsNone(stop_default.saved_script_name)
            self.assertTrue(stop_default.cookies_saved_to_vault)

            stop_full = client.stop_script_recording(
                "hand/rec 1",
                script_name="recorded-checkout",
                description="Auto-recorded drop flow",
                save_script=True,
                save_cookies_to_vault=True,
                vault_session_key="shop_session_cookies",
                min_status=200,
                max_status=299,
            )
            self.assertIsInstance(stop_full, StopScriptRecordingResponse)
            self.assertEqual(stop_full.enclave, "shop")
            self.assertEqual(stop_full.synthesized_steps, 2)
            self.assertEqual(
                stop_full.extracted_variables,
                ["csrf_token", "order_id", "checkout_url"],
            )
            self.assertEqual(stop_full.cookies_captured, 3)
            self.assertTrue(stop_full.cookies_saved_to_vault)
            self.assertEqual(stop_full.vault_session_key, "shop_session_cookies")
            self.assertEqual(stop_full.saved_script_name, "recorded-checkout")
            self.assertIn("recorded-checkout", stop_full.pipeline_toml)
            self.assertEqual(len(stop_full.pipeline["steps"]), 2)
            self.assertEqual(
                self.fixture.state.last_request()["body"],
                {
                    "script_name": "recorded-checkout",
                    "description": "Auto-recorded drop flow",
                    "save_script": True,
                    "save_cookies_to_vault": True,
                    "vault_session_key": "shop_session_cookies",
                    "min_status": 200,
                    "max_status": 299,
                },
            )

            stop_dto = client.stop_script_recording(
                "h1",
                StopScriptRecordingRequest(
                    script_name="dto-flow",
                    save_script=True,
                    save_cookies_to_vault=False,
                ),
            )
            self.assertEqual(stop_dto.saved_script_name, "dto-flow")
            self.assertFalse(stop_dto.cookies_saved_to_vault)

            # 4. Error propagation & client-side validation
            with self.assertRaises(SahasraApiError) as err_404:
                client.get_script_recording_status("missing-hand")
            self.assertEqual(err_404.exception.http_status, 404)
            self.assertEqual(err_404.exception.code, "HAND_NOT_FOUND")
            self.assertEqual(err_404.exception.request_id, "req-rec-404")

            with self.assertRaises(SahasraApiError) as err_409:
                client.stop_script_recording("not-recording")
            self.assertEqual(err_409.exception.http_status, 409)
            self.assertEqual(err_409.exception.code, "INVALID_STATE_TRANSITION")
            self.assertEqual(err_409.exception.request_id, "req-rec-409")

            with self.assertRaises(SahasraApiError) as err_empty:
                client.start_script_recording("")
            self.assertEqual(err_empty.exception.code, "INVALID_CONFIG")

    async def test_async_script_recorder_lifecycle_and_errors(self) -> None:
        async with AsyncSahasraClient(
            base_url=self.fixture.base_url,
            bearer_token="wave-g-py-async",
            timeout=5.0,
        ) as client:
            started = await client.start_script_recording(
                "h1",
                include_hosts=["shop.example"],
                ignore_static_assets=True,
                max_entries=120,
            )
            self.assertIsInstance(started, ScriptRecordingStatus)
            self.assertTrue(started.recording)
            self.assertEqual(started.max_entries, 120)

            status = await client.get_script_recording_status("h1")
            self.assertIsInstance(status, ScriptRecordingStatus)
            self.assertEqual(status.captured_count, 2)
            self.assertEqual(len(status.captured_requests), 2)

            stopped = await client.stop_script_recording(
                "h1",
                script_name="async-recorded-flow",
                save_script=True,
                save_cookies_to_vault=True,
                vault_session_key="async_vault_key",
                min_status=200,
                max_status=399,
            )
            self.assertIsInstance(stopped, StopScriptRecordingResponse)
            self.assertEqual(stopped.saved_script_name, "async-recorded-flow")
            self.assertEqual(stopped.vault_session_key, "async_vault_key")
            self.assertEqual(stopped.synthesized_steps, 2)

            with self.assertRaises(SahasraApiError) as err_409:
                await client.stop_script_recording("not-recording")
            self.assertEqual(err_409.exception.http_status, 409)
            self.assertEqual(err_409.exception.code, "INVALID_STATE_TRANSITION")


class TestHealthDriverAndActEvalResults(unittest.TestCase):
    """Covers optional HealthResponse.driver and ActResponse.eval_results fields."""

    def test_health_response_driver_roundtrip_and_default(self) -> None:
        base = {
            "status": "ok",
            "version": "1.3.0",
            "pid": 4242,
            "uptime_secs": 30,
            "edition": "community",
            "active_hands": 0,
            "total_rss_mb": 12,
            "max_ram_mb": 2048,
            "socket_path": "/tmp/sahasrad.sock",
        }
        omitted = HealthResponse.from_dict(base)
        self.assertIsNone(omitted.driver)
        self.assertNotIn("driver", omitted.to_dict())

        simulated = HealthResponse.from_dict({**base, "driver": "simulated"})
        self.assertEqual(simulated.driver, "simulated")
        self.assertEqual(simulated.to_dict()["driver"], "simulated")

        chromium = HealthResponse.from_dict({**base, "driver": "chromium"})
        self.assertEqual(chromium.driver, "chromium")
        self.assertEqual(chromium.to_dict()["driver"], "chromium")

    def test_act_response_eval_results_roundtrip_and_default(self) -> None:
        base = {
            "hand_id": "h1",
            "applied": 2,
            "url": "https://example.com",
            "snapshot_rev": 3,
        }
        omitted = ActResponse.from_dict(base)
        self.assertEqual(omitted.eval_results, [])
        self.assertNotIn("eval_results", omitted.to_dict())

        populated = ActResponse.from_dict(
            {**base, "eval_results": ["Example Domain", 42, {"ok": True}]}
        )
        self.assertEqual(populated.eval_results, ["Example Domain", 42, {"ok": True}])
        self.assertEqual(
            populated.to_dict()["eval_results"],
            ["Example Domain", 42, {"ok": True}],
        )


class TestWaveLDevToolsAndRichActionsSyncAsync(unittest.IsolatedAsyncioTestCase):
    """Covers Wave L DevTools routes, scoped snapshots, and 6 new ActKind variants."""

    fixture: _LocalHTTPServerFixture

    @classmethod
    def setUpClass(cls) -> None:
        cls.fixture = _LocalHTTPServerFixture().start()

    @classmethod
    def tearDownClass(cls) -> None:
        cls.fixture.close()

    def setUp(self) -> None:
        self.fixture.state.requests.clear()

    async def test_browser_dialog_sync_and_async(self) -> None:
        with SahasraClient(base_url=self.fixture.base_url) as client:
            pending = client.browser_dialog("h1").pending
            self.assertIsNotNone(pending)
            self.assertEqual(pending.default_prompt, "Guest")
            self.assertNotIn("Guest", repr(pending))
            resolution = client.resolve_browser_dialog("h1", pending.id, "accept", text="")
            self.assertEqual(resolution.action, "accept")
            req = self.fixture.state.last_request()
            self.assertEqual(req["path"], "/v1/hands/h1/dialog")
            self.assertEqual(req["body"], {"dialog_id": "dlg1", "action": "accept", "text": ""})

        async with AsyncSahasraClient(base_url=self.fixture.base_url) as client:
            status = await client.browser_dialog("h1")
            self.assertEqual(status.pending.kind, "prompt")
            result = await client.resolve_browser_dialog("h1", status.pending.id, "dismiss")
            self.assertEqual(result.action, "dismiss")
            self.assertEqual(self.fixture.state.last_request()["body"], {"dialog_id": "dlg1", "action": "dismiss"})

    def test_wave_l_dtos_and_action_builders_roundtrip(self) -> None:
        snap_req = SnapshotRequest(
            mode="full",
            include_text=True,
            selector="#main",
        )
        self.assertEqual(
            snap_req.to_dict(),
            {"mode": "full", "include_text": True, "selector": "#main"},
        )
        self.assertEqual(SnapshotRequest.from_dict(snap_req.to_dict()), snap_req)

        # All 6 new ergonomic action builders
        self.assertEqual(act_hover("@h1:e2"), {"kind": "hover", "handle": "@h1:e2"})
        self.assertEqual(
            act_select("@h1:e3", "pro"),
            {"kind": "select", "handle": "@h1:e3", "value": "pro"},
        )
        self.assertEqual(
            act_scroll(delta_y=400),
            {"kind": "scroll", "delta_y": 400},
        )
        self.assertEqual(
            act_scroll("@h1:e4", 10, -250),
            {"kind": "scroll", "handle": "@h1:e4", "delta_x": 10, "delta_y": -250},
        )
        self.assertEqual(
            act_wait_for_text("Saved", absent=False, timeout_ms=4000),
            {
                "kind": "wait_for_text",
                "text": "Saved",
                "absent": False,
                "timeout_ms": 4000,
            },
        )
        self.assertEqual(
            act_wait_for_url("/dashboard", timeout_ms=5000),
            {"kind": "wait_for_url", "pattern": "/dashboard", "timeout_ms": 5000},
        )
        self.assertEqual(
            act_wait_for_selector('[data-ready="true"]', timeout_ms=3000),
            {
                "kind": "wait_for_selector",
                "selector": '[data-ready="true"]',
                "timeout_ms": 3000,
            },
        )

        self.assertEqual(
            act_wait_for_selector("#loading", 900, state="hidden"),
            {"kind": "wait_for_selector", "selector": "#loading", "timeout_ms": 900, "state": "hidden"},
        )
        with self.assertRaises(ValueError):
            act_wait_for_selector("#loading", state="gone")

        # Console / Network / Screenshot DTO roundtrips
        console_resp = ConsoleLogResponse.from_dict(
            {
                "hand_id": "h1",
                "entries": [
                    {
                        "level": "error",
                        "text": "boom",
                        "timestamp_ms": 100,
                        "url": "https://example.org/a.js",
                        "line": 12,
                    },
                    {"level": "info", "text": "ok", "timestamp_ms": 101},
                ],
                "total_captured": 2,
            }
        )
        self.assertEqual(len(console_resp.entries), 2)
        self.assertIsInstance(console_resp.entries[0], ConsoleEntry)
        self.assertEqual(console_resp.entries[0].line, 12)
        self.assertIsNone(console_resp.entries[1].url)
        self.assertEqual(ConsoleLogResponse.from_dict(console_resp.to_dict()), console_resp)

        net_resp = NetworkLogResponse.from_dict(
            {
                "hand_id": "h1",
                "entries": [
                    {
                        "request_id": "r1",
                        "method": "GET",
                        "url": "https://example.org/api",
                        "status": 503,
                        "mime_type": "application/json",
                        "resource_type": "fetch",
                        "duration_ms": 22,
                        "failed": True,
                        "error_text": "Service Unavailable",
                        "timestamp_ms": 200,
                    }
                ],
                "total_captured": 4,
            }
        )
        self.assertIsInstance(net_resp.entries[0], NetworkEntry)
        self.assertEqual(NetworkLogResponse.from_dict(net_resp.to_dict()), net_resp)

        shot_req = ScreenshotRequest(
            full_page=True, format="jpeg", quality=85, selector="#checkout"
        )
        self.assertEqual(
            shot_req.to_dict(),
            {
                "full_page": True,
                "format": "jpeg",
                "quality": 85,
                "selector": "#checkout",
            },
        )
        self.assertEqual(ScreenshotRequest.from_dict(shot_req.to_dict()), shot_req)

        shot_resp = ScreenshotResponse.from_dict(
            {
                "hand_id": "h1",
                "format": "png",
                "mime_type": "image/png",
                "width": 1280,
                "height": 720,
                "byte_len": 16,
                "data_b64": "bW9jay1pbWFnZS1ieXRlcw==",
            }
        )
        self.assertEqual(ScreenshotResponse.from_dict(shot_resp.to_dict()), shot_resp)

    def test_sync_wave_l_devtools_scoped_snapshot_and_rich_actions(self) -> None:
        with SahasraClient(
            base_url=self.fixture.base_url,
            bearer_token="wave-l-py-sync",
            timeout=5.0,
        ) as client:
            # 1. Scoped snapshot with include_text + selector
            snap = client.snapshot(
                "h1",
                mode="full",
                include_text=True,
                selector="#main",
            )
            self.assertIsInstance(snap, SnapshotResponse)
            self.assertEqual(
                self.fixture.state.last_request()["body"],
                {"mode": "full", "include_text": True, "selector": "#main"},
            )

            # 2. Rich actions in act() and batch()
            rich_actions = [
                act_hover("@h1:e2"),
                act_select("@h1:e3", "enterprise"),
                act_scroll("@h1:e4", delta_x=0, delta_y=420),
                act_wait_for_text("Order confirmed", absent=False, timeout_ms=5000),
                act_wait_for_url("/checkout/done", timeout_ms=6000),
                act_wait_for_selector('[data-ready="true"]', timeout_ms=3000),
            ]
            batch_res = client.batch("h1", rich_actions)
            self.assertEqual(batch_res.applied, 6)
            self.assertEqual(
                self.fixture.state.last_request()["body"],
                {"actions": rich_actions},
            )

            # 3. console_logs default + filtered query + URL encoding
            all_console = client.console_logs("h1")
            self.assertIsInstance(all_console, ConsoleLogResponse)
            self.assertEqual(all_console.total_captured, 2)
            self.assertEqual(len(all_console.entries), 2)
            self.assertEqual(self.fixture.state.last_request()["raw_path"], "/v1/hands/h1/console")

            filtered_console = client.console_logs(
                "hand/dev 1", level="error", limit=25, clear=True
            )
            self.assertEqual(filtered_console.hand_id, "hand/dev 1")
            self.assertEqual(len(filtered_console.entries), 1)
            self.assertEqual(filtered_console.entries[0].level, "error")
            req_c = self.fixture.state.last_request()
            self.assertEqual(req_c["path"], "/v1/hands/hand%2Fdev%201/console")
            self.assertEqual(
                req_c["query"],
                {"level": ["error"], "limit": ["25"], "clear": ["true"]},
            )

            # 4. network_logs default + filtered query
            all_net = client.network_logs("h1")
            self.assertIsInstance(all_net, NetworkLogResponse)
            self.assertEqual(all_net.total_captured, 9)
            self.assertEqual(len(all_net.entries), 2)
            self.assertEqual(all_net.entries[0].status, 500)
            self.assertIsNone(all_net.entries[1].status)

            filtered_net = client.network_logs(
                "hand/dev 1",
                status_min=400,
                url_contains="/api/",
                failed_only=True,
                limit=50,
                clear=False,
            )
            self.assertEqual(filtered_net.hand_id, "hand/dev 1")
            req_n = self.fixture.state.last_request()
            self.assertEqual(req_n["path"], "/v1/hands/hand%2Fdev%201/network")
            self.assertEqual(
                req_n["query"],
                {
                    "status_min": ["400"],
                    "url_contains": ["/api/"],
                    "failed_only": ["true"],
                    "limit": ["50"],
                    "clear": ["false"],
                },
            )

            # 5. capture_screenshot default, kwargs, DTO, and screenshot alias
            shot_default = client.capture_screenshot("h1")
            self.assertIsInstance(shot_default, ScreenshotResponse)
            self.assertEqual(shot_default.format, "png")
            self.assertEqual(shot_default.mime_type, "image/png")
            self.assertEqual(shot_default.width, 1280)
            self.assertEqual(shot_default.height, 720)
            self.assertEqual(self.fixture.state.last_request()["body"], {})

            shot_custom = client.screenshot(
                "hand/dev 1",
                full_page=True,
                format="jpeg",
                quality=82,
                selector="#summary",
            )
            self.assertEqual(shot_custom.hand_id, "hand/dev 1")
            self.assertEqual(shot_custom.format, "jpeg")
            self.assertEqual(shot_custom.mime_type, "image/jpeg")
            self.assertEqual(shot_custom.width, 640)
            self.assertEqual(shot_custom.height, 2400)
            req_s = self.fixture.state.last_request()
            self.assertEqual(req_s["path"], "/v1/hands/hand%2Fdev%201/screenshot")
            self.assertEqual(
                req_s["body"],
                {
                    "full_page": True,
                    "format": "jpeg",
                    "quality": 82,
                    "selector": "#summary",
                },
            )

            shot_dto = client.capture_screenshot(
                "h1",
                ScreenshotRequest(format="webp", quality=90),
            )
            self.assertEqual(shot_dto.format, "webp")
            self.assertEqual(shot_dto.mime_type, "image/webp")

            # 6. Error propagation and validation
            for method_call, expected_req_id in (
                (lambda: client.console_logs("missing-hand"), "req-wl-console-404"),
                (lambda: client.network_logs("missing-hand"), "req-wl-network-404"),
                (lambda: client.capture_screenshot("missing-hand"), "req-wl-shot-404"),
            ):
                with self.assertRaises(SahasraApiError) as err:
                    method_call()
                self.assertEqual(err.exception.http_status, 404)
                self.assertEqual(err.exception.code, "HAND_NOT_FOUND")
                self.assertEqual(err.exception.request_id, expected_req_id)

            for empty_call in (
                lambda: client.console_logs(""),
                lambda: client.network_logs(""),
                lambda: client.capture_screenshot(""),
            ):
                with self.assertRaises(SahasraApiError) as err_empty:
                    empty_call()
                self.assertEqual(err_empty.exception.code, "INVALID_CONFIG")

    async def test_async_wave_l_devtools_scoped_snapshot_and_rich_actions(self) -> None:
        async with AsyncSahasraClient(
            base_url=self.fixture.base_url,
            bearer_token="wave-l-py-async",
            timeout=5.0,
        ) as client:
            snap = await client.snapshot(
                "h1",
                mode="diff",
                since_rev=3,
                include_text=True,
                selector="#main",
            )
            self.assertEqual(snap.mode, "diff")
            self.assertEqual(
                self.fixture.state.last_request()["body"],
                {
                    "mode": "diff",
                    "since_rev": 3,
                    "include_text": True,
                    "selector": "#main",
                },
            )

            act_res = await client.act("h1", [act_hover("@h1:e1"), act_select("@h1:e2", "v1")])
            self.assertEqual(act_res.applied, 2)

            con = await client.console_logs("h1", level="error", limit=10, clear=True)
            self.assertIsInstance(con, ConsoleLogResponse)
            self.assertEqual(len(con.entries), 1)
            self.assertEqual(
                self.fixture.state.last_request()["query"],
                {"level": ["error"], "limit": ["10"], "clear": ["true"]},
            )

            net = await client.network_logs(
                "h1", status_min=500, failed_only=True, limit=5
            )
            self.assertIsInstance(net, NetworkLogResponse)
            self.assertEqual(net.total_captured, 9)
            self.assertEqual(
                self.fixture.state.last_request()["query"],
                {"status_min": ["500"], "failed_only": ["true"], "limit": ["5"]},
            )

            shot = await client.screenshot(
                "h1", full_page=True, format="png", selector="#app"
            )
            self.assertIsInstance(shot, ScreenshotResponse)
            self.assertEqual(shot.width, 640)
            self.assertEqual(shot.height, 2400)

            with self.assertRaises(SahasraApiError) as err_404:
                await client.capture_screenshot("missing-hand")
            self.assertEqual(err_404.exception.http_status, 404)
            self.assertEqual(err_404.exception.code, "HAND_NOT_FOUND")

    def test_wave_m_dto_roundtrips_and_upload_helper(self) -> None:
        snap_req = SnapshotRequest(
            mode="full",
            include_text=True,
            selector="#frame-host",
            include_iframes=True,
        )
        self.assertEqual(
            snap_req.to_dict(),
            {
                "mode": "full",
                "include_text": True,
                "selector": "#frame-host",
                "include_iframes": True,
            },
        )
        self.assertEqual(SnapshotRequest.from_dict(snap_req.to_dict()), snap_req)

        self.assertEqual(
            act_upload("@h1:e7", ["/tmp/a.pdf", "/tmp/b.png"]),
            {"kind": "upload", "handle": "@h1:e7", "files": ["/tmp/a.pdf", "/tmp/b.png"]},
        )
        self.assertEqual(
            act_upload("@h1:e7", "/tmp/single.pdf"),
            {"kind": "upload", "handle": "@h1:e7", "files": ["/tmp/single.pdf"]},
        )

        pdf_req = PdfExportRequest(
            landscape=True,
            print_background=False,
            scale=1.25,
            page_ranges="1-3",
            prefer_css_page_size=True,
        )
        self.assertEqual(
            pdf_req.to_dict(),
            {
                "landscape": True,
                "print_background": False,
                "scale": 1.25,
                "page_ranges": "1-3",
                "prefer_css_page_size": True,
            },
        )
        self.assertEqual(PdfExportRequest.from_dict(pdf_req.to_dict()), pdf_req)

        pdf_resp = PdfExportResponse.from_dict(
            {
                "hand_id": "h1",
                "mime_type": "application/pdf",
                "byte_len": 26,
                "data_b64": "JVBERi0xLjQ=",
            }
        )
        self.assertEqual(PdfExportResponse.from_dict(pdf_resp.to_dict()), pdf_resp)

    def test_sync_wave_m_iframe_snapshot_upload_and_capture_pdf(self) -> None:
        import base64

        with SahasraClient(
            base_url=self.fixture.base_url,
            bearer_token="wave-m-py-sync",
            timeout=5.0,
        ) as client:
            snap = client.snapshot(
                "h1",
                mode="full",
                include_iframes=True,
                selector="#host",
            )
            self.assertEqual(snap.hand_id, "h1")
            self.assertEqual(
                self.fixture.state.last_request()["body"],
                {"mode": "full", "selector": "#host", "include_iframes": True},
            )

            upload_step = act_upload("@h1:e7", ["/tmp/invoice.pdf", "/tmp/receipt.png"])
            act_res = client.act("h1", [upload_step])
            self.assertEqual(act_res.applied, 1)
            self.assertEqual(
                self.fixture.state.last_request()["body"],
                {"actions": [upload_step]},
            )

            pdf_default = client.capture_pdf("h1")
            self.assertIsInstance(pdf_default, PdfExportResponse)
            self.assertEqual(pdf_default.hand_id, "h1")
            self.assertEqual(pdf_default.mime_type, "application/pdf")
            self.assertIn(b"PORTRAIT", base64.b64decode(pdf_default.data_b64))
            self.assertEqual(self.fixture.state.last_request()["body"], {})

            pdf_custom = client.pdf(
                "hand/dev 1",
                landscape=True,
                print_background=False,
                scale=0.8,
                page_ranges="1-2",
                prefer_css_page_size=True,
            )
            self.assertEqual(pdf_custom.hand_id, "hand/dev 1")
            self.assertIn(b"LANDSCAPE", base64.b64decode(pdf_custom.data_b64))
            self.assertEqual(
                self.fixture.state.last_request()["path"],
                "/v1/hands/hand%2Fdev%201/pdf",
            )
            self.assertEqual(
                self.fixture.state.last_request()["body"],
                {
                    "landscape": True,
                    "print_background": False,
                    "scale": 0.8,
                    "page_ranges": "1-2",
                    "prefer_css_page_size": True,
                },
            )

            pdf_dto = client.capture_pdf("h1", PdfExportRequest(scale=1.5))
            self.assertEqual(pdf_dto.hand_id, "h1")
            self.assertEqual(self.fixture.state.last_request()["body"], {"scale": 1.5})

            with self.assertRaises(SahasraApiError) as err_404:
                client.capture_pdf("missing-hand")
            self.assertEqual(err_404.exception.http_status, 404)
            self.assertEqual(err_404.exception.code, "HAND_NOT_FOUND")
            self.assertEqual(err_404.exception.request_id, "req-wm-pdf-404")

            with self.assertRaises(SahasraApiError) as err_empty:
                client.capture_pdf("")
            self.assertEqual(err_empty.exception.code, "INVALID_CONFIG")

    async def test_async_wave_m_iframe_snapshot_upload_and_capture_pdf(self) -> None:
        import base64

        async with AsyncSahasraClient(
            base_url=self.fixture.base_url,
            bearer_token="wave-m-py-async",
            timeout=5.0,
        ) as client:
            snap = await client.snapshot("h1", include_iframes=True)
            self.assertEqual(snap.hand_id, "h1")
            self.assertEqual(
                self.fixture.state.last_request()["body"],
                {"mode": "full", "include_iframes": True},
            )

            act_res = await client.act("h1", [act_upload("@h1:e3", "/tmp/report.pdf")])
            self.assertEqual(act_res.applied, 1)
            self.assertEqual(
                self.fixture.state.last_request()["body"],
                {
                    "actions": [
                        {
                            "kind": "upload",
                            "handle": "@h1:e3",
                            "files": ["/tmp/report.pdf"],
                        }
                    ]
                },
            )

            pdf_resp = await client.capture_pdf(
                "h1",
                PdfExportRequest(landscape=True, print_background=False, scale=1.1),
            )
            self.assertIsInstance(pdf_resp, PdfExportResponse)
            self.assertEqual(pdf_resp.mime_type, "application/pdf")
            self.assertIn(b"LANDSCAPE", base64.b64decode(pdf_resp.data_b64))
            self.assertEqual(
                self.fixture.state.last_request()["body"],
                {"landscape": True, "print_background": False, "scale": 1.1},
            )

            pdf_alias = await client.pdf("h1", page_ranges="1")
            self.assertEqual(pdf_alias.hand_id, "h1")
            self.assertEqual(
                self.fixture.state.last_request()["body"],
                {"page_ranges": "1"},
            )

            with self.assertRaises(SahasraApiError) as err_404:
                await client.capture_pdf("missing-hand")
            self.assertEqual(err_404.exception.http_status, 404)
            self.assertEqual(err_404.exception.code, "HAND_NOT_FOUND")

            with self.assertRaises(SahasraApiError) as err_empty:
                await client.capture_pdf("")
            self.assertEqual(err_empty.exception.code, "INVALID_CONFIG")


if __name__ == "__main__":
    unittest.main()
