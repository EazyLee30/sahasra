#!/usr/bin/env bash
set -euo pipefail

# macOS Hardened Runtime code signing, notarization, stapling, and verification
# helper for Sahasra Desk (.app / .dmg).
# Compatible with Bash 3.2+ on macOS and Linux (for --dry-run / --ad-hoc-verify).

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
REPO_ROOT="$(cd "${SCRIPT_DIR}/.." && pwd)"

DEFAULT_ENTITLEMENTS="${REPO_ROOT}/packaging/macos/entitlements.plist"
DEFAULT_APP_PATH="${REPO_ROOT}/apps/sahasra-desk/src-tauri/target/release/bundle/macos/Sahasra Desk.app"

APP_PATH=""
DMG_PATH=""
ENTITLEMENTS_PATH="${DEFAULT_ENTITLEMENTS}"
SIGNING_IDENTITY="${APPLE_SIGNING_IDENTITY:-}"
KEYCHAIN_PROFILE="${APPLE_NOTARY_PROFILE:-}"

APP_EXPLICIT=0
DMG_EXPLICIT=0
ENTITLEMENTS_EXPLICIT=0
DRY_RUN=0
AD_HOC_VERIFY=0

NOTARY_AUTH_MODE="none"
WORK_DIR=""

usage() {
  printf '%s\n' \
    "Usage: notarize-macos.sh [OPTIONS]" \
    "" \
    "Sign, notarize, staple, and verify Sahasra macOS artifacts (.app and/or .dmg)" \
    "using Apple Developer ID Hardened Runtime and xcrun notarytool." \
    "" \
    "Options:" \
    "  --app <PATH>                Path to the macOS .app bundle" \
    "                              (default when neither --app nor --dmg is given:" \
    "                              apps/sahasra-desk/src-tauri/target/release/bundle/macos/Sahasra Desk.app)." \
    "  --dmg <PATH>                Optional path to a .dmg disk image to sign, notarize, and staple." \
    "  --entitlements <PATH>       Path to Hardened Runtime entitlements plist" \
    "                              (default: packaging/macos/entitlements.plist)." \
    "  --identity <IDENTITY>       Developer ID Application signing identity" \
    "                              (also via APPLE_SIGNING_IDENTITY)." \
    "  --keychain-profile <NAME>   xcrun notarytool keychain profile name" \
    "                              (also via APPLE_NOTARY_PROFILE; for CI, set" \
    "                              APPLE_ID, APPLE_TEAM_ID, and APPLE_PASSWORD instead)." \
    "  --dry-run                   Validate arguments and entitlements plist and print exact" \
    "                              codesign/notarytool/stapler/spctl commands with zero" \
    "                              filesystem mutations (works on preview paths)." \
    "  --ad-hoc-verify             Verify an unsigned or ad-hoc signed .app bundle structure" \
    "                              (Contents/Info.plist, Contents/MacOS executable," \
    "                              Contents/Resources/icon.icns, and codesign --verify when available)." \
    "                              Combine with --dry-run to preview checks without mutations." \
    "  -h, --help                  Show this help message and exit." \
    "" \
    "Environment Variables:" \
    "  APPLE_SIGNING_IDENTITY      Default value for --identity." \
    "  APPLE_NOTARY_PROFILE        Default value for --keychain-profile." \
    "  APPLE_ID                    Apple Developer account email (CI notarization fallback)." \
    "  APPLE_TEAM_ID               Apple Developer 10-character Team ID (CI notarization fallback)." \
    "  APPLE_PASSWORD              App-specific password for notarytool (CI notarization fallback)." \
    "" \
    "Examples:" \
    "  ./scripts/notarize-macos.sh --dry-run --app \"/tmp/Sahasra Desk.app\" \\" \
    "    --identity \"Developer ID Application: Example\" --keychain-profile \"sahasra-notary\"" \
    "  ./scripts/notarize-macos.sh --ad-hoc-verify \\" \
    "    --app \"apps/sahasra-desk/src-tauri/target/release/bundle/macos/Sahasra Desk.app\"" \
    "  ./scripts/notarize-macos.sh --app \"Sahasra Desk.app\" --dmg \"Sahasra Desk.dmg\" \\" \
    "    --identity \"Developer ID Application: Example (TEAMID)\" --keychain-profile \"sahasra-notary\""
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
  if [ -n "${WORK_DIR}" ] && [ -d "${WORK_DIR}" ]; then
    rm -rf "${WORK_DIR}"
  fi
}

