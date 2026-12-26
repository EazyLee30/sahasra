"""AI Agent tool schemas and dispatchers for the Sahasra Control Plane.

Provides zero-dependency tool catalogs and execution dispatchers aligned with
Sahasra's 14 canonical MCP tools (plus 9 optional extended control-plane tools)
for:

- MCP (`get_mcp_tool_descriptors`)
- OpenAI / LangGraph / AutoGen / CrewAI (`get_openai_tool_schemas`)
- Anthropic Claude (`get_anthropic_tool_schemas`)
- Sync & async dispatch (`dispatch_tool_call`, `async_dispatch_tool_call`)
"""

from __future__ import annotations

from collections.abc import Mapping, Sequence
import copy
import dataclasses
import json
import math
from typing import TYPE_CHECKING, Any, Literal, Optional, Union, get_args
from unicodedata import category

from .errors import SahasraApiError
from .types import (
    ActResponse,
    ExecuteRequest,
    ExecuteResponse,
    act_fill,
    act_pointer_click,
    act_wait_for_value,
    _validate_operation_id,
    BrowserDialogAction,
    BrowserEngine,
    NavigateResponse,
    TabRequest,
    _SELECTOR_STATES,
    _normalize_protocol_pipeline,
)

if TYPE_CHECKING:
    from .async_client import AsyncSahasraClient
    from .client import SahasraClient

MVP_TOOL_NAMES: tuple[str, ...] = (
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
)

PHASE456_TOOL_NAMES: tuple[str, ...] = (
    "hand_hibernate",
    "hand_migrate",
    "dag_run",
    "dag_approve",
)

CANONICAL_TOOL_NAMES: tuple[str, ...] = MVP_TOOL_NAMES + PHASE456_TOOL_NAMES

EXTENDED_TOOL_NAMES: tuple[str, ...] = (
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
)

READ_ONLY_TOOL_NAMES: tuple[str, ...] = (
    "hand_list",
    "hand_snapshot",
    "swarm_status",
)

EXTENDED_READ_ONLY_TOOL_NAMES: tuple[str, ...] = (
    "governor_status",
    "enclave_list",
    "sahasra_engines_matrix",
    "sahasra_audit_export",
    "sahasra_fleet_status",
    "sahasra_update_status",
    "sahasra_schedule_list",
    "hand_inspect",
)

ALL_READ_ONLY_TOOL_NAMES: tuple[str, ...] = (
    READ_ONLY_TOOL_NAMES + EXTENDED_READ_ONLY_TOOL_NAMES
)

_ALL_READ_ONLY_SET: frozenset[str] = frozenset(ALL_READ_ONLY_TOOL_NAMES)

_EXECUTION_FIELDS = {
    "operation_id": {"type": "string", "pattern": "^[A-Za-z0-9_-]{1,96}$",
                     "description": "One attempt. Read the record using hand_inspect kind=operation."},
    "if_rev": {"type": "integer", "minimum": 1, "description": "Require this page revision before writing"},
    "dispatch_before_unix_ms": {"type": "integer", "minimum": 0, "description": "UTC cutoff for starting the first step"},
    "if_tab_id": {"type": "string", "minLength": 1},
    "if_url": {"type": "string", "minLength": 1},
    "expect_text": {"type": "string", "minLength": 1, "description": "Newly visible receipt text"},
    "expect_timeout_ms": {"type": "integer", "minimum": 50, "maximum": 30000},
}
_CALL_FIELDS = (*_EXECUTION_FIELDS, "expected_rev", "return_diff", "include_text", "include_iframes")

_CANONICAL_TOOL_DESCRIPTORS: tuple[dict[str, Any], ...] = (
    {
        "name": "hand_create",
        "description": (
            "Create and launch a new managed Browser Hand in an isolated Enclave."
        ),
        "inputSchema": {
            "type": "object",
            "properties": {
                "name": {
                    "type": "string",
                    "description": "Human-readable Hand name",
                },
                "enclave": {
                    "type": "string",
                    "default": "default",
                    "description": "Isolated Enclave name",
                },
                "engine": {
                    "type": "string",
                    "enum": ["full", "eco"],
                    "default": "full",
                    "description": "Browser engine mode (`full` or `eco`)",
                },
                "engine_mode": {
                    "type": "string",
                    "enum": ["full", "eco"],
                    "description": "Alias for `engine`",
                },
                "driver": {
                    "type": "string",
                    "enum": list(get_args(BrowserEngine)),
                    "description": "Explicit browser driver",
                },
                "interaction": {
                    "type": "string",
                    "enum": ["headless", "observe"],
                    "default": "headless",
                    "description": "Initial interaction mode (`headless` or `observe`)",
                },
                "interaction_mode": {
                    "type": "string",
                    "enum": ["headless", "observe"],
                    "description": "Alias for `interaction`",
                },
                "url": {
                    "type": "string",
                    "description": "Optional initial URL to open",
                },
            },
            "required": ["name"],
        },
    },
    {
        "name": "hand_list",
        "description": (
            "List all Agent-visible Hands with runtime state, URL, RSS memory, "
            "and Enclave metadata."
        ),
        "inputSchema": {
            "type": "object",
            "properties": {
                "state_filter": {
                    "type": "string",
                    "description": "Filter by Hand state (running, paused, hibernated, ...)",
                },
                "state": {
                    "type": "string",
                    "description": "Alias for `state_filter`",
                },
                "enclave": {
                    "type": "string",
                    "description": "Filter by Enclave name",
                },
                "include_hibernated": {
                    "type": "boolean",
                    "default": True,
                    "description": "Whether to include hibernated Hands in the result",
                },
            },
        },
    },
    {
        "name": "hand_navigate",
        "description": (
            "Navigate a Hand to a URL or perform browser history navigation "
            "(goto, back, forward, reload)."
        ),
        "inputSchema": {
            "type": "object",
            "properties": {
                "hand_id": {
                    "type": "string",
                    "description": "Target Hand ID or name",
                },
                "action": {
                    "type": "string",
                    "enum": ["goto", "back", "forward", "reload"],
                    "default": "goto",
                    "description": "Navigation action to perform",
                },
                "url": {
                    "type": "string",
                    "description": "Target URL (required when action=goto)",
                },
                "return_snapshot": {
                    "type": "boolean",
                    "default": False,
                    "description": "If true, also capture and return a fresh full AXTree snapshot",
                },
                "include_text": {"type": "boolean"},
                "include_iframes": {"type": "boolean"},
            },
            "required": ["hand_id"],
        },
    },
    {
        "name": "hand_snapshot",
        "description": (
            "Capture a compact pruned AXTree snapshot or incremental Delta Diff "
            "with @hN:eM handles."
        ),
        "inputSchema": {
            "type": "object",
            "properties": {
                "hand_id": {
                    "type": "string",
                    "description": "Target Hand ID or name",
                },
                "mode": {
                    "type": "string",
                    "enum": ["full", "diff"],
                    "default": "full",
                    "description": "Snapshot mode (`full` or `diff`)",
                },
                "since_rev": {
                    "type": "integer",
                    "minimum": 0,
                    "description": "Previous snapshot revision for incremental diff",
                },
                "max_nodes": {
                    "type": "integer",
                    "minimum": 1,
                    "description": "Maximum number of pruned nodes to return",
                },
                "include_text": {
                    "type": "boolean",
                    "description": "Include visible non-redundant text/paragraph nodes",
                },
                "selector": {
                    "type": "string",
                    "description": "Optional CSS selector scoping the snapshot subtree",
                },
                "include_iframes": {
                    "type": "boolean",
                    "description": "Pierce child iframes and inline their interactive elements",
                },
            },
            "required": ["hand_id"],
        },
    },
    {
        "name": "hand_act",
        "description": (
            "Execute one browser interaction "
            "(click, drag, double_click, type, fill, clear, check, uncheck, focus, "
            "key, press, wait, eval, navigate, hover, select, "
            "scroll, upload, waits, history, tab, or dialog)."
        ),
        "inputSchema": {
            "type": "object",
            "properties": {
                "hand_id": {
                    "type": "string",
                    "description": "Target Hand ID or name",
                },
                "action": {
                    "enum": [
                        "click",
                        "drag",
                        "type",
                        "fill",
                        "clear",
                        "check",
                        "uncheck",
                        "focus",
                        "double_click",
                        "key",
                        "press",
                        "wait",
                        "wait_ms",
                        "eval",
                        "navigate",
                        "goto",
                        "back",
                        "forward",
                        "reload",
                        "tab",
                        "dialog",
                        "hover",
                        "select",
                        "scroll",
                        "upload",
                        "wait_for_text",
                        "wait_for_url",
                        "wait_for_selector",
                        "wait_for_value",
                        "download_enable",
                        "download_cancel",
                    ],
                    "description": "Atomic action verb",
                },
                "button": {"enum": ["left", "middle", "right"], "description": "For click only"},
                "modifiers": {
                    "type": "array", "uniqueItems": True,
                    "items": {"enum": ["Alt", "Ctrl", "Meta", "Shift"]},
                    "description": "For primary click only",
                },
                "normalization": {"enum": ["exact", "digits"], "description": "For fill. Defaults to exact"},
                "stable_ms": {"type": "integer", "minimum": 0, "description": "Stability window for wait_for_value"},
                "ref": {
                    "type": "string",
                    "description": "Element handle, tab ID for select/close, or pending dialog ID",
                },
                "handle": {
                    "type": "string",
                    "description": "Alias for `ref`",
                },
                "files": {
                    "type": "array",
                    "items": {"type": "string"},
                    "description": "Local file paths to attach for `upload`",
                },
                "text": {
                    "type": "string",
                    "description": "Text to type, fill, wait for, or submit when accepting a prompt",
                },
                "value": {
                    "type": "string",
                    "description": (
                        "Use open, select, or close for a tab and accept or dismiss for a dialog. "
                        "Also used for drag, select, and typing."
                    ),
                },
                "submit": {
                    "type": "boolean",
                    "default": False,
                    "description": "Press Enter after typing when true",
                },
                "key": {
                    "type": "string",
                    "description": "Keyboard key name (e.g. Enter)",
                },
                "ms": {
                    "type": "integer",
                    "minimum": 0,
                    "description": "Wait duration in milliseconds",
                },
                "delta_x": {
                    "type": "integer",
                    "description": "Horizontal scroll delta in pixels",
                },
                "delta_y": {
                    "type": "integer",
                    "description": "Vertical scroll delta in pixels",
                },
                "absent": {
                    "type": "boolean",
                    "description": "When true on wait_for_text, wait until text disappears",
                },
                "pattern": {
                    "type": "string",
                    "description": "URL substring or glob pattern for wait_for_url",
                },
                "selector": {
                    "type": "string",
                    "description": "CSS selector for wait_for_selector",
                },
                "state": {
                    "type": "string",
                    "enum": list(_SELECTOR_STATES),
                    "description": "Selector state to wait for (default attached)",
                },
                "timeout_ms": {
                    "type": "integer",
                    "minimum": 0,
                    "description": "Maximum wait duration in milliseconds",
                },
                "expression": {
                    "type": "string",
                    "description": "JavaScript expression for eval",
                },
                "url": {
                    "type": "string",
                    "description": "URL for navigate, opening a tab, or enabling a download",
                },
                **_EXECUTION_FIELDS,
                "expected_rev": {
                    "type": "integer",
                    "minimum": 0,
                    "description": "Baseline snapshot revision when return_diff=true",
                },
                "return_diff": {
                    "type": "boolean",
                    "default": False,
                    "description": "Return the incremental AXTree diff with the action result",
                },
                "include_text": {"type": "boolean"},
                "include_iframes": {"type": "boolean"},
            },
            "required": ["hand_id", "action"],
        },
    },
    {
        "name": "hand_batch",
        "description": (
            "Execute a sequence of atomic actions locally in one round trip and "
            "optionally return a Delta Diff. A native history action must be the only step."
        ),
        "inputSchema": {
            "type": "object",
            "properties": {
                "hand_id": {
                    "type": "string",
                    "description": "Target Hand ID or name",
                },
                **_EXECUTION_FIELDS,
                "expected_rev": {
                    "type": "integer",
                    "minimum": 0,
                    "description": "Baseline snapshot revision when return_diff=true",
                },
                "return_diff": {
                    "type": "boolean",
                    "default": False,
                    "description": "Return the incremental AXTree diff with the action result",
                },
                "include_text": {"type": "boolean"},
                "include_iframes": {"type": "boolean"},
                "steps": {
                    "type": "array",
                    "minItems": 1,
                    "items": {"type": "object"},
                    "description": "Ordered list of atomic action objects",
                },
                "actions": {
                    "type": "array",
                    "minItems": 1,
                    "items": {"type": "object"},
                    "description": "Alias for `steps`",
                },
            },
            "required": ["hand_id", "steps"],
        },
    },
    {
        "name": "swarm_run",
        "description": (
            "Submit a bounded parallel Swarm scatter-gather batch of browser tasks."
        ),
        "inputSchema": {
            "type": "object",
            "properties": {
                "concurrency": {
                    "type": "integer",
                    "minimum": 1,
                    "default": 4,
                    "description": "Maximum parallel browser tasks",
                },
                "enclave": {
                    "type": "string",
                    "default": "default",
                    "description": "Default Enclave name for Swarm tasks",
                },
                "tasks": {
                    "type": "array",
                    "minItems": 1,
                    "items": {
                        "type": "object",
                        "properties": {
                            "id": {"type": "string"},
                            "name": {"type": "string"},
                            "enclave": {"type": "string"},
                            "url": {"type": "string"},
                            "actions": {
                                "type": "array",
                                "items": {"type": "object"},
                            },
                            "timeout_secs": {"type": "integer", "minimum": 1},
                        },
                        "required": ["id", "url"],
                    },
                    "description": "Ordered list of Swarm browser task specifications",
                },
            },
            "required": ["tasks"],
        },
    },
    {
        "name": "swarm_status",
        "description": (
            "Query progress, per-task states, and aggregated outputs for a Swarm run."
        ),
        "inputSchema": {
            "type": "object",
            "properties": {
                "swarm_id": {
                    "type": "string",
                    "description": "Swarm run identifier",
                },
                "include_results": {
                    "type": "boolean",
                    "default": True,
                    "description": "Include per-task result payloads",
                },
            },
            "required": ["swarm_id"],
        },
    },
    {
        "name": "hand_request_takeover",
        "description": (
            "Pause Agent writes and request Zero-restart human Takeover on a Hand "
            "(MFA, login, payment, approval)."
        ),
        "inputSchema": {
            "type": "object",
            "properties": {
                "hand_id": {
                    "type": "string",
                    "description": "Target Hand ID or name",
                },
                "reason": {
                    "type": "string",
                    "description": "Human-readable explanation for the takeover banner",
                },
                "category": {
                    "type": "string",
                    "enum": ["auth", "captcha", "payment", "approval", "other"],
                    "description": "Optional takeover classification",
                },
            },
            "required": ["hand_id"],
        },
    },
    {
        "name": "hand_close",
        "description": (
            "Close a Hand to release resources, or hibernate it with a Session "
            "Resume checkpoint."
        ),
        "inputSchema": {
            "type": "object",
            "properties": {
                "hand_id": {
                    "type": "string",
                    "description": "Target Hand ID or name",
                },
                "mode": {
                    "type": "string",
                    "enum": ["close", "hibernate"],
                    "default": "close",
                    "description": "Whether to permanently close or hibernate the Hand",
                },
                "reason": {
                    "type": "string",
                    "description": "Optional reason when mode=hibernate",
                },
            },
            "required": ["hand_id"],
        },
    },
    {
        "name": "hand_hibernate",
        "description": (
            "Save a Session Resume checkpoint and hibernate an active Hand to "
            "reclaim memory."
        ),
        "inputSchema": {
            "type": "object",
            "properties": {
                "hand_id": {
                    "type": "string",
                    "description": "Target Hand ID or name",
                },
                "reason": {
                    "type": "string",
                    "description": "Optional human-readable hibernation reason recorded in audit logs",
                },
            },
            "required": ["hand_id"],
        },
    },
    {
        "name": "hand_migrate",
        "description": (
            "Live-migrate a Hand between browser engine modes (`eco` / `full`) "
            "while preserving session state."
        ),
        "inputSchema": {
            "type": "object",
            "properties": {
                "hand_id": {
                    "type": "string",
                    "description": "Target Hand ID or name",
                },
                "to": {
                    "type": "string",
                    "enum": ["eco", "full"],
                    "description": "Target engine mode (`eco` or `full`)",
                },
                "target_mode": {
                    "type": "string",
                    "enum": ["eco", "full"],
                    "description": "Alias for `to`",
                },
                "engine": {
                    "type": "string",
                    "description": (
                        "Optional target browser engine driver "
                        "(chromium, native_http_eco, obscura, moli, lightpanda, camoufox)"
                    ),
                },
                "target_engine": {
                    "type": "string",
                    "description": "Alias for `engine`",
                },
                "reason": {
                    "type": "string",
                    "description": "Optional human-readable migration reason recorded in audit logs",
                },
            },
            "required": ["hand_id", "to"],
        },
    },
    {
        "name": "dag_run",
        "description": (
            "Submit a petgraph hybrid Browser + CLI DAG workflow run for bounded "
            "parallel execution."
        ),
        "inputSchema": {
            "type": "object",
            "properties": {
                "name": {
                    "type": "string",
                    "default": "agent-dag",
                    "description": "Human-readable workflow run name",
                },
                "enclave": {
                    "type": "string",
                    "default": "default",
                    "description": "Default Enclave name for workflow nodes",
                },
                "concurrency": {
                    "type": "integer",
                    "minimum": 1,
                    "default": 4,
                    "description": "Maximum concurrently executing DAG nodes",
                },
                "max_parallel": {
                    "type": "integer",
                    "minimum": 1,
                    "description": "Alias for `concurrency`",
                },
                "nodes": {
                    "type": "array",
                    "minItems": 1,
                    "items": {"type": "object"},
                    "description": "Ordered DAG node specifications",
                },
            },
            "required": ["nodes"],
        },
    },
    {
        "name": "dag_approve",
        "description": (
            "Approve or reject a paused human-in-the-loop gate node in a DAG "
            "workflow run."
        ),
        "inputSchema": {
            "type": "object",
            "properties": {
                "run_id": {
                    "type": "string",
                    "description": "Target DAG workflow run identifier",
                },
                "node_id": {
                    "type": "string",
                    "description": "Target pending gate node identifier",
                },
                "node": {
                    "type": "string",
                    "description": "Alias for `node_id`",
                },
                "approved": {
                    "type": "boolean",
                    "default": True,
                    "description": "Whether to approve (true) or reject (false) the gate node",
                },
                "reviewer": {
                    "type": "string",
                    "description": "Optional reviewer identifier recorded in audit logs",
                },
                "note": {
                    "type": "string",
                    "description": "Optional approval or rejection note recorded in audit logs",
                },
            },
            "required": ["run_id", "node_id"],
        },
    },
)

