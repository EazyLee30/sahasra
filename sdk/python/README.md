# `sahasra-sdk` (Official Python SDK)

Zero-dependency official Python 3.10+ SDK for the **Sahasra Control Plane** (`sahasrad`).

- **Zero external runtime dependencies** — built strictly on the Python 3.10+ standard library (`http.client`, `socket`, `ssl`, `urllib.parse`, `json`, `dataclasses`, `asyncio`). No `httpx`, `requests`, `pydantic`, or `websockets` required.
- **Native Unix Domain Socket & HTTP/HTTPS transport** — talks directly to `~/.sahasra/sahasrad.sock` over `AF_UNIX` or to remote/debug HTTP(S) control planes with optional `Authorization: Bearer <token>`.
- **Full Sync & Async APIs** — symmetrical `SahasraClient` and `AsyncSahasraClient` covering every `/v1` endpoint across Phases 1–7 (Browser, CLI, API, MCP, and Desktop Hands, Multi-Engine Matrix, L3 Isolation, Hash-Chained Audit Export, DAG Resume, Commercial Licensing, Team RBAC, and Cloud Hybrid Fleet), returning typed `@dataclass` DTOs.
- **Built-in RFC 6455 WebSocket Client** — streams live `/v1/events` (`DaemonEvent`) and `/v1/hands/{id}/stream` (`ScreencastWireFrame`) over both TCP (`ws://` / `wss://`) and Unix Domain Sockets (`AF_UNIX`) with automatic `PING`/`PONG` handling and fragmented-frame reassembly.
- **AI Agent Framework Adapters** — out-of-the-box schemas and sync/async dispatchers for **OpenAI Agents SDK**, **LangGraph**, **CrewAI**, **AutoGen**, **Anthropic Claude**, and **MCP**, aligned with Sahasra's 14 canonical MCP tools (plus 9 optional extended tools and `read_only=True` policy enforcement).

---

## Installation

Install directly from this repository (editable or standard):

```sh
pip install -e sdk/python
```

Or run with zero installation step by adding `sdk/python` to `PYTHONPATH`:

```sh
PYTHONPATH=sdk/python python3 -c "import sahasra_sdk; print(sahasra_sdk.__version__)"
```

Requires **Python 3.10+**.

---

## Transport Resolution & Environment Variables

Both `SahasraClient` and `AsyncSahasraClient` automatically resolve how to reach `sahasrad` in the following strict precedence order:

| Priority | Source | Example | Transport |
| :--- | :--- | :--- | :--- |
| 1 | Explicit `socket_path=` argument | `SahasraClient(socket_path="/tmp/sahasrad.sock")` | Unix Domain Socket (`AF_UNIX`) |
| 2 | Explicit `base_url=` argument | `SahasraClient(base_url="http://127.0.0.1:8787")` | HTTP / HTTPS |
| 3 | `SAHASRA_SOCKET` env var | `SAHASRA_SOCKET=/run/sahasrad.sock` | Unix Domain Socket (`AF_UNIX`) |
| 4 | `SAHASRA_BASE_URL` env var | `SAHASRA_BASE_URL=https://cp.internal:8443` | HTTP / HTTPS |
| 5 | `SAHASRA_DEBUG_HTTP` env var | `SAHASRA_DEBUG_HTTP=127.0.0.1:8787` or `http://127.0.0.1:8787` | HTTP / HTTPS |
| 6 | `SAHASRA_HOME` env var | `SAHASRA_HOME=/var/lib/sahasra` → `$SAHASRA_HOME/sahasrad.sock` | Unix Domain Socket (`AF_UNIX`) |
| 7 | Default fallback | `~/.sahasra/sahasrad.sock` | Unix Domain Socket (`AF_UNIX`) |

Common constructor options (supported by both `SahasraClient` and `AsyncSahasraClient`):

- `socket_path: Optional[str] = None`
- `base_url: Optional[str] = None`
- `bearer_token: Optional[str] = None` (attaches `Authorization: Bearer <token>`)
- `timeout: float = 30.0` (seconds)
- `headers: Optional[Mapping[str, str]] = None` (additional default headers)

