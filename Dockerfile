ARG WORKDIR=/opt/taraxa
ARG RUST_TOOLCHAIN=1.100.0

FROM ubuntu:24.04@sha256:e3f92abc0967a6c19d0dfa2d55838833e947b9d74edbcb0113e48535ad4be12a AS cargo-tools
ARG RUST_TOOLCHAIN
ENV DEBIAN_FRONTEND=noninteractive
RUN apt-get update && apt-get install -y --no-install-recommends \
    build-essential ca-certificates clang-18 cmake curl git libclang-18-dev m4 pkg-config \
    && rm -rf /var/lib/apt/lists/* \
    && curl -fsSL --retry 3 https://sh.rustup.rs -o /tmp/rustup-init.sh \
    && sh /tmp/rustup-init.sh -y --profile minimal --default-toolchain "$RUST_TOOLCHAIN" \
    && rm /tmp/rustup-init.sh
ENV PATH="/root/.cargo/bin:${PATH}"

FROM cargo-tools AS development
RUN apt-get update && apt-get install -y --no-install-recommends python3 python3-venv ripgrep \
    && rm -rf /var/lib/apt/lists/* \
    && rustup component add clippy rustfmt

FROM cargo-tools AS payload
ARG WORKDIR
WORKDIR $WORKDIR
COPY rust rust
COPY vendor vendor
COPY .git .git
WORKDIR $WORKDIR/rust
RUN cargo build --locked --release --bin rustaxad \
    && TARAXA_BOOTNODE_VERSION="$(sed -n 's/^version = "\(.*\)"$/\1/p' crates/rustaxad/Cargo.toml)" \
       TARAXA_BOOTNODE_GIT_BRANCH="$(git branch --show-current)" \
       TARAXA_BOOTNODE_GIT_COMMIT_HASH="$(git rev-parse HEAD)" \
       TARAXA_BOOTNODE_GIT_COMMIT_DATE="$(git show -s --format=%aD)" \
       TARAXA_BOOTNODE_GIT_DESCRIPTION="$(git describe 2>/dev/null || true)" \
       cargo build --locked --release --package rustaxa-bootnode \
    && install -Dm755 target/release/rustaxad /opt/taraxa-runtime/usr/local/bin/rustaxad \
    && install -Dm755 target/release/taraxa-bootnode /opt/taraxa-runtime/usr/local/bin/taraxa-bootnode

FROM ubuntu:24.04@sha256:e3f92abc0967a6c19d0dfa2d55838833e947b9d74edbcb0113e48535ad4be12a AS runtime-base

# Install curl and jq
RUN apt-get update \
    && apt-get install -y \
        curl \
        jq \
        python3 \
        python3-pip \
        python3-virtualenv \
    && rm -rf /var/lib/apt/lists/*

# Install required Python packages
RUN pip3 install click eth-account eth-utils typing-extensions tomli-w==1.2.0 --break-system-packages

WORKDIR /root/.taraxa

# Copy scripts
COPY scripts/taraxa-sign.py /usr/local/bin/taraxa-sign

COPY docker-entrypoint.sh /entrypoint.sh

ENTRYPOINT ["/entrypoint.sh"]

FROM runtime-base
COPY --from=payload /opt/taraxa-runtime/ /
