# Builder and runtime are deliberately on the same Debian release
# (bookworm): Debian stable freezes its glibc ABI, so a binary built
# here can never fail to exec on the runtime stage. This file used to
# pull lukemathwalker/cargo-chef:latest-rust-1; on 2026-12-05 that
# floating tag drifted to a newer Debian (glibc 2.38) and release v17
# crashed at start with GLIBC_2.38 not found, while the frozen
# 0.1.44-rust-1 tag turned out too old to parse edition fields at all.
# The manifest-stub pattern below gives the same dependency-layer
# caching cargo-chef provided, with no third-party image in the chain.
FROM rust:1-bookworm AS builder
WORKDIR /app

# Cache the dependency build: compile against stub sources first so the
# expensive layer only rebuilds when Cargo.toml / Cargo.lock change.
# The binary target lives at src/bin/main.rs (declared in Cargo.toml), and
# the browser_probe example is declared too, so both need a stub: Cargo
# validates every declared target's path against the manifest before it
# builds anything, and refuses if one is missing.
COPY Cargo.toml Cargo.lock ./
RUN mkdir -p src/bin examples && \
    echo "pub fn stub() {}" > src/lib.rs && \
    echo "fn main() {}" > src/bin/main.rs && \
    echo "fn main() {}" > examples/browser_probe.rs && \
    cargo build --release --bin server && \
    rm -rf src examples

# Build the real crate on top of the cached dependency artifacts.
COPY . .
RUN touch src/lib.rs src/bin/main.rs && cargo build --release --bin server

FROM debian:bookworm-slim AS runtime
WORKDIR /app

RUN apt-get update -y \
    && apt-get install -y --no-install-recommends ca-certificates \
    && apt-get autoremove -y \
    && apt-get clean -y \
    && rm -rf /var/lib/apt/lists/*

COPY --from=builder /app/target/release/server server
COPY configuration configuration
COPY templates templates
COPY static static

ENV APP_ENVIRONMENT=production
EXPOSE 8000

ENTRYPOINT ["./server"]
