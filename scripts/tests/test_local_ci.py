"""Check workflow coverage and reject incomplete local CI evidence."""

import json
import shlex
import sys
import tempfile
import unittest
from pathlib import Path
from unittest.mock import patch

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
import local_ci as ci


def normalized(command):
    args = shlex.split(command.removesuffix(" || bun install"))
    while args and args[0].split("=")[0] in ("TRIALS", "SAHASRA_CHROMIUM_NO_SANDBOX",
                                           "SAHASRA_E2E_CHROME_REQUIRED", "RUSTDOCFLAGS"):
        args.pop(0)
    if "--locked" in args:
        args.remove("--locked")
    if "--format" in args:
        i = args.index("--format")
        if args[i:i + 2] == ["--format", "json"]:
            del args[i:i + 2]
    return tuple(args)


class LocalChecks(unittest.TestCase):
    def test_ci_commands_have_local_equivalents(self):
        jobs = json.loads(ci.capture("bun", "-e",
            'console.log(JSON.stringify(Bun.YAML.parse(await Bun.file(".github/workflows/ci.yml").text()).jobs))'))
        actual = {(ci.workdir(name), normalized(cmd)) for name, cmd in ci.plan("Linux")}
        for job in jobs.values():
            default = job.get("defaults", {}).get("run", {}).get("working-directory", ".")
            for step in job["steps"]:
                if step.get("name") == "Install Linux Tauri v2 system dependencies":
                    continue
                if step.get("uses", "").startswith("EmbarkStudios/cargo-deny-action@"):
                    opts = step["with"]
                    self.assertIn((".", normalized(f"cargo deny {opts['arguments']} {opts['command']}")), actual)
                for line in step.get("run", "").splitlines():
                    if line.strip():
                        self.assertIn((step.get("working-directory", default), normalized(line)), actual)
        linux = dict(ci.plan("Linux"))
        self.assertEqual(linux.pop("https-nss"), ci.HTTPS)
        self.assertEqual(linux, dict(ci.plan("Darwin")))

    def test_pinned_inputs(self):
        with patch.dict("os.environ", {"SAHASRA_TOKEN": "fixture", "SAHASRAD_BIN": "release",
                                       "PYTHONOPTIMIZE": "1", "SAHASRA_CHROMIUM_BIN": sys.executable}):
            env = ci.environment()
        self.assertFalse({"PYTHONOPTIMIZE", "SAHASRA_TOKEN", "SAHASRAD_BIN"} & env.keys())
        self.assertEqual(env["SAHASRA_E2E_CHROME_REQUIRED"], "1")
        self.assertEqual(ci.step_env("rustdoc"), {"RUSTDOCFLAGS": "-D warnings"})
        self.assertEqual(ci.step_env("downloads")["SAHASRA_DOWNLOAD_TEST_CLI"], str(ci.BIN / "sahasra"))
        for name in ("launcher", "packaging"):
            self.assertEqual(ci.step_env(name)["SAHASRA_BIN"], str(ci.BIN / "sahasra"))
        for name in ["actions", "targeting", "p0", "scheduling"]:
            self.assertEqual(ci.step_env(name)["SAHASRAD_BIN"], str(ci.BIN / "sahasrad"))

    def test_no_relink_during_live_binary_checks(self):
        checks = dict(ci.plan("Linux"))
        after_build = list(checks)[list(checks).index("build") + 1:]
        consumers = after_build[:after_build.index("browser-sdks") + 1]
        self.assertTrue({"launcher", "packaging", "https-nss", "pool", "wake",
                         "actions", "targeting", "p0", "scheduling"} <= set(consumers))
        self.assertFalse(any(checks[name].startswith("cargo ") for name in consumers))
        self.assertIn("downloads", after_build)

    def test_warn_skip_and_empty_are_failures(self):
        gates = [{"gateId": f"BG-{i:02}", "status": "PASS",
                  "checks": [{"metric": str(m), "status": "PASS"} for m in range(5)]}
                 for i in range(1, 9)]
        gates[4]["checks"][0] = {"metric": "grid6_desk_cpu_pct", "status": "SKIP"}
        data = {"mode": "synthetic-harness", "summary": {"overallStatus": "PASS"}, "gates": gates}
        ci.validate_result("harness", data, {})
        gates[3]["checks"][0]["status"] = "SKIP"
        with self.assertRaises(ValueError):
            ci.validate_result("harness", data, {})
        gates[3]["checks"][0]["status"] = "PASS"
        for status in ["WARN", "SKIP", "FAIL"]:
            gates[3]["status"] = status
            with self.assertRaises(ValueError):
                ci.validate_result("harness", data, {})
        with self.assertRaises(ValueError):
            ci.inspect_log("tabs", "test result: ok. 0 passed; 0 failed; 0 ignored")
        with self.assertRaises(ValueError):
            ci.inspect_log("workspace", "test result: ok. 1 passed; 0 failed; 0 ignored")
        with self.assertRaises(ValueError):
            ci.validate_result("actions", {"rows": []}, {})
        for log in ("executes live JSON-RPC # SKIP\n# pass 12\n# skipped 1", "ℹ pass 12\nℹ skipped 0"):
            with self.assertRaises(ValueError):
                ci.inspect_log("launcher", log)

    def test_reruns_match_names_and_packaging_skips_are_scoped(self):
        summaries = {"workspace": {"ignored": 2, "ignored_cases": ["a", "b"]},
                     "recovery": {"rerun_cases": ["b"]}, "downloads": {"rerun_cases": ["a"]},
                     "packaging": {"skips": []}}
        ci.check_coverage("Darwin", summaries)
        summaries["recovery"]["rerun_cases"] = ["a"]
        with self.assertRaises(ValueError):
            ci.check_coverage("Darwin", summaries)
        summaries["recovery"]["rerun_cases"] = ["b"]
        summaries["packaging"]["skips"] = ["launchd plist plutil -lint (plutil not available on this OS)"]
        ci.check_coverage("Linux", summaries)
        with self.assertRaises(ValueError):
            ci.check_coverage("Darwin", summaries)

    def test_p0_needs_all_trials_and_matching_binaries(self):
        ids = [18, 29, 30, 33, 36, 38, 51, 52, 54, 55, 56]
        rows = [{"id": ids[n % 11], "iteration": trial, "scenario": str(n), "passed": True}
                for n in range(15) for trial in (1, 2, 3)]
        data = {"trials": 3, "rows": rows, "passed": ids, "metadata": {"sha256": {"cli": "a"}}}
        ci.validate_result("p0", data, {"cli": "a"})
        with self.assertRaises(ValueError):
            ci.validate_result("p0", data, {"cli": "b"})
        rows[-1] = rows[2]
        with self.assertRaises(ValueError):
            ci.validate_result("p0", data, {"cli": "a"})

    @patch.object(ci, "plan", return_value=[("fmt", "cargo fmt --all -- --check")])
    def test_verify_accepts_same_tree_and_rejects_incomplete_or_changed_evidence(self, plan):
        with tempfile.TemporaryDirectory() as tmp:
            out = Path(tmp)
            log = out / "fmt.log"
            log.write_text("")
            step = {"name": "fmt", "command": plan.return_value[0][1], "cwd": ".",
                    "exit_code": 0, "evidence": ci.evidence(out, "fmt", {})}
            report = {"version": 1, "tree": "a" * 40, "commit": "b" * 40, "platform": "Linux",
                      "passed": True, "steps": [step], "not_applicable": [],
                      "binaries": {"cli": "a" * 64, "daemon": "b" * 64}}
            current = {"tree": report["tree"], "commit": "c" * 40}
            for invalid in [{"passed": False}, {"steps": []}, {"tree": "d" * 40},
                            {"steps": [dict(step, exit_code=1)]}]:
                ci.save(out, {**report, **invalid})
                with self.assertRaises(ValueError):
                    ci.verify(out, current)
            ci.save(out, report)
            with patch("builtins.print"):
                ci.verify(out, current)
            log.write_text("edited")
            with self.assertRaises(ValueError):
                ci.verify(out, current)


if __name__ == "__main__":
    unittest.main(verbosity=2)