require_cmd() {
  if ! command -v "$1" >/dev/null 2>&1; then
    die "required command not found in PATH: $1"
  fi
}

quote_sh() {
  local val="$1"
  case "${val}" in
    ""|*[!A-Za-z0-9_@%+=:,./-]*)
      printf "'%s'" "$(printf '%s' "${val}" | sed "s/'/'\\\\''/g")"
      ;;
    *)
      printf '%s' "${val}"
      ;;
  esac
}

validate_entitlements_plist() {
  local plist_path="$1"
  local validated=0

  if [ ! -f "${plist_path}" ] || [ ! -s "${plist_path}" ]; then
    die "entitlements plist not found or empty: ${plist_path}"
  fi

  if command -v plutil >/dev/null 2>&1; then
    plutil -lint "${plist_path}" >/dev/null \
      || die "entitlements plist failed plutil -lint: ${plist_path}"
    validated=1
  fi

  if command -v python3 >/dev/null 2>&1; then
    python3 -B -c '
import plistlib
import sys
import xml.etree.ElementTree as ET

path = sys.argv[1]
tree = ET.parse(path)
root = tree.getroot()
if root.tag != "plist":
    raise SystemExit("root element is not <plist>")
with open(path, "rb") as fh:
    data = plistlib.load(fh)
if not isinstance(data, dict):
    raise SystemExit("top-level plist object is not a <dict>")
' "${plist_path}" || die "entitlements plist failed XML/plistlib validation: ${plist_path}"
    validated=1
  fi

  if [ "${validated}" -eq 0 ]; then
    die "cannot validate entitlements plist: neither plutil nor python3 is available"
  fi
}

resolve_notary_auth() {
  local has_id=0 has_team=0 has_pass=0

  if [ -n "${KEYCHAIN_PROFILE}" ]; then
    NOTARY_AUTH_MODE="keychain-profile"
    return 0
  fi

  [ -n "${APPLE_ID:-}" ] && has_id=1
  [ -n "${APPLE_TEAM_ID:-}" ] && has_team=1
  [ -n "${APPLE_PASSWORD:-}" ] && has_pass=1

  if [ "${has_id}" -eq 1 ] && [ "${has_team}" -eq 1 ] && [ "${has_pass}" -eq 1 ]; then
    NOTARY_AUTH_MODE="apple-id"
    return 0
  fi

  if [ "${has_id}" -eq 1 ] || [ "${has_team}" -eq 1 ] || [ "${has_pass}" -eq 1 ]; then
    die "incomplete CI notarization credentials: set all of APPLE_ID, APPLE_TEAM_ID, and APPLE_PASSWORD (or pass --keychain-profile)"
  fi

  NOTARY_AUTH_MODE="none"
}

format_notary_auth_preview() {
  if [ "${NOTARY_AUTH_MODE}" = "keychain-profile" ]; then
    printf '%s %s' "--keychain-profile" "$(quote_sh "${KEYCHAIN_PROFILE}")"
  elif [ "${NOTARY_AUTH_MODE}" = "apple-id" ]; then
    printf '%s %s %s %s %s' \
      "--apple-id" "$(quote_sh "${APPLE_ID}")" \
      "--team-id" "$(quote_sh "${APPLE_TEAM_ID}")" \
      "--password '<redacted:APPLE_PASSWORD>'"
  else
    printf '%s %s' "--keychain-profile" "'<APPLE_NOTARY_PROFILE>'"
  fi
}

describe_app_status() {
  local target="$1"
  if [ -d "${target}" ]; then
    printf '%s' "exists on disk (.app bundle directory)"
  elif [ -e "${target}" ]; then
    printf '%s' "exists on disk (WARNING: not a directory)"
  else
    printf '%s' "not present on disk (preview path)"
  fi
}

describe_dmg_status() {
  local target="$1"
  if [ -f "${target}" ]; then
    printf '%s' "exists on disk (.dmg file)"
  elif [ -e "${target}" ]; then
    printf '%s' "exists on disk (WARNING: not a regular file)"
  else
    printf '%s' "not present on disk (preview path)"
  fi
}

