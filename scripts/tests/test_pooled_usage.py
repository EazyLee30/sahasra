"""Verify shared Chrome memory accounting and credentialed routing on macOS or Linux.

Run with python3 scripts/tests/test_pooled_usage.py --bin-dir target/release.
Only the temporary daemon uses the counting wrapper. It executes the real ps.
"""

import argparse
import contextlib
import json
import os
from pathlib import Path
import shlex
import shutil
import subprocess
import sys
import tempfile
import threading
import time
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer

sys.path.insert(0, str(Path(__file__).resolve().parents[2] / "sdk/python"))
from sahasra_sdk import SahasraApiError, SahasraClient


class Page(BaseHTTPRequestHandler):
    def do_GET(self):
        data = b"<title>Pool check</title><button>Fixture</button>"
        self.send_response(200)
        self.send_header("Content-Type", "text/html")
        self.send_header("Content-Length", str(len(data)))
        self.end_headers()
        self.wfile.write(data)

    def log_message(self, *_):
        pass


def daemon_environment(home, sock, trace):
    ps = shutil.which("ps")
    if not ps:
        raise RuntimeError("ps must be available")
    wrapper = home / "ps"
    wrapper.write_text(
        '#!/bin/sh\n'
        'if [ "$1" = "-axo" ] && [ "$2" = "pid=,ppid=,rss=" ]; then\n'
        f'  echo probe >> {shlex.quote(str(trace))}\n'
        'fi\n'
        f'exec {shlex.quote(ps)} "$@"\n'
    )
    wrapper.chmod(0o700)
    env = {k: v for k, v in os.environ.items()
           if not k.startswith("SAHASRA_") or k == "SAHASRA_CHROMIUM_BIN"}
    env.update(SAHASRA_HOME=str(home), SAHASRA_SOCKET=sock,
               PATH=str(home) + os.pathsep + env["PATH"])
    return env


def check(client, sock, url, trace):
    def scoped(scope):
        issued = client.mint_rbac_token("test-" + scope, role="operator",
                                        allowed_enclaves=[scope], ttl_secs=300)
        return SahasraClient(socket_path=sock, timeout=30, bearer_token=issued.token)

    allowed = scoped("default")
    denied = scoped("other")
    hands = []
    counts = {}
    samples = []

    def measure(label, operation, expected_status=200):
        trace.write_text("")
        try:
            result = operation()
        except SahasraApiError as exc:
            if expected_status != exc.http_status:
                raise
            result = None
        else:
            assert expected_status == 200, f"{label} unexpectedly succeeded"
        counts[label] = len(trace.read_text().splitlines())
        return result

    try:
        for index in range(3):
            hand = client.create_hand(f"pool-{index}", url=url, engine="chromium")
            hands.append(hand)
            assert client.snapshot(hand.hand_id).nodes
        assert hands[0].pid and len({h.pid for h in hands}) == 1, "need one pooled host"
        first = hands[0]
        assert measure("snapshot", lambda: allowed.snapshot(first.hand_id)).nodes
        measure("forbidden_snapshot", lambda: denied.snapshot(first.name), 403)
        measure("forbidden_inspect", lambda: denied.get_hand(first.hand_id), 403)
        assert measure("inspect", lambda: allowed.get_hand(first.name)).hand_id == first.hand_id
        assert len(measure("list", allowed.list_hands)) == 3

        def roster():
            rows = {h.hand_id: h.rss_mb for h in allowed.list_hands()}
            assert set(rows) == {h.hand_id for h in hands}
            assert max(rows.values()) - min(rows.values()) <= 1 and sum(rows.values()) > 0
            return [rows[h.hand_id] for h in hands]

        for size in (3, 2):
            before = roster()
            ids = [allowed.get_hand(h.hand_id).rss_mb for h in hands]
            names = [allowed.get_hand(h.name).rss_mb for h in hands]
            after = roster()
            samples.append(dict(hands=size, before=before, by_id=ids, by_name=names, after=after))
            client.delete_hand(hands[-1].hand_id)
            hands.pop()

        print(json.dumps({"probes": counts, "host_count": 1, "shares_mib": samples}, indent=2))
        assert counts == dict(snapshot=0, forbidden_snapshot=0, forbidden_inspect=0,
                              inspect=1, list=1), counts
        # These probes run at different instants. Allow normal renderer growth and
        # reclamation. The Rust unit tests check exact shares of a fixed sample.
        for sample in samples:
            larger = max(sum(sample["before"]), sum(sample["after"]))
            for key in ("by_id", "by_name"):
                assert 0 < sum(sample[key]) < 1.5 * larger, sample
    finally:
        for hand in hands:
            with contextlib.suppress(Exception):
                client.delete_hand(hand.hand_id)


def main():
    if not __debug__:
        raise RuntimeError("run this check without Python optimization so assertions are enabled")
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--bin-dir", required=True, type=Path)
    binary = (parser.parse_args().bin_dir / "sahasrad").resolve(strict=True)
    with tempfile.TemporaryDirectory(dir="/tmp", prefix="sh-usage-") as tmp, \
            ThreadingHTTPServer(("127.0.0.1", 0), Page) as server:
        home = Path(tmp)
        sock = str(home / "d.sock")
        trace = home / "probes"
        env = daemon_environment(home, sock, trace)
        threading.Thread(target=server.serve_forever, daemon=True).start()
        proc = subprocess.Popen([binary, "--driver", "chromium", "--socket", sock],
                                env=env, stdout=subprocess.DEVNULL)
        try:
            deadline = time.monotonic() + 20
            while not Path(sock).exists():
                if proc.poll() is not None or time.monotonic() > deadline:
                    raise RuntimeError("isolated daemon did not start")
                time.sleep(0.05)
            client = SahasraClient(socket_path=sock, timeout=30)
            assert client.health().pid == proc.pid
            check(client, sock, f"http://127.0.0.1:{server.server_port}/", trace)
        finally:
            proc.terminate()
            try:
                proc.wait(timeout=15)
            except subprocess.TimeoutExpired:
                proc.kill()
                proc.wait()
            server.shutdown()


if __name__ == "__main__":
    main()
