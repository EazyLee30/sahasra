"""Local merge checks for a clean Sahasra commit. Run via scripts/verify-workspace.sh --ci."""

import argparse
import hashlib
import json
import os
import platform
import re
import shlex
import shutil
import subprocess
import sys
import tempfile
import time
from datetime import datetime, timezone
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
DESK = "apps/sahasra-desk"
TAURI = f"--manifest-path {DESK}/src-tauri/Cargo.toml"
TSC = f"{DESK}/node_modules/.bin/tsc"
BIN = ROOT / "target/debug"
HTTPS = "python3 crates/sahasrad/tests/browser_downloads_https.py target/debug/sahasra target/debug/sahasrad"
RESULTS = {"actions", "targeting", "p0", "scheduling", "harness"}


def plan(host):
    """Literal argv, never shell-evaluate a workflow. test_local_ci checks parity with CI."""
    if host not in ("Darwin", "Linux"):
        raise ValueError(f"Local CI requires macOS or Linux, got {host}")
    return [
        ("gate-tests", "python3 -B scripts/tests/test_local_ci.py"),
        ("fmt", "cargo fmt --all -- --check"),
        ("tauri-fmt", f"cargo fmt {TAURI} -- --check"),
        ("audit", "cargo deny --all-features --locked --format json check advisories licenses bans sources"),
        ("dependencies", "bun install --frozen-lockfile"),
        ("sdk-types", f"{TSC} -p sdk/typescript"),
        ("benchmark-types", f"{TSC} -p benchmarks"),
        ("desk-build", "bun run build"),
        ("desk-tests", "bun test"),
        ("sdk-benchmarks", "bun test sdk/typescript/tests/client.test.ts benchmarks/tests "
                           "benchmarks/head-to-head/browser-concurrency/metrics.test.ts"),
        ("python-compile", "python3 -m compileall sdk/python/sahasra_sdk sdk/python/tests"),
        ("python-sdk", "python3 -m unittest discover -s sdk/python/tests -v"),
        ("harness", "bun run benchmarks/runner.ts --mode harness --gate all --warmup 1 --rounds 21 --format json"),
        ("check", "cargo check --locked --workspace --all-targets"),
        ("clippy", "cargo clippy --locked --workspace --all-targets -- -D warnings"),
        ("network", "cargo test --locked -p sahasrad --test browser_network_detail -- --nocapture"),
        ("tabs", "cargo test --locked -p sahasrad --lib real_chromium_tab_management -- --nocapture"),
        ("recovery", "cargo test --locked -p sahasrad --test browser_operation_recovery -- --ignored --test-threads=1"),
        # A standalone cargo test can relink sahasrad with a different feature set.
        # Keep external consumers of this build together until their hashes are checked.
        ("build", "cargo build --locked -p sahasra-cli -p sahasrad"),
        ("launcher", "node --test packages/sahasra-mcp/test/launcher.test.mjs"),
        ("packaging", "bash scripts/tests/test_packaging.sh"),
        *([("https-nss", HTTPS)] if host == "Linux" else []),
        ("pool", "python3 scripts/tests/test_pooled_usage.py --bin-dir target/debug"),
        ("wake", "python3 scripts/tests/test_pooled_usage.py --bin-dir target/debug --wake-race"),
        ("actions", "bun run benchmarks/head-to-head/outcomes.ts --sahasra-only --require-pass"),
        ("targeting", "bun run benchmarks/head-to-head/outcomes.ts --sahasra-only --targeting --require-pass"),
        ("p0", "bun run benchmarks/head-to-head/browser-p0.ts"),
        ("scheduling", "bun run benchmarks/head-to-head/browser-scheduling.ts"),
        ("browser-sdks", "python3 -B scripts/tests/test_browser_sdks.py --bin-dir target/debug"),
        ("downloads", "cargo test --locked -p sahasrad --test browser_downloads_chromium -- --ignored --nocapture"),
        ("workspace", "cargo test --locked --workspace"),
        ("w2", "cargo test --locked -p sahasra-proto --test w2_token_compression_gate -- --nocapture"),
        ("rustdoc", "cargo doc --locked --workspace --no-deps"),
        ("tauri-clippy", f"cargo clippy --locked {TAURI} --all-targets -- -D warnings"),
        ("tauri-tests", f"cargo test --locked {TAURI} --lib"),
    ]


