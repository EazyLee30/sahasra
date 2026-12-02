"""Synchronous client for the Sahasra Control Plane (`sahasrad`) `/v1` API."""

from __future__ import annotations

from collections.abc import Iterator, Mapping, Sequence
from typing import Any, Optional, Union

from .errors import SahasraApiError
from .transport import (
    SyncTransport,
    TransportConfig,
    encode_path_segment,
    resolve_transport_config,
)
from .types import (
    ActRequest,
    ActResponse,
    AuditRecord,
    CreateHandRequest,
    CreateMultiCursorGroupRequest,
    DaemonEvent,
    DagApproveRequest,
    DagNodeSpec,
    DagRunRequest,
    DagRunSummary,
    EnclaveConfig,
    EnclaveProxyStatus,
    HandSummary,
    HealthResponse,
    HibernateRequest,
    HibernateResponse,
    HumanInputRequest,
    HumanInputResponse,
    LicenseStatusResponse,
    MigrateRequest,
    MigrationReport,
    MultiCursorBroadcastRequest,
    MultiCursorBroadcastSummary,
    MultiCursorFollowerSpec,
    MultiCursorGroupInfo,
    NavigateRequest,
    NavigateResponse,
    RamGovernorEnforceRequest,
    RamGovernorEnforceResponse,
    RamGovernorStatus,
    ResumeRequest,
    ResumeResponse,
    ScreencastWireFrame,
    ShutdownRequest,
    ShutdownResponse,
    SnapshotRequest,
    SnapshotResponse,
    SwarmRunRequest,
    SwarmRunStatus,
    SwarmTaskSpec,
    TakeoverRequest,
    TakeoverResponse,
)
from .ws import subscribe_events as _ws_subscribe_events
from .ws import subscribe_screencast as _ws_subscribe_screencast


def _serialize_item(value: Any) -> Any:
    to_dict = getattr(value, "to_dict", None)
    if callable(to_dict):
        return to_dict()
    if isinstance(value, Mapping):
        return dict(value)
    return value


def _expect_mapping(data: Any, endpoint: str) -> Mapping[str, Any]:
    if isinstance(data, Mapping):
        return data
    raise SahasraApiError(
        "PROTOCOL_ERROR",
        f"Expected JSON object payload from {endpoint}",
        http_status=502,
        details=data,
    )


def _unwrap_collection(data: Any, wrapped_key: str, endpoint: str) -> list[Any]:
    if isinstance(data, list):
        return data
    if isinstance(data, Mapping) and isinstance(data.get(wrapped_key), list):
        return list(data[wrapped_key])
    raise SahasraApiError(
        "PROTOCOL_ERROR",
        f"Expected array or {{ {wrapped_key!r}: [...] }} payload from {endpoint}",
        http_status=502,
        details=data,
    )


def _build_act_payload(
    actions: Union[ActRequest, Mapping[str, Any], Sequence[Mapping[str, Any]]],
) -> dict[str, Any]:
    if isinstance(actions, ActRequest):
        return actions.to_dict()
    if isinstance(actions, Mapping):
        if "actions" in actions:
            return dict(actions)
        return {"actions": [dict(actions)]}
    return {"actions": [_serialize_item(step) for step in actions]}


def _build_create_multicursor_payload(
    leader: Union[str, CreateMultiCursorGroupRequest, Mapping[str, Any]],
    followers: Optional[Sequence[Union[str, MultiCursorFollowerSpec, Mapping[str, Any]]]],
    *,
    group_id: Optional[str],
    jitter_min_ms: int,
    jitter_max_ms: int,
) -> dict[str, Any]:
    if isinstance(leader, CreateMultiCursorGroupRequest):
        return leader.to_dict()
    if isinstance(leader, Mapping):
        return dict(leader)

    normalized_followers: list[dict[str, Any]] = []
    if followers is not None:
        for follower in followers:
            if isinstance(follower, str):
                normalized_followers.append({"hand_id": follower})
            elif isinstance(follower, MultiCursorFollowerSpec):
                normalized_followers.append(follower.to_dict())
            elif isinstance(follower, Mapping):
                normalized_followers.append(dict(follower))
            else:
                raise SahasraApiError(
                    "INVALID_CONFIG",
                    f"Unsupported multicursor follower specification: {follower!r}",
                    http_status=0,
                )

    payload: dict[str, Any] = {
        "leader": leader,
        "followers": normalized_followers,
        "jitter_min_ms": jitter_min_ms,
        "jitter_max_ms": jitter_max_ms,
    }
    if group_id is not None:
        payload["group_id"] = group_id
    return payload


