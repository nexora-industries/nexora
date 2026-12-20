# syntax=docker/dockerfile:1
# Build context: agent-runtime/  (docker build -f runtime/Dockerfile .)
FROM rust:1-bookworm AS builder
WORKDIR /build
COPY Cargo.toml Cargo.lock ./
COPY protocol ./protocol
COPY runtime ./runtime
COPY mock-manager ./mock-manager
RUN cargo build --locked --release -p nexora-agent-runtime

FROM ghcr.io/astral-sh/uv:0.9.18 AS uv

FROM debian:bookworm-slim AS runtime
ARG TARGETARCH
ARG DEBIAN_MIRROR=http://deb.debian.org
RUN set -eux; \
    apt-get -o Acquire::Retries=5 update; \
    apt-get -o Acquire::Retries=5 install -y --no-install-recommends ca-certificates; \
    if [ "${DEBIAN_MIRROR}" != "http://deb.debian.org" ]; then \
        sed -i "s|http://deb.debian.org|${DEBIAN_MIRROR}|g" /etc/apt/sources.list.d/debian.sources; \
        apt-get -o Acquire::Retries=5 update; \
    fi; \
    apt-get -o Acquire::Retries=5 install -y --no-install-recommends \
        curl \
        git \
        git-lfs \
        gnupg \
        jq \
        openssh-client \
        python3 \
        python3-pip \
        python3-venv \
        ripgrep \
        unzip \
        wget \
        zip; \
    if [ "${TARGETARCH:-$(dpkg --print-architecture)}" = "amd64" ]; then \
        install -m 0755 -d /etc/apt/keyrings; \
        curl -fsSL https://dl.google.com/linux/linux_signing_key.pub \
            -o /tmp/google-chrome-signing-key.pub; \
        gpg --dearmor --yes \
            -o /etc/apt/keyrings/google-chrome.gpg \
            /tmp/google-chrome-signing-key.pub; \
        chmod a+r /etc/apt/keyrings/google-chrome.gpg; \
        echo "deb [arch=amd64 signed-by=/etc/apt/keyrings/google-chrome.gpg] https://dl.google.com/linux/chrome/deb/ stable main" \
            > /etc/apt/sources.list.d/google-chrome.list; \
        apt-get -o Acquire::Retries=5 update; \
        apt-get -o Acquire::Retries=5 install -y --no-install-recommends \
            fonts-liberation \
            fonts-noto-cjk \
            google-chrome-stable; \
    fi; \
    git lfs install --system; \
    rm -rf /var/lib/apt/lists/* /tmp/*; \
    useradd --system --uid 10001 --create-home nexora; \
    mkdir -p /workspace; \
    chown -R nexora:nexora /workspace
COPY --from=uv /uv /uvx /usr/local/bin/
COPY --from=builder /build/target/release/nexora-agent-runtime /usr/local/bin/nexora-agent-runtime
USER 10001
ENV NEXORA_WORKSPACE_DIR=/workspace \
    PYTHONUNBUFFERED=1 \
    PIP_CACHE_DIR=/tmp/pip-cache \
    UV_CACHE_DIR=/tmp/uv-cache
WORKDIR /workspace
ENTRYPOINT ["/usr/local/bin/nexora-agent-runtime"]