---

## Quick Start

### Synchronous (`SahasraClient`)

```python
from sahasra_sdk import (
    SahasraClient,
    act_click,
    act_type,
    act_wait_ms,
)

# Connects to ~/.sahasra/sahasrad.sock by default (or SAHASRA_SOCKET / SAHASRA_BASE_URL).
with SahasraClient() as client:
    health = client.health()
    print(health.status, health.edition, health.active_hands)

    hand = client.create_hand(
        "research",
        enclave="default",
        url="https://example.com",
        engine_mode="full",
        interaction_mode="headless",
    )

    snap = client.snapshot(hand.hand_id, mode="full")
    print(snap.text)

    client.batch(
        hand.hand_id,
        [
            act_type("@h1:e2", "sahasra", submit=True),
            act_wait_ms(250),
            act_click("@h1:e7"),
        ],
    )

    client.delete_hand(hand.hand_id)
```

### Asynchronous (`AsyncSahasraClient`)

```python
import asyncio
from sahasra_sdk import AsyncSahasraClient

async def main() -> None:
    async with AsyncSahasraClient(
        base_url="http://127.0.0.1:8787",
        bearer_token="dev-token",
        timeout=15.0,
    ) as client:
        health, governor = await asyncio.gather(
            client.health(),
            client.get_governor_status(),
        )
        print(f"Daemon={health.status} RAM={governor.used_mb}/{governor.limit_mb} MiB")

        hand = await client.create_hand("async-worker", url="https://example.com")
        try:
            snap = await client.snapshot(hand.hand_id, mode="full")
            print(f"Captured {len(snap.nodes)} interactive nodes at rev={snap.rev}")
        finally:
            await client.delete_hand(hand.hand_id)

asyncio.run(main())
```

---

## Guarded browser actions

Use a live Chromium Hand and a recent full snapshot. Keep the canonical Hand ID and a fresh operation ID for each attempt. Both the sync and async clients expose `execute` and `get_operation`.

```python
from uuid import uuid4
from sahasra_sdk import ExecuteRequest, act_fill, act_wait_for_value

operation_id = uuid4().hex
result = client.execute(hand_id, ExecuteRequest(
    actions=[
        act_fill(handle, "1234", normalization="digits"),
        act_wait_for_value(handle, "12 34", stable_ms=100, timeout_ms=2000),
    ],
    operation_id=operation_id, if_rev=snapshot.rev,
    return_diff=True, expected_rev=snapshot.rev, return_snapshot=True,
))
print(result.execution.outcome, result.diff)
```

Use `if_rev`, `if_url` or `if_tab_id` for preconditions. `expected_rev` only selects the baseline for the diff. `act_fill` requires exact text by default. Use `normalization="digits"` for a field that reformats ASCII digits. A right click uses `act_click(handle, button="right")`. Only primary clicks accept `modifiers`.

After an interrupted write, inspect `client.get_operation(hand_id, operation_id)` and the current page before deciding what to do. A failed step can have side effects. An API error may carry `exc.execution`. A confirmed predicate describes the observed UI. The server must support `/execute` for guarded writes and combined action diffs. The SDK never falls back to a second write.

The Python tool adapter preserves the structured `diff` dictionary for ordinary `hand_act` and `hand_batch` calls with `return_diff=True`. The lower-level `execute` API returns diff text and can additionally return the complete snapshot when both `return_snapshot` and `return_diff` are true. Read an existing attempt with `hand_inspect`, setting `kind="operation"` and `operation_id`.

## Phase 4–7 & v0.2 Control-Plane Workflows

