#!/usr/bin/env bash
set -euo pipefail

# Zero-cost local macOS/Linux release & OTA manifest builder for Sahasra.
# Builds `sahasra` + `sahasrad` (and optionally Sahasra Desk on macOS) locally
# at $0 GitHub Actions cost, computes SHA256SUMS.txt, generates ota-manifest.json
# matching sahasrad's OtaManifest schema, and optionally uploads to GitHub Releases.
#
# Compatible with Bash 3.2+ on macOS and Linux.

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
REPO_ROOT="$(cd "${SCRIPT_DIR}/.." && pwd)"

DEFAULT_REPO="EazyLee30/sahasra"

REPO="${SAHASRA_REPO:-${DEFAULT_REPO}}"
RAW_VERSION=""
OUT_DIR=""
CHANNEL=""
TARGET_OVERRIDE=""
SKIP_DESK=0
DRY_RUN=0
UPLOAD_TAG=""
SIGN_KEY_FILE=""
RELEASE_NOTES=""
STAGE_TMP=""

usage() {
  printf '%s\n' \
    "Usage: local-release.sh [OPTIONS]" \
    "" \
    "Build local release binaries, tar.gz archive, SHA256SUMS.txt, and ota-manifest.json" \
    "at zero GitHub Actions billing cost." \
    "" \
    "Options:" \
    "  --version <VER>         Release version (defaults to Cargo.toml [workspace.package].version)." \
    "                          Both '1.0.2' and 'v1.0.2' normalize to version '1.0.2' / tag 'v1.0.2'." \
    "  --out-dir <DIR>         Output directory for release assets (default: dist/local-release/<tag>)." \
    "  --skip-desk             Skip building Sahasra Desk Tauri bundle (CLI & daemon only)." \
    "  --dry-run               Print full build, manifest, and upload plan with zero filesystem mutations." \
    "  --upload <TAG>          Upload generated release assets to GitHub Release <TAG> via" \
    "                          'gh release upload <TAG> ... --clobber'." \
    "  --sign-key-file <PATH>  Optional Ed25519 private key PEM file used to sign the archive" \
    "                          and populate signature_b64 in ota-manifest.json." \
    "  --channel <CHAN>        OTA release channel (stable, beta, nightly; auto-detected by default)." \
    "  --target <TRIPLE>       Override Rust target triple (e.g. aarch64-apple-darwin, x86_64-apple-darwin)." \
    "  --repo <owner/repo>     GitHub repository slug for artifact URLs (default: ${DEFAULT_REPO})." \
    "  --release-notes <TEXT>  Optional release notes string embedded in ota-manifest.json." \
    "  -h, --help              Show this help message and exit." \
    "" \
    "Examples:" \
    "  ./scripts/local-release.sh --dry-run --version 1.0.2 --skip-desk" \
    "  ./scripts/local-release.sh --version 1.0.2 --out-dir dist/v1.0.2 --skip-desk" \
    "  ./scripts/local-release.sh --version 1.0.2 --sign-key-file ~/.sahasra/ota-ed25519.pem --upload v1.0.2"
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

cleanup() {
  if [ -n "${STAGE_TMP}" ] && [ -d "${STAGE_TMP}" ]; then
    rm -rf "${STAGE_TMP}"
  fi
}

trap cleanup EXIT INT TERM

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

detect_host_triple() {
  local uname_s uname_m
  uname_s="$(uname -s)"
  uname_m="$(uname -m)"

  case "${uname_s}" in
    Darwin)
      case "${uname_m}" in
        arm64|aarch64) printf 'aarch64-apple-darwin' ;;
        x86_64|amd64)  printf 'x86_64-apple-darwin' ;;
        *) die "unsupported macOS architecture: ${uname_m}" ;;
      esac
      ;;
    Linux)
      case "${uname_m}" in
        x86_64|amd64)  printf 'x86_64-unknown-linux-gnu' ;;
        aarch64|arm64) printf 'aarch64-unknown-linux-gnu' ;;
        *) die "unsupported Linux architecture: ${uname_m}" ;;
      esac
      ;;
    *)
      die "unsupported host OS for local-release.sh: ${uname_s}"
      ;;
  esac
}

