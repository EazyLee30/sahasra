#!/usr/bin/env bash
set -euo pipefail

# Zero-cost local macOS/Linux release & OTA manifest builder for Sahasra.
# Builds `sahasra` + `sahasrad` (and optionally Sahasra Desk on macOS) locally
# at $0 GitHub Actions cost, optionally merges multi-platform Linux/Windows
# release archives (--extra-artifact), computes SHA256SUMS.txt, signs the
# canonical OTA payload `sahasra-ota-v1:{version}:{sha256_hex}` via Ed25519,
# generates ota-manifest.json matching sahasrad's OtaManifest schema, and
# optionally uploads all assets to GitHub Releases.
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
PREBUILT_BIN_DIR=""
SKIP_DESK=0
DRY_RUN=0
UPLOAD_TAG=""
SIGN_KEY_FILE=""
RELEASE_NOTES=""
STAGE_TMP=""
EXTRA_ARTIFACTS=()
EXTRA_ARTIFACT_COUNT=0

usage() {
  printf '%s\n' \
    "Usage: local-release.sh [OPTIONS]" \
    "" \
    "Build local release binaries, tar.gz archive, SHA256SUMS.txt, and ota-manifest.json" \
    "at zero GitHub Actions billing cost." \
    "" \
    "Options:" \
    "  --version <VER>                    Release version (defaults to Cargo.toml [workspace.package].version)." \
    "                                     Both '1.3.0' and 'v1.3.0' normalize to version '1.3.0' / tag 'v1.3.0'." \
    "  --out-dir <DIR>                    Output directory for release assets (default: dist/local-release/<tag>)." \
    "  --skip-desk                        Skip building Sahasra Desk Tauri bundle (CLI & daemon only)." \
    "  --dry-run                          Print full build, manifest, and upload plan with zero filesystem mutations." \
    "  --upload <TAG>                     Upload generated release assets to GitHub Release <TAG> via" \
    "                                     'gh release upload <TAG> ... --clobber'." \
    "  --sign-key-file <PATH>             Optional Ed25519 private key PEM file used to sign the canonical" \
    "                                     OTA payload 'sahasra-ota-v1:{version}:{sha256_hex}' (no trailing newline)" \
    "                                     and populate signature_b64 in ota-manifest.json." \
    "  --extra-artifact <TRIPLE>:<PATH>   Repeatable extra platform archive to merge into SHA256SUMS.txt," \
    "                                     ota-manifest.json (artifacts[TRIPLE]), and --upload" \
    "                                     (e.g. x86_64-unknown-linux-gnu:/tmp/sahasra-v1.3.0-linux-x86_64.tar.gz)." \
    "  --prebuilt-bin-dir <DIR>           Optional directory containing pre-built 'sahasra' and 'sahasrad'" \
    "                                     executables (skips cargo build)." \
    "  --channel <CHAN>                   OTA release channel (stable, beta, nightly; auto-detected by default)." \
    "  --target <TRIPLE>                  Override Rust target triple (e.g. aarch64-apple-darwin, x86_64-apple-darwin)." \
    "  --repo <owner/repo>                GitHub repository slug for artifact URLs (default: ${DEFAULT_REPO})." \
    "  --release-notes <TEXT>             Optional release notes string embedded in ota-manifest.json." \
    "  -h, --help                         Show this help message and exit." \
    "" \
    "Examples:" \
    "  ./scripts/local-release.sh --dry-run --version 1.3.0 --skip-desk" \
    "  ./scripts/local-release.sh --version 1.3.0 --out-dir dist/v1.3.0 --skip-desk" \
    "  ./scripts/local-release.sh --version 1.3.0 --sign-key-file ~/.sahasra/ota-ed25519.pem \\" \
    "    --extra-artifact x86_64-unknown-linux-gnu:dist/local-release/v1.3.0/sahasra-v1.3.0-linux-x86_64.tar.gz \\" \
    "    --extra-artifact aarch64-unknown-linux-gnu:dist/local-release/v1.3.0/sahasra-v1.3.0-linux-aarch64.tar.gz \\" \
    "    --upload v1.3.0"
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
  local digest=""
  if command -v shasum >/dev/null 2>&1; then
    digest="$(shasum -a 256 "${file_path}" | awk '{print $1}')"
  elif command -v sha256sum >/dev/null 2>&1; then
    digest="$(sha256sum "${file_path}" | awk '{print $1}')"
  else
    digest="$(python3 -c '
import hashlib, sys
h = hashlib.sha256()
with open(sys.argv[1], "rb") as fh:
    for chunk in iter(lambda: fh.read(65536), b""):
        h.update(chunk)
print(h.hexdigest())
' "${file_path}")"
  fi
  printf '%s' "${digest}" | tr '[:upper:]' '[:lower:]'
}