list_nested_macho_items() {
  local app_dir="$1"
  local contents_dir="${app_dir}/Contents"
  local candidate subdir

  [ -d "${contents_dir}" ] || return 0

  for subdir in "Frameworks" "PlugIns" "Helpers" "Library" "Resources" "MacOS"; do
    [ -d "${contents_dir}/${subdir}" ] || continue
    find "${contents_dir}/${subdir}" -type f 2>/dev/null | while IFS= read -r candidate; do
      case "${candidate}" in
        *.dylib|*.so|*.node)
          printf '%s\n' "${candidate}"
          continue
          ;;
      esac
      if [ -x "${candidate}" ] && command -v file >/dev/null 2>&1; then
        case "$(file -b "${candidate}" 2>/dev/null || true)" in
          *"Mach-O"*)
            printf '%s\n' "${candidate}"
            ;;
        esac
      fi
    done
  done
}

list_nested_bundles() {
  local app_dir="$1"
  local contents_dir="${app_dir}/Contents"

  [ -d "${contents_dir}" ] || return 0

  find "${contents_dir}" -mindepth 2 -type d \( \
    -name "*.app" -o \
    -name "*.framework" -o \
    -name "*.xpc" -o \
    -name "*.appex" \
  \) 2>/dev/null | awk '{ print gsub(/\//, "/") "\t" $0 }' | sort -rn | cut -f2-
}

sign_app_bundle() {
  local app_dir="$1"
  local macho_list="${WORK_DIR}/nested-macho.txt"
  local bundle_list="${WORK_DIR}/nested-bundles.txt"
  local item

  list_nested_macho_items "${app_dir}" > "${macho_list}"
  if [ -s "${macho_list}" ]; then
    printf 'Signing nested Mach-O binaries/libraries inside %s...\n' "${app_dir}"
    while IFS= read -r item; do
      [ -n "${item}" ] || continue
      printf '  codesign nested item: %s\n' "${item}"
      codesign --force --options runtime --timestamp \
        --entitlements "${ENTITLEMENTS_PATH}" \
        --sign "${SIGNING_IDENTITY}" \
        "${item}"
    done < "${macho_list}"
  fi

  list_nested_bundles "${app_dir}" > "${bundle_list}"
  if [ -s "${bundle_list}" ]; then
    printf 'Signing nested frameworks/bundles inside %s...\n' "${app_dir}"
    while IFS= read -r item; do
      [ -n "${item}" ] || continue
      printf '  codesign nested bundle: %s\n' "${item}"
      codesign --force --options runtime --timestamp \
        --entitlements "${ENTITLEMENTS_PATH}" \
        --sign "${SIGNING_IDENTITY}" \
        "${item}"
    done < "${bundle_list}"
  fi

  printf 'Signing outer .app bundle: %s\n' "${app_dir}"
  codesign --force --options runtime --timestamp \
    --entitlements "${ENTITLEMENTS_PATH}" \
    --sign "${SIGNING_IDENTITY}" \
    "${app_dir}"

  printf 'Verifying .app code signature...\n'
  codesign --verify --deep --strict --verbose=2 "${app_dir}"
}

submit_to_notary() {
  local artifact_path="$1"

  if [ "${NOTARY_AUTH_MODE}" = "keychain-profile" ]; then
    xcrun notarytool submit "${artifact_path}" \
      --keychain-profile "${KEYCHAIN_PROFILE}" \
      --wait
  elif [ "${NOTARY_AUTH_MODE}" = "apple-id" ]; then
    xcrun notarytool submit "${artifact_path}" \
      --apple-id "${APPLE_ID}" \
      --team-id "${APPLE_TEAM_ID}" \
      --password "${APPLE_PASSWORD}" \
      --wait
  else
    die "notarization credentials not configured"
  fi
}