triple_to_platform_label() {
  case "$1" in
    aarch64-apple-darwin)      printf 'darwin-arm64' ;;
    x86_64-apple-darwin)       printf 'darwin-x86_64' ;;
    x86_64-unknown-linux-gnu)  printf 'linux-x86_64' ;;
    aarch64-unknown-linux-gnu) printf 'linux-aarch64' ;;
    *) die "unsupported target triple: $1 (expected aarch64-apple-darwin, x86_64-apple-darwin, x86_64-unknown-linux-gnu, or aarch64-unknown-linux-gnu)" ;;
  esac
}

compute_sha256() {
  local file_path="$1"
  if command -v shasum >/dev/null 2>&1; then
    shasum -a 256 "${file_path}" | awk '{print $1}'
  elif command -v sha256sum >/dev/null 2>&1; then
    sha256sum "${file_path}" | awk '{print $1}'
  else
    python3 -c '
import hashlib, sys
h = hashlib.sha256()
with open(sys.argv[1], "rb") as fh:
    for chunk in iter(lambda: fh.read(65536), b""):
        h.update(chunk)
print(h.hexdigest())
' "${file_path}"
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
      --out-dir)
        [ "$#" -ge 2 ] || die_usage "--out-dir requires a value"
        OUT_DIR="$2"
        shift 2
        ;;
      --out-dir=*)
        OUT_DIR="${1#*=}"
        shift
        ;;
      --skip-desk)
        SKIP_DESK=1
        shift
        ;;
      --dry-run)
        DRY_RUN=1
        shift
        ;;
      --upload)
        [ "$#" -ge 2 ] || die_usage "--upload requires a release tag"
        UPLOAD_TAG="$2"
        shift 2
        ;;
      --upload=*)
        UPLOAD_TAG="${1#*=}"
        shift
        ;;
      --sign-key-file)
        [ "$#" -ge 2 ] || die_usage "--sign-key-file requires a file path"
        SIGN_KEY_FILE="$2"
        shift 2
        ;;
      --sign-key-file=*)
        SIGN_KEY_FILE="${1#*=}"
        shift
        ;;
      --channel)
        [ "$#" -ge 2 ] || die_usage "--channel requires a value"
        CHANNEL="$2"
        shift 2
        ;;
      --channel=*)
        CHANNEL="${1#*=}"
        shift
        ;;
      --target)
        [ "$#" -ge 2 ] || die_usage "--target requires a Rust target triple"
        TARGET_OVERRIDE="$2"
        shift 2
        ;;
      --target=*)
        TARGET_OVERRIDE="${1#*=}"
        shift
        ;;
      --repo)
        [ "$#" -ge 2 ] || die_usage "--repo requires owner/repo"
        REPO="$2"
        shift 2
        ;;
      --repo=*)
        REPO="${1#*=}"
        shift
        ;;
      --release-notes)
        [ "$#" -ge 2 ] || die_usage "--release-notes requires text"
        RELEASE_NOTES="$2"
        shift 2
        ;;
      --release-notes=*)
        RELEASE_NOTES="${1#*=}"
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

