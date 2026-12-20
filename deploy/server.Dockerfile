# syntax=docker/dockerfile:1
FROM rust:1-bookworm AS builder
WORKDIR /build
COPY server/Cargo.toml server/Cargo.lock ./
COPY server/src ./src
COPY server/migrations ./migrations
COPY agent-runtime/protocol /agent-runtime/protocol
COPY contracts /contracts
RUN cargo build --locked --release --bin nexora-api --bin nexora-worker --bin nexora-runner

FROM docker:27-cli AS docker-cli

FROM debian:bookworm-slim AS runtime
RUN apt-get update \
    && apt-get install -y --no-install-recommends ca-certificates curl git \
    && rm -rf /var/lib/apt/lists/* \
    && useradd --system --uid 10001 --create-home nexora \
    && mkdir -p /data/nexora-git \
    && chown -R nexora:nexora /data
WORKDIR /app
COPY --from=builder \
    /build/target/release/nexora-api \
    /build/target/release/nexora-worker \
    /build/target/release/nexora-runner \
    /usr/local/bin/
COPY --from=docker-cli /usr/local/bin/docker /usr/local/bin/docker
USER nexora
EXPOSE 3000
ENTRYPOINT ["nexora-api"]
