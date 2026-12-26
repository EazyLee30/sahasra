"""Run against freshly built binaries and local Chrome: python3 scripts/tests/test_browser_history.py."""

import argparse
import json
import os
import subprocess
import tempfile
import threading
import time
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path


class Pages(BaseHTTPRequestHandler):
    def do_GET(self):
        self.server.visits[self.path] = self.server.visits.get(self.path, 0) + 1
        title = {"/a": "History A", "/b": "History B"}.get(self.path)
        if title is None:
            self.send_error(404)
            return
        self.send_response(200)
        self.send_header("Content-Type", "text/html; charset=utf-8")
        self.send_header("Cache-Control", "no-store")
        self.end_headers()
        self.wfile.write(f"<title>{title}</title><h1>{title}</h1>".encode())

    def log_message(self, *_):
        pass


def check_history(run, site, engine):
    a, b = (f"http://127.0.0.1:{site.server_port}/{page}" for page in ("a", "b"))

    def cli(*args):
        completed = run("--json", *args, check=True)
        envelope = json.loads(completed.stdout)
        assert envelope["ok"], envelope
        return envelope["data"]

    hand = cli("hand", "create", "--engine", engine, "--name", engine, "--url", a)
    hand_id = hand["hand_id"]
    assert (hand["pid"] is not None) == (engine == "full"), hand
    try:
        assert cli("open", hand_id, b)["url"] == b
        assert cli("hand", "back", engine)["url"] == a
        assert cli("hand", "forward", hand_id)["url"] == b
        visits = site.visits["/b"]
        assert cli("hand", "reload", hand_id)["title"] == "History B"
        assert site.visits["/b"] > visits, "CLI reload did not request the page again"

        calls = [
            ("hand_navigate", {"action": "back", "return_snapshot": True}),
            ("hand_act", {"action": "forward", "return_diff": True}),
            ("hand_batch", {"steps": [{"kind": "reload"}]}),
            ("hand_batch", {"steps": [
                {"action": "navigate", "url": a + "?rejected"},
                {"action": "back"},
            ]}),
            ("hand_snapshot", {"include_nodes": True}),
        ]
        frames = [{
            "jsonrpc": "2.0",
            "id": 0,
            "method": "initialize",
            "params": {
                "protocolVersion": "2024-11-05",
                "capabilities": {},
                "clientInfo": {"name": "browser-history-regression", "version": "1"},
            },
        }, {"jsonrpc": "2.0", "method": "notifications/initialized"}]
        frames.extend(
            {
                "jsonrpc": "2.0",
                "id": index,
                "method": "tools/call",
                "params": {"name": name, "arguments": {"hand_id": hand_id, **args}},
            }
            for index, (name, args) in enumerate(calls, 1)
        )
        visits = site.visits["/b"]
        completed = run(
            "mcp", input="".join(json.dumps(frame) + "\n" for frame in frames), check=True
        )
        frames = [json.loads(line)["result"] for line in completed.stdout.splitlines()]
        initialization, *replies = frames
        assert initialization["protocolVersion"] == "2024-11-05"
        assert [reply["isError"] for reply in replies] == [False, False, False, True, False]
        back, forward, reload, rejected, snapshot = [
            json.loads(reply["content"][0]["text"]) for reply in replies
        ]
        assert back["url"] == a and "History A" in back["snapshot"], back
        assert forward["applied"] == 1 and forward["url"] == b, forward
        assert "History B" in forward["diff"], forward
        assert reload["url"] == b and reload["applied"] == 1, reload
        assert site.visits["/b"] > visits, "MCP reload did not request the page again"
        assert rejected["code"] == "INVALID_PARAMS", rejected
        assert "/a?rejected" not in site.visits, "invalid batch started navigation"
        assert snapshot["url"] == b, snapshot

        exported = cli("audit", "export", "--limit", "100")
        assert exported["chain_valid"], exported
        records = [json.loads(line)["record"] for line in exported["content"].splitlines()]
        actions = [
            record["metadata"]["action"]
            for record in records
            if record["hand_id"] == hand_id and record["action"] == "hand.navigate"
        ]
        assert sorted(actions) == ["back", "back", "forward", "forward", "reload", "reload"], actions
    finally:
        cli("hand", "close", hand_id)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--bin-dir", type=Path, default=Path("target/debug"))
    binaries = parser.parse_args().bin_dir.resolve()
    with tempfile.TemporaryDirectory(prefix="sh-history-", dir="/tmp") as home:
        socket = str(Path(home) / "d.sock")
        env = {key: value for key, value in os.environ.items() if not key.startswith("SAHASRA_")}
        if "SAHASRA_CHROMIUM_BIN" in os.environ:
            env["SAHASRA_CHROMIUM_BIN"] = os.environ["SAHASRA_CHROMIUM_BIN"]
        env.update(SAHASRA_HOME=home, SAHASRA_ECO_DISABLE_EXTERNAL="1")

        def run(*args, **kwargs):
            return subprocess.run(
                [binaries / "sahasra", "--socket", socket, *args],
                env=env, cwd=home, text=True, capture_output=True, timeout=25, **kwargs
            )

        with ThreadingHTTPServer(("127.0.0.1", 0), Pages) as site, subprocess.Popen(
            [binaries / "sahasrad", "--driver", "chromium", "--socket", socket],
            env=env, cwd=home
        ) as daemon:
            site.visits = {"/a": 0, "/b": 0}
            thread = threading.Thread(target=site.serve_forever, daemon=True)
            thread.start()
            try:
                deadline = time.monotonic() + 10
                while daemon.poll() is None and time.monotonic() < deadline:
                    if Path(socket).exists() and run("status").returncode == 0:
                        break
                    time.sleep(0.05)
                else:
                    raise RuntimeError("isolated Chromium daemon did not start")
                for engine in ("full", "eco"):
                    check_history(run, site, engine)
                    print(f"Passed {engine} CLI and MCP native browsing history")
            finally:
                site.shutdown()
                if daemon.poll() is None:
                    try:
                        run("stop", check=True)
                        daemon.wait(timeout=10)
                    except (subprocess.CalledProcessError, subprocess.TimeoutExpired):
                        daemon.terminate()
                        daemon.wait(timeout=10)


if __name__ == "__main__":
    main()