sign_ota_payload() {
  local version="$1"
  local sha256="$2"
  local key_file="$3"
  local tmp_dir="$4"
  local slug="$5"

  local sha_lower=""
  sha_lower="$(printf '%s' "${sha256}" | tr '[:upper:]' '[:lower:]')"
  local msg_file="${tmp_dir}/ota-payload-${slug}.msg"
  local sig_raw="${tmp_dir}/ota-payload-${slug}.sig"

  # Canonical UTF-8 message verified by crates/sahasrad/src/ota.rs:
  # sahasra-ota-v1:{version}:{sha256_hex} (lowercase 64-hex, NO trailing newline).
  printf 'sahasra-ota-v1:%s:%s' "${version}" "${sha_lower}" > "${msg_file}"
  openssl pkeyutl -sign -inkey "${key_file}" -rawin -in "${msg_file}" -out "${sig_raw}"

  local sig_b64=""
  sig_b64="$(base64 < "${sig_raw}" | tr -d '\r\n')"
  [ -n "${sig_b64}" ] || die "Ed25519 signature generation produced empty output for ${slug}"
  printf '%s' "${sig_b64}"
}

validate_extra_artifact_spec() {
  local spec="$1"
  case "${spec}" in
    *:*) ;;
    *) die_usage "--extra-artifact must be formatted as <target_triple>:<archive_path>, got: ${spec}" ;;
  esac
  local triple="${spec%%:*}"
  local path="${spec#*:}"
  [ -n "${triple}" ] || die_usage "--extra-artifact target triple must not be empty: ${spec}"
  [ -n "${path}" ] || die_usage "--extra-artifact archive path must not be empty: ${spec}"
  case "${triple}" in
    *[!A-Za-z0-9._-]*)
      die_usage "--extra-artifact target triple contains invalid characters: ${triple}"
      ;;
  esac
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
      --extra-artifact)
        [ "$#" -ge 2 ] || die_usage "--extra-artifact requires <target_triple>:<archive_path>"
        validate_extra_artifact_spec "$2"
        EXTRA_ARTIFACTS[${EXTRA_ARTIFACT_COUNT}]="$2"
        EXTRA_ARTIFACT_COUNT=$((EXTRA_ARTIFACT_COUNT + 1))
        shift 2
        ;;
      --extra-artifact=*)
        local extra_val="${1#*=}"
        validate_extra_artifact_spec "${extra_val}"
        EXTRA_ARTIFACTS[${EXTRA_ARTIFACT_COUNT}]="${extra_val}"
        EXTRA_ARTIFACT_COUNT=$((EXTRA_ARTIFACT_COUNT + 1))
        shift
        ;;
      --prebuilt-bin-dir)
        [ "$#" -ge 2 ] || die_usage "--prebuilt-bin-dir requires a directory path"
        PREBUILT_BIN_DIR="$2"
        shift 2
        ;;
      --prebuilt-bin-dir=*)
        PREBUILT_BIN_DIR="${1#*=}"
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

  local build_desk=0
  if [ "${SKIP_DESK}" -eq 0 ] && [ "${is_macos_target}" -eq 1 ]; then
    build_desk=1
  fi

  # Validate uniqueness of triples & basenames across primary and --extra-artifact entries.
  local seen_triples="|${target_triple}|"
  local seen_names="|${archive_name}|"
  if [ "${build_desk}" -eq 1 ]; then
    seen_names="${seen_names}${desk_dmg_name}|"
  fi
  if [ "${EXTRA_ARTIFACT_COUNT}" -gt 0 ]; then
    local spec extra_triple extra_src extra_base
    for spec in "${EXTRA_ARTIFACTS[@]}"; do
      extra_triple="${spec%%:*}"
      extra_src="${spec#*:}"
      extra_base="$(basename "${extra_src}")"
      case "${seen_triples}" in
        *"|${extra_triple}|"*)
          die "duplicate target triple in --extra-artifact: ${extra_triple}"
          ;;
      esac
      case "${seen_names}" in
        *"|${extra_base}|"*)
          die "duplicate archive filename in --extra-artifact: ${extra_base}"
          ;;
      esac
      seen_triples="${seen_triples}${extra_triple}|"
      seen_names="${seen_names}${extra_base}|"
    done
  fi

  local cargo_cmd="cargo build --release --locked --bin sahasra --bin sahasrad"
  local bin_dir="${REPO_ROOT}/target/release"
  if [ -n "${PREBUILT_BIN_DIR}" ]; then
    cargo_cmd="(prebuilt binaries from ${PREBUILT_BIN_DIR})"
    bin_dir="${PREBUILT_BIN_DIR}"
  elif [ -n "${TARGET_OVERRIDE}" ]; then
    cargo_cmd="cargo build --release --locked --target ${target_triple} --bin sahasra --bin sahasrad"
    bin_dir="${REPO_ROOT}/target/${target_triple}/release"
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
    if [ "${EXTRA_ARTIFACT_COUNT}" -gt 0 ]; then
      printf '  Extra artifacts: %d\n' "${EXTRA_ARTIFACT_COUNT}"
      local spec extra_triple extra_src extra_base
      for spec in "${EXTRA_ARTIFACTS[@]}"; do
        extra_triple="${spec%%:*}"
        extra_src="${spec#*:}"
        extra_base="$(basename "${extra_src}")"
        printf '    - %s -> %s/%s (from %s)\n' "${extra_triple}" "${out_dir}" "${extra_base}" "${extra_src}"
      done
    fi
    printf '  Checksums:      %s\n' "${checksums_path}"
    printf '  OTA manifest:   %s\n' "${manifest_path}"
    if [ -n "${SIGN_KEY_FILE}" ]; then
      printf '  Ed25519 sign:   enabled (key: %s, canonical payload: sahasra-ota-v1:%s:<sha256>)\n' "${SIGN_KEY_FILE}" "${version}"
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
    if [ "${EXTRA_ARTIFACT_COUNT}" -gt 0 ]; then
      local spec extra_triple extra_src extra_base
      for spec in "${EXTRA_ARTIFACTS[@]}"; do
        extra_triple="${spec%%:*}"
        extra_src="${spec#*:}"
        extra_base="$(basename "${extra_src}")"
        printf '  3b. Merge extra artifact [%s]: cp %s %s/%s (if not already in out-dir)\n' \
          "${extra_triple}" "${extra_src}" "${out_dir}" "${extra_base}"
      done
    fi
    printf '  4. Compute SHA-256 for all release artifacts -> %s\n' "${checksums_path}"
    if [ -n "${SIGN_KEY_FILE}" ]; then
      printf "  5. printf 'sahasra-ota-v1:%s:<sha256>' -> openssl pkeyutl -sign -inkey %s -rawin | base64\n" \
        "${version}" "${SIGN_KEY_FILE}"
    fi
    printf '  6. Write multi-platform OtaManifest JSON -> %s\n' "${manifest_path}"
    if [ -n "${UPLOAD_TAG}" ]; then
      local upload_preview="${archive_path}"
      if [ "${build_desk}" -eq 1 ]; then
        upload_preview="${upload_preview} ${desk_dmg_path}"
      fi
      if [ "${EXTRA_ARTIFACT_COUNT}" -gt 0 ]; then
        local spec extra_src extra_base
        for spec in "${EXTRA_ARTIFACTS[@]}"; do
          extra_src="${spec#*:}"
          extra_base="$(basename "${extra_src}")"
          upload_preview="${upload_preview} ${out_dir}/${extra_base}"
        done
      fi
      upload_preview="${upload_preview} ${checksums_path} ${manifest_path}"
      printf '  7. gh release upload %s %s --clobber\n' "${UPLOAD_TAG}" "${upload_preview}"
    fi

    printf '\nOtaManifest JSON preview:\n'
    local preview_args=()
    local preview_arg_count=0
    if [ "${EXTRA_ARTIFACT_COUNT}" -gt 0 ]; then
      local spec extra_triple extra_src extra_base extra_url
      for spec in "${EXTRA_ARTIFACTS[@]}"; do
        extra_triple="${spec%%:*}"
        extra_src="${spec#*:}"
        extra_base="$(basename "${extra_src}")"
        extra_url="https://github.com/${REPO}/releases/download/${tag}/${extra_base}"
        preview_args[${preview_arg_count}]="${extra_triple}=${extra_url}"
        preview_arg_count=$((preview_arg_count + 1))
      done
    fi

    if [ "${preview_arg_count}" -gt 0 ]; then
      python3 -c '
