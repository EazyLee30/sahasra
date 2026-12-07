#!/usr/bin/env bash
set -euo pipefail

# Zero-cost local Docker Linux release builder for Sahasra.
# Compiles release `sahasra` + `sahasrad` binaries for linux/amd64 and/or
# linux/arm64 inside official `rust:1.94-bookworm` containers using persistent
# Cargo cache volumes (`sahasra-cargo-registry`, `sahasra-cargo-target-<arch>`),
# producing tar.gz archives ready to merge into `scripts/local-release.sh --extra-artifact`.
#
# Compatible with Bash 3.2+ on macOS and Linux.

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
REPO_ROOT="$(cd "${SCRIPT_DIR}/.." && pwd)"

DOCKER_IMAGE="rust:1.94-bookworm"
REGISTRY_VOLUME="sahasra-cargo-registry"

RAW_VERSION=""
ARCH_MODE="both"
OUT_DIR=""
DRY_RUN=0

usage() {
  printf '%s\n' \
    "Usage: build-linux-docker.sh [OPTIONS]" \
    "" \
    "Build Linux release archives (x86_64 and/or aarch64) locally via Docker" \
    "using official ${DOCKER_IMAGE} at zero GitHub Actions billing cost." \
    "" \
    "Options:" \
    "  --version <VER>              Release version (defaults to Cargo.toml [workspace.package].version)." \
    "                               Both '1.3.0' and 'v1.3.0' normalize to version '1.3.0' / tag 'v1.3.0'." \
    "  --arch <amd64|arm64|both>    Target Linux architecture(s) to build (default: both)." \
    "  --out-dir <DIR>              Output directory for Linux tar.gz archives" \
    "                               (default: dist/local-release/v<VER>)." \
    "  --dry-run                    Print full Docker commands and plan with zero filesystem mutations." \
    "  -h, --help                   Show this help message and exit." \
    "" \
    "Examples:" \
    "  ./scripts/build-linux-docker.sh --dry-run --version 1.3.0" \
    "  ./scripts/build-linux-docker.sh --version 1.3.0 --arch arm64" \
    "  ./scripts/build-linux-docker.sh --version 1.3.0 --arch both --out-dir dist/local-release/v1.3.0"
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

read_workspace_version() {
  python3 -c '
import re
import sys

with open(sys.argv[1], "r", encoding="utf-8") as fh:
    text = fh.read()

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
            print(m.group(1).strip())
            raise SystemExit(0)
raise SystemExit("could not find [workspace.package].version in Cargo.toml")
' "${REPO_ROOT}/Cargo.toml"
}

check_docker_daemon() {
  if ! command -v docker >/dev/null 2>&1; then
    die "docker CLI not found in PATH. Install Docker Desktop (or OrbStack / Colima) and retry."
  fi
  if ! docker info >/dev/null 2>&1; then
    die "Docker daemon is not running or unreachable. Start Docker Desktop (or OrbStack / Colima), wait for the engine to report Ready, and retry."
  fi
}

parse_args() {
  while [ "$#" -gt 0 ]; do
    case "$1" in
      --version)
        [ "$#" -ge 2 ] || die_usage "--version requires a value"
        RAW_VERSION="$2"
        shift 2
        ;;
      --version=*)
        RAW_VERSION="${1#*=}"
        shift
        ;;
      --arch)
        [ "$#" -ge 2 ] || die_usage "--arch requires amd64, arm64, or both"
        ARCH_MODE="$2"
        shift 2
        ;;
      --arch=*)
        ARCH_MODE="${1#*=}"
        shift
        ;;
      --out-dir)
        [ "$#" -ge 2 ] || die_usage "--out-dir requires a directory path"
        OUT_DIR="$2"
        shift 2
        ;;
      --out-dir=*)
        OUT_DIR="${1#*=}"
        shift
        ;;
      --dry-run)
        DRY_RUN=1
        shift
        ;;
      -h|--help)
        usage
        exit 0
        ;;
      *)
        die_usage "unknown argument: $1"
        ;;
    esac
  done
}

