"""Synchronous client for the Sahasra Control Plane (`sahasrad`) `/v1` API."""

from __future__ import annotations

import base64
import binascii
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
    ActivateLicenseRequest,
    ActRequest,
    ActResponse,
    ExecuteRequest,
    ExecuteResponse,
    ExecutionProgress,
    _validate_operation_id,
    _check_action_options,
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
from .ws import subscribe_events as _ws_subscribe_events
from .ws import subscribe_screencast as _ws_subscribe_screencast


def _serialize_item(value: Any) -> Any:
    to_dict = getattr(value, "to_dict", None)
    if callable(to_dict):
        return to_dict()
    if isinstance(value, Mapping):
        return dict(value)
    return value


def _browser_download_path(hand_id: str, download_id: Optional[str] = None) -> str:
    path = f"/v1/hands/{encode_path_segment(hand_id, 'hand_id')}/downloads"
    if download_id is not None:
        path += f"/{encode_path_segment(download_id, 'download_id')}"
    return path


def _decode_browser_download(data: Mapping[str, Any]) -> bytes:
    max_bytes = 8 * 1024 * 1024
    size, base64_data = data.get("byte_len"), data.get("data_b64")
    if (
        type(size) is int and 0 <= size <= max_bytes
        and isinstance(base64_data, str) and len(base64_data) <= ((max_bytes + 2) // 3) * 4
    ):
        try:
            decoded = base64.b64decode(base64_data, validate=True)
        except (binascii.Error, ValueError):
            pass
        else:
            if len(decoded) == size:
                return decoded
    raise SahasraApiError("PROTOCOL_ERROR", "Invalid browser download payload", http_status=502)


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
    if isinstance(actions, ExecuteRequest) or (
        isinstance(actions, Mapping) and "actions" in actions and set(actions) != {"actions"}
    ):
        raise SahasraApiError(
            "INVALID_CONFIG", "Use execute for execution guards and operation IDs", http_status=400
        )
    if isinstance(actions, ActRequest):
        steps = actions.actions
    elif isinstance(actions, Mapping):
        steps = actions["actions"] if "actions" in actions else [actions]
    else:
        steps = [_serialize_item(step) for step in actions]
    _check_action_options(steps)
    return {"actions": [dict(step) for step in steps]}


def _execution_hand_path(hand_id: str) -> str:
    if (
        not isinstance(hand_id, str) or not hand_id.strip()
        or hand_id.strip() == "." or any(part in hand_id for part in ("..", "/", "\\"))
        or any(ord(c) < 32 or 127 <= ord(c) < 160 for c in hand_id)
    ):
        raise SahasraApiError("INVALID_CONFIG", "Invalid hand_id", http_status=400)
    return f"/v1/hands/{encode_path_segment(hand_id.strip(), 'hand_id')}"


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


def _build_invoke_api_hand_payload(
    request: Union[InvokeApiHandRequest, ApiRequestSpec, Mapping[str, Any]],
    *,
    enclave: Optional[str],
    hand_id: Optional[str],
) -> dict[str, Any]:
    if isinstance(request, InvokeApiHandRequest):
        payload = request.to_dict()
        if enclave is not None:
            payload["enclave"] = enclave
        if hand_id is not None:
            payload["hand_id"] = hand_id
        return payload
    if isinstance(request, ApiRequestSpec):
        return InvokeApiHandRequest(
            request=request,
            enclave=enclave,
            hand_id=hand_id,
        ).to_dict()
    if isinstance(request, Mapping):
        if "request" in request and isinstance(
            request["request"], (Mapping, ApiRequestSpec)
        ):
            nested = request["request"]
            payload = {k: v for k, v in request.items() if v is not None}
            payload["request"] = (
                nested.to_dict()
                if isinstance(nested, ApiRequestSpec)
                else ApiRequestSpec.from_dict(nested).to_dict()
            )
            if enclave is not None:
                payload["enclave"] = enclave
            if hand_id is not None:
                payload["hand_id"] = hand_id
            return payload
        return InvokeApiHandRequest(
            request=ApiRequestSpec.from_dict(request),
            enclave=enclave,
            hand_id=hand_id,
        ).to_dict()
    raise SahasraApiError(
        "INVALID_CONFIG",
        f"Unsupported ApiHand request specification: {type(request).__name__}",
        http_status=0,
    )


def _build_call_mcp_hand_payload(
    tool_name: Union[str, CallMcpHandRequest, Mapping[str, Any]],
    arguments: Any,
    *,
    enclave: Optional[str],
    hand_id: Optional[str],
    server_command: Optional[str],
    server_args: Optional[Sequence[str]],
    allowed_tools: Optional[Sequence[str]],
    mock: Optional[bool],
) -> dict[str, Any]:
    if isinstance(tool_name, CallMcpHandRequest):
        payload = tool_name.to_dict()
    elif isinstance(tool_name, Mapping):
        payload = {k: v for k, v in tool_name.items() if v is not None}
    else:
        return CallMcpHandRequest(
            tool_name=tool_name,
            arguments=arguments,
            enclave=enclave,
            hand_id=hand_id,
            server_command=server_command,
            server_args=list(server_args) if server_args is not None else None,
            allowed_tools=list(allowed_tools) if allowed_tools is not None else None,
            mock=mock,
        ).to_dict()

    if arguments is not None:
        payload["arguments"] = arguments
    if enclave is not None:
        payload["enclave"] = enclave
    if hand_id is not None:
        payload["hand_id"] = hand_id
    if server_command is not None:
        payload["server_command"] = server_command
    if server_args is not None:
        payload["server_args"] = list(server_args)
    if allowed_tools is not None:
        payload["allowed_tools"] = list(allowed_tools)
    if mock is not None:
        payload["mock"] = mock
    return payload


def _build_run_desktop_action_payload(
    action: Union[RunDesktopActionRequest, Mapping[str, Any]],
    *,
    enclave: Optional[str],
    hand_id: Optional[str],
    approved: Optional[bool],
    use_mock: Optional[bool],
) -> dict[str, Any]:
    if isinstance(action, RunDesktopActionRequest):
        payload = action.to_dict()
        if enclave is not None:
            payload["enclave"] = enclave
        if hand_id is not None:
            payload["hand_id"] = hand_id
        if approved is not None:
            payload["approved"] = approved
        if use_mock is not None:
            payload["use_mock"] = use_mock
        return payload
    if isinstance(action, Mapping):
        if "action" in action and isinstance(action["action"], Mapping):
            payload = {k: v for k, v in action.items() if v is not None}
            payload["action"] = dict(action["action"])
            if enclave is not None:
                payload["enclave"] = enclave
            if hand_id is not None:
                payload["hand_id"] = hand_id
            if approved is not None:
                payload["approved"] = approved
            if use_mock is not None:
                payload["use_mock"] = use_mock
            return payload
        return RunDesktopActionRequest(
            action=dict(action),
            enclave=enclave,
            hand_id=hand_id,
            approved=approved,
            use_mock=use_mock,
        ).to_dict()
    raise SahasraApiError(
        "INVALID_CONFIG",
        f"Unsupported desktop action specification: {type(action).__name__}",
        http_status=0,
    )


def _build_license_key_payload(
    license_key: Union[str, ActivateLicenseRequest, VerifyLicenseRequest, Mapping[str, Any]],
) -> dict[str, Any]:
    if isinstance(license_key, (ActivateLicenseRequest, VerifyLicenseRequest)):
        return license_key.to_dict()
    if isinstance(license_key, Mapping):
        return dict(license_key)
    if isinstance(license_key, str):
        return {"license_key": license_key}
    raise SahasraApiError(
        "INVALID_CONFIG",
        f"Unsupported license_key specification: {type(license_key).__name__}",
        http_status=0,
    )


def _build_mint_rbac_token_payload(
    principal: Union[str, MintRbacTokenRequest, Mapping[str, Any]],
    role: RbacRole,
    *,
    allowed_enclaves: Optional[Sequence[str]],
    ttl_secs: Optional[int],
) -> dict[str, Any]:
    if isinstance(principal, MintRbacTokenRequest):
        payload = principal.to_dict()
        if allowed_enclaves is not None:
            payload["allowed_enclaves"] = list(allowed_enclaves)
        if ttl_secs is not None:
            payload["ttl_secs"] = ttl_secs
        return payload
    if isinstance(principal, Mapping):
        payload = {k: v for k, v in principal.items() if v is not None}
        if allowed_enclaves is not None:
            payload["allowed_enclaves"] = list(allowed_enclaves)
        if ttl_secs is not None:
            payload["ttl_secs"] = ttl_secs
        return payload
    return MintRbacTokenRequest(
        principal=principal,
        role=role,
        allowed_enclaves=(
            list(allowed_enclaves) if allowed_enclaves is not None else None
        ),
        ttl_secs=ttl_secs,
    ).to_dict()


def _build_register_fleet_node_payload(
    node: Union[None, str, RegisterFleetNodeRequest, CloudNodeSpec, Mapping[str, Any]],
    *,
    node_id: Optional[str],
    region: Optional[str],
    endpoint_url: Optional[str],
    total_ram_mb: Optional[int],
    max_hands: Optional[int],
    used_ram_mb: Optional[int],
    active_hands: Optional[int],
    supported_engines: Optional[Sequence[str]],
    health: Optional[CloudNodeHealth],
    labels: Optional[Mapping[str, str]],
) -> dict[str, Any]:
    if isinstance(node, RegisterFleetNodeRequest):
        payload = node.to_dict()
    elif isinstance(node, CloudNodeSpec):
        payload = RegisterFleetNodeRequest(
            node_id=node.node_id,
            region=node.region,
            endpoint_url=node.endpoint_url,
            total_ram_mb=node.total_ram_mb,
            max_hands=node.max_hands,
            used_ram_mb=node.used_ram_mb,
            active_hands=node.active_hands,
            supported_engines=list(node.supported_engines),
            health=node.health,
            labels=dict(node.labels),
        ).to_dict()
    elif isinstance(node, Mapping):
        payload = {k: v for k, v in node.items() if v is not None}
    else:
        resolved_node_id = node if isinstance(node, str) else node_id
        missing = [
            field_name
            for field_name, val in (
                ("node_id", resolved_node_id),
                ("region", region),
                ("endpoint_url", endpoint_url),
                ("total_ram_mb", total_ram_mb),
                ("max_hands", max_hands),
            )
            if val is None
        ]
        if missing:
            raise SahasraApiError(
                "INVALID_CONFIG",
                f"register_fleet_node missing required fields: {', '.join(missing)}",
                http_status=0,
            )
        assert resolved_node_id is not None
        assert region is not None
        assert endpoint_url is not None
        assert total_ram_mb is not None
        assert max_hands is not None
        return RegisterFleetNodeRequest(
            node_id=resolved_node_id,
            region=region,
            endpoint_url=endpoint_url,
            total_ram_mb=total_ram_mb,
            max_hands=max_hands,
            used_ram_mb=used_ram_mb,
            active_hands=active_hands,
            supported_engines=(
                list(supported_engines) if supported_engines is not None else None  # type: ignore[arg-type]
            ),
            health=health,
            labels=dict(labels) if labels is not None else None,
        ).to_dict()

    if node_id is not None:
        payload["node_id"] = node_id
    if region is not None:
        payload["region"] = region
    if endpoint_url is not None:
        payload["endpoint_url"] = endpoint_url
    if total_ram_mb is not None:
        payload["total_ram_mb"] = total_ram_mb
    if max_hands is not None:
        payload["max_hands"] = max_hands
    if used_ram_mb is not None:
        payload["used_ram_mb"] = used_ram_mb
    if active_hands is not None:
        payload["active_hands"] = active_hands
    if supported_engines is not None:
        payload["supported_engines"] = list(supported_engines)
    if health is not None:
        payload["health"] = health
    if labels is not None:
        payload["labels"] = dict(labels)
    return payload


def _build_plan_fleet_placement_payload(
    estimated_ram_mb: Union[int, PlanFleetPlacementRequest, Mapping[str, Any]],
    *,
    enclave: Optional[str],
    mode: Optional[OverflowMode],
    preferred_region: Optional[str],
) -> dict[str, Any]:
    if isinstance(estimated_ram_mb, PlanFleetPlacementRequest):
        payload = estimated_ram_mb.to_dict()
        if enclave is not None:
            payload["enclave"] = enclave
        if mode is not None:
            payload["mode"] = mode
        if preferred_region is not None:
            payload["preferred_region"] = preferred_region
        return payload
    if isinstance(estimated_ram_mb, Mapping):
        payload = {k: v for k, v in estimated_ram_mb.items() if v is not None}
        if enclave is not None:
            payload["enclave"] = enclave
        if mode is not None:
            payload["mode"] = mode
        if preferred_region is not None:
            payload["preferred_region"] = preferred_region
        return payload
    if isinstance(estimated_ram_mb, bool) or not isinstance(estimated_ram_mb, int):
        raise SahasraApiError(
            "INVALID_CONFIG",
            f"estimated_ram_mb must be an integer, got {type(estimated_ram_mb).__name__}",
            http_status=0,
        )
    return PlanFleetPlacementRequest(
        estimated_ram_mb=estimated_ram_mb,
        enclave=enclave,
        mode=mode,
        preferred_region=preferred_region,
    ).to_dict()


_UNSET: Any = object()


def _build_save_script_payload(
    name: Union[str, Mapping[str, Any], None] = None,
    *,
    kind: Optional[str] = None,
    description: Any = _UNSET,
    content: Any = _UNSET,
    pipeline: Any = _UNSET,
    tags: Optional[Sequence[str]] = None,
) -> dict[str, Any]:
    if isinstance(name, Mapping):
        payload: dict[str, Any] = dict(name)
    elif isinstance(name, str):
        payload = {"name": name}
    elif name is None:
        payload = {}
    else:
        raise SahasraApiError(
            "INVALID_CONFIG",
            f"save_script name must be a string or mapping, got {type(name).__name__}",
            http_status=0,
        )

    if kind is not None:
        payload["kind"] = kind
    if description is not _UNSET:
        payload["description"] = description
    if content is not _UNSET:
        payload["content"] = content
    if pipeline is not _UNSET:
        payload["pipeline"] = (
            _normalize_protocol_pipeline(pipeline)
            if isinstance(pipeline, Mapping)
            else pipeline
        )
    elif isinstance(payload.get("pipeline"), Mapping):
        payload["pipeline"] = _normalize_protocol_pipeline(payload["pipeline"])
    if tags is not None:
        payload["tags"] = list(tags)

    resolved_name = payload.get("name")
    if not isinstance(resolved_name, str) or not resolved_name.strip():
        raise SahasraApiError(
            "INVALID_CONFIG",
            "save_script requires a non-empty `name`",
            http_status=0,
        )
    resolved_kind = payload.get("kind")
    if not isinstance(resolved_kind, str) or not resolved_kind.strip():
        raise SahasraApiError(
            "INVALID_CONFIG",
            "save_script requires a non-empty `kind`",
            http_status=0,
        )
    return payload


def _build_run_script_payload(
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
    if request is not None and not isinstance(request, Mapping):
        raise SahasraApiError(
            "INVALID_CONFIG",
            f"run_script request must be a mapping, got {type(request).__name__}",
            http_status=0,
        )
    payload: dict[str, Any] = dict(request) if request is not None else {}
    if script_name is not None:
        payload["script_name"] = script_name
    if kind is not None:
        payload["kind"] = kind
    if content is not None:
        payload["content"] = content
    if pipeline is not None:
        payload["pipeline"] = _normalize_protocol_pipeline(pipeline)
    elif isinstance(payload.get("pipeline"), Mapping):
        payload["pipeline"] = _normalize_protocol_pipeline(payload["pipeline"])
    if enclave is not None:
        payload["enclave"] = enclave
    if source_hand_id is not None:
        payload["source_hand_id"] = source_hand_id
    if vars is not None:
        payload["vars"] = dict(vars)
    if timeout_ms is not None:
        payload["timeout_ms"] = timeout_ms
    if materialize_browser_on_handoff is not None:
        payload["materialize_browser_on_handoff"] = materialize_browser_on_handoff
    if notify_desktop is not None:
        payload["notify_desktop"] = notify_desktop
    return payload


def _build_start_script_recording_payload(
    request: Optional[Union[StartScriptRecordingRequest, Mapping[str, Any]]] = None,
    *,
    include_hosts: Optional[Sequence[str]] = None,
    ignore_static_assets: Optional[bool] = None,
    max_entries: Optional[int] = None,
) -> dict[str, Any]:
    if isinstance(request, StartScriptRecordingRequest):
        payload: dict[str, Any] = request.to_dict()
    elif isinstance(request, Mapping):
        payload = {k: v for k, v in request.items() if v is not None}
    elif request is None:
        payload = {}
    else:
        raise SahasraApiError(
            "INVALID_CONFIG",
            f"start_script_recording request must be a StartScriptRecordingRequest or mapping, got {type(request).__name__}",
            http_status=0,
        )

    if include_hosts is not None:
        payload["include_hosts"] = list(include_hosts)
    if ignore_static_assets is not None:
        payload["ignore_static_assets"] = ignore_static_assets
    if max_entries is not None:
        payload["max_entries"] = max_entries
    return payload


def _build_stop_script_recording_payload(
    request: Optional[Union[StopScriptRecordingRequest, Mapping[str, Any]]] = None,
    *,
    script_name: Optional[str] = None,
    description: Optional[str] = None,
    save_script: Optional[bool] = None,
    save_cookies_to_vault: Optional[bool] = None,
    vault_session_key: Optional[str] = None,
    min_status: Optional[int] = None,
    max_status: Optional[int] = None,
) -> dict[str, Any]:
    if isinstance(request, StopScriptRecordingRequest):
        payload: dict[str, Any] = request.to_dict()
    elif isinstance(request, Mapping):
        payload = {k: v for k, v in request.items() if v is not None}
    elif request is None:
        payload = {}
    else:
        raise SahasraApiError(
            "INVALID_CONFIG",
            f"stop_script_recording request must be a StopScriptRecordingRequest or mapping, got {type(request).__name__}",
            http_status=0,
        )

    if script_name is not None:
        payload["script_name"] = script_name
    if description is not None:
        payload["description"] = description
    if save_script is not None:
        payload["save_script"] = save_script
    if save_cookies_to_vault is not None:
        payload["save_cookies_to_vault"] = save_cookies_to_vault
    if vault_session_key is not None:
        payload["vault_session_key"] = vault_session_key
    if min_status is not None:
        payload["min_status"] = min_status
    if max_status is not None:
        payload["max_status"] = max_status
    return payload


def _build_update_policy_payload(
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
    if policy is not None and not isinstance(policy, Mapping):
        raise SahasraApiError(
            "INVALID_CONFIG",
            f"set_update_policy policy must be a mapping, got {type(policy).__name__}",
            http_status=0,
        )
    payload: dict[str, Any] = dict(policy) if policy is not None else {}
    if enabled is not None:
        payload["enabled"] = enabled
    if check_interval_secs is not None:
        payload["check_interval_secs"] = check_interval_secs
    if auto_stage is not None:
        payload["auto_stage"] = auto_stage
    if auto_apply_when_idle is not None:
        payload["auto_apply_when_idle"] = auto_apply_when_idle
    if channel is not None:
        payload["channel"] = channel
    if manifest_url is not _UNSET:
        payload["manifest_url"] = manifest_url
    if require_ed25519_signature is not None:
        payload["require_ed25519_signature"] = require_ed25519_signature
    return payload


def _build_screenshot_payload(
    request: Optional[Union[ScreenshotRequest, Mapping[str, Any]]] = None,
    *,
    full_page: Optional[bool] = None,
    format: Optional[str] = None,
    quality: Optional[int] = None,
    selector: Optional[str] = None,
) -> dict[str, Any]:
    if isinstance(request, ScreenshotRequest):
        payload: dict[str, Any] = request.to_dict()
    elif isinstance(request, Mapping):
        payload = {k: v for k, v in request.items() if v is not None}
    elif request is None:
        payload = {}
    else:
        raise SahasraApiError(
            "INVALID_CONFIG",
            f"capture_screenshot request must be a ScreenshotRequest or mapping, got {type(request).__name__}",
            http_status=0,
        )

    if full_page is not None:
        payload["full_page"] = full_page
    if format is not None:
        payload["format"] = format
    if quality is not None:
        payload["quality"] = quality
    if selector is not None:
        payload["selector"] = selector
    return payload


def _build_pdf_payload(
    request: Optional[Union[PdfExportRequest, Mapping[str, Any]]] = None,
    *,
    landscape: Optional[bool] = None,
    print_background: Optional[bool] = None,
    scale: Optional[float] = None,
    page_ranges: Optional[str] = None,
    prefer_css_page_size: Optional[bool] = None,
) -> dict[str, Any]:
    if isinstance(request, PdfExportRequest):
        payload: dict[str, Any] = request.to_dict()
    elif isinstance(request, Mapping):
        payload = {k: v for k, v in request.items() if v is not None}
    elif request is None:
        payload = {}
    else:
        raise SahasraApiError(
            "INVALID_CONFIG",
            f"capture_pdf request must be a PdfExportRequest or mapping, got {type(request).__name__}",
            http_status=0,
        )

    if landscape is not None:
        payload["landscape"] = landscape
    if print_background is not None:
        payload["print_background"] = print_background
    if scale is not None:
        payload["scale"] = scale
    if page_ranges is not None:
        payload["page_ranges"] = page_ranges
    if prefer_css_page_size is not None:
        payload["prefer_css_page_size"] = prefer_css_page_size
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

    def activate_license(
        self,
        license_key: Union[str, ActivateLicenseRequest, Mapping[str, Any]],
    ) -> LicenseStatusResponse:
        """``POST /v1/license/activate`` — Activates an offline Ed25519 license key."""
        payload = _build_license_key_payload(license_key)
        data = self._transport.request("POST", "/v1/license/activate", body=payload)
        return LicenseStatusResponse.from_dict(
            _expect_mapping(data, "POST /v1/license/activate")
        )

    def verify_license(
        self,
        license_key: Union[str, VerifyLicenseRequest, Mapping[str, Any]],
    ) -> LicenseVerifyResponse:
        """``POST /v1/license/verify`` — Verifies a license key without persisting it."""
        payload = _build_license_key_payload(license_key)
        data = self._transport.request("POST", "/v1/license/verify", body=payload)
        return LicenseVerifyResponse.from_dict(
            _expect_mapping(data, "POST /v1/license/verify")
        )

    def get_engine_matrix(self) -> EngineMatrixReport:
        """``GET /v1/engines`` — Probes the host Multi-Engine Capability Matrix."""
        data = self._transport.request("GET", "/v1/engines")
        return EngineMatrixReport.from_dict(_expect_mapping(data, "GET /v1/engines"))

    def list_enclaves(self) -> list[EnclaveConfig]:
        """``GET /v1/enclaves`` — Lists configured Enclave security policies."""
        data = self._transport.request("GET", "/v1/enclaves")
        items = _unwrap_collection(data, "enclaves", "GET /v1/enclaves")
        return [
            EnclaveConfig.from_dict(_expect_mapping(item, "GET /v1/enclaves"))
            for item in items
        ]

    def get_enclave_isolation(self, enclave: str) -> EnclaveIsolationReport:
        """``GET /v1/enclaves/{name}/isolation`` — Retrieves L1/L2/L3 isolation probes, preflight, and plan."""
        encoded = encode_path_segment(enclave, "enclave")
        path = f"/v1/enclaves/{encoded}/isolation"
        data = self._transport.request("GET", path)
        return EnclaveIsolationReport.from_dict(_expect_mapping(data, f"GET {path}"))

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

    def list_tabs(self, hand_id: str) -> HandTabs:
        """Lists page tabs and popups in the Hand's Chromium context."""
        path = f"/v1/hands/{encode_path_segment(hand_id, 'hand_id')}/tabs"
        data = self._transport.request("GET", path)
        return HandTabs.from_dict(_expect_mapping(data, f"GET {path}"))

    def change_tab(self, hand_id: str, request: TabRequest) -> HandTabs:
        """Selects, opens, or closes a page tab owned by the Hand."""
        path = f"/v1/hands/{encode_path_segment(hand_id, 'hand_id')}/tabs"
        data = self._transport.request("POST", path, body=request)
        return HandTabs.from_dict(_expect_mapping(data, f"POST {path}"))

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

    def execute(
        self, hand_id: str, request: Union[ExecuteRequest, Mapping[str, Any]]
    ) -> ExecuteResponse:
        """Execute once. Reconcile an uncertain outcome with get_operation before writing again."""
        path = f"{_execution_hand_path(hand_id)}/execute"
        payload = ExecuteRequest.from_dict(request).to_dict()
        try:
            data = self._transport.request("POST", path, body=payload)
        except SahasraApiError as exc:
            if exc.execution is None or exc.execution.outcome != "not_started":
                exc.retryable = False
            raise
        response = ExecuteResponse.from_dict(_expect_mapping(data, f"POST {path}"))
        response.check_request(payload)
        return response

    def get_operation(self, hand_id: str, operation_id: str) -> ExecutionProgress:
        """Read the operation record without replaying the action."""
        _validate_operation_id(operation_id)
        path = f"{_execution_hand_path(hand_id)}/operations/{operation_id}"
        data = self._transport.request("GET", path)
        progress = ExecutionProgress.from_dict(_expect_mapping(data, f"GET {path}"))
        progress.check_id(operation_id)
        return progress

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
    # Multi-Kind Hands (API, MCP, Desktop)
    # ------------------------------------------------------------------

    def invoke_api_hand(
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
        data = self._transport.request("POST", "/v1/hands/api/invoke", body=payload)
        return ApiResponseResult.from_dict(
            _expect_mapping(data, "POST /v1/hands/api/invoke")
        )

    def call_mcp_hand(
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
        data = self._transport.request("POST", "/v1/hands/mcp/call", body=payload)
        return McpToolCallResult.from_dict(
            _expect_mapping(data, "POST /v1/hands/mcp/call")
        )

    def run_desktop_action(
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
        data = self._transport.request(
            "POST", "/v1/hands/desktop/action", body=payload
        )
        return DesktopActionResult.from_dict(
            _expect_mapping(data, "POST /v1/hands/desktop/action")
        )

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

    def resume_dag_run(
        self,
        run_id: str,
        *,
        concurrency: Optional[int] = None,
    ) -> DagRunSummary:
        """``POST /v1/dags/runs/{id}/resume`` — Resumes a paused or checkpointed DAG run."""
        encoded = encode_path_segment(run_id, "run_id")
        path = f"/v1/dags/runs/{encoded}/resume"
        payload = ResumeDagRunRequest(concurrency=concurrency).to_dict()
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

    def export_audit(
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

        data = self._transport.request("GET", "/v1/audit/export", query=query)
        return AuditExportResponse.from_dict(
            _expect_mapping(data, "GET /v1/audit/export")
        )

    # ------------------------------------------------------------------
    # Team RBAC & Cloud Hybrid Fleet
    # ------------------------------------------------------------------

    def get_rbac_status(self) -> RbacStatusResponse:
        """``GET /v1/rbac/status`` — Retrieves Team RBAC mode, token count, and caller roles."""
        data = self._transport.request("GET", "/v1/rbac/status")
        return RbacStatusResponse.from_dict(
            _expect_mapping(data, "GET /v1/rbac/status")
        )

    def mint_rbac_token(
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
        data = self._transport.request("POST", "/v1/rbac/tokens", body=payload)
        return MintTokenResponse.from_dict(
            _expect_mapping(data, "POST /v1/rbac/tokens")
        )

    def get_fleet_snapshot(self) -> FleetSnapshot:
        """``GET /v1/fleet/nodes`` — Retrieves Cloud Hybrid fleet capacity and node telemetry."""
        data = self._transport.request("GET", "/v1/fleet/nodes")
        return FleetSnapshot.from_dict(_expect_mapping(data, "GET /v1/fleet/nodes"))

    def register_fleet_node(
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
        data = self._transport.request("POST", "/v1/fleet/nodes", body=payload)
        return CloudNodeSpec.from_dict(_expect_mapping(data, "POST /v1/fleet/nodes"))

    def remove_fleet_node(self, node_id: str) -> RemoveFleetNodeResponse:
        """``DELETE /v1/fleet/nodes/{id}`` — Removes a registered Cloud Hybrid worker node."""
        encoded = encode_path_segment(node_id, "node_id")
        path = f"/v1/fleet/nodes/{encoded}"
        data = self._transport.request("DELETE", path)
        return RemoveFleetNodeResponse.from_dict(
            _expect_mapping(data, f"DELETE {path}")
        )

    def plan_fleet_placement(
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
        data = self._transport.request("POST", "/v1/fleet/plan", body=payload)
        return FleetPlacementDecision.from_dict(
            _expect_mapping(data, "POST /v1/fleet/plan")
        )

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

    # ------------------------------------------------------------------
    # Scheduled watch-and-order & human payment handoff
    # ------------------------------------------------------------------

    def create_schedule(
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
        data = self._transport.request("POST", "/v1/schedules", body=body)
        return dict(_expect_mapping(data, "POST /v1/schedules"))

    def list_schedules(self) -> list[dict[str, Any]]:
        """``GET /v1/schedules`` — Lists all scheduled watch-and-order tasks."""
        data = self._transport.request("GET", "/v1/schedules")
        items = _unwrap_collection(data, "schedules", "GET /v1/schedules")
        return [dict(_expect_mapping(item, "GET /v1/schedules")) for item in items]

    def get_schedule(self, schedule_id: str) -> dict[str, Any]:
        """``GET /v1/schedules/{id}`` — Inspects live status of a scheduled task."""
        encoded = encode_path_segment(schedule_id, "schedule_id")
        path = f"/v1/schedules/{encoded}"
        data = self._transport.request("GET", path)
        return dict(_expect_mapping(data, f"GET {path}"))

    def trigger_schedule(self, schedule_id: str) -> dict[str, Any]:
        """``POST /v1/schedules/{id}/trigger`` — Manually triggers a waiting scheduled task."""
        encoded = encode_path_segment(schedule_id, "schedule_id")
        path = f"/v1/schedules/{encoded}/trigger"
        data = self._transport.request("POST", path)
        return dict(_expect_mapping(data, f"POST {path}"))

    def complete_schedule(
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
        data = self._transport.request("POST", path, body=body)
        return dict(_expect_mapping(data, f"POST {path}"))

    def cancel_schedule(self, schedule_id: str) -> dict[str, Any]:
        """``DELETE /v1/schedules/{id}`` — Cancels and removes a scheduled task."""
        encoded = encode_path_segment(schedule_id, "schedule_id")
        path = f"/v1/schedules/{encoded}"
        data = self._transport.request("DELETE", path)
        return dict(_expect_mapping(data, f"DELETE {path}"))

    # ------------------------------------------------------------------
    # Zero-Disruption OTA Auto-Update & Config Hot-Reload (`/v1/system/*`)
    # ------------------------------------------------------------------

    def get_update_status(self) -> dict[str, Any]:
        """``GET /v1/system/update/status`` — Retrieves live OTA updater state and rollback readiness."""
        data = self._transport.request("GET", "/v1/system/update/status")
        return dict(_expect_mapping(data, "GET /v1/system/update/status"))

    def check_update(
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
        data = self._transport.request("POST", "/v1/system/update/check", body=body)
        return dict(_expect_mapping(data, "POST /v1/system/update/check"))

    def stage_update(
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
        data = self._transport.request("POST", "/v1/system/update/stage", body=body)
        return dict(_expect_mapping(data, "POST /v1/system/update/stage"))

    def apply_update(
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
        data = self._transport.request("POST", "/v1/system/update/apply", body=body)
        return dict(_expect_mapping(data, "POST /v1/system/update/apply"))

    def rollback_update(self) -> dict[str, Any]:
        """``POST /v1/system/update/rollback`` — Rolls back to the previous backed-up binary set."""
        data = self._transport.request("POST", "/v1/system/update/rollback", body={})
        return dict(_expect_mapping(data, "POST /v1/system/update/rollback"))

    def reload_config(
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
        data = self._transport.request("POST", "/v1/system/reload", body=body)
        return dict(_expect_mapping(data, "POST /v1/system/reload"))

    def get_update_policy(self) -> dict[str, Any]:
        """``GET /v1/system/update/policy`` — Retrieves the background Auto-OTA policy."""
        data = self._transport.request("GET", "/v1/system/update/policy")
        return dict(_expect_mapping(data, "GET /v1/system/update/policy"))

    def set_update_policy(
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
        data = self._transport.request("POST", "/v1/system/update/policy", body=body)
        return dict(_expect_mapping(data, "POST /v1/system/update/policy"))

    # ------------------------------------------------------------------
    # Zero-Browser Script Engine & Multi-Step Protocol Pipelines
    # ------------------------------------------------------------------

    def list_scripts(self) -> list[dict[str, Any]]:
        """``GET /v1/scripts`` — Lists registered zero-browser scripts and protocol pipelines."""
        data = self._transport.request("GET", "/v1/scripts")
        items = _unwrap_collection(data, "scripts", "GET /v1/scripts")
        return [dict(_expect_mapping(item, "GET /v1/scripts")) for item in items]

    def get_script(self, name: str) -> dict[str, Any]:
        """``GET /v1/scripts/{name}`` — Fetches a registered script or protocol pipeline by name."""
        encoded = encode_path_segment(name, "name")
        path = f"/v1/scripts/{encoded}"
        data = self._transport.request("GET", path)
        return dict(_expect_mapping(data, f"GET {path}"))

    def save_script(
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
        data = self._transport.request("POST", "/v1/scripts", body=body)
        return dict(_expect_mapping(data, "POST /v1/scripts"))

    def delete_script(self, name: str) -> dict[str, Any]:
        """``DELETE /v1/scripts/{name}`` — Deletes a registered script by name."""
        encoded = encode_path_segment(name, "name")
        path = f"/v1/scripts/{encoded}"
        data = self._transport.request("DELETE", path)
        return dict(_expect_mapping(data, f"DELETE {path}"))

    def run_script(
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
        data = self._transport.request("POST", "/v1/hands/script/run", body=body)
        return dict(_expect_mapping(data, "POST /v1/hands/script/run"))

    # ------------------------------------------------------------------
    # Wave G: Zero-Browser Script Recorder (`/v1/hands/{id}/record/*`)
    # ------------------------------------------------------------------

    def start_script_recording(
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
        data = self._transport.request("POST", path, body=body)
        return ScriptRecordingStatus.from_dict(_expect_mapping(data, f"POST {path}"))

    def get_script_recording_status(self, hand_id: str) -> ScriptRecordingStatus:
        """``GET /v1/hands/{id}/record/status`` — Retrieves live recording status and captured exchanges."""
        encoded = encode_path_segment(hand_id, "hand_id")
        path = f"/v1/hands/{encoded}/record/status"
        data = self._transport.request("GET", path)
        return ScriptRecordingStatus.from_dict(_expect_mapping(data, f"GET {path}"))

    def stop_script_recording(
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
        data = self._transport.request("POST", path, body=body)
        return StopScriptRecordingResponse.from_dict(
            _expect_mapping(data, f"POST {path}")
        )

    # ------------------------------------------------------------------
    # Wave L: DevTools Observability (`/v1/hands/{id}/{console,network,screenshot}`)
    # ------------------------------------------------------------------

    def browser_dialog(self, hand_id: str) -> BrowserDialogStatus:
        """Read the pending JavaScript dialog for a live Chromium Hand."""
        encoded = encode_path_segment(hand_id, "hand_id")
        path = f"/v1/hands/{encoded}/dialog"
        data = self._transport.request("GET", path)
        return BrowserDialogStatus.from_dict(_expect_mapping(data, f"GET {path}"))

    def resolve_browser_dialog(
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
        data = self._transport.request("POST", path, body=body)
        return BrowserDialogResolution.from_dict(_expect_mapping(data, f"POST {path}"))

    def console_logs(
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
        data = self._transport.request("GET", path, query=query or None)
        return ConsoleLogResponse.from_dict(_expect_mapping(data, f"GET {path}"))

    def network_logs(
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
        data = self._transport.request("GET", path, query=query or None)
        return NetworkLogResponse.from_dict(_expect_mapping(data, f"GET {path}"))

    def network_detail(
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
        data = self._transport.request("GET", path, query=query)
        return NetworkDetailResponse.from_dict(_expect_mapping(data, f"GET {path}"))

    def browser_downloads(self, hand_id: str) -> BrowserDownloadList:
        """List the Hand's retained download metadata."""
        path = _browser_download_path(hand_id)
        data = self._transport.request("GET", path)
        return BrowserDownloadList.from_dict(_expect_mapping(data, f"GET {path}"))

    def browser_download_status(self, hand_id: str, download_id: str) -> BrowserDownload:
        """Read the status of a download scoped to the Hand."""
        path = _browser_download_path(hand_id, download_id)
        data = self._transport.request("GET", path)
        return BrowserDownload.from_dict(_expect_mapping(data, f"GET {path}"))

    def control_browser_download(
        self, hand_id: str, command: Mapping[str, str],
    ) -> BrowserDownload:
        """Enable or cancel a controlled download."""
        path = _browser_download_path(hand_id)
        data = self._transport.request("POST", path, body=dict(command))
        return BrowserDownload.from_dict(_expect_mapping(data, f"POST {path}"))

    def browser_download_content(self, hand_id: str, download_id: str) -> bytes:
        """Read the exact bytes of a completed download."""
        path = _browser_download_path(hand_id, download_id) + "/content"
        data = self._transport.request("GET", path)
        return _decode_browser_download(_expect_mapping(data, f"GET {path}"))

    def capture_screenshot(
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
        data = self._transport.request("POST", path, body=body)
        return ScreenshotResponse.from_dict(_expect_mapping(data, f"POST {path}"))

    def capture_pdf(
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
        data = self._transport.request("POST", path, body=body)
        return PdfExportResponse.from_dict(_expect_mapping(data, f"POST {path}"))

    screenshot = capture_screenshot
    pdf = capture_pdf
    subscribe_screencast = stream_hand_screencast


__all__ = ["SahasraClient"]