main() {
  parse_args "$@"

  local version=""
  if [ -n "${RAW_VERSION}" ]; then
    version="${RAW_VERSION#v}"
    version="${version#V}"
  else
    version="$(read_workspace_version)"
  fi
  [ -n "${version}" ] || die "resolved release version is empty"

  local tag="v${version}"

  local host_triple=""
  host_triple="$(detect_host_triple)"
  local target_triple="${TARGET_OVERRIDE:-${host_triple}}"
  local platform_label=""
  platform_label="$(triple_to_platform_label "${target_triple}")"

  local is_macos_target=0
  case "${target_triple}" in
    *-apple-darwin) is_macos_target=1 ;;
  esac

  local channel="${CHANNEL}"
  if [ -z "${channel}" ]; then
    case "${version}" in
      *-*) channel="beta" ;;
      *)   channel="stable" ;;
    esac
  fi

  local out_dir="${OUT_DIR:-${REPO_ROOT}/dist/local-release/${tag}}"
  local archive_name="sahasra-${tag}-${platform_label}.tar.gz"
  local archive_path="${out_dir}/${archive_name}"
  local desk_dmg_name="sahasra-desk-${tag}-${platform_label}.dmg"
  local desk_dmg_path="${out_dir}/${desk_dmg_name}"
  local checksums_path="${out_dir}/SHA256SUMS.txt"
  local manifest_path="${out_dir}/ota-manifest.json"
  local download_url="https://github.com/${REPO}/releases/download/${tag}/${archive_name}"
  local release_notes="${RELEASE_NOTES:-Sahasra ${tag} local zero-cost release build (${platform_label})}"
  local published_at=""
  published_at="$(date -u '+%Y-%m-%dT%H:%M:%SZ')"

  local cargo_cmd="cargo build --release --locked --bin sahasra --bin sahasrad"
  local bin_dir="${REPO_ROOT}/target/release"
  if [ -n "${TARGET_OVERRIDE}" ]; then
    cargo_cmd="cargo build --release --locked --target ${target_triple} --bin sahasra --bin sahasrad"
    bin_dir="${REPO_ROOT}/target/${target_triple}/release"
  fi

  local build_desk=0
  if [ "${SKIP_DESK}" -eq 0 ] && [ "${is_macos_target}" -eq 1 ]; then
    build_desk=1
  fi

  if [ "${DRY_RUN}" -eq 1 ]; then
    printf 'Sahasra Local Release Plan (--dry-run: zero mutations)\n'
    printf '============================================================\n'
    printf '  Version:        %s (tag: %s)\n' "${version}" "${tag}"
    printf '  Channel:        %s\n' "${channel}"
    printf '  Target triple:  %s (%s)\n' "${target_triple}" "${platform_label}"
    printf '  Output dir:     %s\n' "${out_dir}"
    printf '  CLI archive:    %s\n' "${archive_path}"
    if [ "${build_desk}" -eq 1 ]; then
      printf '  Desk DMG:       %s\n' "${desk_dmg_path}"
    else
      printf '  Desk bundle:    skipped'
      if [ "${SKIP_DESK}" -eq 1 ]; then
        printf ' (--skip-desk)\n'
      else
        printf ' (non-macOS target %s)\n' "${target_triple}"
      fi
    fi
    printf '  Checksums:      %s\n' "${checksums_path}"
    printf '  OTA manifest:   %s\n' "${manifest_path}"
    if [ -n "${SIGN_KEY_FILE}" ]; then
      printf '  Ed25519 sign:   enabled (key: %s)\n' "${SIGN_KEY_FILE}"
    else
      printf '  Ed25519 sign:   disabled (signature_b64=null)\n'
    fi
    if [ -n "${UPLOAD_TAG}" ]; then
      printf '  GitHub upload:  enabled (tag: %s via gh release upload --clobber)\n' "${UPLOAD_TAG}"
    else
      printf '  GitHub upload:  disabled\n'
    fi
    printf '\nPlanned commands:\n'
    printf '  1. %s\n' "${cargo_cmd}"
    printf '  2. tar -C <stage> -czf %s sahasra sahasrad LICENSE\n' "${archive_path}"
    if [ "${build_desk}" -eq 1 ]; then
      printf '  3. (cd apps/sahasra-desk && bun run tauri build --target %s --bundles app,dmg)\n' "${target_triple}"
    fi
    printf '  4. Compute SHA-256 -> %s\n' "${checksums_path}"
    if [ -n "${SIGN_KEY_FILE}" ]; then
      printf '  5. openssl pkeyutl -sign -inkey %s -rawin -in %s | base64\n' "${SIGN_KEY_FILE}" "${archive_path}"
    fi
    printf '  6. Write OtaManifest JSON -> %s\n' "${manifest_path}"
    if [ -n "${UPLOAD_TAG}" ]; then
      printf '  7. gh release upload %s %s %s %s --clobber\n' "${UPLOAD_TAG}" "${archive_path}" "${checksums_path}" "${manifest_path}"
    fi
    printf '\nOtaManifest JSON preview:\n'
    python3 -c '