```python
from sahasra_sdk import (
    ApiRequestSpec,
    SahasraClient,
    desktop_list_windows,
)

with SahasraClient(base_url="http://127.0.0.1:8787") as client:
    # 1. Hibernate & Wake with Session Resume checkpoint recovery
    hib = client.hibernate_hand("h1", reason="idle-reclaim")
    print(hib.state, hib.rss_mb, hib.checkpoint_saved)

    resumed = client.resume("h1", human_note="continuing workflow")
    print(resumed.state, resumed.restored_from_checkpoint)

    # 2. Live Eco <-> Full engine migration & Multi-Engine Capability Matrix
    matrix = client.get_engine_matrix()
    print(matrix.default_full_engine, matrix.default_eco_engine, len(matrix.entries))

    report = client.migrate_hand("h1", "full", reason="needs-webgl")
    print(report.from_mode, "->", report.to_mode, report.cookies_migrated, report.warnings)

    # 3. Hybrid Browser + CLI Workflow DAG with human approval gate & resume
    dag = client.start_dag_run(
        "checkout-review",
        nodes=[
            {"id": "open", "kind": "browser", "enclave": "default", "url": "https://example.com"},
            {
                "id": "approve",
                "kind": "approval_gate",
                "depends_on": ["open"],
                "prompt": "Approve checkout submission?",
                "required_reviewers": 1,
            },
        ],
        concurrency=4,
    )
    if dag.pending_gates:
        client.approve_dag_node(
            dag.run_id,
            "approve",
            approved=True,
            reviewer="alice",
            note="Verified order total",
        )
        client.resume_dag_run(dag.run_id, concurrency=4)

    # 4. Multi-Cursor semantic broadcast
    client.create_multicursor_group(
        "h1",
        [
            {"hand_id": "h2", "vars": {"user": "alice"}},
            {"hand_id": "h3", "vars": {"user": "bob"}},
        ],
        group_id="sync-1",
    )
    receipt = client.broadcast_multicursor(
        "sync-1",
        {
            "kind": "type",
            "target": {"role": "textbox", "name": "Email"},
            "text_template": "{{user}}@{{domain}}",
        },
        extra_vars={"domain": "example.com"},
    )
    print(receipt.delivered, receipt.skipped, receipt.failed)

    # 5. Enclave Isolation Preflight, L3 Plan, Proxy & Hash-Chained Audit Export
    iso = client.get_enclave_isolation("default")
    print(iso.isolation_level, iso.host_capabilities.backend, len(iso.preflight.items))

    proxy = client.start_enclave_proxy("default", routing_mode="proxy")
    print(proxy.running, proxy.listen_addr)
    client.stop_enclave_proxy("default")

    audit_export = client.export_audit(format="jsonl", enclave="default", limit=100)
    print(audit_export.count, audit_export.chain_valid, audit_export.head_hash)

    # 6. Multi-Kind Hands: ApiHand (REST/GraphQL), McpHand, and Supervised DesktopHand
    api_resp = client.invoke_api_hand(
        ApiRequestSpec(method="GET", url="https://api.example.com/v1/status"),
        enclave="default",
    )
    print(api_resp.status_code, api_resp.body_json)

    mcp_resp = client.call_mcp_hand(
        "search_docs",
        {"query": "enclave"},
        enclave="default",
        mock=True,
    )
    print(mcp_resp.tool_name, mcp_resp.is_error, mcp_resp.content)

    desk_resp = client.run_desktop_action(
        desktop_list_windows(),
        enclave="default",
        use_mock=True,
    )
    print(desk_resp.action_kind, len(desk_resp.windows))

    # 7. Commercial Licensing, Team RBAC & Cloud Hybrid Fleet
    verified = client.verify_license("SAHASRA-LIC-V1-...")
    if verified.valid:
        client.activate_license("SAHASRA-LIC-V1-...")

    rbac = client.get_rbac_status()
    if rbac.enabled:
        minted = client.mint_rbac_token("ci-runner", "operator", ttl_secs=3600)
        print(minted.token_id, minted.role)  # repr() automatically redacts minted.token

    client.register_fleet_node(
        node_id="cloud-us-east-1a",
        region="us-east-1",
        endpoint_url="https://node-1a.fleet.internal:8443",
        total_ram_mb=16384,
        max_hands=32,
        supported_engines=["chromium", "obscura"],
    )
    fleet = client.get_fleet_snapshot()
    decision = client.plan_fleet_placement(
        512,
        enclave="default",
        mode="cloud_on_pressure",
        preferred_region="us-east-1",
    )
    print(fleet.total_nodes, decision.target, decision.selected_node_id)
    client.remove_fleet_node("cloud-us-east-1a")

    # 8. Human Takeover interactive pointer/keyboard input & RAM Governor
    client.takeover("h1", reason="Complete MFA prompt")
    client.send_hand_input("h1", {"kind": "pointer", "event": "down", "x": 320.0, "y": 240.0, "button": "left"})
    client.send_hand_input("h1", {"kind": "key", "event": "down", "key": "Enter"})
    gov = client.enforce_governor(dry_run=True)
    print(gov.watermark_before, gov.evicted_hands)
```