_EXTENDED_TOOL_DESCRIPTORS: tuple[dict[str, Any], ...] = (
    {
        "name": "hand_resume",
        "description": (
            "Resume a paused/takeover or hibernated Hand and return control to "
            "the Agent."
        ),
        "inputSchema": {
            "type": "object",
            "properties": {
                "hand_id": {
                    "type": "string",
                    "description": "Target Hand ID or name",
                },
                "human_note": {
                    "type": "string",
                    "description": "Optional handoff note from the human operator",
                },
                "note": {
                    "type": "string",
                    "description": "Alias for `human_note`",
                },
                "snapshot": {
                    "type": "boolean",
                    "default": True,
                    "description": "Whether to refresh the AXTree snapshot upon resume",
                },
            },
            "required": ["hand_id"],
        },
    },
    {
        "name": "governor_status",
        "description": (
            "Query the Sahasra RAM Governor watermark, memory utilization, "
            "active/hibernated counts, and recommended evictions."
        ),
        "inputSchema": {
            "type": "object",
            "properties": {},
        },
    },
    {
        "name": "governor_enforce",
        "description": (
            "Trigger a RAM Governor enforcement pass (or dry-run) to reclaim "
            "memory by hibernating eligible Hands."
        ),
        "inputSchema": {
            "type": "object",
            "properties": {
                "dry_run": {
                    "type": "boolean",
                    "description": "Preview eviction candidates without hibernating Hands",
                },
                "force_target_mb": {
                    "type": "integer",
                    "minimum": 1,
                    "description": "Optional explicit target RSS budget in MiB",
                },
            },
        },
    },
    {
        "name": "hand_send_input",
        "description": (
            "Forward a validated interactive human pointer or keyboard event to "
            "an active Hand viewport."
        ),
        "inputSchema": {
            "type": "object",
            "properties": {
                "hand_id": {
                    "type": "string",
                    "description": "Target Hand ID or name",
                },
                "kind": {
                    "type": "string",
                    "enum": ["pointer", "key"],
                    "description": "Input event category (`pointer` or `key`)",
                },
                "event": {
                    "type": "string",
                    "description": (
                        "Pointer event (`move`, `down`, `up`, `wheel`) or key "
                        "event (`down`, `up`, `char`)"
                    ),
                },
                "x": {
                    "type": "number",
                    "minimum": 0,
                    "description": "Horizontal viewport coordinate in CSS pixels (pointer)",
                },
                "y": {
                    "type": "number",
                    "minimum": 0,
                    "description": "Vertical viewport coordinate in CSS pixels (pointer)",
                },
                "button": {
                    "type": "string",
                    "enum": ["none", "left", "middle", "right", "back", "forward"],
                    "description": "Optional mouse button (pointer)",
                },
                "click_count": {
                    "type": "integer",
                    "minimum": 0,
                    "maximum": 10,
                    "description": "Optional click count (pointer)",
                },
                "delta_x": {
                    "type": "number",
                    "description": "Optional horizontal wheel delta (pointer)",
                },
                "delta_y": {
                    "type": "number",
                    "description": "Optional vertical wheel delta (pointer)",
                },
                "key": {
                    "type": "string",
                    "description": "Key name or character payload (key)",
                },
                "code": {
                    "type": "string",
                    "description": "Optional physical key code override (key)",
                },
                "text": {
                    "type": "string",
                    "description": "Optional inserted text override (key)",
                },
                "modifiers": {
                    "type": "integer",
                    "minimum": 0,
                    "maximum": 15,
                    "description": "Optional modifier bitmask (Alt=1, Ctrl=2, Meta=4, Shift=8)",
                },
            },
            "required": ["hand_id", "kind", "event"],
        },
    },
    {
        "name": "enclave_list",
        "description": (
            "List configured isolated Enclaves along with their engine, network, "
            "and policy settings."
        ),
        "inputSchema": {
            "type": "object",
            "properties": {},
        },
    },
    {
        "name": "sahasra_engines_matrix",
        "description": (
            "Probe and inspect the host Multi-Engine Capability Matrix "
            "(native_http_eco, Chromium, Obscura, Moli, BYOB Lightpanda, Camoufox) "
            "with availability, licenses, and honest defaults."
        ),
        "inputSchema": {
            "type": "object",
            "properties": {},
        },
    },
    {
        "name": "sahasra_audit_export",
        "description": (
            "Export tamper-evident SHA-256 hash-chained control-plane audit logs "
            "in JSONL or CSV format with optional Enclave and limit filters."
        ),
        "inputSchema": {
            "type": "object",
            "properties": {
                "format": {
                    "type": "string",
                    "enum": ["jsonl", "csv"],
                    "default": "jsonl",
                    "description": "Audit export format (`jsonl` or `csv`)",
                },
                "enclave": {
                    "type": "string",
                    "description": "Optional Enclave name filter",
                },
                "limit": {
                    "type": "integer",
                    "minimum": 1,
                    "description": "Optional maximum number of audit records to export",
                },
            },
        },
    },
    {
        "name": "sahasra_api_invoke",
        "description": (
            "Execute an Enclave-governed structured HTTP, REST, or GraphQL "
            "request via ApiHand with domain policy enforcement and response capping."
        ),
        "inputSchema": {
            "type": "object",
            "properties": {
                "enclave": {
                    "type": "string",
                    "description": "Optional governing Enclave name",
                },
                "hand_id": {
                    "type": "string",
                    "description": "Optional ApiHand identifier",
                },
                "method": {
                    "type": "string",
                    "enum": ["GET", "POST", "PUT", "PATCH", "DELETE", "HEAD"],
                    "default": "GET",
                    "description": "HTTP verb in UPPERCASE (GET, POST, PUT, PATCH, DELETE, HEAD)",
                },
                "url": {
                    "type": "string",
                    "description": "Target http:// or https:// URL",
                },
                "headers": {
                    "type": "object",
                    "additionalProperties": {"type": "string"},
                    "description": "Optional outbound HTTP request headers",
                },
                "body": {
                    "description": "Optional JSON request body (used when `graphql_query` is omitted)",
                },
                "graphql_query": {
                    "type": "string",
                    "description": "Optional GraphQL query document",
                },
                "graphql_variables": {
                    "description": "Optional GraphQL variables paired with `graphql_query`",
                },
                "timeout_ms": {
                    "type": "integer",
                    "minimum": 1,
                    "description": "Optional total request deadline in milliseconds",
                },
                "max_response_bytes": {
                    "type": "integer",
                    "minimum": 1,
                    "description": "Optional maximum buffered response body size in bytes",
                },
                "request": {
                    "type": "object",
                    "description": (
                        "Optional nested ApiRequestSpec object (alternative to "
                        "top-level `method` and `url` fields)"
                    ),
                },
            },
            "required": ["url"],
        },
    },
    {
        "name": "sahasra_fleet_status",
        "description": (
            "Inspect the Cloud Hybrid fleet snapshot including overflow mode, "
            "node health, RAM capacity, active hands, and registered worker nodes."
        ),
        "inputSchema": {
            "type": "object",
            "properties": {},
        },
    },
    {
        "name": "sahasra_update_status",
        "description": (
            "Inspect live zero-disruption OTA updater state, staged version, "
            "cryptographic verification flags, and rollback availability."
        ),
        "inputSchema": {
            "type": "object",
            "properties": {},
        },
    },
    {
        "name": "sahasra_update_check",
        "description": (
            "Check the configured or overridden OTA release manifest for a newer "
            "Sahasra version without disrupting active Hands."
        ),
        "inputSchema": {
            "type": "object",
            "properties": {
                "channel": {
                    "type": "string",
                    "enum": ["stable", "beta", "nightly"],
                    "description": "Optional OTA release channel override",
                },
                "manifest_url": {
                    "type": "string",
                    "description": "Optional override URL for ota-manifest.json",
                },
            },
        },
    },
    {
        "name": "sahasra_config_reload",
        "description": (
            "Hot-reload sahasrad configuration and Enclave policies with zero "
            "downtime and without restarting running Browser Hands."
        ),
        "inputSchema": {
            "type": "object",
            "properties": {
                "config_path": {
                    "type": "string",
                    "description": "Optional override path to sahasrad config TOML",
                },
                "enclaves_dir": {
                    "type": "string",
                    "description": "Optional override directory containing Enclave TOML policies",
                },
            },
        },
    },
    {
        "name": "sahasra_schedule_list",
        "description": (
            "List all scheduled countdown and restock watch-and-order tasks "
            "including execution profile and telemetry."
        ),
        "inputSchema": {
            "type": "object",
            "properties": {},
        },
    },
    {
        "name": "sahasra_schedule_create",
        "description": (
            "Create a scheduled countdown or restock watch-and-order task "
            "(supports standard_browser, turbo_browser, hybrid_protocol, and "
            "script_pipeline profiles with mandatory human payment handoff)."
        ),
        "inputSchema": {
            "type": "object",
            "properties": {
                "name": {"type": "string", "description": "Human-readable schedule name"},
                "enclave": {"type": "string", "default": "default", "description": "Target Enclave"},
                "url": {"type": "string", "description": "Target product or drop URL"},
                "trigger": {"type": "object", "description": "Trigger spec (`at` or `poll`)"},
                "handoff_mode": {
                    "type": "string",
                    "enum": ["wait_for_human_payment", "wait_for_human_review"],
                    "default": "wait_for_human_payment",
                },
                "execution_profile": {
                    "type": "string",
                    "enum": [
                        "standard_browser",
                        "turbo_browser",
                        "hybrid_protocol",
                        "script_pipeline",
                    ],
                    "description": "Execution profile for trigger latency optimization",
                },
                "calibrate_server_clock": {
                    "type": "boolean",
                    "description": "Calibrate local countdown against server HTTP Date header",
                },
                "protocol_probe": {
                    "type": "object",
                    "description": "Optional HTTP protocol probe spec for hybrid_protocol",
                },
                "protocol_action": {
                    "type": "object",
                    "description": "Optional HTTP protocol order action spec for hybrid_protocol",
                },
                "script_name": {
                    "type": "string",
                    "description": "Optional registered script name for script_pipeline",
                },
                "script_pipeline": {
                    "type": "object",
                    "description": "Optional inline ProtocolPipelineSpec for script_pipeline",
                },
                "script_vars": {
                    "type": "object",
                    "additionalProperties": {"type": "string"},
                    "description": "Optional runtime template variables for script_pipeline",
                },
                "pre_payment_actions": {
                    "type": "array",
                    "description": "Optional browser pre-payment steps",
                },
                "notify_desktop": {"type": "boolean"},
            },
            "required": ["name", "url", "trigger"],
        },
    },
    {
        "name": "sahasra_script_run",
        "description": (
            "Execute a zero-browser registered script or multi-step ProtocolPipeline "
            "via ScriptHand (0 Chromium RAM unless handoff materializes a browser for "
            "human verification or payment)."
        ),
        "inputSchema": {
            "type": "object",
            "properties": {
                "script_name": {
                    "type": "string",
                    "description": "Name of a script registered in `/v1/scripts`",
                },
                "kind": {
                    "type": "string",
                    "enum": [
                        "protocol_pipeline",
                        "python",
                        "bun",
                        "node",
                        "typescript",
                        "javascript",
                        "shell",
                    ],
                    "description": "Inline script runtime kind when `script_name` is omitted",
                },
                "content": {
                    "type": "string",
                    "description": "Inline script source code for python/typescript/javascript/shell",
                },
                "pipeline": {
                    "type": "object",
                    "description": "Inline declarative ProtocolPipelineSpec object",
                },
                "enclave": {
                    "type": "string",
                    "default": "default",
                    "description": "Governing Enclave for Vault secrets, cookies, and network policy",
                },
                "source_hand_id": {
                    "type": "string",
                    "description": "Optional source Browser Hand ID to bridge live session cookies from",
                },
                "vars": {
                    "type": "object",
                    "additionalProperties": {"type": "string"},
                    "description": "Runtime template variables injected into the pipeline or SAHASRA_VARS_JSON",
                },
                "timeout_ms": {
                    "type": "integer",
                    "minimum": 1,
                    "description": "Optional execution timeout in milliseconds",
                },
                "materialize_browser_on_handoff": {
                    "type": "boolean",
                    "default": True,
                    "description": "Materialize Full Chromium on handoff_payment / halt_verification",
                },
                "notify_desktop": {
                    "type": "boolean",
                    "default": True,
                    "description": "Emit an OS desktop notification on human handoff",
                },
            },
        },
    },
    {
        "name": "sahasra_script_record",
        "description": (
            "Control the Zero-Browser Script Recorder on a running Browser Hand "
            "(`start`, `status`, or `stop`) to capture HTTP API exchanges, auto-wire "
            "extracted variables, bridge session cookies to the Enclave Vault, and "
            "synthesize a reusable zero-browser ProtocolPipeline."
        ),
        "inputSchema": {
            "type": "object",
            "properties": {
                "hand_id": {
                    "type": "string",
                    "description": "Target Browser Hand ID to record from",
                },
                "action": {
                    "type": "string",
                    "enum": ["start", "status", "stop"],
                    "description": "Recorder action (`start`, `status`, or `stop`)",
                },
                "include_hosts": {
                    "type": "array",
                    "items": {"type": "string"},
                    "description": "Optional host allowlist filter when action=start",
                },
                "ignore_static_assets": {
                    "type": "boolean",
                    "default": True,
                    "description": "Filter static assets (CSS/JS/images/fonts) when action=start",
                },
                "max_entries": {
                    "type": "integer",
                    "minimum": 1,
                    "default": 200,
                    "description": "Maximum HTTP exchanges buffered when action=start",
                },
                "script_name": {
                    "type": "string",
                    "description": "Optional synthesized script name when action=stop",
                },
                "description": {
                    "type": "string",
                    "description": "Optional synthesized script description when action=stop",
                },
                "save_script": {
                    "type": "boolean",
                    "default": False,
                    "description": "Persist the synthesized script into `/v1/scripts` when action=stop",
                },
                "save_cookies_to_vault": {
                    "type": "boolean",
                    "default": True,
                    "description": "Bridge captured browser cookies into the Enclave Vault when action=stop",
                },
                "vault_session_key": {
                    "type": "string",
                    "description": "Optional Vault key name for bridged session cookies when action=stop",
                },
                "min_status": {
                    "type": "integer",
                    "minimum": 100,
                    "maximum": 599,
                    "default": 200,
                    "description": "Minimum HTTP status code included in synthesis when action=stop",
                },
                "max_status": {
                    "type": "integer",
                    "minimum": 100,
                    "maximum": 599,
                    "default": 399,
                    "description": "Maximum HTTP status code included in synthesis when action=stop",
                },
            },
            "required": ["hand_id", "action"],
        },
    },
    {
        "name": "hand_inspect",
        "description": (
            "Read-only DevTools inspection of a Hand (`console`, `network`, "
            "`screenshot`, `pdf`, `dialog`, `tabs`, `downloads`, or `operation`)."
        ),
        "inputSchema": {
            "type": "object",
            "properties": {
                "hand_id": {
                    "type": "string",
                    "description": "Target Hand ID or name",
                },
                "kind": {
                    "type": "string",
                    "enum": [
                        "console", "network", "screenshot", "pdf", "dialog", "tabs", "downloads", "operation",
                    ],
                    "description": "Inspection kind",
                },
                "operation_id": {"type": "string", "pattern": "^[A-Za-z0-9_-]{1,96}$"},
                "level": {
                    "type": "string",
                    "description": "Optional console log level filter (`log`, `info`, `warn`, `error`, `debug`)",
                },
                "status_min": {
                    "type": "integer",
                    "minimum": 100,
                    "maximum": 599,
                    "description": "Minimum HTTP status code filter for `network` logs",
                },
                "url_contains": {
                    "type": "string",
                    "description": "Substring filter on request URL for `network` logs",
                },
                "failed_only": {
                    "type": "boolean",
                    "description": "Only return failed network requests when kind=network",
                },
                "limit": {
                    "type": "integer",
                    "minimum": 1,
                    "description": "Maximum number of console/network entries to return",
                },
                "request_id": {
                    "type": "string",
                    "minLength": 1,
                    "maxLength": 128,
                    "description": "Inspect this retained request on the current Hand target",
                },
                "include_body": {
                    "type": "boolean",
                    "description": "With request_id, include a bounded text response body when available",
                },
                "full_page": {
                    "type": "boolean",
                    "description": "Capture full scrollable page when kind=screenshot",
                },
                "format": {
                    "type": "string",
                    "enum": ["png", "jpeg"],
                    "description": "Image encoding format when kind=screenshot",
                },
                "quality": {
                    "type": "integer",
                    "minimum": 1,
                    "maximum": 100,
                    "description": "JPEG quality (1..100) when kind=screenshot and format=jpeg",
                },
                "selector": {
                    "type": "string",
                    "description": "Optional CSS selector to clip screenshot to",
                },
                "landscape": {
                    "type": "boolean",
                    "description": "Export landscape orientation when kind=pdf",
                },
                "print_background": {
                    "type": "boolean",
                    "description": "Include CSS backgrounds when kind=pdf",
                },
                "scale": {
                    "type": "number",
                    "minimum": 0.1,
                    "maximum": 2.0,
                    "description": "PDF rendering scale factor (0.1..2.0) when kind=pdf",
                },
                "page_ranges": {
                    "type": "string",
                    "description": "Optional page range selector (e.g. `1-3, 5`) when kind=pdf",
                },
                "prefer_css_page_size": {
                    "type": "boolean",
                    "description": "Honor CSS `@page` size declarations when kind=pdf",
                },
            },
            "required": ["hand_id", "kind"],
        },
    },
)

