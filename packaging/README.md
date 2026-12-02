# Sahasra Packaging & Service Supervision

Packaging definitions, distribution manifests, signing/notarization helpers, release automation, and local service templates for running **`sahasrad`** (Runtime Supervisor / Control Plane daemon), **`sahasra`** (CLI / TUI / MCP bridge), and **Sahasra Desk** (`apps/sahasra-desk`, Tauri v2 Control Deck) across containers, macOS, Linux, Windows, Homebrew, Winget, and Scoop.

## Packaging Targets

| Target | Path | Purpose |
| :--- | :--- | :--- |
| **Docker / Compose** | [`packaging/docker/`](./docker/README.md) | Multi-stage `cargo-chef` Rust `1.94.1` build, minimal Debian runtime (`USER 10001:10001`), hardened read-only Compose stack with `/run/sahasra` UDS volume and `/var/lib/sahasra` persistent state volume |
| **macOS `launchd`** | [`packaging/launchd/com.sahasra.daemon.plist`](./launchd/com.sahasra.daemon.plist) | Per-user LaunchAgent supervising `sahasrad` with crash restart (`KeepAlive.SuccessfulExit=false`) and `Umask` `63` (octal `0077`) |
| **macOS Hardened Runtime & Notarization** | [`packaging/macos/`](./macos/README.md) | Minimal Hardened Runtime entitlements ([`entitlements.plist`](./macos/entitlements.plist)), Developer ID signing/notarization guide ([`README.md`](./macos/README.md)), and automated signing/notarization/ad-hoc verifier ([`scripts/notarize-macos.sh`](../scripts/notarize-macos.sh)) |
| **Linux `systemd --user`** | [`packaging/systemd/sahasrad.service`](./systemd/sahasrad.service) | Hardened user unit enforcing `UMask=0077`, `ProtectSystem=strict`, `NoNewPrivileges=yes`, `PrivateTmp=yes`, and `Restart=on-failure` |
| **Homebrew Formula** | [`packaging/homebrew/sahasra.rb`](./homebrew/sahasra.rb) | Formula template building both `sahasra` and `sahasrad` from workspace source with a `brew services` supervision block |
| **Windows Winget** | [`packaging/winget/`](./winget/) | Multi-file Winget `1.6.0` manifest (`EazyLee30.Sahasra.yaml`, `EazyLee30.Sahasra.installer.yaml`, `EazyLee30.Sahasra.locale.en-US.yaml`) covering `x64` and `arm64` portable ZIP (`sahasra.exe` + `sahasrad.exe`), MSI, and NSIS Sahasra Desk installers |
| **Windows Scoop** | [`packaging/scoop/sahasra.json`](./scoop/sahasra.json) | Scoop bucket manifest exposing `sahasra.exe` and `sahasrad.exe` for `64bit` and `arm64` with `checkver` and `autoupdate` digest extraction from `checksums-sha256.txt` |
| **Multi-OS Release CI** | [`.github/workflows/release.yml`](../.github/workflows/release.yml) | Automated tag (`v*`) & `workflow_dispatch` release pipeline: 5-target CLI/daemon matrix, Tauri v2 desktop builds (`.dmg`, `.msi`, `-setup.exe`, `.deb`, `.AppImage`), conditional macOS notarization with ad-hoc fallback, `checksums-sha256.txt` + `SHA256SUMS`, and CycloneDX 1.5 SBOM |
| **Developer & Release Scripts** | [`scripts/`](../scripts/) | Unix installer ([`install.sh`](../scripts/install.sh)), Windows PowerShell installer ([`install.ps1`](../scripts/install.ps1)), macOS signing/notarization driver ([`notarize-macos.sh`](../scripts/notarize-macos.sh)), workspace quality gate ([`verify-workspace.sh`](../scripts/verify-workspace.sh)), release validator ([`release-check.sh`](../scripts/release-check.sh)), and packaging test suite ([`tests/test_packaging.sh`](../scripts/tests/test_packaging.sh)) |

---

## Local State & UDS Security Hygiene

All packaging targets preserve Sahasra's local-first security invariants (see `docs/05-mvp-specification.md` Sections 4.1 & 7.3 and `crates/sahasra-core/src/config.rs`):

- **State directory (`SAHASRA_HOME`)**: defaults to `~/.sahasra` on macOS/Linux (and `%USERPROFILE%\.sahasra` on Windows) with strict owner-only (`0700`) directory permissions:
  - `~/.sahasra/sahasrad.sock` — control-plane Unix Domain Socket (HTTP/1.1 + WebSocket), strictly `0600` (owner-only read/write).
  - `~/.sahasra/sahasrad.pid` — daemon PID / lock file.
  - `~/.sahasra/state.db` — SQLite WAL state database (Hands, Swarms, Checkpoints, audit events).
  - `~/.sahasra/config.toml` — global configuration (`schema_version = 1`).
  - `~/.sahasra/enclaves/` — isolated per-Enclave `enclave.toml` and browser profiles.