import json, sys
version, channel, published_at, notes, target, url, has_key = sys.argv[1:8]
extras = sys.argv[8:]
sig_placeholder = "<ed25519-signature-b64>" if has_key == "1" else None
artifacts = {
    target: {
        "url": url,
        "sha256": "<computed-at-build-time>",
        "signature_b64": sig_placeholder,
    }
}
for item in extras:
    triple, extra_url = item.split("=", 1)
    artifacts[triple] = {
        "url": extra_url,
        "sha256": "<computed-at-build-time>",
        "signature_b64": sig_placeholder,
    }
manifest = {
    "version": version,
    "channel": channel,
    "published_at": published_at,
    "release_notes": notes,
    "artifacts": artifacts,
}
print(json.dumps(manifest, indent=2))
' "${version}" "${channel}" "${published_at}" "${release_notes}" "${target_triple}" "${download_url}" "$([ -n "${SIGN_KEY_FILE}" ] && printf '1' || printf '0')" "${preview_args[@]}"
    else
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
    fi
    return 0
  fi

  if [ -z "${PREBUILT_BIN_DIR}" ]; then
    command -v cargo >/dev/null 2>&1 || die "cargo is required to build release binaries"
  fi
  command -v python3 >/dev/null 2>&1 || die "python3 is required to generate ota-manifest.json"
  if [ -n "${SIGN_KEY_FILE}" ]; then
    [ -f "${SIGN_KEY_FILE}" ] || die "signing key file not found: ${SIGN_KEY_FILE}"
    command -v openssl >/dev/null 2>&1 || die "openssl is required when --sign-key-file is set"
  fi
  if [ -n "${UPLOAD_TAG}" ]; then
    command -v gh >/dev/null 2>&1 || die "GitHub CLI (gh) is required when --upload is set"
  fi
  if [ "${EXTRA_ARTIFACT_COUNT}" -gt 0 ]; then
    local spec extra_src
    for spec in "${EXTRA_ARTIFACTS[@]}"; do
      extra_src="${spec#*:}"
      [ -f "${extra_src}" ] || die "extra artifact file not found: ${extra_src}"
    done
  fi

  mkdir -p "${out_dir}"
  STAGE_TMP="$(mktemp -d "${TMPDIR:-/tmp}/sahasra-local-release.XXXXXX")"

  if [ -n "${PREBUILT_BIN_DIR}" ]; then
    printf '==> [1/5] Using pre-built release binaries from %s (%s)...\n' "${PREBUILT_BIN_DIR}" "${target_triple}"
  else
    printf '==> [1/5] Building release binaries (%s)...\n' "${target_triple}"
    if [ -n "${TARGET_OVERRIDE}" ]; then
      (cd "${REPO_ROOT}" && cargo build --release --locked --target "${target_triple}" --bin sahasra --bin sahasrad)
    else
      (cd "${REPO_ROOT}" && cargo build --release --locked --bin sahasra --bin sahasrad)
    fi
  fi

  [ -x "${bin_dir}/sahasra" ] || die "built binary not found: ${bin_dir}/sahasra"
  [ -x "${bin_dir}/sahasrad" ] || die "built binary not found: ${bin_dir}/sahasrad"

  printf '==> [2/5] Packaging %s...\n' "${archive_name}"
  local pkg_stage="${STAGE_TMP}/sahasra-${tag}-${platform_label}"
  mkdir -p "${pkg_stage}"
  install -m 0755 "${bin_dir}/sahasra" "${pkg_stage}/sahasra"
  install -m 0755 "${bin_dir}/sahasrad" "${pkg_stage}/sahasrad"
  cp "${REPO_ROOT}/LICENSE" "${pkg_stage}/LICENSE"
  if tar --version 2>/dev/null | grep -qi 'GNU tar'; then
    tar --numeric-owner --owner=0 --group=0 -C "${pkg_stage}" -czf "${archive_path}" sahasra sahasrad LICENSE
  else
    COPYFILE_DISABLE=1 tar --uid 0 --gid 0 --uname root --gname root -C "${pkg_stage}" -czf "${archive_path}" sahasra sahasrad LICENSE
  fi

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

  printf '==> [4/5] Computing SHA256SUMS.txt, canonical Ed25519 signatures & ota-manifest.json...\n'
  local archive_sha256=""
  archive_sha256="$(compute_sha256 "${archive_path}")"
  [ -n "${archive_sha256}" ] || die "failed to compute SHA-256 for ${archive_path}"

  : > "${checksums_path}"
  printf '%s  %s\n' "${archive_sha256}" "${archive_name}" >> "${checksums_path}"

  local upload_files=()
  local upload_file_count=0
  upload_files[${upload_file_count}]="${archive_path}"
  upload_file_count=$((upload_file_count + 1))

  if [ "${produced_desk_dmg}" -eq 1 ]; then
    local dmg_sha256=""
    dmg_sha256="$(compute_sha256 "${desk_dmg_path}")"
    printf '%s  %s\n' "${dmg_sha256}" "${desk_dmg_name}" >> "${checksums_path}"
    upload_files[${upload_file_count}]="${desk_dmg_path}"
    upload_file_count=$((upload_file_count + 1))
  fi

  local signature_b64=""
  if [ -n "${SIGN_KEY_FILE}" ]; then
    signature_b64="$(sign_ota_payload "${version}" "${archive_sha256}" "${SIGN_KEY_FILE}" "${STAGE_TMP}" "${target_triple}")"
  fi

  local artifacts_tsv="${STAGE_TMP}/artifacts.tsv"
  : > "${artifacts_tsv}"
  printf '%s\t%s\t%s\t%s\n' "${target_triple}" "${download_url}" "${archive_sha256}" "${signature_b64}" >> "${artifacts_tsv}"

  if [ "${EXTRA_ARTIFACT_COUNT}" -gt 0 ]; then
    local spec extra_triple extra_src extra_name extra_dst extra_sha256 extra_url extra_sig_b64
    for spec in "${EXTRA_ARTIFACTS[@]}"; do
      extra_triple="${spec%%:*}"
      extra_src="${spec#*:}"
      extra_name="$(basename "${extra_src}")"
      extra_dst="${out_dir}/${extra_name}"

      if [ ! -e "${extra_dst}" ] || ! [ "${extra_src}" -ef "${extra_dst}" ]; then
        cp "${extra_src}" "${extra_dst}"
      fi

      extra_sha256="$(compute_sha256 "${extra_dst}")"
      [ -n "${extra_sha256}" ] || die "failed to compute SHA-256 for ${extra_dst}"
      printf '%s  %s\n' "${extra_sha256}" "${extra_name}" >> "${checksums_path}"

      extra_url="https://github.com/${REPO}/releases/download/${tag}/${extra_name}"
      extra_sig_b64=""
      if [ -n "${SIGN_KEY_FILE}" ]; then
        extra_sig_b64="$(sign_ota_payload "${version}" "${extra_sha256}" "${SIGN_KEY_FILE}" "${STAGE_TMP}" "${extra_triple}")"
      fi

      printf '%s\t%s\t%s\t%s\n' "${extra_triple}" "${extra_url}" "${extra_sha256}" "${extra_sig_b64}" >> "${artifacts_tsv}"
      upload_files[${upload_file_count}]="${extra_dst}"
      upload_file_count=$((upload_file_count + 1))
    done
  fi

  python3 -c '