_ALL_TOOL_DESCRIPTORS: tuple[dict[str, Any], ...] = (
    _CANONICAL_TOOL_DESCRIPTORS + _EXTENDED_TOOL_DESCRIPTORS
)

_TOOL_CATALOG_BY_NAME: dict[str, dict[str, Any]] = {
    tool["name"]: tool for tool in _ALL_TOOL_DESCRIPTORS
}


def _select_descriptors(
    *,
    read_only: bool = False,
    include_extended: bool = False,
) -> list[dict[str, Any]]:
    source = _ALL_TOOL_DESCRIPTORS if include_extended else _CANONICAL_TOOL_DESCRIPTORS
    if read_only:
        return [
            copy.deepcopy(tool)
            for tool in source
            if tool["name"] in _ALL_READ_ONLY_SET
        ]
    return [copy.deepcopy(tool) for tool in source]


def get_mcp_tool_descriptors(
    *,
    read_only: bool = False,
    include_extended: bool = False,
) -> list[dict[str, Any]]:
    """Return deep-copied MCP tool descriptors (`name`, `description`, `inputSchema`)."""
    return _select_descriptors(read_only=read_only, include_extended=include_extended)


def get_openai_tool_schemas(
    *,
    read_only: bool = False,
    include_extended: bool = False,
) -> list[dict[str, Any]]:
    """Return OpenAI / LangGraph / AutoGen / CrewAI function-calling tool schemas."""
    descriptors = _select_descriptors(
        read_only=read_only,
        include_extended=include_extended,
    )
    return [
        {
            "type": "function",
            "function": {
                "name": tool["name"],
                "description": tool["description"],
                "parameters": tool["inputSchema"],
            },
        }
        for tool in descriptors
    ]


def get_anthropic_tool_schemas(
    *,
    read_only: bool = False,
    include_extended: bool = False,
) -> list[dict[str, Any]]:
    """Return Anthropic Messages API tool schemas (`name`, `description`, `input_schema`)."""
    descriptors = _select_descriptors(
        read_only=read_only,
        include_extended=include_extended,
    )
    return [
        {
            "name": tool["name"],
            "description": tool["description"],
            "input_schema": tool["inputSchema"],
        }
        for tool in descriptors
    ]


def _invalid_config(message: str, *, hint: Optional[str] = None) -> SahasraApiError:
    return SahasraApiError("INVALID_CONFIG", message, http_status=400, hint=hint)


def _parse_arguments(
    name: str,
    arguments: Union[Mapping[str, Any], str, None],
) -> dict[str, Any]:
    if arguments is None:
        return {}
    if isinstance(arguments, str):
        try:
            parsed = json.loads(arguments)
        except json.JSONDecodeError as exc:
            raise _invalid_config(
                f"Tool '{name}' arguments must be valid JSON: {exc.msg}"
            ) from exc
        if not isinstance(parsed, Mapping):
            raise _invalid_config(
                f"Tool '{name}' arguments JSON must decode to an object"
            )
        return dict(parsed)
    if isinstance(arguments, Mapping):
        return dict(arguments)
    raise _invalid_config(
        f"Tool '{name}' arguments must be a mapping, JSON string, or None"
    )


def _validate_tool_call(
    name: str,
    arguments: Union[Mapping[str, Any], str, None],
    *,
    read_only: bool = False,
) -> dict[str, Any]:
    if not isinstance(name, str) or name not in _TOOL_CATALOG_BY_NAME:
        raise _invalid_config(
            f"Unknown Sahasra tool: {name!r}",
            hint="Call get_mcp_tool_descriptors() to inspect available tool names.",
        )
    if read_only and name not in _ALL_READ_ONLY_SET:
        allowed_ro = ", ".join(ALL_READ_ONLY_TOOL_NAMES)
        raise SahasraApiError(
            "POLICY_DENIED",
            f"Tool '{name}' is not permitted when read_only=True",
            http_status=403,
            hint=(
                f"Use a read-only tool ({allowed_ro}) or disable read_only mode."
            ),
        )
    args = _parse_arguments(name, arguments)
    guards = args.keys() & _EXECUTION_FIELDS.keys()
    if guards:
        if any(args[key] is None for key in guards):
            raise _invalid_config("Execution parameters cannot be null")
        if name == "hand_inspect" and guards == {"operation_id"} and args.get("kind") == "operation":
            return args
        if name not in ("hand_act", "hand_batch"):
            raise _invalid_config("Execution parameters require hand_act or hand_batch")
        if name == "hand_act" and args.get("action") in ("tab", "dialog", "download_enable", "download_cancel"):
            raise _invalid_config("This action does not support execution guards")
    return args


def _require_str(
    args: Mapping[str, Any],
    key: str,
    *,
    allow_empty: bool = False,
) -> str:
    value = args.get(key)
    if not isinstance(value, str):
        raise _invalid_config(f"Missing or invalid required string argument `{key}`")
    if not allow_empty and not value.strip():
        raise _invalid_config(f"Required string argument `{key}` must not be empty")
    return value


def _require_hand_id(args: Mapping[str, Any]) -> str:
    raw = _require_str(args, "hand_id")
    hand_id = raw.strip()
    if (
        hand_id == "."
        or any(part in hand_id for part in ("..", "/", "\\"))
        or any(category(ch) == "Cc" for ch in raw)
    ):
        raise _invalid_config("`hand_id` must be a single Hand ID or name")
    return hand_id


def _require_browser_ref(args: Mapping[str, Any], *, trim: bool = False) -> str:
    raw = _require_str(args, "ref")
    ref = raw.strip() if trim else raw
    if any(ch.isspace() or category(ch) == "Cc" for ch in ref):
        raise _invalid_config("`ref` must be an opaque ID from `hand_inspect`")
    return ref


def _reject_unexpected_args(
    args: Mapping[str, Any], allowed: tuple[str, ...], operation: str
) -> None:
    for field, value in args.items():
        if value is not None and field not in allowed:
            raise _invalid_config(f"{operation} does not accept `{field}`")


def _require_one_of_str(
    args: Mapping[str, Any],
    keys: tuple[str, ...],
    *,
    allow_empty: bool = False,
) -> str:
    for key in keys:
        if key in args and args[key] is not None:
            value = args[key]
            if not isinstance(value, str):
                raise _invalid_config(f"Argument `{key}` must be a string")
            if not allow_empty and not value.strip():
                raise _invalid_config(f"Argument `{key}` must not be empty")
            return value
    joined = " or ".join(f"`{k}`" for k in keys)
    raise _invalid_config(f"Missing required string argument {joined}")


def _opt_str(
    args: Mapping[str, Any],
    key: str,
    *,
    allow_empty: bool = False,
) -> Optional[str]:
    if key not in args or args[key] is None:
        return None
    value = args[key]
    if not isinstance(value, str):
        raise _invalid_config(f"Argument `{key}` must be a string")
    if not allow_empty and not value.strip():
        return None
    return value


def _opt_bool(
    args: Mapping[str, Any],
    key: str,
    *,
    default: Optional[bool] = None,
) -> Optional[bool]:
    if key not in args or args[key] is None:
        return default
    value = args[key]
    if not isinstance(value, bool):
        raise _invalid_config(f"Argument `{key}` must be a boolean")
    return value


