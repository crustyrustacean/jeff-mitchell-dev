# Pinned: the floating latest-rust-1 tag drifted to a newer Debian
# (glibc 2.38) than the bookworm-slim runtime (2.36) on 2026-12-05,
# producing binaries that fail at exec with GLIBC_2.38 not found.
# Bump deliberately, keeping builder and runtime on the same Debian release.
FROM lukemathwalker/cargo-chef:0.1.44-rust-1 AS chef
WORKDIR /app

FROM chef AS planner
COPY . .
RUN cargo chef prepare --recipe-path recipe.json

FROM chef AS builder
COPY --from=planner /app/recipe.json recipe.json
RUN cargo chef cook --release --recipe-path recipe.json
COPY . .
RUN cargo build --release --bin server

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
