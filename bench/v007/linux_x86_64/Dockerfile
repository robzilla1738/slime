# syntax=docker/dockerfile:1
FROM --platform=linux/amd64 ubuntu:24.04

ENV DEBIAN_FRONTEND=noninteractive
ENV RUSTUP_HOME=/usr/local/rustup \
    CARGO_HOME=/usr/local/cargo \
    PATH="/usr/lib/llvm-23/bin:/usr/local/cargo/bin:/usr/local/bin:${PATH}"

ARG RUST_VERSION=1.100.1
ARG NODE_VERSION=24.24.0
ARG NODE_SHA256=e18f625c59096773a08eabc889e41a9b44a265478ca3ad36441b66f8216dde17

RUN apt-get update && apt-get install -y --no-install-recommends \
    binutils \
    binaryen \
    build-essential \
    ca-certificates \
    curl \
    gdb \
    git \
    gnupg \
    gzip \
    libdeflate-dev \
    libgtk-3-dev \
    libsqlite3-dev \
    libssl-dev \
    libx11-dev \
    lsb-release \
    openssl \
    pkg-config \
    python3 \
    spirv-tools \
    sqlite3 \
    tar \
    wabt \
    xvfb \
    xz-utils \
    && CODENAME="$(lsb_release -cs)" \
    && curl -fsSL https://apt.llvm.org/llvm-snapshot.gpg.key | gpg --batch --yes --dearmor -o /usr/share/keyrings/llvm-23.gpg \
    && echo "deb [signed-by=/usr/share/keyrings/llvm-23.gpg] https://apt.llvm.org/${CODENAME}/ llvm-toolchain-${CODENAME}-23 main" > /etc/apt/sources.list.d/llvm-23.list \
    && apt-get update \
    && apt-get install -y --no-install-recommends \
        clang-23 \
        libclang-rt-23-dev \
        lld-23 \
        llvm-23 \
    && rm -rf /var/lib/apt/lists/*

RUN curl -fsSL "https://nodejs.org/dist/v${NODE_VERSION}/node-v${NODE_VERSION}-linux-x64.tar.xz" -o /tmp/node.tar.xz \
    && echo "${NODE_SHA256}  /tmp/node.tar.xz" | sha256sum -c - \
    && tar -xJf /tmp/node.tar.xz -C /usr/local --strip-components=1 \
    && rm -f /tmp/node.tar.xz

RUN apt-get update \
    && curl -fsSL https://dl.google.com/linux/direct/google-chrome-stable_current_amd64.deb -o /tmp/chrome.deb \
    && apt-get install -y --no-install-recommends /tmp/chrome.deb \
    && rm -f /tmp/chrome.deb \
    && rm -rf /var/lib/apt/lists/*

RUN curl -fsSL https://sh.rustup.rs -o /tmp/rustup-init.sh \
    && sh /tmp/rustup-init.sh -y --no-modify-path \
        --profile minimal \
        --default-toolchain "${RUST_VERSION}" \
        -c clippy \
        -t wasm32-unknown-unknown \
    && rm -f /tmp/rustup-init.sh \
    && chmod -R a+rX "${RUSTUP_HOME}" "${CARGO_HOME}"

RUN set -eux; \
    test "$(uname -m)" = "x86_64"; \
    rustc --version | grep -F "rustc ${RUST_VERSION} "; \
    cargo --version; \
    rustup target list --installed | grep -Fx "wasm32-unknown-unknown"; \
    llc --version | grep -q "LLVM version 23\."; \
    clang --version | grep -q "version 23\."; \
    ld.lld --version | grep -q "LLD 23\."; \
    wasm-ld --version | grep -q "LLD 23\."; \
    python3 --version; \
    node --version | grep -Fx "v${NODE_VERSION}"; \
    google-chrome --version; \
    openssl version; \
    strip --version | head -n 1; \
    nm --version | head -n 1; \
    ldd --version | head -n 1; \
    sqlite3 --version \
    && useradd -m -s /bin/bash qual \
    && mkdir -p /work \
    && chown qual:qual /work

WORKDIR /work
