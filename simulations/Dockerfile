FROM docker.io/library/ubuntu:24.04 AS validator

RUN apt-get update \
    && apt-get install -y --no-install-recommends ca-certificates libstdc++6 python3 \
    && rm -rf /var/lib/apt/lists/* \
    && groupadd --gid 10001 rustaxa \
    && useradd --uid 10001 --gid 10001 --create-home rustaxa \
    && install -d -m 0700 -o 10001 -g 10001 /storage /evidence

ARG RUSTAXA_LOCAL_BINARY=target/release/rustaxad
COPY --chmod=0755 ${RUSTAXA_LOCAL_BINARY} /usr/local/bin/rustaxad
COPY simulations/framework/compose_node.py /opt/compose_node.py
WORKDIR /home/rustaxa
USER 10001:10001
# Compare the ELF magic, class, byte order and machine even if emulation is available.
RUN set -eu; \
    elf_target() { od -An -tx1 -N6 "$1"; od -An -tx1 -j18 -N2 "$1"; }; \
    if [ "$(elf_target /usr/local/bin/rustaxad)" != "$(elf_target /bin/sh)" ]; then \
        printf 'Expected a Linux %s ELF executable. Check the host file with: file "%s"\n' \
            "$(dpkg --print-architecture)" "$RUSTAXA_LOCAL_BINARY" >&2; \
        exit 1; \
    fi; \
    rustaxad --version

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
