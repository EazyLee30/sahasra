"""Typed domain, protocol, Phase 4–7, v0.2.0-mvp, and WebSocket event DTOs for Sahasra.

Mirrors ``crates/sahasra-core/src/{domain,protocol,commercial,config,ext,rbac,fleet}.rs``,
``crates/sahasra-net/src/{policy,l3_isolation}.rs``,
``crates/sahasra-runtime/src/{engine_matrix,api_hand,mcp_hand,desktop_hand}.rs``,
``crates/sahasrad/src/{backend,phase456,v02_controls}.rs``, and ``sdk/typescript/src/types.ts``
verbatim with zero external dependencies (Python 3.10+ stdlib only).
"""

from __future__ import annotations

from collections.abc import Callable, Mapping, Sequence
from dataclasses import dataclass, field, fields
import json
from typing import Any, Generic, Literal, Optional, TypedDict, TypeVar, Union, cast, get_args

from .errors import ERROR_CODES, ErrorCode, SahasraApiError

T = TypeVar("T")

_REDACTED = "[REDACTED]"

# ---------------------------------------------------------------------------
# Canonical Literals, Enums & Wire Constants
# ---------------------------------------------------------------------------

HandId = str

HandKind = Literal["browser", "cli", "api", "mcp", "desktop"]
EngineMode = Literal["full", "eco"]
BrowserEngine = Literal[
    "chromium", "native_http_eco", "obscura", "moli", "lightpanda", "camoufox"
]
InteractionMode = Literal["headless", "observe", "takeover"]
HandState = Literal[
    "created",
    "starting",
    "running",
    "paused",
    "hibernated",
    "closed",
    "failed",
]
EnclavePolicyMode = Literal["autonomous", "supervised", "human_only"]
IsolationLevel = Literal["l1", "l2", "l3_linux", "l3_container"]
Edition = Literal["community", "pro", "team", "cloud_hybrid"]

COMMERCIAL_FEATURES: tuple[str, ...] = (
    "core_runtime",
    "cli_and_tui",
    "local_enclave_and_swarm",
    "standard_mcp",
    "open_source_drivers",
    "desk_advanced_swarm_grid",
    "semantic_multi_window_sync_pro",
    "network_audit_replay",
    "vault_encrypted_backup_and_templates",
    "team_policy_templates_and_approvals",
    "central_compliance_audit_sink",
    "rbac_isolation",
    "strict_policy_enforcement",
    "cloud_hand_pool_overflow",
    "remote_live_takeover",
)

CommercialFeature = Literal[
    "core_runtime",
    "cli_and_tui",
    "local_enclave_and_swarm",
    "standard_mcp",
    "open_source_drivers",
    "desk_advanced_swarm_grid",
    "semantic_multi_window_sync_pro",
    "network_audit_replay",
    "vault_encrypted_backup_and_templates",
    "team_policy_templates_and_approvals",
    "central_compliance_audit_sink",
    "rbac_isolation",
    "strict_policy_enforcement",
    "cloud_hand_pool_overflow",
    "remote_live_takeover",
]

MigrationPolicy = Literal["allow_best_effort", "require_full_from_start", "forbid"]
RoutingMode = Literal["direct", "proxy"]
AuditLogLevel = Literal["off", "metadata"]
OverflowMode = Literal["local_only", "cloud_on_pressure", "cloud_only"]
NavigateAction = Literal["goto", "back", "forward", "reload"]
SnapshotMode = Literal["full", "diff"]
SwarmTaskState = Literal[
    "queued",
    "running",
    "paused",
    "succeeded",
    "failed",
    "cancelled",
]
DagNodeStatus = Literal[
    "pending",
    "running",
    "waiting_approval",
    "approved",
    "rejected",
    "succeeded",
    "failed",
    "skipped",
]
FollowerDeliveryStatus = Literal[
    "delivered",
    "skipped_paused",
    "skipped_takeover",
    "template_error",
    "no_subscribers",
]
ScreencastFormat = Literal["jpeg", "png"]
ScreenshotFormat = Literal["png", "jpeg", "webp"]
ConsoleLogLevel = Literal["log", "info", "warn", "warning", "error", "debug"]
HumanPointerEventKind = Literal["move", "down", "up", "wheel"]
HumanMouseButton = Literal["none", "left", "middle", "right", "back", "forward"]
HumanKeyEventKind = Literal["down", "up", "char"]
RamWatermark = Literal["normal", "warn", "critical"]

DAEMON_EVENT_TYPES: tuple[str, ...] = (
    "hand_state_changed",
    "cursor_moved",
    "screencast_frame",
    "takeover_requested",
    "ram_pressure_warning",
    "audit_logged",
)

DaemonEventType = Literal[
    "hand_state_changed",
    "cursor_moved",
    "screencast_frame",
    "takeover_requested",
    "ram_pressure_warning",
    "audit_logged",
]

ActKind = dict[str, Any]
ClickButton = Literal["left", "middle", "right"]
ClickModifier = Literal["Alt", "Ctrl", "Meta", "Shift"]
ExecutionOutcome = Literal["not_started", "dispatched", "confirmed", "partial", "unknown"]
ExecutionEvidence = Literal["receipt_text", "value", "text", "url", "selector"]

L3IsolationBackend = Literal[
    "linux_net_ns_nftables",
    "mac_os_network_extension",
    "windows_wfp",
    "unsupported",
]
IsolationSupportStatus = Literal["supported", "conditional", "unsupported"]
PreflightCheckStatus = Literal["pass", "warn", "fail"]
AuditExportFormat = Literal["jsonl", "csv"]
ApiHttpMethod = Literal["GET", "POST", "PUT", "PATCH", "DELETE", "HEAD"]
DesktopAction = dict[str, Any]
RbacMode = Literal["local_uid", "bearer_rbac"]
RbacRole = Literal["viewer", "operator", "admin", "owner"]
CloudNodeHealth = Literal["healthy", "degraded", "draining", "offline"]
OverflowTarget = Literal["local", "cloud"]


# ---------------------------------------------------------------------------
# Internal Validation & Conversion Helpers
# ---------------------------------------------------------------------------


def _require_mapping(data: Any, type_name: str) -> Mapping[str, Any]:
    if not isinstance(data, Mapping):
        raise SahasraApiError(
            "PROTOCOL_ERROR",
            f"Expected JSON object for {type_name}, got {type(data).__name__}",
            http_status=502,
            retryable=False,
            details=data,
        )
    return data


def _is_int(value: Any) -> bool:
    return isinstance(value, int) and not isinstance(value, bool)


def _is_number(value: Any) -> bool:
    return isinstance(value, (int, float)) and not isinstance(value, bool)


def _is_optional_str(value: Any) -> bool:
    return value is None or isinstance(value, str)


def _as_str_list(value: Any) -> list[str]:
    if not isinstance(value, list):
        return []
    return [str(item) for item in value if item is not None]


def _as_str_dict(value: Any) -> dict[str, str]:
    if not isinstance(value, Mapping):
        return {}
    return {str(k): str(v) for k, v in value.items()}


def _as_dict_list(value: Any) -> list[dict[str, Any]]:
    if not isinstance(value, list):
        return []
    result: list[dict[str, Any]] = []
    for item in value:
        to_dict = getattr(item, "to_dict", None)
        if callable(to_dict):
            result.append(dict(to_dict()))
        elif isinstance(item, Mapping):
            result.append(dict(item))
    return result


def _as_optional_int(value: Any) -> Optional[int]:
    if value is None:
        return None
    return int(value)


def _as_optional_float(value: Any) -> Optional[float]:
    if value is None:
        return None
    return float(value)


def _serialize_value(value: Any) -> Any:
    to_dict = getattr(value, "to_dict", None)
    if callable(to_dict):
        return to_dict()
    if isinstance(value, list):
        return [_serialize_value(item) for item in value]
    if isinstance(value, dict):
        return {k: _serialize_value(v) for k, v in value.items()}
    return value


def _omit_none(data: dict[str, Any]) -> dict[str, Any]:
    return {k: v for k, v in data.items() if v is not None}


def _parse_json_object(raw: Union[str, bytes, Mapping[str, Any]], label: str) -> Mapping[str, Any]:
    if isinstance(raw, Mapping):
        return raw
    if isinstance(raw, bytes):
        try:
            text = raw.decode("utf-8")
        except UnicodeDecodeError as exc:
            raise SahasraApiError(
                "PROTOCOL_ERROR",
                f"Failed to decode UTF-8 {label} payload: {exc}",
                http_status=502,
                retryable=False,
            ) from exc
    elif isinstance(raw, str):
        text = raw
    else:
        raise SahasraApiError(
            "PROTOCOL_ERROR",
            f"Unsupported {label} payload type {type(raw).__name__}",
            http_status=502,
            retryable=False,
        )

    try:
        parsed = json.loads(text)
    except json.JSONDecodeError as exc:
        raise SahasraApiError(
            "PROTOCOL_ERROR",
            f"Failed to parse {label} JSON: {exc}",
            http_status=502,
            retryable=False,
        ) from exc

    if not isinstance(parsed, Mapping):
        raise SahasraApiError(
            "PROTOCOL_ERROR",
            f"Expected JSON object for {label}",
            http_status=502,
            retryable=False,
            details=parsed,
        )
    return parsed


# ---------------------------------------------------------------------------
# Envelope, Health, License & Enclave Config DTOs
# ---------------------------------------------------------------------------


@dataclass
class ApiErrorBody:
    """Structured error payload nested inside :class:`ApiEnvelope`."""

    code: str
    message: str
    retryable: bool = False
    hint: Optional[str] = None
    details: Any = None
    execution: Optional[ExecutionProgress] = None

    @classmethod
    def from_dict(cls, data: Mapping[str, Any]) -> ApiErrorBody:
        if isinstance(data, cls):
            return data
        m = _require_mapping(data, cls.__name__)
        return cls(
            code=str(m.get("code", "INTERNAL")),
            message=str(m.get("message", "")),
            retryable=bool(m.get("retryable", False)),
            hint=m.get("hint") if isinstance(m.get("hint"), str) else None,
            details=m.get("details"),
            execution=ExecutionProgress.from_dict(m["execution"]) if m.get("execution") is not None else None,
        )

    def to_dict(self) -> dict[str, Any]:
        out: dict[str, Any] = {
            "code": self.code,
            "message": self.message,
            "retryable": self.retryable,
        }
        if self.hint is not None:
            out["hint"] = self.hint
        if self.details is not None:
            out["details"] = self.details
        if self.execution is not None:
            out["execution"] = self.execution.to_dict()
        return out


@dataclass
class ApiMeta:
    """Optional response metadata attached by ``sahasrad`` control plane."""

    request_id: Optional[str] = None
    daemon_version: Optional[str] = None
    timestamp: Optional[str] = None

    @classmethod
    def from_dict(cls, data: Mapping[str, Any]) -> ApiMeta:
        if isinstance(data, cls):
            return data
        m = _require_mapping(data, cls.__name__)
        return cls(
            request_id=m.get("request_id") if isinstance(m.get("request_id"), str) else None,
            daemon_version=(
                m.get("daemon_version") if isinstance(m.get("daemon_version"), str) else None
            ),
            timestamp=m.get("timestamp") if isinstance(m.get("timestamp"), str) else None,
        )

    def to_dict(self) -> dict[str, Any]:
        return _omit_none(
            {
                "request_id": self.request_id,
                "daemon_version": self.daemon_version,
                "timestamp": self.timestamp,
            }
        )


@dataclass
class ApiEnvelope(Generic[T]):
    """Canonical JSON envelope for all ``/v1/*`` control-plane HTTP responses."""

    ok: bool
    data: Optional[T] = None
    error: Optional[ApiErrorBody] = None
    meta: Optional[ApiMeta] = None

    @classmethod
    def from_dict(
        cls,
        data: Mapping[str, Any],
        *,
        data_decoder: Optional[Callable[[Any], T]] = None,
    ) -> ApiEnvelope[T]:
        if isinstance(data, cls):
            return data
        m = _require_mapping(data, cls.__name__)
        raw_data = m.get("data")
        decoded_data = (
            data_decoder(raw_data)
            if raw_data is not None and data_decoder is not None
            else raw_data
        )
        raw_error = m.get("error")
        error = ApiErrorBody.from_dict(raw_error) if isinstance(raw_error, Mapping) else None
        raw_meta = m.get("meta")
        meta = ApiMeta.from_dict(raw_meta) if isinstance(raw_meta, Mapping) else None
        return cls(
            ok=bool(m.get("ok", False)),
            data=decoded_data,
            error=error,
            meta=meta,
        )

    def to_dict(self) -> dict[str, Any]:
        out: dict[str, Any] = {
            "ok": self.ok,
            "data": _serialize_value(self.data),
            "error": self.error.to_dict() if self.error is not None else None,
        }
        if self.meta is not None:
            out["meta"] = self.meta.to_dict()
        return out


@dataclass
class HealthResponse:
    """Response DTO for ``GET /v1/health``."""

    status: str
    version: str
    pid: int
    uptime_secs: int
    edition: Edition
    active_hands: int
    total_rss_mb: int
    max_ram_mb: int
    socket_path: str
    driver: str | None = None

    @classmethod
    def from_dict(cls, data: Mapping[str, Any]) -> HealthResponse:
        if isinstance(data, cls):
            return data
        m = _require_mapping(data, cls.__name__)
        raw_driver = m.get("driver")
        driver = raw_driver if isinstance(raw_driver, str) and raw_driver else None
        return cls(
            status=str(m.get("status", "")),
            version=str(m.get("version", "")),
            pid=int(m.get("pid", 0)),
            uptime_secs=int(m.get("uptime_secs", 0)),
            edition=m.get("edition", "community"),
            active_hands=int(m.get("active_hands", 0)),
            total_rss_mb=int(m.get("total_rss_mb", 0)),
            max_ram_mb=int(m.get("max_ram_mb", 0)),
            socket_path=str(m.get("socket_path", "")),
            driver=driver,
        )

    def to_dict(self) -> dict[str, Any]:
        out: dict[str, Any] = {
            "status": self.status,
            "version": self.version,
            "pid": self.pid,
            "uptime_secs": self.uptime_secs,
            "edition": self.edition,
            "active_hands": self.active_hands,
            "total_rss_mb": self.total_rss_mb,
            "max_ram_mb": self.max_ram_mb,
            "socket_path": self.socket_path,
        }
        if self.driver is not None:
            out["driver"] = self.driver
        return out


@dataclass
class LicenseStatusResponse:
    """Response DTO for ``GET /v1/license``."""

    edition: Edition
    valid: bool
    license_id: Optional[str] = None
    holder: Optional[str] = None
    seats: int = 1
    issued_at: Optional[str] = None
    expires_at: Optional[str] = None
    major_version_cap: Optional[int] = None
    enabled_features: list[str] = field(default_factory=list)
    license_path: Optional[str] = None

    @classmethod
    def from_dict(cls, data: Mapping[str, Any]) -> LicenseStatusResponse:
        if isinstance(data, cls):
            return data
        m = _require_mapping(data, cls.__name__)
        return cls(
            edition=m.get("edition", "community"),
            valid=bool(m.get("valid", False)),
            license_id=m.get("license_id"),
            holder=m.get("holder"),
            seats=int(m.get("seats", 1)),
            issued_at=m.get("issued_at"),
            expires_at=m.get("expires_at"),
            major_version_cap=_as_optional_int(m.get("major_version_cap")),
            enabled_features=_as_str_list(m.get("enabled_features")),
            license_path=m.get("license_path"),
        )

    def to_dict(self) -> dict[str, Any]:
        return {
            "edition": self.edition,
            "valid": self.valid,
            "license_id": self.license_id,
            "holder": self.holder,
            "seats": self.seats,
            "issued_at": self.issued_at,
            "expires_at": self.expires_at,
            "major_version_cap": self.major_version_cap,
            "enabled_features": list(self.enabled_features),
            "license_path": self.license_path,
        }


@dataclass
class EnclaveSection:
    """``[enclave]`` metadata section of ``enclave.toml``."""

    name: str = "default"
    description: str = ""
    tags: list[str] = field(default_factory=list)
    locale: str = "en-US"
    timezone: str = "UTC"
    cow_clone_from: Optional[str] = None

    @classmethod
    def from_dict(cls, data: Mapping[str, Any]) -> EnclaveSection:
        if isinstance(data, cls):
            return data
        m = _require_mapping(data, cls.__name__)
        return cls(
            name=str(m.get("name", "default")),
            description=str(m.get("description", "")),
            tags=_as_str_list(m.get("tags")),
            locale=str(m.get("locale", "en-US")),
            timezone=str(m.get("timezone", "UTC")),
            cow_clone_from=m.get("cow_clone_from"),
        )

    def to_dict(self) -> dict[str, Any]:
        return {
            "name": self.name,
            "description": self.description,
            "tags": list(self.tags),
            "locale": self.locale,
            "timezone": self.timezone,
            "cow_clone_from": self.cow_clone_from,
        }


@dataclass
class EngineSection:
    """``[engine]`` (aliased ``[runtime]``) section of ``enclave.toml``."""

    engine_mode: EngineMode = "full"
    driver: BrowserEngine = "chromium"
    interaction_mode: InteractionMode = "headless"
    migration_policy: MigrationPolicy = "allow_best_effort"
    ram_limit_mb: int = 1024
    idle_hibernate_secs: int = 600
    pin: bool = False

    @classmethod
    def from_dict(cls, data: Mapping[str, Any]) -> EngineSection:
        if isinstance(data, cls):
            return data
        m = _require_mapping(data, cls.__name__)
        return cls(
            engine_mode=m.get("engine_mode", "full"),
            driver=m.get("driver", "chromium"),
            interaction_mode=m.get("interaction_mode", "headless"),
            migration_policy=m.get("migration_policy", "allow_best_effort"),
            ram_limit_mb=int(m.get("ram_limit_mb", 1024)),
            idle_hibernate_secs=int(m.get("idle_hibernate_secs", 600)),
            pin=bool(m.get("pin", False)),
        )

    def to_dict(self) -> dict[str, Any]:
        return {
            "engine_mode": self.engine_mode,
            "driver": self.driver,
            "interaction_mode": self.interaction_mode,
            "migration_policy": self.migration_policy,
            "ram_limit_mb": self.ram_limit_mb,
            "idle_hibernate_secs": self.idle_hibernate_secs,
            "pin": self.pin,
        }


@dataclass
class NetworkSection:
    """``[network]`` isolation and proxy policy section of ``enclave.toml``."""

    isolation_level: IsolationLevel = "l1"
    routing_mode: RoutingMode = "direct"
    upstream_proxy_ref: Optional[str] = None
    strict_isolation: bool = False
    shared_asset_cache: bool = False
    disable_non_proxied_udp: bool = True
    preflight_check: bool = False
    allow_domains: list[str] = field(default_factory=list)
    deny_domains: list[str] = field(default_factory=list)
    audit_log: AuditLogLevel = "metadata"

    @classmethod
    def from_dict(cls, data: Mapping[str, Any]) -> NetworkSection:
        if isinstance(data, cls):
            return data
        m = _require_mapping(data, cls.__name__)
        return cls(
            isolation_level=m.get("isolation_level", "l1"),
            routing_mode=m.get("routing_mode", "direct"),
            upstream_proxy_ref=m.get("upstream_proxy_ref"),
            strict_isolation=bool(m.get("strict_isolation", False)),
            shared_asset_cache=bool(m.get("shared_asset_cache", False)),
            disable_non_proxied_udp=bool(m.get("disable_non_proxied_udp", True)),
            preflight_check=bool(m.get("preflight_check", False)),
            allow_domains=_as_str_list(m.get("allow_domains")),
            deny_domains=_as_str_list(m.get("deny_domains")),
            audit_log=m.get("audit_log", "metadata"),
        )

    def to_dict(self) -> dict[str, Any]:
        return {
            "isolation_level": self.isolation_level,
            "routing_mode": self.routing_mode,
            "upstream_proxy_ref": self.upstream_proxy_ref,
            "strict_isolation": self.strict_isolation,
            "shared_asset_cache": self.shared_asset_cache,
            "disable_non_proxied_udp": self.disable_non_proxied_udp,
            "preflight_check": self.preflight_check,
            "allow_domains": list(self.allow_domains),
            "deny_domains": list(self.deny_domains),
            "audit_log": self.audit_log,
        }


@dataclass
class PolicySection:
    """``[policy]`` authority and multi-cursor lock section of ``enclave.toml``."""

    mode: EnclavePolicyMode = "autonomous"
    pause_on_urls: list[str] = field(default_factory=list)
    pause_on_actions: list[str] = field(default_factory=list)
    allow_multi_cursor: bool = False
    allow_multi_cursor_under_strict_isolation: bool = False
    vault_slots: dict[str, str] = field(default_factory=dict)

    @classmethod
    def from_dict(cls, data: Mapping[str, Any]) -> PolicySection:
        if isinstance(data, cls):
            return data
        m = _require_mapping(data, cls.__name__)
        return cls(
            mode=m.get("mode", "autonomous"),
            pause_on_urls=_as_str_list(m.get("pause_on_urls")),
            pause_on_actions=_as_str_list(m.get("pause_on_actions")),
            allow_multi_cursor=bool(m.get("allow_multi_cursor", False)),
            allow_multi_cursor_under_strict_isolation=bool(
                m.get("allow_multi_cursor_under_strict_isolation", False)
            ),
            vault_slots=_as_str_dict(m.get("vault_slots")),
        )

    def to_dict(self) -> dict[str, Any]:
        return {
            "mode": self.mode,
            "pause_on_urls": list(self.pause_on_urls),
            "pause_on_actions": list(self.pause_on_actions),
            "allow_multi_cursor": self.allow_multi_cursor,
            "allow_multi_cursor_under_strict_isolation": (
                self.allow_multi_cursor_under_strict_isolation
            ),
            "vault_slots": dict(self.vault_slots),
        }


@dataclass
class EnclaveConfig:
    """Declarative Enclave configuration returned by ``GET /v1/enclaves``."""

    schema_version: int = 1
    enclave: EnclaveSection = field(default_factory=EnclaveSection)
    engine: EngineSection = field(default_factory=EngineSection)
    network: NetworkSection = field(default_factory=NetworkSection)
    policy: PolicySection = field(default_factory=PolicySection)

    @classmethod
    def from_dict(cls, data: Mapping[str, Any]) -> EnclaveConfig:
        if isinstance(data, cls):
            return data
        m = _require_mapping(data, cls.__name__)
        raw_enclave = m.get("enclave")
        raw_engine = m.get("engine") if "engine" in m else m.get("runtime")
        raw_network = m.get("network")
        raw_policy = m.get("policy")
        return cls(
            schema_version=int(m.get("schema_version", 1)),
            enclave=(
                EnclaveSection.from_dict(raw_enclave)
                if isinstance(raw_enclave, (Mapping, EnclaveSection))
                else EnclaveSection()
            ),
            engine=(
                EngineSection.from_dict(raw_engine)
                if isinstance(raw_engine, (Mapping, EngineSection))
                else EngineSection()
            ),
            network=(
                NetworkSection.from_dict(raw_network)
                if isinstance(raw_network, (Mapping, NetworkSection))
                else NetworkSection()
            ),
            policy=(
                PolicySection.from_dict(raw_policy)
                if isinstance(raw_policy, (Mapping, PolicySection))
                else PolicySection()
            ),
        )

    def to_dict(self) -> dict[str, Any]:
        return {
            "schema_version": self.schema_version,
            "enclave": self.enclave.to_dict(),
            "engine": self.engine.to_dict(),
            "network": self.network.to_dict(),
            "policy": self.policy.to_dict(),
        }


# ---------------------------------------------------------------------------
# Hand Lifecycle, Navigation, Snapshot, Action, Takeover, Hibernate & Migrate DTOs
# ---------------------------------------------------------------------------


@dataclass
class HandSummary:
    """Canonical summary snapshot of a managed Hand."""

    hand_id: HandId
    name: str
    enclave: str
    kind: HandKind = "browser"
    engine_mode: EngineMode = "full"
    engine: BrowserEngine = "chromium"
    interaction_mode: InteractionMode = "headless"
    state: HandState = "created"
    url: Optional[str] = None
    title: Optional[str] = None
    rss_mb: int = 0
    pid: Optional[int] = None
    snapshot_rev: int = 0
    created_at: str = ""
    updated_at: str = ""

    @classmethod
    def from_dict(cls, data: Mapping[str, Any]) -> HandSummary:
        if isinstance(data, cls):
            return data
        m = _require_mapping(data, cls.__name__)
        return cls(
            hand_id=str(m.get("hand_id", "")),
            name=str(m.get("name", "")),
            enclave=str(m.get("enclave", "default")),
            kind=m.get("kind", "browser"),
            engine_mode=m.get("engine_mode", "full"),
            engine=m.get("engine", "chromium"),
            interaction_mode=m.get("interaction_mode", "headless"),
            state=m.get("state", "created"),
            url=m.get("url"),
            title=m.get("title"),
            rss_mb=int(m.get("rss_mb", 0)),
            pid=_as_optional_int(m.get("pid")),
            snapshot_rev=int(m.get("snapshot_rev", 0)),
            created_at=str(m.get("created_at", "")),
            updated_at=str(m.get("updated_at", "")),
        )

    def to_dict(self) -> dict[str, Any]:
        return {
            "hand_id": self.hand_id,
            "name": self.name,
            "enclave": self.enclave,
            "kind": self.kind,
            "engine_mode": self.engine_mode,
            "engine": self.engine,
            "interaction_mode": self.interaction_mode,
            "state": self.state,
            "url": self.url,
            "title": self.title,
            "rss_mb": self.rss_mb,
            "pid": self.pid,
            "snapshot_rev": self.snapshot_rev,
            "created_at": self.created_at,
            "updated_at": self.updated_at,
        }