---

## Real-Time WebSocket Events & Screencast Streaming

The SDK ships a pure-stdlib RFC 6455 WebSocket client (`WebSocketClient` / `AsyncWebSocketClient`) that works identically over `ws://`, `wss://`, and Unix Domain Sockets (`AF_UNIX`).

### Subscribe to Control-Plane Events (`/v1/events`)

Supported `DaemonEvent` types:
`hand_state_changed`, `cursor_moved`, `screencast_frame`, `takeover_requested`, `ram_pressure_warning`, `audit_logged`.

```python
import asyncio
from sahasra_sdk import AsyncSahasraClient

async def watch_events() -> None:
    async with AsyncSahasraClient() as client:
        async for event in client.subscribe_events(
            topics=["hand", "takeover", "ram"],
            hand_ids=["h1"],
        ):
            if event.type == "takeover_requested":
                print(f"Takeover requested on {event.hand_id}: {event.reason}")
                break
            elif event.type == "ram_pressure_warning":
                print(f"RAM warning: {event.used_mb}/{event.limit_mb} MiB")

asyncio.run(watch_events())
```

Synchronous code can iterate `client.subscribe_events(...)` directly with a standard `for event in ...:` loop (or standalone `subscribe_events(...)` / `async_subscribe_events(...)`).

### Stream Live Hand Viewport Screencast (`/v1/hands/{id}/stream`)

```python
from sahasra_sdk import SahasraClient

with SahasraClient() as client:
    for frame in client.stream_hand_screencast(
        "h1",
        fps=15,
        quality=75,
        max_width=1280,
        max_height=720,
    ):
        print(f"Frame #{frame.seq}: {frame.width}x{frame.height} ({frame.format})")
        if frame.seq >= 10:
            break
```

---

## AI Agent Framework Integration

Use `sahasra_sdk.tools` to connect any LLM agent framework to Sahasra in 3 lines — with zero third-party SDK dependencies.

### OpenAI / LangGraph / AutoGen / CrewAI

```python
from sahasra_sdk import (
    SahasraClient,
    dispatch_tool_call,
    get_openai_tool_schemas,
)

tools = get_openai_tool_schemas()  # 14 canonical Sahasra MCP tools

# Pass `tools` to OpenAI Responses/Chat Completions, LangGraph ToolNode, CrewAI, or AutoGen.
# When the model emits a tool_call (name + JSON string or dict arguments):
with SahasraClient() as client:
    output = dispatch_tool_call(
        client,
        tool_call.function.name,
        tool_call.function.arguments,  # dict OR raw JSON string
    )
    print(output)  # {"tool": "...", "result": ...} (always JSON-serializable)
```

### Anthropic Claude (`messages.create(tools=...)`)

```python
from sahasra_sdk import (
    AsyncSahasraClient,
    async_dispatch_tool_call,
    get_anthropic_tool_schemas,
)

tools = get_anthropic_tool_schemas(read_only=True)  # strict read-only subset

async def handle_claude_tool_use(block) -> dict:
    async with AsyncSahasraClient() as client:
        return await async_dispatch_tool_call(
            client,
            block.name,
            block.input,
            read_only=True,  # mutating calls raise SahasraApiError("POLICY_DENIED", http_status=403)
        )
```

### MCP Tool Descriptors (`tools/list`)

