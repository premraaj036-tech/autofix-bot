# Builds the autofix-bot binary, then ships it in a slim image alongside the linters it knows
# how to call. (Add more `apt`/`pip`/`npm install -g` lines here as more languages are wired up —
# a tool only gets used if it's actually installed in this image; otherwise that language's files
# are skipped for now, never silently mis-fixed.)
FROM rust:1-slim-bookworm AS builder
RUN apt-get update && apt-get install -y --no-install-recommends \
        pkg-config libssl-dev \
    && rm -rf /var/lib/apt/lists/*
WORKDIR /build
COPY Cargo.toml Cargo.lock* ./
COPY src ./src
RUN cargo build --release

FROM debian:bookworm-slim
RUN apt-get update && apt-get install -y --no-install-recommends \
        ca-certificates git python3-pip nodejs npm shellcheck \
    && pip install --break-system-packages ruff \
    && npm install -g eslint \
    && rm -rf /var/lib/apt/lists/*
COPY --from=builder /build/target/release/autofix-bot /usr/local/bin/autofix-bot
ENTRYPOINT ["/usr/local/bin/autofix-bot"]
