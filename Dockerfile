# Multi-stage Dockerfile for IceAge (`iceage`)
# Builds the React/Vite/TypeScript Web UI, compiles the single Rust `iceage`
# binary with embedded SPA assets, and packages runtime tools + starter plugins.

# -----------------------------------------------------------------------------
# Stage 1: Build React / Vite / TypeScript Web UI (`web/dist`)
# -----------------------------------------------------------------------------
FROM node:20-alpine AS web-builder
WORKDIR /build/web

COPY web/package*.json ./
RUN npm ci

COPY web/ .
RUN npm run build

# -----------------------------------------------------------------------------
# Stage 2: Build single Rust `iceage` binary with embedded `web/dist`
# -----------------------------------------------------------------------------
FROM rust:1-bookworm AS rust-builder
RUN apt-get update \
    && apt-get install -y --no-install-recommends \
        protobuf-compiler \
        pkg-config \
        libssl-dev \
    && rm -rf /var/lib/apt/lists/*

WORKDIR /build
COPY Cargo.toml Cargo.lock* ./
COPY crates ./crates
COPY --from=web-builder /build/web/dist ./web/dist

RUN cargo build --release --bin iceage

# -----------------------------------------------------------------------------
# Stage 3: Minimal runtime image with CLI tools + starter plugins
# -----------------------------------------------------------------------------
FROM debian:bookworm-slim AS runtime
RUN apt-get update \
    && apt-get install -y --no-install-recommends \
        ca-certificates \
        git \
        python3 \
        nodejs \
        bash \
    && rm -rf /var/lib/apt/lists/*

WORKDIR /app

COPY --from=rust-builder /build/target/release/iceage /usr/local/bin/iceage
COPY plugins ./plugins

RUN chmod +x /app/plugins/dbt-iceage/run.py \
    && mkdir -p /var/lib/iceage

ENV ICEAGE_BIND=0.0.0.0:18095
ENV ICEAGE_DATA_DIR=/var/lib/iceage
ENV ICEAGE_PLUGINS_DIR=/app/plugins

EXPOSE 18095

ENTRYPOINT ["iceage", "serve"]