import json, sys

out_path, version, channel, published_at, notes, tsv_path = sys.argv[1:7]
artifacts = {}
with open(tsv_path, "r", encoding="utf-8") as fh:
    for raw_line in fh:
        line = raw_line.rstrip("\r\n")
        if not line:
            continue
        parts = line.split("\t")
        while len(parts) < 4:
            parts.append("")
        triple, url, sha256, sig_b64 = parts[0], parts[1], parts[2], parts[3]
        artifacts[triple] = {
            "url": url,
            "sha256": sha256,
            "signature_b64": sig_b64 if sig_b64 else None,
        }

manifest = {
    "version": version,
    "channel": channel,
    "published_at": published_at,
    "release_notes": notes,
    "artifacts": artifacts,
}
with open(out_path, "w", encoding="utf-8") as fh:
    json.dump(manifest, fh, indent=2)
    fh.write("\n")
' "${manifest_path}" "${version}" "${channel}" "${published_at}" "${release_notes}" "${artifacts_tsv}"

  python3 -m json.tool "${manifest_path}" >/dev/null

  upload_files[${upload_file_count}]="${checksums_path}"
  upload_file_count=$((upload_file_count + 1))
  upload_files[${upload_file_count}]="${manifest_path}"
  upload_file_count=$((upload_file_count + 1))

  if [ -n "${UPLOAD_TAG}" ]; then
    printf '==> [5/5] Uploading %d local release asset(s) to GitHub Release %s...\n' "${upload_file_count}" "${UPLOAD_TAG}"
    gh release upload "${UPLOAD_TAG}" "${upload_files[@]}" --clobber
  else
    printf '==> [5/5] Upload skipped (pass --upload %s to publish assets via gh CLI).\n' "${tag}"
  fi

  printf '\n============================================================\n'
  printf 'Sahasra Local Release Summary (Zero Actions Cost)\n'
  printf '============================================================\n'
  printf '  Version:         %s (%s)\n' "${version}" "${tag}"
  printf '  Primary target:  %s (%s)\n' "${target_triple}" "${platform_label}"
  printf '  Archive:         %s\n' "${archive_path}"
  printf '  SHA-256:         %s\n' "${archive_sha256}"
  if [ "${produced_desk_dmg}" -eq 1 ]; then
    printf '  Desk DMG:        %s\n' "${desk_dmg_path}"
  fi
  if [ "${EXTRA_ARTIFACT_COUNT}" -gt 0 ]; then
    printf '  Extra artifacts: %d merged into SHA256SUMS.txt & ota-manifest.json\n' "${EXTRA_ARTIFACT_COUNT}"
  fi
  printf '  Checksums:       %s\n' "${checksums_path}"
  printf '  OTA Manifest:    %s\n' "${manifest_path}"
  if [ -n "${signature_b64}" ]; then
    printf '  Signature:       Ed25519 canonical sahasra-ota-v1 attached (%d base64 chars)\n' "${#signature_b64}"
  else
    printf '  Signature:       unsigned (pass --sign-key-file <pem> for Ed25519)\n'
  fi
  printf '============================================================\n'
}

main "$@"