@dataclass
class BrowserTab:
    tab_id: str
    url: str
    title: str

    @classmethod
    def from_dict(cls, data: Mapping[str, Any]) -> BrowserTab:
        m = _require_mapping(data, cls.__name__)
        return cls(tab_id=m["tab_id"], url=m["url"], title=m["title"])


@dataclass
class HandTabs:
    hand_id: HandId
    active_tab_id: Optional[str]
    tabs: list[BrowserTab]

    @classmethod
    def from_dict(cls, data: Mapping[str, Any]) -> HandTabs:
        m = _require_mapping(data, cls.__name__)
        return cls(
            hand_id=m["hand_id"],
            active_tab_id=m.get("active_tab_id"),
            tabs=[BrowserTab.from_dict(tab) for tab in m["tabs"]],
        )


class SelectOrCloseTab(TypedDict):
    action: Literal["select", "close"]
    tab_id: str


class _OpenTabOptions(TypedDict, total=False):
    url: str


class OpenTab(_OpenTabOptions):
    action: Literal["open"]


TabRequest = Union[SelectOrCloseTab, OpenTab]


@dataclass
class CreateHandRequest:
    """Request DTO for ``POST /v1/hands``."""

    name: str
    enclave: str = "default"
    url: Optional[str] = None
    engine_mode: EngineMode = "full"
    interaction_mode: InteractionMode = "headless"
    engine: Optional[BrowserEngine] = None

    @classmethod
    def from_dict(cls, data: Mapping[str, Any]) -> CreateHandRequest:
        if isinstance(data, cls):
            return data
        m = _require_mapping(data, cls.__name__)
        return cls(
            name=str(m.get("name", "")),
            enclave=str(m.get("enclave") or "default"),
            url=m.get("url"),
            engine_mode=m.get("engine_mode", "full"),
            interaction_mode=m.get("interaction_mode", "headless"),
            engine=m.get("engine"),
        )

    def to_dict(self) -> dict[str, Any]:
        return _omit_none(
            {
                "name": self.name,
                "enclave": self.enclave,
                "url": self.url,
                "engine_mode": self.engine_mode,
                "engine": self.engine,
                "interaction_mode": self.interaction_mode,
            }
        )


@dataclass
class NavigateRequest:
    """Request DTO for ``POST /v1/hands/{id}/navigate``."""

    url: Optional[str] = None
    action: NavigateAction = "goto"

    @classmethod
    def from_dict(cls, data: Mapping[str, Any]) -> NavigateRequest:
        if isinstance(data, cls):
            return data
        m = _require_mapping(data, cls.__name__)
        return cls(
            url=m.get("url"),
            action=m.get("action", "goto"),
        )

    def to_dict(self) -> dict[str, Any]:
        return _omit_none(
            {
                "url": self.url,
                "action": self.action,
            }
        )


@dataclass
class NavigateResponse:
    """Response DTO for ``POST /v1/hands/{id}/navigate``."""

    hand_id: HandId
    url: str
    title: str = ""
    snapshot_rev: int = 0
    applied: Optional[int] = None

    @classmethod
    def from_dict(cls, data: Mapping[str, Any]) -> NavigateResponse:
        if isinstance(data, cls):
            return data
        m = _require_mapping(data, cls.__name__)
        return cls(
            hand_id=str(m.get("hand_id", "")),
            url=str(m.get("url", "")),
            title=str(m.get("title", "")),
            snapshot_rev=int(m.get("snapshot_rev", 0)),
            applied=_as_optional_int(m.get("applied")),
        )

    def to_dict(self) -> dict[str, Any]:
        out: dict[str, Any] = {
            "hand_id": self.hand_id,
            "url": self.url,
            "title": self.title,
            "snapshot_rev": self.snapshot_rev,
        }
        if self.applied is not None:
            out["applied"] = self.applied
        return out


@dataclass
class SnapshotRequest:
    """Request DTO for ``POST /v1/hands/{id}/snapshot``."""

    mode: SnapshotMode = "full"
    since_rev: Optional[int] = None
    max_nodes: Optional[int] = None
    include_text: Optional[bool] = None
    selector: Optional[str] = None
    include_iframes: Optional[bool] = None

    @classmethod
    def from_dict(cls, data: Mapping[str, Any]) -> SnapshotRequest:
        if isinstance(data, cls):
            return data
        m = _require_mapping(data, cls.__name__)
        raw_selector = m.get("selector")
        return cls(
            mode=m.get("mode", "full"),
            since_rev=_as_optional_int(m.get("since_rev")),
            max_nodes=_as_optional_int(m.get("max_nodes")),
            include_text=(
                bool(m["include_text"])
                if "include_text" in m and m["include_text"] is not None
                else None
            ),
            selector=str(raw_selector) if raw_selector is not None else None,
            include_iframes=(
                bool(m["include_iframes"])
                if "include_iframes" in m and m["include_iframes"] is not None
                else None
            ),
        )

    def to_dict(self) -> dict[str, Any]:
        return _omit_none(
            {
                "mode": self.mode,
                "since_rev": self.since_rev,
                "max_nodes": self.max_nodes,
                "include_text": self.include_text,
                "selector": self.selector,
                "include_iframes": self.include_iframes,
            }
        )


@dataclass
class SnapshotNode:
    """Single interactive or semantically significant node inside a compact snapshot."""

    handle: str
    role: str
    name: str
    value: Optional[str] = None
    focusable: bool = False
    states: dict[str, Union[bool, Literal["mixed"]]] = field(default_factory=dict)

    @classmethod
    def from_dict(cls, data: Mapping[str, Any]) -> SnapshotNode:
        if isinstance(data, cls):
            return data
        m = _require_mapping(data, cls.__name__)
        return cls(
            handle=str(m.get("handle", "")),
            role=str(m.get("role", "")),
            name=str(m.get("name", "")),
            value=m.get("value"),
            focusable=bool(m.get("focusable", False)),
            states=dict(m.get("states") or {}),
        )

    def to_dict(self) -> dict[str, Any]:
        return {
            "handle": self.handle,
            "role": self.role,
            "name": self.name,
            "value": self.value,
            "focusable": self.focusable,
            **({"states": dict(self.states)} if self.states else {}),
        }


@dataclass
class SnapshotResponse:
    """Response DTO for ``POST /v1/hands/{id}/snapshot``."""

    hand_id: HandId
    rev: int
    url: str
    title: str
    changed: bool
    mode: SnapshotMode
    nodes: list[SnapshotNode] = field(default_factory=list)
    removed_handles: list[str] = field(default_factory=list)
    text: str = ""

    @classmethod
    def from_dict(cls, data: Mapping[str, Any]) -> SnapshotResponse:
        if isinstance(data, cls):
            return data
        m = _require_mapping(data, cls.__name__)
        raw_nodes = m.get("nodes")
        nodes = (
            [SnapshotNode.from_dict(node) for node in raw_nodes]
            if isinstance(raw_nodes, list)
            else []
        )
        return cls(
            hand_id=str(m.get("hand_id", "")),
            rev=int(m.get("rev", 0)),
            url=str(m.get("url", "")),
            title=str(m.get("title", "")),
            changed=bool(m.get("changed", False)),
            mode=m.get("mode", "full"),
            nodes=nodes,
            removed_handles=_as_str_list(m.get("removed_handles")),
            text=str(m.get("text", "")),
        )

    def to_dict(self) -> dict[str, Any]:
        return {
            "hand_id": self.hand_id,
            "rev": self.rev,
            "url": self.url,
            "title": self.title,
            "changed": self.changed,
            "mode": self.mode,
            "nodes": [node.to_dict() for node in self.nodes],
            "removed_handles": list(self.removed_handles),
            "text": self.text,
        }


def act_navigate(url: str) -> dict[str, Any]:
    """Build a ``navigate`` action dictionary for :class:`ActRequest` / ``batch``."""
    return {"kind": "navigate", "url": url}


def act_click(
    handle: str,
    *,
    button: Optional[ClickButton] = None,
    modifiers: Optional[Sequence[ClickModifier]] = None,
) -> dict[str, Any]:
    """Use the original click wire shape unless explicit pointer options are requested."""
    if button is None and modifiers is None:
        return {"kind": "click", "handle": handle}
    return act_pointer_click(handle, button="left" if button is None else button, modifiers=modifiers)


def act_pointer_click(
    handle: str,
    *,
    button: ClickButton = "left",
    modifiers: Optional[Sequence[ClickModifier]] = None,
) -> dict[str, Any]:
    """Build a pointer click. Only primary clicks accept modifiers."""
    if button not in get_args(ClickButton):
        raise ValueError("button must be left, middle or right")
    if modifiers is not None and (
        not isinstance(modifiers, Sequence) or isinstance(modifiers, (str, bytes, bytearray))
    ):
        raise ValueError("modifiers must be an array")
    keys = list(modifiers) if modifiers is not None else []
    if any(key not in get_args(ClickModifier) for key in keys) or len(set(keys)) != len(keys):
        raise ValueError("modifiers must be unique Alt, Ctrl, Meta or Shift keys")
    if button != "left" and keys:
        raise ValueError("only primary clicks support modifiers")
    return {"kind": "pointer_click", "handle": handle, "button": button, "modifiers": keys}


def act_drag(handle: str, target_handle: str) -> dict[str, Any]:
    """Drag the element at a source snapshot handle to a destination handle."""
    return {"kind": "drag", "handle": handle, "target_handle": target_handle}


def act_type(handle: str, text: str, submit: bool = False) -> dict[str, Any]:
    """Build a ``type`` action dictionary targeting a compact snapshot handle."""
    return {"kind": "type", "handle": handle, "text": text, "submit": bool(submit)}


def act_fill(
    handle: str, text: str, *, normalization: Literal["exact", "digits"] = "exact"
) -> dict[str, Any]:
    """Replace text exactly by default. Digit formatting requires explicit opt-in."""
    if normalization == "digits":
        return act_fill_digits(handle, text)
    if normalization != "exact":
        raise ValueError("normalization must be exact or digits")
    return {"kind": "fill", "handle": handle, "text": text}


def act_fill_digits(handle: str, text: str) -> dict[str, Any]:
    """Allow a formatter to insert separators into ASCII digits."""
    if not isinstance(text, str) or not text.isascii() or not text.isdigit():
        raise ValueError("fill_digits requires non-empty ASCII digits")
    return {"kind": "fill_digits", "handle": handle, "text": text}


def act_wait_for_value(
    handle: str,
    text: str,
    *,
    stable_ms: Optional[int] = None,
    timeout_ms: Optional[int] = None,
) -> dict[str, Any]:
    """Check the original control's exact value, optionally across a stability window."""
    stable = 0 if stable_ms is None else stable_ms
    timeout = 5000 if timeout_ms is None else timeout_ms
    if (
        type(stable) is not int or type(timeout) is not int
        or not 50 <= timeout <= 30000 or not 0 <= stable < timeout
    ):
        raise ValueError("wait_for_value needs a 50..30000 ms timeout and a shorter stability window")
    return _omit_none({
        "kind": "wait_for_value", "handle": handle, "text": text,
        "stable_ms": stable_ms, "timeout_ms": timeout_ms,
    })


def act_clear(handle: str) -> dict[str, Any]:
    """Clear the editable element at a snapshot handle."""
    return {"kind": "clear", "handle": handle}


def act_check(handle: str) -> dict[str, Any]:
    """Check the native checkbox or radio button at a snapshot handle."""
    return {"kind": "check", "handle": handle}


def act_uncheck(handle: str) -> dict[str, Any]:
    """Uncheck the native checkbox at a snapshot handle."""
    return {"kind": "uncheck", "handle": handle}


def act_focus(handle: str) -> dict[str, Any]:
    """Give the element at a snapshot handle keyboard focus."""
    return {"kind": "focus", "handle": handle}


def act_double_click(handle: str) -> dict[str, Any]:
    """Double-click the element at a snapshot handle."""
    return {"kind": "double_click", "handle": handle}


def act_key(key: str) -> dict[str, Any]:
    """Build a ``key`` press action dictionary."""
    return {"kind": "key", "key": key}


def act_wait_ms(ms: int) -> dict[str, Any]:
    """Build a ``wait_ms`` delay action dictionary."""
    return {"kind": "wait_ms", "ms": int(ms)}


def act_eval(expression: str) -> dict[str, Any]:
    """Build an ``eval`` JavaScript expression action dictionary."""
    return {"kind": "eval", "expression": expression}


def act_hover(handle: str) -> dict[str, Any]:
    """Build a ``hover`` action dictionary targeting a compact snapshot handle."""
    return {"kind": "hover", "handle": handle}


def act_select(handle: str, value: str) -> dict[str, Any]:
    """Build a ``select`` option action dictionary targeting a compact snapshot handle."""
    return {"kind": "select", "handle": handle, "value": value}


def act_scroll(
    handle: Optional[str] = None,
    delta_x: Optional[int] = None,
    delta_y: Optional[int] = None,
) -> dict[str, Any]:
    """Build a ``scroll`` action dictionary for the viewport or a specific element handle."""
    return _omit_none(
        {
            "kind": "scroll",
            "handle": handle,
            "delta_x": int(delta_x) if delta_x is not None else None,
            "delta_y": int(delta_y) if delta_y is not None else None,
        }
    )


def act_wait_for_text(
    text: str,
    absent: Optional[bool] = None,
    timeout_ms: Optional[int] = None,
) -> dict[str, Any]:
    """Build a ``wait_for_text`` action dictionary waiting for text to appear (or disappear)."""
    return _omit_none(
        {
            "kind": "wait_for_text",
            "text": text,
            "absent": bool(absent) if absent is not None else None,
            "timeout_ms": int(timeout_ms) if timeout_ms is not None else None,
        }
    )


def act_wait_for_url(
    pattern: str,
    timeout_ms: Optional[int] = None,
) -> dict[str, Any]:
    """Build a ``wait_for_url`` action dictionary waiting for the URL to match ``pattern``."""
    return _omit_none(
        {
            "kind": "wait_for_url",
            "pattern": pattern,
            "timeout_ms": int(timeout_ms) if timeout_ms is not None else None,
        }
    )


_SELECTOR_STATES = ("attached", "detached", "visible", "hidden")


def act_wait_for_selector(
    selector: str,
    timeout_ms: Optional[int] = None,
    *,
    state: Optional[Literal["attached", "detached", "visible", "hidden"]] = None,
) -> dict[str, Any]:
    """Wait for CSS matches, defaulting to attached. Hidden includes no matches."""
    if state is not None and state not in _SELECTOR_STATES:
        raise ValueError("selector state must be attached, detached, visible or hidden")
    return _omit_none(
        {
            "kind": "wait_for_selector",
            "selector": selector,
            "state": state,
            "timeout_ms": int(timeout_ms) if timeout_ms is not None else None,
        }
    )


def act_upload(
    handle: str,
    files: Union[str, Sequence[str]],
) -> dict[str, Any]:
    """Build an ``upload`` action dictionary attaching local file paths to an input handle."""
    file_list = [files] if isinstance(files, str) else [str(item) for item in files]
    return {"kind": "upload", "handle": handle, "files": file_list}


@dataclass
class ActRequest:
    """Request DTO for ``POST /v1/hands/{id}/act`` and ``POST /v1/hands/{id}/batch``."""

    actions: list[dict[str, Any]] = field(default_factory=list)

    @classmethod
    def from_dict(cls, data: Mapping[str, Any]) -> ActRequest:
        if isinstance(data, cls):
            return data
        m = _require_mapping(data, cls.__name__)
        if set(m) - {"actions"}:
            raise SahasraApiError("INVALID_CONFIG", "Use ExecuteRequest for execution options", http_status=400)
        actions = m.get("actions", [])
        _check_action_options(actions)
        return cls(actions=[dict(step) for step in actions])

    def to_dict(self) -> dict[str, Any]:
        _check_action_options(self.actions)
        return {"actions": [dict(step) for step in self.actions]}


@dataclass
class ActResponse:
    """Response DTO for ``POST /v1/hands/{id}/act`` and ``POST /v1/hands/{id}/batch``."""

    hand_id: HandId
    applied: int
    url: str
    snapshot_rev: int
    eval_results: list[Any] = field(default_factory=list)

    @classmethod
    def from_dict(cls, data: Mapping[str, Any]) -> ActResponse:
        if isinstance(data, cls):
            return data
        m = _require_mapping(data, cls.__name__)
        raw_eval_results = m.get("eval_results")
        eval_results = list(raw_eval_results) if isinstance(raw_eval_results, list) else []
        return cls(
            hand_id=str(m.get("hand_id", "")),
            applied=int(m.get("applied", 0)),
            url=str(m.get("url", "")),
            snapshot_rev=int(m.get("snapshot_rev", 0)),
            eval_results=eval_results,
        )

    def to_dict(self) -> dict[str, Any]:
        out: dict[str, Any] = {
            "hand_id": self.hand_id,
            "applied": self.applied,
            "url": self.url,
            "snapshot_rev": self.snapshot_rev,
        }
        if self.eval_results:
            out["eval_results"] = list(self.eval_results)
        return out


def _validate_operation_id(value: str) -> None:
    if (
        not isinstance(value, str) or not 1 <= len(value) <= 96
        or not value.isascii() or not all(c.isalnum() or c in "-_" for c in value)
    ):
        raise SahasraApiError("INVALID_CONFIG", "Invalid operation_id", http_status=400)


def _check_action_options(actions: Sequence[Mapping[str, Any]]) -> None:
    """Reject options likely to be ignored by older daemons before any write."""
    if not isinstance(actions, Sequence) or isinstance(actions, (str, bytes, bytearray)):
        raise SahasraApiError("INVALID_CONFIG", "Actions must be an array", http_status=400)
    for action in actions:
        if not isinstance(action, Mapping):
            raise SahasraApiError("INVALID_CONFIG", "Action steps must be objects", http_status=400)
        kind = action.get("kind")
        if _EXECUTE_OPTIONS.intersection(action):
            raise SahasraApiError("INVALID_CONFIG", "Execution options belong on execute", http_status=400)
        if kind in ("pointer_click", "fill_digits", "wait_for_value") and (
            not isinstance(action.get("handle"), str) or not action["handle"].strip()
            or (kind == "wait_for_value" and not isinstance(action.get("text"), str))
        ):
            raise SahasraApiError("INVALID_CONFIG", "Invalid action handle or text", http_status=400)
        if (
            (kind != "pointer_click" and ("button" in action or "modifiers" in action))
            or "normalization" in action or (kind != "wait_for_value" and "stable_ms" in action)
        ):
            raise SahasraApiError(
                "INVALID_CONFIG", "Use pointer_click, fill_digits or wait_for_value wire actions", http_status=400
            )
        try:
            if kind == "pointer_click":
                act_pointer_click(action.get("handle"), button=action.get("button", "left"),
                                  modifiers=action.get("modifiers"))
            elif kind == "fill_digits":
                act_fill_digits(action.get("handle"), action.get("text"))
            elif kind == "wait_for_value":
                act_wait_for_value(action.get("handle"), action.get("text"),
                                   stable_ms=action.get("stable_ms"), timeout_ms=action.get("timeout_ms"))
        except ValueError as exc:
            raise SahasraApiError("INVALID_CONFIG", str(exc), http_status=400) from exc


@dataclass
class ExecuteRequest:
    """One guarded execution. expected_rev is a diff cursor. if_rev is a precondition."""

    actions: list[ActKind]
    operation_id: Optional[str] = None
    if_rev: Optional[int] = None
    if_tab_id: Optional[str] = None
    if_url: Optional[str] = None
    expected_rev: Optional[int] = None
    return_diff: Optional[bool] = None
    return_snapshot: Optional[bool] = None
    include_text: Optional[bool] = None
    include_iframes: Optional[bool] = None
    expect_text: Optional[str] = None
    expect_timeout_ms: Optional[int] = None
    dispatch_before_unix_ms: Optional[int] = None

    @classmethod
    def from_dict(cls, data: Mapping[str, Any]) -> ExecuteRequest:
        if isinstance(data, cls):
            return data
        if not isinstance(data, Mapping) or "actions" not in data:
            raise SahasraApiError("INVALID_CONFIG", "execute requires actions", http_status=400)
        if set(data) - {"actions", *_EXECUTE_OPTIONS}:
            raise SahasraApiError("INVALID_CONFIG", "Unknown execution parameter", http_status=400)
        if any(data[key] is None for key in data):
            raise SahasraApiError("INVALID_CONFIG", "Execute parameters must not be null", http_status=400)
        return cls(**dict(data))

    def to_dict(self) -> dict[str, Any]:
        if not isinstance(self.actions, list) or not self.actions:
            raise SahasraApiError("INVALID_CONFIG", "execute requires a nonempty action list", http_status=400)
        _check_action_options(self.actions)
        if self.operation_id is not None:
            _validate_operation_id(self.operation_id)
        for key in ("if_url", "if_tab_id", "expect_text"):
            value = getattr(self, key)
            if value is not None and (not isinstance(value, str) or not value.strip()):
                raise SahasraApiError("INVALID_CONFIG", f"{key} must be a nonempty string", http_status=400)
        if self.return_snapshot and not self.return_diff:
            raise SahasraApiError("INVALID_CONFIG", "return_snapshot requires return_diff", http_status=400)
        for key in ("return_diff", "return_snapshot", "include_text", "include_iframes"):
            value = getattr(self, key)
            if value is not None and not isinstance(value, bool):
                raise SahasraApiError("INVALID_CONFIG", f"{key} must be boolean", http_status=400)
        for key, lower in (("if_rev", 1), ("expected_rev", 0), ("dispatch_before_unix_ms", 0)):
            value = getattr(self, key)
            if value is not None and (type(value) is not int or not lower <= value < 2**64):
                raise SahasraApiError("INVALID_CONFIG", f"Invalid {key}", http_status=400)
        ms = self.expect_timeout_ms
        if ms is not None and (not self.expect_text or type(ms) is not int or not 50 <= ms <= 30000):
            raise SahasraApiError("INVALID_CONFIG", "expect_timeout_ms requires expect_text and 50..30000 ms", http_status=400)
        return _omit_none({**vars(self), "actions": [dict(step) for step in self.actions]})


_EXECUTE_OPTIONS = frozenset(item.name for item in fields(ExecuteRequest)) - {"actions"}


@dataclass
class ExecutionProgress:
    """Observed UI progress. A failed step may itself have side effects."""

    outcome: ExecutionOutcome
    completed_steps: int
    operation_id: Optional[str] = None
    failed_step: Optional[int] = None
    evidence: Optional[ExecutionEvidence] = None
    snapshot_rev: Optional[int] = None
    error_code: Optional[str] = None
    enclave: Optional[str] = None

    @classmethod
    def from_dict(cls, data: Mapping[str, Any]) -> ExecutionProgress:
        if isinstance(data, cls):
            return data
        m = _require_mapping(data, cls.__name__)
        if (m.get("outcome") not in get_args(ExecutionOutcome)
                or type(m.get("completed_steps")) is not int or m["completed_steps"] < 0):
            raise SahasraApiError("PROTOCOL_ERROR", "Invalid execution progress", http_status=502)
        return cls(**{item.name: m[item.name] for item in fields(cls) if item.name in m})

    def to_dict(self) -> dict[str, Any]:
        return _omit_none(vars(self))

    def check_id(self, expected: Optional[str]) -> None:
        if expected is not None and self.operation_id != expected:
            raise SahasraApiError("PROTOCOL_ERROR", "Unexpected operation ID", http_status=502)


@dataclass(kw_only=True)
class ExecuteResponse(ActResponse):
    """An act result and its execution evidence, optionally with a snapshot diff."""

    execution: ExecutionProgress
    diff: Optional[str] = None
    snapshot: Optional[SnapshotResponse] = None

    @classmethod
    def from_dict(cls, data: Mapping[str, Any]) -> ExecuteResponse:
        if isinstance(data, cls):
            return data
        m = _require_mapping(data, cls.__name__)
        return cls(
            **vars(ActResponse.from_dict(m)),
            execution=ExecutionProgress.from_dict(m.get("execution")),
            diff=m.get("diff"),
            snapshot=SnapshotResponse.from_dict(m["snapshot"]) if m.get("snapshot") is not None else None,
        )

    def check_request(self, request: Mapping[str, Any]) -> None:
        self.execution.check_id(request.get("operation_id"))
        if (
            (request.get("return_diff") and not isinstance(self.diff, str))
            or (request.get("return_snapshot") and self.snapshot is None)
        ):
            raise SahasraApiError(
                "PROTOCOL_ERROR", "Missing requested execution diff or snapshot",
                http_status=502, execution=self.execution,
            )

    def to_dict(self) -> dict[str, Any]:
        return _omit_none({
            **super().to_dict(), "execution": self.execution.to_dict(), "diff": self.diff,
            "snapshot": self.snapshot.to_dict() if self.snapshot is not None else None,
        })


