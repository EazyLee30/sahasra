"""Run: python3 -B scripts/tests/test_browser_sdks.py --bin-dir target/release

Requires Python 3.10+, Bun, Chrome and prebuilt local binaries. Uses a fresh
Unix socket, private browser profile and ephemeral loopback fixture only.
"""

import argparse
import asyncio
import inspect
import os
import shutil
import subprocess
import sys
import tempfile
import threading
import time
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(ROOT / "sdk/python"))
from sahasra_sdk import (  # noqa: E402
    AsyncSahasraClient, ExecuteRequest, SahasraApiError, SahasraClient, act_check,
    act_click, act_fill, act_focus, act_wait_for_value, async_dispatch_tool_call,
)

PAGE = rb"""<!doctype html>
<meta charset="utf-8"><title>SDK browser checks</title>
<input type="tel" id="phone" aria-label="Phone" value="old">
<input type="checkbox" id="consent" aria-label="Consent">
<button id="save">Save</button>
<button id="log">Events none</button>
<p role="status" id="receipt"></p>
<script>
const phone = document.querySelector('#phone'), consent = document.querySelector('#consent');
const report = document.querySelector('#log'), receipt = document.querySelector('#receipt');
const events = [];
let trustedInput = false;
phone.oninput = event => {
  trustedInput = event.isTrusted;
  phone.value = phone.value.replace(/^(\d{3})(\d{3})$/, '$1-$2');
};
for (const type of ['click','auxclick','contextmenu']) {
  document.querySelector('#save').addEventListener(type, event => {
    event.preventDefault();
    const button = {click:0, auxclick:1, contextmenu:2}[type];
    if (type === 'auxclick' && event.button === 2) return;
    if (!event.isTrusted || event.button !== button) events.push('invalid');
    else if (type === 'click') {
      const ok = trustedInput && consent.checked && phone.value === '001-234' && event.shiftKey;
      events.push(ok ? 'shift' : 'unexpected');
      if (ok) receipt.textContent = 'Local receipt accepted';
    } else events.push(type === 'auxclick' ? 'middle' : 'right');
    report.textContent = 'Events ' + events.join(' ');
  });
}
</script>"""


class Fixture(BaseHTTPRequestHandler):
    def do_GET(self):
        if self.path != "/fixture":
            self.send_error(404)
            return
        self.send_response(200)
        self.send_header("Content-Type", "text/html; charset=utf-8")
        self.send_header("Content-Length", str(len(PAGE)))
        self.send_header("Cache-Control", "no-store")
        self.end_headers()
        self.wfile.write(PAGE)

    def log_message(self, *_):
        pass


def handle(snapshot, name):
    found = [node.handle for node in snapshot.nodes if node.name == name]
    assert len(found) == 1, (name, snapshot.text)
    return found[0]


async def resolved(result):
    return await result if inspect.isawaitable(result) else result


async def check_python(client, url):
    use_tools = isinstance(client, AsyncSahasraClient)
    label = "python-async" if use_tools else "python-sync"
    hand = await resolved(client.create_hand(label, url=url, engine="chromium"))
    hid = hand.hand_id
    assert hand.pid and hand.engine == "chromium", hand

    async def reject(request, code, expected=None):
        try:
            await resolved(client.execute(hid, request))
        except SahasraApiError as error:
            assert error.code == code and not error.retryable, error
            if expected:
                evidence = error.execution
                assert evidence and evidence.error_code == code, error
                assert (evidence.outcome, evidence.completed_steps, evidence.failed_step) == expected, evidence
                assert await resolved(client.get_operation(hid, request["operation_id"])) == evidence
            return
        raise AssertionError(f"Expected {code} without replay")

    try:
        tab = (await resolved(client.list_tabs(hid))).active_tab_id
        before = await resolved(client.snapshot(hid, include_text=True))
        assert tab and before.rev > 0
        assert next(node for node in before.nodes if node.name == "Consent").states["checked"] is False
        phone, consent, save = [handle(before, name) for name in ("Phone", "Consent", "Save")]
        options = dict(
            operation_id=f"{label}-save", if_rev=before.rev, if_tab_id=tab, if_url=url,
            return_diff=True, expected_rev=before.rev, include_text=True,
            expect_text="Local receipt accepted", expect_timeout_ms=1500,
        )
        if use_tools:
            result = (await async_dispatch_tool_call(client, "hand_batch", {
                "hand_id": hid, **options, "steps": [
                    {"action": "fill", "ref": phone, "text": "001234", "normalization": "digits"},
                    {"action": "wait_for_value", "ref": phone, "text": "001-234", "stable_ms": 50},
                    {"action": "check", "ref": consent},
                    {"action": "click", "ref": save, "modifiers": ["Shift"]},
                ],
            }))["result"]
            progress = (await async_dispatch_tool_call(client, "hand_inspect", {
                "hand_id": hid, "kind": "operation", "operation_id": options["operation_id"],
            }, read_only=True))["result"]
            assert result["execution"] == progress
            snapshot = result["diff"]
        else:
            result = client.execute(hid, ExecuteRequest(
                **options, return_snapshot=True, actions=[
                    act_fill(phone, "001234", normalization="digits"),
                    act_wait_for_value(phone, "001-234", stable_ms=50),
                    act_check(consent), act_click(save, modifiers=["Shift"]),
                ],
            ))
            progress = client.get_operation(hid, options["operation_id"]).to_dict()
            assert result.execution.to_dict() == progress
            snapshot = result.snapshot.to_dict()
            assert result.diff == snapshot["text"]
        assert (progress["outcome"], progress["evidence"], progress["completed_steps"]) == (
            "confirmed", "receipt_text", 4
        ), progress
        assert snapshot["rev"] > before.rev and snapshot["rev"] == progress["snapshot_rev"], snapshot
        assert "Local receipt accepted" in snapshot["text"], snapshot
        assert next(node for node in snapshot["nodes"] if node["name"] == "Consent")["states"]["checked"] is True

        await reject({"actions": [act_click(save)], "operation_id": options["operation_id"]},
                     "OPERATION_CONFLICT")
        for guard, wrong in (
            ("if_rev", before.rev), ("if_tab_id", "inactive-tab"),
            ("dispatch_before_unix_ms", 1),
            ("if_url", url + "?different"), ("expect_text", "Local receipt accepted"),
        ):
            await reject({
                "actions": [act_click(save)], "operation_id": f"{label}-stale-{guard}", guard: wrong,
            }, "PRECONDITION_FAILED", ("not_started", 0, None))

        current = await resolved(client.snapshot(hid, include_text=True))
        handle(current, "Events shift")
        save, phone = handle(current, "Save"), handle(current, "Phone")
        await reject({
            "operation_id": f"{label}-prefix", "if_rev": current.rev,
            "actions": [act_click(save, button="right"), act_fill(phone, "654321"), act_click(save)],
        }, "VALUE_MISMATCH", ("partial", 1, 2))

        after = await resolved(client.snapshot(hid, include_text=True))
        handle(after, "Events shift right")
        value = await resolved(client.execute(hid, {
            "operation_id": f"{label}-value", "if_rev": after.rev, "actions": [
                act_click(handle(after, "Save"), button="middle"),
                act_wait_for_value(handle(after, "Phone"), "654-321", stable_ms=50),
            ],
        }))
        assert value.execution.evidence == "value" and value.execution.outcome == "confirmed"
        final = await resolved(client.snapshot(hid))
        handle(final, "Events shift right middle")
        await reject({
            "operation_id": f"{label}-missing-receipt", "expect_text": "Never shown",
            "expect_timeout_ms": 100, "actions": [act_focus(handle(final, "Phone"))],
        }, "CONFIRMATION_FAILED", ("partial", 1, None))
        try:
            await resolved(client.get_operation(hid, f"{label}-missing"))
        except SahasraApiError as error:
            assert error.code == "OPERATION_NOT_FOUND" and error.http_status == 404, error
        else:
            raise AssertionError("Unknown operation unexpectedly returned a record")
    finally:
        await resolved(client.delete_hand(hid))
    assert (await resolved(client.get_operation(hid, options["operation_id"]))).to_dict() == progress
    print(f"PASS {label} guarded receipt, stale revision/tab/URL, duplicate, partial prefix, pointer events, missing evidence, journal", flush=True)


