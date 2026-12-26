"""Request detail routing for Python clients and their hand_inspect dispatcher."""

from pathlib import Path
import sys
import unittest
from unittest import mock

sys.path.insert(0, str(Path(__file__).resolve().parent.parent))

from sahasra_sdk import AsyncSahasraClient, SahasraClient, SahasraApiError
from sahasra_sdk.tools import async_dispatch_tool_call, dispatch_tool_call


DETAIL = {
    "hand_id": "h1",
    "entry": {"request_id": "42.1", "method": "GET", "url": "http://localhost/fixture"},
    "request_headers": {"accept": "application/json"},
    "response_headers": {"content-type": "application/json"},
    "body": {"status": "unavailable", "reason": "not_retained"},
}
ARGS = {"hand_id": "h1", "kind": "network", "request_id": "42.1", "include_body": True}
PATH = "/v1/hands/h1/network/detail"


class NetworkDetailTests(unittest.IsolatedAsyncioTestCase):
    def test_sync_client_and_read_only_tool(self) -> None:
        with SahasraClient(base_url="http://127.0.0.1:1") as client:
            with mock.patch.object(client._transport, "request", return_value=DETAIL) as request:
                response = client.network_detail("h1", "42.1")
                self.assertEqual(response.body.reason, "not_retained")
                request.assert_called_once_with(
                    "GET", PATH, query={"request_id": "42.1", "include_body": False}
                )
                result = dispatch_tool_call(client, "hand_inspect", ARGS, read_only=True)
                self.assertEqual(result["result"]["body"], DETAIL["body"])
                request.assert_called_with(
                    "GET", PATH, query={"request_id": "42.1", "include_body": True}
                )
                with self.assertRaises(SahasraApiError):
                    dispatch_tool_call(
                        client, "hand_inspect", {**ARGS, "limit": 2}, read_only=True
                    )
                self.assertEqual(request.call_count, 2)

    async def test_async_read_only_tool(self) -> None:
        async with AsyncSahasraClient(base_url="http://127.0.0.1:1") as client:
            with mock.patch.object(client._transport, "request", return_value=DETAIL) as request:
                result = await async_dispatch_tool_call(client, "hand_inspect", ARGS, read_only=True)
                self.assertEqual(result["result"]["entry"]["request_id"], "42.1")
                request.assert_awaited_once_with(
                    "GET", PATH, query={"request_id": "42.1", "include_body": True}
                )
