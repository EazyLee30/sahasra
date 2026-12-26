#!/usr/bin/env bash
set -euo pipefail

# Unified local workspace quality gate runner for Sahasra.
# Compatible with Bash 3.2+ on macOS and Linux.

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
REPO_ROOT="$(cd "${SCRIPT_DIR}/.." && pwd)"

if [ "${1:-}" = "--ci" ]; then
  shift
  exec python3 -B "${SCRIPT_DIR}/local_ci.py" "$@"
fi

RUST_ONLY=0
DESK_ONLY=0
FAST_MODE=0

PASS_COUNT=0
SKIP_COUNT=0
FAIL_COUNT=0

usage() {
  printf '%s\n' \
    "Usage: verify-workspace.sh [OPTIONS]" \
    "" \
    "Run Sahasra local workspace quality gates across detected components." \
    "" \
    "Options:" \
    "  --ci           Run the strict local merge checks on a clean commit. Use --ci --help for evidence options." \
    "  --rust-only    Run only Rust workspace checks (fmt, clippy, test, optional cargo-deny)." \
    "  --desk-only    Run only apps/sahasra-desk frontend checks." \
    "  --fast         Run faster checks (Rust: fmt + check; Desk: typecheck; skips cargo-deny)." \
    "  -h, --help     Show this help message and exit." \
    "" \
    "Components auto-detected from repo root:" \
    "  - Rust workspace (Cargo.toml)" \
    "  - Control Deck frontend (apps/sahasra-desk)" \
    "  - TypeScript SDK (sdk/typescript, optional)" \
    "  - Benchmarks (benchmarks/, optional)"
}

die_usage() {
  printf 'error: %s\n' "$*" >&2
  printf 'Run with --help for usage.\n' >&2
  exit 2
}

record_pass() {
  PASS_COUNT=$((PASS_COUNT + 1))
  printf '[PASS] %s\n' "$1"
}

record_skip() {
  SKIP_COUNT=$((SKIP_COUNT + 1))
  printf '[SKIP] %s (%s)\n' "$1" "$2"
}

record_fail() {
  FAIL_COUNT=$((FAIL_COUNT + 1))
  printf '[FAIL] %s (%s)\n' "$1" "$2"
}

run_gate() {
  local label="$1"
  local workdir="$2"
  shift 2

  printf '\n==> %s\n' "${label}"
  if ( cd "${workdir}" && "$@" ); then
    record_pass "${label}"
  else
    local status=$?
    record_fail "${label}" "exit code ${status}"
  fi
}

detect_js_runner() {
  if command -v bun >/dev/null 2>&1; then
    printf '%s\n' "bun"
  elif command -v npm >/dev/null 2>&1; then
    printf '%s\n' "npm"
  else
    printf '%s\n' ""
  fi
}

package_has_script() {
  local pkg_json="$1"
  local script_name="$2"

  if command -v python3 >/dev/null 2>&1; then
    python3 -c '
import json, sys
try:
    with open(sys.argv[1], "r", encoding="utf-8") as fh:
        data = json.load(fh)
    scripts = data.get("scripts") or {}
    sys.exit(0 if sys.argv[2] in scripts else 1)
except Exception:
    sys.exit(1)
' "${pkg_json}" "${script_name}"
  else
    grep -Eq "\"${script_name}\"[[:space:]]*:" "${pkg_json}"
  fi
}

