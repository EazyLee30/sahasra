# Sahasra macOS Hardened Runtime, Code Signing & Notarization

This directory defines the minimal macOS Hardened Runtime entitlements and release signing/notarization workflow for **Sahasra Desk** (`Sahasra Desk.app`, bundle identifier `dev.sahasra.desk`, built with Tauri v2) and the accompanying `sahasra` / `sahasrad` binaries.

- Entitlements manifest: [`packaging/macos/entitlements.plist`](./entitlements.plist)
- Signing, notarization, and verification helper: [`scripts/notarize-macos.sh`](../../scripts/notarize-macos.sh)
- Default Tauri v2 `.app` build output: `apps/sahasra-desk/src-tauri/target/release/bundle/macos/Sahasra Desk.app`

---

## 1. Hardened Runtime Entitlements

Apple Gatekeeper requires all distributed macOS apps to be signed with a **Developer ID Application** certificate, Hardened Runtime (`--options runtime`), secure timestamps (`--timestamp`), and notarization via `xcrun notarytool`.

### Included Entitlements (`entitlements.plist`)

Sahasra grants only the minimal set of Hardened Runtime exceptions required to operate Tauri v2 `WKWebView` and local loopback / CDP control connections:

| Entitlement Key | Value | Justification |
| :--- | :--- | :--- |
| `com.apple.security.cs.allow-jit` | `true` | Required by Tauri v2's `WKWebView` / JavaScriptCore JIT compiler under Hardened Runtime. |
| `com.apple.security.cs.allow-unsigned-executable-memory` | `true` | Required by WebKit / JavaScriptCore to map executable JIT pages under Hardened Runtime. |
| `com.apple.security.network.client` | `true` | Required for outbound local loopback (`127.0.0.1`) control-plane requests and Chrome DevTools Protocol (CDP) client connections from Sahasra Desk, `sahasrad`, and `sahasra`. |

### Explicitly Excluded Over-Privileged Entitlements

The following high-risk or unnecessary entitlements are **intentionally excluded** and must not be added to release builds:

- **`com.apple.security.cs.disable-library-validation`** — Excluded so macOS enforces library validation (Apple-signed or same-Team-ID libraries only), preventing unsigned dynamic library injection.
- **`com.apple.security.cs.allow-dyld-environment-variables`** — Excluded to block `DYLD_INSERT_LIBRARIES` and related dynamic linker injection vectors.
- **`com.apple.security.get-task-allow`** — Excluded from release builds; this debug-only entitlement allows debugger attachment and is rejected by Apple Notary Service.
- **`com.apple.security.files.all`** — Excluded to avoid overly broad filesystem grants beyond standard non-sandboxed Hardened Runtime boundaries.
- **`com.apple.security.automation.apple-events`** (Apple Events) — Excluded because Sahasra automates browsers via local CDP and Unix Domain Sockets (`~/.sahasra/sahasrad.sock`), not AppleScript / Apple Events.

Validate the entitlements manifest locally at any time:

```bash
plutil -lint packaging/macos/entitlements.plist
```

---

## 2. Local Developer ID Application Setup

### Step 1: Install a Developer ID Application Certificate