- **Zero default TCP exposure**: `sahasrad` never listens on `0.0.0.0` by default. Override the socket location with `SAHASRA_SOCKET` when sharing a runtime directory (for example `/run/sahasra/sahasrad.sock` in Docker).
- **Strict umask (`0077`)**: every service template enforces octal `0077` (`Umask` integer `63` in `launchd`, `UMask=0077` in `systemd`, `umask 0077` in Docker) so sockets, WAL files, and profile data are created owner-only from the start.
- **Health check over UDS**:
  ```bash
  curl --unix-socket "${SAHASRA_SOCKET:-$HOME/.sahasra/sahasrad.sock}" -fsS http://localhost/v1/health
  ```

---

## Quickstart by Target

### 1. Docker (`packaging/docker/`)

See [`packaging/docker/README.md`](./docker/README.md) for full instructions. Build and run from the repository root:

```bash
docker compose -f packaging/docker/docker-compose.yml up -d --build
```

The container runs strictly as non-root UID/GID `10001:10001` with a read-only root filesystem, `/run/sahasra` for the `0600` UDS socket, and `/var/lib/sahasra` for persistent Enclave/Vault state.

### 2. macOS `launchd` (`packaging/launchd/`)

`launchd` **does not expand `~`** in `StandardOutPath`, `StandardErrorPath`, or `ProgramArguments`. Always create the log directory and expand `~` to `$HOME` before bootstrapping:

```bash
mkdir -p "$HOME/Library/Logs/Sahasra" "$HOME/Library/LaunchAgents"
chmod 0700 "$HOME/.sahasra" 2>/dev/null || install -d -m 0700 "$HOME/.sahasra"

sed "s|~|$HOME|g" packaging/launchd/com.sahasra.daemon.plist \
  > "$HOME/Library/LaunchAgents/com.sahasra.daemon.plist"

# Verify the installed plist before loading
plutil -lint "$HOME/Library/LaunchAgents/com.sahasra.daemon.plist"

# Load into the current user GUI session
launchctl bootstrap "gui/$(id -u)" "$HOME/Library/LaunchAgents/com.sahasra.daemon.plist"
```

Binary path notes:
- Default template expects Apple Silicon Homebrew (`/opt/homebrew/bin/sahasrad`).
- For Intel Macs, update `ProgramArguments` to `/usr/local/bin/sahasrad`.
- For [`scripts/install.sh`](../scripts/install.sh) installs, update `ProgramArguments` to `$HOME/.local/bin/sahasrad` (using the expanded absolute path).
- Notice `Umask` is `<integer>63</integer>` because XML property list integers are **decimal** (`0077` octal = `63` decimal).

To unload:

```bash
launchctl bootout "gui/$(id -u)/com.sahasra.daemon"
```

### 3. Linux `systemd --user` (`packaging/systemd/`)

Create `~/.sahasra` (`0700`) first so `ReadWritePaths=%h/.sahasra` mounts cleanly under `ProtectSystem=strict`:

```bash
install -d -m 0700 "$HOME/.sahasra"
install -d -m 0755 "$HOME/.config/systemd/user"
install -m 0644 packaging/systemd/sahasrad.service "$HOME/.config/systemd/user/sahasrad.service"

systemctl --user daemon-reload
systemctl --user enable --now sahasrad.service
systemctl --user status sahasrad.service
```

If `sahasrad` is installed outside `~/.local/bin/sahasrad`, override `ExecStart` via `systemctl --user edit sahasrad.service`. View logs with `journalctl --user -u sahasrad.service -f`.

### 4. Homebrew (`packaging/homebrew/`)

[`packaging/homebrew/sahasra.rb`](./homebrew/sahasra.rb) is a Homebrew Formula template targeting Rust `1.94.1` (edition `2024`) and Apache-2.0:

- Before publishing a tagged release (`v0.1.0`+) to a Homebrew tap, update `url` and replace the placeholder `sha256` with `shasum -a 256` of the release source archive.
- For local testing from `main`:
  ```bash
  brew install --build-from-source --HEAD ./packaging/homebrew/sahasra.rb
  brew services start sahasra
  ```

### 5. Windows Winget, Scoop & PowerShell Installer (`packaging/winget/`, `packaging/scoop/`, `scripts/install.ps1`)

