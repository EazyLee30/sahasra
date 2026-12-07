#!/usr/bin/env bash
set -euo pipefail

# Packaging & release asset verification suite for Sahasra.
# Compatible with Bash 3.2+ on macOS and Linux.

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
REPO_ROOT="$(cd "${SCRIPT_DIR}/../.." && pwd)"

PASS_COUNT=0
FAIL_COUNT=0
SKIP_COUNT=0
TEST_TMP=""

cleanup() {
  if [ -n "${TEST_TMP}" ] && [ -d "${TEST_TMP}" ]; then
    rm -rf "${TEST_TMP}"
  fi
}

trap cleanup EXIT INT TERM
TEST_TMP="$(mktemp -d "${TMPDIR:-/tmp}/sahasra-packaging-test.XXXXXX")"

pass() {
  PASS_COUNT=$((PASS_COUNT + 1))
  printf '[PASS] %s\n' "$1"
}

fail() {
  FAIL_COUNT=$((FAIL_COUNT + 1))
  printf '[FAIL] %s\n' "$1" >&2
}

skip() {
  SKIP_COUNT=$((SKIP_COUNT + 1))
  printf '[SKIP] %s (%s)\n' "$1" "$2"
}

assert_file_nonempty() {
  local label="$1"
  local rel_path="$2"
  local full_path="${REPO_ROOT}/${rel_path}"
  if [ -f "${full_path}" ] && [ -s "${full_path}" ]; then
    pass "${label}: ${rel_path} exists and is non-empty"
  else
    fail "${label}: ${rel_path} is missing or empty"
  fi
}

assert_contains() {
  local haystack="$1"
  local needle="$2"
  case "${haystack}" in
    *"${needle}"*) return 0 ;;
    *) return 1 ;;
  esac
}

WORKSPACE_VERSION=""
YAML_PARSER_ENGINE=""

read_workspace_version() {
  if [ -n "${WORKSPACE_VERSION}" ]; then
    printf '%s' "${WORKSPACE_VERSION}"
    return 0
  fi

  WORKSPACE_VERSION="$(python3 -c '
import re
import sys

try:
    import tomllib  # Python 3.11+
except ImportError:
    tomllib = None

with open(sys.argv[1], "r", encoding="utf-8") as fh:
    text = fh.read()

ver = None
if tomllib is not None:
    data = tomllib.loads(text)
    ws = data.get("workspace")
    if isinstance(ws, dict):
        pkg = ws.get("package")
        if isinstance(pkg, dict):
            ver = pkg.get("version")
else:
    in_ws_pkg = False
    for raw in text.splitlines():
        line = raw.strip()
        if not line or line.startswith("#"):
            continue
        if line.startswith("[") and line.endswith("]"):
            in_ws_pkg = (line == "[workspace.package]")
            continue
        if in_ws_pkg:
            m = re.match(r"^version\s*=\s*\"([^\"]+)\"", line)
            if m:
                ver = m.group(1).strip()
                break

if not isinstance(ver, str) or not ver.strip():
    raise SystemExit("could not determine [workspace.package].version from Cargo.toml")
print(ver.strip())
' "${REPO_ROOT}/Cargo.toml")"
  printf '%s' "${WORKSPACE_VERSION}"
}

# Portable YAML -> JSON loader: prefers Ruby Psych, falls back to Python PyYAML.
# Exit codes: 0 = parsed ok, 1 = parse error, 2 = no YAML parser available.
parse_yaml_to_json() {
  local yaml_path="$1"
  local json_out="$2"
  YAML_PARSER_ENGINE=""

  if command -v ruby >/dev/null 2>&1; then
    YAML_PARSER_ENGINE="Ruby Psych"
    if ruby -ryaml -rjson -e '
data = YAML.load_file(ARGV[0])
File.write(ARGV[1], JSON.generate(data))
' "${yaml_path}" "${json_out}"; then
      return 0
    else
      return 1
    fi
  fi

  if command -v python3 >/dev/null 2>&1 && python3 -c 'import yaml' >/dev/null 2>&1; then
    YAML_PARSER_ENGINE="Python PyYAML"
    if python3 -c '
import json
import sys
import yaml

def normalize(obj):
    if isinstance(obj, dict):
        out = {}
        for k, v in obj.items():
            if isinstance(k, bool):
                key = "true" if k else "false"
            else:
                key = str(k)
            out[key] = normalize(v)
        return out
    if isinstance(obj, list):
        return [normalize(x) for x in obj]
    return obj

with open(sys.argv[1], "r", encoding="utf-8") as fh:
    data = yaml.safe_load(fh)
with open(sys.argv[2], "w", encoding="utf-8") as out_fh:
    json.dump(normalize(data), out_fh, default=str)
' "${yaml_path}" "${json_out}"; then
      return 0
    else
      return 1
    fi
  fi

  return 2
}

