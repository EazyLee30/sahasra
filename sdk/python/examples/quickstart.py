#!/usr/bin/env python3
"""Sahasra Official Python SDK Quickstart.

Demonstrates:
1. Synchronous `SahasraClient` (UDS or HTTP/HTTPS + Bearer auth)
2. Asynchronous `AsyncSahasraClient` (`asyncio`)
3. Real-time RFC 6455 WebSocket streaming (`/v1/events` and `/v1/hands/{id}/stream`)
4. 3-line AI Agent integration (OpenAI / LangGraph / AutoGen / CrewAI / Anthropic / MCP)

Usage:
    # Inspect agent tool schemas offline (no running daemon required)
    python3 sdk/python/examples/quickstart.py --print-schemas

    # Run against the default local Unix Domain Socket (~/.sahasra/sahasrad.sock)
    python3 sdk/python/examples/quickstart.py --mode sync

    # Run against an HTTP control plane endpoint
    python3 sdk/python/examples/quickstart.py --base-url http://127.0.0.1:8787 --mode all
"""

from __future__ import annotations

import argparse
import asyncio
import json
import os
from pathlib import Path
import sys
from typing import Optional

# Allow running directly from a source checkout without prior `pip install`.
_SDK_ROOT = Path(__file__).resolve().parents[1]
if str(_SDK_ROOT) not in sys.path:
    sys.path.insert(0, str(_SDK_ROOT))

from sahasra_sdk import (  # noqa: E402
    AsyncSahasraClient,
    SahasraApiError,
    SahasraClient,
    act_click,
    act_type,
    act_wait_ms,
    async_dispatch_tool_call,
    dispatch_tool_call,
    get_anthropic_tool_schemas,
    get_mcp_tool_descriptors,
    get_openai_tool_schemas,
)


def print_tool_catalog_summary() -> None:
    """Print available AI Agent tool schemas across OpenAI, Anthropic, and MCP formats."""
    openai_tools = get_openai_tool_schemas()
    anthropic_ro = get_anthropic_tool_schemas(read_only=True)
    mcp_extended = get_mcp_tool_descriptors(include_extended=True)

    print(f"OpenAI / LangGraph canonical tools : {len(openai_tools)}")
    print(f"Anthropic read-only tools          : {len(anthropic_ro)}")
    print(f"MCP canonical + extended tools     : {len(mcp_extended)}")
    print("\nSample OpenAI function schema (hand_act):")
    hand_act_schema = next(
        t for t in openai_tools if t["function"]["name"] == "hand_act"
    )
    print(json.dumps(hand_act_schema, indent=2))


def run_sync_demo(
    *,
    socket_path: Optional[str] = None,
    base_url: Optional[str] = None,
    bearer_token: Optional[str] = None,
) -> None:
    """Walk through a complete synchronous Hand lifecycle with `SahasraClient`."""
    print("\n=== 1. Synchronous SahasraClient Demo ===")
    with SahasraClient(
        socket_path=socket_path,
        base_url=base_url,
        bearer_token=bearer_token,
        timeout=15.0,
    ) as client:
        health = client.health()
        print(
            f"Daemon status={health.status} version={health.version} "
            f"edition={health.edition} hands={health.active_hands} "
            f"ram={health.total_rss_mb}/{health.max_ram_mb} MiB"
        )

        enclaves = client.list_enclaves()
        print(f"Configured enclaves: {[e.enclave.name for e in enclaves]}")

        hand = client.create_hand(
            "quickstart-sync",
            enclave="default",
            url="https://example.com",
            engine_mode="full",
            interaction_mode="headless",
        )
        print(f"Created hand {hand.hand_id} (state={hand.state}, url={hand.url})")

        try:
            snap = client.snapshot(hand.hand_id, mode="full", max_nodes=32)
            print(
                f"Snapshot rev={snap.rev} title={snap.title!r} nodes={len(snap.nodes)}"
            )

            # Batch atomic interactions in a single round-trip if interactive nodes exist.
            if snap.nodes:
                first_handle = snap.nodes[0].handle
                batch_resp = client.batch(
                    hand.hand_id,
                    [
                        act_wait_ms(50),
                        act_click(first_handle),
                    ],
                )
                print(
                    f"Batch applied={batch_resp.applied} rev={batch_resp.snapshot_rev}"
                )

            # Hibernate to reclaim RAM, then wake with checkpoint recovery.
            hibernated = client.hibernate_hand(hand.hand_id, reason="quickstart-demo")
            print(
                f"Hibernated {hibernated.hand_id}: state={hibernated.state} "
                f"checkpoint_saved={hibernated.checkpoint_saved}"
            )

            resumed = client.resume(hand.hand_id, human_note="waking for demo")
            print(
                f"Resumed {resumed.hand_id}: state={resumed.state} "
                f"restored_from_checkpoint={resumed.restored_from_checkpoint}"
            )

            governor = client.get_governor_status()
            print(
                f"RAM Governor watermark={governor.watermark} "
                f"used={governor.used_mb}/{governor.limit_mb} MiB "
                f"({governor.utilization_pct:.1f}%)"
            )
        finally:
            closed = client.delete_hand(hand.hand_id)
            print(f"Closed hand {closed.hand_id} (state={closed.state})")