- **Winget (`packaging/winget/EazyLee30.Sahasra*.yaml`)**:
  - Multi-file Winget `1.6.0` manifest set (`EazyLee30.Sahasra.yaml`, `EazyLee30.Sahasra.installer.yaml`, `EazyLee30.Sahasra.locale.en-US.yaml`) for package `EazyLee30.Sahasra`.
  - Covers `x64` and `arm64` portable CLI/daemon `.zip` archives (`sahasra.exe`, `sahasrad.exe`) plus Tauri v2 Sahasra Desk `.msi` and NSIS `-setup.exe` installers.
  - Replace the 64-hex SHA-256 placeholders from the published `checksums-sha256.txt` before submitting to `microsoft/winget-pkgs` and validate locally with `winget validate --manifest packaging/winget`.
- **Scoop (`packaging/scoop/sahasra.json`)**:
  - Exposes `sahasra.exe` and `sahasrad.exe` for `64bit` and `arm64` with `checkver` and `autoupdate` wired to `checksums-sha256.txt`:
    ```powershell
    scoop install ./packaging/scoop/sahasra.json
    ```
- **PowerShell Installer (`scripts/install.ps1`)**:
  - Windows equivalent of `scripts/install.sh` with automatic `x86_64` / `aarch64` detection, `Get-FileHash -Algorithm SHA256` verification against `checksums-sha256.txt`, `%USERPROFILE%\.sahasra` state directory setup, User `PATH` guidance, and zero-mutation `-DryRun` preview:
    ```powershell
    pwsh -File ./scripts/install.ps1 -Version 0.1.0 -DryRun
    pwsh -File ./scripts/install.ps1 -Version 0.1.0 -Prefix "$env:LOCALAPPDATA\Sahasra" -VerifyChecksum
    ```

### 6. macOS Hardened Runtime & Notarization (`packaging/macos/`, `scripts/notarize-macos.sh`)

See [`packaging/macos/README.md`](./macos/README.md) for full Apple Developer ID and `xcrun notarytool` credential setup.

- **[`packaging/macos/entitlements.plist`](./macos/entitlements.plist)**: minimal Hardened Runtime entitlements required for Tauri v2 WKWebView (`com.apple.security.cs.allow-jit`, `com.apple.security.cs.allow-unsigned-executable-memory`, `com.apple.security.network.client`) while strictly excluding over-privileged flags (such as `disable-library-validation` or `get-task-allow`).
- **[`scripts/notarize-macos.sh`](../scripts/notarize-macos.sh)**: Bash 3.2-compatible signing, `xcrun notarytool` submission, `xcrun stapler` stapling, and `spctl --assess` verification helper:
  ```bash
  # Preview signing, notarization, stapling, and Gatekeeper steps without modifying files
  ./scripts/notarize-macos.sh --dry-run \
    --app "apps/sahasra-desk/src-tauri/target/release/bundle/macos/Sahasra Desk.app" \
    --identity "Developer ID Application: Example (TEAMID)" \
    --keychain-profile "sahasra-notary"

  # Verify a local unsigned or ad-hoc signed .app bundle (used automatically by release CI when secrets are unset)
  ./scripts/notarize-macos.sh --ad-hoc-verify \
    --app "apps/sahasra-desk/src-tauri/target/release/bundle/macos/Sahasra Desk.app"
  ```

### 7. Multi-OS Release CI (`.github/workflows/release.yml`)

[`.github/workflows/release.yml`](../.github/workflows/release.yml) automates reproducible tagged (`v*`) and manual (`workflow_dispatch`, with optional `tag`, `prerelease`, and `publish_release` dry-run toggle) releases using Rust `1.94.1` and minimal per-job permissions (`contents: read` on build jobs, `contents: write` only on `publish-release`):

- **`preflight`**: runs `scripts/release-check.sh` and `scripts/tests/test_packaging.sh`, and enforces tag-to-`Cargo.toml` version parity.
- **`build-cli`**: builds `sahasra` + `sahasrad` across all 5 release triples:
  - `x86_64-unknown-linux-gnu` (`sahasra-<tag>-linux-x86_64.tar.gz` on `ubuntu-latest`)
  - `aarch64-unknown-linux-gnu` (`sahasra-<tag>-linux-aarch64.tar.gz` cross-compiled on `ubuntu-latest` with `gcc-aarch64-linux-gnu`)
  - `x86_64-apple-darwin` (`sahasra-<tag>-darwin-x86_64.tar.gz` on `macos-latest`)
  - `aarch64-apple-darwin` (`sahasra-<tag>-darwin-arm64.tar.gz` on `macos-latest`)
  - `x86_64-pc-windows-msvc` (`sahasra-<tag>-windows-x86_64.zip` on `windows-latest`)