@dataclass
class TakeoverRequest:
    """Request DTO for ``POST /v1/hands/{id}/takeover``."""

    reason: Optional[str] = None

    @classmethod
    def from_dict(cls, data: Mapping[str, Any]) -> TakeoverRequest:
        if isinstance(data, cls):
            return data
        m = _require_mapping(data, cls.__name__)
        return cls(reason=m.get("reason"))

    def to_dict(self) -> dict[str, Any]:
        return _omit_none({"reason": self.reason})


@dataclass
class TakeoverResponse:
    """Response DTO for ``POST /v1/hands/{id}/takeover``."""

    hand_id: HandId
    state: HandState
    interaction_mode: InteractionMode
    takeover_token: str
    agent_queue_frozen: bool
    zero_restart: bool
    reason: str
    url: Optional[str] = None

    @classmethod
    def from_dict(cls, data: Mapping[str, Any]) -> TakeoverResponse:
        if isinstance(data, cls):
            return data
        m = _require_mapping(data, cls.__name__)
        return cls(
            hand_id=str(m.get("hand_id", "")),
            state=m.get("state", "paused"),
            interaction_mode=m.get("interaction_mode", "takeover"),
            takeover_token=str(m.get("takeover_token", "")),
            agent_queue_frozen=bool(m.get("agent_queue_frozen", True)),
            zero_restart=bool(m.get("zero_restart", True)),
            reason=str(m.get("reason", "")),
            url=m.get("url"),
        )

    def to_dict(self) -> dict[str, Any]:
        return {
            "hand_id": self.hand_id,
            "state": self.state,
            "interaction_mode": self.interaction_mode,
            "takeover_token": self.takeover_token,
            "agent_queue_frozen": self.agent_queue_frozen,
            "zero_restart": self.zero_restart,
            "reason": self.reason,
            "url": self.url,
        }


@dataclass
class ResumeRequest:
    """Request DTO for ``POST /v1/hands/{id}/resume``."""

    human_note: Optional[str] = None
    snapshot: bool = True

    @classmethod
    def from_dict(cls, data: Mapping[str, Any]) -> ResumeRequest:
        if isinstance(data, cls):
            return data
        m = _require_mapping(data, cls.__name__)
        human_note = m.get("human_note")
        if human_note is None:
            human_note = m.get("note")
        return cls(
            human_note=human_note,
            snapshot=bool(m.get("snapshot", True)),
        )

    def to_dict(self) -> dict[str, Any]:
        return _omit_none(
            {
                "human_note": self.human_note,
                "snapshot": self.snapshot,
            }
        )


@dataclass
class ResumeResponse:
    """Response DTO for ``POST /v1/hands/{id}/resume``."""

    hand_id: HandId
    previous_state: HandState
    state: HandState
    interaction_mode: InteractionMode
    url: Optional[str] = None
    snapshot_rev: int = 0
    human_note: Optional[str] = None
    agent_queue_frozen: bool = False
    restored_from_checkpoint: bool = False
    cookies_restored: int = 0
    local_storage_restored: int = 0
    engine: Optional[BrowserEngine] = None

    @classmethod
    def from_dict(cls, data: Mapping[str, Any]) -> ResumeResponse:
        if isinstance(data, cls):
            return data
        m = _require_mapping(data, cls.__name__)
        return cls(
            hand_id=str(m.get("hand_id", "")),
            previous_state=m.get("previous_state", "paused"),
            state=m.get("state", "running"),
            interaction_mode=m.get("interaction_mode", "headless"),
            url=m.get("url"),
            snapshot_rev=int(m.get("snapshot_rev", 0)),
            human_note=m.get("human_note"),
            agent_queue_frozen=bool(m.get("agent_queue_frozen", False)),
            restored_from_checkpoint=bool(m.get("restored_from_checkpoint", False)),
            cookies_restored=int(m.get("cookies_restored", 0)),
            local_storage_restored=int(m.get("local_storage_restored", 0)),
            engine=m.get("engine"),
        )

    def to_dict(self) -> dict[str, Any]:
        data = {
            "hand_id": self.hand_id,
            "previous_state": self.previous_state,
            "state": self.state,
            "interaction_mode": self.interaction_mode,
            "url": self.url,
            "snapshot_rev": self.snapshot_rev,
            "human_note": self.human_note,
            "agent_queue_frozen": self.agent_queue_frozen,
            "restored_from_checkpoint": self.restored_from_checkpoint,
            "cookies_restored": self.cookies_restored,
            "local_storage_restored": self.local_storage_restored,
        }
        if self.engine is not None:
            data["engine"] = self.engine
        return data


@dataclass
class HibernateRequest:
    """Request DTO for ``POST /v1/hands/{id}/hibernate``."""

    reason: Optional[str] = None

    @classmethod
    def from_dict(cls, data: Mapping[str, Any]) -> HibernateRequest:
        if isinstance(data, cls):
            return data
        m = _require_mapping(data, cls.__name__)
        return cls(reason=m.get("reason"))

    def to_dict(self) -> dict[str, Any]:
        return _omit_none({"reason": self.reason})


@dataclass
class HibernateResponse:
    """Response DTO for ``POST /v1/hands/{id}/hibernate``."""

    hand_id: HandId
    previous_state: HandState
    state: HandState
    child_processes: int = 0
    rss_mb: int = 0
    checkpoint_saved: bool = True
    url: Optional[str] = None
    cookies_saved: int = 0
    local_storage_keys: int = 0

    @classmethod
    def from_dict(cls, data: Mapping[str, Any]) -> HibernateResponse:
        if isinstance(data, cls):
            return data
        m = _require_mapping(data, cls.__name__)
        return cls(
            hand_id=str(m.get("hand_id", "")),
            previous_state=m.get("previous_state", "running"),
            state=m.get("state", "hibernated"),
            child_processes=int(m.get("child_processes", 0)),
            rss_mb=int(m.get("rss_mb", 0)),
            checkpoint_saved=bool(m.get("checkpoint_saved", True)),
            url=m.get("url"),
            cookies_saved=int(m.get("cookies_saved", 0)),
            local_storage_keys=int(m.get("local_storage_keys", 0)),
        )

    def to_dict(self) -> dict[str, Any]:
        return {
            "hand_id": self.hand_id,
            "previous_state": self.previous_state,
            "state": self.state,
            "child_processes": self.child_processes,
            "rss_mb": self.rss_mb,
            "checkpoint_saved": self.checkpoint_saved,
            "url": self.url,
            "cookies_saved": self.cookies_saved,
            "local_storage_keys": self.local_storage_keys,
        }


@dataclass
class MigrateRequest:
    """Request DTO for ``POST /v1/hands/{id}/migrate``."""

    target_mode: EngineMode
    target_engine: Optional[BrowserEngine] = None
    reason: Optional[str] = None

    @classmethod
    def from_dict(cls, data: Mapping[str, Any]) -> MigrateRequest:
        if isinstance(data, cls):
            return data
        m = _require_mapping(data, cls.__name__)
        target_mode = m.get("target_mode") or m.get("to_mode") or m.get("mode") or "full"
        target_engine = (
            m.get("target_engine")
            if m.get("target_engine") is not None
            else m.get("to_engine") if m.get("to_engine") is not None else m.get("engine")
        )
        return cls(
            target_mode=target_mode,
            target_engine=target_engine,
            reason=m.get("reason"),
        )

    def to_dict(self) -> dict[str, Any]:
        return _omit_none(
            {
                "target_mode": self.target_mode,
                "target_engine": self.target_engine,
                "reason": self.reason,
            }
        )


@dataclass
class MigrationReport:
    """Structured fidelity report returned by ``POST /v1/hands/{id}/migrate``."""

    hand_id: HandId
    from_mode: EngineMode
    to_mode: EngineMode
    from_engine: BrowserEngine
    to_engine: BrowserEngine
    url: Optional[str] = None
    url_preserved: bool = False
    cookies_migrated: int = 0
    cookies_total: int = 0
    local_storage_migrated: int = 0
    local_storage_total: int = 0
    dom_state_preserved: bool = False
    duration_ms: int = 0
    fallback_reason: Optional[str] = None
    warnings: list[str] = field(default_factory=list)
    non_migratable_items: list[str] = field(default_factory=list)

    @property
    def source_mode(self) -> EngineMode:
        return self.from_mode

    @property
    def target_mode(self) -> EngineMode:
        return self.to_mode

    @property
    def source_engine(self) -> BrowserEngine:
        return self.from_engine

    @property
    def target_engine(self) -> BrowserEngine:
        return self.to_engine

    @property
    def elapsed_ms(self) -> int:
        return self.duration_ms

    @property
    def local_storage_keys_migrated(self) -> int:
        return self.local_storage_migrated

    @property
    def local_storage_keys_total(self) -> int:
        return self.local_storage_total

    @classmethod
    def from_dict(cls, data: Mapping[str, Any]) -> MigrationReport:
        if isinstance(data, cls):
            return data
        m = _require_mapping(data, cls.__name__)
        from_mode = m.get("from_mode") or m.get("source_mode") or "eco"
        to_mode = m.get("to_mode") or m.get("target_mode") or "full"
        from_engine = m.get("from_engine") or m.get("source_engine") or "chromium"
        to_engine = m.get("to_engine") or m.get("target_engine") or "chromium"
        url = m.get("url")
        url_preserved = (
            bool(m["url_preserved"]) if "url_preserved" in m else (url is not None)
        )
        cookies_migrated = int(m.get("cookies_migrated", 0))
        cookies_total = int(
            m["cookies_total"] if m.get("cookies_total") is not None else cookies_migrated
        )
        ls_migrated_raw = (
            m["local_storage_migrated"]
            if m.get("local_storage_migrated") is not None
            else m.get("local_storage_keys_migrated", 0)
        )
        ls_migrated = int(ls_migrated_raw)
        ls_total_raw = (
            m["local_storage_total"]
            if m.get("local_storage_total") is not None
            else m.get("local_storage_keys_total")
        )
        ls_total = int(ls_total_raw) if ls_total_raw is not None else ls_migrated
        duration_raw = (
            m["duration_ms"]
            if m.get("duration_ms") is not None
            else m.get("elapsed_ms", 0)
        )
        return cls(
            hand_id=str(m.get("hand_id", "")),
            from_mode=from_mode,
            to_mode=to_mode,
            from_engine=from_engine,
            to_engine=to_engine,
            url=url,
            url_preserved=url_preserved,
            cookies_migrated=cookies_migrated,
            cookies_total=cookies_total,
            local_storage_migrated=ls_migrated,
            local_storage_total=ls_total,
            dom_state_preserved=bool(m.get("dom_state_preserved", False)),
            duration_ms=int(duration_raw),
            fallback_reason=m.get("fallback_reason"),
            warnings=_as_str_list(m.get("warnings")),
            non_migratable_items=_as_str_list(m.get("non_migratable_items")),
        )

    def to_dict(self) -> dict[str, Any]:
        out: dict[str, Any] = {
            "hand_id": self.hand_id,
            "from_mode": self.from_mode,
            "to_mode": self.to_mode,
            "from_engine": self.from_engine,
            "to_engine": self.to_engine,
            "url": self.url,
            "url_preserved": self.url_preserved,
            "cookies_migrated": self.cookies_migrated,
            "cookies_total": self.cookies_total,
            "local_storage_migrated": self.local_storage_migrated,
            "local_storage_total": self.local_storage_total,
            "dom_state_preserved": self.dom_state_preserved,
            "duration_ms": self.duration_ms,
            "warnings": list(self.warnings),
            "non_migratable_items": list(self.non_migratable_items),
        }
        if self.fallback_reason is not None:
            out["fallback_reason"] = self.fallback_reason
        return out


# ---------------------------------------------------------------------------
# Swarm DTOs
# ---------------------------------------------------------------------------


@dataclass
class SwarmTaskSpec:
    """Single task entry in a :class:`SwarmRunRequest`."""

    id: str
    url: str
    name: Optional[str] = None
    enclave: Optional[str] = None
    actions: list[dict[str, Any]] = field(default_factory=list)
    timeout_secs: Optional[int] = None

    @classmethod
    def from_dict(cls, data: Mapping[str, Any]) -> SwarmTaskSpec:
        if isinstance(data, cls):
            return data
        m = _require_mapping(data, cls.__name__)
        return cls(
            id=str(m.get("id", "")),
            url=str(m.get("url", "")),
            name=m.get("name"),
            enclave=m.get("enclave"),
            actions=_as_dict_list(m.get("actions")),
            timeout_secs=_as_optional_int(m.get("timeout_secs")),
        )

    def to_dict(self) -> dict[str, Any]:
        return _omit_none(
            {
                "id": self.id,
                "name": self.name,
                "enclave": self.enclave,
                "url": self.url,
                "actions": _as_dict_list(self.actions),
                "timeout_secs": self.timeout_secs,
            }
        )


@dataclass
class SwarmRunRequest:
    """Request DTO for ``POST /v1/swarms``."""

    tasks: list[SwarmTaskSpec] = field(default_factory=list)
    concurrency: int = 4
    enclave: str = "default"

    @classmethod
    def from_dict(cls, data: Mapping[str, Any]) -> SwarmRunRequest:
        if isinstance(data, cls):
            return data
        m = _require_mapping(data, cls.__name__)
        raw_tasks = m.get("tasks")
        tasks = (
            [SwarmTaskSpec.from_dict(task) for task in raw_tasks]
            if isinstance(raw_tasks, list)
            else []
        )
        return cls(
            tasks=tasks,
            concurrency=int(m.get("concurrency", 4)),
            enclave=str(m.get("enclave") or "default"),
        )

    def to_dict(self) -> dict[str, Any]:
        serialized_tasks = [
            task.to_dict()
            if isinstance(task, SwarmTaskSpec)
            else SwarmTaskSpec.from_dict(task).to_dict()
            for task in self.tasks
        ]
        return {
            "concurrency": self.concurrency,
            "enclave": self.enclave,
            "tasks": serialized_tasks,
        }


@dataclass
class SwarmTaskResult:
    """Per-task execution outcome reported inside :class:`SwarmRunStatus`."""

    task_id: str
    hand_id: Optional[HandId] = None
    state: SwarmTaskState = "queued"
    url: Optional[str] = None
    elapsed_ms: int = 0
    snapshot_rev: Optional[int] = None
    output: Optional[str] = None
    error: Optional[str] = None

    @classmethod
    def from_dict(cls, data: Mapping[str, Any]) -> SwarmTaskResult:
        if isinstance(data, cls):
            return data
        m = _require_mapping(data, cls.__name__)
        return cls(
            task_id=str(m.get("task_id", "")),
            hand_id=m.get("hand_id"),
            state=m.get("state", "queued"),
            url=m.get("url"),
            elapsed_ms=int(m.get("elapsed_ms", 0)),
            snapshot_rev=_as_optional_int(m.get("snapshot_rev")),
            output=m.get("output"),
            error=m.get("error"),
        )

    def to_dict(self) -> dict[str, Any]:
        return {
            "task_id": self.task_id,
            "hand_id": self.hand_id,
            "state": self.state,
            "url": self.url,
            "elapsed_ms": self.elapsed_ms,
            "snapshot_rev": self.snapshot_rev,
            "output": self.output,
            "error": self.error,
        }


@dataclass
class SwarmRunStatus:
    """Aggregated status DTO returned by ``/v1/swarms`` endpoints."""

    swarm_id: str
    total: int
    completed: int
    failed: int
    running: int
    results: list[SwarmTaskResult] = field(default_factory=list)

    @classmethod
    def from_dict(cls, data: Mapping[str, Any]) -> SwarmRunStatus:
        if isinstance(data, cls):
            return data
        m = _require_mapping(data, cls.__name__)
        raw_results = m.get("results")
        results = (
            [SwarmTaskResult.from_dict(item) for item in raw_results]
            if isinstance(raw_results, list)
            else []
        )
        return cls(
            swarm_id=str(m.get("swarm_id", "")),
            total=int(m.get("total", 0)),
            completed=int(m.get("completed", 0)),
            failed=int(m.get("failed", 0)),
            running=int(m.get("running", 0)),
            results=results,
        )

    def to_dict(self) -> dict[str, Any]:
        return {
            "swarm_id": self.swarm_id,
            "total": self.total,
            "completed": self.completed,
            "failed": self.failed,
            "running": self.running,
            "results": [r.to_dict() for r in self.results],
        }


# ---------------------------------------------------------------------------
# Workflow DAG DTOs (`crates/sahasrad/src/phase456.rs`)
# ---------------------------------------------------------------------------


@dataclass
class DagNodeSpec:
    """Declarative node specification submitted inside :class:`DagRunRequest`."""

    id: str
    kind: str
    name: Optional[str] = None
    enclave: Optional[str] = None
    url: Optional[str] = None
    actions: list[dict[str, Any]] = field(default_factory=list)
    command: list[str] = field(default_factory=list)
    env: dict[str, str] = field(default_factory=dict)
    prompt: Optional[str] = None
    required_reviewers: int = 0
    depends_on: list[str] = field(default_factory=list)
    timeout_ms: Optional[int] = None
    retry_max: int = 0

    @classmethod
    def from_dict(cls, data: Mapping[str, Any]) -> DagNodeSpec:
        if isinstance(data, cls):
            return data
        m = _require_mapping(data, cls.__name__)
        return cls(
            id=str(m.get("id", "")),
            kind=str(m.get("kind", "")),
            name=m.get("name"),
            enclave=m.get("enclave"),
            url=m.get("url"),
            actions=_as_dict_list(m.get("actions")),
            command=_as_str_list(m.get("command")),
            env=_as_str_dict(m.get("env")),
            prompt=m.get("prompt"),
            required_reviewers=int(m.get("required_reviewers", 0)),
            depends_on=_as_str_list(m.get("depends_on")),
            timeout_ms=_as_optional_int(m.get("timeout_ms")),
            retry_max=int(m.get("retry_max", 0)),
        )

    def to_dict(self) -> dict[str, Any]:
        return _omit_none(
            {
                "id": self.id,
                "name": self.name,
                "kind": self.kind,
                "enclave": self.enclave,
                "url": self.url,
                "actions": _as_dict_list(self.actions),
                "command": list(self.command),
                "env": dict(self.env),
                "prompt": self.prompt,
                "required_reviewers": self.required_reviewers,
                "depends_on": list(self.depends_on),
                "timeout_ms": self.timeout_ms,
                "retry_max": self.retry_max,
            }
        )


@dataclass
class DagRunRequest:
    """Request DTO for ``POST /v1/dags/runs``."""

    name: str
    nodes: list[DagNodeSpec] = field(default_factory=list)
    concurrency: int = 4
    enclave: Optional[str] = None

    @classmethod
    def from_dict(cls, data: Mapping[str, Any]) -> DagRunRequest:
        if isinstance(data, cls):
            return data
        m = _require_mapping(data, cls.__name__)
        raw_nodes = m.get("nodes")
        nodes = (
            [DagNodeSpec.from_dict(node) for node in raw_nodes]
            if isinstance(raw_nodes, list)
            else []
        )
        name = m.get("name")
        if name is None:
            name = m.get("workflow_name", "")
        return cls(
            name=str(name),
            nodes=nodes,
            concurrency=int(m.get("concurrency", 4)),
            enclave=m.get("enclave"),
        )

    def to_dict(self) -> dict[str, Any]:
        serialized_nodes = [
            node.to_dict()
            if isinstance(node, DagNodeSpec)
            else DagNodeSpec.from_dict(node).to_dict()
            for node in self.nodes
        ]
        return _omit_none(
            {
                "name": self.name,
                "concurrency": self.concurrency,
                "enclave": self.enclave,
                "nodes": serialized_nodes,
            }
        )


@dataclass
class DagApproveRequest:
    """Request DTO for ``POST /v1/dags/runs/{id}/approve``."""

    node_id: str
    approved: bool = True
    reviewer: Optional[str] = None
    note: Optional[str] = None

    @classmethod
    def from_dict(cls, data: Mapping[str, Any]) -> DagApproveRequest:
        if isinstance(data, cls):
            return data
        m = _require_mapping(data, cls.__name__)
        note = m.get("note")
        if note is None:
            note = m.get("reason")
        return cls(
            node_id=str(m.get("node_id", "")),
            approved=bool(m.get("approved", True)),
            reviewer=m.get("reviewer"),
            note=note,
        )

    def to_dict(self) -> dict[str, Any]:
        return _omit_none(
            {
                "node_id": self.node_id,
                "approved": self.approved,
                "reviewer": self.reviewer,
                "note": self.note,
            }
        )


@dataclass
class DagNodeStatusDto:
    """Per-node status snapshot included inside :class:`DagRunSummary`."""

    node_id: str
    kind: str
    status: DagNodeStatus
    depends_on: list[str] = field(default_factory=list)
    hand_id: Optional[HandId] = None
    output: Optional[str] = None
    error: Optional[str] = None
    attempts: int = 0
    started_at: Optional[str] = None
    finished_at: Optional[str] = None

    @classmethod
    def from_dict(cls, data: Mapping[str, Any]) -> DagNodeStatusDto:
        if isinstance(data, cls):
            return data
        m = _require_mapping(data, cls.__name__)
        return cls(
            node_id=str(m.get("node_id", "")),
            kind=str(m.get("kind", "")),
            status=m.get("status", "pending"),
            depends_on=_as_str_list(m.get("depends_on")),
            hand_id=m.get("hand_id"),
            output=m.get("output"),
            error=m.get("error"),
            attempts=int(m.get("attempts", 0)),
            started_at=m.get("started_at"),
            finished_at=m.get("finished_at"),
        )

    def to_dict(self) -> dict[str, Any]:
        out: dict[str, Any] = {
            "node_id": self.node_id,
            "kind": self.kind,
            "status": self.status,
            "depends_on": list(self.depends_on),
            "attempts": self.attempts,
        }
        if self.hand_id is not None:
            out["hand_id"] = self.hand_id
        if self.output is not None:
            out["output"] = self.output
        if self.error is not None:
            out["error"] = self.error
        if self.started_at is not None:
            out["started_at"] = self.started_at
        if self.finished_at is not None:
            out["finished_at"] = self.finished_at
        return out


@dataclass
class DagRunSummary:
    """Structured summary of a workflow DAG run returned by ``/v1/dags/runs*`` endpoints."""

    run_id: str
    workflow_name: str
    state: str
    pending_gates: list[str] = field(default_factory=list)
    failed_nodes: list[str] = field(default_factory=list)
    rejected_gate: Optional[str] = None
    rejection_reason: Optional[str] = None
    total_nodes: int = 0
    completed_nodes: int = 0
    executed_waves: list[list[str]] = field(default_factory=list)
    nodes: list[DagNodeStatusDto] = field(default_factory=list)
    checkpoint: dict[str, Any] = field(default_factory=dict)
    created_at: str = ""
    updated_at: str = ""

    @classmethod
    def from_dict(cls, data: Mapping[str, Any]) -> DagRunSummary:
        if isinstance(data, cls):
            return data
        m = _require_mapping(data, cls.__name__)
        raw_waves = m.get("executed_waves")
        waves = (
            [_as_str_list(wave) for wave in raw_waves if isinstance(wave, list)]
            if isinstance(raw_waves, list)
            else []
        )
        raw_nodes = m.get("nodes")
        nodes = (
            [DagNodeStatusDto.from_dict(node) for node in raw_nodes]
            if isinstance(raw_nodes, list)
            else []
        )
        raw_checkpoint = m.get("checkpoint")
        checkpoint = dict(raw_checkpoint) if isinstance(raw_checkpoint, Mapping) else {}
        return cls(
            run_id=str(m.get("run_id", "")),
            workflow_name=str(m.get("workflow_name", "")),
            state=str(m.get("state", "")),
            pending_gates=_as_str_list(m.get("pending_gates")),
            failed_nodes=_as_str_list(m.get("failed_nodes")),
            rejected_gate=m.get("rejected_gate"),
            rejection_reason=m.get("rejection_reason"),
            total_nodes=int(m.get("total_nodes", len(nodes))),
            completed_nodes=int(m.get("completed_nodes", 0)),
            executed_waves=waves,
            nodes=nodes,
            checkpoint=checkpoint,
            created_at=str(m.get("created_at", "")),
            updated_at=str(m.get("updated_at", "")),
        )

    def to_dict(self) -> dict[str, Any]:
        out: dict[str, Any] = {
            "run_id": self.run_id,
            "workflow_name": self.workflow_name,
            "state": self.state,
            "pending_gates": list(self.pending_gates),
            "failed_nodes": list(self.failed_nodes),
            "total_nodes": self.total_nodes,
            "completed_nodes": self.completed_nodes,
            "executed_waves": [list(w) for w in self.executed_waves],
            "nodes": [n.to_dict() for n in self.nodes],
            "checkpoint": dict(self.checkpoint),
            "created_at": self.created_at,
            "updated_at": self.updated_at,
        }
        if self.rejected_gate is not None:
            out["rejected_gate"] = self.rejected_gate
        if self.rejection_reason is not None:
            out["rejection_reason"] = self.rejection_reason
        return out


