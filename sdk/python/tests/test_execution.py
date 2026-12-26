"""Guard fidelity, single dispatch and read-only reconciliation across SDK entry points."""

import inspect
import json
from pathlib import Path
import sys
import unittest
from unittest.mock import AsyncMock, Mock

sys.path.insert(0, str(Path(__file__).resolve().parent.parent))

from sahasra_sdk import (  # noqa: E402
    ERROR_CODES, ActRequest, ApiErrorBody, AsyncSahasraClient, ExecuteRequest,
    ExecuteResponse, ExecutionProgress, SahasraApiError, SahasraClient,
    act_click, act_fill, act_fill_digits, act_pointer_click, act_wait_for_value,
    async_dispatch_tool_call, dispatch_tool_call, get_mcp_tool_descriptors, unwrap_api_envelope,
)
from sahasra_sdk.tools import normalize_action_step  # noqa: E402


HANDLE = "@h1:e2"
OPERATION = "save_42-A"
GUARDS = {
    "operation_id": OPERATION, "if_rev": 3, "if_tab_id": "tab-1", "if_url": "https://example.test",
    "expect_text": "Saved", "expect_timeout_ms": 1000,
}
PROGRESS = {
    "operation_id": OPERATION, "outcome": "confirmed", "evidence": "receipt_text",
    "completed_steps": 3, "snapshot_rev": 4,
}
SNAPSHOT = {
    "hand_id": "h1", "rev": 4, "url": "https://example.test", "title": "Saved",
    "changed": True, "mode": "diff", "nodes": [], "removed_handles": [], "text": "Saved",
}
RESPONSE = {
    "hand_id": "h1", "applied": 3, "snapshot_rev": 4, "url": "https://example.test",
    "execution": PROGRESS, "snapshot": SNAPSHOT, "diff": "Saved",
}
STEPS = [
    {"action": "fill", "ref": HANDLE, "text": "1234", "normalization": "digits"},
    {"action": "wait_for_value", "ref": HANDLE, "text": "12 34", "stable_ms": 30, "timeout_ms": 500},
    {"action": "click", "ref": HANDLE, "button": "left", "modifiers": ["Ctrl", "Shift"]},
]
ACTIONS = [
    {"kind": "fill_digits", "handle": HANDLE, "text": "1234"},
    {"kind": "wait_for_value", "handle": HANDLE, "text": "12 34", "stable_ms": 30, "timeout_ms": 500},
    {"kind": "pointer_click", "handle": HANDLE, "button": "left", "modifiers": ["Ctrl", "Shift"]},
]


async def invoke(method, *args, **kwargs):
    value = method(*args, **kwargs)
    return await value if inspect.isawaitable(value) else value


def clients():
    for factory, mock, dispatch in (
        (SahasraClient, Mock, dispatch_tool_call),
        (AsyncSahasraClient, AsyncMock, async_dispatch_tool_call),
    ):
        client = factory(base_url="http://127.0.0.1:8080")
        request = mock()
        client._transport.request = request
        yield client, request, dispatch