def _opt_int(
    args: Mapping[str, Any],
    key: str,
    *,
    default: Optional[int] = None,
    minimum: Optional[int] = None,
    maximum: Optional[int] = None,
) -> Optional[int]:
    if key not in args or args[key] is None:
        return default
    value = args[key]
    if isinstance(value, bool) or not isinstance(value, int):
        raise _invalid_config(f"Argument `{key}` must be an integer")
    if minimum is not None and value < minimum:
        raise _invalid_config(f"Argument `{key}` must be >= {minimum}")
    if maximum is not None and value > maximum:
        raise _invalid_config(f"Argument `{key}` must be <= {maximum}")
    return value


def _require_finite_number(
    args: Mapping[str, Any],
    key: str,
    *,
    minimum: Optional[float] = None,
) -> float:
    if key not in args or args[key] is None:
        raise _invalid_config(f"Missing required numeric argument `{key}`")
    value = args[key]
    if isinstance(value, bool) or not isinstance(value, (int, float)):
        raise _invalid_config(f"Argument `{key}` must be a finite number")
    numeric = float(value)
    if not math.isfinite(numeric):
        raise _invalid_config(f"Argument `{key}` must be finite")
    if minimum is not None and numeric < minimum:
        raise _invalid_config(f"Argument `{key}` must be >= {minimum}")
    return numeric


def _opt_finite_number(args: Mapping[str, Any], key: str) -> Optional[float]:
    if key not in args or args[key] is None:
        return None
    value = args[key]
    if isinstance(value, bool) or not isinstance(value, (int, float)):
        raise _invalid_config(f"Argument `{key}` must be a finite number")
    numeric = float(value)
    if not math.isfinite(numeric):
        raise _invalid_config(f"Argument `{key}` must be finite")
    return numeric


# Validate before translating. Otherwise a newer option can silently disappear
# and an older daemon could perform a different action from the one requested.
_STEP_FIELDS = {
    "navigate": ("url",), "goto": ("url",),
    "click": ("ref", "handle", "button", "modifiers"),
    "pointer_click": ("ref", "handle", "button", "modifiers"),
    "drag": ("ref", "handle", "target_ref", "target_handle", "value"),
    "type": ("ref", "handle", "text", "value", "submit"),
    "fill": ("ref", "handle", "text", "value", "submit", "normalization"),
    "fill_digits": ("ref", "handle", "text", "value"),
    "wait_for_value": ("ref", "handle", "text", "value", "timeout_ms", "stable_ms"),
    "key": ("key",), "press": ("key",),
    "wait": ("ms", "timeout_ms"), "wait_ms": ("ms", "timeout_ms"),
    "eval": ("expression",), "select": ("ref", "handle", "value"),
    "scroll": ("ref", "handle", "delta_x", "delta_y"),
    "upload": ("ref", "handle", "files", "file", "path"),
    **{k: ("ref", "handle") for k in ("clear", "check", "uncheck", "focus", "double_click", "hover")},
    **{k: ("text", "absent", "timeout_ms") for k in ("wait_for_text", "wait_text", "wait-text")},
    **{k: ("pattern", "url", "timeout_ms") for k in ("wait_for_url", "wait_url", "wait-url")},
    **{k: ("selector", "state", "timeout_ms") for k in ("wait_for_selector", "wait_selector", "wait-selector")},
}


def normalize_action_step(step: Mapping[str, Any]) -> dict[str, Any]:
    """Normalize an MCP/agent shorthand action or native ``ActKind`` into wire ``ActKind``."""
    if not isinstance(step, Mapping):
        raise _invalid_config("Each action step must be a JSON object")

    raw_verb = step.get("kind") if step.get("kind") is not None else step.get("action")
    if not isinstance(raw_verb, str) or not raw_verb.strip():
        raise _invalid_config(
            "Action step requires a non-empty string `action` or `kind`"
        )
    verb = raw_verb.strip().lower()
    if step.get("kind") is not None and step.get("action") is not None:
        raise _invalid_config("Use only one of `action` or `kind`")
    for group in (
        ("ref", "handle"), ("value", "text", "target_ref", "target_handle"),
        ("url", "pattern"), ("file", "files", "path"), ("ms", "timeout_ms"),
        ("dx", "delta_x"), ("dy", "delta_y"),
    ):
        if sum(step.get(key) is not None for key in group) > 1:
            raise _invalid_config(f"Use only one argument from {group}")
    if step.get("kind") is not None and (
        (verb == "click" and ("button" in step or "modifiers" in step)) or "normalization" in step
    ):
        raise _invalid_config("Use pointer_click and fill_digits on the REST wire")
    if verb.startswith("wait") and verb not in ("wait", "wait_ms"):
        aliases = (("ms", "timeout_ms"),)
    elif verb == "scroll":
        aliases = (("dx", "delta_x"), ("dy", "delta_y"))
    elif verb == "select":
        aliases = (("text", "value"),)
    else:
        aliases = ()
    for key, wire in aliases:
        if key in step:
            step = dict(step)
            value = step.pop(key)
            if value is not None:
                step[wire] = value
    if verb in _STEP_FIELDS:
        unknown = set(step) - {"kind", "action", *_STEP_FIELDS[verb]}
        if unknown:
            raise _invalid_config(f"Action `{verb}` does not accept `{next(iter(unknown))}`")
    if verb in ("click", "pointer_click"):
        handle = _require_one_of_str(step, ("ref", "handle"))
        if verb == "click" and "button" not in step and "modifiers" not in step:
            return {"kind": "click", "handle": handle}
        if "modifiers" in step and not isinstance(step["modifiers"], list):
            raise _invalid_config("modifiers must be an array")
        try:
            return act_pointer_click(handle, button=step.get("button", "left"), modifiers=step.get("modifiers"))
        except ValueError as exc:
            raise _invalid_config(str(exc)) from exc
    if verb == "wait_for_value":
        try:
            return act_wait_for_value(
                _require_one_of_str(step, ("ref", "handle")),
                _require_one_of_str(step, ("text", "value"), allow_empty=True),
                stable_ms=_opt_int(step, "stable_ms", minimum=0),
                timeout_ms=_opt_int(step, "timeout_ms", minimum=50, maximum=30000),
            )
        except ValueError as exc:
            raise _invalid_config(str(exc)) from exc

    if verb in ("navigate", "goto"):
        return {
            "kind": "navigate",
            "url": _require_str(step, "url"),
        }
    if verb in ("clear", "check", "uncheck", "focus", "double_click"):
        return {
            "kind": verb,
            "handle": _require_one_of_str(step, ("ref", "handle")),
        }
    if verb == "drag":
        destination_keys = ("target_handle",) if step.get("kind") is not None else ("value", "target_ref")
        return {
            "kind": "drag",
            "handle": _require_one_of_str(step, ("ref", "handle")),
            "target_handle": _require_one_of_str(step, destination_keys),
        }
    if verb in ("type", "fill", "fill_digits"):
        handle = _require_one_of_str(step, ("ref", "handle"))
        text = _require_one_of_str(step, ("text", "value"), allow_empty=True)
        submit = _opt_bool(step, "submit", default=False)
        if verb in ("fill", "fill_digits"):
            if submit:
                raise _invalid_config("`submit` is available on `type` only")
            normalization = "digits" if verb == "fill_digits" else step.get("normalization", "exact")
            try:
                return act_fill(handle, text, normalization=normalization)
            except ValueError as exc:
                raise _invalid_config(str(exc)) from exc
        return {
            "kind": "type",
            "handle": handle,
            "text": text,
            "submit": bool(submit),
        }
    if verb in ("key", "press"):
        key = _require_str(step, "key", allow_empty=True)
        if key == "":
            raise _invalid_config("Action `key`/`press` requires a non-empty `key`")
        return {
            "kind": "key",
            "key": key,
        }
    if verb in ("wait", "wait_ms"):
        if "ms" in step and step["ms"] is not None:
            ms = _opt_int(step, "ms", minimum=0)
        elif "timeout_ms" in step and step["timeout_ms"] is not None:
            ms = _opt_int(step, "timeout_ms", minimum=0)
        else:
            ms = 500
        return {
            "kind": "wait_ms",
            "ms": int(ms) if ms is not None else 500,
        }
    if verb == "eval":
        return {
            "kind": "eval",
            "expression": _require_str(step, "expression"),
        }
    if verb == "hover":
        return {
            "kind": "hover",
            "handle": _require_one_of_str(step, ("ref", "handle")),
        }
    if verb == "select":
        return {
            "kind": "select",
            "handle": _require_one_of_str(step, ("ref", "handle")),
            "value": _require_str(step, "value", allow_empty=True),
        }
    if verb == "scroll":
        out: dict[str, Any] = {"kind": "scroll"}
        handle = _opt_str(step, "handle") or _opt_str(step, "ref")
        if handle is not None:
            out["handle"] = handle
        delta_x = _opt_int(step, "delta_x")
        if delta_x is not None:
            out["delta_x"] = delta_x
        delta_y = _opt_int(step, "delta_y")
        if delta_y is not None:
            out["delta_y"] = delta_y
        return out
    if verb == "upload":
        handle = _require_one_of_str(step, ("ref", "handle"))
        raw_files = step.get("files")
        file_list: list[str]
        if isinstance(raw_files, str):
            if not raw_files.strip():
                raise _invalid_config("`upload` `files` must not be empty")
            file_list = [raw_files]
        elif isinstance(raw_files, Sequence) and not isinstance(raw_files, (bytes, bytearray)):
            file_list = []
            for item in raw_files:
                if not isinstance(item, str) or not item.strip():
                    raise _invalid_config("`upload` `files` entries must be non-empty strings")
                file_list.append(item)
            if not file_list:
                raise _invalid_config("`upload` `files` must contain at least one file path")
        elif raw_files is None:
            single = _opt_str(step, "file") or _opt_str(step, "path")
            if not single:
                raise _invalid_config(
                    "`upload` requires non-empty `files` array or `file`/`path` string"
                )
            file_list = [single]
        else:
            raise _invalid_config("`upload` `files` must be a list of file path strings")
        return {"kind": "upload", "handle": handle, "files": file_list}
    if verb in ("wait_for_text", "wait_text", "wait-text"):
        out = {
            "kind": "wait_for_text",
            "text": _require_str(step, "text"),
        }
        absent = _opt_bool(step, "absent")
        if absent is not None:
            out["absent"] = absent
        timeout_ms = _opt_int(step, "timeout_ms", minimum=0)
        if timeout_ms is not None:
            out["timeout_ms"] = timeout_ms
        return out
    if verb in ("wait_for_url", "wait_url", "wait-url"):
        out = {
            "kind": "wait_for_url",
            "pattern": _require_one_of_str(step, ("pattern", "url")).strip(),
        }
        timeout_ms = _opt_int(step, "timeout_ms", minimum=0)
        if timeout_ms is not None:
            out["timeout_ms"] = timeout_ms
        return out
    if verb in ("wait_for_selector", "wait_selector", "wait-selector"):
        out = {
            "kind": "wait_for_selector",
            "selector": _require_str(step, "selector"),
        }
        if "state" in step:
            state = _require_str(step, "state")
            if state not in _SELECTOR_STATES:
                raise _invalid_config("selector state must be attached, detached, visible or hidden")
            out["state"] = state
        timeout_ms = _opt_int(step, "timeout_ms", minimum=0)
        if timeout_ms is not None:
            out["timeout_ms"] = timeout_ms
        return out
    raise _invalid_config(
        f"Unsupported action `{raw_verb}`; expected click, double_click, type, fill, "
        "clear, check, uncheck, focus, key, "
        "press, wait, wait_ms, eval, navigate, hover, select, scroll, upload, "
        "wait_for_text, wait_for_url, wait_for_selector, or wait_for_value"
    )


def _normalize_swarm_tasks(raw_tasks: Any) -> list[dict[str, Any]]:
    if not isinstance(raw_tasks, list) or len(raw_tasks) == 0:
        raise _invalid_config("`swarm_run` requires a non-empty `tasks` array")
    normalized: list[dict[str, Any]] = []
    for index, item in enumerate(raw_tasks):
        if not isinstance(item, Mapping):
            raise _invalid_config(f"Swarm task at index {index} must be an object")
        if item.keys() & _EXECUTION_FIELDS.keys():
            raise _invalid_config("Swarm tasks do not support single-Hand execution parameters")
        task_id = _opt_str(item, "id") or f"t{index + 1}"
        url = _require_str(item, "url")
        task: dict[str, Any] = {
            "id": task_id,
            "url": url,
        }
        name = _opt_str(item, "name")
        if name is not None:
            task["name"] = name
        enclave = _opt_str(item, "enclave")
        if enclave is not None:
            task["enclave"] = enclave
        timeout_secs = _opt_int(item, "timeout_secs", minimum=1)
        if timeout_secs is not None:
            task["timeout_secs"] = timeout_secs
        raw_actions = (
            item.get("actions") if "actions" in item else item.get("steps")
        )
        if raw_actions is not None:
            if not isinstance(raw_actions, list):
                raise _invalid_config(
                    f"Swarm task '{task_id}' `actions` must be an array"
                )
            task["actions"] = [normalize_action_step(step) for step in raw_actions]
        normalized.append(task)
    return normalized


def _normalize_dag_nodes(raw_nodes: Any) -> list[dict[str, Any]]:
    if not isinstance(raw_nodes, list) or len(raw_nodes) == 0:
        raise _invalid_config("`dag_run` requires a non-empty `nodes` array")
    normalized: list[dict[str, Any]] = []
    for index, item in enumerate(raw_nodes):
        if not isinstance(item, Mapping):
            raise _invalid_config(f"DAG node at index {index} must be an object")
        if item.keys() & _EXECUTION_FIELDS.keys():
            raise _invalid_config("DAG nodes do not support single-Hand execution parameters")
        node = copy.deepcopy(dict(item))
        if "actions" in node and node["actions"] is not None:
            if not isinstance(node["actions"], list):
                raise _invalid_config(
                    f"DAG node at index {index} `actions` must be an array"
                )
            node["actions"] = [
                normalize_action_step(step) for step in node["actions"]
            ]
        normalized.append(node)
    return normalized