```python
from sahasra_sdk import get_mcp_tool_descriptors

canonical = get_mcp_tool_descriptors()                                    # 14 canonical MCP tools
extended = get_mcp_tool_descriptors(include_extended=True)                # 14 canonical + 9 extended tools
read_only = get_mcp_tool_descriptors(read_only=True)                      # 3 read-only canonical tools
read_only_all = get_mcp_tool_descriptors(read_only=True, include_extended=True)  # 8 read-only tools total
```

### Agent Tool Catalog

| Tool Name | Category | Read-Only | Underlying Client Call |
| :--- | :--- | :---: | :--- |
| `hand_create` | Canonical MCP | No | `create_hand(...)` |
| `hand_list` | Canonical MCP | **Yes** | `list_hands(...)` |
| `hand_navigate` | Canonical MCP | No | `navigate(...)` |
| `hand_snapshot` | Canonical MCP | **Yes** | `snapshot(...)` |
| `hand_act` | Canonical MCP | No | `act(...)` or `execute(...)` for guards and diffs |
| `hand_batch` | Canonical MCP | No | `batch(...)` or `execute(...)` for guards and diffs |
| `swarm_run` | Canonical MCP | No | `start_swarm_run(...)` |
| `swarm_status` | Canonical MCP | **Yes** | `get_swarm_run(...)` |
| `hand_request_takeover` | Canonical MCP | No | `takeover(...)` |
| `hand_close` | Canonical MCP | No | `delete_hand(...)` or `hibernate_hand(...)` when `mode="hibernate"` |
| `hand_hibernate` | Canonical MCP (Phase 4–6) | No | `hibernate_hand(...)` |
| `hand_migrate` | Canonical MCP (Phase 4–6) | No | `migrate_hand(...)` |
| `dag_run` | Canonical MCP (Phase 4–6) | No | `start_dag_run(...)` |
| `dag_approve` | Canonical MCP (Phase 4–6) | No | `approve_dag_node(...)` |
| `hand_resume` | Extended (`include_extended=True`) | No | `resume(...)` |
| `governor_status` | Extended (`include_extended=True`) | **Yes** | `get_governor_status()` |
| `governor_enforce` | Extended (`include_extended=True`) | No | `enforce_governor(...)` |
| `hand_send_input` | Extended (`include_extended=True`) | No | `send_hand_input(...)` |
| `enclave_list` | Extended (`include_extended=True`) | **Yes** | `list_enclaves()` |
| `sahasra_engines_matrix` | Extended (`include_extended=True`) | **Yes** | `get_engine_matrix()` |
| `sahasra_audit_export` | Extended (`include_extended=True`) | **Yes** | `export_audit(format=..., enclave=..., limit=...)` |
| `sahasra_api_invoke` | Extended (`include_extended=True`) | No | `invoke_api_hand(...)` |
| `sahasra_fleet_status` | Extended (`include_extended=True`) | **Yes** | `get_fleet_snapshot()` |

---

## Complete `/v1` Endpoint Matrix

All methods below are available on both `SahasraClient` (sync) and `AsyncSahasraClient` (`async def`).

