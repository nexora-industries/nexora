# syntax=docker/dockerfile:1
FROM rust:1-bookworm AS builder
WORKDIR /build
COPY server/Cargo.toml server/Cargo.lock ./
COPY server/src ./src
COPY server/migrations ./migrations
COPY contracts /contracts
RUN cargo build --locked --release --bin nexora-api --bin nexora-worker --bin nexora-runner

FROM debian:bookworm-slim AS runtime
RUN apt-get update \
    && apt-get install -y --no-install-recommends ca-certificates \
    && rm -rf /var/lib/apt/lists/* \
    && useradd --system --uid 10001 --create-home nexora
WORKDIR /app
COPY --from=builder \
    /build/target/release/nexora-api \
    /build/target/release/nexora-worker \
    /build/target/release/nexora-runner \
    /usr/local/bin/
USER nexora
EXPOSE 3000
ENTRYPOINT ["nexora-api"]
