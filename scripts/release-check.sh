#!/usr/bin/env bash
set -euo pipefail

# Release readiness validator for Sahasra.
# Compatible with Bash 3.2+ on macOS and Linux.

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
REPO_ROOT="$(cd "${SCRIPT_DIR}/.." && pwd)"

ALLOW_DIRTY=0
OUTPUT_JSON=0

usage() {
  printf '%s\n' \
    "Usage: release-check.sh [OPTIONS]" \
    "" \
    "Validate Sahasra release readiness (version alignment, governance files, git cleanliness)." \
    "" \
    "Options:" \
    "  --allow-dirty    Allow uncommitted git changes (reported as WARN instead of FAIL)." \
    "  --json           Emit strictly valid JSON report to stdout." \
    "  -h, --help       Show this help message and exit."
}

die() {
  printf 'error: %s\n' "$*" >&2
  exit 1
}

die_usage() {
  printf 'error: %s\n' "$*" >&2
  printf 'Run with --help for usage.\n' >&2
  exit 2
}

parse_args() {
  while [ "$#" -gt 0 ]; do
    case "$1" in
      --allow-dirty)
        ALLOW_DIRTY=1
        shift
        ;;
      --json)
        OUTPUT_JSON=1
        shift
        ;;
      -h|--help)
        usage
        exit 0
        ;;
      *)
        die_usage "unknown option: $1"
        ;;
    esac
  done
}

