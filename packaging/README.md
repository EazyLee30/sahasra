# Sahasra Packaging & Service Supervision

Packaging definitions and local service templates for running **`sahasrad`** (Runtime Supervisor / Control Plane daemon) and **`sahasra`** (CLI / TUI / MCP bridge) across containers, macOS, Linux, and Homebrew.

## Packaging Targets

| Target | Path | Purpose |
| :--- | :--- | :--- |
| **Docker / Compose** | [`packaging/docker/`](./docker/README.md) | Multi-stage `cargo-chef` Rust `1.94.1` build, minimal Debian runtime (`USER 10001:10001`), hardened read-only Compose stack with `/run/sahasra` UDS volume and `/var/lib/sahasra` persistent state volume |
| **macOS `launchd`** | [`packaging/launchd/com.sahasra.daemon.plist`](./launchd/com.sahasra.daemon.plist) | Per-user LaunchAgent supervising `sahasrad` with crash restart (`KeepAlive.SuccessfulExit=false`) and `Umask` `63` (octal `0077`) |
| **Linux `systemd --user`** | [`packaging/systemd/sahasrad.service`](./systemd/sahasrad.service) | Hardened user unit enforcing `UMask=0077`, `ProtectSystem=strict`, `NoNewPrivileges=yes`, `PrivateTmp=yes`, and `Restart=on-failure` |
| **Homebrew Formula** | [`packaging/homebrew/sahasra.rb`](./homebrew/sahasra.rb) | Formula template building both `sahasra` and `sahasrad` from workspace source with a `brew services` supervision block |
| **Developer & Release Scripts** | [`scripts/`](../scripts/) | Cross-platform installer ([`install.sh`](../scripts/install.sh)), workspace quality gate ([`verify-workspace.sh`](../scripts/verify-workspace.sh)), release validator ([`release-check.sh`](../scripts/release-check.sh)), and packaging test suite ([`tests/test_packaging.sh`](../scripts/tests/test_packaging.sh)) |

---

## Local State & UDS Security Hygiene

All packaging targets preserve Sahasra's local-first security invariants (see `docs/05-mvp-specification.md` Sections 4.1 & 7.3 and `crates/sahasra-core/src/config.rs`):

- **State directory (`SAHASRA_HOME`)**: defaults to `~/.sahasra` with strict `0700` directory permissions:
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

### 5. Developer & Release Scripts (`scripts/`)

- **`scripts/install.sh`** — cross-platform macOS/Linux binary installer (`darwin-arm64`, `darwin-x86_64`, `linux-x86_64`, `linux-aarch64`) with SHA-256 verification and `--dry-run` preview mode.
- **`scripts/verify-workspace.sh`** — unified local quality gate (`cargo fmt`, `cargo clippy`, `cargo test`, optional `cargo deny`, plus auto-detected `apps/sahasra-desk`, `sdk/typescript`, and `benchmarks`). Supports `--fast`, `--rust-only`, and `--desk-only`.
- **`scripts/release-check.sh`** — release readiness validator checking SemVer version alignment (`0.1.0`) across `Cargo.toml` and `apps/sahasra-desk`, required governance files (`LICENSE`, `deny.toml`, `rust-toolchain.toml`), and git cleanliness (supports `--allow-dirty` and `--json`).
- **`scripts/tests/test_packaging.sh`** — automated validation suite covering scripts, plist, systemd unit, Homebrew formula, and Docker manifests.

---

## Release Checklist Alignment

In accordance with `docs/04-project-plan-and-roadmap.md` Section 3 (Release Hygiene):

1. **SemVer & Version Alignment**: verify `0.1.0` (or the target release tag) matches across `Cargo.toml`, `apps/sahasra-desk/package.json`, `apps/sahasra-desk/src-tauri/Cargo.toml`, `apps/sahasra-desk/src-tauri/tauri.conf.json`, and `packaging/homebrew/sahasra.rb` using `./scripts/release-check.sh`.
2. **Reproducible Gates**: run `./scripts/verify-workspace.sh` and `bash scripts/tests/test_packaging.sh` prior to tagging; verify `deny.toml` enforces `Apache-2.0` compatibility (zero AGPL transitive crates).
3. **Configuration Compatibility**: keep `config.toml` and `enclave.toml` aligned with `schema_version = 1` across `0.x` releases.
4. **Transparent Known Limits**: include measured benchmark results (when applicable) and explicit unsupported-platform/feature boundaries at the top of each GitHub Release note, and update `packaging/homebrew/sahasra.rb`'s `sha256` alongside published `SHA256SUMS`.