# ---------------------------------------------------------------------------
# Multi-Cursor DTOs (`crates/sahasrad/src/phase456.rs`)
# ---------------------------------------------------------------------------


@dataclass
class MultiCursorFollowerSpec:
    """Follower registration payload for :class:`CreateMultiCursorGroupRequest`."""

    hand_id: HandId
    enclave: Optional[str] = None
    vars: dict[str, str] = field(default_factory=dict)
    secrets: dict[str, str] = field(default_factory=dict)

    def __repr__(self) -> str:
        redacted_secrets = {k: _REDACTED for k in self.secrets}
        return (
            f"MultiCursorFollowerSpec(hand_id={self.hand_id!r}, enclave={self.enclave!r}, "
            f"vars={self.vars!r}, secrets={redacted_secrets!r})"
        )

    @classmethod
    def from_dict(cls, data: Union[str, Mapping[str, Any]]) -> MultiCursorFollowerSpec:
        if isinstance(data, cls):
            return data
        if isinstance(data, str):
            return cls(hand_id=data)
        m = _require_mapping(data, cls.__name__)
        return cls(
            hand_id=str(m.get("hand_id", "")),
            enclave=m.get("enclave"),
            vars=_as_str_dict(m.get("vars")),
            secrets=_as_str_dict(m.get("secrets")),
        )

    def to_dict(self) -> dict[str, Any]:
        return _omit_none(
            {
                "hand_id": self.hand_id,
                "enclave": self.enclave,
                "vars": dict(self.vars),
                "secrets": dict(self.secrets),
            }
        )


@dataclass
class CreateMultiCursorGroupRequest:
    """Request DTO for ``POST /v1/multicursor/groups``."""

    leader: HandId
    followers: list[MultiCursorFollowerSpec] = field(default_factory=list)
    group_id: Optional[str] = None
    jitter_min_ms: int = 0
    jitter_max_ms: int = 0

    @classmethod
    def from_dict(cls, data: Mapping[str, Any]) -> CreateMultiCursorGroupRequest:
        if isinstance(data, cls):
            return data
        m = _require_mapping(data, cls.__name__)
        raw_followers = m.get("followers")
        followers = (
            [MultiCursorFollowerSpec.from_dict(f) for f in raw_followers]
            if isinstance(raw_followers, list)
            else []
        )
        return cls(
            leader=str(m.get("leader", "")),
            followers=followers,
            group_id=m.get("group_id"),
            jitter_min_ms=int(m.get("jitter_min_ms", 0)),
            jitter_max_ms=int(m.get("jitter_max_ms", 0)),
        )

    def to_dict(self) -> dict[str, Any]:
        serialized_followers = [
            f.to_dict()
            if isinstance(f, MultiCursorFollowerSpec)
            else MultiCursorFollowerSpec.from_dict(f).to_dict()
            for f in self.followers
        ]
        return _omit_none(
            {
                "group_id": self.group_id,
                "leader": self.leader,
                "followers": serialized_followers,
                "jitter_min_ms": self.jitter_min_ms,
                "jitter_max_ms": self.jitter_max_ms,
            }
        )


@dataclass
class MultiCursorGroupInfo:
    """Metadata snapshot for a registered Multi-Cursor sync group."""

    group_id: str
    leader: HandId
    followers: list[HandId] = field(default_factory=list)
    jitter_min_ms: int = 0
    jitter_max_ms: int = 0
    broadcasts_sent: int = 0
    created_at: str = ""

    @classmethod
    def from_dict(cls, data: Mapping[str, Any]) -> MultiCursorGroupInfo:
        if isinstance(data, cls):
            return data
        m = _require_mapping(data, cls.__name__)
        return cls(
            group_id=str(m.get("group_id", "")),
            leader=str(m.get("leader", "")),
            followers=_as_str_list(m.get("followers")),
            jitter_min_ms=int(m.get("jitter_min_ms", 0)),
            jitter_max_ms=int(m.get("jitter_max_ms", 0)),
            broadcasts_sent=int(m.get("broadcasts_sent", 0)),
            created_at=str(m.get("created_at", "")),
        )

    def to_dict(self) -> dict[str, Any]:
        return {
            "group_id": self.group_id,
            "leader": self.leader,
            "followers": list(self.followers),
            "jitter_min_ms": self.jitter_min_ms,
            "jitter_max_ms": self.jitter_max_ms,
            "broadcasts_sent": self.broadcasts_sent,
            "created_at": self.created_at,
        }


@dataclass
class MultiCursorBroadcastRequest:
    """Request DTO for ``POST /v1/multicursor/groups/{id}/broadcast``."""

    action: dict[str, Any]
    extra_vars: dict[str, str] = field(default_factory=dict)
    extra_secrets: dict[str, str] = field(default_factory=dict)

    def __repr__(self) -> str:
        redacted_secrets = {k: _REDACTED for k in self.extra_secrets}
        return (
            f"MultiCursorBroadcastRequest(action={self.action!r}, "
            f"extra_vars={self.extra_vars!r}, extra_secrets={redacted_secrets!r})"
        )

    @classmethod
    def from_dict(cls, data: Mapping[str, Any]) -> MultiCursorBroadcastRequest:
        if isinstance(data, cls):
            return data
        m = _require_mapping(data, cls.__name__)
        raw_action = m.get("action")
        action = dict(raw_action) if isinstance(raw_action, Mapping) else {}
        return cls(
            action=action,
            extra_vars=_as_str_dict(m.get("extra_vars")),
            extra_secrets=_as_str_dict(m.get("extra_secrets")),
        )

    def to_dict(self) -> dict[str, Any]:
        return {
            "action": dict(self.action),
            "extra_vars": dict(self.extra_vars),
            "extra_secrets": dict(self.extra_secrets),
        }


@dataclass
class MultiCursorDeliveryDto:
    """Per-follower delivery status and leak-free redacted summary for a broadcast."""

    hand_id: HandId
    status: FollowerDeliveryStatus
    redacted_summary: Optional[str] = None
    error: Optional[str] = None
    jitter_ms: int = 0

    @classmethod
    def from_dict(cls, data: Mapping[str, Any]) -> MultiCursorDeliveryDto:
        if isinstance(data, cls):
            return data
        m = _require_mapping(data, cls.__name__)
        return cls(
            hand_id=str(m.get("hand_id", "")),
            status=m.get("status", "delivered"),
            redacted_summary=m.get("redacted_summary"),
            error=m.get("error"),
            jitter_ms=int(m.get("jitter_ms", 0)),
        )

    def to_dict(self) -> dict[str, Any]:
        out: dict[str, Any] = {
            "hand_id": self.hand_id,
            "status": self.status,
            "jitter_ms": self.jitter_ms,
        }
        if self.redacted_summary is not None:
            out["redacted_summary"] = self.redacted_summary
        if self.error is not None:
            out["error"] = self.error
        return out


@dataclass
class MultiCursorBroadcastSummary:
    """Aggregated summary returned by ``POST /v1/multicursor/groups/{id}/broadcast``."""

    seq: int
    group_id: str
    leader: HandId
    total_followers: int
    delivered: int
    skipped: int
    failed: int
    deliveries: list[MultiCursorDeliveryDto] = field(default_factory=list)
    timestamp: str = ""

    @classmethod
    def from_dict(cls, data: Mapping[str, Any]) -> MultiCursorBroadcastSummary:
        if isinstance(data, cls):
            return data
        m = _require_mapping(data, cls.__name__)
        raw_deliveries = m.get("deliveries")
        if raw_deliveries is None:
            raw_deliveries = m.get("followers")
        deliveries = (
            [MultiCursorDeliveryDto.from_dict(item) for item in raw_deliveries]
            if isinstance(raw_deliveries, list)
            else []
        )
        return cls(
            seq=int(m.get("seq", 0)),
            group_id=str(m.get("group_id", "")),
            leader=str(m.get("leader", "")),
            total_followers=int(m.get("total_followers", len(deliveries))),
            delivered=int(m.get("delivered", 0)),
            skipped=int(m.get("skipped", 0)),
            failed=int(m.get("failed", 0)),
            deliveries=deliveries,
            timestamp=str(m.get("timestamp", "")),
        )

    def to_dict(self) -> dict[str, Any]:
        return {
            "seq": self.seq,
            "group_id": self.group_id,
            "leader": self.leader,
            "total_followers": self.total_followers,
            "delivered": self.delivered,
            "skipped": self.skipped,
            "failed": self.failed,
            "deliveries": [d.to_dict() for d in self.deliveries],
            "timestamp": self.timestamp,
        }


# ---------------------------------------------------------------------------
# Enclave Proxy DTOs (`crates/sahasrad/src/phase456.rs`)
# ---------------------------------------------------------------------------


@dataclass
class StartProxyRequest:
    """Request DTO for ``POST /v1/enclaves/{name}/proxy/start``."""

    port: int = 0
    upstream_endpoint: Optional[str] = None
    upstream_username: Optional[str] = None
    upstream_password: Optional[str] = None
    routing_mode: Optional[RoutingMode] = None
    upstream_healthy: Optional[bool] = None
    deny_domains: list[str] = field(default_factory=list)
    allow_domains: list[str] = field(default_factory=list)

    def __repr__(self) -> str:
        redacted_pw = _REDACTED if self.upstream_password is not None else None
        return (
            f"StartProxyRequest(port={self.port!r}, upstream_endpoint={self.upstream_endpoint!r}, "
            f"upstream_username={self.upstream_username!r}, upstream_password={redacted_pw!r}, "
            f"routing_mode={self.routing_mode!r}, upstream_healthy={self.upstream_healthy!r}, "
            f"deny_domains={self.deny_domains!r}, allow_domains={self.allow_domains!r})"
        )

    @classmethod
    def from_dict(cls, data: Mapping[str, Any]) -> StartProxyRequest:
        if isinstance(data, cls):
            return data
        m = _require_mapping(data, cls.__name__)
        raw_healthy = m.get("upstream_healthy")
        return cls(
            port=int(m.get("port", 0)),
            upstream_endpoint=m.get("upstream_endpoint"),
            upstream_username=m.get("upstream_username"),
            upstream_password=m.get("upstream_password"),
            routing_mode=m.get("routing_mode"),
            upstream_healthy=bool(raw_healthy) if raw_healthy is not None else None,
            deny_domains=_as_str_list(m.get("deny_domains")),
            allow_domains=_as_str_list(m.get("allow_domains")),
        )

    def to_dict(self) -> dict[str, Any]:
        return _omit_none(
            {
                "port": self.port,
                "upstream_endpoint": self.upstream_endpoint,
                "upstream_username": self.upstream_username,
                "upstream_password": self.upstream_password,
                "routing_mode": self.routing_mode,
                "upstream_healthy": self.upstream_healthy,
                "deny_domains": list(self.deny_domains),
                "allow_domains": list(self.allow_domains),
            }
        )


@dataclass
class EnclaveProxyStatus:
    """Live status and telemetry snapshot for an enclave-scoped loopback proxy."""

    enclave: str
    running: bool
    listen_addr: Optional[str] = None
    routing_mode: RoutingMode = "direct"
    fail_closed: bool = False
    upstream_configured: bool = False
    upstream_healthy: bool = False
    requests_allowed: int = 0
    requests_blocked: int = 0
    fail_closed_blocks: int = 0
    active_tunnels: int = 0

    @classmethod
    def from_dict(cls, data: Mapping[str, Any]) -> EnclaveProxyStatus:
        if isinstance(data, cls):
            return data
        m = _require_mapping(data, cls.__name__)
        return cls(
            enclave=str(m.get("enclave", "")),
            running=bool(m.get("running", False)),
            listen_addr=m.get("listen_addr"),
            routing_mode=m.get("routing_mode", "direct"),
            fail_closed=bool(m.get("fail_closed", False)),
            upstream_configured=bool(m.get("upstream_configured", False)),
            upstream_healthy=bool(m.get("upstream_healthy", False)),
            requests_allowed=int(m.get("requests_allowed", 0)),
            requests_blocked=int(m.get("requests_blocked", 0)),
            fail_closed_blocks=int(m.get("fail_closed_blocks", 0)),
            active_tunnels=int(m.get("active_tunnels", 0)),
        )

    def to_dict(self) -> dict[str, Any]:
        out: dict[str, Any] = {
            "enclave": self.enclave,
            "running": self.running,
            "routing_mode": self.routing_mode,
            "fail_closed": self.fail_closed,
            "upstream_configured": self.upstream_configured,
            "upstream_healthy": self.upstream_healthy,
            "requests_allowed": self.requests_allowed,
            "requests_blocked": self.requests_blocked,
            "fail_closed_blocks": self.fail_closed_blocks,
            "active_tunnels": self.active_tunnels,
        }
        if self.listen_addr is not None:
            out["listen_addr"] = self.listen_addr
        return out


# ---------------------------------------------------------------------------
# v0.2.0-mvp Screencast, Human Input & RAM Governor DTOs (`v02_controls.rs`)
# ---------------------------------------------------------------------------


@dataclass
class ScreencastOptions:
    """Query parameters for ``GET /v1/hands/{id}/stream`` WebSocket screencast subscriptions."""

    fps: Optional[int] = None
    quality: Optional[int] = None
    max_width: Optional[int] = None
    max_height: Optional[int] = None

    @classmethod
    def from_dict(cls, data: Mapping[str, Any]) -> ScreencastOptions:
        if isinstance(data, cls):
            return data
        m = _require_mapping(data, cls.__name__)
        return cls(
            fps=_as_optional_int(m.get("fps")),
            quality=_as_optional_int(m.get("quality")),
            max_width=_as_optional_int(m.get("max_width")),
            max_height=_as_optional_int(m.get("max_height")),
        )

    def to_dict(self) -> dict[str, Any]:
        return _omit_none(
            {
                "fps": self.fps,
                "quality": self.quality,
                "max_width": self.max_width,
                "max_height": self.max_height,
            }
        )


@dataclass
class ScreencastWireFrame:
    """JSON frame envelope pushed over ``GET /v1/hands/{id}/stream`` WebSocket connections."""

    hand_id: HandId
    seq: int
    format: ScreencastFormat
    data_base64: str
    width: int
    height: int
    timestamp_ms: int
    fps_target: int

    @classmethod
    def from_dict(cls, data: Mapping[str, Any]) -> ScreencastWireFrame:
        if isinstance(data, cls):
            return data
        m = _require_mapping(data, cls.__name__)
        return cls(
            hand_id=str(m.get("hand_id", "")),
            seq=int(m.get("seq", 0)),
            format=m.get("format", "jpeg"),
            data_base64=str(m.get("data_base64", "")),
            width=int(m.get("width", 0)),
            height=int(m.get("height", 0)),
            timestamp_ms=int(m.get("timestamp_ms", 0)),
            fps_target=int(m.get("fps_target", 15)),
        )

    def to_dict(self) -> dict[str, Any]:
        return {
            "hand_id": self.hand_id,
            "seq": self.seq,
            "format": self.format,
            "data_base64": self.data_base64,
            "width": self.width,
            "height": self.height,
            "timestamp_ms": self.timestamp_ms,
            "fps_target": self.fps_target,
        }


@dataclass
class HumanPointerInputRequest:
    """Pointer/mouse/wheel input payload for ``POST /v1/hands/{id}/input``."""

    event: HumanPointerEventKind
    x: float
    y: float
    button: Optional[HumanMouseButton] = None
    click_count: Optional[int] = None
    delta_x: Optional[float] = None
    delta_y: Optional[float] = None
    kind: Literal["pointer"] = "pointer"

    @classmethod
    def from_dict(cls, data: Mapping[str, Any]) -> HumanPointerInputRequest:
        if isinstance(data, cls):
            return data
        m = _require_mapping(data, cls.__name__)
        return cls(
            event=m.get("event", "move"),
            x=float(m.get("x", 0.0)),
            y=float(m.get("y", 0.0)),
            button=m.get("button"),
            click_count=_as_optional_int(m.get("click_count")),
            delta_x=_as_optional_float(m.get("delta_x")),
            delta_y=_as_optional_float(m.get("delta_y")),
            kind="pointer",
        )

    def to_dict(self) -> dict[str, Any]:
        return _omit_none(
            {
                "kind": self.kind,
                "event": self.event,
                "x": self.x,
                "y": self.y,
                "button": self.button,
                "click_count": self.click_count,
                "delta_x": self.delta_x,
                "delta_y": self.delta_y,
            }
        )


@dataclass
class HumanKeyInputRequest:
    """Keyboard input payload for ``POST /v1/hands/{id}/input``."""

    event: HumanKeyEventKind
    key: str
    code: Optional[str] = None
    text: Optional[str] = None
    modifiers: Optional[int] = None
    kind: Literal["key"] = "key"

    @classmethod
    def from_dict(cls, data: Mapping[str, Any]) -> HumanKeyInputRequest:
        if isinstance(data, cls):
            return data
        m = _require_mapping(data, cls.__name__)
        return cls(
            event=m.get("event", "down"),
            key=str(m.get("key", "")),
            code=m.get("code"),
            text=m.get("text"),
            modifiers=_as_optional_int(m.get("modifiers")),
            kind="key",
        )

    def to_dict(self) -> dict[str, Any]:
        return _omit_none(
            {
                "kind": self.kind,
                "event": self.event,
                "key": self.key,
                "code": self.code,
                "text": self.text,
                "modifiers": self.modifiers,
            }
        )


HumanInputRequest = Union[HumanPointerInputRequest, HumanKeyInputRequest]


@dataclass
class HumanInputResponse:
    """Response DTO for ``POST /v1/hands/{id}/input``."""

    hand_id: HandId
    accepted: bool
    kind: str
    rtt_ms: int

    @classmethod
    def from_dict(cls, data: Mapping[str, Any]) -> HumanInputResponse:
        if isinstance(data, cls):
            return data
        m = _require_mapping(data, cls.__name__)
        return cls(
            hand_id=str(m.get("hand_id", "")),
            accepted=bool(m.get("accepted", False)),
            kind=str(m.get("kind", "")),
            rtt_ms=int(m.get("rtt_ms", 0)),
        )

    def to_dict(self) -> dict[str, Any]:
        return {
            "hand_id": self.hand_id,
            "accepted": self.accepted,
            "kind": self.kind,
            "rtt_ms": self.rtt_ms,
        }


@dataclass
class RamGovernorStatus:
    """Current RAM governor telemetry returned by ``GET /v1/governor/status``."""

    watermark: RamWatermark
    used_mb: int
    limit_mb: int
    utilization_pct: int
    overshoot_pct: float
    active_hands: int
    hibernated_hands: int
    recommended_evictions: list[str] = field(default_factory=list)

    @classmethod
    def from_dict(cls, data: Mapping[str, Any]) -> RamGovernorStatus:
        if isinstance(data, cls):
            return data
        m = _require_mapping(data, cls.__name__)
        return cls(
            watermark=m.get("watermark", "normal"),
            used_mb=int(m.get("used_mb", 0)),
            limit_mb=int(m.get("limit_mb", 0)),
            utilization_pct=int(m.get("utilization_pct", 0)),
            overshoot_pct=float(m.get("overshoot_pct", 0.0)),
            active_hands=int(m.get("active_hands", 0)),
            hibernated_hands=int(m.get("hibernated_hands", 0)),
            recommended_evictions=_as_str_list(m.get("recommended_evictions")),
        )

    def to_dict(self) -> dict[str, Any]:
        return {
            "watermark": self.watermark,
            "used_mb": self.used_mb,
            "limit_mb": self.limit_mb,
            "utilization_pct": self.utilization_pct,
            "overshoot_pct": self.overshoot_pct,
            "active_hands": self.active_hands,
            "hibernated_hands": self.hibernated_hands,
            "recommended_evictions": list(self.recommended_evictions),
        }


@dataclass
class RamGovernorEnforceRequest:
    """Optional request body for ``POST /v1/governor/enforce``."""

    dry_run: Optional[bool] = None
    force_target_mb: Optional[int] = None

    @classmethod
    def from_dict(cls, data: Mapping[str, Any]) -> RamGovernorEnforceRequest:
        if isinstance(data, cls):
            return data
        m = _require_mapping(data, cls.__name__)
        raw_dry_run = m.get("dry_run")
        return cls(
            dry_run=bool(raw_dry_run) if raw_dry_run is not None else None,
            force_target_mb=_as_optional_int(m.get("force_target_mb")),
        )

    def to_dict(self) -> dict[str, Any]:
        return _omit_none(
            {
                "dry_run": self.dry_run,
                "force_target_mb": self.force_target_mb,
            }
        )


@dataclass
class RamGovernorEnforceResponse:
    """Enforcement report returned by ``POST /v1/governor/enforce``."""

    watermark_before: RamWatermark
    watermark_after: RamWatermark
    used_mb_before: int
    used_mb_after: int
    limit_mb: int
    overshoot_pct: float
    evicted_hands: list[str] = field(default_factory=list)
    enforcement_ms: int = 0
    dry_run: bool = False

    @classmethod
    def from_dict(cls, data: Mapping[str, Any]) -> RamGovernorEnforceResponse:
        if isinstance(data, cls):
            return data
        m = _require_mapping(data, cls.__name__)
        return cls(
            watermark_before=m.get("watermark_before", "normal"),
            watermark_after=m.get("watermark_after", "normal"),
            used_mb_before=int(m.get("used_mb_before", 0)),
            used_mb_after=int(m.get("used_mb_after", 0)),
            limit_mb=int(m.get("limit_mb", 0)),
            overshoot_pct=float(m.get("overshoot_pct", 0.0)),
            evicted_hands=_as_str_list(m.get("evicted_hands")),
            enforcement_ms=int(m.get("enforcement_ms", 0)),
            dry_run=bool(m.get("dry_run", False)),
        )

    def to_dict(self) -> dict[str, Any]:
        return {
            "watermark_before": self.watermark_before,
            "watermark_after": self.watermark_after,
            "used_mb_before": self.used_mb_before,
            "used_mb_after": self.used_mb_after,
            "limit_mb": self.limit_mb,
            "overshoot_pct": self.overshoot_pct,
            "evicted_hands": list(self.evicted_hands),
            "enforcement_ms": self.enforcement_ms,
            "dry_run": self.dry_run,
        }


# ---------------------------------------------------------------------------
# Audit, Shutdown & WebSocket DaemonEvent DTOs
# ---------------------------------------------------------------------------


@dataclass
class AuditRecord:
    """Structured audit event emitted for policy decisions, lifecycle changes, and network gates."""

    id: str
    timestamp: str
    enclave: str
    hand_id: Optional[HandId] = None
    actor: str = ""
    action: str = ""
    outcome: str = ""
    metadata: Any = None

    @classmethod
    def from_dict(cls, data: Mapping[str, Any]) -> AuditRecord:
        if isinstance(data, cls):
            return data
        m = _require_mapping(data, cls.__name__)
        return cls(
            id=str(m.get("id", "")),
            timestamp=str(m.get("timestamp", "")),
            enclave=str(m.get("enclave", "")),
            hand_id=m.get("hand_id"),
            actor=str(m.get("actor", "")),
            action=str(m.get("action", "")),
            outcome=str(m.get("outcome", "")),
            metadata=m.get("metadata"),
        )

    def to_dict(self) -> dict[str, Any]:
        return {
            "id": self.id,
            "timestamp": self.timestamp,
            "enclave": self.enclave,
            "hand_id": self.hand_id,
            "actor": self.actor,
            "action": self.action,
            "outcome": self.outcome,
            "metadata": self.metadata,
        }


@dataclass
class ShutdownRequest:
    """Request DTO for ``POST /v1/shutdown``."""

    reason: Optional[str] = None
    force: bool = False

    @classmethod
    def from_dict(cls, data: Mapping[str, Any]) -> ShutdownRequest:
        if isinstance(data, cls):
            return data
        m = _require_mapping(data, cls.__name__)
        return cls(
            reason=m.get("reason"),
            force=bool(m.get("force", False)),
        )

    def to_dict(self) -> dict[str, Any]:
        return _omit_none(
            {
                "reason": self.reason,
                "force": self.force,
            }
        )


@dataclass
class ShutdownResponse:
    """Response DTO for ``POST /v1/shutdown``."""

    shutting_down: bool
    closed_hands: int = 0

    @classmethod
    def from_dict(cls, data: Mapping[str, Any]) -> ShutdownResponse:
        if isinstance(data, cls):
            return data
        m = _require_mapping(data, cls.__name__)
        return cls(
            shutting_down=bool(m.get("shutting_down", False)),
            closed_hands=int(m.get("closed_hands", 0)),
        )

    def to_dict(self) -> dict[str, Any]:
        return {
            "shutting_down": self.shutting_down,
            "closed_hands": self.closed_hands,
        }


