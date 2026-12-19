# ---------------------------------------------------------------------------
# Stage 1: build the Rust binary
# ---------------------------------------------------------------------------
FROM rust:1-bookworm AS builder

WORKDIR /build

# gcc + libc6-dev for the linker; sqlx compiles a bundled SQLite, and
# reqwest is on rustls, so no OpenSSL or pkg-config dev packages are needed.
RUN apt-get update \
    && apt-get install -y --no-install-recommends gcc libc6-dev \
    && rm -rf /var/lib/apt/lists/*

# Manifests first so the dependency layer is cached across source edits.
COPY Cargo.toml Cargo.lock ./
RUN mkdir src && echo 'fn main() {}' > src/main.rs \
    && cargo fetch --locked \
    && rm -rf src

COPY src ./src
RUN cargo build --release --locked

# ---------------------------------------------------------------------------
# Stage 2: minimal runtime
# ---------------------------------------------------------------------------
FROM debian:bookworm-slim

# ffmpeg backs the transcoded stream tiers (high/medium/low); without it the
# server falls back to serving the original file. curl serves the healthcheck.
RUN apt-get update \
    && apt-get install -y --no-install-recommends ca-certificates curl ffmpeg \
    && rm -rf /var/lib/apt/lists/*

RUN addgroup --system moidify \
    && adduser --system --ingroup moidify moidify

WORKDIR /app

COPY --from=builder /build/target/release/moidify-server /usr/local/bin/moidify-server
# base_dir() resolves to the working directory when it contains static/,
# version.txt or config.json — /app satisfies that, so the frontend loads.
COPY static ./static
COPY version.txt ./version.txt

RUN mkdir -p /app/music /app/covers /app/data \
    && chown -R moidify:moidify /app

USER moidify

EXPOSE 8000
VOLUME ["/app/music", "/app/covers", "/app/data"]

ENV MOIDIFY_MUSIC_DIR=/app/music \
    MOIDIFY_COVERS_DIR=/app/covers \
    MOIDIFY_DB_PATH=/app/data/music.db \
    MOIDIFY_BIND=0.0.0.0 \
    MOIDIFY_PORT=8000

# /api/home is public, so the probe needs no credentials.
HEALTHCHECK --interval=30s --timeout=5s --start-period=15s --retries=3 \
  CMD curl -fsS "http://127.0.0.1:${MOIDIFY_PORT}/api/home" >/dev/null || exit 1

CMD ["moidify-server"]
