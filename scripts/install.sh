#!/usr/bin/env bash
set -euo pipefail

# Cross-platform installer for Sahasra (`sahasra` CLI and `sahasrad` daemon).
# Compatible with Bash 3.2+ on macOS and Linux.

DEFAULT_REPO="EazyLee30/sahasra"
DEFAULT_VERSION="0.1.0"

REPO="${SAHASRA_REPO:-${DEFAULT_REPO}}"
RAW_VERSION="${SAHASRA_VERSION:-${DEFAULT_VERSION}}"
PREFIX="${SAHASRA_PREFIX:-${HOME}/.local}"
RAW_OS="${SAHASRA_OS:-}"
RAW_ARCH="${SAHASRA_ARCH:-}"
DRY_RUN=0
VERIFY_CHECKSUM=1
WORK_DIR=""

usage() {
  printf '%s\n' \
    "Usage: install.sh [OPTIONS]" \
    "" \
    "Install Sahasra binaries (sahasra and sahasrad) from GitHub Releases." \
    "" \
    "Options:" \
    "  --version <VER>         Release version to install (default: ${DEFAULT_VERSION}, or 'latest')." \
    "                          Both '0.1.0' and 'v0.1.0' normalize to tag 'v0.1.0'." \
    "  --prefix <DIR>          Installation prefix; binaries go into <DIR>/bin (default: \${HOME}/.local)." \
    "  --dry-run               Print the install plan without network calls or filesystem changes." \
    "  --verify-checksum       Verify SHA-256 checksum against SHA256SUMS (default: enabled)." \
    "  --no-verify-checksum    Skip SHA-256 checksum verification." \
    "  --os <darwin|linux>     Override OS detection (also via SAHASRA_OS)." \
    "  --arch <ARCH>           Override architecture detection: arm64, x86_64, aarch64 (also via SAHASRA_ARCH)." \
    "  --repo <owner/repo>     GitHub repository to download from (default: ${DEFAULT_REPO})." \
    "  -h, --help              Show this help message and exit." \
    "" \
    "Supported targets:" \
    "  darwin-arm64, darwin-x86_64, linux-x86_64, linux-aarch64" \
    "" \
    "Examples:" \
    "  ./scripts/install.sh --dry-run --version 0.1.0" \
    "  ./scripts/install.sh --version v0.1.0 --prefix /usr/local"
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

to_lower() {
  printf '%s' "$1" | tr '[:upper:]' '[:lower:]'
}

cleanup() {
  if [ -n "${WORK_DIR}" ] && [ -d "${WORK_DIR}" ]; then
    rm -rf "${WORK_DIR}"
  fi
}

require_cmd() {
  if ! command -v "$1" >/dev/null 2>&1; then
    die "required command not found in PATH: $1"
  fi
}

detect_and_normalize_target() {
  local os_input arch_input os_norm arch_norm

  if [ -n "${RAW_OS}" ]; then
    os_input="${RAW_OS}"
  else
    os_input="$(uname -s)"
  fi

  if [ -n "${RAW_ARCH}" ]; then
    arch_input="${RAW_ARCH}"
  else
    arch_input="$(uname -m)"
  fi

  os_norm="$(to_lower "${os_input}")"
  arch_norm="$(to_lower "${arch_input}")"

  case "${os_norm}" in
    darwin)
      case "${arch_norm}" in
        arm64|aarch64)
          TARGET="darwin-arm64"
          ;;
        x86_64|amd64)
          TARGET="darwin-x86_64"
          ;;
        *)
          die "unsupported architecture '${arch_input}' for OS '${os_input}' (supported: darwin-arm64, darwin-x86_64, linux-x86_64, linux-aarch64)"
          ;;
      esac
      ;;
    linux)
      case "${arch_norm}" in
        x86_64|amd64)
          TARGET="linux-x86_64"
          ;;
        aarch64|arm64)
          TARGET="linux-aarch64"
          ;;
        *)
          die "unsupported architecture '${arch_input}' for OS '${os_input}' (supported: darwin-arm64, darwin-x86_64, linux-x86_64, linux-aarch64)"
          ;;
      esac
      ;;
    *)
      die "unsupported operating system '${os_input}' (supported: darwin-arm64, darwin-x86_64, linux-x86_64, linux-aarch64)"
      ;;
  esac
}