run_ad_hoc_verify_dry_run() {
  local q_app q_info q_dmg
  q_app="$(quote_sh "${APP_PATH}")"
  q_info="$(quote_sh "${APP_PATH}/Contents/Info.plist")"

  if [ "${ENTITLEMENTS_EXPLICIT}" -eq 1 ] || [ -f "${ENTITLEMENTS_PATH}" ]; then
    validate_entitlements_plist "${ENTITLEMENTS_PATH}"
  fi

  printf '%s\n' \
    "Sahasra macOS Ad-Hoc Bundle Verification (dry-run — zero filesystem mutations)" \
    "  App bundle:    ${APP_PATH}" \
    "  App status:    $(describe_app_status "${APP_PATH}")"

  if [ -n "${DMG_PATH}" ]; then
    printf '  DMG image:     %s\n' "${DMG_PATH}"
    printf '  DMG status:    %s\n' "$(describe_dmg_status "${DMG_PATH}")"
  fi

  printf '\nPlanned verification steps:\n'
  printf '  1. Check .app bundle directory exists: %s\n' "${q_app}"
  printf '  2. Lint Contents/Info.plist: plutil -lint %s\n' "${q_info}"
  printf '  3. Validate CFBundleIdentifier and version (CFBundleShortVersionString/CFBundleVersion) in %s\n' "${q_info}"
  printf '  4. Verify executable binary exists under %s\n' "$(quote_sh "${APP_PATH}/Contents/MacOS")"
  printf '  5. Verify non-empty icon asset exists at %s\n' "$(quote_sh "${APP_PATH}/Contents/Resources/icon.icns")"
  printf '  6. Verify signature (when codesign is available): codesign --verify --deep --strict --verbose=2 %s\n' "${q_app}"

  if [ -n "${DMG_PATH}" ]; then
    q_dmg="$(quote_sh "${DMG_PATH}")"
    printf '  7. Verify non-empty DMG image exists: %s\n' "${q_dmg}"
  fi
}

