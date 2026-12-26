"""Asynchronous (`asyncio`) client for the Sahasra Control Plane (`sahasrad`) `/v1` API."""

from __future__ import annotations

from collections.abc import AsyncIterator, Mapping, Sequence
from typing import Any, Optional, Union

from .client import (
    _UNSET,
    _browser_download_path,
    _build_act_payload,
    _build_broadcast_multicursor_payload,
    _build_call_mcp_hand_payload,
    _build_create_multicursor_payload,
    _build_invoke_api_hand_payload,
    _build_license_key_payload,
    _build_mint_rbac_token_payload,
    _build_pdf_payload,
    _build_plan_fleet_placement_payload,
    _build_register_fleet_node_payload,
    _build_run_desktop_action_payload,
    _build_run_script_payload,
    _build_save_script_payload,
    _build_screenshot_payload,
    _build_start_proxy_payload,
    _build_start_script_recording_payload,
    _build_stop_script_recording_payload,
    _build_update_policy_payload,
    _decode_browser_download,
    _expect_mapping,
    _execution_hand_path,
    _merge_ws_headers,
    _resolve_ws_connection_overrides,
    _serialize_item,
    _unwrap_collection,
)
from .errors import SahasraApiError
from .transport import (
    AsyncTransport,
    TransportConfig,
    encode_path_segment,
    resolve_transport_config,
)
from .types import (
    ActivateLicenseRequest,
    ActRequest,
    ActResponse,
    ExecuteRequest,
    ExecuteResponse,
    ExecutionProgress,
    _validate_operation_id,
    ApiRequestSpec,
    ApiResponseResult,
    AuditExportFormat,
    AuditExportResponse,
    AuditRecord,
    BrowserDownload,
    BrowserDownloadList,
    CallMcpHandRequest,
    CloudNodeHealth,
    CloudNodeSpec,
    ConsoleLogResponse,
    BrowserEngine,
    BrowserDialogAction,
    BrowserDialogResolution,
    BrowserDialogStatus,
    CreateHandRequest,
    CreateMultiCursorGroupRequest,
    DaemonEvent,
    DagApproveRequest,
    DagNodeSpec,
    DagRunRequest,
    DagRunSummary,
    DesktopActionResult,
    EnclaveConfig,
    EnclaveIsolationReport,
    EnclaveProxyStatus,
    EngineMatrixReport,
    FleetPlacementDecision,
    FleetSnapshot,
    HandSummary,
    HandTabs,
    HealthResponse,
    HibernateRequest,
    HibernateResponse,
    HumanInputRequest,
    HumanInputResponse,
    InvokeApiHandRequest,
    LicenseStatusResponse,
    LicenseVerifyResponse,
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
    NetworkDetailResponse,
    NetworkLogResponse,
    OverflowMode,
    PdfExportRequest,
    PdfExportResponse,
    PlanFleetPlacementRequest,
    RamGovernorEnforceRequest,
    RamGovernorEnforceResponse,
    RamGovernorStatus,
    RbacRole,
    RbacStatusResponse,
    RegisterFleetNodeRequest,
    RemoveFleetNodeResponse,
    ResumeDagRunRequest,
    ResumeRequest,
    ResumeResponse,
    RunDesktopActionRequest,
    ScreencastWireFrame,
    ScreenshotRequest,
    ScreenshotResponse,
    ScriptRecordingStatus,
    ShutdownRequest,
    ShutdownResponse,
    SnapshotRequest,
    SnapshotResponse,
    StartScriptRecordingRequest,
    StopScriptRecordingRequest,
    StopScriptRecordingResponse,
    SwarmRunRequest,
    SwarmRunStatus,
    SwarmTaskSpec,
    TabRequest,
    TakeoverRequest,
    TakeoverResponse,
    VerifyLicenseRequest,
    _normalize_protocol_pipeline,
)
from .ws import async_subscribe_events as _ws_async_subscribe_events
from .ws import async_subscribe_screencast as _ws_async_subscribe_screencast