def _normalize_human_input(args: Mapping[str, Any]) -> dict[str, Any]:
    source: Mapping[str, Any]
    nested = args.get("payload")
    if isinstance(nested, Mapping):
        source = nested
    else:
        source = args

    kind = _require_str(source, "kind").strip().lower()
    if kind == "pointer":
        event = _require_str(source, "event").strip().lower()
        if event not in ("move", "down", "up", "wheel"):
            raise _invalid_config(
                f"Unsupported pointer event `{event}`; expected move, down, up, or wheel"
            )
        payload: dict[str, Any] = {
            "kind": "pointer",
            "event": event,
            "x": _require_finite_number(source, "x", minimum=0.0),
            "y": _require_finite_number(source, "y", minimum=0.0),
        }
        button = _opt_str(source, "button")
        if button is not None:
            payload["button"] = button
        click_count = _opt_int(source, "click_count", minimum=0, maximum=10)
        if click_count is not None:
            payload["click_count"] = click_count
        delta_x = _opt_finite_number(source, "delta_x")
        if delta_x is not None:
            payload["delta_x"] = delta_x
        delta_y = _opt_finite_number(source, "delta_y")
        if delta_y is not None:
            payload["delta_y"] = delta_y
        return payload

    if kind == "key":
        event = _require_str(source, "event").strip().lower()
        if event not in ("down", "up", "char"):
            raise _invalid_config(
                f"Unsupported key event `{event}`; expected down, up, or char"
            )
        key = _require_str(source, "key", allow_empty=True)
        if key == "":
            raise _invalid_config("Key input `key` must not be empty")
        payload = {
            "kind": "key",
            "event": event,
            "key": key,
        }
        code = _opt_str(source, "code")
        if code is not None:
            payload["code"] = code
        text = _opt_str(source, "text", allow_empty=True)
        if text is not None:
            payload["text"] = text
        modifiers = _opt_int(source, "modifiers", minimum=0, maximum=15)
        if modifiers is not None:
            payload["modifiers"] = modifiers
        return payload

    raise _invalid_config(
        f"Unsupported input kind `{kind}`; expected `pointer` or `key`"
    )


def _serialize_value(value: Any) -> Any:
    if value is None or isinstance(value, (bool, int, float, str)):
        return value
    to_dict = getattr(value, "to_dict", None)
    if callable(to_dict):
        return _serialize_value(to_dict())
    if dataclasses.is_dataclass(value) and not isinstance(value, type):
        return _serialize_value(dataclasses.asdict(value))
    if isinstance(value, Mapping):
        return {str(k): _serialize_value(v) for k, v in value.items()}
    if isinstance(value, (list, tuple)):
        return [_serialize_value(item) for item in value]
    return value


def _extract_hand_create_params(args: Mapping[str, Any]) -> dict[str, Any]:
    name = _require_str(args, "name")
    enclave = _opt_str(args, "enclave") or "default"
    engine_mode = (
        _opt_str(args, "engine_mode")
        or _opt_str(args, "engine")
        or "full"
    ).strip().lower()
    if engine_mode not in ("full", "eco"):
        raise _invalid_config(
            f"Invalid engine mode `{engine_mode}`; expected `full` or `eco`"
        )
    interaction_mode = (
        _opt_str(args, "interaction_mode")
        or _opt_str(args, "interaction")
        or "headless"
    ).strip().lower()
    if interaction_mode not in ("headless", "observe", "takeover"):
        raise _invalid_config(
            f"Invalid interaction mode `{interaction_mode}`; expected `headless` or `observe`"
        )
    params = {
        "name": name,
        "enclave": enclave,
        "engine_mode": engine_mode,
        "interaction_mode": interaction_mode,
        "url": _opt_str(args, "url"),
    }
    if driver := _opt_str(args, "driver"):
        driver = driver.strip()
        if driver not in get_args(BrowserEngine):
            supported = ", ".join(get_args(BrowserEngine))
            raise _invalid_config(f"Invalid `driver`; expected one of {supported}")
        params["engine"] = driver
    return params


def _extract_hand_list_params(args: Mapping[str, Any]) -> dict[str, Any]:
    state = _opt_str(args, "state_filter") or _opt_str(args, "state")
    enclave = _opt_str(args, "enclave")
    include_hibernated = _opt_bool(args, "include_hibernated")
    return {
        "state": state,
        "enclave": enclave,
        "include_hibernated": include_hibernated,
    }


_HistoryAction = Literal["back", "forward", "reload"]


def _native_history_action(args: Mapping[str, Any]) -> Optional[_HistoryAction]:
    action = args.get("action")
    kind = args.get("kind")
    verbs = get_args(_HistoryAction)
    verb = action if action in verbs else kind
    if verb not in verbs:
        return None
    if action is not None and kind is not None and action != kind:
        raise _invalid_config("`action` and `kind` must agree for a history action")
    _reject_unexpected_args(
        args,
        (
            "action", "kind", "hand_id", "return_snapshot", "return_diff",
            "include_text", "include_iframes", "expected_rev",
        ),
        f"History action `{verb}`",
    )
    return verb


def _history_act_response(response: NavigateResponse) -> ActResponse:
    return ActResponse(
        hand_id=response.hand_id,
        applied=1,
        url=response.url,
        snapshot_rev=response.snapshot_rev,
    )


def _extract_hand_navigate_params(args: Mapping[str, Any]) -> dict[str, Any]:
    hand_id = _require_hand_id(args)
    _reject_unexpected_args(
        args, ("hand_id", "action", "url", "return_snapshot", "include_text", "include_iframes"),
        "hand_navigate",
    )
    action = (_opt_str(args, "action") or "goto").strip().lower()
    if action not in ("goto", "back", "forward", "reload"):
        raise _invalid_config(
            f"Invalid navigate action `{action}`; expected goto, back, forward, or reload"
        )
    if action == "goto":
        url = _require_str(args, "url")
    else:
        _native_history_action(dict(args, action=action))
        url = None
    return_snapshot = bool(_opt_bool(args, "return_snapshot", default=False))
    return {
        "hand_id": hand_id,
        "action": action,
        "url": url,
        "return_snapshot": return_snapshot,
        "include_text": _opt_bool(args, "include_text"),
        "include_iframes": _opt_bool(args, "include_iframes"),
    }


def _extract_hand_snapshot_params(args: Mapping[str, Any]) -> dict[str, Any]:
    hand_id = _require_str(args, "hand_id")
    mode = (_opt_str(args, "mode") or "full").strip().lower()
    if mode not in ("full", "diff"):
        raise _invalid_config(
            f"Invalid snapshot mode `{mode}`; expected `full` or `diff`"
        )
    since_rev = _opt_int(args, "since_rev", minimum=0)
    max_nodes = _opt_int(args, "max_nodes", minimum=1)
    include_text = _opt_bool(args, "include_text")
    selector = _opt_str(args, "selector")
    include_iframes = _opt_bool(args, "include_iframes")
    return {
        "hand_id": hand_id,
        "mode": mode,
        "since_rev": since_rev,
        "max_nodes": max_nodes,
        "include_text": include_text,
        "selector": selector,
        "include_iframes": include_iframes,
    }


def _hand_act_download(args: Mapping[str, Any]) -> Optional[dict[str, str]]:
    action = args.get("action")
    if action == "download_enable":
        _reject_unexpected_args(args, ("hand_id", "action", "url"), "Enable download")
        return {"action": "enable", "url": _require_str(args, "url")}
    if action == "download_cancel":
        _reject_unexpected_args(args, ("hand_id", "action", "ref"), "Cancel download")
        return {"action": "cancel", "download_id": _require_str(args, "ref")}
    return None


def _tab_request(args: Mapping[str, Any]) -> TabRequest:
    value = _require_str(args, "value").strip()
    if value == "open":
        _reject_unexpected_args(args, ("hand_id", "action", "value", "url"), "Tab open")
        url = _opt_str(args, "url")
        return {"action": "open", "url": url.strip()} if url else {"action": "open"}
    if value == "select" or value == "close":
        _reject_unexpected_args(args, ("hand_id", "action", "value", "ref"), f"Tab {value}")
        return {"action": value, "tab_id": _require_browser_ref(args, trim=True)}
    raise _invalid_config("Tab `value` must be `select`, `open`, or `close`")


def _dialog_decision(
    args: Mapping[str, Any],
) -> tuple[str, BrowserDialogAction, Optional[str]]:
    _reject_unexpected_args(
        args, ("hand_id", "action", "value", "ref", "text"), "Dialog action"
    )
    value = _require_str(args, "value").strip()
    if value != "accept" and value != "dismiss":
        raise _invalid_config("Dialog `value` must be `accept` or `dismiss`")
    dialog_id = _require_browser_ref(args)
    text = _opt_str(args, "text", allow_empty=True)
    if value == "dismiss" and text is not None:
        raise _invalid_config("Dialog `text` is only valid when accepting a prompt")
    return dialog_id, value, text


def _guarded_execution(args: Mapping[str, Any], steps: list[dict[str, Any]]) -> Optional[dict[str, Any]]:
    guarded = bool(args.keys() & _EXECUTION_FIELDS.keys())
    if not guarded and (not steps or not args.get("return_diff")):
        return None
    if not steps:
        raise _invalid_config("History actions cannot execute with guards")
    options = {key: args[key] for key in _CALL_FIELDS if args.get(key) is not None}
    if options.get("return_diff"):
        # Preserve the Python tool's full snapshot-shaped diff from a single Hand lock.
        options["return_snapshot"] = True
    return ExecuteRequest.from_dict({"actions": steps, **options}).to_dict()


def _execution_result(name: str, response: ExecuteResponse) -> dict[str, Any]:
    result = response.to_dict()
    if "snapshot" in result:
        result["diff"] = result.pop("snapshot")
    return {"tool": name, "result": result}


def _extract_hand_act_params(args: Mapping[str, Any]) -> dict[str, Any]:
    history = _native_history_action(args)
    return_diff = bool(_opt_bool(args, "return_diff", default=False))
    expected_rev = _opt_int(args, "expected_rev", minimum=0)
    step_args = {k: v for k, v in args.items() if k not in (*_CALL_FIELDS, "hand_id")}
    step = normalize_action_step(step_args) if history is None else None
    return {
        "step": step,
        "execute": _guarded_execution(args, [step] if step is not None else []),
        "history": history,
        "return_diff": return_diff,
        "expected_rev": expected_rev,
        "include_text": _opt_bool(args, "include_text"),
        "include_iframes": _opt_bool(args, "include_iframes"),
    }


def _extract_hand_batch_params(args: Mapping[str, Any]) -> dict[str, Any]:
    hand_id = _require_hand_id(args)
    _reject_unexpected_args(args, ("steps", "actions", "hand_id", *_CALL_FIELDS), "hand_batch")
    if args.get("steps") is not None and args.get("actions") is not None:
        raise _invalid_config("Specify only one of steps or actions")
    raw_steps = args.get("steps") if args.get("steps") is not None else args.get("actions")
    if not isinstance(raw_steps, list) or len(raw_steps) == 0:
        raise _invalid_config(
            "`hand_batch` requires a non-empty `steps` or `actions` array"
        )
    steps = []
    history = None
    for step in raw_steps:
        if isinstance(step, Mapping) and set(step).intersection(("hand_id", *_CALL_FIELDS)):
            raise _invalid_config("Hand IDs and execution options belong on the enclosing batch")
        history = _native_history_action(step) if isinstance(step, Mapping) else None
        if history is None:
            steps.append(normalize_action_step(step))
        elif len(raw_steps) != 1:
            raise _invalid_config("A history action must be the only batch step")
    return_diff = bool(_opt_bool(args, "return_diff", default=False))
    expected_rev = _opt_int(args, "expected_rev", minimum=0)
    return {
        "hand_id": hand_id,
        "steps": steps,
        "execute": _guarded_execution(args, steps),
        "history": history,
        "return_diff": return_diff,
        "expected_rev": expected_rev,
        "include_text": _opt_bool(args, "include_text"),
        "include_iframes": _opt_bool(args, "include_iframes"),
    }


def _extract_swarm_run_params(args: Mapping[str, Any]) -> dict[str, Any]:
    tasks = _normalize_swarm_tasks(args.get("tasks"))
    concurrency = _opt_int(args, "concurrency", default=4, minimum=1)
    enclave = _opt_str(args, "enclave") or "default"
    return {
        "tasks": tasks,
        "concurrency": int(concurrency) if concurrency is not None else 4,
        "enclave": enclave,
    }


def _extract_hand_close_params(args: Mapping[str, Any]) -> dict[str, Any]:
    hand_id = _require_str(args, "hand_id")
    mode = (_opt_str(args, "mode") or "close").strip().lower()
    if mode not in ("close", "hibernate"):
        raise _invalid_config(
            f"Invalid `hand_close` mode `{mode}`; expected `close` or `hibernate`"
        )
    reason = _opt_str(args, "reason")
    return {"hand_id": hand_id, "mode": mode, "reason": reason}


def _extract_hand_migrate_params(args: Mapping[str, Any]) -> dict[str, Any]:
    hand_id = _require_str(args, "hand_id")
    target_mode = _require_one_of_str(args, ("to", "target_mode", "mode")).strip().lower()
    if target_mode not in ("eco", "full"):
        raise _invalid_config(
            f"Invalid target engine mode `{target_mode}`; expected `eco` or `full`"
        )
    target_engine = _opt_str(args, "target_engine") or _opt_str(args, "engine")
    reason = _opt_str(args, "reason")
    return {
        "hand_id": hand_id,
        "target_mode": target_mode,
        "target_engine": target_engine,
        "reason": reason,
    }


def _extract_dag_run_params(args: Mapping[str, Any]) -> dict[str, Any]:
    name = _opt_str(args, "name") or _opt_str(args, "workflow_name") or "agent-dag"
    nodes = _normalize_dag_nodes(args.get("nodes"))
    if "concurrency" in args and args["concurrency"] is not None:
        concurrency = _opt_int(args, "concurrency", minimum=1)
    elif "max_parallel" in args and args["max_parallel"] is not None:
        concurrency = _opt_int(args, "max_parallel", minimum=1)
    else:
        concurrency = 4
    enclave = _opt_str(args, "enclave")
    return {
        "name": name,
        "nodes": nodes,
        "concurrency": int(concurrency) if concurrency is not None else 4,
        "enclave": enclave,
    }


def _extract_dag_approve_params(args: Mapping[str, Any]) -> dict[str, Any]:
    run_id = _require_str(args, "run_id")
    node_id = _require_one_of_str(args, ("node_id", "node"))
    approved = bool(_opt_bool(args, "approved", default=True))
    reviewer = _opt_str(args, "reviewer")
    note = _opt_str(args, "note") or _opt_str(args, "reason")
    return {
        "run_id": run_id,
        "node_id": node_id,
        "approved": approved,
        "reviewer": reviewer,
        "note": note,
    }


def _extract_hand_resume_params(args: Mapping[str, Any]) -> dict[str, Any]:
    hand_id = _require_str(args, "hand_id")
    human_note = _opt_str(args, "human_note") or _opt_str(args, "note")
    snapshot = bool(_opt_bool(args, "snapshot", default=True))
    return {
        "hand_id": hand_id,
        "human_note": human_note,
        "snapshot": snapshot,
    }


