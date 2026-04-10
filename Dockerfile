# syntax=docker/dockerfile:1.7

# ---- Stage 1: build the Rust IRC bridge ----
# Bullseye glibc 2.31 < Jammy glibc 2.35, so the binary built here runs on
# the Playwright runtime image below.
FROM rust:1-bullseye AS rust-builder

WORKDIR /build

# Cache dependency builds first.
COPY Cargo.toml Cargo.lock ./
RUN mkdir src && echo "fn main() {}" > src/main.rs && \
    cargo build --release && \
    rm -rf src target/release/discord_rela target/release/deps/discord_rela*

# Now the real source.
COPY src ./src
RUN cargo build --release && \
    strip target/release/discord_rela


# ---- Stage 2: runtime ----
# Microsoft's official Playwright base image. Multi-arch (amd64 + arm64),
# Ubuntu Jammy under the hood, with Node, Chromium, and all the system
# libraries Chromium needs already installed.
FROM mcr.microsoft.com/playwright:v1.55.0-jammy

# tini for proper signal handling and zombie reaping under PID 1.
RUN apt-get update && \
    apt-get install -y --no-install-recommends tini && \
    rm -rf /var/lib/apt/lists/*

# Install Node service dependencies in their own layer for caching.
WORKDIR /app/discord_rela_browser
COPY discord_rela_browser/package.json discord_rela_browser/package-lock.json* ./
RUN npm install --omit=dev --no-audit --no-fund

# Copy the rest of the Node service.
COPY discord_rela_browser/index.js ./
COPY discord_rela_browser/src ./src
COPY discord_rela_browser/inject ./inject

# Copy the Rust binary built in stage 1.
COPY --from=rust-builder /build/target/release/discord_rela /usr/local/bin/discord_rela

# Entrypoint script: starts the Node service in the background, waits for
# its socket to appear, then execs the Rust binary which becomes the
# foreground process. tini reaps everything.
COPY docker/entrypoint.sh /entrypoint.sh
RUN chmod +x /entrypoint.sh

# Volume mount for config.toml, state.toml, and chrome-profile/
VOLUME ["/data"]

# Plain-text IRC for the DOS / vintage client.
EXPOSE 6667

ENV DISCORD_RELA_PROFILE=/data/chrome-profile \
    DISCORD_RELA_SOCKET=/tmp/discord_rela.sock \
    RUST_LOG=discord_rela=info

ENTRYPOINT ["/usr/bin/tini", "--", "/entrypoint.sh"]