verify_rust() {
  if [ ! -f "${REPO_ROOT}/Cargo.toml" ]; then
    record_skip "rust" "Cargo.toml not found"
    return 0
  fi

  if ! command -v cargo >/dev/null 2>&1; then
    if [ "${RUST_ONLY}" -eq 1 ]; then
      record_fail "rust" "cargo not found in PATH"
    else
      record_skip "rust" "cargo not found in PATH"
    fi
    return 0
  fi

  run_gate "rust:fmt" "${REPO_ROOT}" cargo fmt --all -- --check

  if [ "${FAST_MODE}" -eq 1 ]; then
    run_gate "rust:check" "${REPO_ROOT}" cargo check --workspace --all-targets
    record_skip "rust:clippy" "skipped in --fast mode"
    record_skip "rust:test" "skipped in --fast mode"
    record_skip "rust:deny" "skipped in --fast mode"
    return 0
  fi

  run_gate "rust:clippy" "${REPO_ROOT}" cargo clippy --workspace --all-targets -- -D warnings
  run_gate "rust:test" "${REPO_ROOT}" cargo test --workspace

  if [ ! -f "${REPO_ROOT}/deny.toml" ]; then
    record_skip "rust:deny" "deny.toml not found"
  elif command -v cargo-deny >/dev/null 2>&1 || cargo deny --version >/dev/null 2>&1; then
    run_gate "rust:deny" "${REPO_ROOT}" cargo deny check advisories licenses bans sources
  else
    record_skip "rust:deny" "cargo-deny not installed; install with 'cargo install cargo-deny'"
  fi
}

verify_desk() {
  local desk_dir="${REPO_ROOT}/apps/sahasra-desk"
  local runner

  if [ ! -d "${desk_dir}" ] || [ ! -f "${desk_dir}/package.json" ]; then
    record_skip "desk" "apps/sahasra-desk/package.json not present"
    return 0
  fi

  runner="$(detect_js_runner)"
  if [ -z "${runner}" ]; then
    if [ "${DESK_ONLY}" -eq 1 ]; then
      record_fail "desk" "neither bun nor npm found in PATH"
    else
      record_skip "desk" "neither bun nor npm found in PATH"
    fi
    return 0
  fi

  if [ ! -d "${desk_dir}/node_modules" ]; then
    record_skip "desk" "node_modules missing; run 'cd apps/sahasra-desk && ${runner} install'"
    return 0
  fi

  if [ "${FAST_MODE}" -eq 1 ]; then
    if package_has_script "${desk_dir}/package.json" "typecheck"; then
      run_gate "desk:typecheck (${runner})" "${desk_dir}" "${runner}" run typecheck
    else
      record_skip "desk:typecheck" "no 'typecheck' script in apps/sahasra-desk/package.json"
    fi
  else
    if package_has_script "${desk_dir}/package.json" "build"; then
      run_gate "desk:build (${runner})" "${desk_dir}" "${runner}" run build
    elif package_has_script "${desk_dir}/package.json" "typecheck"; then
      run_gate "desk:typecheck (${runner})" "${desk_dir}" "${runner}" run typecheck
    else
      record_skip "desk:build" "no 'build' or 'typecheck' script in apps/sahasra-desk/package.json"
    fi
  fi
}

verify_sdk_typescript() {
  local sdk_dir="${REPO_ROOT}/sdk/typescript"
  local runner ran_any=0

  if [ ! -d "${sdk_dir}" ] || [ ! -f "${sdk_dir}/package.json" ]; then
    record_skip "sdk/typescript" "sdk/typescript/package.json not present"
    return 0
  fi

  runner="$(detect_js_runner)"
  if [ -z "${runner}" ]; then
    record_skip "sdk/typescript" "neither bun nor npm found in PATH"
    return 0
  fi

  if [ ! -d "${sdk_dir}/node_modules" ]; then
    record_skip "sdk/typescript" "node_modules missing; run 'cd sdk/typescript && ${runner} install'"
    return 0
  fi

  if package_has_script "${sdk_dir}/package.json" "typecheck"; then
    run_gate "sdk/typescript:typecheck (${runner})" "${sdk_dir}" "${runner}" run typecheck
    ran_any=1
  fi

  if [ "${FAST_MODE}" -eq 0 ]; then
    if package_has_script "${sdk_dir}/package.json" "test"; then
      run_gate "sdk/typescript:test (${runner})" "${sdk_dir}" "${runner}" run test
      ran_any=1
    elif [ "${ran_any}" -eq 0 ] && package_has_script "${sdk_dir}/package.json" "build"; then
      run_gate "sdk/typescript:build (${runner})" "${sdk_dir}" "${runner}" run build
      ran_any=1
    fi
  fi

  if [ "${ran_any}" -eq 0 ]; then
    record_skip "sdk/typescript" "no typecheck/test/build script found in sdk/typescript/package.json"
  fi
}