import json, sys
version, channel, published_at, notes, target, url, has_key = sys.argv[1:8]
manifest = {
    "version": version,
    "channel": channel,
    "published_at": published_at,
    "release_notes": notes,
    "artifacts": {
        target: {
            "url": url,
            "sha256": "<computed-at-build-time>",
            "signature_b64": "<ed25519-signature-b64>" if has_key == "1" else None,
        }
    },
}
print(json.dumps(manifest, indent=2))
' "${version}" "${channel}" "${published_at}" "${release_notes}" "${target_triple}" "${download_url}" "$([ -n "${SIGN_KEY_FILE}" ] && printf '1' || printf '0')"
    return 0
  fi

  command -v cargo >/dev/null 2>&1 || die "cargo is required to build release binaries"
  command -v python3 >/dev/null 2>&1 || die "python3 is required to generate ota-manifest.json"
  if [ -n "${SIGN_KEY_FILE}" ]; then
    [ -f "${SIGN_KEY_FILE}" ] || die "signing key file not found: ${SIGN_KEY_FILE}"
    command -v openssl >/dev/null 2>&1 || die "openssl is required when --sign-key-file is set"
  fi
  if [ -n "${UPLOAD_TAG}" ]; then
    command -v gh >/dev/null 2>&1 || die "GitHub CLI (gh) is required when --upload is set"
  fi

  mkdir -p "${out_dir}"
  STAGE_TMP="$(mktemp -d "${TMPDIR:-/tmp}/sahasra-local-release.XXXXXX")"

  printf '==> [1/5] Building release binaries (%s)...\n' "${target_triple}"
  if [ -n "${TARGET_OVERRIDE}" ]; then
    (cd "${REPO_ROOT}" && cargo build --release --locked --target "${target_triple}" --bin sahasra --bin sahasrad)
  else
    (cd "${REPO_ROOT}" && cargo build --release --locked --bin sahasra --bin sahasrad)
  fi

  [ -x "${bin_dir}/sahasra" ] || die "built binary not found: ${bin_dir}/sahasra"
  [ -x "${bin_dir}/sahasrad" ] || die "built binary not found: ${bin_dir}/sahasrad"

  printf '==> [2/5] Packaging %s...\n' "${archive_name}"
  local pkg_stage="${STAGE_TMP}/sahasra-${tag}-${platform_label}"
  mkdir -p "${pkg_stage}"
  install -m 0755 "${bin_dir}/sahasra" "${pkg_stage}/sahasra"
  install -m 0755 "${bin_dir}/sahasrad" "${pkg_stage}/sahasrad"
  cp "${REPO_ROOT}/LICENSE" "${pkg_stage}/LICENSE"
  tar -C "${pkg_stage}" -czf "${archive_path}" sahasra sahasrad LICENSE

  local produced_desk_dmg=0
  if [ "${build_desk}" -eq 1 ]; then
    printf '==> [3/5] Building Sahasra Desk macOS bundle (%s)...\n' "${target_triple}"
    command -v bun >/dev/null 2>&1 || die "bun is required to build Sahasra Desk (or pass --skip-desk)"
    (cd "${REPO_ROOT}/apps/sahasra-desk" && bun install --frozen-lockfile || bun install)
    (cd "${REPO_ROOT}/apps/sahasra-desk" && bun run tauri build --target "${target_triple}" --bundles app,dmg)
    local dmg_dir="${REPO_ROOT}/apps/sahasra-desk/src-tauri/target/${target_triple}/release/bundle/dmg"
    local src_dmg=""
    src_dmg="$(find "${dmg_dir}" -maxdepth 1 -type f -name '*.dmg' | head -n 1 || true)"
    [ -n "${src_dmg}" ] && [ -f "${src_dmg}" ] || die "no .dmg artifact found in ${dmg_dir}"
    cp "${src_dmg}" "${desk_dmg_path}"
    produced_desk_dmg=1
  else
    printf '==> [3/5] Skipping Sahasra Desk bundle.\n'
  fi

  printf '==> [4/5] Computing SHA256SUMS.txt & generating ota-manifest.json...\n'
  local archive_sha256=""
  archive_sha256="$(compute_sha256 "${archive_path}")"
  [ -n "${archive_sha256}" ] || die "failed to compute SHA-256 for ${archive_path}"

  : > "${checksums_path}"
  printf '%s  %s\n' "${archive_sha256}" "${archive_name}" >> "${checksums_path}"
  if [ "${produced_desk_dmg}" -eq 1 ]; then
    local dmg_sha256=""
    dmg_sha256="$(compute_sha256 "${desk_dmg_path}")"
    printf '%s  %s\n' "${dmg_sha256}" "${desk_dmg_name}" >> "${checksums_path}"
  fi

  local signature_b64=""
  if [ -n "${SIGN_KEY_FILE}" ]; then
    local sig_raw="${STAGE_TMP}/archive.sig"
    openssl pkeyutl -sign -inkey "${SIGN_KEY_FILE}" -rawin -in "${archive_path}" -out "${sig_raw}"
    signature_b64="$(base64 < "${sig_raw}" | tr -d '\r\n')"
    [ -n "${signature_b64}" ] || die "Ed25519 signature generation produced empty output"
  fi

  python3 -c '