1. In the [Apple Developer Portal](https://developer.apple.com/account/resources/certificates/list), create or download a **Developer ID Application** certificate (not "Apple Development" or "Mac App Distribution").
2. Import the certificate and private key into your macOS login keychain (Keychain Access).
3. Confirm the exact signing identity string:

```bash
security find-identity -v -p codesigning
```

Look for a line matching:

```text
Developer ID Application: Your Name or Organization (TEAMID1234)
```

### Step 2: Store a `notarytool` Keychain Profile

Create an App-Specific Password at [appleid.apple.com](https://appleid.apple.com) (Sign-In and Security -> App-Specific Passwords), then store credentials once in your macOS keychain:

```bash
xcrun notarytool store-credentials "sahasra-notary" \
  --apple-id "you@example.com" \
  --team-id "TEAMID1234" \
  --password "xxxx-xxxx-xxxx-xxxx"
```

Verify the profile works:

```bash
xcrun notarytool history --keychain-profile "sahasra-notary"
```

---

## 3. GitHub Actions CI Secrets (`.github/workflows/release.yml`)

Export your Developer ID Application certificate and private key from Keychain Access as a password-protected `.p12` file, then base64-encode it:

```bash
base64 -i developer-id-application.p12 | pbcopy
```

Configure the following repository or environment secrets in GitHub Actions:

| Secret | Required For | Description |
| :--- | :--- | :--- |
| `APPLE_CERTIFICATE` | Signing | Base64-encoded `.p12` containing the Developer ID Application certificate and private key. |
| `APPLE_CERTIFICATE_PASSWORD` | Signing | Passphrase used when exporting the `.p12` file. |
| `APPLE_SIGNING_IDENTITY` | Signing | Exact signing identity string (e.g. `Developer ID Application: Example Org (TEAMID1234)`). |
| `APPLE_ID` | Notarization | Apple Developer account email address. |
| `APPLE_PASSWORD` | Notarization | App-Specific Password for `xcrun notarytool`. |
| `APPLE_TEAM_ID` | Notarization | 10-character Apple Developer Team ID. |

> **Graceful Fallback When Secrets Are Unset:** In `.github/workflows/release.yml`, when `APPLE_CERTIFICATE` and `APPLE_ID` are not configured (for example on forks or pre-release test runs), the macOS desktop build completes without Developer ID signing and runs `./scripts/notarize-macos.sh --ad-hoc-verify` to validate bundle structure instead of failing the workflow.

---

## 4. Using `scripts/notarize-macos.sh`

### Dry-Run Preview (Zero Filesystem Mutations)

Validate CLI options and `packaging/macos/entitlements.plist` and print the exact `codesign`, `ditto`, `xcrun notarytool submit --wait`, `xcrun stapler staple`, and `spctl --assess` commands without touching disk (works even when the `.app` or `.dmg` path does not yet exist):

```bash
./scripts/notarize-macos.sh \
  --dry-run \
  --app "apps/sahasra-desk/src-tauri/target/release/bundle/macos/Sahasra Desk.app" \
  --dmg "apps/sahasra-desk/src-tauri/target/release/bundle/dmg/Sahasra Desk_0.1.0_aarch64.dmg" \
  --identity "Developer ID Application: Example Org (TEAMID1234)" \
  --keychain-profile "sahasra-notary"
```

### Ad-Hoc / Unsigned Bundle Structure Verification (`--ad-hoc-verify`)

Verify a local unsigned or ad-hoc signed `.app` bundle (`Contents/Info.plist` lint + `CFBundleIdentifier`/version check, executable under `Contents/MacOS/`, non-empty `Contents/Resources/icon.icns`, and `codesign --verify --deep --strict --verbose=2` when `codesign` is available):

```bash
./scripts/notarize-macos.sh \
  --ad-hoc-verify \
  --app "apps/sahasra-desk/src-tauri/target/release/bundle/macos/Sahasra Desk.app"
```

Preview the verification steps without inspecting disk or mutating anything:

```bash
./scripts/notarize-macos.sh --ad-hoc-verify --dry-run --app "/tmp/Sahasra Desk.app"
```

### Live Signing & Notarization (Local with Keychain Profile)

```bash
./scripts/notarize-macos.sh \
  --app "apps/sahasra-desk/src-tauri/target/release/bundle/macos/Sahasra Desk.app" \
  --dmg "apps/sahasra-desk/src-tauri/target/release/bundle/dmg/Sahasra Desk_0.1.0_aarch64.dmg" \
  --identity "Developer ID Application: Example Org (TEAMID1234)" \
  --keychain-profile "sahasra-notary"
```

### Live Signing & Notarization (CI with Environment Variables)

When `--keychain-profile` (`APPLE_NOTARY_PROFILE`) is omitted, `scripts/notarize-macos.sh` automatically uses `APPLE_ID`, `APPLE_TEAM_ID`, and `APPLE_PASSWORD`:

```bash
APPLE_SIGNING_IDENTITY="Developer ID Application: Example Org (TEAMID1234)" \
APPLE_ID="release@example.com" \
APPLE_TEAM_ID="TEAMID1234" \
APPLE_PASSWORD="xxxx-xxxx-xxxx-xxxx" \
  ./scripts/notarize-macos.sh \
    --app "apps/sahasra-desk/src-tauri/target/release/bundle/macos/Sahasra Desk.app" \
    --dmg "apps/sahasra-desk/src-tauri/target/release/bundle/dmg/Sahasra Desk_0.1.0_aarch64.dmg"
```

---

## 5. Inspection & Troubleshooting

Inspect applied Hardened Runtime flags and embedded entitlements on a signed `.app`:

```bash
codesign -dv --verbose=4 "Sahasra Desk.app"
codesign -d --entitlements :- "Sahasra Desk.app"
```

Fetch detailed Apple notarization logs if `xcrun notarytool submit --wait` reports `Invalid`:

```bash
xcrun notarytool log <SUBMISSION_ID> --keychain-profile "sahasra-notary"
```

Verify offline Gatekeeper acceptance after stapling:

```bash
xcrun stapler validate "Sahasra Desk.app"
spctl --assess --type execute --verbose=4 "Sahasra Desk.app"
```