def _build_broadcast_multicursor_payload(
    action: Union[MultiCursorBroadcastRequest, Mapping[str, Any]],
    *,
    extra_vars: Optional[Mapping[str, str]],
    extra_secrets: Optional[Mapping[str, str]],
) -> dict[str, Any]:
    if isinstance(action, MultiCursorBroadcastRequest):
        return action.to_dict()
    if (
        isinstance(action, Mapping)
        and "action" in action
        and extra_vars is None
        and extra_secrets is None
    ):
        return dict(action)

    payload: dict[str, Any] = {"action": _serialize_item(action)}
    if extra_vars is not None:
        payload["extra_vars"] = dict(extra_vars)
    if extra_secrets is not None:
        payload["extra_secrets"] = dict(extra_secrets)
    return payload


def _build_start_proxy_payload(
    *,
    port: int,
    upstream_endpoint: Optional[str],
    upstream_username: Optional[str],
    upstream_password: Optional[str],
    routing_mode: Optional[str],
    upstream_healthy: Optional[bool],
    deny_domains: Optional[Sequence[str]],
    allow_domains: Optional[Sequence[str]],
) -> dict[str, Any]:
    payload: dict[str, Any] = {"port": port}
    if upstream_endpoint is not None:
        payload["upstream_endpoint"] = upstream_endpoint
    if upstream_username is not None:
        payload["upstream_username"] = upstream_username
    if upstream_password is not None:
        payload["upstream_password"] = upstream_password
    if routing_mode is not None:
        payload["routing_mode"] = routing_mode
    if upstream_healthy is not None:
        payload["upstream_healthy"] = upstream_healthy
    if deny_domains is not None:
        payload["deny_domains"] = list(deny_domains)
    if allow_domains is not None:
        payload["allow_domains"] = list(allow_domains)
    return payload


def _merge_ws_headers(
    default_headers: Mapping[str, str],
    call_headers: Optional[Mapping[str, str]],
) -> Optional[dict[str, str]]:
    if not default_headers and not call_headers:
        return None
    merged = dict(default_headers)
    if call_headers:
        merged.update(call_headers)
    return merged


def _resolve_ws_connection_overrides(
    config: TransportConfig,
    *,
    base_url: Optional[str],
    socket_path: Optional[str],
    url: Optional[str],
) -> tuple[Optional[str], Optional[str], Optional[str]]:
    if url is not None or socket_path is not None or base_url is not None:
        return url, base_url, socket_path
    return None, config.base_url, config.socket_path