async def check_clients(sock, url):
    with SahasraClient(socket_path=sock) as sync:
        await check_python(sync, url)
    async with AsyncSahasraClient(socket_path=sock) as asynchronous:
        await check_python(asynchronous, url)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--bin-dir", type=Path, default=ROOT / "target/release")
    daemon_bin = (parser.parse_args().bin_dir / "sahasrad").resolve(strict=True)
    bun = shutil.which("bun")
    if not bun or not __debug__:
        raise RuntimeError("Run with Bun in PATH and Python assertions enabled")

    with tempfile.TemporaryDirectory(prefix="sh-sdk-", dir="/tmp") as home:
        sock = str(Path(home) / "d.sock")
        env = dict(HOME=home, TMPDIR=home, SAHASRA_HOME=home, SAHASRA_SOCKET=sock,
                   PATH=os.environ.get("PATH", os.defpath), LANG="en_US.UTF-8", RUST_LOG="warn")
        # Keep the daemon isolated while honoring the Linux runner's Chromium settings.
        for key in ("SAHASRA_CHROMIUM_BIN", "SAHASRA_CHROMIUM_NO_SANDBOX"):
            if key in os.environ:
                env[key] = os.environ[key]
        with ThreadingHTTPServer(("127.0.0.1", 0), Fixture) as site, subprocess.Popen(
            [daemon_bin, "--driver", "chromium", "--socket", sock], cwd=home, env=env,
            stdin=subprocess.DEVNULL, start_new_session=True,
        ) as daemon:
            site_thread = threading.Thread(target=site.serve_forever, daemon=True)
            site_thread.start()
            try:
                with SahasraClient(socket_path=sock, timeout=2) as setup:
                    deadline = time.monotonic() + 15
                    while daemon.poll() is None and time.monotonic() < deadline:
                        try:
                            if Path(sock).exists():
                                health = setup.health()
                                assert health.pid == daemon.pid and health.driver == "chromium", health
                                assert health.active_hands == 0, health
                                break
                        except SahasraApiError:
                            pass
                        time.sleep(0.05)
                    else:
                        raise RuntimeError("Fresh live Chromium daemon did not become ready")
                url = f"http://127.0.0.1:{site.server_port}/fixture"
                asyncio.run(check_clients(sock, url))
                subprocess.run([bun, Path(__file__).resolve().with_suffix(".ts"), sock, url],
                               cwd=home, env=env, timeout=45, check=True)
            finally:
                site.shutdown()
                site_thread.join(timeout=2)
                if daemon.poll() is None:
                    try:
                        with SahasraClient(socket_path=sock, timeout=3) as setup:
                            setup.shutdown_daemon(force=True)
                        daemon.wait(timeout=10)
                    except (SahasraApiError, subprocess.TimeoutExpired):
                        daemon.terminate()
                        daemon.wait(timeout=5)


if __name__ == "__main__":
    main()