build_one_arch() {
  local arch="$1"
  local tag="$2"
  local abs_out_dir="$3"

  local docker_platform=""
  local rust_triple=""
  local platform_label=""
  case "${arch}" in
    amd64)
      docker_platform="linux/amd64"
      rust_triple="x86_64-unknown-linux-gnu"
      platform_label="linux-x86_64"
      ;;
    arm64)
      docker_platform="linux/arm64"
      rust_triple="aarch64-unknown-linux-gnu"
      platform_label="linux-aarch64"
      ;;
    *)
      die "internal error: unsupported arch '${arch}'"
      ;;
  esac

  local target_volume="sahasra-cargo-target-${arch}"
  local archive_name="sahasra-${tag}-${platform_label}.tar.gz"
  local archive_host_path="${abs_out_dir}/${archive_name}"
  local container_cmd=""
  container_cmd="set -euo pipefail; cd /work; cargo build --release --locked --bin sahasra --bin sahasrad; stage=\"\$(mktemp -d)\"; rc=0; (install -m 0755 /cargo-target/release/sahasra \"\${stage}/sahasra\" && install -m 0755 /cargo-target/release/sahasrad \"\${stage}/sahasrad\" && cp /work/LICENSE \"\${stage}/LICENSE\" && tar --numeric-owner --owner=0 --group=0 -C \"\${stage}\" -czf \"/out/${archive_name}\" sahasra sahasrad LICENSE) || rc=\$?; rm -rf \"\${stage}\"; exit \${rc}"

  if [ "${DRY_RUN}" -eq 1 ]; then
    printf '  [%s -> %s]\n' "${docker_platform}" "${rust_triple}"
    printf '    Archive: %s\n' "${archive_host_path}"
    printf '    Command:\n'
    printf '      docker run --rm --platform %s \\\n' "${docker_platform}"
    printf '        -v "%s:/work:ro" \\\n' "${REPO_ROOT}"
    printf '        -v "%s:/out" \\\n' "${abs_out_dir}"
    printf '        -v "%s:/usr/local/cargo/registry" \\\n' "${REGISTRY_VOLUME}"
    printf '        -v "%s:/cargo-target" \\\n' "${target_volume}"
    printf '        -e CARGO_TARGET_DIR=/cargo-target \\\n'
    printf '        -e CARGO_TERM_COLOR=always \\\n'
    printf '        %s \\\n' "${DOCKER_IMAGE}"
    printf '        bash -c '\''%s'\''\n\n' "${container_cmd}"
    return 0
  fi

  printf '==> Building %s (%s) inside %s...\n' "${archive_name}" "${docker_platform}" "${DOCKER_IMAGE}"
  docker run --rm \
    --platform "${docker_platform}" \
    -v "${REPO_ROOT}:/work:ro" \
    -v "${abs_out_dir}:/out" \
    -v "${REGISTRY_VOLUME}:/usr/local/cargo/registry" \
    -v "${target_volume}:/cargo-target" \
    -e CARGO_TARGET_DIR=/cargo-target \
    -e CARGO_TERM_COLOR=always \
    "${DOCKER_IMAGE}" \
    bash -c "${container_cmd}"

  [ -f "${archive_host_path}" ] || die "expected Linux archive was not created: ${archive_host_path}"
  printf '==> Built: %s\n' "${archive_host_path}"
}

main() {
  parse_args "$@"

  case "${ARCH_MODE}" in
    amd64|arm64|both) ;;
    *) die_usage "invalid --arch '${ARCH_MODE}' (expected amd64, arm64, or both)" ;;
  esac

  local version=""
  if [ -n "${RAW_VERSION}" ]; then
    version="${RAW_VERSION#v}"
    version="${version#V}"
  else
    version="$(read_workspace_version)"
  fi
  [ -n "${version}" ] || die "resolved release version is empty"

  local tag="v${version}"
  local out_dir="${OUT_DIR:-dist/local-release/${tag}}"
  local abs_out_dir=""
  case "${out_dir}" in
    /*) abs_out_dir="${out_dir}" ;;
    *)  abs_out_dir="${REPO_ROOT}/${out_dir}" ;;
  esac

  local arches=()
  local arch_count=0
  if [ "${ARCH_MODE}" = "amd64" ] || [ "${ARCH_MODE}" = "both" ]; then
    arches[${arch_count}]="amd64"
    arch_count=$((arch_count + 1))
  fi
  if [ "${ARCH_MODE}" = "arm64" ] || [ "${ARCH_MODE}" = "both" ]; then
    arches[${arch_count}]="arm64"
    arch_count=$((arch_count + 1))
  fi

  if [ "${DRY_RUN}" -eq 1 ]; then
    printf 'Sahasra Docker Linux Release Plan (--dry-run: zero mutations)\n'
    printf '============================================================\n'
    printf '  Version:          %s (tag: %s)\n' "${version}" "${tag}"
    printf '  Architectures:    %s\n' "${ARCH_MODE}"
    printf '  Docker image:     %s\n' "${DOCKER_IMAGE}"
    printf '  Registry volume:  %s\n' "${REGISTRY_VOLUME}"
    printf '  Output dir:       %s\n' "${abs_out_dir}"
    printf '\nPlanned Docker build commands:\n\n'
  else
    check_docker_daemon
    mkdir -p "${abs_out_dir}"
  fi

  local a
  for a in "${arches[@]}"; do
    build_one_arch "${a}" "${tag}" "${abs_out_dir}"
  done

  printf 'Next step — merge Linux archives & sign multi-platform OTA manifest:\n'
  printf '  ./scripts/local-release.sh --version %s --out-dir "%s"' "${version}" "${abs_out_dir}"
  for a in "${arches[@]}"; do
    if [ "${a}" = "amd64" ]; then
      printf ' \\\n    --extra-artifact "x86_64-unknown-linux-gnu:%s/sahasra-%s-linux-x86_64.tar.gz"' "${abs_out_dir}" "${tag}"
    else
      printf ' \\\n    --extra-artifact "aarch64-unknown-linux-gnu:%s/sahasra-%s-linux-aarch64.tar.gz"' "${abs_out_dir}" "${tag}"
    fi
  done
  printf ' \\\n    --sign-key-file ~/.sahasra/ota-ed25519.pem --upload %s\n' "${tag}"
}

main "$@"