@dataclass
class HandStateChangedEvent:
    """WebSocket event emitted when a Hand transitions lifecycle states.

    Note: ``from_state`` maps to wire key ``"from"`` because ``from`` is a Python keyword.
    """

    hand_id: HandId
    from_state: HandState
    to: HandState
    interaction_mode: InteractionMode
    url: Optional[str] = None
    rss_mb: int = 0
    reason: Optional[str] = None
    timestamp: str = ""
    type: Literal["hand_state_changed"] = "hand_state_changed"

    @property
    def to_state(self) -> HandState:
        return self.to

    @classmethod
    def from_dict(cls, data: Mapping[str, Any]) -> HandStateChangedEvent:
        if isinstance(data, cls):
            return data
        m = _require_mapping(data, cls.__name__)
        from_val = m.get("from") if "from" in m else m.get("from_state", "created")
        to_val = m.get("to") if "to" in m else m.get("to_state", "running")
        return cls(
            hand_id=str(m.get("hand_id", "")),
            from_state=from_val,
            to=to_val,
            interaction_mode=m.get("interaction_mode", "headless"),
            url=m.get("url"),
            rss_mb=int(m.get("rss_mb", 0)),
            reason=m.get("reason"),
            timestamp=str(m.get("timestamp", "")),
            type="hand_state_changed",
        )

    def to_dict(self) -> dict[str, Any]:
        return {
            "type": self.type,
            "hand_id": self.hand_id,
            "from": self.from_state,
            "to": self.to,
            "interaction_mode": self.interaction_mode,
            "url": self.url,
            "rss_mb": self.rss_mb,
            "reason": self.reason,
            "timestamp": self.timestamp,
        }


@dataclass
class CursorMovedEvent:
    """WebSocket event emitted when an agent or operator moves a virtual cursor."""

    hand_id: HandId
    actor: str
    color_token: str
    x: float
    y: float
    viewport_width: int
    viewport_height: int
    target_handle: Optional[str] = None
    label: Optional[str] = None
    timestamp: str = ""
    type: Literal["cursor_moved"] = "cursor_moved"

    @classmethod
    def from_dict(cls, data: Mapping[str, Any]) -> CursorMovedEvent:
        if isinstance(data, cls):
            return data
        m = _require_mapping(data, cls.__name__)
        return cls(
            hand_id=str(m.get("hand_id", "")),
            actor=str(m.get("actor", "")),
            color_token=str(m.get("color_token", "")),
            x=float(m.get("x", 0.0)),
            y=float(m.get("y", 0.0)),
            viewport_width=int(m.get("viewport_width", 0)),
            viewport_height=int(m.get("viewport_height", 0)),
            target_handle=m.get("target_handle"),
            label=m.get("label"),
            timestamp=str(m.get("timestamp", "")),
            type="cursor_moved",
        )

    def to_dict(self) -> dict[str, Any]:
        return {
            "type": self.type,
            "hand_id": self.hand_id,
            "actor": self.actor,
            "color_token": self.color_token,
            "x": self.x,
            "y": self.y,
            "viewport_width": self.viewport_width,
            "viewport_height": self.viewport_height,
            "target_handle": self.target_handle,
            "label": self.label,
            "timestamp": self.timestamp,
        }


@dataclass
class ScreencastFrameEvent:
    """WebSocket ``screencast_frame`` event broadcast over ``/v1/events``."""

    hand_id: HandId
    frame_id: int
    format: str
    width: int
    height: int
    data_b64: str
    timestamp: str = ""
    type: Literal["screencast_frame"] = "screencast_frame"

    @classmethod
    def from_dict(cls, data: Mapping[str, Any]) -> ScreencastFrameEvent:
        if isinstance(data, cls):
            return data
        m = _require_mapping(data, cls.__name__)
        return cls(
            hand_id=str(m.get("hand_id", "")),
            frame_id=int(m.get("frame_id", 0)),
            format=str(m.get("format", "jpeg")),
            width=int(m.get("width", 0)),
            height=int(m.get("height", 0)),
            data_b64=str(m.get("data_b64", "")),
            timestamp=str(m.get("timestamp", "")),
            type="screencast_frame",
        )

    def to_dict(self) -> dict[str, Any]:
        return {
            "type": self.type,
            "hand_id": self.hand_id,
            "frame_id": self.frame_id,
            "format": self.format,
            "width": self.width,
            "height": self.height,
            "data_b64": self.data_b64,
            "timestamp": self.timestamp,
        }


@dataclass
class TakeoverRequestedEvent:
    """WebSocket event emitted when an agent or policy requests human takeover."""

    hand_id: HandId
    requested_by: str
    reason: str
    url: Optional[str] = None
    timestamp: str = ""
    type: Literal["takeover_requested"] = "takeover_requested"

    @classmethod
    def from_dict(cls, data: Mapping[str, Any]) -> TakeoverRequestedEvent:
        if isinstance(data, cls):
            return data
        m = _require_mapping(data, cls.__name__)
        return cls(
            hand_id=str(m.get("hand_id", "")),
            requested_by=str(m.get("requested_by", "")),
            reason=str(m.get("reason", "")),
            url=m.get("url"),
            timestamp=str(m.get("timestamp", "")),
            type="takeover_requested",
        )

    def to_dict(self) -> dict[str, Any]:
        return {
            "type": self.type,
            "hand_id": self.hand_id,
            "requested_by": self.requested_by,
            "reason": self.reason,
            "url": self.url,
            "timestamp": self.timestamp,
        }


@dataclass
class RamPressureWarningEvent:
    """WebSocket event emitted when RAM consumption crosses a governor watermark."""

    used_mb: int
    limit_mb: int
    active_hands: int
    watermark: str
    affected_hands: list[HandId] = field(default_factory=list)
    timestamp: str = ""
    type: Literal["ram_pressure_warning"] = "ram_pressure_warning"

    @classmethod
    def from_dict(cls, data: Mapping[str, Any]) -> RamPressureWarningEvent:
        if isinstance(data, cls):
            return data
        m = _require_mapping(data, cls.__name__)
        return cls(
            used_mb=int(m.get("used_mb", 0)),
            limit_mb=int(m.get("limit_mb", 0)),
            active_hands=int(m.get("active_hands", 0)),
            watermark=str(m.get("watermark", "")),
            affected_hands=_as_str_list(m.get("affected_hands")),
            timestamp=str(m.get("timestamp", "")),
            type="ram_pressure_warning",
        )

    def to_dict(self) -> dict[str, Any]:
        return {
            "type": self.type,
            "used_mb": self.used_mb,
            "limit_mb": self.limit_mb,
            "active_hands": self.active_hands,
            "watermark": self.watermark,
            "affected_hands": list(self.affected_hands),
            "timestamp": self.timestamp,
        }


@dataclass
class AuditLoggedEvent:
    """WebSocket event wrapping a newly recorded :class:`AuditRecord`."""

    record: AuditRecord
    type: Literal["audit_logged"] = "audit_logged"

    @classmethod
    def from_dict(cls, data: Mapping[str, Any]) -> AuditLoggedEvent:
        if isinstance(data, cls):
            return data
        m = _require_mapping(data, cls.__name__)
        raw_record = m.get("record")
        if not isinstance(raw_record, (Mapping, AuditRecord)):
            raise SahasraApiError(
                "PROTOCOL_ERROR",
                "AuditLoggedEvent missing valid `record` object",
                http_status=502,
                retryable=False,
                details=dict(m),
            )
        return cls(
            record=AuditRecord.from_dict(raw_record),
            type="audit_logged",
        )

    def to_dict(self) -> dict[str, Any]:
        return {
            "type": self.type,
            "record": self.record.to_dict(),
        }


BrowserDownloadState = Literal["armed", "in_progress", "completed", "canceled"]


@dataclass
class BrowserDownload:
    """Metadata for a Hand's controlled download."""

    download_id: str
    state: BrowserDownloadState
    suggested_name: Optional[str]
    received_bytes: int
    total_bytes: Optional[int]
    reason: Optional[str]

    @classmethod
    def from_dict(cls, data: Mapping[str, Any]) -> BrowserDownload:
        value = _require_mapping(data, cls.__name__)
        total = value.get("total_bytes")
        if not (
            isinstance(value.get("download_id"), str)
            and value.get("state") in ("armed", "in_progress", "completed", "canceled")
            and _is_int(value.get("received_bytes"))
            and (total is None or _is_int(total))
            and _is_optional_str(value.get("suggested_name"))
            and _is_optional_str(value.get("reason"))
        ):
            raise _protocol_schema_error(cls.__name__, value, "invalid download metadata")
        return cls(
            download_id=value["download_id"],
            state=value["state"],
            suggested_name=value.get("suggested_name"),
            received_bytes=value["received_bytes"],
            total_bytes=total,
            reason=value.get("reason"),
        )

    def to_dict(self) -> dict[str, Any]:
        return {
            "download_id": self.download_id,
            "state": self.state,
            "suggested_name": self.suggested_name,
            "received_bytes": self.received_bytes,
            "total_bytes": self.total_bytes,
            "reason": self.reason,
        }


@dataclass
class BrowserDownloadList:
    hand_id: HandId
    entries: list[BrowserDownload]

    @classmethod
    def from_dict(cls, data: Mapping[str, Any]) -> BrowserDownloadList:
        if not isinstance(data.get("hand_id"), str) or not isinstance(data.get("entries"), list):
            raise _protocol_schema_error(cls.__name__, data, "invalid download list")
        return cls(data["hand_id"], [BrowserDownload.from_dict(entry) for entry in data["entries"]])

    def to_dict(self) -> dict[str, Any]:
        return {"hand_id": self.hand_id, "entries": [entry.to_dict() for entry in self.entries]}


@dataclass
class HandDownloadChangedEvent:
    hand_id: HandId
    download: BrowserDownload
    timestamp: str
    type: Literal["hand_download_changed"] = "hand_download_changed"

    def to_dict(self) -> dict[str, Any]:
        return {
            "type": self.type,
            "hand_id": self.hand_id,
            "download": self.download.to_dict(),
            "timestamp": self.timestamp,
        }


DaemonEvent = Union[
    HandStateChangedEvent,
    CursorMovedEvent,
    ScreencastFrameEvent,
    TakeoverRequestedEvent,
    RamPressureWarningEvent,
    AuditLoggedEvent,
    HandDownloadChangedEvent,
]


def _protocol_schema_error(label: str, parsed: Mapping[str, Any], detail: str = "") -> SahasraApiError:
    suffix = f": {detail}" if detail else ""
    return SahasraApiError(
        "PROTOCOL_ERROR",
        f"Received WebSocket message does not match the Sahasra {label} schema{suffix}",
        http_status=502,
        retryable=False,
        details=dict(parsed),
    )


def parse_daemon_event(raw: Union[str, bytes, Mapping[str, Any]]) -> DaemonEvent:
    """Parse and strictly validate a ``/v1/events`` JSON frame into a typed :data:`DaemonEvent`."""
    parsed = _parse_json_object(raw, "DaemonEvent")
    event_type = parsed.get("type")
    if not isinstance(event_type, str):
        raise _protocol_schema_error("DaemonEvent", parsed, "missing string `type` discriminator")

    if event_type == "hand_download_changed":
        hand_id = parsed.get("hand_id")
        timestamp = parsed.get("timestamp")
        download = parsed.get("download")
        if not (isinstance(hand_id, str) and isinstance(timestamp, str) and isinstance(download, Mapping)):
            raise _protocol_schema_error("DaemonEvent", parsed, "invalid hand_download_changed fields")
        return HandDownloadChangedEvent(hand_id, BrowserDownload.from_dict(download), timestamp)

    if event_type == "hand_state_changed":
        from_val = parsed.get("from")
        if not (
            isinstance(parsed.get("hand_id"), str)
            and isinstance(from_val, str)
            and isinstance(parsed.get("to"), str)
            and isinstance(parsed.get("interaction_mode"), str)
            and _is_optional_str(parsed.get("url"))
            and _is_int(parsed.get("rss_mb"))
            and _is_optional_str(parsed.get("reason"))
            and isinstance(parsed.get("timestamp"), str)
        ):
            raise _protocol_schema_error("DaemonEvent", parsed, "invalid hand_state_changed fields")
        return HandStateChangedEvent.from_dict(parsed)

    if event_type == "cursor_moved":
        if not (
            isinstance(parsed.get("hand_id"), str)
            and isinstance(parsed.get("actor"), str)
            and isinstance(parsed.get("color_token"), str)
            and _is_number(parsed.get("x"))
            and _is_number(parsed.get("y"))
            and _is_int(parsed.get("viewport_width"))
            and _is_int(parsed.get("viewport_height"))
            and _is_optional_str(parsed.get("target_handle"))
            and _is_optional_str(parsed.get("label"))
            and isinstance(parsed.get("timestamp"), str)
        ):
            raise _protocol_schema_error("DaemonEvent", parsed, "invalid cursor_moved fields")
        return CursorMovedEvent.from_dict(parsed)

    if event_type == "screencast_frame":
        if not (
            isinstance(parsed.get("hand_id"), str)
            and _is_int(parsed.get("frame_id"))
            and isinstance(parsed.get("format"), str)
            and _is_int(parsed.get("width"))
            and _is_int(parsed.get("height"))
            and isinstance(parsed.get("data_b64"), str)
            and isinstance(parsed.get("timestamp"), str)
        ):
            raise _protocol_schema_error("DaemonEvent", parsed, "invalid screencast_frame fields")
        return ScreencastFrameEvent.from_dict(parsed)

    if event_type == "takeover_requested":
        if not (
            isinstance(parsed.get("hand_id"), str)
            and isinstance(parsed.get("requested_by"), str)
            and isinstance(parsed.get("reason"), str)
            and _is_optional_str(parsed.get("url"))
            and isinstance(parsed.get("timestamp"), str)
        ):
            raise _protocol_schema_error("DaemonEvent", parsed, "invalid takeover_requested fields")
        return TakeoverRequestedEvent.from_dict(parsed)

    if event_type == "ram_pressure_warning":
        affected = parsed.get("affected_hands")
        if not (
            _is_int(parsed.get("used_mb"))
            and _is_int(parsed.get("limit_mb"))
            and _is_int(parsed.get("active_hands"))
            and isinstance(parsed.get("watermark"), str)
            and isinstance(affected, list)
            and all(isinstance(item, str) for item in affected)
            and isinstance(parsed.get("timestamp"), str)
        ):
            raise _protocol_schema_error(
                "DaemonEvent", parsed, "invalid ram_pressure_warning fields"
            )
        return RamPressureWarningEvent.from_dict(parsed)

    if event_type == "audit_logged":
        record = parsed.get("record")
        if not (
            isinstance(record, Mapping)
            and isinstance(record.get("id"), str)
            and isinstance(record.get("timestamp"), str)
            and isinstance(record.get("enclave"), str)
            and _is_optional_str(record.get("hand_id"))
            and isinstance(record.get("actor"), str)
            and isinstance(record.get("action"), str)
            and isinstance(record.get("outcome"), str)
        ):
            raise _protocol_schema_error("DaemonEvent", parsed, "invalid audit_logged record")
        return AuditLoggedEvent.from_dict(parsed)

    raise _protocol_schema_error("DaemonEvent", parsed, f"unknown event type {event_type!r}")


def parse_screencast_frame(raw: Union[str, bytes, Mapping[str, Any]]) -> ScreencastWireFrame:
    """Parse and strictly validate a ``/v1/hands/{id}/stream`` frame into :class:`ScreencastWireFrame`."""
    parsed = _parse_json_object(raw, "ScreencastWireFrame")
    if not (
        isinstance(parsed.get("hand_id"), str)
        and _is_int(parsed.get("seq"))
        and isinstance(parsed.get("format"), str)
        and isinstance(parsed.get("data_base64"), str)
        and _is_int(parsed.get("width"))
        and _is_int(parsed.get("height"))
        and _is_int(parsed.get("timestamp_ms"))
        and _is_int(parsed.get("fps_target"))
    ):
        raise _protocol_schema_error("ScreencastWireFrame", parsed)
    return ScreencastWireFrame.from_dict(parsed)


# ---------------------------------------------------------------------------
# Phase 4–7 Extended Control-Plane DTOs (DAG Resume, Engines, L3 Isolation,
# Audit Export, Multi-Kind Hands, Commercial Licensing, RBAC & Fleet)
# ---------------------------------------------------------------------------


@dataclass
class ResumeDagRunRequest:
    """Request DTO for ``POST /v1/dags/runs/{id}/resume``."""

    concurrency: Optional[int] = None

    @classmethod
    def from_dict(cls, data: Mapping[str, Any]) -> ResumeDagRunRequest:
        if isinstance(data, cls):
            return data
        m = _require_mapping(data, cls.__name__)
        return cls(concurrency=_as_optional_int(m.get("concurrency")))

    def to_dict(self) -> dict[str, Any]:
        return _omit_none({"concurrency": self.concurrency})


@dataclass
class EngineMatrixEntry:
    """Capability, provenance, and licensing metadata for a single execution engine."""

    engine_id: str
    engine: Optional[BrowserEngine] = None
    engine_mode: EngineMode = "eco"
    available: bool = False
    built_in: bool = False
    byob_agpl_external: bool = False
    binary_path: Optional[str] = None
    discovery_source: Optional[str] = None
    license: str = ""
    supports_zero_restart_takeover: bool = False
    cold_start_class: str = ""
    notes: str = ""

    @classmethod
    def from_dict(cls, data: Mapping[str, Any]) -> EngineMatrixEntry:
        if isinstance(data, cls):
            return data
        m = _require_mapping(data, cls.__name__)
        return cls(
            engine_id=str(m.get("engine_id", "")),
            engine=m.get("engine"),
            engine_mode=m.get("engine_mode", "eco"),
            available=bool(m.get("available", False)),
            built_in=bool(m.get("built_in", False)),
            byob_agpl_external=bool(m.get("byob_agpl_external", False)),
            binary_path=m.get("binary_path"),
            discovery_source=m.get("discovery_source"),
            license=str(m.get("license", "")),
            supports_zero_restart_takeover=bool(
                m.get("supports_zero_restart_takeover", False)
            ),
            cold_start_class=str(m.get("cold_start_class", "")),
            notes=str(m.get("notes", "")),
        )

    def to_dict(self) -> dict[str, Any]:
        return {
            "engine_id": self.engine_id,
            "engine": self.engine,
            "engine_mode": self.engine_mode,
            "available": self.available,
            "built_in": self.built_in,
            "byob_agpl_external": self.byob_agpl_external,
            "binary_path": self.binary_path,
            "discovery_source": self.discovery_source,
            "license": self.license,
            "supports_zero_restart_takeover": self.supports_zero_restart_takeover,
            "cold_start_class": self.cold_start_class,
            "notes": self.notes,
        }


@dataclass
class EngineMatrixReport:
    """Response DTO for ``GET /v1/engines`` — Phase 5 Multi-Engine Capability Matrix."""

    host_os: str
    host_arch: str
    default_full_engine: str
    default_eco_engine: str
    entries: list[EngineMatrixEntry] = field(default_factory=list)

    @classmethod
    def from_dict(cls, data: Mapping[str, Any]) -> EngineMatrixReport:
        if isinstance(data, cls):
            return data
        m = _require_mapping(data, cls.__name__)
        raw_entries = m.get("entries")
        entries = (
            [EngineMatrixEntry.from_dict(item) for item in raw_entries]
            if isinstance(raw_entries, list)
            else []
        )
        return cls(
            host_os=str(m.get("host_os", "")),
            host_arch=str(m.get("host_arch", "")),
            default_full_engine=str(m.get("default_full_engine", "none")),
            default_eco_engine=str(m.get("default_eco_engine", "native_http_eco")),
            entries=entries,
        )

    def to_dict(self) -> dict[str, Any]:
        return {
            "host_os": self.host_os,
            "host_arch": self.host_arch,
            "default_full_engine": self.default_full_engine,
            "default_eco_engine": self.default_eco_engine,
            "entries": [entry.to_dict() for entry in self.entries],
        }


@dataclass
class L3CapabilityProbe:
    """Honest, unprivileged host capability probe for L3 kernel/container network isolation."""

    os: str
    arch: str
    backend: L3IsolationBackend
    kernel_enforcement_ready: bool = False
    requires_privileged_helper: bool = False
    unprivileged_userns_available: Optional[bool] = None
    nft_binary_available: bool = False
    unshare_binary_available: bool = False
    container_runtime_available: Optional[str] = None
    advisory_notes: list[str] = field(default_factory=list)

    @classmethod
    def from_dict(cls, data: Mapping[str, Any]) -> L3CapabilityProbe:
        if isinstance(data, cls):
            return data
        m = _require_mapping(data, cls.__name__)
        raw_userns = m.get("unprivileged_userns_available")
        return cls(
            os=str(m.get("os", "")),
            arch=str(m.get("arch", "")),
            backend=m.get("backend", "unsupported"),
            kernel_enforcement_ready=bool(m.get("kernel_enforcement_ready", False)),
            requires_privileged_helper=bool(m.get("requires_privileged_helper", False)),
            unprivileged_userns_available=(
                bool(raw_userns) if raw_userns is not None else None
            ),
            nft_binary_available=bool(m.get("nft_binary_available", False)),
            unshare_binary_available=bool(m.get("unshare_binary_available", False)),
            container_runtime_available=m.get("container_runtime_available"),
            advisory_notes=_as_str_list(m.get("advisory_notes")),
        )

    def to_dict(self) -> dict[str, Any]:
        return {
            "os": self.os,
            "arch": self.arch,
            "backend": self.backend,
            "kernel_enforcement_ready": self.kernel_enforcement_ready,
            "requires_privileged_helper": self.requires_privileged_helper,
            "unprivileged_userns_available": self.unprivileged_userns_available,
            "nft_binary_available": self.nft_binary_available,
            "unshare_binary_available": self.unshare_binary_available,
            "container_runtime_available": self.container_runtime_available,
            "advisory_notes": list(self.advisory_notes),
        }


@dataclass
class IsolationCapability:
    """Honest capability descriptor for a single network isolation tier."""

    level: IsolationLevel
    status: IsolationSupportStatus
    kernel_enforced: bool = False
    mechanism: str = ""
    guarantees: list[str] = field(default_factory=list)
    limitations: list[str] = field(default_factory=list)

    @classmethod
    def from_dict(cls, data: Mapping[str, Any]) -> IsolationCapability:
        if isinstance(data, cls):
            return data
        m = _require_mapping(data, cls.__name__)
        return cls(
            level=m.get("level", "l1"),
            status=m.get("status", "unsupported"),
            kernel_enforced=bool(m.get("kernel_enforced", False)),
            mechanism=str(m.get("mechanism", "")),
            guarantees=_as_str_list(m.get("guarantees")),
            limitations=_as_str_list(m.get("limitations")),
        )

    def to_dict(self) -> dict[str, Any]:
        return {
            "level": self.level,
            "status": self.status,
            "kernel_enforced": self.kernel_enforced,
            "mechanism": self.mechanism,
            "guarantees": list(self.guarantees),
            "limitations": list(self.limitations),
        }


@dataclass
class HostIsolationReport:
    """Honest host OS isolation capability report across L1, L2, L3-Linux, and L3-Container."""

    os: str
    arch: str
    l1: IsolationCapability
    l2: IsolationCapability
    l3_linux: IsolationCapability
    l3_container: IsolationCapability

    @classmethod
    def from_dict(cls, data: Mapping[str, Any]) -> HostIsolationReport:
        if isinstance(data, cls):
            return data
        m = _require_mapping(data, cls.__name__)

        def _cap(key: str, default_level: IsolationLevel) -> IsolationCapability:
            raw = m.get(key)
            if isinstance(raw, (Mapping, IsolationCapability)):
                return IsolationCapability.from_dict(raw)
            return IsolationCapability(level=default_level, status="unsupported")

        return cls(
            os=str(m.get("os", "")),
            arch=str(m.get("arch", "")),
            l1=_cap("l1", "l1"),
            l2=_cap("l2", "l2"),
            l3_linux=_cap("l3_linux", "l3_linux"),
            l3_container=_cap("l3_container", "l3_container"),
        )

    def to_dict(self) -> dict[str, Any]:
        return {
            "os": self.os,
            "arch": self.arch,
            "l1": self.l1.to_dict(),
            "l2": self.l2.to_dict(),
            "l3_linux": self.l3_linux.to_dict(),
            "l3_container": self.l3_container.to_dict(),
        }


@dataclass
class PreflightCheckItem:
    """Individual check outcome inside a :class:`PreflightCheckReport`."""

    id: str
    status: PreflightCheckStatus
    message: str
    remediation: Optional[str] = None

    @classmethod
    def from_dict(cls, data: Mapping[str, Any]) -> PreflightCheckItem:
        if isinstance(data, cls):
            return data
        m = _require_mapping(data, cls.__name__)
        return cls(
            id=str(m.get("id", "")),
            status=m.get("status", "pass"),
            message=str(m.get("message", "")),
            remediation=m.get("remediation"),
        )

    def to_dict(self) -> dict[str, Any]:
        return {
            "id": self.id,
            "status": self.status,
            "message": self.message,
            "remediation": self.remediation,
        }


