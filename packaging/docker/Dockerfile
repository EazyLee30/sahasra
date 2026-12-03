# syntax=docker/dockerfile:1

# ==============================================================================
# Sahasra Runtime Supervisor / Control Plane (`sahasrad`) & CLI (`sahasra`)
#
# Multi-stage cargo-chef build targeting a minimal, non-root Debian slim runtime.
#
# Build from the repository root:
#   docker build -f packaging/docker/Dockerfile -t sahasra:1.2.0 .
#
# Recommended hardened read-only rootfs run:
#   docker run -d --name sahasrad \
#     --read-only \
#     --tmpfs /tmp:rw,noexec,nosuid,size=64m \
#     --cap-drop=ALL \
#     --security-opt=no-new-privileges:true \
#     --init \
#     --user 10001:10001 \
#     -v sahasra_run:/run/sahasra \
#     -v sahasra_data:/var/lib/sahasra \
#     sahasra:1.2.0
# ==============================================================================

# ------------------------------------------------------------------------------
# Stage 1: chef — Rust 1.94.1 toolchain + cargo-chef dependency cache tooling
# ------------------------------------------------------------------------------
FROM rust:1.94.1-slim-bookworm AS chef

ENV CARGO_TERM_COLOR=always

RUN apt-get update \
    && apt-get install -y --no-install-recommends \
        ca-certificates \
        pkg-config \
    && rm -rf /var/lib/apt/lists/* \
    && cargo install cargo-chef --locked

WORKDIR /app

# ------------------------------------------------------------------------------
# Stage 2: planner — compute Cargo dependency recipe for Docker layer caching
# ------------------------------------------------------------------------------
FROM chef AS planner

COPY Cargo.toml Cargo.lock rust-toolchain.toml ./
COPY crates ./crates

RUN cargo chef prepare --recipe-path recipe.json

# ------------------------------------------------------------------------------
# Stage 3: builder — compile cached dependencies, then build release binaries
# ------------------------------------------------------------------------------
FROM chef AS builder

COPY rust-toolchain.toml ./
COPY --from=planner /app/recipe.json recipe.json

# Cook third-party dependencies in a cached layer before copying crate sources.
RUN cargo chef cook --release --locked --recipe-path recipe.json

COPY Cargo.toml Cargo.lock ./
COPY crates ./crates

RUN cargo build --release --locked --bin sahasrad --bin sahasra \
    && strip /app/target/release/sahasrad /app/target/release/sahasra

# ------------------------------------------------------------------------------
# Stage 4: runtime — minimal non-root Debian bookworm-slim image
# ------------------------------------------------------------------------------
FROM debian:bookworm-slim AS runtime

ARG SAHASRA_VERSION=1.2.0

LABEL org.opencontainers.image.title="Sahasra Control Plane (sahasrad)" \
      org.opencontainers.image.description="Sahasra local-first agent web runtime supervisor / control plane daemon (UDS HTTP/WS) and CLI" \
      org.opencontainers.image.version="${SAHASRA_VERSION}" \
      org.opencontainers.image.source="https://github.com/EazyLee30/sahasra" \
      org.opencontainers.image.url="https://github.com/EazyLee30/sahasra" \
      org.opencontainers.image.licenses="Apache-2.0" \
      org.opencontainers.image.vendor="Sahasra"

# Minimal runtime packages: TLS trust roots + curl for UDS /v1/health probes.
# Zero root privileges at runtime; Chromium is intentionally excluded from the
# base control-plane image (see packaging/docker/README.md for SAHASRA_CHROMIUM_BIN).
RUN apt-get update \
    && apt-get install -y --no-install-recommends \
        ca-certificates \
        curl \
    && rm -rf /var/lib/apt/lists/* \
    && groupadd --gid 10001 --system sahasra \
    && useradd --uid 10001 --gid 10001 --system --home-dir /var/lib/sahasra --shell /usr/sbin/nologin sahasra \
    && install -d -o 10001 -g 10001 -m 0700 /run/sahasra /var/lib/sahasra

COPY --from=builder --chown=root:root --chmod=0755 /app/target/release/sahasrad /usr/local/bin/sahasrad
COPY --from=builder --chown=root:root --chmod=0755 /app/target/release/sahasra /usr/local/bin/sahasra

ENV SAHASRA_HOME=/var/lib/sahasra \
    SAHASRA_SOCKET=/run/sahasra/sahasrad.sock \
    RUST_LOG=info

# Declare mount points after setting 10001:10001 (0700) ownership so freshly
# initialized Docker named volumes inherit the hardened permissions.
# Supports `--read-only --tmpfs /tmp:rw,noexec,nosuid,size=64m` at runtime.
VOLUME ["/run/sahasra", "/var/lib/sahasra"]

WORKDIR /var/lib/sahasra

USER 10001:10001

HEALTHCHECK --interval=15s --timeout=3s --start-period=5s --retries=3 \
    CMD curl --unix-socket "${SAHASRA_SOCKET:-/run/sahasra/sahasrad.sock}" -fsS http://localhost/v1/health || exit 1

# Enforce umask 0077 before exec so the UDS socket in /run/sahasra is strictly
# created with 0600 permissions and runtime state in /var/lib/sahasra stays 0700/0600.
ENTRYPOINT ["/bin/sh", "-c", "umask 0077 && exec /usr/local/bin/sahasrad \"$@\"", "--"]
CMD []