def workdir(name):
    return DESK if name in {"dependencies", "desk-build", "desk-tests"} else "."


def require(condition, message):
    if not condition:
        raise ValueError(message)


def capture(*args, env=None):
    return subprocess.check_output(args, cwd=ROOT, env=env, text=True).strip()


def revision():
    require(not capture("git", "status", "--porcelain", "--untracked-files=all"),
            "Uncommitted files present. Commit the intended inputs before running the merge gate.")
    return {"commit": capture("git", "rev-parse", "HEAD"), "tree": capture("git", "rev-parse", "HEAD^{tree}")}


def digest(path):
    h = hashlib.sha256()
    with path.open("rb") as stream:
        for block in iter(lambda: stream.read(1024 * 1024), b""):
            h.update(block)
    return h.hexdigest()


def environment():
    # Never point a test at a user's running daemon, bearer token or installed CLI.
    env = {k: v for k, v in os.environ.items() if not k.startswith(("SAHASRA_", "SAHASRAD_")) and k not in {
        "CI", "CARGO_TARGET_DIR", "PYTHONOPTIMIZE", "PYTHONPATH", "REACT_DIR", "ONLY", "TRIALS",
        "RUSTFLAGS", "RUSTDOCFLAGS", "RUST_TEST_THREADS", "BUN_TEST_ONLY", "FORCE_COLOR", "NODE_OPTIONS",
    }}
    channel = capture("bun", "-e", 'console.log(Bun.TOML.parse(await Bun.file("rust-toolchain.toml").text()).toolchain.channel)')
    cargo = Path(capture("rustup", "which", "--toolchain", channel, "cargo"))
    env.update(PATH=str(cargo.parent) + os.pathsep + env["PATH"], RUSTUP_TOOLCHAIN=channel,
               CARGO_TERM_COLOR="never", NO_COLOR="1", PYTHONDONTWRITEBYTECODE="1", SAHASRA_E2E_CHROME_REQUIRED="1")
    chrome = os.environ.get("SAHASRA_CHROMIUM_BIN") or next(
        (p for p in ["/Applications/Google Chrome.app/Contents/MacOS/Google Chrome",
                     "/Applications/Chromium.app/Contents/MacOS/Chromium",
                     shutil.which("google-chrome"), shutil.which("chromium"), shutil.which("chromium-browser")]
         if p and os.access(p, os.X_OK)), None)
    require(chrome and Path(chrome).is_file() and os.access(chrome, os.X_OK), "Chrome required. Set SAHASRA_CHROMIUM_BIN.")
    env["SAHASRA_CHROMIUM_BIN"] = str(Path(chrome).resolve())
    return env


def step_env(name):
    if name in {"launcher", "packaging"}:
        return {"SAHASRA_BIN": str(BIN / "sahasra")}
    if name in {"actions", "targeting", "p0", "scheduling"}:
        return {"SAHASRA_BIN": str(BIN / "sahasra"), "SAHASRAD_BIN": str(BIN / "sahasrad"),
                **({"TRIALS": "3"} if name == "p0" else {})}
    if name == "downloads":
        return {"SAHASRA_DOWNLOAD_TEST_CLI": str(BIN / "sahasra")}
    if name == "rustdoc":
        return {"RUSTDOCFLAGS": "-D warnings"}
    return {}