@dataclass
class PreflightCheckReport:
    """Complete enclave network preflight verification report."""

    os: str
    arch: str
    isolation_level: IsolationLevel
    routing_mode: RoutingMode
    host_isolation: HostIsolationReport
    items: list[PreflightCheckItem] = field(default_factory=list)

    @classmethod
    def from_dict(cls, data: Mapping[str, Any]) -> PreflightCheckReport:
        if isinstance(data, cls):
            return data
        m = _require_mapping(data, cls.__name__)
        raw_host = m.get("host_isolation")
        host_isolation = (
            HostIsolationReport.from_dict(raw_host)
            if isinstance(raw_host, (Mapping, HostIsolationReport))
            else HostIsolationReport.from_dict({})
        )
        raw_items = m.get("items")
        items = (
            [PreflightCheckItem.from_dict(item) for item in raw_items]
            if isinstance(raw_items, list)
            else []
        )
        return cls(
            os=str(m.get("os", "")),
            arch=str(m.get("arch", "")),
            isolation_level=m.get("isolation_level", "l1"),
            routing_mode=m.get("routing_mode", "direct"),
            host_isolation=host_isolation,
            items=items,
        )

    def to_dict(self) -> dict[str, Any]:
        return {
            "os": self.os,
            "arch": self.arch,
            "isolation_level": self.isolation_level,
            "routing_mode": self.routing_mode,
            "host_isolation": self.host_isolation.to_dict(),
            "items": [item.to_dict() for item in self.items],
        }


@dataclass
class LeakCheckAssertion:
    """Declarative leak-check assertion documenting an expected fail-closed boundary test."""

    id: str
    description: str
    expected_outcome: str
    verification_command: str
    requires_kernel_boundary: bool = False

    @classmethod
    def from_dict(cls, data: Mapping[str, Any]) -> LeakCheckAssertion:
        if isinstance(data, cls):
            return data
        m = _require_mapping(data, cls.__name__)
        return cls(
            id=str(m.get("id", "")),
            description=str(m.get("description", "")),
            expected_outcome=str(m.get("expected_outcome", "")),
            verification_command=str(m.get("verification_command", "")),
            requires_kernel_boundary=bool(m.get("requires_kernel_boundary", False)),
        )

    def to_dict(self) -> dict[str, Any]:
        return {
            "id": self.id,
            "description": self.description,
            "expected_outcome": self.expected_outcome,
            "verification_command": self.verification_command,
            "requires_kernel_boundary": self.requires_kernel_boundary,
        }


@dataclass
class MacOsAdvisorySpec:
    """Honest macOS L3 advisory specification (``NEFilterDataProvider`` + ``pf`` anchor)."""

    network_extension_class: str
    requires_apple_entitlement: bool = True
    pf_anchor_name: str = ""
    pf_anchor_rules: str = ""
    leak_check_assertions: list[LeakCheckAssertion] = field(default_factory=list)

    @classmethod
    def from_dict(cls, data: Mapping[str, Any]) -> MacOsAdvisorySpec:
        if isinstance(data, cls):
            return data
        m = _require_mapping(data, cls.__name__)
        raw_assertions = m.get("leak_check_assertions")
        assertions = (
            [LeakCheckAssertion.from_dict(item) for item in raw_assertions]
            if isinstance(raw_assertions, list)
            else []
        )
        return cls(
            network_extension_class=str(
                m.get("network_extension_class", "NEFilterDataProvider")
            ),
            requires_apple_entitlement=bool(m.get("requires_apple_entitlement", True)),
            pf_anchor_name=str(m.get("pf_anchor_name", "")),
            pf_anchor_rules=str(m.get("pf_anchor_rules", "")),
            leak_check_assertions=assertions,
        )

    def to_dict(self) -> dict[str, Any]:
        return {
            "network_extension_class": self.network_extension_class,
            "requires_apple_entitlement": self.requires_apple_entitlement,
            "pf_anchor_name": self.pf_anchor_name,
            "pf_anchor_rules": self.pf_anchor_rules,
            "leak_check_assertions": [a.to_dict() for a in self.leak_check_assertions],
        }


@dataclass
class L3IsolationPlan:
    """Deterministic cross-platform L3 network isolation plan for an enclave."""

    enclave_name: str
    isolation_level: IsolationLevel
    routing_mode: RoutingMode
    strict_isolation: bool = False
    backend: L3IsolationBackend = "unsupported"
    loopback_proxy_addr: str = ""
    linux_nftables_table: str = ""
    linux_nftables_ruleset: str = ""
    linux_unshare_args: list[str] = field(default_factory=list)
    macos_advisory: MacOsAdvisorySpec = field(
        default_factory=lambda: MacOsAdvisorySpec(
            network_extension_class="NEFilterDataProvider"
        )
    )
    windows_wfp_advisory: Optional[str] = None

    @classmethod
    def from_dict(cls, data: Mapping[str, Any]) -> L3IsolationPlan:
        if isinstance(data, cls):
            return data
        m = _require_mapping(data, cls.__name__)
        raw_macos = m.get("macos_advisory")
        macos_advisory = (
            MacOsAdvisorySpec.from_dict(raw_macos)
            if isinstance(raw_macos, (Mapping, MacOsAdvisorySpec))
            else MacOsAdvisorySpec(network_extension_class="NEFilterDataProvider")
        )
        return cls(
            enclave_name=str(m.get("enclave_name", "")),
            isolation_level=m.get("isolation_level", "l1"),
            routing_mode=m.get("routing_mode", "direct"),
            strict_isolation=bool(m.get("strict_isolation", False)),
            backend=m.get("backend", "unsupported"),
            loopback_proxy_addr=str(m.get("loopback_proxy_addr", "")),
            linux_nftables_table=str(m.get("linux_nftables_table", "")),
            linux_nftables_ruleset=str(m.get("linux_nftables_ruleset", "")),
            linux_unshare_args=_as_str_list(m.get("linux_unshare_args")),
            macos_advisory=macos_advisory,
            windows_wfp_advisory=m.get("windows_wfp_advisory"),
        )

    def to_dict(self) -> dict[str, Any]:
        return {
            "enclave_name": self.enclave_name,
            "isolation_level": self.isolation_level,
            "routing_mode": self.routing_mode,
            "strict_isolation": self.strict_isolation,
            "backend": self.backend,
            "loopback_proxy_addr": self.loopback_proxy_addr,
            "linux_nftables_table": self.linux_nftables_table,
            "linux_nftables_ruleset": self.linux_nftables_ruleset,
            "linux_unshare_args": list(self.linux_unshare_args),
            "macos_advisory": self.macos_advisory.to_dict(),
            "windows_wfp_advisory": self.windows_wfp_advisory,
        }


@dataclass
class EnclaveIsolationReport:
    """Response DTO for ``GET /v1/enclaves/{name}/isolation``."""

    enclave: str
    isolation_level: IsolationLevel
    host_capabilities: L3CapabilityProbe
    preflight: PreflightCheckReport
    l3_plan: L3IsolationPlan

    @classmethod
    def from_dict(cls, data: Mapping[str, Any]) -> EnclaveIsolationReport:
        if isinstance(data, cls):
            return data
        m = _require_mapping(data, cls.__name__)
        raw_caps = m.get("host_capabilities")
        raw_preflight = m.get("preflight")
        raw_plan = m.get("l3_plan")
        return cls(
            enclave=str(m.get("enclave", "")),
            isolation_level=m.get("isolation_level", "l1"),
            host_capabilities=(
                L3CapabilityProbe.from_dict(raw_caps)
                if isinstance(raw_caps, (Mapping, L3CapabilityProbe))
                else L3CapabilityProbe.from_dict({})
            ),
            preflight=(
                PreflightCheckReport.from_dict(raw_preflight)
                if isinstance(raw_preflight, (Mapping, PreflightCheckReport))
                else PreflightCheckReport.from_dict({})
            ),
            l3_plan=(
                L3IsolationPlan.from_dict(raw_plan)
                if isinstance(raw_plan, (Mapping, L3IsolationPlan))
                else L3IsolationPlan.from_dict({})
            ),
        )

    def to_dict(self) -> dict[str, Any]:
        return {
            "enclave": self.enclave,
            "isolation_level": self.isolation_level,
            "host_capabilities": self.host_capabilities.to_dict(),
            "preflight": self.preflight.to_dict(),
            "l3_plan": self.l3_plan.to_dict(),
        }


@dataclass
class AuditExportResponse:
    """Response DTO for ``GET /v1/audit/export`` — hash-chained JSONL/CSV audit export."""

    format: AuditExportFormat
    count: int
    chain_valid: bool
    head_hash: Optional[str] = None
    content: str = ""

    @classmethod
    def from_dict(cls, data: Mapping[str, Any]) -> AuditExportResponse:
        if isinstance(data, cls):
            return data
        m = _require_mapping(data, cls.__name__)
        return cls(
            format=m.get("format", "jsonl"),
            count=int(m.get("count", 0)),
            chain_valid=bool(m.get("chain_valid", False)),
            head_hash=m.get("head_hash"),
            content=str(m.get("content", "")),
        )

    def to_dict(self) -> dict[str, Any]:
        return {
            "format": self.format,
            "count": self.count,
            "chain_valid": self.chain_valid,
            "head_hash": self.head_hash,
            "content": self.content,
        }


@dataclass
class ApiRequestSpec:
    """Structured HTTP / REST / GraphQL request specification executed by ``ApiHand``."""

    method: ApiHttpMethod
    url: str
    headers: dict[str, str] = field(default_factory=dict)
    body: Any = None
    graphql_query: Optional[str] = None
    graphql_variables: Any = None
    timeout_ms: Optional[int] = None
    max_response_bytes: Optional[int] = None

    @classmethod
    def from_dict(cls, data: Mapping[str, Any]) -> ApiRequestSpec:
        if isinstance(data, cls):
            return data
        m = _require_mapping(data, cls.__name__)
        raw_method = str(m.get("method", "GET")).strip().upper()
        return cls(
            method=raw_method,  # type: ignore[arg-type]
            url=str(m.get("url", "")),
            headers=_as_str_dict(m.get("headers")),
            body=m.get("body"),
            graphql_query=m.get("graphql_query"),
            graphql_variables=m.get("graphql_variables"),
            timeout_ms=_as_optional_int(m.get("timeout_ms")),
            max_response_bytes=_as_optional_int(m.get("max_response_bytes")),
        )

    def to_dict(self) -> dict[str, Any]:
        return _omit_none(
            {
                "method": str(self.method).strip().upper(),
                "url": self.url,
                "headers": dict(self.headers),
                "body": self.body,
                "graphql_query": self.graphql_query,
                "graphql_variables": self.graphql_variables,
                "timeout_ms": self.timeout_ms,
                "max_response_bytes": self.max_response_bytes,
            }
        )


@dataclass
class InvokeApiHandRequest:
    """Request DTO for ``POST /v1/hands/api/invoke``."""

    request: ApiRequestSpec
    enclave: Optional[str] = None
    hand_id: Optional[str] = None

    @classmethod
    def from_dict(cls, data: Mapping[str, Any]) -> InvokeApiHandRequest:
        if isinstance(data, cls):
            return data
        m = _require_mapping(data, cls.__name__)
        raw_req = m.get("request")
        req_spec = (
            ApiRequestSpec.from_dict(raw_req)
            if isinstance(raw_req, (Mapping, ApiRequestSpec))
            else ApiRequestSpec.from_dict(m)
        )
        return cls(
            request=req_spec,
            enclave=m.get("enclave"),
            hand_id=m.get("hand_id"),
        )

    def to_dict(self) -> dict[str, Any]:
        req_dict = (
            self.request.to_dict()
            if isinstance(self.request, ApiRequestSpec)
            else ApiRequestSpec.from_dict(self.request).to_dict()
        )
        return _omit_none(
            {
                "enclave": self.enclave,
                "hand_id": self.hand_id,
                "request": req_dict,
            }
        )


@dataclass
class ApiResponseResult:
    """Response DTO for ``POST /v1/hands/api/invoke``."""

    hand_id: HandId
    enclave: str
    method: ApiHttpMethod
    url: str
    status_code: int
    headers: dict[str, str] = field(default_factory=dict)
    body_text: str = ""
    body_json: Any = None
    truncated: bool = False
    latency_ms: int = 0

    @classmethod
    def from_dict(cls, data: Mapping[str, Any]) -> ApiResponseResult:
        if isinstance(data, cls):
            return data
        m = _require_mapping(data, cls.__name__)
        raw_method = str(m.get("method", "GET")).strip().upper()
        return cls(
            hand_id=str(m.get("hand_id", "")),
            enclave=str(m.get("enclave", "")),
            method=raw_method,  # type: ignore[arg-type]
            url=str(m.get("url", "")),
            status_code=int(m.get("status_code", 0)),
            headers=_as_str_dict(m.get("headers")),
            body_text=str(m.get("body_text", "")),
            body_json=m.get("body_json"),
            truncated=bool(m.get("truncated", False)),
            latency_ms=int(m.get("latency_ms", 0)),
        )

    def to_dict(self) -> dict[str, Any]:
        return {
            "hand_id": self.hand_id,
            "enclave": self.enclave,
            "method": str(self.method).strip().upper(),
            "url": self.url,
            "status_code": self.status_code,
            "headers": dict(self.headers),
            "body_text": self.body_text,
            "body_json": self.body_json,
            "truncated": self.truncated,
            "latency_ms": self.latency_ms,
        }


@dataclass
class CallMcpHandRequest:
    """Request DTO for ``POST /v1/hands/mcp/call``."""

    tool_name: str
    arguments: Any = None
    enclave: Optional[str] = None
    hand_id: Optional[str] = None
    server_command: Optional[str] = None
    server_args: Optional[list[str]] = None
    allowed_tools: Optional[list[str]] = None
    mock: Optional[bool] = None

    @classmethod
    def from_dict(cls, data: Mapping[str, Any]) -> CallMcpHandRequest:
        if isinstance(data, cls):
            return data
        m = _require_mapping(data, cls.__name__)
        raw_server_args = m.get("server_args")
        raw_allowed = m.get("allowed_tools")
        raw_mock = m.get("mock")
        return cls(
            tool_name=str(m.get("tool_name", "")),
            arguments=m.get("arguments"),
            enclave=m.get("enclave"),
            hand_id=m.get("hand_id"),
            server_command=m.get("server_command"),
            server_args=(
                _as_str_list(raw_server_args) if raw_server_args is not None else None
            ),
            allowed_tools=(
                _as_str_list(raw_allowed) if raw_allowed is not None else None
            ),
            mock=bool(raw_mock) if raw_mock is not None else None,
        )

    def to_dict(self) -> dict[str, Any]:
        return _omit_none(
            {
                "enclave": self.enclave,
                "hand_id": self.hand_id,
                "server_command": self.server_command,
                "server_args": (
                    list(self.server_args) if self.server_args is not None else None
                ),
                "allowed_tools": (
                    list(self.allowed_tools)
                    if self.allowed_tools is not None
                    else None
                ),
                "mock": self.mock,
                "tool_name": self.tool_name,
                "arguments": self.arguments,
            }
        )


@dataclass
class McpToolCallResult:
    """Response DTO for ``POST /v1/hands/mcp/call``."""

    hand_id: HandId
    tool_name: str
    is_error: bool = False
    content: Any = None
    latency_ms: int = 0

    @classmethod
    def from_dict(cls, data: Mapping[str, Any]) -> McpToolCallResult:
        if isinstance(data, cls):
            return data
        m = _require_mapping(data, cls.__name__)
        return cls(
            hand_id=str(m.get("hand_id", "")),
            tool_name=str(m.get("tool_name", "")),
            is_error=bool(m.get("is_error", False)),
            content=m.get("content"),
            latency_ms=int(m.get("latency_ms", 0)),
        )

    def to_dict(self) -> dict[str, Any]:
        return {
            "hand_id": self.hand_id,
            "tool_name": self.tool_name,
            "is_error": self.is_error,
            "content": self.content,
            "latency_ms": self.latency_ms,
        }


def desktop_list_windows() -> dict[str, Any]:
    """Build a ``list_windows`` desktop action dictionary for :class:`RunDesktopActionRequest`."""
    return {"kind": "list_windows"}


def desktop_focus_window(app_name: str) -> dict[str, Any]:
    """Build a ``focus_window`` desktop action dictionary."""
    return {"kind": "focus_window", "app_name": app_name}


def desktop_click(x: int, y: int, button: str = "left") -> dict[str, Any]:
    """Build a ``click`` desktop action dictionary."""
    return {"kind": "click", "x": int(x), "y": int(y), "button": button}


def desktop_type_text(text: str) -> dict[str, Any]:
    """Build a ``type_text`` desktop action dictionary."""
    return {"kind": "type_text", "text": text}


def desktop_press_key(
    key: str,
    modifiers: Optional[Sequence[str]] = None,
) -> dict[str, Any]:
    """Build a ``press_key`` desktop action dictionary."""
    return {
        "kind": "press_key",
        "key": key,
        "modifiers": list(modifiers) if modifiers is not None else [],
    }


def desktop_read_accessibility_tree(
    app_name: str,
    max_depth: int = 2,
) -> dict[str, Any]:
    """Build a ``read_accessibility_tree`` desktop action dictionary."""
    return {
        "kind": "read_accessibility_tree",
        "app_name": app_name,
        "max_depth": int(max_depth),
    }


@dataclass
class DesktopRect:
    """Screen-space bounding rectangle of a desktop window or UI element."""

    x: int = 0
    y: int = 0
    width: int = 0
    height: int = 0

    @classmethod
    def from_dict(cls, data: Mapping[str, Any]) -> DesktopRect:
        if isinstance(data, cls):
            return data
        m = _require_mapping(data, cls.__name__)
        return cls(
            x=int(m.get("x", 0)),
            y=int(m.get("y", 0)),
            width=int(m.get("width", 0)),
            height=int(m.get("height", 0)),
        )

    def to_dict(self) -> dict[str, Any]:
        return {
            "x": self.x,
            "y": self.y,
            "width": self.width,
            "height": self.height,
        }


@dataclass
class DesktopWindowInfo:
    """Snapshot metadata for a single visible desktop application window."""

    window_id: str
    app_name: str
    title: str
    bounds: DesktopRect = field(default_factory=DesktopRect)
    focused: bool = False

    @classmethod
    def from_dict(cls, data: Mapping[str, Any]) -> DesktopWindowInfo:
        if isinstance(data, cls):
            return data
        m = _require_mapping(data, cls.__name__)
        raw_bounds = m.get("bounds")
        bounds = (
            DesktopRect.from_dict(raw_bounds)
            if isinstance(raw_bounds, (Mapping, DesktopRect))
            else DesktopRect()
        )
        return cls(
            window_id=str(m.get("window_id", "")),
            app_name=str(m.get("app_name", "")),
            title=str(m.get("title", "")),
            bounds=bounds,
            focused=bool(m.get("focused", False)),
        )

    def to_dict(self) -> dict[str, Any]:
        return {
            "window_id": self.window_id,
            "app_name": self.app_name,
            "title": self.title,
            "bounds": self.bounds.to_dict(),
            "focused": self.focused,
        }


@dataclass
class RunDesktopActionRequest:
    """Request DTO for ``POST /v1/hands/desktop/action``."""

    action: DesktopAction
    enclave: Optional[str] = None
    hand_id: Optional[str] = None
    approved: Optional[bool] = None
    use_mock: Optional[bool] = None

    @classmethod
    def from_dict(cls, data: Mapping[str, Any]) -> RunDesktopActionRequest:
        if isinstance(data, cls):
            return data
        m = _require_mapping(data, cls.__name__)
        raw_action = m.get("action")
        action = dict(raw_action) if isinstance(raw_action, Mapping) else {}
        raw_approved = m.get("approved")
        raw_use_mock = m.get("use_mock")
        return cls(
            action=action,
            enclave=m.get("enclave"),
            hand_id=m.get("hand_id"),
            approved=bool(raw_approved) if raw_approved is not None else None,
            use_mock=bool(raw_use_mock) if raw_use_mock is not None else None,
        )

    def to_dict(self) -> dict[str, Any]:
        return _omit_none(
            {
                "enclave": self.enclave,
                "hand_id": self.hand_id,
                "approved": self.approved,
                "use_mock": self.use_mock,
                "action": dict(self.action),
            }
        )


@dataclass
class DesktopActionResult:
    """Response DTO for ``POST /v1/hands/desktop/action``."""

    hand_id: HandId
    action_kind: str
    ok: bool
    summary: str = ""
    windows: list[DesktopWindowInfo] = field(default_factory=list)
    data: Any = None
    latency_ms: int = 0

    @classmethod
    def from_dict(cls, data: Mapping[str, Any]) -> DesktopActionResult:
        if isinstance(data, cls):
            return data
        m = _require_mapping(data, cls.__name__)
        raw_windows = m.get("windows")
        windows = (
            [DesktopWindowInfo.from_dict(item) for item in raw_windows]
            if isinstance(raw_windows, list)
            else []
        )
        return cls(
            hand_id=str(m.get("hand_id", "")),
            action_kind=str(m.get("action_kind", "")),
            ok=bool(m.get("ok", False)),
            summary=str(m.get("summary", "")),
            windows=windows,
            data=m.get("data"),
            latency_ms=int(m.get("latency_ms", 0)),
        )

    def to_dict(self) -> dict[str, Any]:
        return {
            "hand_id": self.hand_id,
            "action_kind": self.action_kind,
            "ok": self.ok,
            "summary": self.summary,
            "windows": [w.to_dict() for w in self.windows],
            "data": self.data,
            "latency_ms": self.latency_ms,
        }


@dataclass
class ActivateLicenseRequest:
    """Request DTO for ``POST /v1/license/activate``."""

    license_key: str

    def __repr__(self) -> str:
        return f"ActivateLicenseRequest(license_key={_REDACTED!r})"

    @classmethod
    def from_dict(cls, data: Mapping[str, Any]) -> ActivateLicenseRequest:
        if isinstance(data, cls):
            return data
        m = _require_mapping(data, cls.__name__)
        return cls(license_key=str(m.get("license_key", "")))

    def to_dict(self) -> dict[str, Any]:
        return {"license_key": self.license_key}


@dataclass
class VerifyLicenseRequest:
    """Request DTO for ``POST /v1/license/verify``."""

    license_key: str

    def __repr__(self) -> str:
        return f"VerifyLicenseRequest(license_key={_REDACTED!r})"

    @classmethod
    def from_dict(cls, data: Mapping[str, Any]) -> VerifyLicenseRequest:
        if isinstance(data, cls):
            return data
        m = _require_mapping(data, cls.__name__)
        return cls(license_key=str(m.get("license_key", "")))

    def to_dict(self) -> dict[str, Any]:
        return {"license_key": self.license_key}


@dataclass
class LicenseVerifyResponse:
    """Response DTO for ``POST /v1/license/verify``."""

    valid: bool
    edition: Optional[Edition] = None
    license_id: Optional[str] = None
    holder: Optional[str] = None
    seats: Optional[int] = None
    expires_at: Optional[str] = None
    enabled_features: list[str] = field(default_factory=list)
    error: Optional[str] = None

    @classmethod
    def from_dict(cls, data: Mapping[str, Any]) -> LicenseVerifyResponse:
        if isinstance(data, cls):
            return data
        m = _require_mapping(data, cls.__name__)
        return cls(
            valid=bool(m.get("valid", False)),
            edition=m.get("edition"),
            license_id=m.get("license_id"),
            holder=m.get("holder"),
            seats=_as_optional_int(m.get("seats")),
            expires_at=m.get("expires_at"),
            enabled_features=_as_str_list(m.get("enabled_features")),
            error=m.get("error"),
        )

    def to_dict(self) -> dict[str, Any]:
        return {
            "valid": self.valid,
            "edition": self.edition,
            "license_id": self.license_id,
            "holder": self.holder,
            "seats": self.seats,
            "expires_at": self.expires_at,
            "enabled_features": list(self.enabled_features),
            "error": self.error,
        }


@dataclass
class RbacStatusResponse:
    """Response DTO for ``GET /v1/rbac/status``."""

    enabled: bool
    mode: RbacMode
    token_count: int = 0
    current_principal: str = ""
    current_roles: list[str] = field(default_factory=list)

    @classmethod
    def from_dict(cls, data: Mapping[str, Any]) -> RbacStatusResponse:
        if isinstance(data, cls):
            return data
        m = _require_mapping(data, cls.__name__)
        return cls(
            enabled=bool(m.get("enabled", False)),
            mode=m.get("mode", "local_uid"),
            token_count=int(m.get("token_count", 0)),
            current_principal=str(m.get("current_principal", "")),
            current_roles=_as_str_list(m.get("current_roles")),
        )

    def to_dict(self) -> dict[str, Any]:
        return {
            "enabled": self.enabled,
            "mode": self.mode,
            "token_count": self.token_count,
            "current_principal": self.current_principal,
            "current_roles": list(self.current_roles),
        }


@dataclass
class MintRbacTokenRequest:
    """Request DTO for ``POST /v1/rbac/tokens``."""

    principal: str
    role: RbacRole = "operator"
    allowed_enclaves: Optional[list[str]] = None
    ttl_secs: Optional[int] = None

    @classmethod
    def from_dict(cls, data: Mapping[str, Any]) -> MintRbacTokenRequest:
        if isinstance(data, cls):
            return data
        m = _require_mapping(data, cls.__name__)
        raw_enclaves = m.get("allowed_enclaves")
        return cls(
            principal=str(m.get("principal", "")),
            role=m.get("role", "operator"),
            allowed_enclaves=(
                _as_str_list(raw_enclaves) if raw_enclaves is not None else None
            ),
            ttl_secs=_as_optional_int(m.get("ttl_secs")),
        )

    def to_dict(self) -> dict[str, Any]:
        return _omit_none(
            {
                "principal": self.principal,
                "role": self.role,
                "allowed_enclaves": (
                    list(self.allowed_enclaves)
                    if self.allowed_enclaves is not None
                    else None
                ),
                "ttl_secs": self.ttl_secs,
            }
        )