run_ad_hoc_verify() {
  local failures=0
  local info_plist="${APP_PATH}/Contents/Info.plist"
  local macos_dir="${APP_PATH}/Contents/MacOS"
  local icon_path="${APP_PATH}/Contents/Resources/icon.icns"
  local bundle_meta="" bundle_id="" bundle_ver="" bundle_exec=""
  local found_exec=0 bin_file cs_out=""

  if [ "${DRY_RUN}" -eq 1 ]; then
    run_ad_hoc_verify_dry_run
    return 0
  fi

  printf 'Sahasra macOS Ad-Hoc Bundle Verification\n'
  printf '  App bundle: %s\n' "${APP_PATH}"

  if [ "${ENTITLEMENTS_EXPLICIT}" -eq 1 ]; then
    validate_entitlements_plist "${ENTITLEMENTS_PATH}"
    printf '  [PASS] Entitlements plist validated: %s\n' "${ENTITLEMENTS_PATH}"
  fi

  if [ ! -d "${APP_PATH}" ]; then
    die "macOS .app bundle directory not found: ${APP_PATH}"
  fi

  if [ -f "${info_plist}" ] && [ -s "${info_plist}" ]; then
    printf '  [PASS] Contents/Info.plist exists and is non-empty\n'
  else
    printf '  [FAIL] Contents/Info.plist is missing or empty\n' >&2
    failures=$((failures + 1))
  fi

  if [ -f "${info_plist}" ] && [ -s "${info_plist}" ]; then
    if command -v plutil >/dev/null 2>&1; then
      if plutil -lint "${info_plist}" >/dev/null 2>&1; then
        printf '  [PASS] Contents/Info.plist passes plutil -lint\n'
      else
        printf '  [FAIL] Contents/Info.plist failed plutil -lint\n' >&2
        failures=$((failures + 1))
      fi
    else
      printf '  [SKIP] plutil -lint (plutil not available on this OS)\n'
    fi

    if command -v python3 >/dev/null 2>&1; then
      if bundle_meta="$(python3 -B -c '
import plistlib
import sys

with open(sys.argv[1], "rb") as fh:
    data = plistlib.load(fh)

if not isinstance(data, dict):
    raise SystemExit("Info.plist root must be a dict")

ident = data.get("CFBundleIdentifier")
short_ver = data.get("CFBundleShortVersionString")
build_ver = data.get("CFBundleVersion")
exec_name = data.get("CFBundleExecutable")

if not isinstance(ident, str) or not ident.strip():
    raise SystemExit("missing or empty CFBundleIdentifier")

ver = ""
if isinstance(short_ver, str) and short_ver.strip():
    ver = short_ver.strip()
elif isinstance(build_ver, str) and build_ver.strip():
    ver = build_ver.strip()
else:
    raise SystemExit("missing or empty CFBundleShortVersionString / CFBundleVersion")

exec_str = exec_name.strip() if isinstance(exec_name, str) and exec_name.strip() else ""
print("%s\t%s\t%s" % (ident.strip(), ver, exec_str))
' "${info_plist}" 2>&1)"; then
        bundle_id="$(printf '%s\n' "${bundle_meta}" | awk -F '\t' '{print $1}')"
        bundle_ver="$(printf '%s\n' "${bundle_meta}" | awk -F '\t' '{print $2}')"
        bundle_exec="$(printf '%s\n' "${bundle_meta}" | awk -F '\t' '{print $3}')"
        printf '  [PASS] Info.plist metadata valid (CFBundleIdentifier=%s, Version=%s)\n' "${bundle_id}" "${bundle_ver}"
      else
        printf '  [FAIL] Info.plist metadata check failed: %s\n' "${bundle_meta}" >&2
        failures=$((failures + 1))
      fi
    elif command -v plutil >/dev/null 2>&1; then
      bundle_id="$(plutil -extract CFBundleIdentifier raw -o - "${info_plist}" 2>/dev/null || true)"
      bundle_ver="$(plutil -extract CFBundleShortVersionString raw -o - "${info_plist}" 2>/dev/null || plutil -extract CFBundleVersion raw -o - "${info_plist}" 2>/dev/null || true)"
      bundle_exec="$(plutil -extract CFBundleExecutable raw -o - "${info_plist}" 2>/dev/null || true)"
      if [ -n "${bundle_id}" ] && [ -n "${bundle_ver}" ]; then
        printf '  [PASS] Info.plist metadata valid (CFBundleIdentifier=%s, Version=%s)\n' "${bundle_id}" "${bundle_ver}"
      else
        printf '  [FAIL] Info.plist missing CFBundleIdentifier or version\n' >&2
        failures=$((failures + 1))
      fi
    else
      printf '  [FAIL] cannot inspect Info.plist: neither python3 nor plutil found\n' >&2
      failures=$((failures + 1))
    fi
  fi

  if [ -d "${macos_dir}" ]; then
    for bin_file in "${macos_dir}"/*; do
      if [ -f "${bin_file}" ] && [ -x "${bin_file}" ]; then
        found_exec=1
        break
      fi
    done
  fi

  if [ "${found_exec}" -eq 1 ]; then
    if [ -n "${bundle_exec}" ] && { [ ! -f "${macos_dir}/${bundle_exec}" ] || [ ! -x "${macos_dir}/${bundle_exec}" ]; }; then
      printf '  [FAIL] CFBundleExecutable (%s) is missing or not executable under Contents/MacOS/\n' "${bundle_exec}" >&2
      failures=$((failures + 1))
    else
      printf '  [PASS] Executable binary present under Contents/MacOS/\n'
    fi
  else
    printf '  [FAIL] No executable binary found under Contents/MacOS/\n' >&2
    failures=$((failures + 1))
  fi

  if [ -f "${icon_path}" ] && [ -s "${icon_path}" ]; then
    printf '  [PASS] Contents/Resources/icon.icns exists and is non-empty\n'
  else
    printf '  [FAIL] Contents/Resources/icon.icns is missing or empty\n' >&2
    failures=$((failures + 1))
  fi

  if command -v codesign >/dev/null 2>&1; then
    if cs_out="$(codesign --verify --deep --strict --verbose=2 "${APP_PATH}" 2>&1)"; then
      printf '  [PASS] codesign --verify --deep --strict --verbose=2 passed\n'
    else
      case "${cs_out}" in
        *"code object is not signed at all"*)
          printf '  [WARN] codesign: bundle is unsigned (acceptable under --ad-hoc-verify; Developer ID signing required for Gatekeeper release)\n'
          ;;
        *"code has no resources"*)
          local cs_dv=""
          cs_dv="$(codesign -dv "${APP_PATH}" 2>&1 || true)"
          if [ ! -d "${APP_PATH}/Contents/_CodeSignature" ] && case "${cs_dv}" in *"Signature=adhoc"*) true ;; *) false ;; esac; then
            printf '  [WARN] codesign: linker ad-hoc binary without sealed outer _CodeSignature (acceptable under --ad-hoc-verify; Developer ID signing required for Gatekeeper release)\n'
          else
            printf '  [FAIL] codesign --verify --deep --strict --verbose=2 failed: %s\n' "${cs_out}" >&2
            failures=$((failures + 1))
          fi
          ;;
        *)
          printf '  [FAIL] codesign --verify --deep --strict --verbose=2 failed: %s\n' "${cs_out}" >&2
          failures=$((failures + 1))
          ;;
      esac
    fi
  else
    printf '  [SKIP] codesign --verify --deep --strict --verbose=2 (codesign not available on this OS)\n'
  fi

  if [ -n "${DMG_PATH}" ]; then
    if [ -f "${DMG_PATH}" ] && [ -s "${DMG_PATH}" ]; then
      printf '  [PASS] DMG image exists and is non-empty: %s\n' "${DMG_PATH}"
    else
      printf '  [FAIL] DMG image is missing or empty: %s\n' "${DMG_PATH}" >&2
      failures=$((failures + 1))
    fi
  fi

  if [ "${failures}" -gt 0 ]; then
    die "ad-hoc bundle verification failed with ${failures} error(s)"
  fi

  printf 'Ad-hoc bundle verification succeeded.\n'
}

run_dry_run() {
  local display_identity auth_preview q_ent q_id q_app q_dmg app_base zip_preview
  local step=1

  validate_entitlements_plist "${ENTITLEMENTS_PATH}"
  resolve_notary_auth

  if [ -n "${SIGNING_IDENTITY}" ]; then
    display_identity="${SIGNING_IDENTITY}"
  else
    display_identity="<APPLE_SIGNING_IDENTITY>"
  fi

  auth_preview="$(format_notary_auth_preview)"
  q_ent="$(quote_sh "${ENTITLEMENTS_PATH}")"
  q_id="$(quote_sh "${display_identity}")"

  printf '%s\n' \
    "Sahasra macOS Signing & Notarization Plan (dry-run — zero filesystem mutations)" \
    "  Entitlements:      ${ENTITLEMENTS_PATH} (validated)" \
    "  Signing identity:  ${display_identity}"

  if [ "${NOTARY_AUTH_MODE}" = "keychain-profile" ]; then
    printf '  Notarization auth: keychain profile (%s)\n' "${KEYCHAIN_PROFILE}"
  elif [ "${NOTARY_AUTH_MODE}" = "apple-id" ]; then
    printf '  Notarization auth: Apple ID env vars (APPLE_ID=%s, APPLE_TEAM_ID=%s, APPLE_PASSWORD=<redacted>)\n' \
      "${APPLE_ID}" "${APPLE_TEAM_ID}"
  else
    printf '  Notarization auth: unset (preview placeholder; pass --keychain-profile or APPLE_ID/APPLE_TEAM_ID/APPLE_PASSWORD for live notarization)\n'
  fi

  if [ -n "${APP_PATH}" ]; then
    printf '  App target:        %s\n' "${APP_PATH}"
    printf '  App status:        %s\n' "$(describe_app_status "${APP_PATH}")"
  fi

  if [ -n "${DMG_PATH}" ]; then
    printf '  DMG target:        %s\n' "${DMG_PATH}"
    printf '  DMG status:        %s\n' "$(describe_dmg_status "${DMG_PATH}")"
  fi

  printf '\nPlanned commands:\n'

  if [ -n "${APP_PATH}" ]; then
    q_app="$(quote_sh "${APP_PATH}")"
    app_base="$(basename "${APP_PATH}")"
    zip_preview="$(quote_sh "<tmp_workdir>/${app_base}.zip")"

    printf '  %d. Sign nested executables/dylibs/frameworks inside .app (if present):\n' "${step}"
    printf '     codesign --force --options runtime --timestamp --entitlements %s --sign %s <nested-item>\n' \
      "${q_ent}" "${q_id}"
    step=$((step + 1))

    printf '  %d. Sign outer .app bundle with Hardened Runtime:\n' "${step}"
    printf '     codesign --force --options runtime --timestamp --entitlements %s --sign %s %s\n' \
      "${q_ent}" "${q_id}" "${q_app}"
    step=$((step + 1))

    printf '  %d. Verify .app signature:\n' "${step}"
    printf '     codesign --verify --deep --strict --verbose=2 %s\n' "${q_app}"
    step=$((step + 1))

    printf '  %d. Archive .app bundle for notarization:\n' "${step}"
    printf '     ditto -c -k --keepParent %s %s\n' "${q_app}" "${zip_preview}"
    step=$((step + 1))

    printf '  %d. Submit .app archive to Apple Notary Service:\n' "${step}"
    printf '     xcrun notarytool submit %s %s --wait\n' "${zip_preview}" "${auth_preview}"
    step=$((step + 1))

    printf '  %d. Staple notarization ticket to .app:\n' "${step}"
    printf '     xcrun stapler staple %s\n' "${q_app}"
    step=$((step + 1))

    printf '  %d. Assess .app with Gatekeeper:\n' "${step}"
    printf '     spctl --assess --type execute --verbose=4 %s\n' "${q_app}"
    step=$((step + 1))
  fi

  if [ -n "${DMG_PATH}" ]; then
    q_dmg="$(quote_sh "${DMG_PATH}")"

    printf '  %d. Sign .dmg disk image:\n' "${step}"
    printf '     codesign --force --timestamp --sign %s %s\n' "${q_id}" "${q_dmg}"
    step=$((step + 1))

    printf '  %d. Verify .dmg signature:\n' "${step}"
    printf '     codesign --verify --strict --verbose=2 %s\n' "${q_dmg}"
    step=$((step + 1))

    printf '  %d. Submit .dmg to Apple Notary Service:\n' "${step}"
    printf '     xcrun notarytool submit %s %s --wait\n' "${q_dmg}" "${auth_preview}"
    step=$((step + 1))

    printf '  %d. Staple notarization ticket to .dmg:\n' "${step}"
    printf '     xcrun stapler staple %s\n' "${q_dmg}"
    step=$((step + 1))

    printf '  %d. Assess .dmg with Gatekeeper:\n' "${step}"
    printf '     spctl --assess --type open --context context:primary-signature --verbose=4 %s\n' "${q_dmg}"
    step=$((step + 1))
  fi
}

run_live_notarize() {
  local app_base app_zip

  validate_entitlements_plist "${ENTITLEMENTS_PATH}"
  resolve_notary_auth

  if [ -z "${SIGNING_IDENTITY}" ]; then
    die "signing identity required for live signing: pass --identity or set APPLE_SIGNING_IDENTITY"
  fi

  if [ "${NOTARY_AUTH_MODE}" = "none" ]; then
    die "notarization credentials required: pass --keychain-profile (or APPLE_NOTARY_PROFILE) or set APPLE_ID, APPLE_TEAM_ID, and APPLE_PASSWORD"
  fi

  if [ -n "${APP_PATH}" ] && [ ! -d "${APP_PATH}" ]; then
    die "macOS .app bundle directory not found: ${APP_PATH}"
  fi

  if [ -n "${DMG_PATH}" ] && [ ! -f "${DMG_PATH}" ]; then
    die "macOS .dmg file not found: ${DMG_PATH}"
  fi

  require_cmd codesign
  require_cmd xcrun
  require_cmd spctl
  require_cmd mktemp
  if [ -n "${APP_PATH}" ]; then
    require_cmd ditto
    require_cmd find
  fi

  trap cleanup EXIT INT TERM
  WORK_DIR="$(mktemp -d "${TMPDIR:-/tmp}/sahasra-notarize.XXXXXX")"

  if [ -n "${APP_PATH}" ]; then
    sign_app_bundle "${APP_PATH}"

    app_base="$(basename "${APP_PATH}")"
    app_zip="${WORK_DIR}/${app_base}.zip"

    printf 'Creating notarization zip archive: %s\n' "${app_zip}"
    ditto -c -k --keepParent "${APP_PATH}" "${app_zip}"

    printf 'Submitting .app archive to Apple Notary Service...\n'
    submit_to_notary "${app_zip}"

    printf 'Stapling notarization ticket to %s...\n' "${APP_PATH}"
    xcrun stapler staple "${APP_PATH}"
    xcrun stapler validate "${APP_PATH}"

    printf 'Verifying Gatekeeper assessment for %s...\n' "${APP_PATH}"
    spctl --assess --type execute --verbose=4 "${APP_PATH}"
  fi

  if [ -n "${DMG_PATH}" ]; then
    printf 'Signing .dmg disk image: %s\n' "${DMG_PATH}"
    codesign --force --timestamp --sign "${SIGNING_IDENTITY}" "${DMG_PATH}"
    codesign --verify --strict --verbose=2 "${DMG_PATH}"

    printf 'Submitting .dmg to Apple Notary Service...\n'
    submit_to_notary "${DMG_PATH}"

    printf 'Stapling notarization ticket to %s...\n' "${DMG_PATH}"
    xcrun stapler staple "${DMG_PATH}"
    xcrun stapler validate "${DMG_PATH}"

    printf 'Verifying Gatekeeper assessment for %s...\n' "${DMG_PATH}"
    spctl --assess --type open --context context:primary-signature --verbose=4 "${DMG_PATH}"
  fi

  printf 'macOS signing, notarization, stapling, and Gatekeeper verification succeeded.\n'
}

parse_args() {
  while [ "$#" -gt 0 ]; do
    case "$1" in
      --app)
        [ "$#" -ge 2 ] || die_usage "--app requires a value"
        [ -n "$2" ] || die_usage "--app cannot be empty"
        APP_PATH="$2"
        APP_EXPLICIT=1
        shift 2
        ;;
      --app=*)
        APP_PATH="${1#*=}"
        [ -n "${APP_PATH}" ] || die_usage "--app cannot be empty"
        APP_EXPLICIT=1
        shift
        ;;
      --dmg)
        [ "$#" -ge 2 ] || die_usage "--dmg requires a value"
        [ -n "$2" ] || die_usage "--dmg cannot be empty"
        DMG_PATH="$2"
        DMG_EXPLICIT=1
        shift 2
        ;;
      --dmg=*)
        DMG_PATH="${1#*=}"
        [ -n "${DMG_PATH}" ] || die_usage "--dmg cannot be empty"
        DMG_EXPLICIT=1
        shift
        ;;
      --entitlements)
        [ "$#" -ge 2 ] || die_usage "--entitlements requires a value"
        [ -n "$2" ] || die_usage "--entitlements cannot be empty"
        ENTITLEMENTS_PATH="$2"
        ENTITLEMENTS_EXPLICIT=1
        shift 2
        ;;
      --entitlements=*)
        ENTITLEMENTS_PATH="${1#*=}"
        [ -n "${ENTITLEMENTS_PATH}" ] || die_usage "--entitlements cannot be empty"
        ENTITLEMENTS_EXPLICIT=1
        shift
        ;;
      --identity)
        [ "$#" -ge 2 ] || die_usage "--identity requires a value"
        [ -n "$2" ] || die_usage "--identity cannot be empty"
        SIGNING_IDENTITY="$2"
        shift 2
        ;;
      --identity=*)
        SIGNING_IDENTITY="${1#*=}"
        [ -n "${SIGNING_IDENTITY}" ] || die_usage "--identity cannot be empty"
        shift
        ;;
      --keychain-profile)
        [ "$#" -ge 2 ] || die_usage "--keychain-profile requires a value"
        [ -n "$2" ] || die_usage "--keychain-profile cannot be empty"
        KEYCHAIN_PROFILE="$2"
        shift 2
        ;;
      --keychain-profile=*)
        KEYCHAIN_PROFILE="${1#*=}"
        [ -n "${KEYCHAIN_PROFILE}" ] || die_usage "--keychain-profile cannot be empty"
        shift
        ;;
      --dry-run)
        DRY_RUN=1
        shift
        ;;
      --ad-hoc-verify)
        AD_HOC_VERIFY=1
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

  if [ "${AD_HOC_VERIFY}" -eq 1 ]; then
    if [ "${APP_EXPLICIT}" -eq 0 ]; then
      APP_PATH="${DEFAULT_APP_PATH}"
    fi
    run_ad_hoc_verify
    exit 0
  fi

  if [ "${APP_EXPLICIT}" -eq 0 ] && [ "${DMG_EXPLICIT}" -eq 0 ]; then
    APP_PATH="${DEFAULT_APP_PATH}"
  fi

  if [ "${DRY_RUN}" -eq 1 ]; then
    run_dry_run
    exit 0
  fi

  run_live_notarize
}

main "$@"