validate_repo() {
  case "${REPO}" in
    */*)
      local owner name
      owner="${REPO%%/*}"
      name="${REPO#*/}"
      if [ -z "${owner}" ] || [ -z "${name}" ] || [ "${name#*/}" != "${name}" ]; then
        die_usage "invalid --repo '${REPO}': expected '<owner>/<repo>'"
      fi
      ;;
    *)
      die_usage "invalid --repo '${REPO}': expected '<owner>/<repo>'"
      ;;
  esac
}

normalize_prefix() {
  if [ -z "${PREFIX}" ]; then
    die_usage "--prefix cannot be empty"
  fi
  while [ "${PREFIX}" != "/" ] && [ "${PREFIX%/}" != "${PREFIX}" ]; do
    PREFIX="${PREFIX%/}"
  done
  if [ "${PREFIX}" = "/" ]; then
    BIN_DIR="/bin"
  else
    BIN_DIR="${PREFIX}/bin"
  fi
}

normalize_version() {
  local raw="$1"
  local lower stripped

  if [ -z "${raw}" ]; then
    die_usage "--version cannot be empty"
  fi

  lower="$(to_lower "${raw}")"
  if [ "${lower}" = "latest" ]; then
    IS_LATEST=1
    VERSION="latest"
    TAG="latest"
    ARCHIVE_NAME="sahasra-latest-${TARGET}.tar.gz"
    ARCHIVE_URL="https://github.com/${REPO}/releases/latest/download/${ARCHIVE_NAME}"
    CHECKSUM_URL="https://github.com/${REPO}/releases/latest/download/SHA256SUMS"
    return 0
  fi

  IS_LATEST=0
  stripped="${raw#v}"
  stripped="${stripped#V}"
  if [ -z "${stripped}" ]; then
    die_usage "invalid --version '${raw}'"
  fi
  case "${stripped}" in
    */*|*" "*|*..*)
      die_usage "invalid --version '${raw}'"
      ;;
  esac

  VERSION="${stripped}"
  TAG="v${stripped}"
  ARCHIVE_NAME="sahasra-${TAG}-${TARGET}.tar.gz"
  ARCHIVE_URL="https://github.com/${REPO}/releases/download/${TAG}/${ARCHIVE_NAME}"
  CHECKSUM_URL="https://github.com/${REPO}/releases/download/${TAG}/SHA256SUMS"
}

resolve_latest_tag() {
  local effective_url resolved_tag
  effective_url="$(curl -fsSLI -o /dev/null -w '%{url_effective}' "https://github.com/${REPO}/releases/latest")" \
    || die "failed to resolve latest release for ${REPO}"
  resolved_tag="${effective_url##*/}"
  if [ -z "${resolved_tag}" ] || [ "${resolved_tag}" = "latest" ] || [ "${resolved_tag}" = "releases" ]; then
    die "could not determine latest release tag from ${effective_url}"
  fi
  normalize_version "${resolved_tag}"
}

compute_sha256() {
  local file_path="$1"
  if command -v sha256sum >/dev/null 2>&1; then
    sha256sum "${file_path}" | awk '{print $1}'
  elif command -v shasum >/dev/null 2>&1; then
    shasum -a 256 "${file_path}" | awk '{print $1}'
  else
    die "neither sha256sum nor shasum found; install one or pass --no-verify-checksum"
  fi
}

