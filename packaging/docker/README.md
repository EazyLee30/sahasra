# Sahasra Docker Packaging

Containerized deployment assets for the Sahasra Runtime Supervisor / Control Plane daemon (`sahasrad`) and CLI (`sahasra`).

## Files

| File | Purpose |
| :--- | :--- |
| `Dockerfile` | 4-stage `cargo-chef` (`chef` -> `planner` -> `builder` -> `runtime`) build on `rust:1.94.1-slim-bookworm` targeting a hardened, non-root `debian:bookworm-slim` runtime. |
| `docker-compose.yml` | Hardened Compose stack with read-only rootfs, dropped Linux capabilities, shared UDS socket volume (`/run/sahasra`), and persistent vault/state volume (`/var/lib/sahasra`). |
| `.dockerignore` | Build-context ignore rules excluding `target/`, `.git/`, desktop GUI artifacts, docs, benchmarks, and temporary files while preserving `Cargo.toml`, `Cargo.lock`, `rust-toolchain.toml`, and `crates/`. |

---

## Building from Repository Root

Run all Docker builds with the **repository root** as the build context:

```sh
docker build -f packaging/docker/Dockerfile -t sahasra:0.1.0 .
```

### `.dockerignore` Build Context Note

Docker BuildKit resolves ignore rules in this order when invoked with `-f packaging/docker/Dockerfile`:

1. `<dockerfile>.dockerignore` (i.e. `packaging/docker/Dockerfile.dockerignore`)
2. `<context>/.dockerignore` (repository root `.dockerignore`)

Docker does **not** automatically read `packaging/docker/.dockerignore`. Although `packaging/docker/Dockerfile` only `COPY`s `Cargo.toml`, `Cargo.lock`, `rust-toolchain.toml`, and `crates/` (so excluded directories never enter image layers), copying or symlinking `packaging/docker/.dockerignore` avoids uploading `target/`, `.git/`, and `node_modules/` into the daemon build context:

```sh
# Option A: temporary symlink at repo root before `docker build`
ln -sf packaging/docker/.dockerignore .dockerignore
docker build -f packaging/docker/Dockerfile -t sahasra:0.1.0 .
rm -f .dockerignore

# Option B: BuildKit Dockerfile-specific ignore path
cp packaging/docker/.dockerignore packaging/docker/Dockerfile.dockerignore
docker build -f packaging/docker/Dockerfile -t sahasra:0.1.0 .
rm -f packaging/docker/Dockerfile.dockerignore
```

---

## Running with Docker Compose

Start the hardened `sahasrad` service from the repository root:

```sh
docker compose -f packaging/docker/docker-compose.yml up -d --build
```

Inspect service health and logs:

```sh
docker compose -f packaging/docker/docker-compose.yml ps
docker compose -f packaging/docker/docker-compose.yml logs -f sahasrad
```

Verify the UDS control plane directly inside the container:

```sh
docker compose -f packaging/docker/docker-compose.yml exec sahasrad \
  curl --unix-socket /run/sahasra/sahasrad.sock -fsS http://localhost/v1/health
```

Run the bundled `sahasra` CLI against the running daemon:

```sh
docker compose -f packaging/docker/docker-compose.yml exec sahasrad sahasra --help
```

Stop the stack (preserving named volumes):

```sh
docker compose -f packaging/docker/docker-compose.yml down
```

---

## Hardened Read-Only Rootfs `docker run` Example

The runtime image supports an immutable root filesystem (`--read-only`) with a bounded `noexec,nosuid` `/tmp` tmpfs and all Linux capabilities dropped:

```sh
docker volume create sahasra_run
docker volume create sahasra_data

docker run -d \
  --name sahasrad \
  --read-only \
  --tmpfs /tmp:rw,noexec,nosuid,size=64m \
  --cap-drop=ALL \
  --security-opt=no-new-privileges:true \
  --init \
  --restart unless-stopped \
  --user 10001:10001 \
  -e RUST_LOG=info \
  -v sahasra_run:/run/sahasra \
  -v sahasra_data:/var/lib/sahasra \
  sahasra:0.1.0
```

Verify container health status:

```sh
docker inspect --format '{{.State.Health.Status}}' sahasrad
```

---

## Security Posture: UDS `0600` & UID `10001`

- **Non-root runtime**: The image creates a dedicated system user and group `sahasra` with fixed `UID=10001` and `GID=10001` (`USER 10001:10001`). Binaries in `/usr/local/bin` are owned by `root:root` (`0755`) so the runtime process cannot modify them.
- **Zero TCP exposure by default**: In accordance with `docs/05-mvp-specification.md` (Section 4.1), `sahasrad` serves its HTTP/1.1 + WebSocket control plane exclusively over a Unix Domain Socket (`/run/sahasra/sahasrad.sock`). No TCP ports are published.
- **Strict directory and socket permissions**:
  - `/run/sahasra` (socket directory) and `/var/lib/sahasra` (`SAHASRA_HOME` storing `config.toml`, `state.db`, `sahasrad.pid`, `license.key`, and `enclaves/`) are initialized with owner `10001:10001` and mode `0700`.
  - The container entrypoint executes `umask 0077 && exec /usr/local/bin/sahasrad "$@"` so `sahasrad.sock` is created with strict `0600` (`srw-------`) permissions and SQLite WAL / checkpoint files remain private to UID `10001`.
- **Sidecar and host UDS access**:
  - **Sidecar pattern (recommended)**: Mount the `sahasra_run` named volume at `/run/sahasra` in a sidecar container running as `user: "10001:10001"` and set `SAHASRA_SOCKET=/run/sahasra/sahasrad.sock`.
  - **Host bind-mount pattern**: Pre-create a host directory with `chown 10001:10001` and `chmod 0700`, then mount it at `/run/sahasra:rw`. Do **not** relax permissions with `chmod 0777` or `0666`.
- **Secrets & licensing**: Pass runtime credentials such as `SAHASRA_LICENSE_KEY`, `SAHASRA_LICENSE_FILE`, or `SAHASRA_MASTER_KEY` via runtime environment variables or Docker secrets—never bake secrets into the image.

---

## Optional Chromium (`SAHASRA_CHROMIUM_BIN`)

The base `debian:bookworm-slim` runtime image intentionally omits Chromium to keep the control-plane footprint minimal and hardened.

If you need `sahasrad` to launch `full` engine Chromium Browser Hands inside the same container, build a thin derived image that installs Chromium and sets `SAHASRA_CHROMIUM_BIN`:

```dockerfile
FROM sahasra:0.1.0

USER root
RUN apt-get update \
    && apt-get install -y --no-install-recommends \
        chromium \
        fonts-liberation \
    && rm -rf /var/lib/apt/lists/*

ENV SAHASRA_CHROMIUM_BIN=/usr/bin/chromium

USER 10001:10001
```

Operational notes when running Chromium inside containers:

- Allocate adequate shared memory (`--shm-size=1g` or `shm_size: "1gb"` in Compose) to prevent Chromium tab crashes on `/dev/shm`.
- Alternatively, configure `chromium_bin = "/usr/bin/chromium"` in `/var/lib/sahasra/config.toml` (overridden by `SAHASRA_CHROMIUM_BIN` when set).
- If Chromium requires additional writable runtime paths under `--read-only`, provide a bounded `tmpfs` (e.g. `/tmp` and `/dev/shm`) rather than removing `--read-only` or running as root.
