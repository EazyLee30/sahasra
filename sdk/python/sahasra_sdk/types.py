"""Typed domain, protocol, Phase 4–6, v0.2.0-mvp, and WebSocket event DTOs for Sahasra.

Mirrors ``crates/sahasra-core/src/{domain,protocol,commercial,config,ext}.rs``,
``crates/sahasrad/src/{backend,phase456,v02_controls}.rs``, and ``sdk/typescript/src/types.ts``
verbatim with zero external dependencies (Python 3.10+ stdlib only).
"""

from __future__ import annotations

from collections.abc import Callable, Mapping
from dataclasses import dataclass, field
import json
from typing import Any, Generic, Literal, Optional, TypeVar, Union

from .errors import ERROR_CODES, ErrorCode, SahasraApiError

T = TypeVar("T")

_REDACTED = "[REDACTED]"

# ---------------------------------------------------------------------------
# Canonical Literals, Enums & Wire Constants
# ---------------------------------------------------------------------------

HandId = str

HandKind = Literal["browser", "cli", "api", "mcp", "desktop"]
EngineMode = Literal["full", "eco"]
BrowserEngine = Literal["chromium", "obscura", "moli", "lightpanda", "camoufox"]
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

    @classmethod
    def from_dict(cls, data: Mapping[str, Any]) -> HealthResponse:
        if isinstance(data, cls):
            return data
        m = _require_mapping(data, cls.__name__)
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
        )

    def to_dict(self) -> dict[str, Any]:
        return {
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
class CreateHandRequest:
    """Request DTO for ``POST /v1/hands``."""

    name: str
    enclave: str = "default"
    url: Optional[str] = None
    engine_mode: EngineMode = "full"
    interaction_mode: InteractionMode = "headless"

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
        )

    def to_dict(self) -> dict[str, Any]:
        return _omit_none(
            {
                "name": self.name,
                "enclave": self.enclave,
                "url": self.url,
                "engine_mode": self.engine_mode,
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

    @classmethod
    def from_dict(cls, data: Mapping[str, Any]) -> SnapshotRequest:
        if isinstance(data, cls):
            return data
        m = _require_mapping(data, cls.__name__)
        return cls(
            mode=m.get("mode", "full"),
            since_rev=_as_optional_int(m.get("since_rev")),
            max_nodes=_as_optional_int(m.get("max_nodes")),
        )

    def to_dict(self) -> dict[str, Any]:
        return _omit_none(
            {
                "mode": self.mode,
                "since_rev": self.since_rev,
                "max_nodes": self.max_nodes,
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
        )

    def to_dict(self) -> dict[str, Any]:
        return {
            "handle": self.handle,
            "role": self.role,
            "name": self.name,
            "value": self.value,
            "focusable": self.focusable,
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


def act_click(handle: str) -> dict[str, Any]:
    """Build a ``click`` action dictionary targeting a compact snapshot handle."""
    return {"kind": "click", "handle": handle}


def act_type(handle: str, text: str, submit: bool = False) -> dict[str, Any]:
    """Build a ``type`` action dictionary targeting a compact snapshot handle."""
    return {"kind": "type", "handle": handle, "text": text, "submit": bool(submit)}


def act_key(key: str) -> dict[str, Any]:
    """Build a ``key`` press action dictionary."""
    return {"kind": "key", "key": key}


def act_wait_ms(ms: int) -> dict[str, Any]:
    """Build a ``wait_ms`` delay action dictionary."""
    return {"kind": "wait_ms", "ms": int(ms)}


def act_eval(expression: str) -> dict[str, Any]:
    """Build an ``eval`` JavaScript expression action dictionary."""
    return {"kind": "eval", "expression": expression}


@dataclass
class ActRequest:
    """Request DTO for ``POST /v1/hands/{id}/act`` and ``POST /v1/hands/{id}/batch``."""

    actions: list[dict[str, Any]] = field(default_factory=list)

    @classmethod
    def from_dict(cls, data: Mapping[str, Any]) -> ActRequest:
        if isinstance(data, cls):
            return data
        m = _require_mapping(data, cls.__name__)
        return cls(actions=_as_dict_list(m.get("actions")))

    def to_dict(self) -> dict[str, Any]:
        return {"actions": _as_dict_list(self.actions)}


@dataclass
class ActResponse:
    """Response DTO for ``POST /v1/hands/{id}/act`` and ``POST /v1/hands/{id}/batch``."""

    hand_id: HandId
    applied: int
    url: str
    snapshot_rev: int

    @classmethod
    def from_dict(cls, data: Mapping[str, Any]) -> ActResponse:
        if isinstance(data, cls):
            return data
        m = _require_mapping(data, cls.__name__)
        return cls(
            hand_id=str(m.get("hand_id", "")),
            applied=int(m.get("applied", 0)),
            url=str(m.get("url", "")),
            snapshot_rev=int(m.get("snapshot_rev", 0)),
        )

    def to_dict(self) -> dict[str, Any]:
        return {
            "hand_id": self.hand_id,
            "applied": self.applied,
            "url": self.url,
            "snapshot_rev": self.snapshot_rev,
        }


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
        )

    def to_dict(self) -> dict[str, Any]:
        return {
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


DaemonEvent = Union[
    HandStateChangedEvent,
    CursorMovedEvent,
    ScreencastFrameEvent,
    TakeoverRequestedEvent,
    RamPressureWarningEvent,
    AuditLoggedEvent,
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


__all__ = [
    "ActKind",
    "ActRequest",
    "ActResponse",
    "ApiEnvelope",
    "ApiErrorBody",
    "ApiMeta",
    "AuditLogLevel",
    "AuditLoggedEvent",
    "AuditRecord",
    "BrowserEngine",
    "COMMERCIAL_FEATURES",
    "CommercialFeature",
    "CreateHandRequest",
    "CreateMultiCursorGroupRequest",
    "CursorMovedEvent",
    "DAEMON_EVENT_TYPES",
    "DaemonEvent",
    "DaemonEventType",
    "DagApproveRequest",
    "DagNodeSpec",
    "DagNodeStatus",
    "DagNodeStatusDto",
    "DagRunRequest",
    "DagRunSummary",
    "ERROR_CODES",
    "Edition",
    "EnclaveConfig",
    "EnclavePolicyMode",
    "EnclaveProxyStatus",
    "EnclaveSection",
    "EngineMode",
    "EngineSection",
    "ErrorCode",
    "FollowerDeliveryStatus",
    "HandId",
    "HandKind",
    "HandState",
    "HandStateChangedEvent",
    "HandSummary",
    "HealthResponse",
    "HibernateRequest",
    "HibernateResponse",
    "HumanInputRequest",
    "HumanInputResponse",
    "HumanKeyEventKind",
    "HumanKeyInputRequest",
    "HumanMouseButton",
    "HumanPointerEventKind",
    "HumanPointerInputRequest",
    "InteractionMode",
    "IsolationLevel",
    "LicenseStatusResponse",
    "MigrateRequest",
    "MigrationPolicy",
    "MigrationReport",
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
    "PolicySection",
    "RamGovernorEnforceRequest",
    "RamGovernorEnforceResponse",
    "RamGovernorStatus",
    "RamPressureWarningEvent",
    "RamWatermark",
    "ResumeRequest",
    "ResumeResponse",
    "RoutingMode",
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
    "act_click",
    "act_eval",
    "act_key",
    "act_navigate",
    "act_type",
    "act_wait_ms",
    "parse_daemon_event",
    "parse_screencast_frame",
]