class SahasraClient:
    """Synchronous zero-dependency client for the Sahasra Control Plane (`sahasrad`).

    Supports local Unix Domain Sockets (`AF_UNIX`), HTTP/HTTPS endpoints, optional
    Bearer authentication, all `/v1` HTTP endpoints, and live RFC 6455 WebSocket
    event & screencast streaming.
    """

    config: TransportConfig
    socket_path: Optional[str]
    base_url: Optional[str]

    def __init__(
        self,
        *,
        socket_path: Optional[str] = None,
        base_url: Optional[str] = None,
        bearer_token: Optional[str] = None,
        timeout: float = 30.0,
        headers: Optional[Mapping[str, str]] = None,
    ) -> None:
        self.config = resolve_transport_config(
            socket_path=socket_path,
            base_url=base_url,
            bearer_token=bearer_token,
            timeout=timeout,
            headers=headers,
        )
        self.socket_path = self.config.socket_path
        self.base_url = self.config.base_url
        self._transport = SyncTransport(self.config)

    def close(self) -> None:
        """Close underlying transport resources."""
        self._transport.close()

    def __enter__(self) -> SahasraClient:
        return self

    def __exit__(self, exc_type: Any, exc: Any, tb: Any) -> None:
        self.close()

    # ------------------------------------------------------------------
    # Daemon health, licensing, enclaves
    # ------------------------------------------------------------------

    def health(self) -> HealthResponse:
        """``GET /v1/health`` — Daemon health, uptime, RAM usage, and active Hand count."""
        data = self._transport.request("GET", "/v1/health")
        return HealthResponse.from_dict(_expect_mapping(data, "GET /v1/health"))

    def license(self) -> LicenseStatusResponse:
        """``GET /v1/license`` — Active Open-Core edition, claims, and entitled features."""
        data = self._transport.request("GET", "/v1/license")
        return LicenseStatusResponse.from_dict(_expect_mapping(data, "GET /v1/license"))

    def list_enclaves(self) -> list[EnclaveConfig]:
        """``GET /v1/enclaves`` — Lists configured Enclave security policies."""
        data = self._transport.request("GET", "/v1/enclaves")
        items = _unwrap_collection(data, "enclaves", "GET /v1/enclaves")
        return [
            EnclaveConfig.from_dict(_expect_mapping(item, "GET /v1/enclaves"))
            for item in items
        ]

    # ------------------------------------------------------------------
    # Hands lifecycle, navigation, snapshot, actions, takeover & migration
    # ------------------------------------------------------------------

    def list_hands(
        self,
        *,
        state: Optional[str] = None,
        enclave: Optional[str] = None,
        include_hibernated: Optional[bool] = None,
    ) -> list[HandSummary]:
        """``GET /v1/hands`` — Lists managed Hands with optional state/enclave filters."""
        query: dict[str, Any] = {}
        if state is not None:
            query["state"] = state
        if enclave is not None:
            query["enclave"] = enclave
        if include_hibernated is not None:
            query["include_hibernated"] = include_hibernated

        data = self._transport.request("GET", "/v1/hands", query=query or None)
        items = _unwrap_collection(data, "hands", "GET /v1/hands")
        return [
            HandSummary.from_dict(_expect_mapping(item, "GET /v1/hands"))
            for item in items
        ]

    def create_hand(
        self,
        name: Union[str, CreateHandRequest, Mapping[str, Any]],
        *,
        enclave: str = "default",
        url: Optional[str] = None,
        engine_mode: str = "full",
        interaction_mode: str = "headless",
    ) -> HandSummary:
        """``POST /v1/hands`` — Creates and launches a new managed Hand."""
        if isinstance(name, CreateHandRequest):
            payload: Any = name.to_dict()
        elif isinstance(name, Mapping):
            payload = dict(name)
        else:
            payload = CreateHandRequest(
                name=name,
                enclave=enclave,
                url=url,
                engine_mode=engine_mode,
                interaction_mode=interaction_mode,
            ).to_dict()

        data = self._transport.request("POST", "/v1/hands", body=payload)
        return HandSummary.from_dict(_expect_mapping(data, "POST /v1/hands"))

    def get_hand(self, hand_id: str) -> HandSummary:
        """``GET /v1/hands/{id}`` — Retrieves current status summary for a Hand."""
        encoded = encode_path_segment(hand_id, "hand_id")
        path = f"/v1/hands/{encoded}"
        data = self._transport.request("GET", path)
        return HandSummary.from_dict(_expect_mapping(data, f"GET {path}"))

    def delete_hand(self, hand_id: str) -> HandSummary:
        """``DELETE /v1/hands/{id}`` — Closes a Hand and terminates its backing process."""
        encoded = encode_path_segment(hand_id, "hand_id")
        path = f"/v1/hands/{encoded}"
        data = self._transport.request("DELETE", path)
        return HandSummary.from_dict(_expect_mapping(data, f"DELETE {path}"))

    def navigate(
        self,
        hand_id: str,
        url: Union[Optional[str], NavigateRequest, Mapping[str, Any]] = None,
        *,
        action: str = "goto",
    ) -> NavigateResponse:
        """``POST /v1/hands/{id}/navigate`` — Navigates a Hand to a URL or history step."""
        encoded = encode_path_segment(hand_id, "hand_id")
        path = f"/v1/hands/{encoded}/navigate"
        if isinstance(url, NavigateRequest):
            payload: Any = url.to_dict()
        elif isinstance(url, Mapping):
            payload = dict(url)
        else:
            payload = NavigateRequest(url=url, action=action).to_dict()

        data = self._transport.request("POST", path, body=payload)
        return NavigateResponse.from_dict(_expect_mapping(data, f"POST {path}"))

    def snapshot(
        self,
        hand_id: str,
        *,
        mode: str = "full",
        since_rev: Optional[int] = None,
        max_nodes: Optional[int] = None,
    ) -> SnapshotResponse:
        """``POST /v1/hands/{id}/snapshot`` — Captures a compact AXTree full or diff snapshot."""
        encoded = encode_path_segment(hand_id, "hand_id")
        path = f"/v1/hands/{encoded}/snapshot"
        payload = SnapshotRequest(
            mode=mode,
            since_rev=since_rev,
            max_nodes=max_nodes,
        ).to_dict()
        data = self._transport.request("POST", path, body=payload)
        return SnapshotResponse.from_dict(_expect_mapping(data, f"POST {path}"))

    def act(
        self,
        hand_id: str,
        actions: Union[ActRequest, Mapping[str, Any], Sequence[Mapping[str, Any]]],
    ) -> ActResponse:
        """``POST /v1/hands/{id}/act`` — Executes one or more atomic browser actions."""
        encoded = encode_path_segment(hand_id, "hand_id")
        path = f"/v1/hands/{encoded}/act"
        payload = _build_act_payload(actions)
        data = self._transport.request("POST", path, body=payload)
        return ActResponse.from_dict(_expect_mapping(data, f"POST {path}"))

    def batch(
        self,
        hand_id: str,
        actions: Union[ActRequest, Mapping[str, Any], Sequence[Mapping[str, Any]]],
    ) -> ActResponse:
        """``POST /v1/hands/{id}/batch`` — Executes a batched macro sequence of browser actions."""
        encoded = encode_path_segment(hand_id, "hand_id")
        path = f"/v1/hands/{encoded}/batch"
        payload = _build_act_payload(actions)
        data = self._transport.request("POST", path, body=payload)
        return ActResponse.from_dict(_expect_mapping(data, f"POST {path}"))

    def takeover(
        self,
        hand_id: str,
        *,
        reason: Optional[str] = None,
    ) -> TakeoverResponse:
        """``POST /v1/hands/{id}/takeover`` — Triggers zero-restart human takeover."""
        encoded = encode_path_segment(hand_id, "hand_id")
        path = f"/v1/hands/{encoded}/takeover"
        payload = TakeoverRequest(reason=reason).to_dict()
        data = self._transport.request("POST", path, body=payload)
        return TakeoverResponse.from_dict(_expect_mapping(data, f"POST {path}"))

    def resume(
        self,
        hand_id: str,
        *,
        human_note: Optional[str] = None,
        note: Optional[str] = None,
        snapshot: bool = True,
    ) -> ResumeResponse:
        """``POST /v1/hands/{id}/resume`` — Releases takeover lock or wakes a hibernated Hand."""
        encoded = encode_path_segment(hand_id, "hand_id")
        path = f"/v1/hands/{encoded}/resume"
        effective_note = human_note if human_note is not None else note
        payload = ResumeRequest(human_note=effective_note, snapshot=snapshot).to_dict()
        data = self._transport.request("POST", path, body=payload)
        return ResumeResponse.from_dict(_expect_mapping(data, f"POST {path}"))

    def hibernate_hand(
        self,
        hand_id: str,
        *,
        reason: Optional[str] = None,
    ) -> HibernateResponse:
        """``POST /v1/hands/{id}/hibernate`` — Hibernates a Hand and persists its session checkpoint."""
        encoded = encode_path_segment(hand_id, "hand_id")
        path = f"/v1/hands/{encoded}/hibernate"
        payload = HibernateRequest(reason=reason).to_dict()
        data = self._transport.request("POST", path, body=payload)
        return HibernateResponse.from_dict(_expect_mapping(data, f"POST {path}"))

    def migrate_hand(
        self,
        hand_id: str,
        target_mode: Union[str, MigrateRequest, Mapping[str, Any]],
        *,
        target_engine: Optional[str] = None,
        reason: Optional[str] = None,
    ) -> MigrationReport:
        """``POST /v1/hands/{id}/migrate`` — Migrates a Hand between ``eco`` and ``full`` engine modes."""
        encoded = encode_path_segment(hand_id, "hand_id")
        path = f"/v1/hands/{encoded}/migrate"
        if isinstance(target_mode, MigrateRequest):
            payload: Any = target_mode.to_dict()
        elif isinstance(target_mode, Mapping):
            payload = dict(target_mode)
        else:
            payload = MigrateRequest(
                target_mode=target_mode,
                target_engine=target_engine,
                reason=reason,
            ).to_dict()

        data = self._transport.request("POST", path, body=payload)
        return MigrationReport.from_dict(_expect_mapping(data, f"POST {path}"))

    def send_hand_input(
        self,
        hand_id: str,
        payload: Union[HumanInputRequest, Mapping[str, Any]],
    ) -> HumanInputResponse:
        """``POST /v1/hands/{id}/input`` — Sends an interactive human pointer or key input event."""
        encoded = encode_path_segment(hand_id, "hand_id")
        path = f"/v1/hands/{encoded}/input"
        body = _serialize_item(payload)
        data = self._transport.request("POST", path, body=body)
        return HumanInputResponse.from_dict(_expect_mapping(data, f"POST {path}"))

    # ------------------------------------------------------------------
    # Swarms
    # ------------------------------------------------------------------

    def start_swarm_run(
        self,
        tasks: Union[
            SwarmRunRequest,
            Mapping[str, Any],
            Sequence[Union[SwarmTaskSpec, Mapping[str, Any]]],
        ],
        *,
        concurrency: int = 4,
        enclave: str = "default",
    ) -> SwarmRunStatus:
        """``POST /v1/swarms`` — Submits a concurrent Swarm scatter-gather run."""
        if isinstance(tasks, SwarmRunRequest):
            payload: Any = tasks.to_dict()
        elif isinstance(tasks, Mapping):
            payload = dict(tasks)
        else:
            payload = {
                "concurrency": concurrency,
                "enclave": enclave,
                "tasks": [_serialize_item(task) for task in tasks],
            }

        data = self._transport.request("POST", "/v1/swarms", body=payload)
        return SwarmRunStatus.from_dict(_expect_mapping(data, "POST /v1/swarms"))

    def list_swarm_runs(self) -> list[SwarmRunStatus]:
        """``GET /v1/swarms`` — Lists active and historical Swarm runs."""
        data = self._transport.request("GET", "/v1/swarms")
        items = _unwrap_collection(data, "swarms", "GET /v1/swarms")
        return [
            SwarmRunStatus.from_dict(_expect_mapping(item, "GET /v1/swarms"))
            for item in items
        ]

    def get_swarm_run(self, swarm_id: str) -> SwarmRunStatus:
        """``GET /v1/swarms/{id}`` — Retrieves aggregated status and per-task outcomes for a Swarm run."""
        encoded = encode_path_segment(swarm_id, "swarm_id")
        path = f"/v1/swarms/{encoded}"
        data = self._transport.request("GET", path)
        return SwarmRunStatus.from_dict(_expect_mapping(data, f"GET {path}"))

    # ------------------------------------------------------------------
    # Workflow DAGs
    # ------------------------------------------------------------------

    def start_dag_run(
        self,
        name: Union[str, DagRunRequest, Mapping[str, Any]],
        nodes: Optional[Sequence[Union[DagNodeSpec, Mapping[str, Any]]]] = None,
        *,
        concurrency: int = 4,
        enclave: Optional[str] = None,
    ) -> DagRunSummary:
        """``POST /v1/dags/runs`` — Compiles and starts a workflow DAG run."""
        if isinstance(name, DagRunRequest):
            payload: Any = name.to_dict()
        elif isinstance(name, Mapping):
            payload = dict(name)
        else:
            if nodes is None:
                raise SahasraApiError(
                    "INVALID_CONFIG",
                    "nodes must be provided when calling start_dag_run with a workflow name",
                    http_status=0,
                )
            payload = {
                "name": name,
                "concurrency": concurrency,
                "nodes": [_serialize_item(node) for node in nodes],
            }
            if enclave is not None:
                payload["enclave"] = enclave

        data = self._transport.request("POST", "/v1/dags/runs", body=payload)
        return DagRunSummary.from_dict(_expect_mapping(data, "POST /v1/dags/runs"))

    def list_dag_runs(self) -> list[DagRunSummary]:
        """``GET /v1/dags/runs`` — Lists active and historical workflow DAG runs."""
        data = self._transport.request("GET", "/v1/dags/runs")
        items = _unwrap_collection(data, "runs", "GET /v1/dags/runs")
        return [
            DagRunSummary.from_dict(_expect_mapping(item, "GET /v1/dags/runs"))
            for item in items
        ]

    def get_dag_run(self, run_id: str) -> DagRunSummary:
        """``GET /v1/dags/runs/{id}`` — Retrieves current status and checkpoint for a DAG run."""
        encoded = encode_path_segment(run_id, "run_id")
        path = f"/v1/dags/runs/{encoded}"
        data = self._transport.request("GET", path)
        return DagRunSummary.from_dict(_expect_mapping(data, f"GET {path}"))

    def approve_dag_node(
        self,
        run_id: str,
        node_id: Union[str, DagApproveRequest, Mapping[str, Any]],
        *,
        approved: bool = True,
        reviewer: Optional[str] = None,
        note: Optional[str] = None,
    ) -> DagRunSummary:
        """``POST /v1/dags/runs/{id}/approve`` — Approves or rejects a paused DAG approval gate."""
        encoded = encode_path_segment(run_id, "run_id")
        path = f"/v1/dags/runs/{encoded}/approve"
        if isinstance(node_id, DagApproveRequest):
            payload: Any = node_id.to_dict()
        elif isinstance(node_id, Mapping):
            payload = dict(node_id)
        else:
            payload = DagApproveRequest(
                node_id=node_id,
                approved=approved,
                reviewer=reviewer,
                note=note,
            ).to_dict()

        data = self._transport.request("POST", path, body=payload)
        return DagRunSummary.from_dict(_expect_mapping(data, f"POST {path}"))

    # ------------------------------------------------------------------
    # Multi-Cursor sync groups
    # ------------------------------------------------------------------

    def create_multicursor_group(
        self,
        leader: Union[str, CreateMultiCursorGroupRequest, Mapping[str, Any]],
        followers: Optional[
            Sequence[Union[str, MultiCursorFollowerSpec, Mapping[str, Any]]]
        ] = None,
        *,
        group_id: Optional[str] = None,
        jitter_min_ms: int = 0,
        jitter_max_ms: int = 0,
    ) -> MultiCursorGroupInfo:
        """``POST /v1/multicursor/groups`` — Registers a Multi-Cursor semantic broadcast group."""
        payload = _build_create_multicursor_payload(
            leader,
            followers,
            group_id=group_id,
            jitter_min_ms=jitter_min_ms,
            jitter_max_ms=jitter_max_ms,
        )
        data = self._transport.request("POST", "/v1/multicursor/groups", body=payload)
        return MultiCursorGroupInfo.from_dict(
            _expect_mapping(data, "POST /v1/multicursor/groups")
        )

    def list_multicursor_groups(self) -> list[MultiCursorGroupInfo]:
        """``GET /v1/multicursor/groups`` — Lists registered Multi-Cursor sync groups."""
        data = self._transport.request("GET", "/v1/multicursor/groups")
        items = _unwrap_collection(data, "groups", "GET /v1/multicursor/groups")
        return [
            MultiCursorGroupInfo.from_dict(
                _expect_mapping(item, "GET /v1/multicursor/groups")
            )
            for item in items
        ]

    def broadcast_multicursor(
        self,
        group_id: str,
        action: Union[MultiCursorBroadcastRequest, Mapping[str, Any]],
        *,
        extra_vars: Optional[Mapping[str, str]] = None,
        extra_secrets: Optional[Mapping[str, str]] = None,
    ) -> MultiCursorBroadcastSummary:
        """``POST /v1/multicursor/groups/{id}/broadcast`` — Broadcasts a templated semantic action."""
        encoded = encode_path_segment(group_id, "group_id")
        path = f"/v1/multicursor/groups/{encoded}/broadcast"
        payload = _build_broadcast_multicursor_payload(
            action,
            extra_vars=extra_vars,
            extra_secrets=extra_secrets,
        )
        data = self._transport.request("POST", path, body=payload)
        return MultiCursorBroadcastSummary.from_dict(
            _expect_mapping(data, f"POST {path}")
        )

    # ------------------------------------------------------------------
    # Per-enclave loopback proxy
    # ------------------------------------------------------------------

    def start_enclave_proxy(
        self,
        enclave: str,
        *,
        port: int = 0,
        upstream_endpoint: Optional[str] = None,
        upstream_username: Optional[str] = None,
        upstream_password: Optional[str] = None,
        routing_mode: Optional[str] = None,
        upstream_healthy: Optional[bool] = None,
        deny_domains: Optional[Sequence[str]] = None,
        allow_domains: Optional[Sequence[str]] = None,
    ) -> EnclaveProxyStatus:
        """``POST /v1/enclaves/{name}/proxy/start`` — Starts an enclave loopback proxy listener."""
        encoded = encode_path_segment(enclave, "enclave")
        path = f"/v1/enclaves/{encoded}/proxy/start"
        payload = _build_start_proxy_payload(
            port=port,
            upstream_endpoint=upstream_endpoint,
            upstream_username=upstream_username,
            upstream_password=upstream_password,
            routing_mode=routing_mode,
            upstream_healthy=upstream_healthy,
            deny_domains=deny_domains,
            allow_domains=allow_domains,
        )
        data = self._transport.request("POST", path, body=payload)
        return EnclaveProxyStatus.from_dict(_expect_mapping(data, f"POST {path}"))

    def stop_enclave_proxy(self, enclave: str) -> EnclaveProxyStatus:
        """``POST /v1/enclaves/{name}/proxy/stop`` — Stops an enclave loopback proxy listener."""
        encoded = encode_path_segment(enclave, "enclave")
        path = f"/v1/enclaves/{encoded}/proxy/stop"
        data = self._transport.request("POST", path, body={})
        return EnclaveProxyStatus.from_dict(_expect_mapping(data, f"POST {path}"))

    def get_enclave_proxy_status(self, enclave: str) -> EnclaveProxyStatus:
        """``GET /v1/enclaves/{name}/proxy/status`` — Retrieves enclave proxy telemetry."""
        encoded = encode_path_segment(enclave, "enclave")
        path = f"/v1/enclaves/{encoded}/proxy/status"
        data = self._transport.request("GET", path)
        return EnclaveProxyStatus.from_dict(_expect_mapping(data, f"GET {path}"))

    # ------------------------------------------------------------------
    # RAM Governor, Audit, and Shutdown
    # ------------------------------------------------------------------

    def get_governor_status(self) -> RamGovernorStatus:
        """``GET /v1/governor/status`` — Retrieves live RAM governor utilization and watermarks."""
        data = self._transport.request("GET", "/v1/governor/status")
        return RamGovernorStatus.from_dict(
            _expect_mapping(data, "GET /v1/governor/status")
        )

    def enforce_governor(
        self,
        *,
        dry_run: Optional[bool] = None,
        force_target_mb: Optional[int] = None,
    ) -> RamGovernorEnforceResponse:
        """``POST /v1/governor/enforce`` — Runs RAM governor eviction enforcement (or dry-run)."""
        payload = RamGovernorEnforceRequest(
            dry_run=dry_run,
            force_target_mb=force_target_mb,
        ).to_dict()
        data = self._transport.request("POST", "/v1/governor/enforce", body=payload)
        return RamGovernorEnforceResponse.from_dict(
            _expect_mapping(data, "POST /v1/governor/enforce")
        )

    def list_audit(
        self,
        *,
        limit: Optional[int] = None,
        enclave: Optional[str] = None,
        hand_id: Optional[str] = None,
    ) -> list[AuditRecord]:
        """``GET /v1/audit`` — Queries structured control-plane audit records."""
        query: dict[str, Any] = {}
        if limit is not None:
            query["limit"] = limit
        if enclave is not None:
            query["enclave"] = enclave
        if hand_id is not None:
            query["hand_id"] = hand_id

        data = self._transport.request("GET", "/v1/audit", query=query or None)
        items = _unwrap_collection(data, "records", "GET /v1/audit")
        return [
            AuditRecord.from_dict(_expect_mapping(item, "GET /v1/audit"))
            for item in items
        ]

    def shutdown_daemon(
        self,
        *,
        reason: Optional[str] = None,
        force: bool = False,
    ) -> ShutdownResponse:
        """``POST /v1/shutdown`` — Requests graceful or forced daemon shutdown."""
        payload = ShutdownRequest(reason=reason, force=force).to_dict()
        data = self._transport.request("POST", "/v1/shutdown", body=payload)
        return ShutdownResponse.from_dict(_expect_mapping(data, "POST /v1/shutdown"))

    # ------------------------------------------------------------------
    # Live WebSocket subscriptions
    # ------------------------------------------------------------------

    def subscribe_events(
        self,
        *,
        topics: Optional[Sequence[str]] = None,
        hand_ids: Optional[Sequence[str]] = None,
        base_url: Optional[str] = None,
        socket_path: Optional[str] = None,
        url: Optional[str] = None,
        headers: Optional[Mapping[str, str]] = None,
        timeout: Optional[float] = None,
    ) -> Iterator[DaemonEvent]:
        """``WS /v1/events`` — Subscribes synchronously to live daemon events."""
        eff_url, eff_base_url, eff_socket_path = _resolve_ws_connection_overrides(
            self.config,
            base_url=base_url,
            socket_path=socket_path,
            url=url,
        )
        return _ws_subscribe_events(
            url=eff_url,
            base_url=eff_base_url,
            socket_path=eff_socket_path,
            bearer_token=self.config.bearer_token,
            headers=_merge_ws_headers(self.config.headers, headers),
            topics=topics,
            hand_ids=hand_ids,
            timeout=self.config.timeout if timeout is None else timeout,
        )

    def stream_hand_screencast(
        self,
        hand_id: str,
        *,
        fps: Optional[int] = None,
        quality: Optional[int] = None,
        max_width: Optional[int] = None,
        max_height: Optional[int] = None,
        base_url: Optional[str] = None,
        socket_path: Optional[str] = None,
        url: Optional[str] = None,
        headers: Optional[Mapping[str, str]] = None,
        timeout: Optional[float] = None,
    ) -> Iterator[ScreencastWireFrame]:
        """``WS /v1/hands/{id}/stream`` — Streams live viewport screencast frames for a Hand."""
        eff_url, eff_base_url, eff_socket_path = _resolve_ws_connection_overrides(
            self.config,
            base_url=base_url,
            socket_path=socket_path,
            url=url,
        )
        return _ws_subscribe_screencast(
            hand_id,
            url=eff_url,
            base_url=eff_base_url,
            socket_path=eff_socket_path,
            bearer_token=self.config.bearer_token,
            headers=_merge_ws_headers(self.config.headers, headers),
            fps=fps,
            quality=quality,
            max_width=max_width,
            max_height=max_height,
            timeout=self.config.timeout if timeout is None else timeout,
        )

    subscribe_screencast = stream_hand_screencast


__all__ = ["SahasraClient"]
