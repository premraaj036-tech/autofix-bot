# Builds the autofix-bot binary, then ships it in a slim image alongside the linters it knows
# how to call. (Add more `apt`/`pip`/`npm install -g` lines here as more languages are wired up —
# a tool only gets used if it's actually installed in this image; otherwise that language's files
# are skipped for now, never silently mis-fixed.)
FROM rust:1-slim-bookworm AS builder
RUN apt-get update && apt-get install -y --no-install-recommends \
        pkg-config libssl-dev \
    && rm -rf /var/lib/apt/lists/*
# The slim Rust image doesn't ship clippy by default — install it explicitly so the final image
# (which copies this toolchain) can actually run `cargo clippy` on Rust files it's asked to check.
RUN rustup component add clippy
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
# Bring over the Rust toolchain (cargo + clippy) from the builder stage, so .rs files can be linted too.
COPY --from=builder /usr/local/cargo /usr/local/cargo
COPY --from=builder /usr/local/rustup /usr/local/rustup
ENV RUSTUP_HOME=/usr/local/rustup \
    CARGO_HOME=/usr/local/cargo \
    PATH=/usr/local/cargo/bin:$PATH
COPY --from=builder /build/target/release/autofix-bot /usr/local/bin/autofix-bot
ENTRYPOINT ["/usr/local/bin/autofix-bot"]
