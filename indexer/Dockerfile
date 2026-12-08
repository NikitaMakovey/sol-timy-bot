# syntax=docker/dockerfile:1
# timy-indexer — multi-stage build. Build context: ./indexer (see docker-compose.yml).
#
#   docker build -t timy-indexer indexer/
#
# Stage 1 compiles the release binary with the repo's pinned toolchain (mise.toml:
# rust 1.100.1). Migrations are embedded at compile time (sqlx::migrate!) and applied
# on start, so the runtime image only needs the binary and CA roots (rustls).

ARG RUST_VERSION=1.100.1

FROM rust:${RUST_VERSION}-slim-bookworm AS build
WORKDIR /src
# ring / zstd-sys need a C toolchain; the slim image ships gcc + libc6-dev already.
COPY Cargo.toml Cargo.lock ./
COPY src ./src
COPY migrations ./migrations
# Cache the registry and target dir across builds; copy the binary out of the
# cache mount inside the same RUN.
RUN --mount=type=cache,target=/usr/local/cargo/registry \
    --mount=type=cache,target=/usr/local/cargo/git \
    --mount=type=cache,target=/src/target \
    cargo build --release --locked --bin timy-indexer \
 && install -D -m 0755 target/release/timy-indexer /out/timy-indexer

FROM debian:bookworm-slim AS runtime
RUN apt-get update \
 && apt-get install -y --no-install-recommends ca-certificates curl \
 && rm -rf /var/lib/apt/lists/* \
 && useradd --system --uid 10001 --no-create-home indexer
COPY --from=build /out/timy-indexer /usr/local/bin/timy-indexer
USER indexer
ENV LISTEN_ADDR=0.0.0.0:8790 \
    LOG_FORMAT=json \
    RUST_LOG=info,timy_indexer=info
EXPOSE 8790
# /health answers 503 when Postgres is unreachable.
HEALTHCHECK --interval=15s --timeout=5s --start-period=20s --retries=5 \
  CMD curl -fsS http://127.0.0.1:8790/health >/dev/null || exit 1
# SIGTERM → graceful shutdown (in-flight signature / webhook batch completes, 30 s grace).
STOPSIGNAL SIGTERM
ENTRYPOINT ["/usr/local/bin/timy-indexer"]