- **`build-desktop`**: builds Tauri v2 `apps/sahasra-desk` bundles:
  - macOS (`macos-latest`): `sahasra-desk-<tag>-darwin-arm64.dmg` & `sahasra-desk-<tag>-darwin-x86_64.dmg` — conditionally signs, notarizes via `xcrun notarytool` (`scripts/notarize-macos.sh`), and staples when `APPLE_CERTIFICATE` + `APPLE_ID` (+ `APPLE_CERTIFICATE_PASSWORD`, `APPLE_SIGNING_IDENTITY`, `APPLE_PASSWORD`, `APPLE_TEAM_ID`) are configured; gracefully falls back to ad-hoc builds verified with `scripts/notarize-macos.sh --ad-hoc-verify` when secrets are unset.
  - Windows (`windows-latest`): `sahasra-desk-<tag>-windows-x86_64.msi` & `sahasra-desk-<tag>-windows-x86_64-setup.exe` (NSIS).
  - Linux (`ubuntu-latest`): `sahasra-desk-<tag>-linux-x86_64.deb` & `sahasra-desk-<tag>-linux-x86_64.AppImage`.
- **`sbom`**: emits a CycloneDX 1.5 JSON SBOM (`sahasra-<tag>-sbom.cdx.json`) and resolved Cargo graph (`sahasra-<tag>-cargo-metadata.json`) from `cargo metadata --format-version 1 --locked`.
- **`publish-release`**: generates identical SHA-256 manifests (`checksums-sha256.txt` and `SHA256SUMS` for `scripts/install.sh` compatibility), verifies digests with `sha256sum -c`, and publishes all assets to the GitHub Release via `softprops/action-gh-release@v2`.

### 8. Developer & Release Scripts (`scripts/`)

- **`scripts/install.sh`** — cross-platform macOS/Linux binary installer (`darwin-arm64`, `darwin-x86_64`, `linux-x86_64`, `linux-aarch64`) with SHA-256 verification against `SHA256SUMS` and `--dry-run` preview mode.
- **`scripts/install.ps1`** — Windows PowerShell installer (`windows-x86_64`, `windows-aarch64`) with `Get-FileHash` verification against `checksums-sha256.txt` and `-DryRun` preview mode.
- **`scripts/notarize-macos.sh`** — macOS Hardened Runtime `codesign`, `xcrun notarytool` notarization, `xcrun stapler`, `spctl --assess`, `--dry-run`, and `--ad-hoc-verify` helper.
- **`scripts/verify-workspace.sh`** — unified local quality gate (`cargo fmt`, `cargo clippy`, `cargo test`, optional `cargo deny`, plus auto-detected `apps/sahasra-desk`, `sdk/typescript`, and `benchmarks`). Supports `--fast`, `--rust-only`, and `--desk-only`.
- **`scripts/release-check.sh`** — release readiness validator checking SemVer version alignment (`0.1.0`) across `Cargo.toml` and `apps/sahasra-desk`, required governance files (`LICENSE`, `deny.toml`, `rust-toolchain.toml`), and git cleanliness (supports `--allow-dirty` and `--json`).
- **`scripts/tests/test_packaging.sh`** — automated validation suite covering scripts, plist, systemd unit, Homebrew formula, Docker manifests, Winget/Scoop/PowerShell packaging, macOS notarization assets, and `.github/workflows/release.yml`.

---

## Release Checklist Alignment

In accordance with `docs/04-project-plan-and-roadmap.md` Section 3 (Release Hygiene):

1. **SemVer & Version Alignment**: verify `0.1.0` (or the target release tag) matches across `Cargo.toml`, `apps/sahasra-desk/package.json`, `apps/sahasra-desk/src-tauri/Cargo.toml`, `apps/sahasra-desk/src-tauri/tauri.conf.json`, `packaging/homebrew/sahasra.rb`, `packaging/winget/EazyLee30.Sahasra*.yaml`, and `packaging/scoop/sahasra.json` using `./scripts/release-check.sh`.
2. **Reproducible Gates**: run `./scripts/verify-workspace.sh` and `bash scripts/tests/test_packaging.sh` prior to tagging; verify `deny.toml` enforces `Apache-2.0` compatibility (zero AGPL transitive crates).
3. **Configuration Compatibility**: keep `config.toml` and `enclave.toml` aligned with `schema_version = 1` across `0.x` releases.
4. **Signing, Checksums & SBOM**: confirm whether macOS Developer ID secrets (`APPLE_CERTIFICATE`, `APPLE_CERTIFICATE_PASSWORD`, `APPLE_SIGNING_IDENTITY`, `APPLE_ID`, `APPLE_PASSWORD`, `APPLE_TEAM_ID`) are configured in repository secrets (or document ad-hoc fallback in release notes); after `.github/workflows/release.yml` finishes, verify `checksums-sha256.txt`, `SHA256SUMS`, and `sahasra-<tag>-sbom.cdx.json` are attached and propagate the SHA-256 digests into `packaging/homebrew/sahasra.rb`, `packaging/winget/EazyLee30.Sahasra.installer.yaml`, and `packaging/scoop/sahasra.json`.
5. **Transparent Known Limits**: include measured benchmark results (when applicable) and explicit unsupported-platform/feature boundaries at the top of each GitHub Release note.