class TestBrowserExecution(unittest.IsolatedAsyncioTestCase):
    def test_legacy_defaults_and_explicit_action_variants(self):
        self.assertEqual(act_click(HANDLE), {"kind": "click", "handle": HANDLE})
        self.assertEqual(act_fill(HANDLE, ""), {"kind": "fill", "handle": HANDLE, "text": ""})
        self.assertEqual(act_fill(HANDLE, "1234", normalization="digits"), act_fill_digits(HANDLE, "1234"))
        self.assertEqual(act_fill_digits(HANDLE, "1234"), ACTIONS[0])
        self.assertEqual(act_wait_for_value(HANDLE, "12 34", stable_ms=30, timeout_ms=500), ACTIONS[1])
        self.assertEqual(act_pointer_click(HANDLE, modifiers=["Ctrl", "Shift"]), ACTIONS[2])
        for button in ("right", "middle", "left"):
            self.assertEqual(normalize_action_step({"action": "click", "ref": HANDLE, "button": button}),
                             act_click(HANDLE, button=button))
        for step, action in zip(STEPS, ACTIONS):
            self.assertEqual(normalize_action_step(step), action)
            self.assertEqual(normalize_action_step(action), action)
        self.assertEqual(normalize_action_step({"action": "wait_for_value", "ref": HANDLE, "text": "", "ms": 100}),
                         act_wait_for_value(HANDLE, "", timeout_ms=100))

    def test_tool_schema_and_progress_errors(self):
        tools = {item["name"]: item["inputSchema"]["properties"]
                 for item in get_mcp_tool_descriptors(include_extended=True)}
        for name in ("hand_act", "hand_batch"):
            self.assertTrue(GUARDS.keys() <= tools[name].keys())
        self.assertIn("operation", tools["hand_inspect"]["kind"]["enum"])
        self.assertIn("wait_for_value", tools["hand_act"]["action"]["enum"])
        self.assertTrue({"VALUE_MISMATCH", "CONFIRMATION_FAILED", "PRECONDITION_FAILED",
                         "OPERATION_CONFLICT", "OPERATION_NOT_FOUND"} <= set(ERROR_CODES))
        progress = {"operation_id": OPERATION, "outcome": "partial", "completed_steps": 1,
                    "failed_step": 2, "error_code": "VALUE_MISMATCH"}
        error = {"code": "VALUE_MISMATCH", "message": "Value changed", "retryable": False, "execution": progress}
        self.assertEqual(ApiErrorBody.from_dict(error).to_dict(), error)
        with self.assertRaises(SahasraApiError) as failure:
            unwrap_api_envelope(409, json.dumps({"ok": False, "error": error}), {}, "POST", "/execute")
        self.assertEqual(failure.exception.execution.to_dict(), progress)
        self.assertFalse(failure.exception.retryable)

    async def test_typed_execute_and_status_read(self):
        payload = {"actions": ACTIONS, "return_diff": True, "return_snapshot": True, **GUARDS}
        for client, request, dispatch in clients():
            request.return_value = RESPONSE
            result = await invoke(client.execute, "named Hand", ExecuteRequest.from_dict(payload))
            self.assertIsInstance(result, ExecuteResponse)
            self.assertEqual(result.to_dict(), RESPONSE)
            request.assert_called_once_with("POST", "/v1/hands/named%20Hand/execute", body=payload)
            request.reset_mock()
            request.return_value = PROGRESS
            out = await invoke(dispatch, client, "hand_inspect", {
                "hand_id": "h1", "kind": "operation", "operation_id": OPERATION,
            }, read_only=True)
            self.assertEqual(out["result"], PROGRESS)
            request.assert_called_once_with("GET", f"/v1/hands/h1/operations/{OPERATION}")

    async def test_diff_returns_snapshot_from_same_execution_and_does_not_repeat_write(self):
        options = {"return_diff": True, "expected_rev": 0, "include_text": False, "include_iframes": True}
        for client, request, dispatch in clients():
            for name, args, steps in (
                ("hand_batch", {"steps": STEPS}, ACTIONS),
                ("hand_act", STEPS[0], ACTIONS[:1]),
            ):
                for guards in ({}, GUARDS):
                    request.reset_mock()
                    request.return_value = RESPONSE
                    out = await invoke(dispatch, client, name, {"hand_id": "h1", **args, **options, **guards})
                    self.assertEqual(out["result"]["diff"], SNAPSHOT)
                    self.assertNotIn("snapshot", out["result"])
                    request.assert_called_once_with("POST", "/v1/hands/h1/execute", body={
                        "actions": steps, **options, "return_snapshot": True, **guards,
                    })

    async def test_bad_guards_and_invalid_late_step_prevent_even_first_dispatch(self):
        malformed = [
            {**STEPS[0], "text": "１２３４"}, {**STEPS[0], "normalization": "any"},
            {**STEPS[1], "stable_ms": 500}, {**STEPS[1], "timeout_ms": 30},
            {**STEPS[2], "button": "right"}, {**STEPS[2], "modifiers": ["Shift", "Shift"]},
            {**STEPS[2], "modifiers": "Ctrl"}, {**STEPS[2], "button": "unknown"},
            {**STEPS[2], "operation_id": "nested"}, {**STEPS[2], "handle": "other"},
            {**STEPS[2], "misspelled_guard": 1}, {**STEPS[0], "button": "right"},
        ]
        for client, request, dispatch in clients():
            for step in malformed:
                with self.subTest(step=step), self.assertRaises(SahasraApiError):
                    await invoke(dispatch, client, "hand_batch", {"hand_id": "h1", "steps": [STEPS[0], step]})
            for name, args in (
                ("hand_act", {**STEPS[0], "if_rev": 0}),
                ("hand_act", {**STEPS[0], "if_rev": None}),
                ("hand_act", {**STEPS[0], "expect_timeout_ms": 100}),
                ("hand_act", {"action": "download_enable", "url": "https://example.test", **GUARDS}),
                ("hand_batch", {"steps": [{"action": "back"}], **GUARDS}),
                ("hand_batch", {"steps": [{"action": "back", "return_diff": True}]}),
                ("hand_navigate", {"url": "https://example.test", "if_revv": 2}),
                ("hand_inspect", {"kind": "operation", "operation_id": "../bad"}),
                ("hand_act", {**STEPS[0], "operation_id": "A" * 97}),
            ):
                with self.assertRaises(SahasraApiError):
                    await invoke(dispatch, client, name, {"hand_id": "h1", **args})
            payload = {"actions": ACTIONS, **GUARDS}
            for method in (client.act, client.batch):
                with self.assertRaises(SahasraApiError):
                    await invoke(method, "h1", payload)
            with self.assertRaises(SahasraApiError):
                ActRequest.from_dict(payload)
            with self.assertRaises(SahasraApiError):
                await invoke(client.execute, "h1", {**payload, "return_snapshot": True})
            request.assert_not_called()

    async def test_old_daemon_transport_failure_and_missing_evidence_never_retry(self):
        for client, request, dispatch in clients():
            for error in (
                SahasraApiError("HAND_NOT_FOUND", "Unavailable", http_status=404),
                SahasraApiError("PROTOCOL_ERROR", "Timed out", http_status=504, retryable=True),
                SahasraApiError("VALUE_MISMATCH", "Changed", http_status=409,
                                execution=ExecutionProgress("partial", 1, OPERATION, failed_step=2)),
            ):
                request.reset_mock()
                request.side_effect = error
                with self.assertRaises(SahasraApiError) as failure:
                    await invoke(dispatch, client, "hand_act", {"hand_id": "h1", **STEPS[0], **GUARDS})
                self.assertIs(failure.exception, error)
                self.assertFalse(error.retryable)
                request.assert_called_once()
                self.assertEqual(request.call_args.args[1], "/v1/hands/h1/execute")
            request.side_effect = None
            for body in (
                {"hand_id": "h1", "applied": 1},
                {**RESPONSE, "execution": {**PROGRESS, "operation_id": "other"}},
                {**RESPONSE, "snapshot": None},
                {**RESPONSE, "diff": None},
            ):
                request.reset_mock()
                request.return_value = body
                with self.assertRaises(SahasraApiError) as failure:
                    await invoke(dispatch, client, "hand_act", {"hand_id": "h1", "return_diff": True, **STEPS[0], **GUARDS})
                self.assertEqual(failure.exception.code, "PROTOCOL_ERROR")
                request.assert_called_once()
