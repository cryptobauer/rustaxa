ARG BUILD_OUTPUT_DIR=cmake-docker-build
ARG WORKDIR=/opt/taraxa
ARG BUILD_TYPE=RelWithDebInfo
ARG RUSTAXA_ENABLE=ON
ARG RUST_TOOLCHAIN=1.100.0

#############################################
# builder image - contains all dependencies #
#############################################
FROM ubuntu:24.04@sha256:e3f92abc0967a6c19d0dfa2d55838833e947b9d74edbcb0113e48535ad4be12a AS builder

# deps versions
ENV LLVM_VERSION=18

# Avoid prompts from apt
ENV DEBIAN_FRONTEND=noninteractive

# Install standard packages
RUN apt-get update && apt-get install -y --no-install-recommends \
    tzdata \
    && apt-get install -y \
    tar \
    git \
    curl \
    wget \
    python3-pip \
    lsb-release \
    software-properties-common \
    && rm -rf /var/lib/apt/lists/*

RUN apt-get update \
    && apt-get install -y \
    clang-$LLVM_VERSION \
    clang-format-$LLVM_VERSION \
    clang-tidy-$LLVM_VERSION \
    llvm-$LLVM_VERSION \
    golang-go \
    ca-certificates \
    libtool \
    autoconf \
    binutils \
    cmake \
    ccache \
    libmicrohttpd-dev \
    libgoogle-perftools-dev \
    # Go state tests link the RocksDB compression dependencies dynamically
    zlib1g-dev \
    libzstd-dev \
    libsnappy-dev \
    # replace this with conan dependency
    rapidjson-dev \
    && rm -rf /var/lib/apt/lists/*

ENV CXX="clang++-${LLVM_VERSION}"
ENV CC="clang-${LLVM_VERSION}"

# HACK remove this when update to conan 2.0
RUN ln -sf /usr/bin/clang-${LLVM_VERSION} /usr/bin/clang
RUN ln -sf /usr/bin/clang++-${LLVM_VERSION} /usr/bin/clang++

# Install conan
RUN apt-get remove -y python3-distro
RUN pip3 install conan --break-system-packages

ARG WORKDIR
WORKDIR $WORKDIR
COPY scripts scripts
COPY conanfile.py .

ARG BUILD_OUTPUT_DIR

# Create directory before using it
RUN mkdir -p $BUILD_OUTPUT_DIR
RUN ./scripts/config.sh
ARG BUILD_TYPE
RUN conan install . -s "build_type=Release" -s "&:build_type=$BUILD_TYPE" --profile:host=clang --profile:build=clang --build=missing --output-folder=$BUILD_OUTPUT_DIR

###################################################################
# Build stage - use builder image for actual build of taraxa node #
###################################################################
FROM builder AS build

# Default output dir containing build artifacts
ARG BUILD_OUTPUT_DIR
ARG BUILD_TYPE
ARG RUSTAXA_ENABLE
ARG RUST_TOOLCHAIN=1.100.0

RUN case "$RUSTAXA_ENABLE" in \
      ON) apt-get update && apt-get install -y --no-install-recommends libclang-$LLVM_VERSION-dev \
          && rm -rf /var/lib/apt/lists/* \
          && curl -fsSL --retry 3 https://sh.rustup.rs -o /tmp/rustup-init.sh \
          && sh /tmp/rustup-init.sh -y --profile minimal --default-toolchain "$RUST_TOOLCHAIN" \
          && rm /tmp/rustup-init.sh ;; \
      OFF) ;; \
      *) echo "RUSTAXA_ENABLE must be ON or OFF" >&2; exit 1 ;; \
    esac
ENV PATH="/root/.cargo/bin:${PATH}"

WORKDIR $WORKDIR
COPY . .

# The Rust application host and leaf bridge use static project libraries.
RUN cd $BUILD_OUTPUT_DIR \
    && cmake -DCMAKE_BUILD_TYPE=$BUILD_TYPE \
    -DRUSTAXA_ENABLE="$RUSTAXA_ENABLE" \
    -DTARAXA_ENABLE_LTO=OFF \
    -DTARAXA_STATIC_BUILD="$RUSTAXA_ENABLE" \
    -DTARAXA_GPERF=ON \
    ../ \
    && grep -Fx "RUSTAXA_ENABLE:BOOL=$RUSTAXA_ENABLE" CMakeCache.txt \
    && grep -Fx "TARAXA_STATIC_BUILD:BOOL=$RUSTAXA_ENABLE" CMakeCache.txt

RUN cmake --build "$BUILD_OUTPUT_DIR" --parallel 12 \
    && cp "$BUILD_OUTPUT_DIR/tests/CTestTestfile.cmake" "$BUILD_OUTPUT_DIR/bin/" \
    && mkdir -p /opt/runtime-libraries \
    && find "$BUILD_OUTPUT_DIR/lib" -maxdepth 1 -name '*.so*' -exec cp -a -t /opt/runtime-libraries {} +

# Set LD_LIBRARY_PATH so taraxad binary finds shared libs
ENV LD_LIBRARY_PATH=$LD_LIBRARY_PATH:/usr/local/lib

# Cargo production build. The CMake stages remain available for reference and fixtures.
FROM ubuntu:24.04@sha256:e3f92abc0967a6c19d0dfa2d55838833e947b9d74edbcb0113e48535ad4be12a AS cargo-tools
ARG WORKDIR
ARG RUST_TOOLCHAIN
ENV DEBIAN_FRONTEND=noninteractive
RUN apt-get update && apt-get install -y --no-install-recommends \
    build-essential ca-certificates clang-18 cmake curl git libclang-18-dev m4 pkg-config \
    && rm -rf /var/lib/apt/lists/* \
    && curl -fsSL --retry 3 https://sh.rustup.rs -o /tmp/rustup-init.sh \
    && sh /tmp/rustup-init.sh -y --profile minimal --default-toolchain "$RUST_TOOLCHAIN" \
    && rm /tmp/rustup-init.sh
ENV PATH="/root/.cargo/bin:${PATH}"
FROM cargo-tools AS payload-ON
ARG WORKDIR
WORKDIR $WORKDIR
COPY rust rust
COPY vendor vendor
COPY libraries/core_libs/network/graphql/schema/schema.taraxa.graphql libraries/core_libs/network/graphql/schema/schema.taraxa.graphql
COPY libraries/cli/include/cli/config_jsons libraries/cli/include/cli/config_jsons
COPY submodules/taraxa-vrf submodules/taraxa-vrf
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

FROM build AS payload-OFF
ARG BUILD_OUTPUT_DIR
RUN install -Dm755 "$BUILD_OUTPUT_DIR/bin/taraxad" /opt/taraxa-runtime/usr/local/bin/taraxad \
    && install -Dm755 "$BUILD_OUTPUT_DIR/bin/taraxa-bootnode" /opt/taraxa-runtime/usr/local/bin/taraxa-bootnode \
    && mkdir -p /opt/taraxa-runtime/usr/local/lib \
    && cp -a /opt/runtime-libraries/. /opt/taraxa-runtime/usr/local/lib/

FROM payload-${RUSTAXA_ENABLE} AS payload

###############################################################################
##### Taraxa image containing the validator binary + dynamic libraries + config #####
###############################################################################
FROM ubuntu:24.04@sha256:e3f92abc0967a6c19d0dfa2d55838833e947b9d74edbcb0113e48535ad4be12a AS runtime-base

# Install curl and jq
RUN apt-get update \
    && apt-get install -y \
        curl \
        jq \
        python3 \
        python3-pip \
        python3-virtualenv \
        libgoogle-perftools4t64 \
    && rm -rf /var/lib/apt/lists/*

# Install required Python packages
RUN pip3 install click eth-account eth-utils typing-extensions tomli-w==1.2.0 --break-system-packages

ARG BUILD_OUTPUT_DIR
ARG WORKDIR
ARG RUSTAXA_ENABLE
LABEL org.taraxa.rustaxa-enable=$RUSTAXA_ENABLE
ENV TARAXA_IMAGE_RUSTAXA_ENABLE=$RUSTAXA_ENABLE
WORKDIR /root/.taraxa

# Copy scripts
COPY scripts/taraxa-sign.py /usr/local/bin/taraxa-sign

# Set LD_LIBRARY_PATH so taraxad binary finds shared libs
ENV LD_LIBRARY_PATH=$LD_LIBRARY_PATH:/usr/local/lib

COPY docker-entrypoint.sh /entrypoint.sh

ENTRYPOINT ["/entrypoint.sh"]

FROM runtime-base
COPY --from=payload /opt/taraxa-runtime/ /