@dataclass
class MintTokenResponse:
    """Response DTO for ``POST /v1/rbac/tokens`` (redacts bearer ``token`` in ``repr``)."""

    token_id: str
    principal: str
    role: RbacRole
    token: str
    created_at: str = ""
    expires_at: Optional[str] = None

    def __repr__(self) -> str:
        return (
            f"MintTokenResponse(token_id={self.token_id!r}, principal={self.principal!r}, "
            f"role={self.role!r}, token={_REDACTED!r}, "
            f"created_at={self.created_at!r}, expires_at={self.expires_at!r})"
        )

    @classmethod
    def from_dict(cls, data: Mapping[str, Any]) -> MintTokenResponse:
        if isinstance(data, cls):
            return data
        m = _require_mapping(data, cls.__name__)
        return cls(
            token_id=str(m.get("token_id", "")),
            principal=str(m.get("principal", "")),
            role=m.get("role", "operator"),
            token=str(m.get("token", "")),
            created_at=str(m.get("created_at", "")),
            expires_at=m.get("expires_at"),
        )

    def to_dict(self) -> dict[str, Any]:
        return {
            "token_id": self.token_id,
            "principal": self.principal,
            "role": self.role,
            "token": self.token,
            "created_at": self.created_at,
            "expires_at": self.expires_at,
        }


@dataclass
class CloudNodeSpec:
    """Capacity, telemetry, and routing metadata for a Cloud Hybrid worker node."""

    node_id: str
    region: str
    endpoint_url: str
    total_ram_mb: int
    used_ram_mb: int = 0
    active_hands: int = 0
    max_hands: int = 0
    supported_engines: list[BrowserEngine] = field(default_factory=list)
    health: CloudNodeHealth = "healthy"
    labels: dict[str, str] = field(default_factory=dict)
    last_heartbeat_at: str = ""

    @classmethod
    def from_dict(cls, data: Mapping[str, Any]) -> CloudNodeSpec:
        if isinstance(data, cls):
            return data
        m = _require_mapping(data, cls.__name__)
        return cls(
            node_id=str(m.get("node_id", "")),
            region=str(m.get("region", "")),
            endpoint_url=str(m.get("endpoint_url", "")),
            total_ram_mb=int(m.get("total_ram_mb", 0)),
            used_ram_mb=int(m.get("used_ram_mb", 0)),
            active_hands=int(m.get("active_hands", 0)),
            max_hands=int(m.get("max_hands", 0)),
            supported_engines=_as_str_list(m.get("supported_engines")),  # type: ignore[arg-type]
            health=m.get("health", "healthy"),
            labels=_as_str_dict(m.get("labels")),
            last_heartbeat_at=str(m.get("last_heartbeat_at", "")),
        )

    def to_dict(self) -> dict[str, Any]:
        return {
            "node_id": self.node_id,
            "region": self.region,
            "endpoint_url": self.endpoint_url,
            "total_ram_mb": self.total_ram_mb,
            "used_ram_mb": self.used_ram_mb,
            "active_hands": self.active_hands,
            "max_hands": self.max_hands,
            "supported_engines": list(self.supported_engines),
            "health": self.health,
            "labels": dict(self.labels),
            "last_heartbeat_at": self.last_heartbeat_at,
        }


@dataclass
class FleetSnapshot:
    """Response DTO for ``GET /v1/fleet/nodes`` — aggregate Cloud Hybrid fleet telemetry."""

    overflow_mode: OverflowMode
    total_nodes: int = 0
    healthy_nodes: int = 0
    total_ram_mb: int = 0
    used_ram_mb: int = 0
    total_active_hands: int = 0
    nodes: list[CloudNodeSpec] = field(default_factory=list)

    @classmethod
    def from_dict(cls, data: Mapping[str, Any]) -> FleetSnapshot:
        if isinstance(data, cls):
            return data
        m = _require_mapping(data, cls.__name__)
        raw_nodes = m.get("nodes")
        nodes = (
            [CloudNodeSpec.from_dict(item) for item in raw_nodes]
            if isinstance(raw_nodes, list)
            else []
        )
        return cls(
            overflow_mode=m.get("overflow_mode", "local_only"),
            total_nodes=int(m.get("total_nodes", len(nodes))),
            healthy_nodes=int(m.get("healthy_nodes", 0)),
            total_ram_mb=int(m.get("total_ram_mb", 0)),
            used_ram_mb=int(m.get("used_ram_mb", 0)),
            total_active_hands=int(m.get("total_active_hands", 0)),
            nodes=nodes,
        )

    def to_dict(self) -> dict[str, Any]:
        return {
            "overflow_mode": self.overflow_mode,
            "total_nodes": self.total_nodes,
            "healthy_nodes": self.healthy_nodes,
            "total_ram_mb": self.total_ram_mb,
            "used_ram_mb": self.used_ram_mb,
            "total_active_hands": self.total_active_hands,
            "nodes": [node.to_dict() for node in self.nodes],
        }


@dataclass
class RegisterFleetNodeRequest:
    """Request DTO for ``POST /v1/fleet/nodes``."""

    node_id: str
    region: str
    endpoint_url: str
    total_ram_mb: int
    max_hands: int
    used_ram_mb: Optional[int] = None
    active_hands: Optional[int] = None
    supported_engines: Optional[list[BrowserEngine]] = None
    health: Optional[CloudNodeHealth] = None
    labels: Optional[dict[str, str]] = None

    @classmethod
    def from_dict(cls, data: Mapping[str, Any]) -> RegisterFleetNodeRequest:
        if isinstance(data, cls):
            return data
        m = _require_mapping(data, cls.__name__)
        raw_engines = m.get("supported_engines")
        raw_labels = m.get("labels")
        return cls(
            node_id=str(m.get("node_id", "")),
            region=str(m.get("region", "")),
            endpoint_url=str(m.get("endpoint_url", "")),
            total_ram_mb=int(m.get("total_ram_mb", 0)),
            max_hands=int(m.get("max_hands", 0)),
            used_ram_mb=_as_optional_int(m.get("used_ram_mb")),
            active_hands=_as_optional_int(m.get("active_hands")),
            supported_engines=(
                _as_str_list(raw_engines) if raw_engines is not None else None  # type: ignore[arg-type]
            ),
            health=m.get("health"),
            labels=_as_str_dict(raw_labels) if raw_labels is not None else None,
        )

    def to_dict(self) -> dict[str, Any]:
        return _omit_none(
            {
                "node_id": self.node_id,
                "region": self.region,
                "endpoint_url": self.endpoint_url,
                "total_ram_mb": self.total_ram_mb,
                "used_ram_mb": self.used_ram_mb,
                "active_hands": self.active_hands,
                "max_hands": self.max_hands,
                "supported_engines": (
                    list(self.supported_engines)
                    if self.supported_engines is not None
                    else None
                ),
                "health": self.health,
                "labels": dict(self.labels) if self.labels is not None else None,
            }
        )


@dataclass
class RemoveFleetNodeResponse:
    """Response DTO for ``DELETE /v1/fleet/nodes/{id}``."""

    removed: bool
    node_id: str

    @classmethod
    def from_dict(cls, data: Mapping[str, Any]) -> RemoveFleetNodeResponse:
        if isinstance(data, cls):
            return data
        m = _require_mapping(data, cls.__name__)
        return cls(
            removed=bool(m.get("removed", False)),
            node_id=str(m.get("node_id", "")),
        )

    def to_dict(self) -> dict[str, Any]:
        return {
            "removed": self.removed,
            "node_id": self.node_id,
        }


@dataclass
class PlanFleetPlacementRequest:
    """Request DTO for ``POST /v1/fleet/plan``."""

    estimated_ram_mb: int
    enclave: Optional[str] = None
    mode: Optional[OverflowMode] = None
    preferred_region: Optional[str] = None

    @classmethod
    def from_dict(cls, data: Mapping[str, Any]) -> PlanFleetPlacementRequest:
        if isinstance(data, cls):
            return data
        m = _require_mapping(data, cls.__name__)
        return cls(
            estimated_ram_mb=int(m.get("estimated_ram_mb", 0)),
            enclave=m.get("enclave"),
            mode=m.get("mode"),
            preferred_region=m.get("preferred_region"),
        )

    def to_dict(self) -> dict[str, Any]:
        return _omit_none(
            {
                "enclave": self.enclave,
                "estimated_ram_mb": self.estimated_ram_mb,
                "mode": self.mode,
                "preferred_region": self.preferred_region,
            }
        )


@dataclass
class FleetPlacementDecision:
    """Response DTO for ``POST /v1/fleet/plan``."""

    target: OverflowTarget
    selected_node_id: Optional[str] = None
    selected_endpoint: Optional[str] = None
    reason: str = ""

    @classmethod
    def from_dict(cls, data: Mapping[str, Any]) -> FleetPlacementDecision:
        if isinstance(data, cls):
            return data
        m = _require_mapping(data, cls.__name__)
        return cls(
            target=m.get("target", "local"),
            selected_node_id=m.get("selected_node_id"),
            selected_endpoint=m.get("selected_endpoint"),
            reason=str(m.get("reason", "")),
        )

    def to_dict(self) -> dict[str, Any]:
        return {
            "target": self.target,
            "selected_node_id": self.selected_node_id,
            "selected_endpoint": self.selected_endpoint,
            "reason": self.reason,
        }


# ---------------------------------------------------------------------------
# Wave E: Turbo Scheduler Hybrid Extensions & Zero-Disruption OTA / Hot-Reload
# ---------------------------------------------------------------------------

ExecutionProfile = Literal[
    "standard_browser",
    "turbo_browser",
    "hybrid_protocol",
    "script_pipeline",
]
ScheduleExecutionProfile = ExecutionProfile
OtaChannel = Literal["stable", "beta", "nightly"]
OtaState = Literal[
    "idle",
    "checking",
    "available",
    "update_available",
    "staging",
    "staged",
    "deferred_busy",
    "pending_idle_swap",
    "applying",
    "applied",
    "rolling_back",
    "rolled_back",
    "failed",
    "error",
]
ScriptKind = Literal[
    "protocol_pipeline",
    "python",
    "bun",
    "node",
    "typescript",
    "javascript",
    "shell",
]
ScriptSource = Literal[
    "user",
    "builtin",
    "disk",
    "file",
    "api",
    "inline",
    "registry",
]
ScriptHandoffAction = Literal[
    "none",
    "done",
    "handoff_payment",
    "handoff_review",
    "halt_verification",
    "retry",
]


class ProtocolProbeSpec(TypedDict, total=False):
    """Protocol-level stock/readiness probe spec for ``hybrid_protocol`` schedules."""

    url: str
    method: str
    headers: dict[str, str]
    match_json_path: Optional[str]
    match_contains: Optional[str]
    absent_contains: Optional[str]
    respect_etag: bool


class ProtocolActionSpec(TypedDict, total=False):
    """Protocol-level pre-payment order submission spec for ``hybrid_protocol`` schedules."""

    url: str
    method: str
    headers: dict[str, str]
    body: Optional[str]
    extract_checkout_url_json_path: Optional[str]
    extract_order_id_json_path: Optional[str]
    expected_status_min: int
    expected_status_max: int


class OtaManifestArtifact(TypedDict, total=False):
    """Per-target binary artifact descriptor inside ``OtaManifest``."""

    url: str
    sha256: str
    signature_b64: Optional[str]


class OtaManifest(TypedDict, total=False):
    """Signed OTA release manifest (``ota-manifest.json``)."""

    version: str
    channel: str
    published_at: str
    release_notes: Optional[str]
    artifacts: dict[str, OtaManifestArtifact]


class HotUpgradeRecoveryReport(TypedDict, total=False):
    """Startup recovery report restored from ``hot_upgrade_checkpoint.json`` after a hot-upgrade swap."""

    recovered: bool
    from_version: Optional[str]
    to_version: Optional[str]
    hands_restored: int
    hands_failed: int
    schedules_restored: int
    recovered_at: Optional[str]


class OtaAutoPolicy(TypedDict, total=False):
    """Background Auto-OTA policy DTO (``GET/POST /v1/system/update/policy``)."""

    enabled: bool
    check_interval_secs: int
    auto_stage: bool
    auto_apply_when_idle: bool
    channel: str
    manifest_url: Optional[str]
    require_ed25519_signature: bool


class OtaStatusResponse(TypedDict, total=False):
    """Response DTO for ``GET /v1/system/update/status``."""

    current_version: str
    channel: str
    state: str
    available_version: Optional[str]
    target_triple: str
    latest_version: Optional[str]
    update_available: bool
    staged_version: Optional[str]
    staged_path: Optional[str]
    staged_sha256: Optional[str]
    signature_verified: bool
    busy_sessions: int
    busy_reason: Optional[str]
    deferred_apply: bool
    rollback_version: Optional[str]
    rollback_available: bool
    previous_binary_path: Optional[str]
    active_hands: int
    active_schedules: int
    deferred_reason: Optional[str]
    last_checked_at: Optional[str]
    last_error: Optional[str]
    hot_reloads_count: int
    last_recovery: Optional[HotUpgradeRecoveryReport]


class OtaCheckRequest(TypedDict, total=False):
    """Request DTO for ``POST /v1/system/update/check``."""

    channel: str
    manifest_url: Optional[str]


class OtaCheckResponse(TypedDict, total=False):
    """Response DTO for ``POST /v1/system/update/check``."""

    current_version: str
    latest_version: str
    channel: str
    update_available: bool
    target_triple: str
    artifact_url: Optional[str]
    sha256: Optional[str]
    signature_b64: Optional[str]
    release_notes: Optional[str]
    published_at: Optional[str]
    checked_at: str
    status: OtaStatusResponse


class OtaStageRequest(TypedDict, total=False):
    """Request DTO for ``POST /v1/system/update/stage``."""

    version: str
    artifact_url: Optional[str]
    sha256: Optional[str]
    signature_b64: Optional[str]
    manifest_url: Optional[str]
    public_key_b64: Optional[str]


class OtaStageResponse(TypedDict, total=False):
    """Response DTO for ``POST /v1/system/update/stage``."""

    staged: bool
    staged_version: str
    staged_path: str
    version: str
    artifact_path: Optional[str]
    sha256: Optional[str]
    sha256_verified: bool
    signature_verified: bool
    bytes_written: int
    staged_at: str
    status: OtaStatusResponse


class OtaApplyRequest(TypedDict, total=False):
    """Request DTO for ``POST /v1/system/update/apply``."""

    defer_while_busy: bool
    force: bool
    dry_run: bool


class OtaApplyResponse(TypedDict, total=False):
    """Response DTO for ``POST /v1/system/update/apply``."""

    applied: bool
    deferred: bool
    dry_run: bool
    active_version: str
    previous_version: str
    target_version: str
    busy_sessions: int
    busy_reason: Optional[str]
    checkpoint_path: Optional[str]
    active_hands: int
    active_schedules: int
    checkpoint_saved: bool
    backup_path: Optional[str]
    reason: Optional[str]
    message: Optional[str]
    status: OtaStatusResponse


class OtaRollbackResponse(TypedDict, total=False):
    """Response DTO for ``POST /v1/system/update/rollback``."""

    rolled_back: bool
    previous_version: str
    restored_version: Optional[str]
    backup_path: Optional[str]
    message: Optional[str]
    status: OtaStatusResponse


class ConfigReloadRequest(TypedDict, total=False):
    """Request DTO for ``POST /v1/system/reload``."""

    config_path: Optional[str]
    enclaves_dir: Optional[str]


class ConfigReloadResponse(TypedDict, total=False):
    """Response DTO for ``POST /v1/system/reload``."""

    reloaded: bool
    max_ram_mb: int
    max_concurrent_hands: int
    enclaves_loaded: int
    scripts_loaded: int
    reload_count: int
    active_hands_preserved: int
    config_path: Optional[str]
    enclaves_dir: Optional[str]
    changed_keys: list[str]
    warnings: list[str]
    reloaded_at: str


# ---------------------------------------------------------------------------
# Wave F: Zero-Browser Script Engine & Multi-Step Protocol Pipelines
# ---------------------------------------------------------------------------


class _ProtocolPipelineStepRequired(TypedDict):
    name: str
    url: str


class ProtocolPipelineStep(_ProtocolPipelineStepRequired, total=False):
    """Single HTTP request step inside a zero-browser ``ProtocolPipelineSpec``."""

    method: str
    headers: dict[str, str]
    body: Optional[str]
    expect_status_min: int
    expect_status_max: int
    expected_status_min: int
    expected_status_max: int
    extract_json: dict[str, str]
    extract: dict[str, str]
    extract_header: dict[str, str]
    extract_cookie: dict[str, str]
    timeout_ms: Optional[int]
    # Legacy aliases normalized to `name` / `extract_header` before wire dispatch:
    id: str
    extract_headers: dict[str, str]
    match_json_path: Optional[str]
    match_contains: Optional[str]
    absent_contains: Optional[str]
    respect_etag: bool
    delay_ms: Optional[int]


class ProtocolPipelineSpec(TypedDict, total=False):
    """Declarative multi-step zero-browser HTTP protocol pipeline specification."""

    name: Optional[str]
    description: Optional[str]
    enclave: Optional[str]
    base_url: Optional[str]
    vars: dict[str, str]
    headers: dict[str, str]
    steps: list[ProtocolPipelineStep]
    handoff_checkout_var: Optional[str]
    handoff_order_id_var: Optional[str]
    materialize_browser_on_handoff: bool
    handoff_action: Optional[str]
    checkout_url_template: Optional[str]
    order_id_template: Optional[str]
    checkout_url_var: Optional[str]
    order_id_var: Optional[str]
    captcha_guard_keywords: list[str]
    respect_retry_after: bool
    timeout_ms: Optional[int]


def _normalize_protocol_pipeline_step(step: Any) -> Any:
    """Normalize legacy ``id`` / ``extract_headers`` keys to ``sahasrad`` wire names."""
    if not isinstance(step, Mapping):
        return step
    out: dict[str, Any] = dict(step)
    legacy_id = out.pop("id", None)
    existing_name = out.get("name")
    if (
        (
            existing_name is None
            or (isinstance(existing_name, str) and not existing_name.strip())
        )
        and isinstance(legacy_id, str)
        and legacy_id.strip()
    ):
        out["name"] = legacy_id
    legacy_headers = out.pop("extract_headers", None)
    if isinstance(legacy_headers, Mapping):
        existing_header = out.get("extract_header")
        merged: dict[str, Any] = dict(legacy_headers)
        if isinstance(existing_header, Mapping):
            merged.update(existing_header)
        out["extract_header"] = merged
    return out


def _normalize_protocol_pipeline(pipeline: Any) -> Any:
    """Return a wire-normalized shallow copy of a ``ProtocolPipelineSpec`` mapping."""
    if not isinstance(pipeline, Mapping):
        return pipeline
    out: dict[str, Any] = dict(pipeline)
    raw_steps = out.get("steps")
    if isinstance(raw_steps, (list, tuple)):
        out["steps"] = [_normalize_protocol_pipeline_step(step) for step in raw_steps]
    return out


class CreateScheduleRequest(TypedDict, total=False):
    """Request DTO for ``POST /v1/schedules`` (including Wave E & Wave F script extensions)."""

    name: str
    enclave: str
    url: str
    existing_hand_id: Optional[str]
    trigger: dict[str, Any]
    pre_payment_actions: list[dict[str, Any]]
    handoff_mode: str
    notify_desktop: bool
    captcha_guard_keywords: list[str]
    execution_profile: ScheduleExecutionProfile
    calibrate_server_clock: bool
    protocol_probe: Optional[ProtocolProbeSpec]
    protocol_action: Optional[ProtocolActionSpec]
    script_name: Optional[str]
    script_pipeline: Optional[ProtocolPipelineSpec]
    script_vars: dict[str, str]


class ScriptSummary(TypedDict, total=False):
    """Compact registry metadata entry returned by ``GET /v1/scripts``."""

    name: str
    kind: str
    description: Optional[str]
    source: Optional[str]
    tags: list[str]
    path: Optional[str]
    sha256: Optional[str]
    step_count: Optional[int]
    updated_at: Optional[str]


class ScriptRecord(TypedDict, total=False):
    """Full script registry record returned by ``GET /v1/scripts/{name}`` and ``POST /v1/scripts``."""

    name: str
    kind: str
    description: Optional[str]
    source: Optional[str]
    content: Optional[str]
    pipeline: Optional[ProtocolPipelineSpec]
    tags: list[str]
    path: Optional[str]
    sha256: Optional[str]
    created_at: Optional[str]
    updated_at: Optional[str]


class UpsertScriptRequest(TypedDict, total=False):
    """Request DTO for ``POST /v1/scripts``."""

    name: str
    kind: str
    description: Optional[str]
    content: Optional[str]
    pipeline: Optional[ProtocolPipelineSpec]
    tags: list[str]


class DeleteScriptResponse(TypedDict, total=False):
    """Response DTO for ``DELETE /v1/scripts/{name}``."""

    name: str
    deleted: bool


class ScriptRunRequest(TypedDict, total=False):
    """Request DTO for ``POST /v1/hands/script/run``."""

    script_name: Optional[str]
    kind: Optional[str]
    content: Optional[str]
    pipeline: Optional[ProtocolPipelineSpec]
    enclave: str
    source_hand_id: Optional[str]
    vars: dict[str, str]
    timeout_ms: Optional[int]
    materialize_browser_on_handoff: bool
    notify_desktop: bool


class _PipelineStepTelemetryRequired(TypedDict):
    name: str
    method: str
    url: str
    latency_ms: int


class PipelineStepTelemetry(_PipelineStepTelemetryRequired, total=False):
    """Per-step execution telemetry emitted inside ``ScriptRunResult.steps``."""

    status_code: Optional[int]
    extracted_keys: list[str]
    error: Optional[str]


class ScriptRunResult(TypedDict, total=False):
    """Response DTO for ``POST /v1/hands/script/run``."""

    run_id: str
    script_name: Optional[str]
    kind: str
    enclave: str
    ok: bool
    browser_launched: bool
    hand_id: Optional[str]
    takeover_token: Optional[str]
    handoff_action: Optional[str]
    checkout_url: Optional[str]
    order_id: Optional[str]
    extracted_vars: dict[str, str]
    steps: list[PipelineStepTelemetry]
    stdout: Optional[str]
    stderr: Optional[str]
    exit_code: Optional[int]
    total_latency_ms: float
    error: Optional[str]


# ---------------------------------------------------------------------------
# Wave G: Zero-Browser Script Recorder (`/v1/hands/{id}/record/{start,status,stop}`)
# ---------------------------------------------------------------------------


@dataclass
class StartScriptRecordingRequest:
    """Request DTO for ``POST /v1/hands/{id}/record/start``."""

    include_hosts: Optional[list[str]] = None
    ignore_static_assets: Optional[bool] = None
    max_entries: Optional[int] = None

    @classmethod
    def from_dict(cls, data: Mapping[str, Any]) -> StartScriptRecordingRequest:
        if isinstance(data, cls):
            return data
        m = _require_mapping(data, cls.__name__)
        raw_hosts = m.get("include_hosts")
        raw_ignore = m.get("ignore_static_assets")
        return cls(
            include_hosts=_as_str_list(raw_hosts) if raw_hosts is not None else None,
            ignore_static_assets=bool(raw_ignore) if raw_ignore is not None else None,
            max_entries=_as_optional_int(m.get("max_entries")),
        )

    def to_dict(self) -> dict[str, Any]:
        return _omit_none(
            {
                "include_hosts": (
                    list(self.include_hosts) if self.include_hosts is not None else None
                ),
                "ignore_static_assets": self.ignore_static_assets,
                "max_entries": self.max_entries,
            }
        )


@dataclass
class CapturedHttpExchangeSummary:
    """Summary of a single captured HTTP exchange during browser script recording."""

    seq: int
    method: str
    url: str
    status: int
    content_type: Optional[str] = None
    resource_type: Optional[str] = None
    duration_ms: int = 0
    captured_at: str = ""

    @classmethod
    def from_dict(cls, data: Mapping[str, Any]) -> CapturedHttpExchangeSummary:
        if isinstance(data, cls):
            return data
        m = _require_mapping(data, cls.__name__)
        raw_ct = m.get("content_type")
        raw_rt = m.get("resource_type")
        return cls(
            seq=int(m.get("seq", 0)),
            method=str(m.get("method", "")),
            url=str(m.get("url", "")),
            status=int(m.get("status", 0)),
            content_type=str(raw_ct) if raw_ct is not None else None,
            resource_type=str(raw_rt) if raw_rt is not None else None,
            duration_ms=int(m.get("duration_ms", 0)),
            captured_at=str(m.get("captured_at", "")),
        )

    def to_dict(self) -> dict[str, Any]:
        return {
            "seq": self.seq,
            "method": self.method,
            "url": self.url,
            "status": self.status,
            "content_type": self.content_type,
            "resource_type": self.resource_type,
            "duration_ms": self.duration_ms,
            "captured_at": self.captured_at,
        }