async def run_async_demo(
    *,
    socket_path: Optional[str] = None,
    base_url: Optional[str] = None,
    bearer_token: Optional[str] = None,
) -> None:
    """Demonstrate concurrent control-plane calls with `AsyncSahasraClient`."""
    print("\n=== 2. Asynchronous AsyncSahasraClient Demo ===")
    async with AsyncSahasraClient(
        socket_path=socket_path,
        base_url=base_url,
        bearer_token=bearer_token,
        timeout=15.0,
    ) as client:
        health, hands, governor = await asyncio.gather(
            client.health(),
            client.list_hands(),
            client.get_governor_status(),
        )
        print(
            f"Async health={health.status}, visible_hands={len(hands)}, "
            f"governor_watermark={governor.watermark}"
        )

        hand = await client.create_hand("quickstart-async", url="https://example.com")
        try:
            nav = await client.navigate(hand.hand_id, "https://example.org")
            print(f"Navigated {nav.hand_id} -> {nav.url} (rev={nav.snapshot_rev})")
        finally:
            await client.delete_hand(hand.hand_id)
            print(f"Closed async hand {hand.hand_id}")


async def run_websocket_demo(
    *,
    socket_path: Optional[str] = None,
    base_url: Optional[str] = None,
    bearer_token: Optional[str] = None,
) -> None:
    """Stream live `/v1/events` and `/v1/hands/{id}/stream` frames via RFC 6455 WS."""
    print("\n=== 3. Live WebSocket Events & Screencast Demo ===")
    async with AsyncSahasraClient(
        socket_path=socket_path,
        base_url=base_url,
        bearer_token=bearer_token,
        timeout=10.0,
    ) as client:
        hand = await client.create_hand(
            "quickstart-stream",
            url="https://example.com",
            interaction_mode="observe",
        )
        try:
            # Stream up to 3 screencast frames from /v1/hands/{id}/stream
            frame_count = 0
            async for frame in client.stream_hand_screencast(
                hand.hand_id,
                fps=5,
                quality=70,
                max_width=1280,
                max_height=720,
            ):
                print(
                    f"Screencast frame seq={frame.seq} {frame.width}x{frame.height} "
                    f"format={frame.format} bytes_b64={len(frame.data_base64)}"
                )
                frame_count += 1
                if frame_count >= 3:
                    break

            # Listen for one daemon event on /v1/events (with a short timeout)
            async def _read_first_event() -> None:
                async for event in client.subscribe_events(
                    topics=["hand", "takeover", "ram"],
                    hand_ids=[hand.hand_id],
                ):
                    print(f"Received DaemonEvent type={event.type}")
                    break

            try:
                await asyncio.wait_for(_read_first_event(), timeout=2.0)
            except asyncio.TimeoutError:
                print("No new daemon events arrived within 2s (stream connected cleanly).")
        finally:
            await client.delete_hand(hand.hand_id)