verify_benchmarks() {
  local bench_dir="${REPO_ROOT}/benchmarks"
  local runner ran_any=0
  local sh_files=() py_files=()

  if [ ! -d "${bench_dir}" ]; then
    record_skip "benchmarks" "benchmarks/ directory not present"
    return 0
  fi

  if [ -f "${bench_dir}/Cargo.toml" ]; then
    if command -v cargo >/dev/null 2>&1; then
      run_gate "benchmarks:cargo-check" "${bench_dir}" cargo check --manifest-path "${bench_dir}/Cargo.toml"
      ran_any=1
    else
      record_skip "benchmarks:cargo-check" "cargo not found in PATH"
      ran_any=1
    fi
  fi

  if [ -f "${bench_dir}/package.json" ]; then
    runner="$(detect_js_runner)"
    if [ -z "${runner}" ]; then
      record_skip "benchmarks:js" "neither bun nor npm found in PATH"
      ran_any=1
    elif [ ! -d "${bench_dir}/node_modules" ]; then
      record_skip "benchmarks:js" "node_modules missing; run 'cd benchmarks && ${runner} install'"
      ran_any=1
    elif package_has_script "${bench_dir}/package.json" "typecheck"; then
      run_gate "benchmarks:typecheck (${runner})" "${bench_dir}" "${runner}" run typecheck
      ran_any=1
    elif package_has_script "${bench_dir}/package.json" "check"; then
      run_gate "benchmarks:check (${runner})" "${bench_dir}" "${runner}" run check
      ran_any=1
    fi
  fi

  while IFS= read -r f; do
    if [ -n "${f}" ]; then
      sh_files[${#sh_files[@]}]="${f}"
    fi
  done < <(find "${bench_dir}" -maxdepth 3 -type f -name '*.sh' 2>/dev/null)

  if [ "${#sh_files[@]}" -gt 0 ]; then
    run_gate "benchmarks:shell-syntax" "${bench_dir}" bash -n "${sh_files[@]}"
    ran_any=1
  fi

  while IFS= read -r f; do
    if [ -n "${f}" ]; then
      py_files[${#py_files[@]}]="${f}"
    fi
  done < <(find "${bench_dir}" -maxdepth 3 -type f -name '*.py' 2>/dev/null)

  if [ "${#py_files[@]}" -gt 0 ]; then
    if command -v python3 >/dev/null 2>&1; then
      run_gate "benchmarks:python-syntax" "${bench_dir}" python3 -m py_compile "${py_files[@]}"
      ran_any=1
    else
      record_skip "benchmarks:python-syntax" "python3 not found in PATH"
      ran_any=1
    fi
  fi

  if [ "${ran_any}" -eq 0 ]; then
    record_skip "benchmarks" "no recognized validation target in benchmarks/"
  fi
}

parse_args() {
  while [ "$#" -gt 0 ]; do
    case "$1" in
      --rust-only)
        RUST_ONLY=1
        shift
        ;;
      --desk-only)
        DESK_ONLY=1
        shift
        ;;
      --fast)
        FAST_MODE=1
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

  if [ "${RUST_ONLY}" -eq 1 ] && [ "${DESK_ONLY}" -eq 1 ]; then
    die_usage "cannot combine --rust-only and --desk-only"
  fi
}

main() {
  parse_args "$@"

  printf 'Sahasra Workspace Verification\n'
  printf '  Repo root: %s\n' "${REPO_ROOT}"
  printf '  Mode:      %s\n' "$([ "${FAST_MODE}" -eq 1 ] && printf 'fast' || printf 'full')"

  if [ "${DESK_ONLY}" -eq 0 ]; then
    verify_rust
  fi

  if [ "${RUST_ONLY}" -eq 0 ]; then
    verify_desk
  fi

  if [ "${RUST_ONLY}" -eq 0 ] && [ "${DESK_ONLY}" -eq 0 ]; then
    verify_sdk_typescript
    verify_benchmarks
  fi

  printf '\n============================================================\n'
  printf 'Workspace Verification Summary\n'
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
