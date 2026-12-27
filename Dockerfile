# Builds the autofix-bot binary, then ships it in a slim image alongside the linters it knows
# how to call. (Add more install steps here as more languages are wired up — a tool only gets
# used if it's actually installed in this image; otherwise that language's files are skipped,
# never silently mis-fixed.)
#
# Not installed here, on purpose: a C# linter needs the full .NET SDK, and a Swift linter needs
# the Swift toolchain — both are hundreds of MB to several GB and would turn this into a very
# different (and very slow to build) image. Those two languages stay registered in
# src/linters.rs but are simply skipped at runtime (same as any tool that isn't installed).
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
# golangci-lint needs a writable Go cache/path — make sure these are set and owned by whoever
# runs the container, instead of relying on a possibly-missing/unwritable default $HOME.
ENV GOPATH=/tmp/go \
    GOCACHE=/tmp/go-cache
RUN apt-get update && apt-get install -y --no-install-recommends \
        ca-certificates curl git \
        python3-pip nodejs npm \
        shellcheck \
        golang-go \
        default-jre-headless checkstyle \
        clang-tidy \
        ruby ruby-dev build-essential \
        php-cli php-xml \
    && pip install --break-system-packages ruff \
    && npm install -g eslint stylelint stylelint-config-standard \
    && gem install rubocop --no-document \
    # golangci-lint: official install script. Pinned to a specific version (not "latest") —
    # letting it auto-detect the latest release hit a known flaky checksum-verification race
    # in the install script when the release's checksum file lags its binary on GitHub's CDN.
    && curl -fsSL https://raw.githubusercontent.com/golangci/golangci-lint/master/install.sh \
        | sh -s -- -b /usr/local/bin v1.61.0 \
    # PHP_CodeSniffer: ships as standalone .phar files, no package manager needed.
    && curl -fsSL -o /usr/local/bin/phpcs https://github.com/PHPCSStandards/PHP_CodeSniffer/releases/latest/download/phpcs.phar \
    && curl -fsSL -o /usr/local/bin/phpcbf https://github.com/PHPCSStandards/PHP_CodeSniffer/releases/latest/download/phpcbf.phar \
    && chmod +x /usr/local/bin/phpcs /usr/local/bin/phpcbf \
    # ktlint: standalone executable jar from its GitHub releases.
    && curl -fsSL -o /usr/local/bin/ktlint https://github.com/pinterest/ktlint/releases/latest/download/ktlint \
    && chmod +x /usr/local/bin/ktlint \
    && rm -rf /var/lib/apt/lists/*
# Sanity-check that golangci-lint actually installed and runs — it's gone missing/broken at
# runtime before with no build-time signal, so fail the build loudly here instead if it's bad.
RUN golangci-lint --version
# Small default configs for linters that refuse to run at all without one (ESLint, stylelint,
# checkstyle). Used only as a fallback — see the comment on each entry in src/linters.rs.
COPY configs /opt/lint-configs
# Bring over the Rust toolchain (cargo + clippy) from the builder stage, so .rs files can be linted too.
COPY --from=builder /usr/local/cargo /usr/local/cargo
COPY --from=builder /usr/local/rustup /usr/local/rustup
ENV RUSTUP_HOME=/usr/local/rustup \
    CARGO_HOME=/usr/local/cargo \
    PATH=/usr/local/cargo/bin:$PATH
COPY --from=builder /build/target/release/autofix-bot /usr/local/bin/autofix-bot
ENTRYPOINT ["/usr/local/bin/autofix-bot"]