| Method | Endpoint | Return Type |
| :--- | :--- | :--- |
| `health()` | `GET /v1/health` | `HealthResponse` |
| `license()` | `GET /v1/license` | `LicenseStatusResponse` |
| `activate_license(license_key)` | `POST /v1/license/activate` | `LicenseStatusResponse` |
| `verify_license(license_key)` | `POST /v1/license/verify` | `LicenseVerifyResponse` |
| `get_engine_matrix()` | `GET /v1/engines` | `EngineMatrixReport` |
| `list_enclaves()` | `GET /v1/enclaves` | `list[EnclaveConfig]` |
| `get_enclave_isolation(enclave)` | `GET /v1/enclaves/{name}/isolation` | `EnclaveIsolationReport` |
| `start_enclave_proxy(enclave, ...)` | `POST /v1/enclaves/{name}/proxy/start` | `EnclaveProxyStatus` |
| `stop_enclave_proxy(enclave)` | `POST /v1/enclaves/{name}/proxy/stop` | `EnclaveProxyStatus` |
| `get_enclave_proxy_status(enclave)` | `GET /v1/enclaves/{name}/proxy/status` | `EnclaveProxyStatus` |
| `list_hands(state=..., enclave=..., include_hibernated=...)` | `GET /v1/hands` | `list[HandSummary]` |
| `create_hand(name, ...)` | `POST /v1/hands` | `HandSummary` |
| `get_hand(hand_id)` | `GET /v1/hands/{id}` | `HandSummary` |
| `delete_hand(hand_id)` | `DELETE /v1/hands/{id}` | `HandSummary` |
| `navigate(hand_id, url=..., action=...)` | `POST /v1/hands/{id}/navigate` | `NavigateResponse` |
| `snapshot(hand_id, mode=..., since_rev=..., max_nodes=..., include_text=..., selector=...)` | `POST /v1/hands/{id}/snapshot` | `SnapshotResponse` |
| `act(hand_id, actions)` | `POST /v1/hands/{id}/act` | `ActResponse` |
| `batch(hand_id, actions)` | `POST /v1/hands/{id}/batch` | `ActResponse` |
| `execute(hand_id, request)` | `POST /v1/hands/{id}/execute` | `ExecuteResponse` |
| `get_operation(hand_id, operation_id)` | `GET /v1/hands/{id}/operations/{operation_id}` | `ExecutionProgress` |
| `console_logs(hand_id, level=..., limit=..., clear=...)` | `GET /v1/hands/{id}/console` | `ConsoleLogResponse` |
| `network_logs(hand_id, status_min=..., url_contains=..., failed_only=..., limit=..., clear=...)` | `GET /v1/hands/{id}/network` | `NetworkLogResponse` |
| `capture_screenshot(hand_id, full_page=..., format=..., quality=..., selector=...)` / `screenshot(...)` | `POST /v1/hands/{id}/screenshot` | `ScreenshotResponse` |
| `takeover(hand_id, reason=...)` | `POST /v1/hands/{id}/takeover` | `TakeoverResponse` |
| `resume(hand_id, human_note=..., snapshot=...)` | `POST /v1/hands/{id}/resume` | `ResumeResponse` |
| `hibernate_hand(hand_id, reason=...)` | `POST /v1/hands/{id}/hibernate` | `HibernateResponse` |
| `migrate_hand(hand_id, target_mode, target_engine=..., reason=...)` | `POST /v1/hands/{id}/migrate` | `MigrationReport` |
| `send_hand_input(hand_id, payload)` | `POST /v1/hands/{id}/input` | `HumanInputResponse` |
| `invoke_api_hand(request, enclave=..., hand_id=...)` | `POST /v1/hands/api/invoke` | `ApiResponseResult` |
| `call_mcp_hand(tool_name, arguments=..., ...)` | `POST /v1/hands/mcp/call` | `McpToolCallResult` |
| `run_desktop_action(action, enclave=..., hand_id=..., approved=..., use_mock=...)` | `POST /v1/hands/desktop/action` | `DesktopActionResult` |
| `stream_hand_screencast(hand_id, fps=..., quality=..., ...)` | `WS /v1/hands/{id}/stream` | `Iterator` / `AsyncIterator[ScreencastWireFrame]` |
| `get_governor_status()` | `GET /v1/governor/status` | `RamGovernorStatus` |
| `enforce_governor(dry_run=..., force_target_mb=...)` | `POST /v1/governor/enforce` | `RamGovernorEnforceResponse` |
| `start_swarm_run(tasks, concurrency=..., enclave=...)` | `POST /v1/swarms` | `SwarmRunStatus` |
| `list_swarm_runs()` | `GET /v1/swarms` | `list[SwarmRunStatus]` |
| `get_swarm_run(swarm_id)` | `GET /v1/swarms/{id}` | `SwarmRunStatus` |
| `start_dag_run(name, nodes, concurrency=..., enclave=...)` | `POST /v1/dags/runs` | `DagRunSummary` |
| `list_dag_runs()` | `GET /v1/dags/runs` | `list[DagRunSummary]` |
| `get_dag_run(run_id)` | `GET /v1/dags/runs/{id}` | `DagRunSummary` |
| `approve_dag_node(run_id, node_id, approved=..., reviewer=..., note=...)` | `POST /v1/dags/runs/{id}/approve` | `DagRunSummary` |
| `resume_dag_run(run_id, concurrency=...)` | `POST /v1/dags/runs/{id}/resume` | `DagRunSummary` |
| `create_multicursor_group(leader, followers=..., ...)` | `POST /v1/multicursor/groups` | `MultiCursorGroupInfo` |
| `list_multicursor_groups()` | `GET /v1/multicursor/groups` | `list[MultiCursorGroupInfo]` |
| `broadcast_multicursor(group_id, action, ...)` | `POST /v1/multicursor/groups/{id}/broadcast` | `MultiCursorBroadcastSummary` |
| `list_audit(limit=..., enclave=..., hand_id=...)` | `GET /v1/audit` | `list[AuditRecord]` |
| `export_audit(format=..., enclave=..., limit=...)` | `GET /v1/audit/export` | `AuditExportResponse` |
| `get_rbac_status()` | `GET /v1/rbac/status` | `RbacStatusResponse` |
| `mint_rbac_token(principal, role=..., allowed_enclaves=..., ttl_secs=...)` | `POST /v1/rbac/tokens` | `MintTokenResponse` |
| `get_fleet_snapshot()` | `GET /v1/fleet/nodes` | `FleetSnapshot` |
| `register_fleet_node(node, ...)` | `POST /v1/fleet/nodes` | `CloudNodeSpec` |
| `remove_fleet_node(node_id)` | `DELETE /v1/fleet/nodes/{id}` | `RemoveFleetNodeResponse` |
| `plan_fleet_placement(estimated_ram_mb, enclave=..., mode=..., preferred_region=...)` | `POST /v1/fleet/plan` | `FleetPlacementDecision` |
| `subscribe_events(topics=..., hand_ids=...)` | `WS /v1/events` | `Iterator` / `AsyncIterator[DaemonEvent]` |
| `shutdown_daemon(reason=..., force=...)` | `POST /v1/shutdown` | `ShutdownResponse` |