def validate_result(name, data, binaries):
    if name in {"actions", "targeting"}:
        rows = data["rows"]
        expected = ({"hover", "click", "fill", "clear", "select", "shift-tab", "double-click", "covered", "disabled"}
                    if name == "actions" else
                    {"covered-hover", "readonly-fill", "disabled-select", "disabled-optgroup", "duplicate-option"})
        require(len(rows) == len(expected) and {r["task"] for r in rows} == expected
                and all(r["tool"] == "Sahasra" and r["verdict"] == "pass" for r in rows),
                f"{name} missing or failed page effects")
        return {"passed": len(rows)}
    if name == "harness":
        gates = data["gates"]
        require(data["mode"] == "synthetic-harness" and data["summary"]["overallStatus"] == "PASS"
                and sorted(g["gateId"] for g in gates) == [f"BG-{n:02}" for n in range(1, 9)]
                and all(g["status"] == "PASS" for g in gates), "Expected eight passing synthetic gates")
        checks = [(g["gateId"], c) for g in gates for c in g["checks"]]
        require(len({(gate, c["metric"]) for gate, c in checks}) == len(checks) >= 35,
                "Incomplete or duplicate synthetic metrics")
        # The loopback harness does not launch a native Desk window (runner.ts, BG-05).
        skipped = []
        for gate, check in checks:
            if check["status"] == "SKIP" and (gate, check["metric"]) == ("BG-05", "grid6_desk_cpu_pct"):
                skipped.append(check["metric"])
            else:
                require(check["status"] == "PASS", f"Unexpected result for {gate} {check['metric']}")
        return {"synthetic_passed": 8, "metrics_passed": len(checks) - len(skipped), "skips": skipped}
    require(data["metadata"]["sha256"] == binaries, "Browser report used different binaries")
    if name == "p0":
        ids = [18, 29, 30, 33, 36, 38, 51, 52, 54, 55, 56]
        require(data["trials"] == 3 and sorted(data["passed"]) == ids and len(data["rows"]) == 45
                and all(r["passed"] is True for r in data["rows"]), "Incomplete P0 report")
        for trial in range(1, 4):
            rows = [r for r in data["rows"] if r["iteration"] == trial]
            require(sorted({r["id"] for r in rows}) == ids and len({r["scenario"] for r in rows}) == 15,
                    f"Missing P0 scenario in trial {trial}")
        return {"contracts": 11, "passed": 45}
    require(data["ok"] is True and [c["limit"] for c in data["cases"]] == ["default", 1, 2]
            and all(c["exitCode"] == 0 and c["pageWrites"] == c["posts"]
                    and c["posts"] == {"A": ["Hold", "First", "ViaName", "Tail"], "B": ["Peer"]}
                    for c in data["cases"])
            and data["rebind"]["old"] != data["rebind"]["refreshed"] == data["rebind"]["replacement"],
            "Incomplete scheduler report")
    return {"limits": ["default", 1, 2]}