verify_archive_checksum() {
  local archive_path="$1"
  local sums_path="$2"
  local expected_name="$3"
  local expected_hash="" actual_hash="" line hash candidate

  while IFS= read -r line || [ -n "${line}" ]; do
    # Skip blank lines and comments.
    case "${line}" in
      ""|\#*) continue ;;
    esac
    hash="$(printf '%s\n' "${line}" | awk '{print $1}')"
    candidate="$(printf '%s\n' "${line}" | awk '{print $2}')"
    # Strip optional binary indicator '*' or leading './' from filename.
    candidate="${candidate#\*}"
    candidate="${candidate#./}"
    if [ "${candidate}" = "${expected_name}" ]; then
      expected_hash="$(to_lower "${hash}")"
      break
    fi
  done < "${sums_path}"

  if [ -z "${expected_hash}" ]; then
    die "checksum entry for '${expected_name}' not found in SHA256SUMS"
  fi

  case "${expected_hash}" in
    *[!0-9a-f]*)
      die "malformed SHA-256 entry for '${expected_name}' in SHA256SUMS"
      ;;
  esac
  if [ "${#expected_hash}" -ne 64 ]; then
    die "invalid SHA-256 length for '${expected_name}' in SHA256SUMS"
  fi

  actual_hash="$(to_lower "$(compute_sha256 "${archive_path}")")"
  if [ "${actual_hash}" != "${expected_hash}" ]; then
    die "SHA-256 mismatch for ${expected_name}: expected ${expected_hash}, got ${actual_hash}"
  fi
}

find_extracted_binary() {
  local extract_dir="$1"
  local bin_name="$2"
  local found=""

  if [ -f "${extract_dir}/${bin_name}" ]; then
    printf '%s\n' "${extract_dir}/${bin_name}"
    return 0
  fi

  found="$(find "${extract_dir}" -type f -name "${bin_name}" 2>/dev/null | head -n 1 || true)"
  if [ -n "${found}" ] && [ -f "${found}" ]; then
    printf '%s\n' "${found}"
    return 0
  fi

  return 1
}