def _extract_governor_enforce_params(args: Mapping[str, Any]) -> dict[str, Any]:
    dry_run = _opt_bool(args, "dry_run")
    force_target_mb = _opt_int(args, "force_target_mb", minimum=1)
    return {
        "dry_run": dry_run,
        "force_target_mb": force_target_mb,
    }


def _extract_audit_export_params(args: Mapping[str, Any]) -> dict[str, Any]:
    fmt = (_opt_str(args, "format") or "jsonl").strip().lower()
    if fmt not in ("jsonl", "csv"):
        raise _invalid_config(
            f"Invalid audit export format `{fmt}`; expected `jsonl` or `csv`"
        )
    enclave = _opt_str(args, "enclave")
    limit = _opt_int(args, "limit", minimum=1)
    return {
        "format": fmt,
        "enclave": enclave,
        "limit": limit,
    }


def _extract_api_invoke_params(args: Mapping[str, Any]) -> dict[str, Any]:
    enclave = _opt_str(args, "enclave")
    hand_id = _opt_str(args, "hand_id")
    nested = args.get("request")
    if nested is not None:
        if not isinstance(nested, Mapping):
            raise _invalid_config("Argument `request` must be a JSON object")
        source: Mapping[str, Any] = nested
    else:
        source = args

    method = (_opt_str(source, "method") or "GET").strip().upper()
    if method not in ("GET", "POST", "PUT", "PATCH", "DELETE", "HEAD"):
        raise _invalid_config(
            f"Invalid HTTP method `{method}`; expected GET, POST, PUT, PATCH, DELETE, or HEAD"
        )
    url = _require_str(source, "url")

    raw_headers = source.get("headers")
    headers: dict[str, str] = {}
    if raw_headers is not None:
        if not isinstance(raw_headers, Mapping):
            raise _invalid_config("Argument `headers` must be a JSON object")
        for key, value in raw_headers.items():
            if not isinstance(key, str) or not isinstance(value, str):
                raise _invalid_config(
                    "All `headers` keys and values must be strings"
                )
            headers[key] = value

    req_spec: dict[str, Any] = {
        "method": method,
        "url": url,
        "headers": headers,
    }
    if "body" in source and source["body"] is not None:
        req_spec["body"] = source["body"]
    graphql_query = _opt_str(source, "graphql_query")
    if graphql_query is not None:
        req_spec["graphql_query"] = graphql_query
    if "graphql_variables" in source and source["graphql_variables"] is not None:
        req_spec["graphql_variables"] = source["graphql_variables"]
    timeout_ms = _opt_int(source, "timeout_ms", minimum=1)
    if timeout_ms is not None:
        req_spec["timeout_ms"] = timeout_ms
    max_response_bytes = _opt_int(source, "max_response_bytes", minimum=1)
    if max_response_bytes is not None:
        req_spec["max_response_bytes"] = max_response_bytes

    return {
        "enclave": enclave,
        "hand_id": hand_id,
        "request": req_spec,
    }


def _extract_schedule_create_params(args: Mapping[str, Any]) -> dict[str, Any]:
    name = _require_str(args, "name")
    url = _require_str(args, "url")
    trigger = args.get("trigger")
    if not isinstance(trigger, Mapping):
        raise _invalid_config("`sahasra_schedule_create` requires a `trigger` object")
    payload: dict[str, Any] = {
        "name": name,
        "url": url,
        "trigger": dict(trigger),
    }
    enclave = _opt_str(args, "enclave")
    if enclave is not None:
        payload["enclave"] = enclave
    handoff_mode = _opt_str(args, "handoff_mode")
    if handoff_mode is not None:
        payload["handoff_mode"] = handoff_mode
    execution_profile = _opt_str(args, "execution_profile")
    if execution_profile is not None:
        if execution_profile not in (
            "standard_browser",
            "turbo_browser",
            "hybrid_protocol",
            "script_pipeline",
        ):
            raise _invalid_config(
                f"Invalid execution_profile `{execution_profile}`; expected "
                "standard_browser, turbo_browser, hybrid_protocol, or script_pipeline"
            )
        payload["execution_profile"] = execution_profile
    calibrate_server_clock = _opt_bool(args, "calibrate_server_clock")
    if calibrate_server_clock is not None:
        payload["calibrate_server_clock"] = calibrate_server_clock
    if "protocol_probe" in args and args["protocol_probe"] is not None:
        if not isinstance(args["protocol_probe"], Mapping):
            raise _invalid_config("Argument `protocol_probe` must be a JSON object")
        payload["protocol_probe"] = dict(args["protocol_probe"])
    if "protocol_action" in args and args["protocol_action"] is not None:
        if not isinstance(args["protocol_action"], Mapping):
            raise _invalid_config("Argument `protocol_action` must be a JSON object")
        payload["protocol_action"] = dict(args["protocol_action"])
    script_name = _opt_str(args, "script_name")
    if script_name is not None:
        payload["script_name"] = script_name
    if "script_pipeline" in args and args["script_pipeline"] is not None:
        if not isinstance(args["script_pipeline"], Mapping):
            raise _invalid_config("Argument `script_pipeline` must be a JSON object")
        payload["script_pipeline"] = _normalize_protocol_pipeline(
            args["script_pipeline"]
        )
    if "script_vars" in args and args["script_vars"] is not None:
        if not isinstance(args["script_vars"], Mapping):
            raise _invalid_config("Argument `script_vars` must be a JSON object")
        script_vars: dict[str, str] = {}
        for key, value in args["script_vars"].items():
            if not isinstance(key, str) or not isinstance(value, str):
                raise _invalid_config("All `script_vars` keys and values must be strings")
            script_vars[key] = value
        payload["script_vars"] = script_vars
    if "pre_payment_actions" in args and args["pre_payment_actions"] is not None:
        if not isinstance(args["pre_payment_actions"], list):
            raise _invalid_config("Argument `pre_payment_actions` must be a JSON array")
        payload["pre_payment_actions"] = list(args["pre_payment_actions"])
    notify_desktop = _opt_bool(args, "notify_desktop")
    if notify_desktop is not None:
        payload["notify_desktop"] = notify_desktop
    return payload


def _extract_script_record_params(args: Mapping[str, Any]) -> dict[str, Any]:
    hand_id = _require_str(args, "hand_id")
    raw_action = _require_str(args, "action").strip().lower()
    if raw_action not in ("start", "status", "stop"):
        raise _invalid_config(
            f"Invalid recorder action `{raw_action}`; expected `start`, `status`, or `stop`"
        )

    out: dict[str, Any] = {"hand_id": hand_id, "action": raw_action}
    if raw_action == "start":
        raw_hosts = args.get("include_hosts")
        include_hosts: Optional[list[str]] = None
        if raw_hosts is not None:
            if not isinstance(raw_hosts, list) or not all(
                isinstance(h, str) and h.strip() for h in raw_hosts
            ):
                raise _invalid_config(
                    "Argument `include_hosts` must be a list of non-empty strings"
                )
            include_hosts = list(raw_hosts)
        out["include_hosts"] = include_hosts
        out["ignore_static_assets"] = _opt_bool(args, "ignore_static_assets")
        out["max_entries"] = _opt_int(args, "max_entries", minimum=1)
        return out

    if raw_action == "stop":
        min_status = _opt_int(args, "min_status", minimum=100, maximum=599)
        max_status = _opt_int(args, "max_status", minimum=100, maximum=599)
        if min_status is not None and max_status is not None and min_status > max_status:
            raise _invalid_config(
                f"Argument `min_status` ({min_status}) must be <= `max_status` ({max_status})"
            )
        out["script_name"] = _opt_str(args, "script_name")
        out["description"] = _opt_str(args, "description")
        out["save_script"] = _opt_bool(args, "save_script")
        out["save_cookies_to_vault"] = _opt_bool(args, "save_cookies_to_vault")
        out["vault_session_key"] = _opt_str(args, "vault_session_key")
        out["min_status"] = min_status
        out["max_status"] = max_status
        return out

    return out


def _extract_script_run_params(args: Mapping[str, Any]) -> dict[str, Any]:
    script_name = _opt_str(args, "script_name")
    kind = _opt_str(args, "kind")
    if kind is not None:
        normalized_kind = kind.strip().lower()
        if normalized_kind not in (
            "protocol_pipeline",
            "python",
            "bun",
            "node",
            "typescript",
            "javascript",
            "shell",
        ):
            raise _invalid_config(
                f"Invalid script kind `{kind}`; expected protocol_pipeline, python, "
                "bun, node, typescript, javascript, or shell"
            )
        kind = normalized_kind
    content = _opt_str(args, "content", allow_empty=True)
    raw_pipeline = args.get("pipeline")
    pipeline: Optional[dict[str, Any]] = None
    if raw_pipeline is not None:
        if not isinstance(raw_pipeline, Mapping):
            raise _invalid_config("Argument `pipeline` must be a JSON object")
        pipeline = _normalize_protocol_pipeline(raw_pipeline)

    if script_name is None and content is None and pipeline is None:
        raise _invalid_config(
            "`sahasra_script_run` requires at least one of `script_name`, `content`, or `pipeline`"
        )

    payload: dict[str, Any] = {}
    if script_name is not None:
        payload["script_name"] = script_name
    if kind is not None:
        payload["kind"] = kind
    if content is not None:
        payload["content"] = content
    if pipeline is not None:
        payload["pipeline"] = pipeline
    enclave = _opt_str(args, "enclave")
    if enclave is not None:
        payload["enclave"] = enclave
    source_hand_id = _opt_str(args, "source_hand_id")
    if source_hand_id is not None:
        payload["source_hand_id"] = source_hand_id
    if "vars" in args and args["vars"] is not None:
        if not isinstance(args["vars"], Mapping):
            raise _invalid_config("Argument `vars` must be a JSON object")
        resolved_vars: dict[str, str] = {}
        for key, value in args["vars"].items():
            if not isinstance(key, str) or not isinstance(value, str):
                raise _invalid_config("All `vars` keys and values must be strings")
            resolved_vars[key] = value
        payload["vars"] = resolved_vars
    timeout_ms = _opt_int(args, "timeout_ms", minimum=1)
    if timeout_ms is not None:
        payload["timeout_ms"] = timeout_ms
    materialize = _opt_bool(args, "materialize_browser_on_handoff")
    if materialize is not None:
        payload["materialize_browser_on_handoff"] = materialize
    notify_desktop = _opt_bool(args, "notify_desktop")
    if notify_desktop is not None:
        payload["notify_desktop"] = notify_desktop
    return payload


def _extract_hand_inspect_params(args: Mapping[str, Any]) -> dict[str, Any]:
    hand_id = _require_hand_id(args)
    kind = _require_str(args, "kind").strip().lower()
    if _opt_bool(args, "clear") is True:
        raise _invalid_config(
            "`hand_inspect` is strictly read-only and does not support `clear`"
        )

    if kind == "operation":
        _reject_unexpected_args(args, ("hand_id", "kind", "operation_id", "clear"), "Operation inspection")
        operation_id = _require_str(args, "operation_id")
        _validate_operation_id(operation_id)
        return {"hand_id": hand_id, "kind": kind, "operation_id": operation_id}

    if kind != "network" and ("request_id" in args or "include_body" in args):
        raise _invalid_config("`request_id` and `include_body` require `kind=network`")
    if kind in ("dialog", "tabs"):
        _reject_unexpected_args(args, ("hand_id", "kind", "clear"), f"Inspection kind `{kind}`")
        return {"hand_id": hand_id, "kind": kind}
    if kind == "downloads":
        return {"hand_id": hand_id, "kind": kind}

    if kind == "console":
        return {
            "hand_id": hand_id,
            "kind": "console",
            "level": _opt_str(args, "level"),
            "limit": _opt_int(args, "limit", minimum=1),
        }

    if kind == "network":
        if "request_id" in args:
            request_id = _require_str(args, "request_id")
            if any(
                args.get(key) is not None
                for key in ("status_min", "url_contains", "failed_only", "limit")
            ):
                raise _invalid_config("`request_id` cannot be combined with network list filters")
            return {
                "hand_id": hand_id,
                "kind": "network_detail",
                "request_id": request_id,
                "include_body": _opt_bool(args, "include_body") or False,
            }
        if "include_body" in args:
            raise _invalid_config("`include_body` requires `request_id`")
        return {
            "hand_id": hand_id,
            "kind": "network",
            "status_min": _opt_int(args, "status_min", minimum=100, maximum=599),
            "url_contains": _opt_str(args, "url_contains"),
            "failed_only": _opt_bool(args, "failed_only"),
            "limit": _opt_int(args, "limit", minimum=1),
        }

    if kind == "screenshot":
        fmt = _opt_str(args, "format")
        if fmt is not None:
            fmt = fmt.strip().lower()
            if fmt not in ("png", "jpeg"):
                raise _invalid_config(
                    f"Invalid screenshot `format` `{fmt}`; expected `png` or `jpeg`"
                )
        return {
            "hand_id": hand_id,
            "kind": "screenshot",
            "full_page": _opt_bool(args, "full_page"),
            "format": fmt,
            "quality": _opt_int(args, "quality", minimum=1, maximum=100),
            "selector": _opt_str(args, "selector"),
        }

    if kind == "pdf":
        scale = _opt_finite_number(args, "scale")
        if scale is not None and not (0.1 <= scale <= 2.0):
            raise _invalid_config(
                "Argument `scale` must be a finite number between 0.1 and 2.0"
            )
        return {
            "hand_id": hand_id,
            "kind": "pdf",
            "landscape": _opt_bool(args, "landscape"),
            "print_background": _opt_bool(args, "print_background"),
            "scale": scale,
            "page_ranges": _opt_str(args, "page_ranges"),
            "prefer_css_page_size": _opt_bool(args, "prefer_css_page_size"),
        }

    raise _invalid_config(
        f"Invalid `kind` `{kind}`; expected console, network, screenshot, pdf, dialog, tabs, downloads, or operation"
    )


def _wrap_result(name: str, result: Any) -> dict[str, Any]:
    return {
        "tool": name,
        "result": _serialize_value(result),
    }