def run_agent_tools_demo(
    *,
    socket_path: Optional[str] = None,
    base_url: Optional[str] = None,
    bearer_token: Optional[str] = None,
) -> None:
    """Demonstrate 3-line OpenAI / LangGraph / Anthropic tool integration."""
    print("\n=== 4. AI Agent Tool Adapter Demo ===")

    # 1) Export schemas for OpenAI / LangGraph / CrewAI / AutoGen or Anthropic
    openai_tools = get_openai_tool_schemas()
    anthropic_tools = get_anthropic_tool_schemas(read_only=True)
    print(
        f"Loaded {len(openai_tools)} OpenAI tools and "
        f"{len(anthropic_tools)} read-only Anthropic tools."
    )

    with SahasraClient(
        socket_path=socket_path,
        base_url=base_url,
        bearer_token=bearer_token,
        timeout=15.0,
    ) as client:
        # 2) Dispatch an LLM tool call (accepts either dict or JSON string arguments)
        listed = dispatch_tool_call(
            client,
            "hand_list",
            '{"include_hibernated": true}',
            read_only=True,
        )
        print(f"hand_list returned {len(listed['result'])} hand(s).")

        # 3) Create -> act with shorthand -> close through the same dispatcher
        created = dispatch_tool_call(
            client,
            "hand_create",
            {"name": "agent-worker", "url": "https://example.com"},
        )
        hand_id = created["result"]["hand_id"]
        try:
            acted = dispatch_tool_call(
                client,
                "hand_act",
                {"hand_id": hand_id, "action": "wait", "ms": 25},
            )
            print(f"hand_act result: {json.dumps(acted)}")
        finally:
            dispatch_tool_call(client, "hand_close", {"hand_id": hand_id})

    # Async agent loops (e.g. LangGraph async nodes) use async_dispatch_tool_call:
    async def _async_tool_example() -> None:
        async with AsyncSahasraClient(
            socket_path=socket_path,
            base_url=base_url,
            bearer_token=bearer_token,
            timeout=15.0,
        ) as async_client:
            gov = await async_dispatch_tool_call(
                async_client,
                "governor_status",
                read_only=True,
            )
            print(f"Async governor_status watermark={gov['result']['watermark']}")

    asyncio.run(_async_tool_example())


def build_arg_parser() -> argparse.ArgumentParser:
    parser = argparse.ArgumentParser(
        description="Sahasra Official Python SDK quickstart example"
    )
    parser.add_argument(
        "--socket",
        dest="socket_path",
        default=None,
        help="Explicit Unix Domain Socket path (overrides SAHASRA_SOCKET)",
    )
    parser.add_argument(
        "--base-url",
        dest="base_url",
        default=None,
        help="Explicit HTTP/HTTPS control plane base URL (e.g. http://127.0.0.1:8787)",
    )
    parser.add_argument(
        "--token",
        dest="bearer_token",
        default=os.environ.get("SAHASRA_TOKEN"),
        help="Optional Bearer token for authenticated remote daemons",
    )
    parser.add_argument(
        "--mode",
        choices=("all", "sync", "async", "ws", "tools"),
        default="all",
        help="Which demonstration section(s) to run",
    )
    parser.add_argument(
        "--print-schemas",
        action="store_true",
        help="Print OpenAI/Anthropic/MCP tool schema summary offline and exit",
    )
    return parser


def main(argv: Optional[list[str]] = None) -> int:
    args = build_arg_parser().parse_args(argv)

    if args.print_schemas:
        print_tool_catalog_summary()
        return 0

    conn_kwargs = {
        "socket_path": args.socket_path,
        "base_url": args.base_url,
        "bearer_token": args.bearer_token,
    }

    # Reference helper builders so linters/checkers see full example usage
    _example_steps = [
        act_type("@h1:e2", "sahasra", submit=True),
        act_click("@h1:e5"),
        act_wait_ms(100),
    ]
    _ = _example_steps

    try:
        if args.mode in ("all", "sync"):
            run_sync_demo(**conn_kwargs)
        if args.mode in ("all", "async"):
            asyncio.run(run_async_demo(**conn_kwargs))
        if args.mode in ("all", "ws"):
            asyncio.run(run_websocket_demo(**conn_kwargs))
        if args.mode in ("all", "tools"):
            run_agent_tools_demo(**conn_kwargs)
    except SahasraApiError as err:
        print(
            f"Sahasra API error [{err.code}] (HTTP {err.http_status}, "
            f"request_id={err.request_id}): {err.message}",
            file=sys.stderr,
        )
        if err.hint:
            print(f"Hint: {err.hint}", file=sys.stderr)
        return 1
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