# ------------------------------------------------------------------------------
# 1. Shell script syntax (bash -n) & executable bits (-x)
# ------------------------------------------------------------------------------
test_shell_scripts() {
  local script rel_path found_any=0

  for script in "${REPO_ROOT}"/scripts/*.sh "${REPO_ROOT}"/scripts/tests/*.sh; do
    [ -e "${script}" ] || continue
    found_any=1
    rel_path="${script#"${REPO_ROOT}/"}"
    if bash -n "${script}"; then
      pass "bash -n syntax check: ${rel_path}"
    else
      fail "bash -n syntax check failed: ${rel_path}"
    fi

    if [ -x /bin/bash ]; then
      if /bin/bash -n "${script}"; then
        pass "/bin/bash -n (Bash 3.2 compat) syntax check: ${rel_path}"
      else
        fail "/bin/bash -n syntax check failed: ${rel_path}"
      fi
    fi
  done

  if [ "${found_any}" -eq 0 ]; then
    fail "no shell scripts found under scripts/"
  fi

  for rel_path in \
    "scripts/install.sh" \
    "scripts/local-release.sh" \
    "scripts/build-linux-docker.sh" \
    "scripts/notarize-macos.sh" \
    "scripts/verify-workspace.sh" \
    "scripts/release-check.sh" \
    "scripts/tests/test_packaging.sh"
  do
    if [ -f "${REPO_ROOT}/${rel_path}" ] && [ -x "${REPO_ROOT}/${rel_path}" ]; then
      pass "executable bit (-x): ${rel_path}"
    else
      fail "missing file or executable bit (-x): ${rel_path}"
    fi
  done
}

# ------------------------------------------------------------------------------
# 2. scripts/install.sh --dry-run matrix, zero mutations & invalid target reject
# ------------------------------------------------------------------------------
run_install_dry_run_case() {
  local label="$1"
  local os_val="$2"
  local arch_val="$3"
  local ver_val="$4"
  local expected_target="$5"
  local expected_archive="$6"
  local checksum_flag="$7"
  local expected_checksum_state="$8"

  local prefix_dir="${TEST_TMP}/prefix-${expected_target}-${ver_val}"
  local dry_tmp="${TEST_TMP}/tmp-${expected_target}-${ver_val}"
  local dry_home="${TEST_TMP}/home-${expected_target}-${ver_val}"
  local out=""

  mkdir -p "${dry_tmp}"

  if out="$(TMPDIR="${dry_tmp}" SAHASRA_HOME="${dry_home}" \
    "${REPO_ROOT}/scripts/install.sh" \
      --dry-run \
      --os "${os_val}" \
      --arch "${arch_val}" \
      --version "${ver_val}" \
      --prefix "${prefix_dir}" \
      "${checksum_flag}" 2>&1)"; then
    :
  else
    fail "install.sh dry-run (${label}): exited non-zero: ${out}"
    return 0
  fi

  local err=""
  assert_contains "${out}" "${expected_target}" || err="${err} missing target '${expected_target}';"
  assert_contains "${out}" "${expected_archive}" || err="${err} missing archive '${expected_archive}';"
  assert_contains "${out}" "SHA256SUMS" || err="${err} missing SHA256SUMS URL;"
  assert_contains "${out}" "${expected_checksum_state}" || err="${err} missing checksum state '${expected_checksum_state}';"
  assert_contains "${out}" "${prefix_dir}/bin/sahasra" || err="${err} missing sahasra destination;"
  assert_contains "${out}" "${prefix_dir}/bin/sahasrad" || err="${err} missing sahasrad destination;"

  if [ -e "${prefix_dir}" ]; then
    err="${err} custom --prefix '${prefix_dir}' was created during --dry-run;"
  fi
  if [ -e "${dry_home}" ]; then
    err="${err} SAHASRA_HOME '${dry_home}' was created during --dry-run;"
  fi
  if [ -n "$(ls -A "${dry_tmp}")" ]; then
    err="${err} TMPDIR '${dry_tmp}' was mutated during --dry-run;"
  fi

  if [ -z "${err}" ]; then
    pass "install.sh --dry-run (${label}): plan verified & zero filesystem mutations"
  else
    fail "install.sh --dry-run (${label}):${err}"
  fi
}

test_install_script() {
  local help_out=""
  if help_out="$("${REPO_ROOT}/scripts/install.sh" --help 2>&1)" \
    && assert_contains "${help_out}" "--dry-run" \
    && assert_contains "${help_out}" "--verify-checksum"; then
    pass "install.sh --help exits 0 and documents key options"
  else
    fail "install.sh --help failed or missing option documentation"
  fi

  run_install_dry_run_case "darwin-arm64" "darwin" "arm64" "0.1.0" \
    "darwin-arm64" "sahasra-v0.1.0-darwin-arm64.tar.gz" "--verify-checksum" "enabled (SHA-256)"

  run_install_dry_run_case "darwin-x86_64" "darwin" "x86_64" "v0.2.5" \
    "darwin-x86_64" "sahasra-v0.2.5-darwin-x86_64.tar.gz" "--verify-checksum" "enabled (SHA-256)"

  run_install_dry_run_case "linux-x86_64" "linux" "x86_64" "0.1.0" \
    "linux-x86_64" "sahasra-v0.1.0-linux-x86_64.tar.gz" "--verify-checksum" "enabled (SHA-256)"

  run_install_dry_run_case "linux-aarch64" "linux" "aarch64" "1.2.3" \
    "linux-aarch64" "sahasra-v1.2.3-linux-aarch64.tar.gz" "--no-verify-checksum" "disabled (--no-verify-checksum)"

  # Verify env var overrides (SAHASRA_OS / SAHASRA_ARCH) with zero mutations.
  local env_prefix="${TEST_TMP}/prefix-env-override"
  local env_out=""
  if env_out="$(SAHASRA_OS=linux SAHASRA_ARCH=aarch64 "${REPO_ROOT}/scripts/install.sh" \
      --dry-run --verify-checksum --version 0.1.0 --prefix "${env_prefix}" 2>&1)" \
    && assert_contains "${env_out}" "linux-aarch64" \
    && assert_contains "${env_out}" "sahasra-v0.1.0-linux-aarch64.tar.gz" \
    && [ ! -e "${env_prefix}" ]; then
    pass "install.sh --dry-run env overrides (SAHASRA_OS/SAHASRA_ARCH) & zero mutations"
  else
    fail "install.sh --dry-run env override check failed"
  fi

  # Invalid OS / arch must fail with non-zero exit.
  local bad_out=""
  if bad_out="$("${REPO_ROOT}/scripts/install.sh" --dry-run --os windows --arch x86_64 2>&1)"; then
    fail "install.sh unexpectedly succeeded for invalid OS 'windows'"
  else
    pass "install.sh rejects invalid OS (windows) with non-zero exit"
  fi

  if bad_out="$("${REPO_ROOT}/scripts/install.sh" --dry-run --os linux --arch sparc64 2>&1)"; then
    fail "install.sh unexpectedly succeeded for invalid arch 'sparc64'"
  else
    pass "install.sh rejects invalid arch (linux/sparc64) with non-zero exit"
  fi

  if bad_out="$("${REPO_ROOT}/scripts/install.sh" --dry-run --os darwin --arch riscv64 2>&1)"; then
    fail "install.sh unexpectedly succeeded for invalid arch 'darwin/riscv64'"
  else
    pass "install.sh rejects invalid arch (darwin/riscv64) with non-zero exit"
  fi
}

# ------------------------------------------------------------------------------
# 3. scripts/release-check.sh (--json & human) and scripts/verify-workspace.sh
# ------------------------------------------------------------------------------
test_release_and_verify_scripts() {
  if ! command -v python3 >/dev/null 2>&1; then
    fail "python3 is required for release-check.sh and packaging tests"
    return 0
  fi

  local json_file="${TEST_TMP}/release-check.json"
  if "${REPO_ROOT}/scripts/release-check.sh" --allow-dirty --json > "${json_file}"; then
    pass "release-check.sh --allow-dirty --json exited 0"
  else
    fail "release-check.sh --allow-dirty --json exited non-zero"
    return 0
  fi

  if python3 -m json.tool "${json_file}" >/dev/null; then
    pass "release-check.sh --json output is strictly valid JSON (python3 -m json.tool)"
  else
    fail "release-check.sh --json output failed python3 -m json.tool validation"
    return 0
  fi

  local expected_ver=""
  expected_ver="$(read_workspace_version)"

  if python3 -c '
import json, sys

with open(sys.argv[1], "r", encoding="utf-8") as fh:
    data = json.load(fh)
expected_ver = sys.argv[2]

assert data.get("ok") is True, "expected ok=True, got %r" % (data.get("ok"),)
assert data.get("version") == expected_ver, "expected version=%s, got %r" % (expected_ver, data.get("version"))

versions = data.get("versions")
assert isinstance(versions, dict), "versions must be a JSON object"
expected_manifests = [
    "Cargo.toml",
    "apps/sahasra-desk/package.json",
    "apps/sahasra-desk/src-tauri/Cargo.toml",
    "apps/sahasra-desk/src-tauri/tauri.conf.json",
]
for mf in expected_manifests:
    assert versions.get(mf) == expected_ver, "expected %s=%s, got %r" % (mf, expected_ver, versions.get(mf))

checks = {c["id"]: c for c in data.get("checks", [])}
for required_pass in ("version_alignment", "compliance_license", "compliance_deny_toml", "compliance_rust_toolchain"):
    assert required_pass in checks, "missing check %s" % (required_pass,)
    assert checks[required_pass]["status"] == "pass", "expected %s=pass, got %r" % (required_pass, checks[required_pass])

assert "git_clean" in checks, "missing check git_clean"
assert checks["git_clean"]["status"] in ("pass", "warn"), "unexpected git_clean status: %r" % (checks["git_clean"],)

git_info = data.get("git")
assert isinstance(git_info, dict), "git metadata must be a JSON object"
assert git_info.get("allow_dirty") is True, "expected git.allow_dirty=True, got %r" % (git_info,)
assert isinstance(git_info.get("dirty"), bool), "git.dirty must be bool"
assert data.get("timestamp"), "timestamp must be non-empty"
' "${json_file}" "${expected_ver}"; then
    pass "release-check.sh --json assertions (ok=True, version=${expected_ver}, LICENSE, deny.toml, git metadata)"
  else
    fail "release-check.sh --json semantic assertions failed"
  fi

  local human_out=""
  if human_out="$("${REPO_ROOT}/scripts/release-check.sh" --allow-dirty 2>&1)" \
    && assert_contains "${human_out}" "${expected_ver}" \
    && assert_contains "${human_out}" "[PASS]" \
    && assert_contains "${human_out}" "version_alignment" \
    && assert_contains "${human_out}" "compliance_license" \
    && assert_contains "${human_out}" "compliance_deny_toml" \
    && assert_contains "${human_out}" "Verdict: READY"; then
    pass "release-check.sh --allow-dirty human output verified"
  else
    fail "release-check.sh --allow-dirty human output check failed"
  fi

  local verify_help=""
  if verify_help="$("${REPO_ROOT}/scripts/verify-workspace.sh" --help 2>&1)" \
    && assert_contains "${verify_help}" "--rust-only" \
    && assert_contains "${verify_help}" "--desk-only" \
    && assert_contains "${verify_help}" "--fast"; then
    pass "verify-workspace.sh --help exits 0 and documents options"
  else
    fail "verify-workspace.sh --help check failed"
  fi

  local combo_out=""
  if combo_out="$("${REPO_ROOT}/scripts/verify-workspace.sh" --rust-only --desk-only 2>&1)"; then
    fail "verify-workspace.sh unexpectedly accepted --rust-only --desk-only"
  else
    pass "verify-workspace.sh rejects invalid combo (--rust-only --desk-only)"
  fi
}

# ------------------------------------------------------------------------------
# 4. packaging/launchd/com.sahasra.daemon.plist
# ------------------------------------------------------------------------------
test_launchd_plist() {
  local plist="${REPO_ROOT}/packaging/launchd/com.sahasra.daemon.plist"
  assert_file_nonempty "launchd plist" "packaging/launchd/com.sahasra.daemon.plist"
  [ -f "${plist}" ] || return 0

  if command -v plutil >/dev/null 2>&1; then
    if plutil -lint "${plist}" >/dev/null; then
      pass "launchd plist passes plutil -lint"
    else
      fail "launchd plist failed plutil -lint"
    fi
  else
    skip "launchd plist plutil -lint" "plutil not available on this OS"
  fi

  if python3 -c '
import plistlib
import sys
import xml.etree.ElementTree as ET

path = sys.argv[1]
tree = ET.parse(path)
root = tree.getroot()
assert root.tag == "plist", "expected root <plist>, got <%s>" % (root.tag,)
assert root.find("dict") is not None, "plist must contain top-level <dict>"

with open(path, "rb") as fh:
    data = plistlib.load(fh)

assert data.get("Label") == "com.sahasra.daemon", "unexpected Label: %r" % (data.get("Label"),)

prog_args = data.get("ProgramArguments")
assert isinstance(prog_args, list) and len(prog_args) >= 1, "ProgramArguments must be non-empty list"
assert prog_args[0].endswith("/sahasrad"), "ProgramArguments[0] must invoke sahasrad, got %r" % (prog_args[0],)

assert data.get("RunAtLoad") is True, "RunAtLoad must be True, got %r" % (data.get("RunAtLoad"),)

keep_alive = data.get("KeepAlive")
assert keep_alive is True or (isinstance(keep_alive, dict) and keep_alive.get("SuccessfulExit") is False), (
    "KeepAlive must be True or dict(SuccessfulExit=False), got %r" % (keep_alive,)
)

umask = data.get("Umask")
assert type(umask) is int and umask == 63, "Umask must be integer 63 (octal 0077), got %r (%s)" % (umask, type(umask).__name__)

stdout_path = data.get("StandardOutPath", "")
stderr_path = data.get("StandardErrorPath", "")
assert stdout_path.startswith("~/Library/Logs/Sahasra/"), "unexpected StandardOutPath: %r" % (stdout_path,)
assert stderr_path.startswith("~/Library/Logs/Sahasra/"), "unexpected StandardErrorPath: %r" % (stderr_path,)
' "${plist}"; then
    pass "launchd plist XML (ElementTree + plistlib) & policy checks (KeepAlive, RunAtLoad, Umask=63, ~/Library/Logs/Sahasra/)"
  else
    fail "launchd plist XML/policy assertions failed"
  fi
}

# ------------------------------------------------------------------------------
# 5. packaging/homebrew/sahasra.rb
# ------------------------------------------------------------------------------
test_homebrew_formula() {
  local formula="${REPO_ROOT}/packaging/homebrew/sahasra.rb"
  assert_file_nonempty "Homebrew formula" "packaging/homebrew/sahasra.rb"
  [ -f "${formula}" ] || return 0

  if command -v ruby >/dev/null 2>&1; then
    if ruby -c "${formula}" >/dev/null; then
      pass "Homebrew formula passes ruby -c syntax check"
    else
      fail "Homebrew formula failed ruby -c syntax check"
    fi
  else
    skip "Homebrew formula ruby -c" "ruby not available"
  fi

  if python3 -c '
import re
import sys

with open(sys.argv[1], "r", encoding="utf-8") as fh:
    text = fh.read()

assert re.search(r"^\s*class\s+Sahasra\s*<\s*Formula\b", text, re.M), "missing class Sahasra < Formula"
assert "https://github.com/EazyLee30/sahasra" in text, "missing repository homepage/url"
assert "Apache-2.0" in text, "missing Apache-2.0 license"

install_m = re.search(r"def\s+install\b(.*?)\bend\b", text, re.S)
assert install_m is not None, "missing def install block"
install_body = install_m.group(1)
assert "crates/sahasra-cli" in install_body, "def install must install sahasra (crates/sahasra-cli)"
assert "crates/sahasrad" in install_body, "def install must install sahasrad (crates/sahasrad)"

service_m = re.search(r"^\s*service\s+do\b(.*?)^\s*end\b", text, re.S | re.M)
assert service_m is not None, "missing service do ... end block"
assert "sahasrad" in service_m.group(1), "service block must supervise sahasrad"

test_m = re.search(r"^\s*test\s+do\b(.*?)^\s*end\b", text, re.S | re.M)
assert test_m is not None, "missing test do ... end block"
assert "sahasra" in test_m.group(1) and "sahasrad" in test_m.group(1), "test block must verify both sahasra and sahasrad"
' "${formula}"; then
    pass "Homebrew formula structure checks (class Sahasra < Formula, sahasra+sahasrad install, service do, test do)"
  else
    fail "Homebrew formula structure assertions failed"
  fi
}

# ------------------------------------------------------------------------------
# 6. packaging/docker/** (docker-compose.yml, Dockerfile, .dockerignore, README)
# ------------------------------------------------------------------------------
test_docker_packaging() {
  local compose="${REPO_ROOT}/packaging/docker/docker-compose.yml"
  local dockerfile="${REPO_ROOT}/packaging/docker/Dockerfile"
  local dockerignore="${REPO_ROOT}/packaging/docker/.dockerignore"
  local docker_readme="${REPO_ROOT}/packaging/docker/README.md"

  assert_file_nonempty "Docker Compose" "packaging/docker/docker-compose.yml"
  assert_file_nonempty "Dockerfile" "packaging/docker/Dockerfile"
  assert_file_nonempty "Docker ignore" "packaging/docker/.dockerignore"
  assert_file_nonempty "Docker README" "packaging/docker/README.md"

  if [ -f "${compose}" ]; then
    if command -v ruby >/dev/null 2>&1; then
      if ruby -ryaml -e '
data = YAML.load_file(ARGV[0])
raise "root must be a mapping" unless data.is_a?(Hash)

services = data["services"]
raise "missing services section" unless services.is_a?(Hash) && services["sahasrad"].is_a?(Hash)

svc = services["sahasrad"]
vols = svc["volumes"]
raise "sahasrad.volumes must be an Array" unless vols.is_a?(Array) && !vols.empty?

has_run = vols.any? { |v| v.to_s.include?("/run/sahasra") }
has_vault = vols.any? { |v| v.to_s.include?("/var/lib/sahasra") }
raise "must mount shared socket volume (/run/sahasra)" unless has_run
raise "must mount persistent vault volume (/var/lib/sahasra)" unless has_vault

top_vols = data["volumes"]
raise "top-level volumes must declare shared socket and vault volumes" unless top_vols.is_a?(Hash) && top_vols.size >= 2

raise "user must be 10001:10001" unless svc["user"].to_s == "10001:10001"
raise "read_only must be true" unless svc["read_only"] == true
raise "healthcheck must be configured" unless svc["healthcheck"].is_a?(Hash)
raise "ports must not be published by default" unless svc["ports"].nil? || svc["ports"].empty?
' "${compose}"; then
        pass "docker-compose.yml passes Ruby Psych YAML parse & mounts shared socket + persistent vault volumes"
      else
        fail "docker-compose.yml failed Ruby Psych YAML parse or schema assertions"
      fi
    else
      skip "docker-compose.yml Ruby Psych parse" "ruby not available"
    fi
  fi

  if [ -f "${dockerfile}" ]; then
    if python3 -c '
import re
import sys

with open(sys.argv[1], "r", encoding="utf-8") as fh:
    text = fh.read()

from_stages = re.findall(r"^\s*FROM\s+.+$", text, re.M)
assert len(from_stages) >= 3, f"expected multi-stage Dockerfile (>=3 FROM stages), got {len(from_stages)}"
assert "cargo-chef" in text and "cargo chef" in text, "Dockerfile must use cargo-chef"
assert "1.94.1" in text, "Dockerfile must pin Rust 1.94.1"
assert "--bin sahasrad" in text and "--bin sahasra" in text, "Dockerfile must build both sahasrad and sahasra"
assert re.search(r"^\s*USER\s+10001(?::10001)?\b", text, re.M), "Dockerfile must switch to non-root USER 10001"
assert "/run/sahasra" in text and "/var/lib/sahasra" in text, "Dockerfile must configure /run/sahasra and /var/lib/sahasra"
assert re.search(r"^\s*HEALTHCHECK\b", text, re.M), "Dockerfile must define HEALTHCHECK"
assert "--unix-socket" in text and "/v1/health" in text, "Dockerfile HEALTHCHECK must probe /v1/health over UDS"
assert "umask 0077" in text, "Dockerfile entrypoint must enforce umask 0077"
' "${dockerfile}"; then
      pass "Dockerfile checks (multi-stage cargo-chef, Rust 1.94.1, USER 10001, /run/sahasra, HEALTHCHECK, umask 0077)"
    else
      fail "Dockerfile content assertions failed"
    fi
  fi

  if [ -f "${dockerignore}" ]; then
    if python3 -c '
import sys

with open(sys.argv[1], "r", encoding="utf-8") as fh:
    lines = [ln.strip() for ln in fh.read().splitlines()]

assert "target/" in lines, ".dockerignore must exclude target/"
assert ".git/" in lines, ".dockerignore must exclude .git/"
assert "!Cargo.toml" in lines and "!crates/" in lines, ".dockerignore must retain Cargo.toml and crates/"
' "${dockerignore}"; then
      pass ".dockerignore excludes build/git artifacts and keeps Cargo manifests & crates"
    else
      fail ".dockerignore content assertions failed"
    fi
  fi
}

# ------------------------------------------------------------------------------
# 7. packaging/systemd/sahasrad.service
# ------------------------------------------------------------------------------
test_systemd_unit() {
  local unit="${REPO_ROOT}/packaging/systemd/sahasrad.service"
  assert_file_nonempty "systemd unit" "packaging/systemd/sahasrad.service"
  [ -f "${unit}" ] || return 0

  if python3 -c '
import configparser
import sys

cfg = configparser.ConfigParser(interpolation=None, strict=True)
with open(sys.argv[1], "r", encoding="utf-8") as fh:
    cfg.read_file(fh)

for sec in ("Unit", "Service", "Install"):
    assert cfg.has_section(sec), f"missing [{sec}] section"

svc = cfg["Service"]
expected = {
    "UMask": "0077",
    "ProtectSystem": "strict",
    "NoNewPrivileges": "yes",
    "PrivateTmp": "yes",
    "Restart": "on-failure",
}
for key, val in expected.items():
    actual = svc.get(key)
    assert actual == val, f"expected [Service] {key}={val!r}, got {actual!r}"

exec_start = svc.get("ExecStart", "")
assert "sahasrad" in exec_start, f"[Service] ExecStart must invoke sahasrad, got {exec_start!r}"
assert cfg["Install"].get("WantedBy"), "[Install] WantedBy must be non-empty"
' "${unit}"; then
    pass "systemd unit passes ConfigParser(interpolation=None, strict=True) & hardening checks (UMask=0077, ProtectSystem=strict, NoNewPrivileges=yes, PrivateTmp=yes, Restart=on-failure)"
  else
    fail "systemd unit parsing or hardening assertions failed"
  fi
}

# ------------------------------------------------------------------------------
# 8. packaging/README.md
# ------------------------------------------------------------------------------
test_packaging_readme() {
  local readme="${REPO_ROOT}/packaging/README.md"
  assert_file_nonempty "packaging README" "packaging/README.md"
  [ -f "${readme}" ] || return 0

  if python3 -c '
import sys

with open(sys.argv[1], "r", encoding="utf-8") as fh:
    text = fh.read().lower()

for kw in ("docker", "launchd", "systemd", "homebrew", "scripts/"):
    assert kw in text, f"packaging/README.md missing reference to {kw!r}"
' "${readme}"; then
    pass "packaging/README.md indexes Docker, launchd, systemd, Homebrew, and scripts"
  else
    fail "packaging/README.md content check failed"
  fi

  if python3 -c '
import sys

with open(sys.argv[1], "r", encoding="utf-8") as fh:
    raw = fh.read()
text = raw.lower()

required_refs = [
    ("winget", "winget"),
    ("packaging/winget/", "packaging/winget/"),
    ("scoop", "scoop"),
    ("packaging/scoop/sahasra.json", "packaging/scoop/sahasra.json"),
    ("install.ps1", "install.ps1"),
    ("packaging/macos/", "packaging/macos/"),
    ("entitlements.plist", "entitlements.plist"),
    ("notarize-macos.sh", "notarize-macos.sh"),
    (".github/workflows/release.yml", ".github/workflows/release.yml"),
]
for label, needle in required_refs:
    assert needle in text, "packaging/README.md missing Phase 7 reference to %s" % (label,)
' "${readme}"; then
    pass "packaging/README.md indexes Winget, Scoop, install.ps1, macOS notarization, and release.yml"
  else
    fail "packaging/README.md Phase 7 index check failed"
  fi
}

# ------------------------------------------------------------------------------
# 9. apps/sahasra-desk Tauri v2 packaging config, icons & optional macOS .app
# ------------------------------------------------------------------------------
test_tauri_desk_packaging() {
  local pkg_json="${REPO_ROOT}/apps/sahasra-desk/package.json"
  local tauri_conf="${REPO_ROOT}/apps/sahasra-desk/src-tauri/tauri.conf.json"
  local default_cap="${REPO_ROOT}/apps/sahasra-desk/src-tauri/capabilities/default.json"
  local tauri_cargo="${REPO_ROOT}/apps/sahasra-desk/src-tauri/Cargo.toml"
  local app_bundle="${REPO_ROOT}/apps/sahasra-desk/src-tauri/target/release/bundle/macos/Sahasra Desk.app"
  local expected_ver=""
  expected_ver="$(read_workspace_version)"

  assert_file_nonempty "Tauri desk package.json" "apps/sahasra-desk/package.json"
  if [ -f "${pkg_json}" ] && [ -s "${pkg_json}" ]; then
    if python3 -c '
import json
import re
import sys

with open(sys.argv[1], "r", encoding="utf-8") as fh:
    data = json.load(fh)
expected_ver = sys.argv[2]

assert isinstance(data, dict), "package.json root must be a JSON object"
assert data.get("version") == expected_ver, "expected version=%s, got %r" % (expected_ver, data.get("version"))

scripts = data.get("scripts")
assert isinstance(scripts, dict), "scripts must be a JSON object"
build_script = scripts.get("build")
assert isinstance(build_script, str) and build_script.strip(), "scripts.build must be a non-empty string"
tauri_script = scripts.get("tauri")
assert isinstance(tauri_script, str) and tauri_script.strip(), "scripts.tauri must be a non-empty string"

dev_deps = data.get("devDependencies")
assert isinstance(dev_deps, dict), "devDependencies must be a JSON object"
cli_ver = dev_deps.get("@tauri-apps/cli")
assert isinstance(cli_ver, str) and cli_ver.strip(), "devDependencies must include @tauri-apps/cli"
assert re.match(r"^(?:\^|~|=)?2(?:\.[0-9x*][0-9A-Za-z.*+-]*)?$", cli_ver.strip()), (
    "@tauri-apps/cli must target v2 (e.g. ^2, ~2, or 2.x), got %r" % (cli_ver,)
)
' "${pkg_json}" "${expected_ver}"; then
      pass "Tauri desk package.json checks (version=${expected_ver}, scripts.build/tauri, @tauri-apps/cli v2)"
    else
      fail "Tauri desk package.json validation failed"
    fi
  fi

  assert_file_nonempty "Tauri config" "apps/sahasra-desk/src-tauri/tauri.conf.json"
  if [ -f "${tauri_conf}" ] && [ -s "${tauri_conf}" ]; then
    if python3 -c '
import json
import re
import sys

with open(sys.argv[1], "r", encoding="utf-8") as fh:
    data = json.load(fh)
expected_ver = sys.argv[2]

assert isinstance(data, dict), "tauri.conf.json root must be a JSON object"
assert data.get("version") == expected_ver, "expected version=%s, got %r" % (expected_ver, data.get("version"))
assert data.get("identifier") == "dev.sahasra.desk", (
    "expected identifier=dev.sahasra.desk, got %r" % (data.get("identifier"),)
)

build = data.get("build")
assert isinstance(build, dict), "build must be a JSON object"
assert build.get("frontendDist") == "../dist", (
    "expected build.frontendDist=../dist, got %r" % (build.get("frontendDist"),)
)

bundle = data.get("bundle")
assert isinstance(bundle, dict), "bundle must be a JSON object"
assert bundle.get("active") is True, "expected bundle.active=True, got %r" % (bundle.get("active"),)

icons = bundle.get("icon")
assert isinstance(icons, list), "bundle.icon must be a JSON list"
required_icons = [
    "icons/32x32.png",
    "icons/128x128.png",
    "icons/128x128@2x.png",
    "icons/icon.icns",
    "icons/icon.ico",
]
missing_icons = [ic for ic in required_icons if ic not in icons]
assert not missing_icons, "bundle.icon missing required entries: %r" % (missing_icons,)

app = data.get("app")
assert isinstance(app, dict), "app must be a JSON object"
security = app.get("security")
assert isinstance(security, dict), "app.security must be a JSON object"
csp = security.get("csp")
assert isinstance(csp, str) and csp.strip(), "app.security.csp must be a non-empty string"

localhost_port_re = re.compile(
    r"^(?:https?|wss?)://(?:127\.0\.0\.1|localhost|\[::1\]):\*$",
    re.IGNORECASE,
)
directives = [d.strip() for d in csp.split(";") if d.strip()]
assert len(directives) >= 1 and any(len(d.split()) >= 2 for d in directives), (
    "app.security.csp must contain at least one directive with a source expression"
)
for directive in directives:
    for tok in directive.split():
        if "*" in tok:
            assert localhost_port_re.match(tok), (
                "app.security.csp contains disallowed wildcard token: %r" % (tok,)
            )
' "${tauri_conf}" "${expected_ver}"; then
      pass "Tauri config checks (version=${expected_ver}, identifier, frontendDist, bundle.active/icon, strict CSP)"
    else
      fail "Tauri config validation failed"
    fi
  fi

  assert_file_nonempty "Tauri default capability" "apps/sahasra-desk/src-tauri/capabilities/default.json"
  if [ -f "${default_cap}" ] && [ -s "${default_cap}" ]; then
    if python3 -c '
import json
import sys

with open(sys.argv[1], "r", encoding="utf-8") as fh:
    data = json.load(fh)

assert isinstance(data, dict), "capabilities/default.json root must be a JSON object"
windows = data.get("windows")
assert isinstance(windows, list), "capabilities/default.json windows must be a JSON list"
assert "main" in windows, "capabilities/default.json windows must contain main, got %r" % (windows,)
' "${default_cap}"; then
      pass "Tauri default capability checks (valid JSON, windows includes main)"
    else
      fail "Tauri default capability validation failed"
    fi
  fi

  local icon_name
  for icon_name in \
    "icon.png" \
    "icon.icns" \
    "icon.ico" \
    "32x32.png" \
    "128x128.png" \
    "128x128@2x.png"
  do
    assert_file_nonempty "Tauri icon asset" "apps/sahasra-desk/src-tauri/icons/${icon_name}"
  done

  assert_file_nonempty "Tauri Cargo.toml" "apps/sahasra-desk/src-tauri/Cargo.toml"
  if [ -f "${tauri_cargo}" ] && [ -s "${tauri_cargo}" ]; then
    if python3 -c '
import re
import sys

try:
    import tomllib  # Python 3.11+
except ImportError:
    tomllib = None

with open(sys.argv[1], "rb") as fh:
    raw = fh.read()

text = raw.decode("utf-8")
pkg_version = None
pkg_license = None
tauri_version = None

if tomllib is not None:
    data = tomllib.loads(text)
    pkg = data.get("package")
    assert isinstance(pkg, dict), "Cargo.toml missing [package] section"
    pkg_version = pkg.get("version")
    pkg_license = pkg.get("license")
    deps = data.get("dependencies")
    assert isinstance(deps, dict), "Cargo.toml missing [dependencies] section"
    tauri_dep = deps.get("tauri")
    if isinstance(tauri_dep, str):
        tauri_version = tauri_dep
    elif isinstance(tauri_dep, dict):
        tauri_version = tauri_dep.get("version")
else:
    # Fallback parser for Python < 3.11 without tomllib.
    current_section = None
    saw_package = False
    saw_deps = False
    for raw_line in text.splitlines():
        line = raw_line.strip()
        if not line or line.startswith("#"):
            continue
        sec_m = re.match(r"^\[([^\]]+)\]\s*(?:#.*)?$", line)
        if sec_m:
            current_section = sec_m.group(1).strip()
            if current_section == "package":
                saw_package = True
            elif current_section in ("dependencies", "dependencies.tauri"):
                saw_deps = True
            continue
        if current_section == "package":
            m = re.match(r"^version\s*=\s*\"([^\"]+)\"", line)
            if m:
                pkg_version = m.group(1).strip()
                continue
            m = re.match(r"^license\s*=\s*\"([^\"]+)\"", line)
            if m:
                pkg_license = m.group(1).strip()
                continue
        elif current_section == "dependencies":
            m = re.match(r"^tauri\s*=\s*\"([^\"]+)\"", line)
            if m:
                tauri_version = m.group(1).strip()
                continue
            m = re.match(r"^tauri\s*=\s*\{.*\bversion\s*=\s*\"([^\"]+)\".*\}", line)
            if m:
                tauri_version = m.group(1).strip()
                continue
        elif current_section == "dependencies.tauri":
            m = re.match(r"^version\s*=\s*\"([^\"]+)\"", line)
            if m:
                tauri_version = m.group(1).strip()
                continue
    assert saw_package, "Cargo.toml missing [package] section"
    assert saw_deps, "Cargo.toml missing [dependencies] section"

assert pkg_version == sys.argv[2], "expected package.version=%s, got %r" % (sys.argv[2], pkg_version)
assert pkg_license == "Apache-2.0", "expected package.license=Apache-2.0, got %r" % (pkg_license,)
assert isinstance(tauri_version, str) and re.match(
    r"^(?:\^|~|=)?2(?:\.[0-9x*][0-9A-Za-z.*+-]*)?$",
    tauri_version.strip(),
), "expected dependencies.tauri v2, got %r" % (tauri_version,)
' "${tauri_cargo}" "${expected_ver}"; then
      pass "Tauri Cargo.toml checks (version=${expected_ver}, license=Apache-2.0, dependencies.tauri v2)"
    else
      fail "Tauri Cargo.toml validation failed"
    fi
  fi

  if [ -d "${app_bundle}" ]; then
    local info_plist="${app_bundle}/Contents/Info.plist"
    if [ -f "${info_plist}" ] && [ -s "${info_plist}" ]; then
      pass "Tauri macOS .app bundle: Contents/Info.plist exists and is non-empty"

      if command -v plutil >/dev/null 2>&1; then
        if plutil -lint "${info_plist}" >/dev/null; then
          pass "Tauri macOS .app bundle: Contents/Info.plist passes plutil -lint"
        else
          fail "Tauri macOS .app bundle: Contents/Info.plist failed plutil -lint"
        fi
      else
        skip "Tauri macOS .app bundle Info.plist plutil -lint" "plutil not available on this OS"
      fi

      if python3 -c '
import plistlib
import re
import sys

with open(sys.argv[1], "rb") as fh:
    data = plistlib.load(fh)

ver = data.get("CFBundleShortVersionString")
assert isinstance(ver, str) and re.match(r"^[0-9]+\.[0-9]+\.[0-9]+", ver), "expected SemVer CFBundleShortVersionString, got %r" % (ver,)
ident = data.get("CFBundleIdentifier")
assert ident == "dev.sahasra.desk", "expected CFBundleIdentifier=dev.sahasra.desk, got %r" % (ident,)
' "${info_plist}"; then
        pass "Tauri macOS .app bundle: Info.plist plistlib checks (SemVer CFBundleShortVersionString, CFBundleIdentifier=dev.sahasra.desk)"
      else
        fail "Tauri macOS .app bundle: Info.plist plistlib assertions failed"
      fi
    else
      fail "Tauri macOS .app bundle: Contents/Info.plist is missing or empty"
    fi

    local app_icon="${app_bundle}/Contents/Resources/icon.icns"
    if [ -f "${app_icon}" ] && [ -s "${app_icon}" ]; then
      pass "Tauri macOS .app bundle: Contents/Resources/icon.icns exists and is non-empty"
    else
      fail "Tauri macOS .app bundle: Contents/Resources/icon.icns is missing or empty"
    fi

    local macos_dir="${app_bundle}/Contents/MacOS"
    local found_exec=0
    local bin_file
    if [ -d "${macos_dir}" ]; then
      for bin_file in "${macos_dir}"/*; do
        if [ -f "${bin_file}" ] && [ -x "${bin_file}" ]; then
          found_exec=1
          break
        fi
      done
    fi
    if [ "${found_exec}" -eq 1 ]; then
      pass "Tauri macOS .app bundle: executable binary present under Contents/MacOS/"
    else
      fail "Tauri macOS .app bundle: no executable binary found under Contents/MacOS/"
    fi
  else
    skip "Tauri macOS .app bundle checks" "pre-built Sahasra Desk.app not present"
  fi
}

# ------------------------------------------------------------------------------
# 10. packaging/winget/** (Winget 1.6.0 multi-file manifests)
# ------------------------------------------------------------------------------
test_winget_manifests() {
  local ver_yaml="${REPO_ROOT}/packaging/winget/EazyLee30.Sahasra.yaml"
  local inst_yaml="${REPO_ROOT}/packaging/winget/EazyLee30.Sahasra.installer.yaml"
  local loc_yaml="${REPO_ROOT}/packaging/winget/EazyLee30.Sahasra.locale.en-US.yaml"

  assert_file_nonempty "Winget version manifest" "packaging/winget/EazyLee30.Sahasra.yaml"
  assert_file_nonempty "Winget installer manifest" "packaging/winget/EazyLee30.Sahasra.installer.yaml"
  assert_file_nonempty "Winget locale manifest" "packaging/winget/EazyLee30.Sahasra.locale.en-US.yaml"

  if [ ! -f "${ver_yaml}" ] || [ ! -f "${inst_yaml}" ] || [ ! -f "${loc_yaml}" ]; then
    return 0
  fi

  local ver_json="${TEST_TMP}/winget-version.json"
  local inst_json="${TEST_TMP}/winget-installer.json"
  local loc_json="${TEST_TMP}/winget-locale.json"
  local all_parsed=1
  local pair yaml_file json_file label rc

  for pair in \
    "Winget version manifest|${ver_yaml}|${ver_json}" \
    "Winget installer manifest|${inst_yaml}|${inst_json}" \
    "Winget locale manifest|${loc_yaml}|${loc_json}"
  do
    label="${pair%%|*}"
    pair="${pair#*|}"
    yaml_file="${pair%%|*}"
    json_file="${pair#*|}"

    rc=0
    parse_yaml_to_json "${yaml_file}" "${json_file}" || rc=$?
    if [ "${rc}" -eq 0 ]; then
      pass "${label} passes ${YAML_PARSER_ENGINE} YAML parse"
    elif [ "${rc}" -eq 2 ]; then
      skip "${label} YAML parse" "neither ruby nor python3 PyYAML is available"
      all_parsed=0
    else
      fail "${label} failed ${YAML_PARSER_ENGINE} YAML parse"
      all_parsed=0
    fi
  done

  if [ "${all_parsed}" -ne 1 ]; then
    return 0
  fi

  local cargo_ver=""
  if ! cargo_ver="$(read_workspace_version)"; then
    fail "Winget version alignment: could not read workspace version from Cargo.toml"
    return 0
  fi

  if python3 -c '
import json
import re
import sys

ver_path, inst_path, loc_path, cargo_ver = sys.argv[1:5]
with open(ver_path, "r", encoding="utf-8") as fh:
    ver_doc = json.load(fh)
with open(inst_path, "r", encoding="utf-8") as fh:
    inst_doc = json.load(fh)
with open(loc_path, "r", encoding="utf-8") as fh:
    loc_doc = json.load(fh)

assert re.match(r"^[0-9]+\.[0-9]+\.[0-9]+", cargo_ver), "expected SemVer Cargo.toml workspace version, got %r" % (cargo_ver,)

for name, doc in (("version", ver_doc), ("installer", inst_doc), ("locale", loc_doc)):
    assert isinstance(doc, dict), "%s manifest must be a YAML mapping" % (name,)
    assert str(doc.get("ManifestVersion")) == "1.6.0", "%s ManifestVersion != 1.6.0: %r" % (name, doc.get("ManifestVersion"))
    assert doc.get("PackageIdentifier") == "EazyLee30.Sahasra", "%s PackageIdentifier mismatch: %r" % (name, doc.get("PackageIdentifier"))
    assert str(doc.get("PackageVersion")) == cargo_ver, "%s PackageVersion (%r) != Cargo.toml (%r)" % (name, doc.get("PackageVersion"), cargo_ver)

assert ver_doc.get("ManifestType") == "version", "unexpected version ManifestType: %r" % (ver_doc.get("ManifestType"),)
assert ver_doc.get("DefaultLocale") == "en-US", "unexpected DefaultLocale: %r" % (ver_doc.get("DefaultLocale"),)

assert inst_doc.get("ManifestType") == "installer", "unexpected installer ManifestType: %r" % (inst_doc.get("ManifestType"),)
assert inst_doc.get("MinimumOSVersion"), "installer manifest missing MinimumOSVersion"
installers = inst_doc.get("Installers")
assert isinstance(installers, list) and len(installers) >= 4, "Installers must be a non-empty list with x64 & arm64 entries"

sha_re = re.compile(r"^[0-9A-Fa-f]{64}$")
tag_prefix = "https://github.com/EazyLee30/sahasra/releases/download/v%s/" % (cargo_ver,)

zip_arches = set()
msi_arches = set()
nullsoft_arches = set()

for idx, entry in enumerate(installers):
    assert isinstance(entry, dict), "Installers[%d] must be a mapping" % (idx,)
    arch = entry.get("Architecture")
    itype = entry.get("InstallerType")
    url = entry.get("InstallerUrl", "")
    sha = entry.get("InstallerSha256")

    assert isinstance(url, str) and url.startswith(tag_prefix), (
        "Installers[%d] InstallerUrl must target %s, got %r" % (idx, tag_prefix, url)
    )
    assert isinstance(sha, str) and sha_re.match(sha), (
        "Installers[%d] InstallerSha256 must be a 64-hex string, got %r" % (idx, sha)
    )

    if itype == "zip":
        zip_arches.add(arch)
        assert entry.get("NestedInstallerType") == "portable", (
            "zip installer (%s) must set NestedInstallerType=portable" % (arch,)
        )
        nested = entry.get("NestedInstallerFiles")
        assert isinstance(nested, list), "zip installer (%s) missing NestedInstallerFiles" % (arch,)
        rel_files = {item.get("RelativeFilePath") for item in nested if isinstance(item, dict)}
        assert "sahasra.exe" in rel_files and "sahasrad.exe" in rel_files, (
            "zip installer (%s) NestedInstallerFiles must include sahasra.exe & sahasrad.exe, got %r" % (arch, rel_files)
        )
    elif itype == "msi":
        msi_arches.add(arch)
    elif itype == "nullsoft":
        nullsoft_arches.add(arch)

for required_arch in ("x64", "arm64"):
    assert required_arch in zip_arches, "Winget missing zip installer for %s" % (required_arch,)
    assert required_arch in msi_arches or required_arch in nullsoft_arches, (
        "Winget missing desktop msi/nullsoft installer for %s" % (required_arch,)
    )
assert {"x64", "arm64"}.issubset(msi_arches), "Winget missing msi installer for x64/arm64: %r" % (msi_arches,)
assert {"x64", "arm64"}.issubset(nullsoft_arches), "Winget missing nullsoft installer for x64/arm64: %r" % (nullsoft_arches,)

assert loc_doc.get("ManifestType") == "defaultLocale", "unexpected locale ManifestType: %r" % (loc_doc.get("ManifestType"),)
assert loc_doc.get("PackageLocale") == "en-US", "unexpected PackageLocale: %r" % (loc_doc.get("PackageLocale"),)
assert loc_doc.get("Publisher") == "Eazy Lee", "unexpected Publisher: %r" % (loc_doc.get("Publisher"),)
assert loc_doc.get("PackageName") == "Sahasra", "unexpected PackageName: %r" % (loc_doc.get("PackageName"),)
assert loc_doc.get("License") == "Apache-2.0", "unexpected License: %r" % (loc_doc.get("License"),)
for field in ("LicenseUrl", "PackageUrl", "ShortDescription", "Description", "ReleaseNotesUrl"):
    val = loc_doc.get(field)
    assert isinstance(val, str) and val.strip(), "locale manifest missing %s" % (field,)
tags = loc_doc.get("Tags")
assert isinstance(tags, list) and len(tags) >= 3, "locale manifest Tags must be a non-empty list"
' "${ver_json}" "${inst_json}" "${loc_json}" "${cargo_ver}"; then
    pass "Winget 1.6.0 manifests schema & alignment checks (EazyLee30.Sahasra, version=${cargo_ver}, x64+arm64 zip/msi/nullsoft, 64-hex SHA-256)"
  else
    fail "Winget 1.6.0 manifests schema & alignment assertions failed"
  fi
}

# ------------------------------------------------------------------------------
# 11. packaging/scoop/sahasra.json
# ------------------------------------------------------------------------------
test_scoop_manifest() {
  local scoop="${REPO_ROOT}/packaging/scoop/sahasra.json"
  assert_file_nonempty "Scoop manifest" "packaging/scoop/sahasra.json"
  [ -f "${scoop}" ] || return 0

  if python3 -m json.tool "${scoop}" >/dev/null; then
    pass "Scoop manifest passes python3 -m json.tool"
  else
    fail "Scoop manifest failed python3 -m json.tool"
    return 0
  fi

  local cargo_ver=""
  if ! cargo_ver="$(read_workspace_version)"; then
    fail "Scoop version alignment: could not read workspace version from Cargo.toml"
    return 0
  fi

  if python3 -c '
import json
import re
import sys

scoop_path, cargo_ver = sys.argv[1], sys.argv[2]
with open(scoop_path, "r", encoding="utf-8") as fh:
    data = json.load(fh)

assert isinstance(data, dict), "Scoop manifest root must be a JSON object"
assert re.match(r"^[0-9]+\.[0-9]+\.[0-9]+", cargo_ver), "expected SemVer Cargo.toml workspace version, got %r" % (cargo_ver,)
assert data.get("version") == cargo_ver, "Scoop version (%r) != Cargo.toml (%r)" % (data.get("version"), cargo_ver)
assert data.get("license") == "Apache-2.0", "unexpected Scoop license: %r" % (data.get("license"),)
assert data.get("homepage") == "https://github.com/EazyLee30/sahasra", "unexpected Scoop homepage: %r" % (data.get("homepage"),)
assert isinstance(data.get("description"), str) and data["description"].strip(), "Scoop description must be non-empty"

arch = data.get("architecture")
assert isinstance(arch, dict), "Scoop architecture must be a JSON object"
sha_re = re.compile(r"^[0-9a-fA-F]{64}$")
for key, suffix in (("64bit", "windows-x86_64.zip"), ("arm64", "windows-aarch64.zip")):
    cfg = arch.get(key)
    assert isinstance(cfg, dict), "Scoop architecture missing %s" % (key,)
    url = cfg.get("url", "")
    expected_tail = "/releases/download/v%s/sahasra-v%s-%s" % (cargo_ver, cargo_ver, suffix)
    assert isinstance(url, str) and url.endswith(expected_tail), "Scoop %s url mismatch: %r" % (key, url)
    digest = cfg.get("hash", "")
    assert isinstance(digest, str) and sha_re.match(digest), "Scoop %s hash must be 64-hex: %r" % (key, digest)

bins = data.get("bin")
assert isinstance(bins, list), "Scoop bin must be a JSON array"
bin_names = []
for item in bins:
    if isinstance(item, str):
        bin_names.append(item)
    elif isinstance(item, list) and item:
        bin_names.append(str(item[0]))
assert "sahasra.exe" in bin_names and "sahasrad.exe" in bin_names, (
    "Scoop bin must include sahasra.exe and sahasrad.exe, got %r" % (bins,)
)

checkver = data.get("checkver")
assert isinstance(checkver, dict) and checkver.get("github"), "Scoop checkver.github must be configured"

autoupdate = data.get("autoupdate")
assert isinstance(autoupdate, dict), "Scoop autoupdate must be configured"
au_arch = autoupdate.get("architecture")
assert isinstance(au_arch, dict), "Scoop autoupdate.architecture must be a JSON object"
for key in ("64bit", "arm64"):
    au_url = (au_arch.get(key) or {}).get("url", "")
    assert "$version" in au_url, "Scoop autoupdate.architecture.%s.url must use $version" % (key,)
au_hash = autoupdate.get("hash")
assert isinstance(au_hash, dict) and "checksums-sha256.txt" in str(au_hash.get("url", "")), (
    "Scoop autoupdate.hash.url must reference checksums-sha256.txt"
)
' "${scoop}" "${cargo_ver}"; then
    pass "Scoop manifest checks (version=${cargo_ver}, 64bit+arm64, sahasra.exe+sahasrad.exe, checkver, autoupdate)"
  else
    fail "Scoop manifest semantic assertions failed"
  fi
}

# ------------------------------------------------------------------------------
# 12. scripts/install.ps1
# ------------------------------------------------------------------------------
test_powershell_installer() {
  local ps1="${REPO_ROOT}/scripts/install.ps1"
  assert_file_nonempty "PowerShell installer" "scripts/install.ps1"
  [ -f "${ps1}" ] || return 0

  if python3 -c '
import sys

with open(sys.argv[1], "rb") as fh:
    raw = fh.read()

assert not raw.startswith(b"\xef\xbb\xbf"), "scripts/install.ps1 must be UTF-8 without BOM"
text = raw.decode("utf-8")

# PowerShell-aware delimiter balance check for (), [], {}, block comments <# #>, and strings.
pairs = {"(": ")", "[": "]", "{": "}"}
closers = set(pairs.values())
stack = []
i = 0
n = len(text)

def scan_dq_string(pos):
    # Starts right after opening double quote.
    while pos < n:
        ch = text[pos]
        if ch == "`":
            pos += 2
            continue
        if ch == "$" and pos + 1 < n and text[pos + 1] == "(":
            pos += 2
            sub_depth = 1
            while pos < n and sub_depth > 0:
                c = text[pos]
                if c == "`":
                    pos += 2
                    continue
                if c == "\x27":
                    pos += 1
                    while pos < n:
                        if text[pos] == "\x27":
                            if pos + 1 < n and text[pos + 1] == "\x27":
                                pos += 2
                                continue
                            pos += 1
                            break
                        pos += 1
                    continue
                if c == "\"":
                    pos = scan_dq_string(pos + 1)
                    continue
                if c == "(":
                    sub_depth += 1
                elif c == ")":
                    sub_depth -= 1
                pos += 1
            assert sub_depth == 0, "unterminated $(...) subexpression inside double-quoted string"
            continue
        if ch == "\"":
            if pos + 1 < n and text[pos + 1] == "\"":
                pos += 2
                continue
            return pos + 1
        pos += 1
    raise AssertionError("unterminated double-quoted string in scripts/install.ps1")

while i < n:
    ch = text[i]
    if ch == "<" and i + 1 < n and text[i + 1] == "#":
        end_idx = text.find("#>", i + 2)
        assert end_idx != -1, "unterminated <# ... #> block comment"
        i = end_idx + 2
        continue
    if ch == "#":
        nl = text.find("\n", i)
        i = n if nl == -1 else nl + 1
        continue
    if ch == "\x27":
        i += 1
        closed = False
        while i < n:
            if text[i] == "\x27":
                if i + 1 < n and text[i + 1] == "\x27":
                    i += 2
                    continue
                i += 1
                closed = True
                break
            i += 1
        assert closed, "unterminated single-quoted string"
        continue
    if ch == "\"":
        i = scan_dq_string(i + 1)
        continue
    if ch in pairs:
        stack.append((ch, i))
    elif ch in closers:
        assert stack, "unexpected closing delimiter %r at offset %d" % (ch, i)
        opener, open_pos = stack.pop()
        assert pairs[opener] == ch, "mismatched delimiters %r (offset %d) vs %r (offset %d)" % (opener, open_pos, ch, i)
    i += 1

assert not stack, "unclosed delimiters remaining at EOF: %r" % (stack,)

required_tokens = [
    "-Version",
    "$Version",
    "-Prefix",
    "$Prefix",
    "-DryRun",
    "$DryRun",
    "-VerifyChecksum",
    "$VerifyChecksum",
    "x86_64",
    "aarch64",
    "Get-FileHash",
    "SHA256",
    "checksums-sha256.txt",
    "Expand-Archive",
    "sahasra.exe",
    "sahasrad.exe",
]
for tok in required_tokens:
    assert tok in text, "scripts/install.ps1 missing required symbol/flag: %r" % (tok,)

has_arch_detect = (
    "RuntimeInformation" in text
    or "PROCESSOR_ARCHITECTURE" in text
    or "PROCESSOR_ARCHITEW6432" in text
)
assert has_arch_detect, "scripts/install.ps1 missing Windows architecture detection"

has_path_hint = (
    "User PATH" in text
    and "GetEnvironmentVariable" in text
    and "SetEnvironmentVariable" in text
)
assert has_path_hint, "scripts/install.ps1 missing User PATH check and command hint"
' "${ps1}"; then
    pass "PowerShell installer checks (UTF-8 no BOM, balanced delimiters, flags, arch detection, Get-FileHash, User PATH hint)"
  else
    fail "PowerShell installer validation failed"
  fi
}

# ------------------------------------------------------------------------------
# 13. packaging/macos/** & scripts/notarize-macos.sh
# ------------------------------------------------------------------------------
test_macos_notarization() {
  local ent_plist="${REPO_ROOT}/packaging/macos/entitlements.plist"
  local macos_readme="${REPO_ROOT}/packaging/macos/README.md"
  local notarize_sh="${REPO_ROOT}/scripts/notarize-macos.sh"

  assert_file_nonempty "macOS entitlements plist" "packaging/macos/entitlements.plist"
  assert_file_nonempty "macOS notarization README" "packaging/macos/README.md"
  assert_file_nonempty "macOS notarization script" "scripts/notarize-macos.sh"

  if [ -f "${ent_plist}" ] && [ -s "${ent_plist}" ]; then
    if command -v plutil >/dev/null 2>&1; then
      if plutil -lint "${ent_plist}" >/dev/null; then
        pass "macOS entitlements.plist passes plutil -lint"
      else
        fail "macOS entitlements.plist failed plutil -lint"
      fi
    else
      skip "macOS entitlements.plist plutil -lint" "plutil not available on this OS"
    fi

    if python3 -c '
import plistlib
import sys
import xml.etree.ElementTree as ET

path = sys.argv[1]
tree = ET.parse(path)
root = tree.getroot()
assert root.tag == "plist", "expected root <plist>, got <%s>" % (root.tag,)
assert root.find("dict") is not None, "entitlements.plist must contain top-level <dict>"

with open(path, "rb") as fh:
    data = plistlib.load(fh)

assert isinstance(data, dict), "entitlements.plist must load as a dict"

required_true = [
    "com.apple.security.cs.allow-jit",
    "com.apple.security.cs.allow-unsigned-executable-memory",
    "com.apple.security.network.client",
]
for key in required_true:
    assert data.get(key) is True, "expected entitlement %s=True, got %r" % (key, data.get(key))

forbidden = [
    "com.apple.security.cs.disable-library-validation",
    "com.apple.security.cs.allow-dyld-environment-variables",
    "com.apple.security.get-task-allow",
    "com.apple.security.files.all",
    "com.apple.security.automation.apple-events",
]
for key in forbidden:
    assert key not in data, "over-privileged entitlement must be excluded: %s" % (key,)
' "${ent_plist}"; then
      pass "macOS entitlements.plist XML/plistlib checks (minimal required entitlements, over-privileged excluded)"
    else
      fail "macOS entitlements.plist XML/plistlib policy assertions failed"
    fi
  fi

  if [ -f "${macos_readme}" ] && [ -s "${macos_readme}" ]; then
    if python3 -c '
import sys

with open(sys.argv[1], "r", encoding="utf-8") as fh:
    text = fh.read()

for kw in (
    "com.apple.security.cs.allow-jit",
    "com.apple.security.network.client",
    "com.apple.security.cs.disable-library-validation",
    "com.apple.security.get-task-allow",
    "notarytool",
    "APPLE_CERTIFICATE",
    "APPLE_ID",
    "--dry-run",
    "--ad-hoc-verify",
):
    assert kw in text, "packaging/macos/README.md missing documentation for %r" % (kw,)
' "${macos_readme}"; then
      pass "packaging/macos/README.md documents entitlements, excluded flags, notarytool, CI secrets, and CLI modes"
    else
      fail "packaging/macos/README.md content assertions failed"
    fi
  fi

  [ -f "${notarize_sh}" ] || return 0

  local help_out=""
  if help_out="$("${notarize_sh}" --help 2>&1)" \
    && assert_contains "${help_out}" "--app" \
    && assert_contains "${help_out}" "--dmg" \
    && assert_contains "${help_out}" "--entitlements" \
    && assert_contains "${help_out}" "--identity" \
    && assert_contains "${help_out}" "--keychain-profile" \
    && assert_contains "${help_out}" "--dry-run" \
    && assert_contains "${help_out}" "--ad-hoc-verify"; then
    pass "notarize-macos.sh --help exits 0 and documents key options"
  else
    fail "notarize-macos.sh --help failed or missing option documentation"
  fi

  # --dry-run with isolated temp dir & TMPDIR: verify commands & zero filesystem mutations.
  local dry_root="${TEST_TMP}/notarize-dry"
  local dry_tmp="${dry_root}/tmp"
  local preview_app="${dry_root}/Sahasra Desk.app"
  local preview_dmg="${dry_root}/Sahasra Desk.dmg"
  local dry_out=""
  local dry_err=""

  mkdir -p "${dry_tmp}"
  if dry_out="$(TMPDIR="${dry_tmp}" "${notarize_sh}" \
      --dry-run \
      --app "${preview_app}" \
      --dmg "${preview_dmg}" \
      --entitlements "${ent_plist}" \
      --identity "Developer ID Application: Example (TEAMID)" \
      --keychain-profile "sahasra-notary" 2>&1)"; then
    assert_contains "${dry_out}" "codesign" || dry_err="${dry_err} missing codesign;"
    assert_contains "${dry_out}" "--options runtime" || dry_err="${dry_err} missing --options runtime;"
    assert_contains "${dry_out}" "notarytool" || dry_err="${dry_err} missing notarytool;"
    assert_contains "${dry_out}" "stapler" || dry_err="${dry_err} missing stapler;"
    assert_contains "${dry_out}" "spctl" || dry_err="${dry_err} missing spctl;"

    if [ -e "${preview_app}" ]; then
      dry_err="${dry_err} preview .app path was created during --dry-run;"
    fi
    if [ -e "${preview_dmg}" ]; then
      dry_err="${dry_err} preview .dmg path was created during --dry-run;"
    fi
    if [ -n "$(ls -A "${dry_tmp}")" ]; then
      dry_err="${dry_err} TMPDIR was mutated during --dry-run;"
    fi

    if [ -z "${dry_err}" ]; then
      pass "notarize-macos.sh --dry-run prints codesign/notarytool/stapler/spctl with zero filesystem mutations"
    else
      fail "notarize-macos.sh --dry-run:${dry_err}"
    fi
  else
    fail "notarize-macos.sh --dry-run exited non-zero: ${dry_out}"
  fi

  # --dry-run with CI env vars must redact APPLE_PASSWORD and make zero mutations.
  local ci_dry_tmp="${TEST_TMP}/notarize-ci-dry-tmp"
  local ci_out=""
  local secret_sentinel="sahasra-test-secret-do-not-print"
  mkdir -p "${ci_dry_tmp}"
  if ci_out="$(TMPDIR="${ci_dry_tmp}" \
      APPLE_SIGNING_IDENTITY="Developer ID Application: CI (TEAM123456)" \
      APPLE_ID="ci@example.com" \
      APPLE_TEAM_ID="TEAM123456" \
      APPLE_PASSWORD="${secret_sentinel}" \
      APPLE_NOTARY_PROFILE="" \
      "${notarize_sh}" --dry-run --app "${preview_app}" 2>&1)" \
    && assert_contains "${ci_out}" "notarytool" \
    && ! assert_contains "${ci_out}" "${secret_sentinel}" \
    && [ ! -e "${preview_app}" ] \
    && [ -z "$(ls -A "${ci_dry_tmp}")" ]; then
    pass "notarize-macos.sh --dry-run CI env auth redacts APPLE_PASSWORD with zero mutations"
  else
    fail "notarize-macos.sh --dry-run CI env auth check failed"
  fi

  # --ad-hoc-verify on a synthetic valid temp .app + .dmg (matches release.yml fallback invocation).
  local synth_root="${TEST_TMP}/synthetic-macos"
  local synth_app="${synth_root}/Sahasra Desk.app"
  local synth_dmg="${synth_root}/sahasra-desk-v0.1.0-darwin-arm64.dmg"
  local synth_out=""

  mkdir -p "${synth_app}/Contents/MacOS" "${synth_app}/Contents/Resources"
  python3 -c '
import plistlib
import sys

payload = {
    "CFBundleIdentifier": "dev.sahasra.desk",
    "CFBundleName": "Sahasra Desk",
    "CFBundleShortVersionString": "0.1.0",
    "CFBundleVersion": "0.1.0",
    "CFBundleExecutable": "sahasra-desk",
    "CFBundlePackageType": "APPL",
}
with open(sys.argv[1], "wb") as fh:
    plistlib.dump(payload, fh)
' "${synth_app}/Contents/Info.plist"
  printf '#!/bin/sh\nexit 0\n' > "${synth_app}/Contents/MacOS/sahasra-desk"
  chmod +x "${synth_app}/Contents/MacOS/sahasra-desk"
  if [ -f "${REPO_ROOT}/apps/sahasra-desk/src-tauri/icons/icon.icns" ]; then
    cp "${REPO_ROOT}/apps/sahasra-desk/src-tauri/icons/icon.icns" "${synth_app}/Contents/Resources/icon.icns"
  else
    printf 'icns-placeholder\n' > "${synth_app}/Contents/Resources/icon.icns"
  fi
  printf 'synthetic-dmg-placeholder\n' > "${synth_dmg}"

  if synth_out="$("${notarize_sh}" --ad-hoc-verify \
      --app "${synth_app}" \
      --dmg "${synth_dmg}" \
      --entitlements "${ent_plist}" 2>&1)"; then
    pass "notarize-macos.sh --ad-hoc-verify succeeds on synthetic temp .app + .dmg"
  else
    fail "notarize-macos.sh --ad-hoc-verify failed on synthetic temp .app: ${synth_out}"
  fi

  # --ad-hoc-verify must fail cleanly on a missing .app bundle.
  local missing_out=""
  if missing_out="$("${notarize_sh}" --ad-hoc-verify --app "${TEST_TMP}/does-not-exist/Sahasra Desk.app" 2>&1)"; then
    fail "notarize-macos.sh --ad-hoc-verify unexpectedly succeeded on missing .app"
  else
    pass "notarize-macos.sh --ad-hoc-verify fails cleanly on missing .app"
  fi

  # --ad-hoc-verify must fail cleanly on a malformed .app (missing executable & icon).
  local bad_app="${TEST_TMP}/malformed-macos/Bad.app"
  mkdir -p "${bad_app}/Contents"
  cp "${synth_app}/Contents/Info.plist" "${bad_app}/Contents/Info.plist"
  if missing_out="$("${notarize_sh}" --ad-hoc-verify --app "${bad_app}" 2>&1)"; then
    fail "notarize-macos.sh --ad-hoc-verify unexpectedly succeeded on malformed .app"
  else
    pass "notarize-macos.sh --ad-hoc-verify rejects malformed .app (missing executable/icon)"
  fi
}

# ------------------------------------------------------------------------------
# 14. .github/workflows/release.yml
# ------------------------------------------------------------------------------
test_release_workflow() {
  local wf="${REPO_ROOT}/.github/workflows/release.yml"
  assert_file_nonempty "Release workflow" ".github/workflows/release.yml"
  [ -f "${wf}" ] || return 0

  local wf_json="${TEST_TMP}/release-workflow.json"
  local rc=0
  parse_yaml_to_json "${wf}" "${wf_json}" || rc=$?
  if [ "${rc}" -eq 0 ]; then
    pass "release.yml passes ${YAML_PARSER_ENGINE} YAML parse"
  elif [ "${rc}" -eq 2 ]; then
    skip "release.yml YAML parse" "neither ruby nor python3 PyYAML is available"
    return 0
  else
    fail "release.yml failed ${YAML_PARSER_ENGINE} YAML parse"
    return 0
  fi

  if python3 -c '
import json
import sys

wf_json_path, wf_raw_path = sys.argv[1], sys.argv[2]
with open(wf_json_path, "r", encoding="utf-8") as fh:
    data = json.load(fh)
with open(wf_raw_path, "r", encoding="utf-8") as fh:
    raw = fh.read()

assert isinstance(data, dict), "release.yml root must be a YAML mapping"

# Ruby Psych / YAML 1.1 parses unquoted `on:` as boolean true -> JSON key "true".
if "on" in data:
    on_cfg = data["on"]
elif "true" in data:
    on_cfg = data["true"]
else:
    raise AssertionError("release.yml missing top-level `on:` trigger mapping")

assert isinstance(on_cfg, dict), "release.yml `on:` must be a mapping, got %r" % (type(on_cfg).__name__,)
push_cfg = on_cfg.get("push")
assert isinstance(push_cfg, dict), "release.yml must trigger on push tags"
push_tags = push_cfg.get("tags")
assert isinstance(push_tags, list) and any("v*" in str(t) for t in push_tags), (
    "release.yml push.tags must include v*, got %r" % (push_tags,)
)
assert "workflow_dispatch" in on_cfg, "release.yml must support workflow_dispatch"

jobs = data.get("jobs")
assert isinstance(jobs, dict) and jobs, "release.yml missing jobs mapping"
for required_job in ("preflight", "build-cli", "build-desktop", "sbom", "publish-release"):
    assert required_job in jobs, "release.yml missing required job %r" % (required_job,)

for read_job in ("preflight", "build-cli", "build-desktop", "sbom"):
    perms = jobs[read_job].get("permissions")
    assert isinstance(perms, dict) and perms.get("contents") == "read", (
        "job %s must use minimal permissions (contents: read), got %r" % (read_job, perms)
    )
pub_perms = jobs["publish-release"].get("permissions")
assert isinstance(pub_perms, dict) and pub_perms.get("contents") == "write", (
    "job publish-release must set permissions.contents=write, got %r" % (pub_perms,)
)

# Verify all 3 GitHub-hosted OS runners appear in workflow jobs/matrices.
for runner in ("windows-latest", "macos-latest", "ubuntu-latest"):
    assert runner in raw, "release.yml missing runner %r" % (runner,)

# Verify all 5 CLI Rust target triples in build-cli matrix.
cli_matrix = (jobs["build-cli"].get("strategy") or {}).get("matrix") or {}
cli_includes = cli_matrix.get("include") or []
cli_targets = {item.get("target") for item in cli_includes if isinstance(item, dict)}
expected_triples = {
    "x86_64-unknown-linux-gnu",
    "aarch64-unknown-linux-gnu",
    "x86_64-apple-darwin",
    "aarch64-apple-darwin",
    "x86_64-pc-windows-msvc",
}
missing_triples = sorted(expected_triples - cli_targets)
assert not missing_triples, "build-cli matrix missing Rust triples: %r" % (missing_triples,)

# Verify Tauri v2 desktop builds across macos/windows/ubuntu.
desk_matrix = (jobs["build-desktop"].get("strategy") or {}).get("matrix") or {}
desk_includes = desk_matrix.get("include") or []
desk_runners = {item.get("os") for item in desk_includes if isinstance(item, dict)}
assert {"macos-latest", "windows-latest", "ubuntu-latest"}.issubset(desk_runners), (
    "build-desktop matrix must cover macos-latest, windows-latest, ubuntu-latest, got %r" % (desk_runners,)
)
assert "tauri build" in raw, "release.yml missing Tauri v2 desktop build step"
for desktop_ext in (".dmg", ".msi", "-setup.exe", ".deb", ".AppImage"):
    assert desktop_ext in raw, "release.yml missing desktop artifact format %r" % (desktop_ext,)

# Verify conditional macOS notarization and graceful ad-hoc fallback.
for notary_tok in ("notarytool", "APPLE_CERTIFICATE", "APPLE_ID", "scripts/notarize-macos.sh", "--ad-hoc-verify"):
    assert notary_tok in raw, "release.yml missing macOS notarization/fallback token %r" % (notary_tok,)

# Verify checksums-sha256.txt (plus SHA256SUMS compatibility) and CycloneDX SBOM generation.
assert "checksums-sha256.txt" in raw, "release.yml missing checksums-sha256.txt generation"
assert "SHA256SUMS" in raw, "release.yml missing SHA256SUMS compatibility manifest"
assert "CycloneDX" in raw and "sbom.cdx.json" in raw and "cargo metadata" in raw, (
    "release.yml missing CycloneDX SBOM generation from cargo metadata"
)
' "${wf_json}" "${wf}"; then
    pass "release.yml contract checks (triggers, permissions, 3 runners, 5 CLI triples, Tauri v2 desktop, conditional notarization, checksums-sha256.txt, CycloneDX SBOM)"
  else
    fail "release.yml contract assertions failed"
  fi
}

# ------------------------------------------------------------------------------
# 15. scripts/local-release.sh, scripts/build-linux-docker.sh & CI/Release Quota Rescue
# ------------------------------------------------------------------------------
test_local_release_and_ci_quota() {
  local local_rel="${REPO_ROOT}/scripts/local-release.sh"
  local docker_rel="${REPO_ROOT}/scripts/build-linux-docker.sh"
  local ci_wf="${REPO_ROOT}/.github/workflows/ci.yml"
  local rel_wf="${REPO_ROOT}/.github/workflows/release.yml"

  assert_file_nonempty "Local release script" "scripts/local-release.sh"
  assert_file_nonempty "Docker Linux release script" "scripts/build-linux-docker.sh"
  assert_file_nonempty "CI workflow" ".github/workflows/ci.yml"

  if [ -f "${local_rel}" ]; then
    local help_out=""
    if help_out="$("${local_rel}" --help 2>&1)" \
      && assert_contains "${help_out}" "--version" \
      && assert_contains "${help_out}" "--out-dir" \
      && assert_contains "${help_out}" "--skip-desk" \
      && assert_contains "${help_out}" "--dry-run" \
      && assert_contains "${help_out}" "--upload" \
      && assert_contains "${help_out}" "--sign-key-file" \
      && assert_contains "${help_out}" "--extra-artifact"; then
      pass "local-release.sh --help exits 0 and documents all required options (including --extra-artifact)"
    else
      fail "local-release.sh --help failed or missing option documentation"
    fi

    local dry_out_dir="${TEST_TMP}/local-release-dry-out"
    local dry_tmp="${TEST_TMP}/local-release-dry-tmp"
    local dry_out=""
    local dry_err=""
    mkdir -p "${dry_tmp}"

    if dry_out="$(TMPDIR="${dry_tmp}" "${local_rel}" \
        --dry-run \
        --version 1.2.3 \
        --target aarch64-apple-darwin \
        --out-dir "${dry_out_dir}" \
        --skip-desk 2>&1)"; then
      assert_contains "${dry_out}" "sahasra-v1.2.3-darwin-arm64.tar.gz" || dry_err="${dry_err} missing archive;"
      assert_contains "${dry_out}" "SHA256SUMS.txt" || dry_err="${dry_err} missing SHA256SUMS.txt;"
      assert_contains "${dry_out}" "ota-manifest.json" || dry_err="${dry_err} missing ota-manifest.json;"
      assert_contains "${dry_out}" '"version": "1.2.3"' || dry_err="${dry_err} missing manifest version;"
      assert_contains "${dry_out}" '"channel": "stable"' || dry_err="${dry_err} missing manifest channel;"
      assert_contains "${dry_out}" '"published_at":' || dry_err="${dry_err} missing manifest published_at;"
      assert_contains "${dry_out}" '"release_notes":' || dry_err="${dry_err} missing manifest release_notes;"
      assert_contains "${dry_out}" '"aarch64-apple-darwin":' || dry_err="${dry_err} missing manifest target triple;"
      assert_contains "${dry_out}" '"signature_b64": null' || dry_err="${dry_err} missing signature_b64;"

      if [ -e "${dry_out_dir}" ]; then
        dry_err="${dry_err} --out-dir was created during --dry-run;"
      fi
      if [ -n "$(ls -A "${dry_tmp}")" ]; then
        dry_err="${dry_err} TMPDIR was mutated during --dry-run;"
      fi

      if [ -z "${dry_err}" ]; then
        pass "local-release.sh --dry-run (--skip-desk) prints archive, SHA256SUMS.txt & OtaManifest preview with zero mutations"
      else
        fail "local-release.sh --dry-run (--skip-desk):${dry_err}"
      fi
    else
      fail "local-release.sh --dry-run (--skip-desk) exited non-zero: ${dry_out}"
    fi

    local upload_out_dir="${TEST_TMP}/local-release-upload-out"
    local upload_out=""
    if upload_out="$("${local_rel}" \
        --dry-run \
        --version v1.2.3-rc.1 \
        --target x86_64-apple-darwin \
        --out-dir "${upload_out_dir}" \
        --sign-key-file "${TEST_TMP}/fake-ed25519.pem" \
        --upload v1.2.3-rc.1 2>&1)" \
      && assert_contains "${upload_out}" "sahasra-v1.2.3-rc.1-darwin-x86_64.tar.gz" \
      && assert_contains "${upload_out}" "sahasra-desk-v1.2.3-rc.1-darwin-x86_64.dmg" \
      && assert_contains "${upload_out}" '"channel": "beta"' \
      && assert_contains "${upload_out}" "sahasra-ota-v1:1.2.3-rc.1:<sha256>" \
      && assert_contains "${upload_out}" "openssl pkeyutl -sign" \
      && assert_contains "${upload_out}" "gh release upload v1.2.3-rc.1" \
      && assert_contains "${upload_out}" "--clobber" \
      && [ ! -e "${upload_out_dir}" ]; then
      pass "local-release.sh --dry-run (--sign-key-file + --upload + Desk DMG) verified with zero mutations"
    else
      fail "local-release.sh --dry-run (--sign-key-file + --upload) check failed"
    fi

    # --extra-artifact dry-run: multi-platform manifest merging & upload preview with zero mutations.
    local multi_dry_dir="${TEST_TMP}/local-release-multi-dry"
    local multi_dry_tmp="${TEST_TMP}/local-release-multi-dry-tmp"
    local multi_dry_out=""
    mkdir -p "${multi_dry_tmp}"
    if multi_dry_out="$(TMPDIR="${multi_dry_tmp}" "${local_rel}" \
        --dry-run \
        --version 1.3.0 \
        --target aarch64-apple-darwin \
        --out-dir "${multi_dry_dir}" \
        --skip-desk \
        --extra-artifact "x86_64-unknown-linux-gnu:/tmp/sahasra-v1.3.0-linux-x86_64.tar.gz" \
        --extra-artifact "aarch64-unknown-linux-gnu:/tmp/sahasra-v1.3.0-linux-aarch64.tar.gz" \
        --sign-key-file "${TEST_TMP}/fake-ed25519.pem" \
        --upload v1.3.0 2>&1)" \
      && assert_contains "${multi_dry_out}" '"aarch64-apple-darwin":' \
      && assert_contains "${multi_dry_out}" '"x86_64-unknown-linux-gnu":' \
      && assert_contains "${multi_dry_out}" '"aarch64-unknown-linux-gnu":' \
      && assert_contains "${multi_dry_out}" "sahasra-v1.3.0-linux-x86_64.tar.gz" \
      && assert_contains "${multi_dry_out}" "sahasra-v1.3.0-linux-aarch64.tar.gz" \
      && assert_contains "${multi_dry_out}" "gh release upload v1.3.0" \
      && [ ! -e "${multi_dry_dir}" ] \
      && [ -z "$(ls -A "${multi_dry_tmp}")" ]; then
      pass "local-release.sh --dry-run --extra-artifact merges multi-platform artifacts with zero mutations"
    else
      fail "local-release.sh --dry-run --extra-artifact check failed: ${multi_dry_out}"
    fi

    # Real end-to-end canonical Ed25519 signing + multi-artifact manifest merging test.
    if command -v openssl >/dev/null 2>&1; then
      local real_root="${TEST_TMP}/local-release-real"
      local real_bins="${real_root}/prebuilt-bins"
      local real_out="${real_root}/out"
      local real_ext_src="${real_root}/external"
      local priv_pem="${real_root}/ota-test-ed25519.pem"
      local pub_pem="${real_root}/ota-test-ed25519.pub.pem"
      mkdir -p "${real_bins}" "${real_out}" "${real_ext_src}"

      printf '#!/bin/sh\necho sahasra-stub\n' > "${real_bins}/sahasra"
      printf '#!/bin/sh\necho sahasrad-stub\n' > "${real_bins}/sahasrad"
      chmod +x "${real_bins}/sahasra" "${real_bins}/sahasrad"

      local linux_x64_src="${real_ext_src}/sahasra-v1.3.0-linux-x86_64.tar.gz"
      local linux_arm64_in_out="${real_out}/sahasra-v1.3.0-linux-aarch64.tar.gz"
      printf 'synthetic-linux-x86_64-archive-bytes\n' > "${linux_x64_src}"
      printf 'synthetic-linux-aarch64-archive-bytes\n' > "${linux_arm64_in_out}"

      if openssl genpkey -algorithm ED25519 -out "${priv_pem}" >/dev/null 2>&1 \
        && openssl pkey -in "${priv_pem}" -pubout -out "${pub_pem}" >/dev/null 2>&1; then
        local real_run_out=""
        if real_run_out="$("${local_rel}" \
            --version 1.3.0 \
            --target aarch64-apple-darwin \
            --prebuilt-bin-dir "${real_bins}" \
            --out-dir "${real_out}" \
            --skip-desk \
            --extra-artifact "x86_64-unknown-linux-gnu:${linux_x64_src}" \
            --extra-artifact "aarch64-unknown-linux-gnu:${linux_arm64_in_out}" \
            --sign-key-file "${priv_pem}" 2>&1)"; then
          if python3 -c '
import base64
import hashlib
import json
import os
import subprocess
import sys

out_dir, pub_pem, work_dir = sys.argv[1:4]
manifest_path = os.path.join(out_dir, "ota-manifest.json")
sums_path = os.path.join(out_dir, "SHA256SUMS.txt")

with open(manifest_path, "r", encoding="utf-8") as fh:
    manifest = json.load(fh)
with open(sums_path, "r", encoding="utf-8") as fh:
    sums_lines = [ln.strip() for ln in fh.read().splitlines() if ln.strip()]

assert manifest["version"] == "1.3.0", "unexpected version: %r" % (manifest["version"],)
assert manifest["channel"] == "stable", "unexpected channel: %r" % (manifest["channel"],)
artifacts = manifest["artifacts"]

expected_files = {
    "aarch64-apple-darwin": "sahasra-v1.3.0-darwin-arm64.tar.gz",
    "x86_64-unknown-linux-gnu": "sahasra-v1.3.0-linux-x86_64.tar.gz",
    "aarch64-unknown-linux-gnu": "sahasra-v1.3.0-linux-aarch64.tar.gz",
}
assert set(artifacts.keys()) == set(expected_files.keys()), (
    "manifest triples mismatch: %r" % (sorted(artifacts.keys()),)
)

sums_map = {}
for ln in sums_lines:
    parts = ln.split()
    assert len(parts) == 2, "malformed SHA256SUMS line: %r" % (ln,)
    sums_map[parts[1]] = parts[0]

for triple, fname in expected_files.items():
    fpath = os.path.join(out_dir, fname)
    assert os.path.isfile(fpath), "missing output archive: %s" % (fpath,)
    with open(fpath, "rb") as fh:
        raw_bytes = fh.read()
    expected_sha = hashlib.sha256(raw_bytes).hexdigest().lower()

    entry = artifacts[triple]
    assert entry["url"].endswith("/v1.3.0/" + fname), "bad url for %s: %r" % (triple, entry["url"])
    assert entry["sha256"] == expected_sha, "sha mismatch for %s" % (triple,)
    assert sums_map.get(fname) == expected_sha, "SHA256SUMS mismatch for %s" % (fname,)

    sig_b64 = entry.get("signature_b64")
    assert isinstance(sig_b64, str) and sig_b64, "missing signature_b64 for %s" % (triple,)
    sig_bytes = base64.b64decode(sig_b64)
    assert len(sig_bytes) == 64, "Ed25519 signature must be 64 bytes, got %d" % (len(sig_bytes),)

    msg_path = os.path.join(work_dir, "verify-" + triple + ".msg")
    sig_path = os.path.join(work_dir, "verify-" + triple + ".sig")
    canonical = ("sahasra-ota-v1:1.3.0:" + expected_sha).encode("utf-8")
    with open(msg_path, "wb") as fh:
        fh.write(canonical)
    with open(sig_path, "wb") as fh:
        fh.write(sig_bytes)

    ok_proc = subprocess.run(
        [
            "openssl", "pkeyutl", "-verify",
            "-pubin", "-inkey", pub_pem,
            "-rawin", "-in", msg_path,
            "-sigfile", sig_path,
        ],
        stdout=subprocess.PIPE,
        stderr=subprocess.PIPE,
        check=False,
    )
    assert ok_proc.returncode == 0, (
        "canonical Ed25519 verify failed for %s: %s %s"
        % (triple, ok_proc.stdout.decode("utf-8", "replace"), ok_proc.stderr.decode("utf-8", "replace"))
    )

    # Confirm signature is NOT over raw tarball bytes (regression guard for Bug #1).
    bad_proc = subprocess.run(
        [
            "openssl", "pkeyutl", "-verify",
            "-pubin", "-inkey", pub_pem,
            "-rawin", "-in", fpath,
            "-sigfile", sig_path,
        ],
        stdout=subprocess.PIPE,
        stderr=subprocess.PIPE,
        check=False,
    )
    assert bad_proc.returncode != 0, "signature unexpectedly verified against raw tarball bytes for %s" % (triple,)
' "${real_out}" "${pub_pem}" "${real_root}"; then
            pass "local-release.sh canonical Ed25519 signing (sahasra-ota-v1:<ver>:<sha256>) & multi-artifact manifest merging verified via openssl pkeyutl -verify"
          else
            fail "local-release.sh canonical Ed25519 signature or multi-artifact verification failed"
          fi
        else
          fail "local-release.sh real signing/merging run failed: ${real_run_out}"
        fi
      else
        skip "local-release.sh canonical Ed25519 verification" "openssl ED25519 keygen unavailable"
      fi
    else
      skip "local-release.sh canonical Ed25519 verification" "openssl not available"
    fi

    local bad_rel_out=""
    if bad_rel_out="$("${local_rel}" --dry-run --no-such-flag 2>&1)"; then
      fail "local-release.sh unexpectedly accepted unknown flag --no-such-flag"
    else
      pass "local-release.sh rejects unknown flags with non-zero exit"
    fi

    if bad_rel_out="$("${local_rel}" --dry-run --extra-artifact "missing-colon" 2>&1)"; then
      fail "local-release.sh unexpectedly accepted malformed --extra-artifact without colon"
    else
      pass "local-release.sh rejects malformed --extra-artifact (missing colon)"
    fi

    if bad_rel_out="$("${local_rel}" --dry-run --target aarch64-apple-darwin --extra-artifact "aarch64-apple-darwin:/tmp/dup.tar.gz" 2>&1)"; then
      fail "local-release.sh unexpectedly accepted duplicate target triple in --extra-artifact"
    else
      pass "local-release.sh rejects duplicate target triple in --extra-artifact"
    fi
  fi

  if [ -f "${docker_rel}" ]; then
    local docker_help=""
    if docker_help="$("${docker_rel}" --help 2>&1)" \
      && assert_contains "${docker_help}" "--version" \
      && assert_contains "${docker_help}" "--arch" \
      && assert_contains "${docker_help}" "--out-dir" \
      && assert_contains "${docker_help}" "--dry-run"; then
      pass "build-linux-docker.sh --help exits 0 and documents all required options"
    else
      fail "build-linux-docker.sh --help failed or missing option documentation"
    fi

    local docker_dry_dir="${TEST_TMP}/docker-linux-dry-out"
    local docker_dry_tmp="${TEST_TMP}/docker-linux-dry-tmp"
    local docker_dry_out=""
    local docker_err=""
    mkdir -p "${docker_dry_tmp}"
    if docker_dry_out="$(TMPDIR="${docker_dry_tmp}" "${docker_rel}" \
        --dry-run \
        --version 1.3.0 \
        --arch both \
        --out-dir "${docker_dry_dir}" 2>&1)"; then
      assert_contains "${docker_dry_out}" "rust:1.94-bookworm" || docker_err="${docker_err} missing rust:1.94-bookworm;"
      assert_contains "${docker_dry_out}" "linux/amd64" || docker_err="${docker_err} missing linux/amd64;"
      assert_contains "${docker_dry_out}" "linux/arm64" || docker_err="${docker_err} missing linux/arm64;"
      assert_contains "${docker_dry_out}" "sahasra-cargo-registry" || docker_err="${docker_err} missing sahasra-cargo-registry;"
      assert_contains "${docker_dry_out}" "sahasra-cargo-target-amd64" || docker_err="${docker_err} missing sahasra-cargo-target-amd64;"
      assert_contains "${docker_dry_out}" "sahasra-cargo-target-arm64" || docker_err="${docker_err} missing sahasra-cargo-target-arm64;"
      assert_contains "${docker_dry_out}" "cargo build --release --locked --bin sahasra --bin sahasrad" || docker_err="${docker_err} missing cargo build command;"
      assert_contains "${docker_dry_out}" "sahasra-v1.3.0-linux-x86_64.tar.gz" || docker_err="${docker_err} missing linux-x86_64 archive;"
      assert_contains "${docker_dry_out}" "sahasra-v1.3.0-linux-aarch64.tar.gz" || docker_err="${docker_err} missing linux-aarch64 archive;"
      assert_contains "${docker_dry_out}" "--extra-artifact" || docker_err="${docker_err} missing local-release.sh follow-up command;"

      if [ -e "${docker_dry_dir}" ]; then
        docker_err="${docker_err} --out-dir was created during --dry-run;"
      fi
      if [ -n "$(ls -A "${docker_dry_tmp}")" ]; then
        docker_err="${docker_err} TMPDIR was mutated during --dry-run;"
      fi

      if [ -z "${docker_err}" ]; then
        pass "build-linux-docker.sh --dry-run (--arch both) prints Docker commands, cache volumes & archives with zero mutations"
      else
        fail "build-linux-docker.sh --dry-run (--arch both):${docker_err}"
      fi
    else
      fail "build-linux-docker.sh --dry-run (--arch both) exited non-zero: ${docker_dry_out}"
    fi

    local amd64_out=""
    if amd64_out="$("${docker_rel}" --dry-run --version v1.3.0 --arch amd64 --out-dir "${docker_dry_dir}" 2>&1)" \
      && assert_contains "${amd64_out}" "linux/amd64" \
      && assert_contains "${amd64_out}" "sahasra-cargo-target-amd64" \
      && ! assert_contains "${amd64_out}" "linux/arm64" \
      && [ ! -e "${docker_dry_dir}" ]; then
      pass "build-linux-docker.sh --dry-run --arch amd64 targets only linux/amd64"
    else
      fail "build-linux-docker.sh --dry-run --arch amd64 check failed"
    fi

    local arm64_out=""
    if arm64_out="$("${docker_rel}" --dry-run --version 1.3.0 --arch arm64 --out-dir "${docker_dry_dir}" 2>&1)" \
      && assert_contains "${arm64_out}" "linux/arm64" \
      && assert_contains "${arm64_out}" "sahasra-cargo-target-arm64" \
      && ! assert_contains "${arm64_out}" "linux/amd64" \
      && [ ! -e "${docker_dry_dir}" ]; then
      pass "build-linux-docker.sh --dry-run --arch arm64 targets only linux/arm64"
    else
      fail "build-linux-docker.sh --dry-run --arch arm64 check failed"
    fi

    local bad_docker_out=""
    if bad_docker_out="$("${docker_rel}" --dry-run --arch sparc64 2>&1)"; then
      fail "build-linux-docker.sh unexpectedly accepted invalid --arch sparc64"
    else
      pass "build-linux-docker.sh rejects invalid --arch sparc64 with non-zero exit"
    fi
  fi

  if [ -f "${ci_wf}" ]; then
    local ci_json="${TEST_TMP}/ci-workflow.json"
    local rc=0
    parse_yaml_to_json "${ci_wf}" "${ci_json}" || rc=$?
    if [ "${rc}" -eq 0 ]; then
      pass "ci.yml passes ${YAML_PARSER_ENGINE} YAML parse"

      if python3 -c '
import json
import sys

with open(sys.argv[1], "r", encoding="utf-8") as fh:
    data = json.load(fh)
with open(sys.argv[2], "r", encoding="utf-8") as fh:
    raw = fh.read()

assert "self-hosted" not in raw, "ci.yml must not reference self-hosted runners on a public repository"

on_cfg = data.get("on") or data.get("true")
assert isinstance(on_cfg, dict), "ci.yml missing top-level on: mapping"

expected_ignores = {"docs/**", "benchmarks/results/**", "**/*.md", "LICENSE"}
for event_name in ("push", "pull_request"):
    ev = on_cfg.get(event_name)
    assert isinstance(ev, dict), "ci.yml missing on.%s" % (event_name,)
    pi = set(ev.get("paths-ignore") or [])
    missing = sorted(expected_ignores - pi)
    assert not missing, "ci.yml on.%s.paths-ignore missing: %r" % (event_name, missing)

wd = on_cfg.get("workflow_dispatch")
assert isinstance(wd, dict), "ci.yml must support workflow_dispatch"
wd_inputs = wd.get("inputs") or {}

assert "use_cloud_runners" not in wd_inputs, "ci.yml workflow_dispatch must not define use_cloud_runners"

inc_mac = wd_inputs.get("include_macos")
assert isinstance(inc_mac, dict), "ci.yml workflow_dispatch missing include_macos input"
assert inc_mac.get("type") == "boolean", "include_macos must be boolean, got %r" % (inc_mac,)
assert inc_mac.get("default") is True, "include_macos must default to true, got %r" % (inc_mac,)

jobs = data.get("jobs") or {}
assert "self-hosted-ci" not in jobs, "ci.yml must not contain self-hosted-ci job"

for linux_job in ("rust-check", "desk-tauri-rust", "license-audit", "desk-frontend", "sdk-benchmarks-packaging"):
    assert linux_job in jobs, "ci.yml missing job %r" % (linux_job,)
    assert jobs[linux_job].get("runs-on") == "ubuntu-latest", (
        "job %s must run on ubuntu-latest, got %r"
        % (linux_job, jobs[linux_job].get("runs-on"))
    )
    job_if = str(jobs[linux_job].get("if") or "")
    assert "workflow_dispatch" not in job_if and "use_cloud_runners" not in job_if, (
        "linux job %s must not be gated behind workflow_dispatch or use_cloud_runners, got %r"
        % (linux_job, job_if)
    )
    strat = jobs[linux_job].get("strategy") or {}
    mat = strat.get("matrix") or {}
    assert "macos-latest" not in str(mat), (
        "job %s must not include macos-latest in matrix" % (linux_job,)
    )

mac_job = jobs.get("macos-check")
assert isinstance(mac_job, dict), "ci.yml missing macos-check job"
assert mac_job.get("runs-on") == "macos-latest", "macos-check must run on macos-latest"
mac_if = str(mac_job.get("if") or "")
assert "include_macos" in mac_if and "workflow_dispatch" in mac_if, (
    "macos-check must check workflow_dispatch / include_macos so pushes/PRs run by default, got %r" % (mac_if,)
)
' "${ci_json}" "${ci_wf}"; then
        pass "ci.yml public cloud CI checks (zero self-hosted runners, all 5 ubuntu-latest jobs un-gated, macos-check enabled by default)"
      else
        fail "ci.yml public cloud CI assertions failed"
      fi
    elif [ "${rc}" -eq 2 ]; then
      skip "ci.yml YAML parse" "neither ruby nor python3 PyYAML is available"
    else
      fail "ci.yml failed ${YAML_PARSER_ENGINE} YAML parse"
    fi
  fi

  if [ -f "${rel_wf}" ]; then
    local rel_json="${TEST_TMP}/release-quota-workflow.json"
    local rel_rc=0
    parse_yaml_to_json "${rel_wf}" "${rel_json}" || rel_rc=$?
    if [ "${rel_rc}" -eq 0 ]; then
      if python3 -c '
import json
import sys

with open(sys.argv[1], "r", encoding="utf-8") as fh:
    data = json.load(fh)
with open(sys.argv[2], "r", encoding="utf-8") as fh:
    raw = fh.read()

on_cfg = data.get("on") or data.get("true")
wd = on_cfg.get("workflow_dispatch") or {}
inputs = wd.get("inputs") or {}

assert "tag" in inputs, "release.yml workflow_dispatch missing tag input"
for name, expected_default in (("build_linux", True), ("build_windows", True), ("build_macos", True)):
    spec = inputs.get(name)
    assert isinstance(spec, dict), "release.yml workflow_dispatch missing %s input" % (name,)
    assert spec.get("type") == "boolean", "%s must be boolean, got %r" % (name, spec)
    assert spec.get("default") is expected_default, (
        "%s default mismatch: expected %r, got %r" % (name, expected_default, spec.get("default"))
    )

assert "libc6-dev-arm64-cross" in raw, "release.yml missing libc6-dev-arm64-cross fix"
assert "linux-libc-dev-arm64-cross" in raw, "release.yml missing linux-libc-dev-arm64-cross fix"
assert "--numeric-owner --owner=0 --group=0" in raw, "release.yml must normalize GNU tar archive owner to 0:0"
assert "--uid 0 --gid 0" in raw, "release.yml must normalize BSD tar archive owner to 0:0"
' "${rel_json}" "${rel_wf}"; then
        pass "release.yml public cloud release checks (build_linux/build_windows/build_macos=true dispatch inputs & arm64 cross-dev fix)"
      else
        fail "release.yml quota rescue assertions failed"
      fi
    elif [ "${rel_rc}" -eq 2 ]; then
      skip "release.yml quota rescue YAML parse" "neither ruby nor python3 PyYAML is available"
    else
      fail "release.yml quota rescue YAML parse failed"
    fi
  fi
}