---

## Error Handling (`SahasraApiError`)

Every control-plane error, non-101 WebSocket rejection, transport timeout, or malformed envelope raises `SahasraApiError` (a subclass of `SahasraError`) carrying structured metadata:

```python
from sahasra_sdk import SahasraApiError, SahasraClient

with SahasraClient() as client:
    try:
        client.get_hand("missing-hand")
    except SahasraApiError as err:
        print(err.code)        # e.g. "HAND_NOT_FOUND"
        print(err.http_status) # e.g. 404
        print(err.request_id)  # from envelope meta.request_id or X-Request-Id header
        print(err.retryable)   # bool
        print(err.hint)        # actionable remediation hint (if provided)
        print(err.message)     # human-readable error message
        print(err.details)     # optional structured details
```

The exported `ERROR_CODES` tuple lists the wire codes. For guarded writes, inspect `err.execution` for the completed prefix, the failed step and the evidence. The daemon reports `PRECONDITION_FAILED` before dispatch, `VALUE_MISMATCH` on a field mismatch and `CONFIRMATION_FAILED` when expected evidence never appears. An existing operation ID yields `OPERATION_CONFLICT`. An unknown record yields `OPERATION_NOT_FOUND`.

---

## Testing & Verification

All tests run using Python's built-in `unittest` module with zero external packages:

```sh
# Bytecode / syntax check across the entire Python SDK
python3 -m compileall -q sdk/python

# Run full sync, async, UDS, RFC 6455 WebSocket, and AI agent tool suites
PYTHONPATH=sdk/python python3 -m unittest discover -s sdk/python/tests -v

# Verify quickstart example offline schema export
python3 sdk/python/examples/quickstart.py --print-schemas
```

For a live browser check, use Python 3.10+, Bun, Chrome and a prebuilt release daemon on a host with Unix sockets. This runs all three client paths against an isolated temporary profile and a loopback fixture.

```sh
python3 -B scripts/tests/test_browser_sdks.py --bin-dir target/release
```