def inspect_log(name, log):
    if name == "audit":
        summary = json.loads(log.strip().splitlines()[-1])
        fields = summary["fields"]
        require(summary["type"] == "summary" and all(fields[k]["errors"] == 0
                for k in ("advisories", "licenses", "bans", "sources")), "Incomplete cargo-deny audit")
        return {"warnings": sum(item["warnings"] for item in fields.values())}
    if name == "packaging":
        skips = re.findall(r"^\[SKIP\] (.+)$", log, re.M)
        require("Packaging Test Summary" in log and re.search(r"Failed:\s+0\b", log), "Incomplete packaging tests")
        passed = len(re.findall(r"^\[PASS\]", log, re.M))
        require(passed and re.search(rf"Passed:\s+{passed}\b", log)
                and re.search(rf"Skipped:\s+{len(skips)}\b", log), "Packaging count mismatch")
        return {"skips": skips, "passed": passed}
    if name == "https-nss":
        require("HTTPS attachment bytes verified with certificate validation" in log, "Missing HTTPS verification")
    if name == "pool":
        data = json.loads(log)
        require(data["host_count"] == 1 and [s["hands"] for s in data["shares_mib"]] == [3, 2]
                and data["probes"] == dict(snapshot=0, forbidden_snapshot=0, forbidden_inspect=0, inspect=1, list=1),
                "Incomplete pooled usage checks")
        return {"hosts": 1, "hands": [3, 2]}
    if name == "wake":
        data = json.loads(log.splitlines()[0])
        require(data["requests"] == ["/a", "/b"] and data["active"] == 1
                and sorted(data["results"]) == ["RAM_BUDGET_EXCEEDED", "running"]
                and "The rejected Hand resumed from its checkpoint" in log, "Incomplete concurrent restore")
        return {"active": 1, "resumed_after_release": True}
    if name in {"desk-tests", "sdk-benchmarks", "python-sdk", "gate-tests", "launcher"}:
        if name == "launcher":
            require(re.search(r"(?:#|ℹ) skipped 0\b", log) and "executes live JSON-RPC" in log,
                    "Missing live MCP launcher coverage")
        if name in {"python-sdk", "gate-tests"}:
            require("skipped=" not in log, "Skipped Python tests")
        if name in {"desk-tests", "sdk-benchmarks"}:
            require(not re.search(r"\b[1-9]\d* skip\b", log), "Skipped Bun tests")
        patterns = {"python-sdk": r"Ran (\d+) tests?", "gate-tests": r"Ran (\d+) tests?",
                    "launcher": r"(?:#|ℹ) pass (\d+)"}
        count = re.search(patterns.get(name, r"(\d+) pass\b"), log)
        require(count and int(count[1]) > 0, f"No tests ran in {name}")
        return {"passed": int(count[1])}
    if name == "browser-sdks":
        require(all(f"PASS {mode} " in log for mode in ("python-sync", "python-async", "typescript")),
                "Incomplete live SDK checks")
    if name in {"network", "tabs", "downloads", "recovery", "workspace", "w2", "tauri-tests"}:
        counts = re.findall(r"test result: ok\. (\d+) passed; 0 failed; (\d+) ignored", log)
        passed = sum(int(ok) for ok, _ in counts)
        require(passed >= (7 if name == "recovery" else 1), f"No matching tests or missing cases in {name}")
        ignored = sum(int(skip) for _, skip in counts)
        if name == "workspace":
            require("test real_chromium_cdp_e2e_full_lifecycle ... ok" in log
                    and "test type_identity::rejected_form_edits_do_not_activate_a_background_page ... ok" in log
                    and "test input_confirmation::reads_original_field_and_rejects_rollback_or_detachment ... ok" in log,
                    "Missing real Chromium coverage")
        else:
            require(not ignored and "SKIP real Chromium" not in log, f"Unexpected skipped test in {name}")
        summary = {"passed": passed, "ignored": ignored}
        if name == "workspace":
            summary["ignored_cases"] = sorted(re.findall(r"^test (.+?) \.\.\. ignored\b", log, re.M))
        if name in {"downloads", "recovery"}:
            summary["rerun_cases"] = sorted(re.findall(r"^test (.+?) \.\.\. ok$", log, re.M))
        return summary
    return {}


def binary_hashes():
    return {"cli": digest(BIN / "sahasra"), "daemon": digest(BIN / "sahasrad")}


def evidence(out, name, binaries):
    """Recompute summaries from known filenames, including when reading a saved report."""
    log = out / f"{name}.log"
    result = {"log_sha256": digest(log), "summary": inspect_log(name, log.read_text(errors="replace"))}
    if name in RESULTS:
        path = out / f"{name}.json"
        result.update(json_sha256=digest(path), summary=validate_result(name, json.loads(path.read_text()), binaries))
    return result


def coverage(host):
    return ["https-nss requires Linux Chromium and its temporary NSS store"] if host == "Darwin" else []


def check_coverage(host, summaries):
    workspace = summaries["workspace"]
    rerun = summaries["downloads"]["rerun_cases"] + summaries["recovery"]["rerun_cases"]
    require(len(rerun) == workspace["ignored"] and sorted(rerun) == workspace["ignored_cases"],
            "The dedicated suites did not cover exactly the ignored workspace tests")
    allowed = {"Tauri macOS .app bundle checks (pre-built Sahasra Desk.app not present)"}
    if host == "Linux":
        allowed.update({"launchd plist plutil -lint (plutil not available on this OS)",
                        "macOS entitlements.plist plutil -lint (plutil not available on this OS)"})
    require(set(summaries["packaging"]["skips"]) <= allowed, "Unexpected packaging skip")


def verify(out, current):
    report = json.loads((out / "report.json").read_text())
    require(report["version"] == 1 and report["passed"] is True, "Run did not complete successfully")
    require(re.fullmatch(r"[0-9a-f]{40}", report["commit"]) and report["tree"] == current["tree"],
            "Report does not cover the checked-out tree")
    binaries = report["binaries"]
    require(set(binaries) == {"cli", "daemon"} and all(re.fullmatch(r"[0-9a-f]{64}", h) for h in binaries.values()),
            "Invalid binary hashes")
    host = report["platform"]
    checks = plan(host)
    require(report["not_applicable"] == coverage(host) and len(report["steps"]) == len(checks), "Incomplete plan")
    for step, (name, command) in zip(report["steps"], checks):
        require(step["name"] == name and step["command"] == command and step["cwd"] == workdir(name)
                and step["exit_code"] == 0, f"Missing or failed check {name}")
        require(step["evidence"] == evidence(out, name, binaries), f"Changed evidence for {name}")
    summaries = {s["name"]: s["evidence"]["summary"] for s in report["steps"]}
    if "workspace" in summaries:
        check_coverage(host, summaries)
    print(f"Verified {len(checks)} checks on {host} for tree {current['tree']} from {report['commit']}")