# ---------------------------------------------------------------------------
# 16. Official MCP Registry manifest (server.json) & @sahasra/mcp launcher
# ---------------------------------------------------------------------------
test_mcp_registry_and_launcher() {
  printf '\n=== 16. MCP Registry Manifest (server.json) & @sahasra/mcp Launcher ===\n'

  local expected_ver
  expected_ver="$(read_workspace_version)"

  assert_file_nonempty "MCP Registry manifest" "server.json"
  assert_file_nonempty "@sahasra/mcp package.json" "packages/sahasra-mcp/package.json"
  assert_file_nonempty "@sahasra/mcp bin entrypoint" "packages/sahasra-mcp/bin/sahasra-mcp.mjs"
  assert_file_nonempty "@sahasra/mcp launcher lib" "packages/sahasra-mcp/lib/launcher.mjs"
  assert_file_nonempty "@sahasra/mcp README" "packages/sahasra-mcp/README.md"
  assert_file_nonempty "@sahasra/mcp test suite" "packages/sahasra-mcp/test/launcher.test.mjs"

  local bin_path="${REPO_ROOT}/packages/sahasra-mcp/bin/sahasra-mcp.mjs"
  if [ -x "${bin_path}" ]; then
    pass "packages/sahasra-mcp/bin/sahasra-mcp.mjs has executable permission"
  else
    fail "packages/sahasra-mcp/bin/sahasra-mcp.mjs is not executable"
  fi

  if python3 -c '
import json
import sys

server_path, pkg_path, expected_ver = sys.argv[1], sys.argv[2], sys.argv[3]
with open(server_path, "r", encoding="utf-8") as fh:
    srv = json.load(fh)
with open(pkg_path, "r", encoding="utf-8") as fh:
    pkg = json.load(fh)

assert srv.get("$schema") == "https://static.modelcontextprotocol.io/schemas/2025-12-11/server.schema.json", (
    "unexpected server.json $schema: %r" % (srv.get("$schema"),)
)
assert srv.get("name") == "io.github.eazylee30/sahasra", "unexpected server.json name: %r" % (srv.get("name"),)
assert srv.get("version") == expected_ver, (
    "server.json version mismatch: expected %r, got %r" % (expected_ver, srv.get("version"))
)
desc = srv.get("description") or ""
assert 1 <= len(desc) <= 100, "server.json description must be 1..100 chars, got %d" % (len(desc),)

packages = srv.get("packages") or []
npm_pkgs = [p for p in packages if p.get("registryType") == "npm"]
oci_pkgs = [p for p in packages if p.get("registryType") == "oci"]
assert len(npm_pkgs) == 1, "server.json must declare 1 npm package, got %d" % (len(npm_pkgs),)
assert len(oci_pkgs) == 1, "server.json must declare 1 oci package, got %d" % (len(oci_pkgs),)

npm_pkg = npm_pkgs[0]
assert npm_pkg.get("identifier") == "@sahasra/mcp", "unexpected npm identifier: %r" % (npm_pkg.get("identifier"),)
assert npm_pkg.get("version") == expected_ver, "npm package version mismatch: %r" % (npm_pkg.get("version"),)
assert npm_pkg.get("runtimeHint") == "npx", "npm package runtimeHint must be npx"
assert (npm_pkg.get("transport") or {}).get("type") == "stdio", "npm package transport must be stdio"

oci_pkg = oci_pkgs[0]
expected_oci = "ghcr.io/eazylee30/sahasra:%s" % (expected_ver,)
assert oci_pkg.get("identifier") == expected_oci, (
    "oci identifier mismatch: expected %r, got %r" % (expected_oci, oci_pkg.get("identifier"))
)
assert oci_pkg.get("runtimeHint") == "docker", "oci package runtimeHint must be docker"
assert (oci_pkg.get("transport") or {}).get("type") == "stdio", "oci package transport must be stdio"

assert pkg.get("name") == "@sahasra/mcp", "unexpected package.json name: %r" % (pkg.get("name"),)
assert pkg.get("version") == expected_ver, (
    "packages/sahasra-mcp/package.json version mismatch: expected %r, got %r" % (expected_ver, pkg.get("version"))
)
assert pkg.get("mcpName") == srv.get("name"), "package.json mcpName must match server.json name"
assert (pkg.get("bin") or {}).get("sahasra-mcp") == "./bin/sahasra-mcp.mjs", "unexpected package.json bin"
assert not pkg.get("dependencies"), "packages/sahasra-mcp must have zero runtime dependencies"
' "${REPO_ROOT}/server.json" "${REPO_ROOT}/packages/sahasra-mcp/package.json" "${expected_ver}"; then
    pass "server.json & packages/sahasra-mcp/package.json align on v${expected_ver}, schema, mcpName, npm/oci stdio, and zero runtime deps"
  else
    fail "server.json / packages/sahasra-mcp/package.json validation failed"
  fi

  if command -v node >/dev/null 2>&1; then
    if node --test "${REPO_ROOT}/packages/sahasra-mcp/test/launcher.test.mjs" >/dev/null 2>&1; then
      pass "packages/sahasra-mcp Node.js launcher test suite passes"
    else
      fail "packages/sahasra-mcp Node.js launcher test suite failed"
    fi
  else
    skip "packages/sahasra-mcp Node.js launcher tests" "node not installed in PATH"
  fi
}

main() {
  printf 'Sahasra Packaging & Release Verification Suite\n'
  printf '  Repo root: %s\n\n' "${REPO_ROOT}"

  test_shell_scripts
  test_install_script
  test_release_and_verify_scripts
  test_launchd_plist
  test_homebrew_formula
  test_docker_packaging
  test_systemd_unit
  test_packaging_readme
  test_tauri_desk_packaging
  test_winget_manifests
  test_scoop_manifest
  test_powershell_installer
  test_macos_notarization
  test_release_workflow
  test_local_release_and_ci_quota
  test_mcp_registry_and_launcher

  printf '\n============================================================\n'
  printf 'Packaging Test Summary\n'
  printf '  Passed:  %d\n' "${PASS_COUNT}"
  printf '  Skipped: %d\n' "${SKIP_COUNT}"
  printf '  Failed:  %d\n' "${FAIL_COUNT}"
  printf '============================================================\n'

  if [ "${FAIL_COUNT}" -gt 0 ]; then
    exit 1
  fi
  exit 0
}

main "$@"
