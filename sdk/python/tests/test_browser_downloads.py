"""Controlled download transport, metadata events and MCP scope."""

from pathlib import Path
import sys
import unittest
from unittest.mock import AsyncMock, Mock

sys.path.insert(0, str(Path(__file__).resolve().parent.parent))

from sahasra_sdk import (  # noqa: E402
    AsyncSahasraClient,
    SahasraApiError,
    SahasraClient,
    async_dispatch_tool_call,
    dispatch_tool_call,
    parse_daemon_event,
)


DOWNLOAD = {
    "download_id": "opaque-id",
    "state": "completed",
    "suggested_name": "display.bin",
    "received_bytes": 4,
    "total_bytes": 4,
    "reason": None,
}
CONTENT = {"byte_len": 4, "data_b64": "AP8NCg=="}


class TestBrowserDownloads(unittest.IsolatedAsyncioTestCase):
    def test_sync_downloads_and_read_only_metadata(self):
        client = SahasraClient(base_url="http://127.0.0.1:8080")
        client._transport.request = Mock(side_effect=[
            DOWNLOAD, {"hand_id": "h1", "entries": [DOWNLOAD]}, CONTENT, {**CONTENT, "byte_len": 3},
        ])
        args = {"hand_id": "h1", "action": "download_enable", "url": "http://127.0.0.1:8080/file"}
        with self.assertRaises(SahasraApiError):
            dispatch_tool_call(client, "hand_act", args, read_only=True)
        client._transport.request.assert_not_called()
        self.assertEqual(dispatch_tool_call(client, "hand_act", args)["result"], DOWNLOAD)
        client._transport.request.assert_called_with(
            "POST", "/v1/hands/h1/downloads", body={"action": "enable", "url": args["url"]},
        )
        self.assertEqual(
            dispatch_tool_call(client, "hand_inspect", {"hand_id": "h1", "kind": "downloads"}, read_only=True)["result"],
            {"hand_id": "h1", "entries": [DOWNLOAD]},
        )
        self.assertEqual(client.browser_download_content("h1", "opaque-id"), b"\0\xff\r\n")
        with self.assertRaises(SahasraApiError):
            client.browser_download_content("h1", "opaque-id")

    async def test_async_control_and_download_event(self):
        client = AsyncSahasraClient(base_url="http://127.0.0.1:8080")
        entry = {**DOWNLOAD, "state": "canceled", "reason": "operator_canceled"}
        client._transport.request = AsyncMock(side_effect=[entry, DOWNLOAD, CONTENT])
        canceled = await async_dispatch_tool_call(
            client, "hand_act", {"hand_id": "h1", "action": "download_cancel", "ref": "opaque-id"},
        )
        self.assertEqual(canceled["result"], entry)
        client._transport.request.assert_awaited_with(
            "POST", "/v1/hands/h1/downloads", body={"action": "cancel", "download_id": "opaque-id"},
        )
        self.assertEqual((await client.browser_download_status("h1", "opaque-id")).state, "completed")
        self.assertEqual(await client.browser_download_content("h1", "opaque-id"), b"\0\xff\r\n")
        event = {
            "type": "hand_download_changed", "hand_id": "h1",
            "timestamp": "2026-01-01T00:00:00Z", "download": entry,
        }
        self.assertEqual(parse_daemon_event(event).to_dict(), event)