def dispatch_tool_call(
    client: SahasraClient,
    name: str,
    arguments: Union[Mapping[str, Any], str, None] = None,
    *,
    read_only: bool = False,
) -> dict[str, Any]:
    """Dispatch a single AI agent tool call against a synchronous ``SahasraClient``.

    Returns a JSON-serializable envelope ``{"tool": name, "result": ...}``.
    """
    args = _validate_tool_call(name, arguments, read_only=read_only)

    if name == "hand_create":
        params = _extract_hand_create_params(args)
        return _wrap_result(
            name,
            client.create_hand(
                params["name"],
                enclave=params["enclave"],
                url=params["url"],
                engine_mode=params["engine_mode"],
                interaction_mode=params["interaction_mode"],
                **({"engine": params["engine"]} if "engine" in params else {}),
            ),
        )

    if name == "hand_list":
        params = _extract_hand_list_params(args)
        return _wrap_result(
            name,
            client.list_hands(
                state=params["state"],
                enclave=params["enclave"],
                include_hibernated=params["include_hibernated"],
            ),
        )

    if name == "hand_navigate":
        params = _extract_hand_navigate_params(args)
        nav_resp = client.navigate(
            params["hand_id"],
            params["url"],
            action=params["action"],
        )
        serialized = _serialize_value(nav_resp)
        if params["return_snapshot"] and isinstance(serialized, dict):
            snap = client.snapshot(
                params["hand_id"],
                mode="full",
                include_text=params["include_text"],
                include_iframes=params["include_iframes"],
            )
            serialized["snapshot"] = _serialize_value(snap)
        return {"tool": name, "result": serialized}

    if name == "hand_snapshot":
        params = _extract_hand_snapshot_params(args)
        return _wrap_result(
            name,
            client.snapshot(
                params["hand_id"],
                mode=params["mode"],
                since_rev=params["since_rev"],
                max_nodes=params["max_nodes"],
                include_text=params["include_text"],
                selector=params["selector"],
                include_iframes=params["include_iframes"],
            ),
        )

    if name == "hand_act":
        hand_id = _require_hand_id(args)
        download = _hand_act_download(args)
        if download is not None:
            return _wrap_result(name, client.control_browser_download(hand_id, download))
        action = (_opt_str(args, "action") or "").strip().lower()
        if action == "tab":
            return _wrap_result(name, client.change_tab(hand_id, _tab_request(args)))
        if action == "dialog":
            dialog_id, decision, text = _dialog_decision(args)
            return _wrap_result(
                name, client.resolve_browser_dialog(hand_id, dialog_id, decision, text=text)
            )
        params = _extract_hand_act_params(args)
        if params["execute"] is not None:
            return _execution_result(name, client.execute(hand_id, params["execute"]))
        if params["history"] is None:
            act_resp = client.act(hand_id, [params["step"]])
        else:
            act_resp = _history_act_response(client.navigate(hand_id, action=params["history"]))
        serialized = _serialize_value(act_resp)
        if params["return_diff"] and isinstance(serialized, dict):
            diff = client.snapshot(
                hand_id,
                mode="diff",
                since_rev=params["expected_rev"],
                include_text=params["include_text"],
                include_iframes=params["include_iframes"],
            )
            serialized["diff"] = _serialize_value(diff)
        return {"tool": name, "result": serialized}

    if name == "hand_batch":
        params = _extract_hand_batch_params(args)
        if params["execute"] is not None:
            return _execution_result(name, client.execute(params["hand_id"], params["execute"]))
        if params["history"] is None:
            batch_resp = client.batch(params["hand_id"], params["steps"])
        else:
            batch_resp = _history_act_response(
                client.navigate(params["hand_id"], action=params["history"])
            )
        serialized = _serialize_value(batch_resp)
        if params["return_diff"] and isinstance(serialized, dict):
            diff = client.snapshot(
                params["hand_id"],
                mode="diff",
                since_rev=params["expected_rev"],
                include_text=params["include_text"],
                include_iframes=params["include_iframes"],
            )
            serialized["diff"] = _serialize_value(diff)
        return {"tool": name, "result": serialized}

    if name == "swarm_run":
        params = _extract_swarm_run_params(args)
        return _wrap_result(
            name,
            client.start_swarm_run(
                params["tasks"],
                concurrency=params["concurrency"],
                enclave=params["enclave"],
            ),
        )

    if name == "swarm_status":
        swarm_id = _require_str(args, "swarm_id")
        include_results = bool(_opt_bool(args, "include_results", default=True))
        serialized = _serialize_value(client.get_swarm_run(swarm_id))
        if not include_results and isinstance(serialized, dict):
            serialized.pop("results", None)
        return {"tool": name, "result": serialized}

    if name == "hand_request_takeover":
        hand_id = _require_str(args, "hand_id")
        reason = _opt_str(args, "reason")
        return _wrap_result(name, client.takeover(hand_id, reason=reason))

    if name == "hand_close":
        params = _extract_hand_close_params(args)
        if params["mode"] == "hibernate":
            return _wrap_result(
                name,
                client.hibernate_hand(params["hand_id"], reason=params["reason"]),
            )
        return _wrap_result(name, client.delete_hand(params["hand_id"]))

    if name == "hand_hibernate":
        hand_id = _require_str(args, "hand_id")
        reason = _opt_str(args, "reason")
        return _wrap_result(name, client.hibernate_hand(hand_id, reason=reason))

    if name == "hand_migrate":
        params = _extract_hand_migrate_params(args)
        return _wrap_result(
            name,
            client.migrate_hand(
                params["hand_id"],
                params["target_mode"],
                target_engine=params["target_engine"],
                reason=params["reason"],
            ),
        )

    if name == "dag_run":
        params = _extract_dag_run_params(args)
        return _wrap_result(
            name,
            client.start_dag_run(
                params["name"],
                params["nodes"],
                concurrency=params["concurrency"],
                enclave=params["enclave"],
            ),
        )

    if name == "dag_approve":
        params = _extract_dag_approve_params(args)
        return _wrap_result(
            name,
            client.approve_dag_node(
                params["run_id"],
                params["node_id"],
                approved=params["approved"],
                reviewer=params["reviewer"],
                note=params["note"],
            ),
        )

    if name == "hand_resume":
        params = _extract_hand_resume_params(args)
        return _wrap_result(
            name,
            client.resume(
                params["hand_id"],
                human_note=params["human_note"],
                snapshot=params["snapshot"],
            ),
        )

    if name == "governor_status":
        return _wrap_result(name, client.get_governor_status())

    if name == "governor_enforce":
        params = _extract_governor_enforce_params(args)
        return _wrap_result(
            name,
            client.enforce_governor(
                dry_run=params["dry_run"],
                force_target_mb=params["force_target_mb"],
            ),
        )

    if name == "hand_send_input":
        hand_id = _require_str(args, "hand_id")
        payload = _normalize_human_input(args)
        return _wrap_result(name, client.send_hand_input(hand_id, payload))

    if name == "enclave_list":
        return _wrap_result(name, client.list_enclaves())

    if name == "sahasra_engines_matrix":
        return _wrap_result(name, client.get_engine_matrix())

    if name == "sahasra_audit_export":
        params = _extract_audit_export_params(args)
        return _wrap_result(
            name,
            client.export_audit(
                format=params["format"],
                enclave=params["enclave"],
                limit=params["limit"],
            ),
        )

    if name == "sahasra_api_invoke":
        params = _extract_api_invoke_params(args)
        return _wrap_result(
            name,
            client.invoke_api_hand(
                params["request"],
                enclave=params["enclave"],
                hand_id=params["hand_id"],
            ),
        )

    if name == "sahasra_fleet_status":
        return _wrap_result(name, client.get_fleet_snapshot())

    if name == "sahasra_update_status":
        return _wrap_result(name, client.get_update_status())

    if name == "sahasra_update_check":
        return _wrap_result(
            name,
            client.check_update(
                channel=_opt_str(args, "channel"),
                manifest_url=_opt_str(args, "manifest_url"),
            ),
        )

    if name == "sahasra_config_reload":
        return _wrap_result(
            name,
            client.reload_config(
                config_path=_opt_str(args, "config_path"),
                enclaves_dir=_opt_str(args, "enclaves_dir"),
            ),
        )

    if name == "sahasra_schedule_list":
        return _wrap_result(name, client.list_schedules())

    if name == "sahasra_schedule_create":
        payload = _extract_schedule_create_params(args)
        return _wrap_result(name, client.create_schedule(payload))

    if name == "sahasra_script_run":
        payload = _extract_script_run_params(args)
        return _wrap_result(name, client.run_script(payload))

    if name == "sahasra_script_record":
        params = _extract_script_record_params(args)
        action = params["action"]
        if action == "start":
            return _wrap_result(
                name,
                client.start_script_recording(
                    params["hand_id"],
                    include_hosts=params["include_hosts"],
                    ignore_static_assets=params["ignore_static_assets"],
                    max_entries=params["max_entries"],
                ),
            )
        if action == "status":
            return _wrap_result(
                name,
                client.get_script_recording_status(params["hand_id"]),
            )
        return _wrap_result(
            name,
            client.stop_script_recording(
                params["hand_id"],
                script_name=params["script_name"],
                description=params["description"],
                save_script=params["save_script"],
                save_cookies_to_vault=params["save_cookies_to_vault"],
                vault_session_key=params["vault_session_key"],
                min_status=params["min_status"],
                max_status=params["max_status"],
            ),
        )

    if name == "hand_inspect":
        params = _extract_hand_inspect_params(args)
        kind = params["kind"]
        if kind == "operation":
            return _wrap_result(name, client.get_operation(params["hand_id"], params["operation_id"]))
        if kind == "tabs":
            return _wrap_result(name, client.list_tabs(params["hand_id"]))
        if kind == "dialog":
            return _wrap_result(name, client.browser_dialog(params["hand_id"]))
        if kind == "downloads":
            return _wrap_result(name, client.browser_downloads(params["hand_id"]))
        if kind == "console":
            return _wrap_result(
                name,
                client.console_logs(
                    params["hand_id"],
                    level=params["level"],
                    limit=params["limit"],
                    clear=False,
                ),
            )
        if kind == "network_detail":
            return _wrap_result(
                name,
                client.network_detail(
                    params["hand_id"],
                    params["request_id"],
                    include_body=params["include_body"],
                ),
            )
        if kind == "network":
            return _wrap_result(
                name,
                client.network_logs(
                    params["hand_id"],
                    status_min=params["status_min"],
                    url_contains=params["url_contains"],
                    failed_only=params["failed_only"],
                    limit=params["limit"],
                    clear=False,
                ),
            )
        if kind == "screenshot":
            return _wrap_result(
                name,
                client.screenshot(
                    params["hand_id"],
                    full_page=params["full_page"],
                    format=params["format"],
                    quality=params["quality"],
                    selector=params["selector"],
                ),
            )
        return _wrap_result(
            name,
            client.pdf(
                params["hand_id"],
                landscape=params["landscape"],
                print_background=params["print_background"],
                scale=params["scale"],
                page_ranges=params["page_ranges"],
                prefer_css_page_size=params["prefer_css_page_size"],
            ),
        )

    raise _invalid_config(f"Unknown Sahasra tool: {name!r}")


