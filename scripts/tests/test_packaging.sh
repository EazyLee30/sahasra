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

  if python3 -c '
import json, sys

with open(sys.argv[1], "r", encoding="utf-8") as fh:
    data = json.load(fh)

assert data.get("ok") is True, "expected ok=True, got %r" % (data.get("ok"),)
assert data.get("version") == "0.1.0", "expected version=0.1.0, got %r" % (data.get("version"),)

versions = data.get("versions")
assert isinstance(versions, dict), "versions must be a JSON object"
expected_manifests = [
    "Cargo.toml",
    "apps/sahasra-desk/package.json",
    "apps/sahasra-desk/src-tauri/Cargo.toml",
    "apps/sahasra-desk/src-tauri/tauri.conf.json",
]
for mf in expected_manifests:
    assert versions.get(mf) == "0.1.0", "expected %s=0.1.0, got %r" % (mf, versions.get(mf))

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
' "${json_file}"; then
    pass "release-check.sh --json assertions (ok=True, version=0.1.0, LICENSE, deny.toml, git metadata)"
  else
    fail "release-check.sh --json semantic assertions failed"
  fi

  local human_out=""
  if human_out="$("${REPO_ROOT}/scripts/release-check.sh" --allow-dirty 2>&1)" \
    && assert_contains "${human_out}" "0.1.0" \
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

  assert_file_nonempty "Tauri desk package.json" "apps/sahasra-desk/package.json"
  if [ -f "${pkg_json}" ] && [ -s "${pkg_json}" ]; then
    if python3 -c '
import json
import re
import sys

with open(sys.argv[1], "r", encoding="utf-8") as fh:
    data = json.load(fh)

assert isinstance(data, dict), "package.json root must be a JSON object"
assert data.get("version") == "0.1.0", "expected version=0.1.0, got %r" % (data.get("version"),)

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
' "${pkg_json}"; then
      pass "Tauri desk package.json checks (version=0.1.0, scripts.build/tauri, @tauri-apps/cli v2)"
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

assert isinstance(data, dict), "tauri.conf.json root must be a JSON object"
assert data.get("version") == "0.1.0", "expected version=0.1.0, got %r" % (data.get("version"),)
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
' "${tauri_conf}"; then
      pass "Tauri config checks (version=0.1.0, identifier, frontendDist, bundle.active/icon, strict CSP)"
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

assert pkg_version == "0.1.0", "expected package.version=0.1.0, got %r" % (pkg_version,)
assert pkg_license == "Apache-2.0", "expected package.license=Apache-2.0, got %r" % (pkg_license,)
assert isinstance(tauri_version, str) and re.match(
    r"^(?:\^|~|=)?2(?:\.[0-9x*][0-9A-Za-z.*+-]*)?$",
    tauri_version.strip(),
), "expected dependencies.tauri v2, got %r" % (tauri_version,)
' "${tauri_cargo}"; then
      pass "Tauri Cargo.toml checks (version=0.1.0, license=Apache-2.0, dependencies.tauri v2)"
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
import sys

with open(sys.argv[1], "rb") as fh:
    data = plistlib.load(fh)

ver = data.get("CFBundleShortVersionString")
assert ver == "0.1.0", "expected CFBundleShortVersionString=0.1.0, got %r" % (ver,)
ident = data.get("CFBundleIdentifier")
assert ident == "dev.sahasra.desk", "expected CFBundleIdentifier=dev.sahasra.desk, got %r" % (ident,)
' "${info_plist}"; then
        pass "Tauri macOS .app bundle: Info.plist plistlib checks (CFBundleShortVersionString=0.1.0, CFBundleIdentifier=dev.sahasra.desk)"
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
