# syntax=docker/dockerfile:1
# Two variants (docker compose picks one via UPDATER_TARGET):
#   slim (default) — downloads ready CI builds from GitHub Releases, ~10 MB
#   full           — additionally builds remnanode-lite locally (Go + git + upx)

# --- static Rust binary (musl) ---
FROM rust:1-alpine AS rust
RUN apk add --no-cache musl-dev
WORKDIR /src
COPY Cargo.toml Cargo.lock ./
# Cache dependencies separately from sources
RUN mkdir src && echo 'fn main(){}' > src/main.rs && cargo build --release --locked && rm -rf src
COPY src ./src
RUN touch src/main.rs && cargo build --release --locked \
    && ./target/release/remnago-updater --version

# --- full: local builds possible ---
FROM golang:1.26-alpine AS full
RUN apk add --no-cache git upx curl ca-certificates tzdata \
    && upx --version | head -n1
COPY --from=rust /src/target/release/remnago-updater /usr/local/bin/remnago-updater
ENV OUTPUT_DIR=/opt/remnago \
    WORK_DIR=/var/tmp/remnago-build \
    GOTOOLCHAIN=auto
VOLUME ["/opt/remnago"]
HEALTHCHECK --interval=30s --timeout=5s --start-period=15m --retries=3 \
    CMD ["remnago-updater", "--health"]
ENTRYPOINT ["remnago-updater"]

# --- slim: download only (last stage = default for a plain `docker build`) ---
FROM alpine:3.22 AS slim
RUN apk add --no-cache tzdata
COPY --from=rust /src/target/release/remnago-updater /usr/local/bin/remnago-updater
ENV OUTPUT_DIR=/opt/remnago \
    WORK_DIR=/var/tmp/remnago-build \
    BUILD_SOURCE=download
VOLUME ["/opt/remnago"]
HEALTHCHECK --interval=30s --timeout=5s --start-period=5m --retries=3 \
    CMD ["remnago-updater", "--health"]
ENTRYPOINT ["remnago-updater"]