print_plan() {
  local checksum_state version_display state_dir
  state_dir="${SAHASRA_HOME:-${HOME}/.sahasra}"

  if [ "${VERIFY_CHECKSUM}" -eq 1 ]; then
    checksum_state="enabled (SHA-256)"
  else
    checksum_state="disabled (--no-verify-checksum)"
  fi

  if [ "${IS_LATEST}" -eq 1 ]; then
    version_display="latest (resolved via GitHub Releases on live install)"
  else
    version_display="${VERSION} (tag: ${TAG})"
  fi

  printf '%s\n' \
    "Sahasra Installer (dry-run — no network calls or filesystem changes)" \
    "  Repository:    ${REPO}" \
    "  Target:        ${TARGET}" \
    "  Version:       ${version_display}" \
    "  Archive:       ${ARCHIVE_NAME}" \
    "  Archive URL:   ${ARCHIVE_URL}" \
    "  Checksum URL:  ${CHECKSUM_URL}" \
    "  Checksum:      ${checksum_state}" \
    "  Prefix:        ${PREFIX}" \
    "  Destinations:  ${BIN_DIR}/sahasra" \
    "                 ${BIN_DIR}/sahasrad" \
    "  State dir:     ${state_dir} (mode 0700; UDS socket mode 0600)"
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
      --prefix)
        [ "$#" -ge 2 ] || die_usage "--prefix requires a value"
        PREFIX="$2"
        shift 2
        ;;
      --prefix=*)
        PREFIX="${1#*=}"
        shift
        ;;
      --dry-run)
        DRY_RUN=1
        shift
        ;;
      --verify-checksum)
        VERIFY_CHECKSUM=1
        shift
        ;;
      --no-verify-checksum)
        VERIFY_CHECKSUM=0
        shift
        ;;
      --os)
        [ "$#" -ge 2 ] || die_usage "--os requires a value"
        RAW_OS="$2"
        shift 2
        ;;
      --os=*)
        RAW_OS="${1#*=}"
        shift
        ;;
      --arch)
        [ "$#" -ge 2 ] || die_usage "--arch requires a value"
        RAW_ARCH="$2"
        shift 2
        ;;
      --arch=*)
        RAW_ARCH="${1#*=}"
        shift
        ;;
      --repo)
        [ "$#" -ge 2 ] || die_usage "--repo requires a value"
        REPO="$2"
        shift 2
        ;;
      --repo=*)
        REPO="${1#*=}"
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
  validate_repo
  normalize_prefix
  detect_and_normalize_target
  normalize_version "${RAW_VERSION}"

  if [ "${DRY_RUN}" -eq 1 ]; then
    print_plan
    exit 0
  fi

  require_cmd curl
  require_cmd tar
  require_cmd install
  require_cmd mktemp

  if [ "${VERIFY_CHECKSUM}" -eq 1 ]; then
    if ! command -v sha256sum >/dev/null 2>&1 && ! command -v shasum >/dev/null 2>&1; then
      die "neither sha256sum nor shasum found; install one or pass --no-verify-checksum"
    fi
  fi

  if [ "${IS_LATEST}" -eq 1 ]; then
    resolve_latest_tag
  fi

  trap cleanup EXIT INT TERM
  WORK_DIR="$(mktemp -d "${TMPDIR:-/tmp}/sahasra-install.XXXXXX")"

  local archive_path sums_path extract_dir sahasra_src sahasrad_src state_dir
  archive_path="${WORK_DIR}/${ARCHIVE_NAME}"
  sums_path="${WORK_DIR}/SHA256SUMS"
  extract_dir="${WORK_DIR}/extract"
  state_dir="${SAHASRA_HOME:-${HOME}/.sahasra}"

  printf 'Downloading %s (%s)...\n' "${ARCHIVE_NAME}" "${TAG}"
  curl -fsSL "${ARCHIVE_URL}" -o "${archive_path}" \
    || die "failed to download ${ARCHIVE_URL}"

  if [ "${VERIFY_CHECKSUM}" -eq 1 ]; then
    printf 'Verifying SHA-256 checksum from %s...\n' "${CHECKSUM_URL}"
    curl -fsSL "${CHECKSUM_URL}" -o "${sums_path}" \
      || die "failed to download ${CHECKSUM_URL}"
    verify_archive_checksum "${archive_path}" "${sums_path}" "${ARCHIVE_NAME}"
    printf 'Checksum verified: %s\n' "${ARCHIVE_NAME}"
  else
    printf 'Warning: SHA-256 checksum verification disabled (--no-verify-checksum).\n' >&2
  fi

  mkdir -p "${extract_dir}"
  if tar --version 2>/dev/null | grep -qi 'GNU tar'; then
    tar --no-same-owner -xzf "${archive_path}" -C "${extract_dir}" \
      || die "failed to extract ${ARCHIVE_NAME}"
  else
    tar -xzf "${archive_path}" -C "${extract_dir}" \
      || die "failed to extract ${ARCHIVE_NAME}"
  fi

  sahasra_src="$(find_extracted_binary "${extract_dir}" "sahasra")" \
    || die "binary 'sahasra' not found in ${ARCHIVE_NAME}"
  sahasrad_src="$(find_extracted_binary "${extract_dir}" "sahasrad")" \
    || die "binary 'sahasrad' not found in ${ARCHIVE_NAME}"

  mkdir -p "${BIN_DIR}"
  install -m 0755 "${sahasra_src}" "${BIN_DIR}/sahasra"
  install -m 0755 "${sahasrad_src}" "${BIN_DIR}/sahasrad"

  mkdir -p "${state_dir}"
  chmod 0700 "${state_dir}"

  printf '\nInstalled Sahasra %s (%s):\n' "${TAG}" "${TARGET}"
  printf '  %s/sahasra\n' "${BIN_DIR}"
  printf '  %s/sahasrad\n' "${BIN_DIR}"
  printf '\nState directory hygiene:\n'
  printf '  Ensured %s with mode 0700 (sahasrad creates its UDS control socket with mode 0600).\n' "${state_dir}"

  case ":${PATH}:" in
    *":${BIN_DIR}:"*)
      printf '\nPATH check: %s is already in your PATH.\n' "${BIN_DIR}"
      ;;
    *)
      printf '\nAdd %s to your PATH (e.g. in ~/.zshrc or ~/.bashrc):\n' "${BIN_DIR}"
      printf '  export PATH="%s:$PATH"\n' "${BIN_DIR}"
      ;;
  esac
}

main "$@"