main() {
  parse_args "$@"

  if ! command -v python3 >/dev/null 2>&1; then
    die "python3 is required to run release-check.sh"
  fi

  python3 -c '
import datetime
import json
import os
import re
import subprocess
import sys

try:
    import tomllib  # Python 3.11+
except ImportError:
    tomllib = None

repo_root = sys.argv[1]
allow_dirty = sys.argv[2] == "1"
output_json = sys.argv[3] == "1"

SEMVER_RE = re.compile(
    r"^[0-9]+\.[0-9]+\.[0-9]+(?:-[0-9A-Za-z-]+(?:\.[0-9A-Za-z-]+)*)?(?:\+[0-9A-Za-z-]+(?:\.[0-9A-Za-z-]+)*)?$"
)


def parse_toml_version(path, section_path):
    with open(path, "rb") as fh:
        raw = fh.read()
    if tomllib is not None:
        data = tomllib.loads(raw.decode("utf-8"))
        node = data
        for key in section_path:
            if not isinstance(node, dict) or key not in node:
                return None, "missing [" + ".".join(section_path) + "]"
            node = node[key]
        val = node.get("version") if isinstance(node, dict) else None
        if not isinstance(val, str):
            return None, "missing string version in [" + ".".join(section_path) + "]"
        return val.strip(), None

    # Fallback parser for Python < 3.11 without tomllib.
    target_header = "[" + ".".join(section_path) + "]"
    in_section = False
    for raw_line in raw.decode("utf-8").splitlines():
        line = raw_line.strip()
        if not line or line.startswith("#"):
            continue
        if line.startswith("[") and line.endswith("]"):
            in_section = line == target_header
            continue
        if in_section:
            m = re.match(r"^version\s*=\s*\"([^\"]+)\"", line)
            if m:
                return m.group(1).strip(), None
    return None, "missing string version in " + target_header


def parse_json_version(path):
    with open(path, "r", encoding="utf-8") as fh:
        data = json.load(fh)
    val = data.get("version") if isinstance(data, dict) else None
    if not isinstance(val, str):
        return None, "missing string version key"
    return val.strip(), None


version_specs = [
    ("Cargo.toml", "toml", ("workspace", "package"), True),
    ("apps/sahasra-desk/package.json", "json", None, True),
    ("apps/sahasra-desk/src-tauri/Cargo.toml", "toml", ("package",), True),
    ("apps/sahasra-desk/src-tauri/tauri.conf.json", "json", None, False),
]

versions = {}
version_errors = []

for rel_path, kind, section, required in version_specs:
    full_path = os.path.join(repo_root, rel_path)
    if not os.path.isfile(full_path):
        if required:
            versions[rel_path] = None
            version_errors.append(rel_path + ": file missing")
        continue
    try:
        if kind == "toml":
            ver, err = parse_toml_version(full_path, section)
        else:
            ver, err = parse_json_version(full_path)
    except Exception as exc:
        ver, err = None, "parse error (" + str(exc) + ")"

    versions[rel_path] = ver
    if err is not None:
        version_errors.append(rel_path + ": " + err)
    elif not SEMVER_RE.match(ver):
        version_errors.append(rel_path + ": invalid SemVer \"" + ver + "\"")

unique_versions = sorted({v for v in versions.values() if isinstance(v, str)})
checks = []
aligned_version = None

if version_errors:
    checks.append({
        "id": "version_alignment",
        "status": "fail",
        "detail": "; ".join(version_errors),
    })
elif len(unique_versions) != 1:
    summary = ", ".join(k + "=" + str(v) for k, v in versions.items())
    checks.append({
        "id": "version_alignment",
        "status": "fail",
        "detail": "version mismatch across manifests (" + summary + ")",
    })
else:
    aligned_version = unique_versions[0]
    checks.append({
        "id": "version_alignment",
        "status": "pass",
        "detail": "all " + str(len(versions)) + " version manifests aligned at " + aligned_version,
    })

compliance_files = [
    ("compliance_license", "LICENSE"),
    ("compliance_deny_toml", "deny.toml"),
    ("compliance_rust_toolchain", "rust-toolchain.toml"),
]

for check_id, rel_path in compliance_files:
    full_path = os.path.join(repo_root, rel_path)
    if not os.path.isfile(full_path):
        checks.append({
            "id": check_id,
            "status": "fail",
            "detail": rel_path + " is missing",
        })
    else:
        size = os.path.getsize(full_path)
        if size == 0:
            checks.append({
                "id": check_id,
                "status": "fail",
                "detail": rel_path + " is empty (0 bytes)",
            })
        else:
            with open(full_path, "r", encoding="utf-8", errors="replace") as fh:
                has_content = bool(fh.read().strip())
            if not has_content:
                checks.append({
                    "id": check_id,
                    "status": "fail",
                    "detail": rel_path + " contains only whitespace",
                })
            else:
                checks.append({
                    "id": check_id,
                    "status": "pass",
                    "detail": rel_path + " present and non-empty (" + str(size) + " bytes)",
                })


def run_git(args):
    return subprocess.run(
        ["git", "-C", repo_root] + args,
        stdout=subprocess.PIPE,
        stderr=subprocess.PIPE,
        text=True,
        check=False,
    )


branch_proc = run_git(["rev-parse", "--abbrev-ref", "HEAD"])
commit_proc = run_git(["rev-parse", "--short", "HEAD"])
status_proc = run_git(["status", "--porcelain"])

branch = branch_proc.stdout.strip() if branch_proc.returncode == 0 else "unknown"
commit = commit_proc.stdout.strip() if commit_proc.returncode == 0 else "unknown"

if status_proc.returncode != 0:
    dirty = True
    checks.append({
        "id": "git_clean",
        "status": "warn" if allow_dirty else "fail",
        "detail": "unable to inspect git status (" + status_proc.stderr.strip() + ")",
    })
else:
    dirty_lines = [ln for ln in status_proc.stdout.splitlines() if ln.strip()]
    dirty = len(dirty_lines) > 0
    if not dirty:
        checks.append({
            "id": "git_clean",
            "status": "pass",
            "detail": "working tree is clean",
        })
    elif allow_dirty:
        checks.append({
            "id": "git_clean",
            "status": "warn",
            "detail": "working tree has " + str(len(dirty_lines)) + " uncommitted change(s) (allowed via --allow-dirty)",
        })
    else:
        checks.append({
            "id": "git_clean",
            "status": "fail",
            "detail": "working tree has " + str(len(dirty_lines)) + " uncommitted change(s); commit/stash or pass --allow-dirty",
        })

ok = all(c["status"] != "fail" for c in checks)
has_warn = any(c["status"] == "warn" for c in checks)
timestamp = datetime.datetime.now(datetime.timezone.utc).strftime("%Y-%m-%dT%H:%M:%SZ")

report = {
    "ok": ok,
    "version": aligned_version,
    "versions": versions,
    "git": {
        "branch": branch,
        "commit": commit,
        "dirty": dirty,
        "allow_dirty": allow_dirty,
    },
    "checks": checks,
    "timestamp": timestamp,
}

if output_json:
    sys.stdout.write(json.dumps(report, indent=2) + "\n")
else:
    print("Sahasra Release Readiness Check")
    print("  Repo root: " + repo_root)
    print("  Git:       " + branch + " @ " + commit + (" (dirty)" if dirty else " (clean)"))
    print("  Timestamp: " + timestamp)
    print("")
    print("Version Manifests:")
    for rel_path, ver in versions.items():
        print("  - " + rel_path.ljust(44) + " " + (ver if ver is not None else "<missing/invalid>"))
    print("")
    print("Checks:")
    tag_map = {"pass": "[PASS]", "warn": "[WARN]", "fail": "[FAIL]"}
    for c in checks:
        print("  " + tag_map[c["status"]] + " " + c["id"] + ": " + c["detail"])
    print("")
    if ok and not has_warn:
        verdict = "READY (" + str(aligned_version) + ")"
    elif ok and has_warn:
        verdict = "READY WITH WARNINGS (" + str(aligned_version) + ")"
    else:
        verdict = "NOT READY"
    print("Verdict: " + verdict)

sys.exit(0 if ok else 1)
' "${REPO_ROOT}" "${ALLOW_DIRTY}" "${OUTPUT_JSON}"
}

main "$@"