class AsyncSahasraClient:
    """Asynchronous zero-dependency client for the Sahasra Control Plane (`sahasrad`).

    Supports local Unix Domain Sockets (`AF_UNIX`), HTTP/HTTPS endpoints, optional
    Bearer authentication, all `/v1` HTTP endpoints, and live `asyncio` RFC 6455
    WebSocket event & screencast streaming.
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
        self._transport = AsyncTransport(self.config)

    async def aclose(self) -> None:
        """Close underlying transport resources."""
        await self._transport.aclose()

    async def __aenter__(self) -> AsyncSahasraClient:
        return self

    async def __aexit__(self, exc_type: Any, exc: Any, tb: Any) -> None:
        await self.aclose()

    # ------------------------------------------------------------------
    # Daemon health, licensing, enclaves
    # ------------------------------------------------------------------

    async def health(self) -> HealthResponse:
        """``GET /v1/health`` — Daemon health, uptime, RAM usage, and active Hand count."""
        data = await self._transport.request("GET", "/v1/health")
        return HealthResponse.from_dict(_expect_mapping(data, "GET /v1/health"))

    async def license(self) -> LicenseStatusResponse:
        """``GET /v1/license`` — Active Open-Core edition, claims, and entitled features."""
        data = await self._transport.request("GET", "/v1/license")
        return LicenseStatusResponse.from_dict(_expect_mapping(data, "GET /v1/license"))

    async def activate_license(
        self,
        license_key: Union[str, ActivateLicenseRequest, Mapping[str, Any]],
    ) -> LicenseStatusResponse:
        """``POST /v1/license/activate`` — Activates an offline Ed25519 license key."""
        payload = _build_license_key_payload(license_key)
        data = await self._transport.request(
            "POST", "/v1/license/activate", body=payload
        )
        return LicenseStatusResponse.from_dict(
            _expect_mapping(data, "POST /v1/license/activate")
        )

    async def verify_license(
        self,
        license_key: Union[str, VerifyLicenseRequest, Mapping[str, Any]],
    ) -> LicenseVerifyResponse:
        """``POST /v1/license/verify`` — Verifies a license key without persisting it."""
        payload = _build_license_key_payload(license_key)
        data = await self._transport.request("POST", "/v1/license/verify", body=payload)
        return LicenseVerifyResponse.from_dict(
            _expect_mapping(data, "POST /v1/license/verify")
        )

    async def get_engine_matrix(self) -> EngineMatrixReport:
        """``GET /v1/engines`` — Probes the host Multi-Engine Capability Matrix."""
        data = await self._transport.request("GET", "/v1/engines")
        return EngineMatrixReport.from_dict(_expect_mapping(data, "GET /v1/engines"))

    async def list_enclaves(self) -> list[EnclaveConfig]:
        """``GET /v1/enclaves`` — Lists configured Enclave security policies."""
        data = await self._transport.request("GET", "/v1/enclaves")
        items = _unwrap_collection(data, "enclaves", "GET /v1/enclaves")
        return [
            EnclaveConfig.from_dict(_expect_mapping(item, "GET /v1/enclaves"))
            for item in items
        ]

    async def get_enclave_isolation(self, enclave: str) -> EnclaveIsolationReport:
        """``GET /v1/enclaves/{name}/isolation`` — Retrieves L1/L2/L3 isolation probes, preflight, and plan."""
        encoded = encode_path_segment(enclave, "enclave")
        path = f"/v1/enclaves/{encoded}/isolation"
        data = await self._transport.request("GET", path)
        return EnclaveIsolationReport.from_dict(_expect_mapping(data, f"GET {path}"))

    # ------------------------------------------------------------------
    # Hands lifecycle, navigation, snapshot, actions, takeover & migration
    # ------------------------------------------------------------------

    async def list_hands(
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

        data = await self._transport.request("GET", "/v1/hands", query=query or None)
        items = _unwrap_collection(data, "hands", "GET /v1/hands")
        return [
            HandSummary.from_dict(_expect_mapping(item, "GET /v1/hands"))
            for item in items
        ]

    async def create_hand(
        self,
        name: Union[str, CreateHandRequest, Mapping[str, Any]],
        *,
        enclave: str = "default",
        url: Optional[str] = None,
        engine_mode: str = "full",
        interaction_mode: str = "headless",
        engine: Optional[BrowserEngine] = None,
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
                engine=engine,
            ).to_dict()

        data = await self._transport.request("POST", "/v1/hands", body=payload)
        return HandSummary.from_dict(_expect_mapping(data, "POST /v1/hands"))

    async def get_hand(self, hand_id: str) -> HandSummary:
        """``GET /v1/hands/{id}`` — Retrieves current status summary for a Hand."""
        encoded = encode_path_segment(hand_id, "hand_id")
        path = f"/v1/hands/{encoded}"
        data = await self._transport.request("GET", path)
        return HandSummary.from_dict(_expect_mapping(data, f"GET {path}"))

    async def delete_hand(self, hand_id: str) -> HandSummary:
        """``DELETE /v1/hands/{id}`` — Closes a Hand and terminates its backing process."""
        encoded = encode_path_segment(hand_id, "hand_id")
        path = f"/v1/hands/{encoded}"
        data = await self._transport.request("DELETE", path)
        return HandSummary.from_dict(_expect_mapping(data, f"DELETE {path}"))

    async def list_tabs(self, hand_id: str) -> HandTabs:
        """Lists page tabs and popups in the Hand's Chromium context."""
        path = f"/v1/hands/{encode_path_segment(hand_id, 'hand_id')}/tabs"
        data = await self._transport.request("GET", path)
        return HandTabs.from_dict(_expect_mapping(data, f"GET {path}"))

    async def change_tab(self, hand_id: str, request: TabRequest) -> HandTabs:
        """Selects, opens, or closes a page tab owned by the Hand."""
        path = f"/v1/hands/{encode_path_segment(hand_id, 'hand_id')}/tabs"
        data = await self._transport.request("POST", path, body=request)
        return HandTabs.from_dict(_expect_mapping(data, f"POST {path}"))

    async def navigate(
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

        data = await self._transport.request("POST", path, body=payload)
        return NavigateResponse.from_dict(_expect_mapping(data, f"POST {path}"))

    async def snapshot(
        self,
        hand_id: str,
        *,
        mode: str = "full",
        since_rev: Optional[int] = None,
        max_nodes: Optional[int] = None,
        include_text: Optional[bool] = None,
        selector: Optional[str] = None,
        include_iframes: Optional[bool] = None,
    ) -> SnapshotResponse:
        """``POST /v1/hands/{id}/snapshot`` — Captures a compact AXTree full or diff snapshot."""
        encoded = encode_path_segment(hand_id, "hand_id")
        path = f"/v1/hands/{encoded}/snapshot"
        payload = SnapshotRequest(
            mode=mode,
            since_rev=since_rev,
            max_nodes=max_nodes,
            include_text=include_text,
            selector=selector,
            include_iframes=include_iframes,
        ).to_dict()
        data = await self._transport.request("POST", path, body=payload)
        return SnapshotResponse.from_dict(_expect_mapping(data, f"POST {path}"))

    async def act(
        self,
        hand_id: str,
        actions: Union[ActRequest, Mapping[str, Any], Sequence[Mapping[str, Any]]],
    ) -> ActResponse:
        """``POST /v1/hands/{id}/act`` — Executes one or more atomic browser actions."""
        encoded = encode_path_segment(hand_id, "hand_id")
        path = f"/v1/hands/{encoded}/act"
        payload = _build_act_payload(actions)
        data = await self._transport.request("POST", path, body=payload)
        return ActResponse.from_dict(_expect_mapping(data, f"POST {path}"))

    async def batch(
        self,
        hand_id: str,
        actions: Union[ActRequest, Mapping[str, Any], Sequence[Mapping[str, Any]]],
    ) -> ActResponse:
        """``POST /v1/hands/{id}/batch`` — Executes a batched macro sequence of browser actions."""
        encoded = encode_path_segment(hand_id, "hand_id")
        path = f"/v1/hands/{encoded}/batch"
        payload = _build_act_payload(actions)
        data = await self._transport.request("POST", path, body=payload)
        return ActResponse.from_dict(_expect_mapping(data, f"POST {path}"))

    async def execute(
        self, hand_id: str, request: Union[ExecuteRequest, Mapping[str, Any]]
    ) -> ExecuteResponse:
        """Execute once. Reconcile an uncertain outcome with get_operation before writing again."""
        path = f"{_execution_hand_path(hand_id)}/execute"
        payload = ExecuteRequest.from_dict(request).to_dict()
        try:
            data = await self._transport.request("POST", path, body=payload)
        except SahasraApiError as exc:
            if exc.execution is None or exc.execution.outcome != "not_started":
                exc.retryable = False
            raise
        response = ExecuteResponse.from_dict(_expect_mapping(data, f"POST {path}"))
        response.check_request(payload)
        return response

    async def get_operation(self, hand_id: str, operation_id: str) -> ExecutionProgress:
        """Read the operation record without replaying the action."""
        _validate_operation_id(operation_id)
        path = f"{_execution_hand_path(hand_id)}/operations/{operation_id}"
        data = await self._transport.request("GET", path)
        progress = ExecutionProgress.from_dict(_expect_mapping(data, f"GET {path}"))
        progress.check_id(operation_id)
        return progress

    async def takeover(
        self,
        hand_id: str,
        *,
        reason: Optional[str] = None,
    ) -> TakeoverResponse:
        """``POST /v1/hands/{id}/takeover`` — Triggers zero-restart human takeover."""
        encoded = encode_path_segment(hand_id, "hand_id")
        path = f"/v1/hands/{encoded}/takeover"
        payload = TakeoverRequest(reason=reason).to_dict()
        data = await self._transport.request("POST", path, body=payload)
        return TakeoverResponse.from_dict(_expect_mapping(data, f"POST {path}"))

    async def resume(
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
        data = await self._transport.request("POST", path, body=payload)
        return ResumeResponse.from_dict(_expect_mapping(data, f"POST {path}"))

    async def hibernate_hand(
        self,
        hand_id: str,
        *,
        reason: Optional[str] = None,
    ) -> HibernateResponse:
        """``POST /v1/hands/{id}/hibernate`` — Hibernates a Hand and persists its session checkpoint."""
        encoded = encode_path_segment(hand_id, "hand_id")
        path = f"/v1/hands/{encoded}/hibernate"
        payload = HibernateRequest(reason=reason).to_dict()
        data = await self._transport.request("POST", path, body=payload)
        return HibernateResponse.from_dict(_expect_mapping(data, f"POST {path}"))

    async def migrate_hand(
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

        data = await self._transport.request("POST", path, body=payload)
        return MigrationReport.from_dict(_expect_mapping(data, f"POST {path}"))

    async def send_hand_input(
        self,
        hand_id: str,
        payload: Union[HumanInputRequest, Mapping[str, Any]],
    ) -> HumanInputResponse:
        """``POST /v1/hands/{id}/input`` — Sends an interactive human pointer or key input event."""
        encoded = encode_path_segment(hand_id, "hand_id")
        path = f"/v1/hands/{encoded}/input"
        body = _serialize_item(payload)
        data = await self._transport.request("POST", path, body=body)
        return HumanInputResponse.from_dict(_expect_mapping(data, f"POST {path}"))

    # ------------------------------------------------------------------
    # Multi-Kind Hands (API, MCP, Desktop)
    # ------------------------------------------------------------------

    async def invoke_api_hand(
        self,
        request: Union[InvokeApiHandRequest, ApiRequestSpec, Mapping[str, Any]],
        *,
        enclave: Optional[str] = None,
        hand_id: Optional[str] = None,
    ) -> ApiResponseResult:
        """``POST /v1/hands/api/invoke`` — Executes an Enclave-governed REST/GraphQL API request."""
        payload = _build_invoke_api_hand_payload(
            request,
            enclave=enclave,
            hand_id=hand_id,
        )
        data = await self._transport.request(
            "POST", "/v1/hands/api/invoke", body=payload
        )
        return ApiResponseResult.from_dict(
            _expect_mapping(data, "POST /v1/hands/api/invoke")
        )

    async def call_mcp_hand(
        self,
        tool_name: Union[str, CallMcpHandRequest, Mapping[str, Any]],
        arguments: Any = None,
        *,
        enclave: Optional[str] = None,
        hand_id: Optional[str] = None,
        server_command: Optional[str] = None,
        server_args: Optional[Sequence[str]] = None,
        allowed_tools: Optional[Sequence[str]] = None,
        mock: Optional[bool] = None,
    ) -> McpToolCallResult:
        """``POST /v1/hands/mcp/call`` — Invokes a tool on an external Enclave-governed MCP server."""
        payload = _build_call_mcp_hand_payload(
            tool_name,
            arguments,
            enclave=enclave,
            hand_id=hand_id,
            server_command=server_command,
            server_args=server_args,
            allowed_tools=allowed_tools,
            mock=mock,
        )
        data = await self._transport.request("POST", "/v1/hands/mcp/call", body=payload)
        return McpToolCallResult.from_dict(
            _expect_mapping(data, "POST /v1/hands/mcp/call")
        )

    async def run_desktop_action(
        self,
        action: Union[RunDesktopActionRequest, Mapping[str, Any]],
        *,
        enclave: Optional[str] = None,
        hand_id: Optional[str] = None,
        approved: Optional[bool] = None,
        use_mock: Optional[bool] = None,
    ) -> DesktopActionResult:
        """``POST /v1/hands/desktop/action`` — Executes a supervised OS desktop GUI inspection/action."""
        payload = _build_run_desktop_action_payload(
            action,
            enclave=enclave,
            hand_id=hand_id,
            approved=approved,
            use_mock=use_mock,
        )
        data = await self._transport.request(
            "POST", "/v1/hands/desktop/action", body=payload
        )
        return DesktopActionResult.from_dict(
            _expect_mapping(data, "POST /v1/hands/desktop/action")
        )

    # ------------------------------------------------------------------
    # Swarms
    # ------------------------------------------------------------------

    async def start_swarm_run(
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

        data = await self._transport.request("POST", "/v1/swarms", body=payload)
        return SwarmRunStatus.from_dict(_expect_mapping(data, "POST /v1/swarms"))

    async def list_swarm_runs(self) -> list[SwarmRunStatus]:
        """``GET /v1/swarms`` — Lists active and historical Swarm runs."""
        data = await self._transport.request("GET", "/v1/swarms")
        items = _unwrap_collection(data, "swarms", "GET /v1/swarms")
        return [
            SwarmRunStatus.from_dict(_expect_mapping(item, "GET /v1/swarms"))
            for item in items
        ]

    async def get_swarm_run(self, swarm_id: str) -> SwarmRunStatus:
        """``GET /v1/swarms/{id}`` — Retrieves aggregated status and per-task outcomes for a Swarm run."""
        encoded = encode_path_segment(swarm_id, "swarm_id")
        path = f"/v1/swarms/{encoded}"
        data = await self._transport.request("GET", path)
        return SwarmRunStatus.from_dict(_expect_mapping(data, f"GET {path}"))

    # ------------------------------------------------------------------
    # Workflow DAGs
    # ------------------------------------------------------------------

    async def start_dag_run(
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

        data = await self._transport.request("POST", "/v1/dags/runs", body=payload)
        return DagRunSummary.from_dict(_expect_mapping(data, "POST /v1/dags/runs"))

    async def list_dag_runs(self) -> list[DagRunSummary]:
        """``GET /v1/dags/runs`` — Lists active and historical workflow DAG runs."""
        data = await self._transport.request("GET", "/v1/dags/runs")
        items = _unwrap_collection(data, "runs", "GET /v1/dags/runs")
        return [
            DagRunSummary.from_dict(_expect_mapping(item, "GET /v1/dags/runs"))
            for item in items
        ]

    async def get_dag_run(self, run_id: str) -> DagRunSummary:
        """``GET /v1/dags/runs/{id}`` — Retrieves current status and checkpoint for a DAG run."""
        encoded = encode_path_segment(run_id, "run_id")
        path = f"/v1/dags/runs/{encoded}"
        data = await self._transport.request("GET", path)
        return DagRunSummary.from_dict(_expect_mapping(data, f"GET {path}"))

    async def approve_dag_node(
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

        data = await self._transport.request("POST", path, body=payload)
        return DagRunSummary.from_dict(_expect_mapping(data, f"POST {path}"))

    async def resume_dag_run(
        self,
        run_id: str,
        *,
        concurrency: Optional[int] = None,
    ) -> DagRunSummary:
        """``POST /v1/dags/runs/{id}/resume`` — Resumes a paused or checkpointed DAG run."""
        encoded = encode_path_segment(run_id, "run_id")
        path = f"/v1/dags/runs/{encoded}/resume"
        payload = ResumeDagRunRequest(concurrency=concurrency).to_dict()
        data = await self._transport.request("POST", path, body=payload)
        return DagRunSummary.from_dict(_expect_mapping(data, f"POST {path}"))

    # ------------------------------------------------------------------
    # Multi-Cursor sync groups
    # ------------------------------------------------------------------

    async def create_multicursor_group(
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
        data = await self._transport.request(
            "POST", "/v1/multicursor/groups", body=payload
        )
        return MultiCursorGroupInfo.from_dict(
            _expect_mapping(data, "POST /v1/multicursor/groups")
        )

    async def list_multicursor_groups(self) -> list[MultiCursorGroupInfo]:
        """``GET /v1/multicursor/groups`` — Lists registered Multi-Cursor sync groups."""
        data = await self._transport.request("GET", "/v1/multicursor/groups")
        items = _unwrap_collection(data, "groups", "GET /v1/multicursor/groups")
        return [
            MultiCursorGroupInfo.from_dict(
                _expect_mapping(item, "GET /v1/multicursor/groups")
            )
            for item in items
        ]

    async def broadcast_multicursor(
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
        data = await self._transport.request("POST", path, body=payload)
        return MultiCursorBroadcastSummary.from_dict(
            _expect_mapping(data, f"POST {path}")
        )

    # ------------------------------------------------------------------
    # Per-enclave loopback proxy
    # ------------------------------------------------------------------

    async def start_enclave_proxy(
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
        data = await self._transport.request("POST", path, body=payload)
        return EnclaveProxyStatus.from_dict(_expect_mapping(data, f"POST {path}"))

    async def stop_enclave_proxy(self, enclave: str) -> EnclaveProxyStatus:
        """``POST /v1/enclaves/{name}/proxy/stop`` — Stops an enclave loopback proxy listener."""
        encoded = encode_path_segment(enclave, "enclave")
        path = f"/v1/enclaves/{encoded}/proxy/stop"
        data = await self._transport.request("POST", path, body={})
        return EnclaveProxyStatus.from_dict(_expect_mapping(data, f"POST {path}"))

    async def get_enclave_proxy_status(self, enclave: str) -> EnclaveProxyStatus:
        """``GET /v1/enclaves/{name}/proxy/status`` — Retrieves enclave proxy telemetry."""
        encoded = encode_path_segment(enclave, "enclave")
        path = f"/v1/enclaves/{encoded}/proxy/status"
        data = await self._transport.request("GET", path)
        return EnclaveProxyStatus.from_dict(_expect_mapping(data, f"GET {path}"))

    # ------------------------------------------------------------------
    # RAM Governor, Audit, and Shutdown
    # ------------------------------------------------------------------

    async def get_governor_status(self) -> RamGovernorStatus:
        """``GET /v1/governor/status`` — Retrieves live RAM governor utilization and watermarks."""
        data = await self._transport.request("GET", "/v1/governor/status")
        return RamGovernorStatus.from_dict(
            _expect_mapping(data, "GET /v1/governor/status")
        )

    async def enforce_governor(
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
        data = await self._transport.request(
            "POST", "/v1/governor/enforce", body=payload
        )
        return RamGovernorEnforceResponse.from_dict(
            _expect_mapping(data, "POST /v1/governor/enforce")
        )

    async def list_audit(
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

        data = await self._transport.request("GET", "/v1/audit", query=query or None)
        items = _unwrap_collection(data, "records", "GET /v1/audit")
        return [
            AuditRecord.from_dict(_expect_mapping(item, "GET /v1/audit"))
            for item in items
        ]

    async def export_audit(
        self,
        *,
        format: AuditExportFormat = "jsonl",
        enclave: Optional[str] = None,
        limit: Optional[int] = None,
    ) -> AuditExportResponse:
        """``GET /v1/audit/export`` — Exports tamper-evident SHA-256 hash-chained audit logs."""
        query: dict[str, Any] = {"format": format}
        if enclave is not None:
            query["enclave"] = enclave
        if limit is not None:
            query["limit"] = limit

        data = await self._transport.request("GET", "/v1/audit/export", query=query)
        return AuditExportResponse.from_dict(
            _expect_mapping(data, "GET /v1/audit/export")
        )

    # ------------------------------------------------------------------
    # Team RBAC & Cloud Hybrid Fleet
    # ------------------------------------------------------------------

    async def get_rbac_status(self) -> RbacStatusResponse:
        """``GET /v1/rbac/status`` — Retrieves Team RBAC mode, token count, and caller roles."""
        data = await self._transport.request("GET", "/v1/rbac/status")
        return RbacStatusResponse.from_dict(
            _expect_mapping(data, "GET /v1/rbac/status")
        )

    async def mint_rbac_token(
        self,
        principal: Union[str, MintRbacTokenRequest, Mapping[str, Any]],
        role: RbacRole = "operator",
        *,
        allowed_enclaves: Optional[Sequence[str]] = None,
        ttl_secs: Optional[int] = None,
    ) -> MintTokenResponse:
        """``POST /v1/rbac/tokens`` — Mints a scoped SHA-256 RBAC bearer token."""
        payload = _build_mint_rbac_token_payload(
            principal,
            role,
            allowed_enclaves=allowed_enclaves,
            ttl_secs=ttl_secs,
        )
        data = await self._transport.request("POST", "/v1/rbac/tokens", body=payload)
        return MintTokenResponse.from_dict(
            _expect_mapping(data, "POST /v1/rbac/tokens")
        )

    async def get_fleet_snapshot(self) -> FleetSnapshot:
        """``GET /v1/fleet/nodes`` — Retrieves Cloud Hybrid fleet capacity and node telemetry."""
        data = await self._transport.request("GET", "/v1/fleet/nodes")
        return FleetSnapshot.from_dict(_expect_mapping(data, "GET /v1/fleet/nodes"))

    async def register_fleet_node(
        self,
        node: Union[
            None,
            str,
            RegisterFleetNodeRequest,
            CloudNodeSpec,
            Mapping[str, Any],
        ] = None,
        *,
        node_id: Optional[str] = None,
        region: Optional[str] = None,
        endpoint_url: Optional[str] = None,
        total_ram_mb: Optional[int] = None,
        max_hands: Optional[int] = None,
        used_ram_mb: Optional[int] = None,
        active_hands: Optional[int] = None,
        supported_engines: Optional[Sequence[str]] = None,
        health: Optional[CloudNodeHealth] = None,
        labels: Optional[Mapping[str, str]] = None,
    ) -> CloudNodeSpec:
        """``POST /v1/fleet/nodes`` — Registers or updates a Cloud Hybrid worker node."""
        payload = _build_register_fleet_node_payload(
            node,
            node_id=node_id,
            region=region,
            endpoint_url=endpoint_url,
            total_ram_mb=total_ram_mb,
            max_hands=max_hands,
            used_ram_mb=used_ram_mb,
            active_hands=active_hands,
            supported_engines=supported_engines,
            health=health,
            labels=labels,
        )
        data = await self._transport.request("POST", "/v1/fleet/nodes", body=payload)
        return CloudNodeSpec.from_dict(_expect_mapping(data, "POST /v1/fleet/nodes"))

    async def remove_fleet_node(self, node_id: str) -> RemoveFleetNodeResponse:
        """``DELETE /v1/fleet/nodes/{id}`` — Removes a registered Cloud Hybrid worker node."""
        encoded = encode_path_segment(node_id, "node_id")
        path = f"/v1/fleet/nodes/{encoded}"
        data = await self._transport.request("DELETE", path)
        return RemoveFleetNodeResponse.from_dict(
            _expect_mapping(data, f"DELETE {path}")
        )

    async def plan_fleet_placement(
        self,
        estimated_ram_mb: Union[int, PlanFleetPlacementRequest, Mapping[str, Any]],
        *,
        enclave: Optional[str] = None,
        mode: Optional[OverflowMode] = None,
        preferred_region: Optional[str] = None,
    ) -> FleetPlacementDecision:
        """``POST /v1/fleet/plan`` — Evaluates deterministic local vs. cloud placement."""
        payload = _build_plan_fleet_placement_payload(
            estimated_ram_mb,
            enclave=enclave,
            mode=mode,
            preferred_region=preferred_region,
        )
        data = await self._transport.request("POST", "/v1/fleet/plan", body=payload)
        return FleetPlacementDecision.from_dict(
            _expect_mapping(data, "POST /v1/fleet/plan")
        )

    async def shutdown_daemon(
        self,
        *,
        reason: Optional[str] = None,
        force: bool = False,
    ) -> ShutdownResponse:
        """``POST /v1/shutdown`` — Requests graceful or forced daemon shutdown."""
        payload = ShutdownRequest(reason=reason, force=force).to_dict()
        data = await self._transport.request("POST", "/v1/shutdown", body=payload)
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
    ) -> AsyncIterator[DaemonEvent]:
        """``WS /v1/events`` — Subscribes asynchronously to live daemon events."""
        eff_url, eff_base_url, eff_socket_path = _resolve_ws_connection_overrides(
            self.config,
            base_url=base_url,
            socket_path=socket_path,
            url=url,
        )
        return _ws_async_subscribe_events(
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
    ) -> AsyncIterator[ScreencastWireFrame]:
        """``WS /v1/hands/{id}/stream`` — Streams live viewport screencast frames for a Hand."""
        eff_url, eff_base_url, eff_socket_path = _resolve_ws_connection_overrides(
            self.config,
            base_url=base_url,
            socket_path=socket_path,
            url=url,
        )
        return _ws_async_subscribe_screencast(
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

    # ------------------------------------------------------------------
    # Scheduled watch-and-order & human payment handoff
    # ------------------------------------------------------------------

    async def create_schedule(
        self,
        request: Mapping[str, Any],
        *,
        execution_profile: Optional[str] = None,
        calibrate_server_clock: Optional[bool] = None,
        protocol_probe: Optional[Mapping[str, Any]] = None,
        protocol_action: Optional[Mapping[str, Any]] = None,
        script_name: Optional[str] = None,
        script_pipeline: Optional[Mapping[str, Any]] = None,
        script_vars: Optional[Mapping[str, str]] = None,
    ) -> dict[str, Any]:
        """``POST /v1/schedules`` — Starts a scheduled countdown or restock watch-and-order task.

        Accepts standard watch fields inside ``request`` and optional Wave E/F turbo,
        hybrid, or script-pipeline extensions either inside ``request`` or via keyword arguments:

        - ``execution_profile``: ``"standard_browser"``, ``"turbo_browser"``,
          ``"hybrid_protocol"``, or ``"script_pipeline"``
        - ``calibrate_server_clock``: enable HTTP ``Date`` header clock-offset calibration
        - ``protocol_probe``: declarative HTTP probe spec (``url``, ``method``, ``headers``,
          ``match_json_path``, ``match_contains``, ``absent_contains``, ``respect_etag``)
        - ``protocol_action``: declarative pre-payment HTTP action spec (``url``, ``method``,
          ``headers``, ``body``, ``extract_checkout_url_json_path``,
          ``extract_order_id_json_path``, ``expected_status_min``, ``expected_status_max``)
        - ``script_name``: registered script name for ``script_pipeline`` schedules
        - ``script_pipeline``: inline ``ProtocolPipelineSpec`` for ``script_pipeline`` schedules
        - ``script_vars``: runtime template variables passed to the script or pipeline
        """
        body = dict(request)
        if execution_profile is not None:
            body["execution_profile"] = execution_profile
        if calibrate_server_clock is not None:
            body["calibrate_server_clock"] = calibrate_server_clock
        if protocol_probe is not None:
            body["protocol_probe"] = dict(protocol_probe)
        if protocol_action is not None:
            body["protocol_action"] = dict(protocol_action)
        if script_name is not None:
            body["script_name"] = script_name
        if script_pipeline is not None:
            body["script_pipeline"] = _normalize_protocol_pipeline(script_pipeline)
        elif isinstance(body.get("script_pipeline"), Mapping):
            body["script_pipeline"] = _normalize_protocol_pipeline(
                body["script_pipeline"]
            )
        if script_vars is not None:
            body["script_vars"] = dict(script_vars)
        data = await self._transport.request("POST", "/v1/schedules", body=body)
        return dict(_expect_mapping(data, "POST /v1/schedules"))

    async def list_schedules(self) -> list[dict[str, Any]]:
        """``GET /v1/schedules`` — Lists all scheduled watch-and-order tasks."""
        data = await self._transport.request("GET", "/v1/schedules")
        items = _unwrap_collection(data, "schedules", "GET /v1/schedules")
        return [dict(_expect_mapping(item, "GET /v1/schedules")) for item in items]

    async def get_schedule(self, schedule_id: str) -> dict[str, Any]:
        """``GET /v1/schedules/{id}`` — Inspects live status of a scheduled task."""
        encoded = encode_path_segment(schedule_id, "schedule_id")
        path = f"/v1/schedules/{encoded}"
        data = await self._transport.request("GET", path)
        return dict(_expect_mapping(data, f"GET {path}"))

    async def trigger_schedule(self, schedule_id: str) -> dict[str, Any]:
        """``POST /v1/schedules/{id}/trigger`` — Manually triggers a waiting scheduled task."""
        encoded = encode_path_segment(schedule_id, "schedule_id")
        path = f"/v1/schedules/{encoded}/trigger"
        data = await self._transport.request("POST", path)
        return dict(_expect_mapping(data, f"POST {path}"))

    async def complete_schedule(
        self,
        schedule_id: str,
        *,
        note: Optional[str] = None,
        resume_after_verification: bool = False,
    ) -> dict[str, Any]:
        """``POST /v1/schedules/{id}/complete`` — Completes or resumes a human-paused task."""
        encoded = encode_path_segment(schedule_id, "schedule_id")
        path = f"/v1/schedules/{encoded}/complete"
        body: dict[str, Any] = {"resume_after_verification": resume_after_verification}
        if note is not None:
            body["note"] = note
        data = await self._transport.request("POST", path, body=body)
        return dict(_expect_mapping(data, f"POST {path}"))

    async def cancel_schedule(self, schedule_id: str) -> dict[str, Any]:
        """``DELETE /v1/schedules/{id}`` — Cancels and removes a scheduled task."""
        encoded = encode_path_segment(schedule_id, "schedule_id")
        path = f"/v1/schedules/{encoded}"
        data = await self._transport.request("DELETE", path)
        return dict(_expect_mapping(data, f"DELETE {path}"))

    # ------------------------------------------------------------------
    # Zero-Disruption OTA Auto-Update & Config Hot-Reload (`/v1/system/*`)
    # ------------------------------------------------------------------

    async def get_update_status(self) -> dict[str, Any]:
        """``GET /v1/system/update/status`` — Retrieves live OTA updater state and rollback readiness."""
        data = await self._transport.request("GET", "/v1/system/update/status")
        return dict(_expect_mapping(data, "GET /v1/system/update/status"))

    async def check_update(
        self,
        *,
        channel: Optional[str] = None,
        manifest_url: Optional[str] = None,
    ) -> dict[str, Any]:
        """``POST /v1/system/update/check`` — Checks the OTA manifest for a newer release."""
        body: dict[str, Any] = {}
        if channel is not None:
            body["channel"] = channel
        if manifest_url is not None:
            body["manifest_url"] = manifest_url
        data = await self._transport.request("POST", "/v1/system/update/check", body=body)
        return dict(_expect_mapping(data, "POST /v1/system/update/check"))

    async def stage_update(
        self,
        *,
        version: Optional[str] = None,
        artifact_url: Optional[str] = None,
        sha256: Optional[str] = None,
        signature_b64: Optional[str] = None,
        manifest_url: Optional[str] = None,
        public_key_b64: Optional[str] = None,
    ) -> dict[str, Any]:
        """``POST /v1/system/update/stage`` — Downloads and verifies (SHA-256 + Ed25519) an OTA release."""
        body: dict[str, Any] = {}
        if version is not None:
            body["version"] = version
        if artifact_url is not None:
            body["artifact_url"] = artifact_url
        if sha256 is not None:
            body["sha256"] = sha256
        if signature_b64 is not None:
            body["signature_b64"] = signature_b64
        if manifest_url is not None:
            body["manifest_url"] = manifest_url
        if public_key_b64 is not None:
            body["public_key_b64"] = public_key_b64
        data = await self._transport.request("POST", "/v1/system/update/stage", body=body)
        return dict(_expect_mapping(data, "POST /v1/system/update/stage"))

    async def apply_update(
        self,
        *,
        defer_while_busy: Optional[bool] = None,
        force: Optional[bool] = None,
        dry_run: Optional[bool] = None,
    ) -> dict[str, Any]:
        """``POST /v1/system/update/apply`` — Applies a staged OTA update with busy-session deferral."""
        body: dict[str, Any] = {}
        if defer_while_busy is not None:
            body["defer_while_busy"] = defer_while_busy
        if force is not None:
            body["force"] = force
        if dry_run is not None:
            body["dry_run"] = dry_run
        data = await self._transport.request("POST", "/v1/system/update/apply", body=body)
        return dict(_expect_mapping(data, "POST /v1/system/update/apply"))

    async def rollback_update(self) -> dict[str, Any]:
        """``POST /v1/system/update/rollback`` — Rolls back to the previous backed-up binary set."""
        data = await self._transport.request("POST", "/v1/system/update/rollback", body={})
        return dict(_expect_mapping(data, "POST /v1/system/update/rollback"))

    async def reload_config(
        self,
        *,
        config_path: Optional[str] = None,
        enclaves_dir: Optional[str] = None,
    ) -> dict[str, Any]:
        """``POST /v1/system/reload`` — Hot-reloads daemon configuration, Enclave policies, and scripts."""
        body: dict[str, Any] = {}
        if config_path is not None:
            body["config_path"] = config_path
        if enclaves_dir is not None:
            body["enclaves_dir"] = enclaves_dir
        data = await self._transport.request("POST", "/v1/system/reload", body=body)
        return dict(_expect_mapping(data, "POST /v1/system/reload"))

    async def get_update_policy(self) -> dict[str, Any]:
        """``GET /v1/system/update/policy`` — Retrieves the background Auto-OTA policy."""
        data = await self._transport.request("GET", "/v1/system/update/policy")
        return dict(_expect_mapping(data, "GET /v1/system/update/policy"))

    async def set_update_policy(
        self,
        policy: Optional[Mapping[str, Any]] = None,
        *,
        enabled: Optional[bool] = None,
        check_interval_secs: Optional[int] = None,
        auto_stage: Optional[bool] = None,
        auto_apply_when_idle: Optional[bool] = None,
        channel: Optional[str] = None,
        manifest_url: Any = _UNSET,
        require_ed25519_signature: Optional[bool] = None,
    ) -> dict[str, Any]:
        """``POST /v1/system/update/policy`` — Updates the background Auto-OTA policy."""
        body = _build_update_policy_payload(
            policy,
            enabled=enabled,
            check_interval_secs=check_interval_secs,
            auto_stage=auto_stage,
            auto_apply_when_idle=auto_apply_when_idle,
            channel=channel,
            manifest_url=manifest_url,
            require_ed25519_signature=require_ed25519_signature,
        )
        data = await self._transport.request(
            "POST", "/v1/system/update/policy", body=body
        )
        return dict(_expect_mapping(data, "POST /v1/system/update/policy"))

    # ------------------------------------------------------------------
    # Zero-Browser Script Engine & Multi-Step Protocol Pipelines
    # ------------------------------------------------------------------

    async def list_scripts(self) -> list[dict[str, Any]]:
        """``GET /v1/scripts`` — Lists registered zero-browser scripts and protocol pipelines."""
        data = await self._transport.request("GET", "/v1/scripts")
        items = _unwrap_collection(data, "scripts", "GET /v1/scripts")
        return [dict(_expect_mapping(item, "GET /v1/scripts")) for item in items]

    async def get_script(self, name: str) -> dict[str, Any]:
        """``GET /v1/scripts/{name}`` — Fetches a registered script or protocol pipeline by name."""
        encoded = encode_path_segment(name, "name")
        path = f"/v1/scripts/{encoded}"
        data = await self._transport.request("GET", path)
        return dict(_expect_mapping(data, f"GET {path}"))

    async def save_script(
        self,
        name: Union[str, Mapping[str, Any], None] = None,
        *,
        kind: Optional[str] = None,
        description: Any = _UNSET,
        content: Any = _UNSET,
        pipeline: Any = _UNSET,
        tags: Optional[Sequence[str]] = None,
    ) -> dict[str, Any]:
        """``POST /v1/scripts`` — Creates or updates a script or protocol pipeline in the registry."""
        body = _build_save_script_payload(
            name,
            kind=kind,
            description=description,
            content=content,
            pipeline=pipeline,
            tags=tags,
        )
        data = await self._transport.request("POST", "/v1/scripts", body=body)
        return dict(_expect_mapping(data, "POST /v1/scripts"))

    async def delete_script(self, name: str) -> dict[str, Any]:
        """``DELETE /v1/scripts/{name}`` — Deletes a registered script by name."""
        encoded = encode_path_segment(name, "name")
        path = f"/v1/scripts/{encoded}"
        data = await self._transport.request("DELETE", path)
        return dict(_expect_mapping(data, f"DELETE {path}"))

    async def run_script(
        self,
        request: Optional[Mapping[str, Any]] = None,
        *,
        script_name: Optional[str] = None,
        kind: Optional[str] = None,
        content: Optional[str] = None,
        pipeline: Optional[Mapping[str, Any]] = None,
        enclave: Optional[str] = None,
        source_hand_id: Optional[str] = None,
        vars: Optional[Mapping[str, str]] = None,
        timeout_ms: Optional[int] = None,
        materialize_browser_on_handoff: Optional[bool] = None,
        notify_desktop: Optional[bool] = None,
    ) -> dict[str, Any]:
        """``POST /v1/hands/script/run`` — Executes a zero-browser script or ProtocolPipeline."""
        body = _build_run_script_payload(
            request,
            script_name=script_name,
            kind=kind,
            content=content,
            pipeline=pipeline,
            enclave=enclave,
            source_hand_id=source_hand_id,
            vars=vars,
            timeout_ms=timeout_ms,
            materialize_browser_on_handoff=materialize_browser_on_handoff,
            notify_desktop=notify_desktop,
        )
        data = await self._transport.request(
            "POST", "/v1/hands/script/run", body=body
        )
        return dict(_expect_mapping(data, "POST /v1/hands/script/run"))

    # ------------------------------------------------------------------
    # Wave G: Zero-Browser Script Recorder (`/v1/hands/{id}/record/*`)
    # ------------------------------------------------------------------

    async def start_script_recording(
        self,
        hand_id: str,
        request: Optional[Union[StartScriptRecordingRequest, Mapping[str, Any]]] = None,
        *,
        include_hosts: Optional[Sequence[str]] = None,
        ignore_static_assets: Optional[bool] = None,
        max_entries: Optional[int] = None,
    ) -> ScriptRecordingStatus:
        """``POST /v1/hands/{id}/record/start`` — Starts capturing HTTP exchanges on a Hand."""
        encoded = encode_path_segment(hand_id, "hand_id")
        path = f"/v1/hands/{encoded}/record/start"
        body = _build_start_script_recording_payload(
            request,
            include_hosts=include_hosts,
            ignore_static_assets=ignore_static_assets,
            max_entries=max_entries,
        )
        data = await self._transport.request("POST", path, body=body)
        return ScriptRecordingStatus.from_dict(_expect_mapping(data, f"POST {path}"))

    async def get_script_recording_status(self, hand_id: str) -> ScriptRecordingStatus:
        """``GET /v1/hands/{id}/record/status`` — Retrieves live recording status and captured exchanges."""
        encoded = encode_path_segment(hand_id, "hand_id")
        path = f"/v1/hands/{encoded}/record/status"
        data = await self._transport.request("GET", path)
        return ScriptRecordingStatus.from_dict(_expect_mapping(data, f"GET {path}"))

    async def stop_script_recording(
        self,
        hand_id: str,
        request: Optional[Union[StopScriptRecordingRequest, Mapping[str, Any]]] = None,
        *,
        script_name: Optional[str] = None,
        description: Optional[str] = None,
        save_script: Optional[bool] = None,
        save_cookies_to_vault: Optional[bool] = None,
        vault_session_key: Optional[str] = None,
        min_status: Optional[int] = None,
        max_status: Optional[int] = None,
    ) -> StopScriptRecordingResponse:
        """``POST /v1/hands/{id}/record/stop`` — Stops recording and synthesizes a zero-browser pipeline."""
        encoded = encode_path_segment(hand_id, "hand_id")
        path = f"/v1/hands/{encoded}/record/stop"
        body = _build_stop_script_recording_payload(
            request,
            script_name=script_name,
            description=description,
            save_script=save_script,
            save_cookies_to_vault=save_cookies_to_vault,
            vault_session_key=vault_session_key,
            min_status=min_status,
            max_status=max_status,
        )
        data = await self._transport.request("POST", path, body=body)
        return StopScriptRecordingResponse.from_dict(
            _expect_mapping(data, f"POST {path}")
        )

    # ------------------------------------------------------------------
    # Wave L: DevTools Observability (`/v1/hands/{id}/{console,network,screenshot}`)
    # ------------------------------------------------------------------

    async def browser_dialog(self, hand_id: str) -> BrowserDialogStatus:
        """Read the pending JavaScript dialog for a live Chromium Hand."""
        encoded = encode_path_segment(hand_id, "hand_id")
        path = f"/v1/hands/{encoded}/dialog"
        data = await self._transport.request("GET", path)
        return BrowserDialogStatus.from_dict(_expect_mapping(data, f"GET {path}"))

    async def resolve_browser_dialog(
        self,
        hand_id: str,
        dialog_id: str,
        action: BrowserDialogAction,
        *,
        text: Optional[str] = None,
    ) -> BrowserDialogResolution:
        """Explicitly resolve a dialog ID obtained from ``browser_dialog``."""
        encoded = encode_path_segment(hand_id, "hand_id")
        path = f"/v1/hands/{encoded}/dialog"
        body = {"dialog_id": dialog_id, "action": action}
        if text is not None:
            body["text"] = text
        data = await self._transport.request("POST", path, body=body)
        return BrowserDialogResolution.from_dict(_expect_mapping(data, f"POST {path}"))

    async def console_logs(
        self,
        hand_id: str,
        *,
        level: Optional[str] = None,
        limit: Optional[int] = None,
        clear: Optional[bool] = None,
    ) -> ConsoleLogResponse:
        """``GET /v1/hands/{id}/console`` — Retrieves captured browser console log entries."""
        encoded = encode_path_segment(hand_id, "hand_id")
        path = f"/v1/hands/{encoded}/console"
        query: dict[str, Any] = {}
        if level is not None:
            query["level"] = level
        if limit is not None:
            query["limit"] = limit
        if clear is not None:
            query["clear"] = clear
        data = await self._transport.request("GET", path, query=query or None)
        return ConsoleLogResponse.from_dict(_expect_mapping(data, f"GET {path}"))

    async def network_logs(
        self,
        hand_id: str,
        *,
        status_min: Optional[int] = None,
        url_contains: Optional[str] = None,
        failed_only: Optional[bool] = None,
        limit: Optional[int] = None,
        clear: Optional[bool] = None,
    ) -> NetworkLogResponse:
        """``GET /v1/hands/{id}/network`` — Retrieves captured browser network request entries."""
        encoded = encode_path_segment(hand_id, "hand_id")
        path = f"/v1/hands/{encoded}/network"
        query: dict[str, Any] = {}
        if status_min is not None:
            query["status_min"] = status_min
        if url_contains is not None:
            query["url_contains"] = url_contains
        if failed_only is not None:
            query["failed_only"] = failed_only
        if limit is not None:
            query["limit"] = limit
        if clear is not None:
            query["clear"] = clear
        data = await self._transport.request("GET", path, query=query or None)
        return NetworkLogResponse.from_dict(_expect_mapping(data, f"GET {path}"))

    async def network_detail(
        self,
        hand_id: str,
        request_id: str,
        *,
        include_body: bool = False,
    ) -> NetworkDetailResponse:
        """Retrieves a retained request and optionally its bounded text response."""
        encoded = encode_path_segment(hand_id, "hand_id")
        path = f"/v1/hands/{encoded}/network/detail"
        query = {"request_id": request_id, "include_body": include_body}
        data = await self._transport.request("GET", path, query=query)
        return NetworkDetailResponse.from_dict(_expect_mapping(data, f"GET {path}"))

    async def browser_downloads(self, hand_id: str) -> BrowserDownloadList:
        """List the Hand's retained download metadata."""
        path = _browser_download_path(hand_id)
        data = await self._transport.request("GET", path)
        return BrowserDownloadList.from_dict(_expect_mapping(data, f"GET {path}"))

    async def browser_download_status(self, hand_id: str, download_id: str) -> BrowserDownload:
        """Read the status of a download scoped to the Hand."""
        path = _browser_download_path(hand_id, download_id)
        data = await self._transport.request("GET", path)
        return BrowserDownload.from_dict(_expect_mapping(data, f"GET {path}"))

    async def control_browser_download(
        self, hand_id: str, command: Mapping[str, str],
    ) -> BrowserDownload:
        """Enable or cancel a controlled download."""
        path = _browser_download_path(hand_id)
        data = await self._transport.request("POST", path, body=dict(command))
        return BrowserDownload.from_dict(_expect_mapping(data, f"POST {path}"))

    async def browser_download_content(self, hand_id: str, download_id: str) -> bytes:
        """Read the exact bytes of a completed download."""
        path = _browser_download_path(hand_id, download_id) + "/content"
        data = await self._transport.request("GET", path)
        return _decode_browser_download(_expect_mapping(data, f"GET {path}"))

    async def capture_screenshot(
        self,
        hand_id: str,
        request: Optional[Union[ScreenshotRequest, Mapping[str, Any]]] = None,
        *,
        full_page: Optional[bool] = None,
        format: Optional[str] = None,
        quality: Optional[int] = None,
        selector: Optional[str] = None,
    ) -> ScreenshotResponse:
        """``POST /v1/hands/{id}/screenshot`` — Captures a viewport, full-page, or selector-scoped screenshot."""
        encoded = encode_path_segment(hand_id, "hand_id")
        path = f"/v1/hands/{encoded}/screenshot"
        body = _build_screenshot_payload(
            request,
            full_page=full_page,
            format=format,
            quality=quality,
            selector=selector,
        )
        data = await self._transport.request("POST", path, body=body)
        return ScreenshotResponse.from_dict(_expect_mapping(data, f"POST {path}"))

    async def capture_pdf(
        self,
        hand_id: str,
        request: Optional[Union[PdfExportRequest, Mapping[str, Any]]] = None,
        *,
        landscape: Optional[bool] = None,
        print_background: Optional[bool] = None,
        scale: Optional[float] = None,
        page_ranges: Optional[str] = None,
        prefer_css_page_size: Optional[bool] = None,
    ) -> PdfExportResponse:
        """``POST /v1/hands/{id}/pdf`` — Exports the current page of a Hand as a PDF document."""
        encoded = encode_path_segment(hand_id, "hand_id")
        path = f"/v1/hands/{encoded}/pdf"
        body = _build_pdf_payload(
            request,
            landscape=landscape,
            print_background=print_background,
            scale=scale,
            page_ranges=page_ranges,
            prefer_css_page_size=prefer_css_page_size,
        )
        data = await self._transport.request("POST", path, body=body)
        return PdfExportResponse.from_dict(_expect_mapping(data, f"POST {path}"))

    screenshot = capture_screenshot
    pdf = capture_pdf
    subscribe_screencast = stream_hand_screencast


__all__ = ["AsyncSahasraClient"]
