"""Real Chromium HTTPS download regression, run by the Linux CI job."""

import http.server
import json
import os
from pathlib import Path
import ssl
import subprocess
import sys
import tempfile
import threading
import time


PAYLOAD = b"local HTTPS attachment\x00\xff\r\n"
MARKER = "synthetic-download-signature"
SIGNED = f"/file?signature={MARKER}%2Fpart"


class Fixture(http.server.BaseHTTPRequestHandler):
    def log_message(self, *_args):
        pass

    def do_GET(self):
        if self.path == "/":
            content_type = "text/html"
            body = (
                f"<title>HTTPS attachment fixture</title><a href='{SIGNED}'>Save signed file</a>"
                "<a href='/outgoing-redirect'>Reject outgoing redirect</a>"
                "<a href='/incoming-redirect'>Reject incoming redirect</a>"
            ).encode()
        elif self.path == "/outgoing-redirect" or self.path == "/incoming-redirect":
            self.send_response(302)
            self.send_header("Location", "/must-not-follow" if self.path == "/outgoing-redirect" else SIGNED)
            self.send_header("Content-Length", "0")
            self.end_headers()
            return
        elif self.path == SIGNED:
            content_type = "application/octet-stream"
            body = PAYLOAD
        else:
            if self.path == "/must-not-follow":
                self.server.followed_redirect.set()
            self.send_error(404)
            return
        self.send_response(200)
        self.send_header("Content-Type", content_type)
        self.send_header("Content-Length", str(len(body)))
        if self.path == SIGNED:
            self.send_header("Content-Disposition", 'attachment; filename="signed.bin"')
        self.end_headers()
        self.wfile.write(body)


def temporary_tls(root):
    def run(*args):
        subprocess.run(args, cwd=root, stdin=subprocess.DEVNULL, stdout=subprocess.PIPE,
                       stderr=subprocess.PIPE, check=True, timeout=15)

    run("openssl", "req", "-x509", "-newkey", "rsa:2048", "-nodes", "-days", "1",
        "-subj", "/CN=Sahasra CI root", "-keyout", "ca.key", "-out", "ca.pem",
        "-addext", "basicConstraints=critical,CA:TRUE",
        "-addext", "keyUsage=critical,keyCertSign,cRLSign")
    run("openssl", "req", "-new", "-newkey", "rsa:2048", "-nodes",
        "-subj", "/CN=127.0.0.1", "-keyout", "server.key", "-out", "server.csr")
    (root / "server.ext").write_text(
        "subjectAltName=IP:127.0.0.1\nbasicConstraints=critical,CA:FALSE\n"
        "extendedKeyUsage=serverAuth\nkeyUsage=critical,digitalSignature,keyEncipherment\n",
        encoding="ascii",
    )
    run("openssl", "x509", "-req", "-in", "server.csr", "-CA", "ca.pem", "-CAkey", "ca.key",
        "-CAcreateserial", "-days", "1", "-extfile", "server.ext", "-out", "server.pem")
    data_root = root / "chrome-data"
    cert_db = data_root / "pki" / "nssdb"
    cert_db.mkdir(parents=True)
    # Linux Chrome uses this XDG NSS store. Install the generated CA only in this directory.
    database = f"sql:{cert_db}"
    run("certutil", "-d", database, "-N", "--empty-password")
    run("certutil", "-d", database, "-A", "-t", "C,,", "-n", "Sahasra CI root", "-i", "ca.pem")
    tls = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
    tls.load_cert_chain(root / "server.pem", root / "server.key")
    return data_root, tls


def verify(cli, env, origin, root, server):
    def run(*args):
        result = subprocess.run([cli, "--json", *args], env=env, capture_output=True, timeout=30)
        assert result.returncode == 0, result.stdout.decode(errors="replace").replace(MARKER, "<redacted>")
        return json.loads(result.stdout)["data"]

    hand = run("hand", "create", "--name", "https-fixture", "--url", origin)["hand_id"]
    def downloads(*args):
        return run("hand", "downloads", hand, *args)

    def click(name):
        snapshot = run("snapshot", hand)
        link = next(node["handle"] for node in snapshot["nodes"] if node["role"] == "link" and node["name"] == name)
        run("act", hand, "click", link)

    def terminal(download):
        for _ in range(150):
            status = downloads("status", download["download_id"])
            if status["state"] in ("completed", "canceled"):
                return status
            time.sleep(0.1)
        raise AssertionError("download did not reach a terminal state")

    try:
        signed = downloads("enable", origin + SIGNED)
        click("Save signed file")
        status = terminal(signed)
        assert status["state"] == "completed" and status["suggested_name"] is None, status
        output = root / "operator-file.bin"
        downloads("save", signed["download_id"], "--out", str(output))
        assert output.read_bytes() == PAYLOAD
        assert MARKER not in json.dumps(downloads("list"))
        assert MARKER not in json.dumps(run("hand", "network", hand))
        assert MARKER not in json.dumps(run("audit", "export"))

        outgoing = downloads("enable", origin + "/outgoing-redirect")
        click("Reject outgoing redirect")
        assert terminal(outgoing)["reason"] == "redirect_not_allowed"
        assert not server.followed_redirect.is_set()

        incoming = downloads("enable", origin + SIGNED)
        click("Reject incoming redirect")
        assert terminal(incoming)["reason"] == "redirect_not_allowed"
    finally:
        run("hand", "close", hand)


def main(cli, daemon):
    with tempfile.TemporaryDirectory(prefix="sahasra-https-") as temp:
        root = Path(temp)
        data_root, tls = temporary_tls(root)
        env = {**os.environ, "SAHASRA_HOME": str(root), "SAHASRA_SOCKET": str(root / "daemon.sock"),
               "XDG_DATA_HOME": str(data_root)}
        env.pop("SAHASRA_TOKEN", None)
        with http.server.ThreadingHTTPServer(("127.0.0.1", 0), Fixture) as server:
            server.followed_redirect = threading.Event()
            server.socket = tls.wrap_socket(server.socket, server_side=True)
            threading.Thread(target=server.serve_forever, daemon=True).start()
            with (root / "daemon.log").open("w", encoding="utf-8") as log:
                process = subprocess.Popen([daemon, "--driver", "chromium"], env=env,
                                           stdout=log, stderr=log)
                try:
                    for _ in range(200):
                        if (root / "daemon.sock").exists():
                            break
                        assert process.poll() is None, "daemon exited before opening the test socket"
                        time.sleep(0.1)
                    else:
                        raise AssertionError("daemon did not open the test socket")
                    verify(cli, env, f"https://127.0.0.1:{server.server_port}", root, server)
                finally:
                    process.terminate()
                    try:
                        process.wait(timeout=15)
                    except subprocess.TimeoutExpired:
                        process.kill()
                        process.wait()
                    server.shutdown()
            assert MARKER not in (root / "daemon.log").read_text(encoding="utf-8")
    print("HTTPS attachment bytes verified with certificate validation, redirect denial, and secret omission")


if __name__ == "__main__":
    main(*sys.argv[1:])
