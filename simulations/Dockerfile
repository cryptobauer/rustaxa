ARG RUSTAXA_LOCAL_BINARY
ARG LOCAL_STAGE=${RUSTAXA_LOCAL_BINARY:+local}
ARG RUSTAXA_BINARY_SOURCE=${LOCAL_STAGE:-auto}

FROM docker.io/library/ubuntu:24.04 AS binary-auto

ENV PATH="/root/.cargo/bin:${PATH}"
WORKDIR /src
# The wildcard lets a clean checkout build without a host executable.
COPY --chmod=0755 rust-toolchain.toml target/release/rustaxad* ./
ARG RUSTAXA_BINARY_SOURCE
# Compare the ELF magic, class, byte order and machine before executing the candidate.
RUN set -eu; \
    elf_target() { od -An -tx1 -N6 "$1"; od -An -tx1 -j18 -N2 "$1"; }; \
    binary=./rustaxad; \
    if [ "$RUSTAXA_BINARY_SOURCE" = auto ] && [ -f "$binary" ] \
        && [ "$(elf_target "$binary")" = "$(elf_target /bin/sh)" ] \
        && "$binary" --version; then \
        install -D "$binary" target/release/rustaxad; \
    else \
        apt-get update; \
        apt-get install -y --no-install-recommends \
            binutils build-essential ca-certificates clang-18 cmake curl git \
            libclang-18-dev m4 pkg-config python3; \
        rm -rf /var/lib/apt/lists/*; \
        curl --proto '=https' --tlsv1.2 --fail --silent --show-error --location \
            https://sh.rustup.rs --output /tmp/rustup-init.sh; \
        sh /tmp/rustup-init.sh -y --default-toolchain none --no-modify-path; \
        rm /tmp/rustup-init.sh; \
        rustup toolchain install --no-self-update; \
    fi

COPY .cargo/ .cargo/
COPY Cargo.toml Cargo.lock ./
COPY crates/ crates/
COPY vendor/ vendor/
RUN test -x target/release/rustaxad || cargo build --locked --release --package rustaxad

FROM binary-auto AS binary-source

FROM scratch AS binary-local
ARG RUSTAXA_LOCAL_BINARY=target/release/rustaxad
COPY --chmod=0755 ${RUSTAXA_LOCAL_BINARY} /src/target/release/rustaxad

FROM binary-${RUSTAXA_BINARY_SOURCE} AS binary

FROM docker.io/library/ubuntu:24.04 AS validator

RUN apt-get update \
    && apt-get install -y --no-install-recommends ca-certificates libstdc++6 python3 \
    && rm -rf /var/lib/apt/lists/* \
    && groupadd --gid 10001 rustaxa \
    && useradd --uid 10001 --gid 10001 --create-home rustaxa \
    && install -d -m 0700 -o 10001 -g 10001 /storage /evidence

COPY --from=binary /src/target/release/rustaxad /usr/local/bin/
COPY simulations/framework/compose_node.py /opt/compose_node.py
WORKDIR /home/rustaxa
USER 10001:10001
RUN rustaxad --version || { \
    printf '%s\n' 'Use a Linux rustaxad executable for this image architecture, or set RUSTAXA_BINARY_SOURCE=source to build it inside Ubuntu 24.04.' >&2; \
    exit 1; \
}

FROM docker.io/library/ubuntu:24.04 AS python-dependencies

RUN apt-get update \
    && apt-get install -y --no-install-recommends \
        build-essential ca-certificates python3-dev python3-venv \
    && rm -rf /var/lib/apt/lists/*

COPY simulations/requirements.txt /tmp/requirements.txt
RUN python3 -m venv /opt/venv \
    && /opt/venv/bin/python -m pip install --no-cache-dir -r /tmp/requirements.txt

FROM validator AS tools

USER root
COPY --from=python-dependencies /opt/venv/ /opt/venv/
ENV PATH="/opt/venv/bin:${PATH}"
COPY simulations/local-net /opt/simulations/local-net
COPY simulations/framework/*.py /opt/simulations/framework/
COPY simulations/workloads/*.py /opt/simulations/workloads/
RUN install -d /opt/local-net \
    && ln -s /opt/simulations/local-net /opt/local-net/local-net
USER 10001:10001
RUN test -r /opt/local-net/local-net && test -x /opt/local-net/local-net \
    && python -c 'import click, tomlkit, web3'
