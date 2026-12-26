"""Browser tool parity through the typed sync and async SDK clients."""

from pathlib import Path
import sys
import unittest
from unittest.mock import AsyncMock, Mock, call

sys.path.insert(0, str(Path(__file__).resolve().parent.parent))

from sahasra_sdk import (  # noqa: E402
    AsyncSahasraClient,
    SahasraApiError,
    SahasraClient,
    async_dispatch_tool_call,
    dispatch_tool_call,
    get_mcp_tool_descriptors,
)


TABS = {
    "hand_id": "h1",
    "active_tab_id": "TAB-1",
    "tabs": [{"tab_id": "TAB-1", "url": "about:blank", "title": "New tab"}],
}
PENDING = {
    "id": "Dlg-1", "kind": "prompt", "message": "Name?", "url": "http://localhost/",
    "default_prompt": "Guest", "frame_id": None,
}
NAV = {"hand_id": "h1", "url": "http://localhost/previous", "snapshot_rev": 3}


async def _sync_dispatch(*args, **kwargs):
    return dispatch_tool_call(*args, **kwargs)


CLIENTS = (
    (SahasraClient, Mock, _sync_dispatch),
    (AsyncSahasraClient, AsyncMock, async_dispatch_tool_call),
)


class TestBrowserTools(unittest.IsolatedAsyncioTestCase):
    def test_browser_tool_schemas(self):
        tools = {tool["name"]: tool["inputSchema"] for tool in get_mcp_tool_descriptors(include_extended=True)}
        actions = tools["hand_act"]["properties"]["action"]["enum"]
        self.assertTrue({"tab", "dialog", "back", "forward", "reload"} <= set(actions))
        self.assertIn("native_http_eco", tools["hand_create"]["properties"]["driver"]["enum"])
        self.assertEqual(
            tools["hand_act"]["properties"]["state"]["enum"],
            ["attached", "detached", "visible", "hidden"],
        )
        readonly = {tool["name"]: tool["inputSchema"] for tool in get_mcp_tool_descriptors(read_only=True, include_extended=True)}
        self.assertTrue({"tabs", "dialog"} <= set(readonly["hand_inspect"]["properties"]["kind"]["enum"]))
        self.assertNotIn("hand_act", readonly)

    async def test_inspect_and_resolve_tabs_and_dialogs(self):
        for factory, mock, dispatch in CLIENTS:
            with self.subTest(client=factory.__name__):
                client = factory(base_url="http://127.0.0.1:8080")
                request = mock()
                client._transport.request = request

                for kind, result in (
                    ("tabs", TABS),
                    ("dialog", {"hand_id": "h1", "pending": PENDING}),
                    ("dialog", {"hand_id": "h1", "pending": None}),
                ):
                    request.return_value = result
                    out = await dispatch(client, "hand_inspect", {"hand_id": " h1 ", "kind": kind}, read_only=True)
                    self.assertEqual(out["result"], result)
                    request.assert_called_with("GET", f"/v1/hands/h1/{kind}")

                request.return_value = TABS
                for value, arguments, body in (
                    ("open", {}, {"action": "open"}),
                    ("open", {"url": " http://localhost/new "}, {"action": "open", "url": "http://localhost/new"}),
                    ("select", {"ref": " TAB-1 "}, {"action": "select", "tab_id": "TAB-1"}),
                    ("close", {"ref": "TAB-1"}, {"action": "close", "tab_id": "TAB-1"}),
                ):
                    out = await dispatch(client, "hand_act", {"hand_id": "h1", "action": "tab", "value": value, **arguments})
                    self.assertEqual(out["result"], TABS)
                    request.assert_called_with("POST", "/v1/hands/h1/tabs", body=body)

                for decision, text in (("accept", ""), ("accept", "  λ  "), ("accept", None), ("dismiss", None)):
                    request.return_value = {"hand_id": "h1", "dialog_id": "Dlg-1", "action": decision}
                    args = {"hand_id": "h1", "action": "dialog", "ref": "Dlg-1", "value": decision}
                    body = {"dialog_id": "Dlg-1", "action": decision}
                    if text is not None:
                        args["text"] = text
                        body["text"] = text
                    out = await dispatch(client, "hand_act", args)
                    self.assertEqual(out["result"], request.return_value)
                    request.assert_called_with("POST", "/v1/hands/h1/dialog", body=body)

    async def test_invalid_arguments_and_read_only_guard_before_transport(self):
        invalid = [
            ("hand_inspect", {"kind": "tabs", "clear": True}),
            ("hand_inspect", {"kind": "dialog", "value": "accept"}),
            ("hand_inspect", {"hand_id": "../h1", "kind": "tabs"}),
            ("hand_act", {"action": "tab", "value": "switch", "ref": "TAB-1"}),
            ("hand_act", {"action": "tab", "value": "select", "handle": "TAB-1"}),
            ("hand_act", {"action": "tab", "value": "close", "ref": ""}),
            ("hand_act", {"action": "tab", "value": "open", "url": 1}),
            ("hand_act", {"action": "tab", "value": "close", "ref": "TAB-1", "url": "about:blank"}),
            ("hand_act", {"action": "dialog", "value": "accept"}),
            ("hand_act", {"action": "dialog", "value": "accept", "ref": " Dlg-1 "}),
            ("hand_act", {"action": "dialog", "value": "accept", "ref": "Dlg-1", "text": False}),
            ("hand_act", {"action": "dialog", "value": "dismiss", "ref": "Dlg-1", "text": ""}),
            ("hand_act", {"hand_id": "h1/other", "action": "dialog", "value": "accept", "ref": "Dlg-1"}),
            ("hand_act", {"action": "back", "kind": "forward"}),
            ("hand_act", {"action": "back", "expression": "history.back()"}),
            ("hand_batch", {"steps": [{"action": "back"}, {"kind": "click", "handle": "@h1:e1"}]}),
            ("hand_navigate", {"action": "reload", "url": "http://localhost/"}),
            ("hand_act", {"action": "wait_for_selector", "selector": "#x", "state": None}),
            ("hand_create", {"name": "eco trial", "engine": "eco", "driver": "unknown"}),
        ]
        for factory, mock, dispatch in CLIENTS:
            client = factory(base_url="http://127.0.0.1:8080")
            request = mock()
            client._transport.request = request
            for tool, args in invalid:
                with self.subTest(client=factory.__name__, tool=tool, args=args):
                    with self.assertRaises(SahasraApiError) as failure:
                        await dispatch(client, tool, {"hand_id": "h1", **args})
                    self.assertEqual(failure.exception.code, "INVALID_CONFIG")
            for action, value in (("tab", "open"), ("dialog", "accept")):
                with self.assertRaises(SahasraApiError) as denied:
                    await dispatch(client, "hand_act", {"hand_id": "h1", "action": action, "value": value}, read_only=True)
                self.assertEqual(denied.exception.code, "POLICY_DENIED")
            request.assert_not_called()

    async def test_native_history_selector_state_and_driver(self):
        for factory, mock, dispatch in CLIENTS:
            with self.subTest(client=factory.__name__):
                client = factory(base_url="http://127.0.0.1:8080")
                request = mock(return_value=NAV)
                client._transport.request = request
                for tool, args, verb in (
                    ("hand_act", {"action": "back"}, "back"),
                    ("hand_batch", {"steps": [{"kind": "forward"}]}, "forward"),
                    ("hand_navigate", {"action": "reload"}, "reload"),
                ):
                    out = await dispatch(client, tool, {"hand_id": "h1", **args})
                    self.assertEqual(out["result"]["snapshot_rev"], 3)
                    if tool != "hand_navigate":
                        self.assertEqual(out["result"]["applied"], 1)
                    request.assert_called_with("POST", "/v1/hands/h1/navigate", body={"action": verb})

                request.side_effect = [NAV, {**NAV, "mode": "diff", "rev": 4}]
                await dispatch(client, "hand_act", {
                    "hand_id": "h1", "action": "back", "return_diff": True,
                    "expected_rev": 3, "include_text": True, "include_iframes": True,
                })
                self.assertEqual(request.call_args_list[-2:], [
                    call("POST", "/v1/hands/h1/navigate", body={"action": "back"}),
                    call("POST", "/v1/hands/h1/snapshot", body={
                        "mode": "diff", "since_rev": 3, "include_text": True, "include_iframes": True,
                    }),
                ])

                request.side_effect = None
                request.return_value = {**NAV, "applied": 1}
                for state in ("attached", "detached", "visible", "hidden"):
                    await dispatch(client, "hand_act", {"hand_id": "h1", "action": "wait_selector", "selector": "#x", "state": state})
                    request.assert_called_with("POST", "/v1/hands/h1/act", body={
                        "actions": [{"kind": "wait_for_selector", "selector": "#x", "state": state}],
                    })

                request.return_value = {"hand_id": "h1", "engine_mode": "eco", "engine": "native_http_eco"}
                out = await dispatch(client, "hand_create", {"name": "eco trial", "engine": "eco", "driver": " native_http_eco "})
                self.assertEqual(out["result"]["engine"], "native_http_eco")
                self.assertEqual(request.call_args.kwargs["body"]["engine"], "native_http_eco")
                self.assertEqual(request.call_args.kwargs["body"]["engine_mode"], "eco")