def now():
    return datetime.now(timezone.utc).isoformat(timespec="seconds")


def save(out, report):
    temp = out / "report.tmp"
    temp.write_text(json.dumps(report, indent=2) + "\n")
    temp.replace(out / "report.json")


def run(out, current):
    host = platform.system()
    checks = plan(host)
    env = environment()
    versions = {tool: capture(*shlex.split(tool), "--version", env=env)
                for tool in ("rustc", "cargo", "cargo deny", "bun", "node", "python3")}
    versions["chrome"] = capture(env["SAHASRA_CHROMIUM_BIN"], "--version", env=env)
    report = {**current, "version": 1, "platform": host, "arch": platform.machine(),
              "kernel": platform.release(), "tools": versions, "started": now(), "passed": False,
              "not_applicable": coverage(host), "steps": [], "binaries": {}}
    print(f"Checking {current['commit']} on {host}. Evidence in {out}", flush=True)
    for note in coverage(host):
        print(f"N/A  {note}", flush=True)
    try:
        for i, (name, command) in enumerate(checks, 1):
            print(f"[{i:02}/{len(checks)}] {name}", end=" ", flush=True)
            started = time.monotonic()
            args = shlex.split(command)
            if name in RESULTS:
                args.extend(["--output", str(out / f"{name}.json")])
            step = {"name": name, "command": command, "cwd": workdir(name), "started": now()}
            report["steps"].append(step)
            log = out / f"{name}.log"
            with log.open("xb") as stream:
                result = subprocess.run(args, cwd=ROOT / step["cwd"], env={**env, **step_env(name)},
                                        stdin=subprocess.DEVNULL, stdout=stream, stderr=subprocess.STDOUT,
                                        timeout=1800)
            step.update(exit_code=result.returncode, seconds=round(time.monotonic() - started, 2))
            require(result.returncode == 0, f"Failure in {name}. See {log}")
            if name == "build":
                report["binaries"] = binary_hashes()
            if name in ("actions", "browser-sdks"):
                require(report["binaries"] == binary_hashes(), f"Debug binaries changed during {name}")
            if name == "downloads":
                require(digest(BIN / "sahasra") == report["binaries"]["cli"], "Download CLI changed")
            step["evidence"] = evidence(out, name, report["binaries"])
            print(f"PASS {step['seconds']}s", step["evidence"]["summary"] or "", flush=True)
            save(out, report)
        require(current == revision(), "Commit or tree changed during verification")
        report["passed"] = True
    finally:
        report["finished"] = now()
        save(out, report)
    try:
        verify(out, current)
    except Exception:
        report["passed"] = False
        save(out, report)
        raise


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    options = parser.add_mutually_exclusive_group()
    options.add_argument("--out", type=Path, help="new evidence directory (default under target/local-ci)")
    options.add_argument("--verify", type=Path, help="check saved evidence against the current clean tree")
    args = parser.parse_args()
    current = revision()
    if args.verify:
        verify(args.verify, current)
        return
    if args.out:
        out = args.out.resolve()
        if ROOT in out.parents:
            require(ROOT / "target" in out.parents, "Store evidence under target/ or outside the checkout")
        out.mkdir(mode=0o700, parents=True)
    else:
        base = ROOT / "target/local-ci"
        base.mkdir(parents=True, exist_ok=True)
        out = Path(tempfile.mkdtemp(prefix=current["commit"][:12] + "-", dir=base))
    run(out, current)


if __name__ == "__main__":
    try:
        main()
    except (OSError, ValueError, KeyError, IndexError, TypeError, subprocess.SubprocessError) as exc:
        sys.exit(f"Local CI failed — {exc}")