import json, sys
out_path, version, channel, published_at, notes, target, url, sha256, sig_b64 = sys.argv[1:10]
manifest = {
    "version": version,
    "channel": channel,
    "published_at": published_at,
    "release_notes": notes,
    "artifacts": {
        target: {
            "url": url,
            "sha256": sha256,
            "signature_b64": sig_b64 if sig_b64 else None,
        }
    },
}
with open(out_path, "w", encoding="utf-8") as fh:
    json.dump(manifest, fh, indent=2)
    fh.write("\n")
' "${manifest_path}" "${version}" "${channel}" "${published_at}" "${release_notes}" "${target_triple}" "${download_url}" "${archive_sha256}" "${signature_b64}"

  python3 -m json.tool "${manifest_path}" >/dev/null

  if [ -n "${UPLOAD_TAG}" ]; then
    printf '==> [5/5] Uploading local release assets to GitHub Release %s...\n' "${UPLOAD_TAG}"
    if [ "${produced_desk_dmg}" -eq 1 ]; then
      gh release upload "${UPLOAD_TAG}" \
        "${archive_path}" \
        "${desk_dmg_path}" \
        "${checksums_path}" \
        "${manifest_path}" \
        --clobber
    else
      gh release upload "${UPLOAD_TAG}" \
        "${archive_path}" \
        "${checksums_path}" \
        "${manifest_path}" \
        --clobber
    fi
  else
    printf '==> [5/5] Upload skipped (pass --upload %s to publish assets via gh CLI).\n' "${tag}"
  fi

  printf '\n============================================================\n'
  printf 'Sahasra Local Release Summary (Zero Actions Cost)\n'
  printf '============================================================\n'
  printf '  Version:      %s (%s)\n' "${version}" "${tag}"
  printf '  Target:       %s (%s)\n' "${target_triple}" "${platform_label}"
  printf '  Archive:      %s\n' "${archive_path}"
  printf '  SHA-256:      %s\n' "${archive_sha256}"
  if [ "${produced_desk_dmg}" -eq 1 ]; then
    printf '  Desk DMG:     %s\n' "${desk_dmg_path}"
  fi
  printf '  Checksums:    %s\n' "${checksums_path}"
  printf '  OTA Manifest: %s\n' "${manifest_path}"
  if [ -n "${signature_b64}" ]; then
    printf '  Signature:    Ed25519 attached (%d base64 chars)\n' "${#signature_b64}"
  else
    printf '  Signature:    unsigned (pass --sign-key-file <pem> for Ed25519)\n'
  fi
  printf '============================================================\n'
}

main "$@"