async def async_dispatch_tool_call(
    client: AsyncSahasraClient,
    name: str,
    arguments: Union[Mapping[str, Any], str, None] = None,
    *,
    read_only: bool = False,
) -> dict[str, Any]:
    """Dispatch a single AI agent tool call against an ``AsyncSahasraClient``.

    Returns a JSON-serializable envelope ``{"tool": name, "result": ...}``.
    """
    args = _validate_tool_call(name, arguments, read_only=read_only)

    if name == "hand_create":
        params = _extract_hand_create_params(args)
        return _wrap_result(
            name,
            await client.create_hand(
                params["name"],
                enclave=params["enclave"],
                url=params["url"],
                engine_mode=params["engine_mode"],
                interaction_mode=params["interaction_mode"],
                **({"engine": params["engine"]} if "engine" in params else {}),
            ),
        )

    if name == "hand_list":
        params = _extract_hand_list_params(args)
        return _wrap_result(
            name,
            await client.list_hands(
                state=params["state"],
                enclave=params["enclave"],
                include_hibernated=params["include_hibernated"],
            ),
        )

    if name == "hand_navigate":
        params = _extract_hand_navigate_params(args)
        nav_resp = await client.navigate(
            params["hand_id"],
            params["url"],
            action=params["action"],
        )
        serialized = _serialize_value(nav_resp)
        if params["return_snapshot"] and isinstance(serialized, dict):
            snap = await client.snapshot(
                params["hand_id"],
                mode="full",
                include_text=params["include_text"],
                include_iframes=params["include_iframes"],
            )
            serialized["snapshot"] = _serialize_value(snap)
        return {"tool": name, "result": serialized}

    if name == "hand_snapshot":
        params = _extract_hand_snapshot_params(args)
        return _wrap_result(
            name,
            await client.snapshot(
                params["hand_id"],
                mode=params["mode"],
                since_rev=params["since_rev"],
                max_nodes=params["max_nodes"],
                include_text=params["include_text"],
                selector=params["selector"],
                include_iframes=params["include_iframes"],
            ),
        )

    if name == "hand_act":
        hand_id = _require_hand_id(args)
        download = _hand_act_download(args)
        if download is not None:
            return _wrap_result(name, await client.control_browser_download(hand_id, download))
        action = (_opt_str(args, "action") or "").strip().lower()
        if action == "tab":
            return _wrap_result(name, await client.change_tab(hand_id, _tab_request(args)))
        if action == "dialog":
            dialog_id, decision, text = _dialog_decision(args)
            return _wrap_result(
                name, await client.resolve_browser_dialog(hand_id, dialog_id, decision, text=text)
            )
        params = _extract_hand_act_params(args)
        if params["execute"] is not None:
            return _execution_result(name, await client.execute(hand_id, params["execute"]))
        if params["history"] is None:
            act_resp = await client.act(hand_id, [params["step"]])
        else:
            act_resp = _history_act_response(await client.navigate(hand_id, action=params["history"]))
        serialized = _serialize_value(act_resp)
        if params["return_diff"] and isinstance(serialized, dict):
            diff = await client.snapshot(
                hand_id,
                mode="diff",
                since_rev=params["expected_rev"],
                include_text=params["include_text"],
                include_iframes=params["include_iframes"],
            )
            serialized["diff"] = _serialize_value(diff)
        return {"tool": name, "result": serialized}

    if name == "hand_batch":
        params = _extract_hand_batch_params(args)
        if params["execute"] is not None:
            return _execution_result(name, await client.execute(params["hand_id"], params["execute"]))
        if params["history"] is None:
            batch_resp = await client.batch(params["hand_id"], params["steps"])
        else:
            batch_resp = _history_act_response(
                await client.navigate(params["hand_id"], action=params["history"])
            )
        serialized = _serialize_value(batch_resp)
        if params["return_diff"] and isinstance(serialized, dict):
            diff = await client.snapshot(
                params["hand_id"],
                mode="diff",
                since_rev=params["expected_rev"],
                include_text=params["include_text"],
                include_iframes=params["include_iframes"],
            )
            serialized["diff"] = _serialize_value(diff)
        return {"tool": name, "result": serialized}

    if name == "swarm_run":
        params = _extract_swarm_run_params(args)
        return _wrap_result(
            name,
            await client.start_swarm_run(
                params["tasks"],
                concurrency=params["concurrency"],
                enclave=params["enclave"],
            ),
        )

    if name == "swarm_status":
        swarm_id = _require_str(args, "swarm_id")
        include_results = bool(_opt_bool(args, "include_results", default=True))
        serialized = _serialize_value(await client.get_swarm_run(swarm_id))
        if not include_results and isinstance(serialized, dict):
            serialized.pop("results", None)
        return {"tool": name, "result": serialized}

    if name == "hand_request_takeover":
        hand_id = _require_str(args, "hand_id")
        reason = _opt_str(args, "reason")
        return _wrap_result(name, await client.takeover(hand_id, reason=reason))

    if name == "hand_close":
        params = _extract_hand_close_params(args)
        if params["mode"] == "hibernate":
            return _wrap_result(
                name,
                await client.hibernate_hand(params["hand_id"], reason=params["reason"]),
            )
        return _wrap_result(name, await client.delete_hand(params["hand_id"]))

    if name == "hand_hibernate":
        hand_id = _require_str(args, "hand_id")
        reason = _opt_str(args, "reason")
        return _wrap_result(name, await client.hibernate_hand(hand_id, reason=reason))

    if name == "hand_migrate":
        params = _extract_hand_migrate_params(args)
        return _wrap_result(
            name,
            await client.migrate_hand(
                params["hand_id"],
                params["target_mode"],
                target_engine=params["target_engine"],
                reason=params["reason"],
            ),
        )

    if name == "dag_run":
        params = _extract_dag_run_params(args)
        return _wrap_result(
            name,
            await client.start_dag_run(
                params["name"],
                params["nodes"],
                concurrency=params["concurrency"],
                enclave=params["enclave"],
            ),
        )

    if name == "dag_approve":
        params = _extract_dag_approve_params(args)
        return _wrap_result(
            name,
            await client.approve_dag_node(
                params["run_id"],
                params["node_id"],
                approved=params["approved"],
                reviewer=params["reviewer"],
                note=params["note"],
            ),
        )

    if name == "hand_resume":
        params = _extract_hand_resume_params(args)
        return _wrap_result(
            name,
            await client.resume(
                params["hand_id"],
                human_note=params["human_note"],
                snapshot=params["snapshot"],
            ),
        )

    if name == "governor_status":
        return _wrap_result(name, await client.get_governor_status())

    if name == "governor_enforce":
        params = _extract_governor_enforce_params(args)
        return _wrap_result(
            name,
            await client.enforce_governor(
                dry_run=params["dry_run"],
                force_target_mb=params["force_target_mb"],
            ),
        )

    if name == "hand_send_input":
        hand_id = _require_str(args, "hand_id")
        payload = _normalize_human_input(args)
        return _wrap_result(name, await client.send_hand_input(hand_id, payload))

    if name == "enclave_list":
        return _wrap_result(name, await client.list_enclaves())

    if name == "sahasra_engines_matrix":
        return _wrap_result(name, await client.get_engine_matrix())

    if name == "sahasra_audit_export":
        params = _extract_audit_export_params(args)
        return _wrap_result(
            name,
            await client.export_audit(
                format=params["format"],
                enclave=params["enclave"],
                limit=params["limit"],
            ),
        )

    if name == "sahasra_api_invoke":
        params = _extract_api_invoke_params(args)
        return _wrap_result(
            name,
            await client.invoke_api_hand(
                params["request"],
                enclave=params["enclave"],
                hand_id=params["hand_id"],
            ),
        )

    if name == "sahasra_fleet_status":
        return _wrap_result(name, await client.get_fleet_snapshot())

    if name == "sahasra_update_status":
        return _wrap_result(name, await client.get_update_status())

    if name == "sahasra_update_check":
        return _wrap_result(
            name,
            await client.check_update(
                channel=_opt_str(args, "channel"),
                manifest_url=_opt_str(args, "manifest_url"),
            ),
        )

    if name == "sahasra_config_reload":
        return _wrap_result(
            name,
            await client.reload_config(
                config_path=_opt_str(args, "config_path"),
                enclaves_dir=_opt_str(args, "enclaves_dir"),
            ),
        )

    if name == "sahasra_schedule_list":
        return _wrap_result(name, await client.list_schedules())

    if name == "sahasra_schedule_create":
        payload = _extract_schedule_create_params(args)
        return _wrap_result(name, await client.create_schedule(payload))

    if name == "sahasra_script_run":
        payload = _extract_script_run_params(args)
        return _wrap_result(name, await client.run_script(payload))

    if name == "sahasra_script_record":
        params = _extract_script_record_params(args)
        action = params["action"]
        if action == "start":
            return _wrap_result(
                name,
                await client.start_script_recording(
                    params["hand_id"],
                    include_hosts=params["include_hosts"],
                    ignore_static_assets=params["ignore_static_assets"],
                    max_entries=params["max_entries"],
                ),
            )
        if action == "status":
            return _wrap_result(
                name,
                await client.get_script_recording_status(params["hand_id"]),
            )
        return _wrap_result(
            name,
            await client.stop_script_recording(
                params["hand_id"],
                script_name=params["script_name"],
                description=params["description"],
                save_script=params["save_script"],
                save_cookies_to_vault=params["save_cookies_to_vault"],
                vault_session_key=params["vault_session_key"],
                min_status=params["min_status"],
                max_status=params["max_status"],
            ),
        )

    if name == "hand_inspect":
        params = _extract_hand_inspect_params(args)
        kind = params["kind"]
        if kind == "operation":
            return _wrap_result(name, await client.get_operation(params["hand_id"], params["operation_id"]))
        if kind == "tabs":
            return _wrap_result(name, await client.list_tabs(params["hand_id"]))
        if kind == "dialog":
            return _wrap_result(name, await client.browser_dialog(params["hand_id"]))
        if kind == "downloads":
            return _wrap_result(name, await client.browser_downloads(params["hand_id"]))
        if kind == "console":
            return _wrap_result(
                name,
                await client.console_logs(
                    params["hand_id"],
                    level=params["level"],
                    limit=params["limit"],
                    clear=False,
                ),
            )
        if kind == "network_detail":
            return _wrap_result(
                name,
                await client.network_detail(
                    params["hand_id"],
                    params["request_id"],
                    include_body=params["include_body"],
                ),
            )
        if kind == "network":
            return _wrap_result(
                name,
                await client.network_logs(
                    params["hand_id"],
                    status_min=params["status_min"],
                    url_contains=params["url_contains"],
                    failed_only=params["failed_only"],
                    limit=params["limit"],
                    clear=False,
                ),
            )
        if kind == "screenshot":
            return _wrap_result(
                name,
                await client.screenshot(
                    params["hand_id"],
                    full_page=params["full_page"],
                    format=params["format"],
                    quality=params["quality"],
                    selector=params["selector"],
                ),
            )
        return _wrap_result(
            name,
            await client.pdf(
                params["hand_id"],
                landscape=params["landscape"],
                print_background=params["print_background"],
                scale=params["scale"],
                page_ranges=params["page_ranges"],
                prefer_css_page_size=params["prefer_css_page_size"],
            ),
        )

    raise _invalid_config(f"Unknown Sahasra tool: {name!r}")


def _merge_run_script_tool_args(
    arguments: Union[Mapping[str, Any], str, None],
    *,
    script_name: Optional[str],
    kind: Optional[str],
    content: Optional[str],
    pipeline: Optional[Mapping[str, Any]],
    enclave: Optional[str],
    source_hand_id: Optional[str],
    vars: Optional[Mapping[str, str]],
    timeout_ms: Optional[int],
    materialize_browser_on_handoff: Optional[bool],
    notify_desktop: Optional[bool],
) -> dict[str, Any]:
    merged = _parse_arguments("sahasra_script_run", arguments)
    if script_name is not None:
        merged["script_name"] = script_name
    if kind is not None:
        merged["kind"] = kind
    if content is not None:
        merged["content"] = content
    if pipeline is not None:
        merged["pipeline"] = dict(pipeline)
    if enclave is not None:
        merged["enclave"] = enclave
    if source_hand_id is not None:
        merged["source_hand_id"] = source_hand_id
    if vars is not None:
        merged["vars"] = dict(vars)
    if timeout_ms is not None:
        merged["timeout_ms"] = timeout_ms
    if materialize_browser_on_handoff is not None:
        merged["materialize_browser_on_handoff"] = materialize_browser_on_handoff
    if notify_desktop is not None:
        merged["notify_desktop"] = notify_desktop
    return merged


def run_script_tool(
    client: SahasraClient,
    arguments: Union[Mapping[str, Any], str, None] = None,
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
    read_only: bool = False,
) -> dict[str, Any]:
    """Agent tool wrapper executing a zero-browser script or ProtocolPipeline synchronously.

    Accepts either an agent tool JSON string / dict ``arguments`` or explicit keyword arguments
    and returns the canonical JSON-serializable envelope ``{"tool": "sahasra_script_run", "result": ...}``.
    """
    merged = _merge_run_script_tool_args(
        arguments,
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
    return dispatch_tool_call(
        client, "sahasra_script_run", merged, read_only=read_only
    )


async def async_run_script_tool(
    client: AsyncSahasraClient,
    arguments: Union[Mapping[str, Any], str, None] = None,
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
    read_only: bool = False,
) -> dict[str, Any]:
    """Async agent tool wrapper executing a zero-browser script or ProtocolPipeline."""
    merged = _merge_run_script_tool_args(
        arguments,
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
    return await async_dispatch_tool_call(
        client, "sahasra_script_run", merged, read_only=read_only
    )


def _merge_record_script_tool_args(
    arguments: Union[Mapping[str, Any], str, None],
    *,
    hand_id: Optional[str],
    action: Optional[str],
    include_hosts: Optional[Sequence[str]],
    ignore_static_assets: Optional[bool],
    max_entries: Optional[int],
    script_name: Optional[str],
    description: Optional[str],
    save_script: Optional[bool],
    save_cookies_to_vault: Optional[bool],
    vault_session_key: Optional[str],
    min_status: Optional[int],
    max_status: Optional[int],
) -> dict[str, Any]:
    merged = _parse_arguments("sahasra_script_record", arguments)
    if hand_id is not None:
        merged["hand_id"] = hand_id
    if action is not None:
        merged["action"] = action
    if include_hosts is not None:
        merged["include_hosts"] = list(include_hosts)
    if ignore_static_assets is not None:
        merged["ignore_static_assets"] = ignore_static_assets
    if max_entries is not None:
        merged["max_entries"] = max_entries
    if script_name is not None:
        merged["script_name"] = script_name
    if description is not None:
        merged["description"] = description
    if save_script is not None:
        merged["save_script"] = save_script
    if save_cookies_to_vault is not None:
        merged["save_cookies_to_vault"] = save_cookies_to_vault
    if vault_session_key is not None:
        merged["vault_session_key"] = vault_session_key
    if min_status is not None:
        merged["min_status"] = min_status
    if max_status is not None:
        merged["max_status"] = max_status
    return merged


def record_script_tool(
    client: SahasraClient,
    arguments: Union[Mapping[str, Any], str, None] = None,
    *,
    hand_id: Optional[str] = None,
    action: Optional[str] = None,
    include_hosts: Optional[Sequence[str]] = None,
    ignore_static_assets: Optional[bool] = None,
    max_entries: Optional[int] = None,
    script_name: Optional[str] = None,
    description: Optional[str] = None,
    save_script: Optional[bool] = None,
    save_cookies_to_vault: Optional[bool] = None,
    vault_session_key: Optional[str] = None,
    min_status: Optional[int] = None,
    max_status: Optional[int] = None,
    read_only: bool = False,
) -> dict[str, Any]:
    """Agent tool wrapper controlling the Zero-Browser Script Recorder synchronously.

    Accepts either an agent tool JSON string / dict ``arguments`` or explicit keyword arguments
    and returns the canonical JSON-serializable envelope ``{"tool": "sahasra_script_record", "result": ...}``.
    """
    merged = _merge_record_script_tool_args(
        arguments,
        hand_id=hand_id,
        action=action,
        include_hosts=include_hosts,
        ignore_static_assets=ignore_static_assets,
        max_entries=max_entries,
        script_name=script_name,
        description=description,
        save_script=save_script,
        save_cookies_to_vault=save_cookies_to_vault,
        vault_session_key=vault_session_key,
        min_status=min_status,
        max_status=max_status,
    )
    return dispatch_tool_call(
        client, "sahasra_script_record", merged, read_only=read_only
    )


async def async_record_script_tool(
    client: AsyncSahasraClient,
    arguments: Union[Mapping[str, Any], str, None] = None,
    *,
    hand_id: Optional[str] = None,
    action: Optional[str] = None,
    include_hosts: Optional[Sequence[str]] = None,
    ignore_static_assets: Optional[bool] = None,
    max_entries: Optional[int] = None,
    script_name: Optional[str] = None,
    description: Optional[str] = None,
    save_script: Optional[bool] = None,
    save_cookies_to_vault: Optional[bool] = None,
    vault_session_key: Optional[str] = None,
    min_status: Optional[int] = None,
    max_status: Optional[int] = None,
    read_only: bool = False,
) -> dict[str, Any]:
    """Async agent tool wrapper controlling the Zero-Browser Script Recorder."""
    merged = _merge_record_script_tool_args(
        arguments,
        hand_id=hand_id,
        action=action,
        include_hosts=include_hosts,
        ignore_static_assets=ignore_static_assets,
        max_entries=max_entries,
        script_name=script_name,
        description=description,
        save_script=save_script,
        save_cookies_to_vault=save_cookies_to_vault,
        vault_session_key=vault_session_key,
        min_status=min_status,
        max_status=max_status,
    )
    return await async_dispatch_tool_call(
        client, "sahasra_script_record", merged, read_only=read_only
    )


__all__ = [
    "ALL_READ_ONLY_TOOL_NAMES",
    "CANONICAL_TOOL_NAMES",
    "EXTENDED_READ_ONLY_TOOL_NAMES",
    "EXTENDED_TOOL_NAMES",
    "MVP_TOOL_NAMES",
    "PHASE456_TOOL_NAMES",
    "READ_ONLY_TOOL_NAMES",
    "async_dispatch_tool_call",
    "async_record_script_tool",
    "async_run_script_tool",
    "dispatch_tool_call",
    "get_anthropic_tool_schemas",
    "get_mcp_tool_descriptors",
    "get_openai_tool_schemas",
    "normalize_action_step",
    "record_script_tool",
    "run_script_tool",
]