@dataclass
class ScriptRecordingStatus:
    """Live recording status returned by ``POST /v1/hands/{id}/record/start`` and ``GET /v1/hands/{id}/record/status``."""

    hand_id: HandId
    recording: bool
    started_at: Optional[str] = None
    captured_count: int = 0
    ignored_static_count: int = 0
    include_hosts: list[str] = field(default_factory=list)
    ignore_static_assets: bool = True
    max_entries: int = 200
    captured_requests: list[CapturedHttpExchangeSummary] = field(default_factory=list)

    @classmethod
    def from_dict(cls, data: Mapping[str, Any]) -> ScriptRecordingStatus:
        if isinstance(data, cls):
            return data
        m = _require_mapping(data, cls.__name__)
        raw_started = m.get("started_at")
        raw_reqs = m.get("captured_requests")
        exchanges = (
            [CapturedHttpExchangeSummary.from_dict(item) for item in raw_reqs]
            if isinstance(raw_reqs, list)
            else []
        )
        return cls(
            hand_id=str(m.get("hand_id", "")),
            recording=bool(m.get("recording", False)),
            started_at=str(raw_started) if raw_started is not None else None,
            captured_count=int(m.get("captured_count", len(exchanges))),
            ignored_static_count=int(m.get("ignored_static_count", 0)),
            include_hosts=_as_str_list(m.get("include_hosts")),
            ignore_static_assets=bool(m.get("ignore_static_assets", True)),
            max_entries=int(m.get("max_entries", 200)),
            captured_requests=exchanges,
        )

    def to_dict(self) -> dict[str, Any]:
        return {
            "hand_id": self.hand_id,
            "recording": self.recording,
            "started_at": self.started_at,
            "captured_count": self.captured_count,
            "ignored_static_count": self.ignored_static_count,
            "include_hosts": list(self.include_hosts),
            "ignore_static_assets": self.ignore_static_assets,
            "max_entries": self.max_entries,
            "captured_requests": [req.to_dict() for req in self.captured_requests],
        }


@dataclass
class StopScriptRecordingRequest:
    """Request DTO for ``POST /v1/hands/{id}/record/stop``."""

    script_name: Optional[str] = None
    description: Optional[str] = None
    save_script: Optional[bool] = None
    save_cookies_to_vault: Optional[bool] = None
    vault_session_key: Optional[str] = None
    min_status: Optional[int] = None
    max_status: Optional[int] = None

    @classmethod
    def from_dict(cls, data: Mapping[str, Any]) -> StopScriptRecordingRequest:
        if isinstance(data, cls):
            return data
        m = _require_mapping(data, cls.__name__)
        raw_save_script = m.get("save_script")
        raw_save_cookies = m.get("save_cookies_to_vault")
        return cls(
            script_name=m.get("script_name"),
            description=m.get("description"),
            save_script=bool(raw_save_script) if raw_save_script is not None else None,
            save_cookies_to_vault=(
                bool(raw_save_cookies) if raw_save_cookies is not None else None
            ),
            vault_session_key=m.get("vault_session_key"),
            min_status=_as_optional_int(m.get("min_status")),
            max_status=_as_optional_int(m.get("max_status")),
        )

    def to_dict(self) -> dict[str, Any]:
        return _omit_none(
            {
                "script_name": self.script_name,
                "description": self.description,
                "save_script": self.save_script,
                "save_cookies_to_vault": self.save_cookies_to_vault,
                "vault_session_key": self.vault_session_key,
                "min_status": self.min_status,
                "max_status": self.max_status,
            }
        )


@dataclass
class StopScriptRecordingResponse:
    """Response DTO for ``POST /v1/hands/{id}/record/stop`` with the synthesized zero-browser pipeline."""

    hand_id: HandId
    enclave: str
    captured_count: int = 0
    synthesized_steps: int = 0
    extracted_variables: list[str] = field(default_factory=list)
    cookies_captured: int = 0
    cookies_saved_to_vault: bool = True
    vault_session_key: str = ""
    saved_script_name: Optional[str] = None
    pipeline: dict[str, Any] = field(default_factory=dict)
    pipeline_toml: str = ""
    warnings: list[str] = field(default_factory=list)

    @classmethod
    def from_dict(cls, data: Mapping[str, Any]) -> StopScriptRecordingResponse:
        if isinstance(data, cls):
            return data
        m = _require_mapping(data, cls.__name__)
        raw_saved_name = m.get("saved_script_name")
        raw_pipeline = m.get("pipeline")
        pipeline_dict = (
            dict(raw_pipeline) if isinstance(raw_pipeline, Mapping) else {}
        )
        return cls(
            hand_id=str(m.get("hand_id", "")),
            enclave=str(m.get("enclave", "")),
            captured_count=int(m.get("captured_count", 0)),
            synthesized_steps=int(m.get("synthesized_steps", 0)),
            extracted_variables=_as_str_list(m.get("extracted_variables")),
            cookies_captured=int(m.get("cookies_captured", 0)),
            cookies_saved_to_vault=bool(m.get("cookies_saved_to_vault", True)),
            vault_session_key=str(m.get("vault_session_key", "")),
            saved_script_name=(
                str(raw_saved_name) if raw_saved_name is not None else None
            ),
            pipeline=pipeline_dict,
            pipeline_toml=str(m.get("pipeline_toml", "")),
            warnings=_as_str_list(m.get("warnings")),
        )

    def to_dict(self) -> dict[str, Any]:
        return {
            "hand_id": self.hand_id,
            "enclave": self.enclave,
            "captured_count": self.captured_count,
            "synthesized_steps": self.synthesized_steps,
            "extracted_variables": list(self.extracted_variables),
            "cookies_captured": self.cookies_captured,
            "cookies_saved_to_vault": self.cookies_saved_to_vault,
            "vault_session_key": self.vault_session_key,
            "saved_script_name": self.saved_script_name,
            "pipeline": dict(self.pipeline),
            "pipeline_toml": self.pipeline_toml,
            "warnings": list(self.warnings),
        }


# ---------------------------------------------------------------------------
# Wave L: DevTools Observability (`/v1/hands/{id}/{console,network,screenshot}`)
# ---------------------------------------------------------------------------


@dataclass
class ConsoleEntry:
    """Single browser console entry returned by ``GET /v1/hands/{id}/console``."""

    level: str
    text: str
    timestamp_ms: int = 0
    url: Optional[str] = None
    line: Optional[int] = None

    @classmethod
    def from_dict(cls, data: Mapping[str, Any]) -> ConsoleEntry:
        if isinstance(data, cls):
            return data
        m = _require_mapping(data, cls.__name__)
        raw_url = m.get("url")
        return cls(
            level=str(m.get("level", "log")),
            text=str(m.get("text", "")),
            timestamp_ms=int(m.get("timestamp_ms", 0)),
            url=str(raw_url) if raw_url is not None else None,
            line=_as_optional_int(m.get("line")),
        )

    def to_dict(self) -> dict[str, Any]:
        out: dict[str, Any] = {
            "level": self.level,
            "text": self.text,
            "timestamp_ms": self.timestamp_ms,
        }
        if self.url is not None:
            out["url"] = self.url
        if self.line is not None:
            out["line"] = self.line
        return out


@dataclass
class ConsoleLogResponse:
    """Response DTO for ``GET /v1/hands/{id}/console``."""

    hand_id: HandId
    entries: list[ConsoleEntry] = field(default_factory=list)
    total_captured: int = 0

    @classmethod
    def from_dict(cls, data: Mapping[str, Any]) -> ConsoleLogResponse:
        if isinstance(data, cls):
            return data
        m = _require_mapping(data, cls.__name__)
        raw_entries = m.get("entries")
        entries = (
            [ConsoleEntry.from_dict(item) for item in raw_entries]
            if isinstance(raw_entries, list)
            else []
        )
        return cls(
            hand_id=str(m.get("hand_id", "")),
            entries=entries,
            total_captured=int(m.get("total_captured", len(entries))),
        )

    def to_dict(self) -> dict[str, Any]:
        return {
            "hand_id": self.hand_id,
            "entries": [entry.to_dict() for entry in self.entries],
            "total_captured": self.total_captured,
        }


BrowserDialogKind = Literal["alert", "confirm", "prompt", "beforeunload"]
BrowserDialogAction = Literal["accept", "dismiss"]


@dataclass
class PendingBrowserDialog:
    """Metadata for the current JavaScript dialog on a live Chromium Hand."""

    id: str
    kind: BrowserDialogKind
    message: str = field(repr=False)
    url: str = field(repr=False)
    default_prompt: Optional[str] = field(default=None, repr=False)
    frame_id: Optional[str] = None

    @classmethod
    def from_dict(cls, data: Mapping[str, Any]) -> PendingBrowserDialog:
        return cls(
            id=str(data["id"]),
            kind=cast(BrowserDialogKind, data["kind"]),
            message=str(data["message"]),
            url=str(data["url"]),
            default_prompt=data.get("default_prompt"),
            frame_id=data.get("frame_id"),
        )


@dataclass
class BrowserDialogStatus:
    hand_id: HandId
    pending: Optional[PendingBrowserDialog]

    @classmethod
    def from_dict(cls, data: Mapping[str, Any]) -> BrowserDialogStatus:
        pending = data["pending"]
        return cls(
            hand_id=str(data["hand_id"]),
            pending=PendingBrowserDialog.from_dict(pending) if pending is not None else None,
        )


@dataclass
class BrowserDialogResolution:
    hand_id: HandId
    dialog_id: str
    action: BrowserDialogAction

    @classmethod
    def from_dict(cls, data: Mapping[str, Any]) -> BrowserDialogResolution:
        return cls(
            hand_id=str(data["hand_id"]),
            dialog_id=str(data["dialog_id"]),
            action=cast(BrowserDialogAction, data["action"]),
        )


@dataclass
class NetworkEntry:
    """Single browser network request/response entry returned by ``GET /v1/hands/{id}/network``."""

    request_id: str
    method: str
    url: str
    status: Optional[int] = None
    mime_type: Optional[str] = None
    resource_type: Optional[str] = None
    duration_ms: Optional[int] = None
    failed: bool = False
    error_text: Optional[str] = None
    timestamp_ms: int = 0

    @classmethod
    def from_dict(cls, data: Mapping[str, Any]) -> NetworkEntry:
        if isinstance(data, cls):
            return data
        m = _require_mapping(data, cls.__name__)
        raw_mime = m.get("mime_type")
        raw_resource = m.get("resource_type")
        raw_error = m.get("error_text")
        return cls(
            request_id=str(m.get("request_id", "")),
            method=str(m.get("method", "GET")),
            url=str(m.get("url", "")),
            status=_as_optional_int(m.get("status")),
            mime_type=str(raw_mime) if raw_mime is not None else None,
            resource_type=str(raw_resource) if raw_resource is not None else None,
            duration_ms=_as_optional_int(m.get("duration_ms")),
            failed=bool(m.get("failed", False)),
            error_text=str(raw_error) if raw_error is not None else None,
            timestamp_ms=int(m.get("timestamp_ms", 0)),
        )

    def to_dict(self) -> dict[str, Any]:
        out: dict[str, Any] = {
            "request_id": self.request_id,
            "method": self.method,
            "url": self.url,
            "failed": self.failed,
            "timestamp_ms": self.timestamp_ms,
        }
        if self.status is not None:
            out["status"] = self.status
        if self.mime_type is not None:
            out["mime_type"] = self.mime_type
        if self.resource_type is not None:
            out["resource_type"] = self.resource_type
        if self.duration_ms is not None:
            out["duration_ms"] = self.duration_ms
        if self.error_text is not None:
            out["error_text"] = self.error_text
        return out


@dataclass
class NetworkLogResponse:
    """Response DTO for ``GET /v1/hands/{id}/network``."""

    hand_id: HandId
    entries: list[NetworkEntry] = field(default_factory=list)
    total_captured: int = 0

    @classmethod
    def from_dict(cls, data: Mapping[str, Any]) -> NetworkLogResponse:
        if isinstance(data, cls):
            return data
        m = _require_mapping(data, cls.__name__)
        raw_entries = m.get("entries")
        entries = (
            [NetworkEntry.from_dict(item) for item in raw_entries]
            if isinstance(raw_entries, list)
            else []
        )
        return cls(
            hand_id=str(m.get("hand_id", "")),
            entries=entries,
            total_captured=int(m.get("total_captured", len(entries))),
        )

    def to_dict(self) -> dict[str, Any]:
        return {
            "hand_id": self.hand_id,
            "entries": [entry.to_dict() for entry in self.entries],
            "total_captured": self.total_captured,
        }


@dataclass
class NetworkBody:
    status: str
    text: Optional[str] = field(default=None, repr=False)
    truncated: Optional[bool] = None
    reason: Optional[str] = None

    @classmethod
    def from_dict(cls, data: Mapping[str, Any]) -> NetworkBody:
        return cls(
            status=data["status"],
            text=data.get("text"),
            truncated=data.get("truncated"),
            reason=data.get("reason"),
        )

    def to_dict(self) -> dict[str, Any]:
        out: dict[str, Any] = {"status": self.status}
        for key in ("text", "truncated", "reason"):
            value = getattr(self, key)
            if value is not None:
                out[key] = value
        return out


@dataclass
class NetworkDetailResponse:
    """A retained request on the current browser target of a Hand."""

    hand_id: HandId
    entry: NetworkEntry
    request_headers: dict[str, str]
    response_headers: dict[str, str]
    body: NetworkBody

    @classmethod
    def from_dict(cls, data: Mapping[str, Any]) -> NetworkDetailResponse:
        return cls(
            hand_id=data["hand_id"],
            entry=NetworkEntry.from_dict(data["entry"]),
            request_headers=dict(data["request_headers"]),
            response_headers=dict(data["response_headers"]),
            body=NetworkBody.from_dict(data["body"]),
        )

    def to_dict(self) -> dict[str, Any]:
        return {
            "hand_id": self.hand_id,
            "entry": self.entry.to_dict(),
            "request_headers": dict(self.request_headers),
            "response_headers": dict(self.response_headers),
            "body": self.body.to_dict(),
        }


@dataclass
class ScreenshotRequest:
    """Request DTO for ``POST /v1/hands/{id}/screenshot``."""

    full_page: Optional[bool] = None
    format: Optional[str] = None
    quality: Optional[int] = None
    selector: Optional[str] = None

    @classmethod
    def from_dict(cls, data: Mapping[str, Any]) -> ScreenshotRequest:
        if isinstance(data, cls):
            return data
        m = _require_mapping(data, cls.__name__)
        raw_fmt = m.get("format")
        raw_sel = m.get("selector")
        return cls(
            full_page=(
                bool(m["full_page"])
                if "full_page" in m and m["full_page"] is not None
                else None
            ),
            format=str(raw_fmt) if raw_fmt is not None else None,
            quality=_as_optional_int(m.get("quality")),
            selector=str(raw_sel) if raw_sel is not None else None,
        )

    def to_dict(self) -> dict[str, Any]:
        return _omit_none(
            {
                "full_page": self.full_page,
                "format": self.format,
                "quality": self.quality,
                "selector": self.selector,
            }
        )


@dataclass
class ScreenshotResponse:
    """Response DTO for ``POST /v1/hands/{id}/screenshot``."""

    hand_id: HandId
    format: str = "png"
    mime_type: str = "image/png"
    width: int = 0
    height: int = 0
    byte_len: int = 0
    data_b64: str = ""

    @classmethod
    def from_dict(cls, data: Mapping[str, Any]) -> ScreenshotResponse:
        if isinstance(data, cls):
            return data
        m = _require_mapping(data, cls.__name__)
        return cls(
            hand_id=str(m.get("hand_id", "")),
            format=str(m.get("format", "png")),
            mime_type=str(m.get("mime_type", "image/png")),
            width=int(m.get("width", 0)),
            height=int(m.get("height", 0)),
            byte_len=int(m.get("byte_len", 0)),
            data_b64=str(m.get("data_b64", "")),
        )

    def to_dict(self) -> dict[str, Any]:
        return {
            "hand_id": self.hand_id,
            "format": self.format,
            "mime_type": self.mime_type,
            "width": self.width,
            "height": self.height,
            "byte_len": self.byte_len,
            "data_b64": self.data_b64,
        }


@dataclass
class PdfExportRequest:
    """Request DTO for ``POST /v1/hands/{id}/pdf``."""

    landscape: Optional[bool] = None
    print_background: Optional[bool] = None
    scale: Optional[float] = None
    page_ranges: Optional[str] = None
    prefer_css_page_size: Optional[bool] = None

    @classmethod
    def from_dict(cls, data: Mapping[str, Any]) -> PdfExportRequest:
        if isinstance(data, cls):
            return data
        m = _require_mapping(data, cls.__name__)
        raw_ranges = m.get("page_ranges")
        return cls(
            landscape=(
                bool(m["landscape"])
                if "landscape" in m and m["landscape"] is not None
                else None
            ),
            print_background=(
                bool(m["print_background"])
                if "print_background" in m and m["print_background"] is not None
                else None
            ),
            scale=_as_optional_float(m.get("scale")),
            page_ranges=str(raw_ranges) if raw_ranges is not None else None,
            prefer_css_page_size=(
                bool(m["prefer_css_page_size"])
                if "prefer_css_page_size" in m and m["prefer_css_page_size"] is not None
                else None
            ),
        )

    def to_dict(self) -> dict[str, Any]:
        return _omit_none(
            {
                "landscape": self.landscape,
                "print_background": self.print_background,
                "scale": self.scale,
                "page_ranges": self.page_ranges,
                "prefer_css_page_size": self.prefer_css_page_size,
            }
        )


@dataclass
class PdfExportResponse:
    """Response DTO for ``POST /v1/hands/{id}/pdf``."""

    hand_id: HandId
    mime_type: str = "application/pdf"
    byte_len: int = 0
    data_b64: str = ""

    @classmethod
    def from_dict(cls, data: Mapping[str, Any]) -> PdfExportResponse:
        if isinstance(data, cls):
            return data
        m = _require_mapping(data, cls.__name__)
        return cls(
            hand_id=str(m.get("hand_id", "")),
            mime_type=str(m.get("mime_type", "application/pdf")),
            byte_len=int(m.get("byte_len", 0)),
            data_b64=str(m.get("data_b64", "")),
        )

    def to_dict(self) -> dict[str, Any]:
        return {
            "hand_id": self.hand_id,
            "mime_type": self.mime_type,
            "byte_len": self.byte_len,
            "data_b64": self.data_b64,
        }


__all__ = [
    "ActKind",
    "ActRequest",
    "ActResponse",
    "ClickButton",
    "ClickModifier",
    "ExecutionOutcome",
    "ExecutionEvidence",
    "ExecuteRequest",
    "ExecuteResponse",
    "ExecutionProgress",
    "act_fill",
    "act_fill_digits",
    "act_pointer_click",
    "act_wait_for_value",
    "ActivateLicenseRequest",
    "ApiEnvelope",
    "ApiErrorBody",
    "ApiHttpMethod",
    "ApiMeta",
    "ApiRequestSpec",
    "ApiResponseResult",
    "AuditExportFormat",
    "AuditExportResponse",
    "AuditLogLevel",
    "AuditLoggedEvent",
    "AuditRecord",
    "BrowserEngine",
    "COMMERCIAL_FEATURES",
    "CallMcpHandRequest",
    "CloudNodeHealth",
    "CloudNodeSpec",
    "CommercialFeature",
    "CreateHandRequest",
    "CreateMultiCursorGroupRequest",
    "CursorMovedEvent",
    "DAEMON_EVENT_TYPES",
    "DaemonEvent",
    "BrowserDownload",
    "BrowserDownloadList",
    "BrowserDownloadState",
    "HandDownloadChangedEvent",
    "DaemonEventType",
    "DagApproveRequest",
    "DagNodeSpec",
    "DagNodeStatus",
    "DagNodeStatusDto",
    "DagRunRequest",
    "DagRunSummary",
    "DesktopAction",
    "DesktopActionResult",
    "DesktopRect",
    "DesktopWindowInfo",
    "ERROR_CODES",
    "Edition",
    "EnclaveConfig",
    "EnclaveIsolationReport",
    "EnclavePolicyMode",
    "EnclaveProxyStatus",
    "EnclaveSection",
    "EngineMatrixEntry",
    "EngineMatrixReport",
    "EngineMode",
    "EngineSection",
    "ErrorCode",
    "FleetPlacementDecision",
    "FleetSnapshot",
    "FollowerDeliveryStatus",
    "HandId",
    "HandKind",
    "HandState",
    "HandStateChangedEvent",
    "HandSummary",
    "HealthResponse",
    "HibernateRequest",
    "HibernateResponse",
    "HostIsolationReport",
    "HumanInputRequest",
    "HumanInputResponse",
    "HumanKeyEventKind",
    "HumanKeyInputRequest",
    "HumanMouseButton",
    "HumanPointerEventKind",
    "HumanPointerInputRequest",
    "InteractionMode",
    "InvokeApiHandRequest",
    "IsolationCapability",
    "IsolationLevel",
    "IsolationSupportStatus",
    "L3CapabilityProbe",
    "L3IsolationBackend",
    "L3IsolationPlan",
    "LeakCheckAssertion",
    "LicenseStatusResponse",
    "LicenseVerifyResponse",
    "MacOsAdvisorySpec",
    "McpToolCallResult",
    "MigrateRequest",
    "MigrationPolicy",
    "MigrationReport",
    "MintRbacTokenRequest",
    "MintTokenResponse",
    "MultiCursorBroadcastRequest",
    "MultiCursorBroadcastSummary",
    "MultiCursorDeliveryDto",
    "MultiCursorFollowerSpec",
    "MultiCursorGroupInfo",
    "NavigateAction",
    "NavigateRequest",
    "NavigateResponse",
    "NetworkSection",
    "OverflowMode",
    "OverflowTarget",
    "PlanFleetPlacementRequest",
    "PolicySection",
    "PreflightCheckItem",
    "PreflightCheckReport",
    "PreflightCheckStatus",
    "RamGovernorEnforceRequest",
    "RamGovernorEnforceResponse",
    "RamGovernorStatus",
    "RamPressureWarningEvent",
    "RamWatermark",
    "RbacMode",
    "RbacRole",
    "RbacStatusResponse",
    "RegisterFleetNodeRequest",
    "RemoveFleetNodeResponse",
    "ResumeDagRunRequest",
    "ResumeRequest",
    "ResumeResponse",
    "RoutingMode",
    "RunDesktopActionRequest",
    "ScreencastFormat",
    "ScreencastFrameEvent",
    "ScreencastOptions",
    "ScreencastWireFrame",
    "ShutdownRequest",
    "ShutdownResponse",
    "SnapshotMode",
    "SnapshotNode",
    "SnapshotRequest",
    "SnapshotResponse",
    "StartProxyRequest",
    "SwarmRunRequest",
    "SwarmRunStatus",
    "SwarmTaskResult",
    "SwarmTaskSpec",
    "SwarmTaskState",
    "TakeoverRequest",
    "TakeoverRequestedEvent",
    "TakeoverResponse",
    "VerifyLicenseRequest",
    "ExecutionProfile",
    "ScheduleExecutionProfile",
    "ProtocolProbeSpec",
    "ProtocolActionSpec",
    "CreateScheduleRequest",
    "OtaChannel",
    "OtaState",
    "HotUpgradeRecoveryReport",
    "OtaAutoPolicy",
    "OtaManifestArtifact",
    "OtaManifest",
    "OtaStatusResponse",
    "OtaCheckRequest",
    "OtaCheckResponse",
    "OtaStageRequest",
    "OtaStageResponse",
    "OtaApplyRequest",
    "OtaApplyResponse",
    "OtaRollbackResponse",
    "ConfigReloadRequest",
    "ConfigReloadResponse",
    "ScriptKind",
    "ScriptSource",
    "ScriptHandoffAction",
    "ProtocolPipelineStep",
    "ProtocolPipelineSpec",
    "ScriptSummary",
    "ScriptRecord",
    "UpsertScriptRequest",
    "DeleteScriptResponse",
    "ScriptRunRequest",
    "PipelineStepTelemetry",
    "ScriptRunResult",
    "StartScriptRecordingRequest",
    "CapturedHttpExchangeSummary",
    "ScriptRecordingStatus",
    "StopScriptRecordingRequest",
    "StopScriptRecordingResponse",
    "ConsoleLogLevel",
    "ConsoleEntry",
    "ConsoleLogResponse",
    "BrowserDialogAction",
    "BrowserDialogKind",
    "BrowserDialogResolution",
    "BrowserDialogStatus",
    "PendingBrowserDialog",
    "NetworkEntry",
    "NetworkBody",
    "NetworkDetailResponse",
    "NetworkLogResponse",
    "ScreenshotFormat",
    "ScreenshotRequest",
    "ScreenshotResponse",
    "PdfExportRequest",
    "PdfExportResponse",
    "act_click",
    "act_eval",
    "act_hover",
    "act_key",
    "act_navigate",
    "act_scroll",
    "act_select",
    "act_type",
    "act_upload",
    "act_wait_for_selector",
    "act_wait_for_text",
    "act_wait_for_url",
    "act_wait_ms",
    "desktop_click",
    "desktop_focus_window",
    "desktop_list_windows",
    "desktop_press_key",
    "desktop_read_accessibility_tree",
    "desktop_type_text",
    "parse_daemon_event",
    "parse_screencast_frame",
]
