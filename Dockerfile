ARG BUILD_OUTPUT_DIR=cmake-docker-build
ARG WORKDIR=/opt/taraxa
ARG BUILD_TYPE=RelWithDebInfo
ARG RUSTAXA_ENABLE=ON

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

###############################################################################
##### Taraxa image containing taraxad binary + dynamic libraries + config #####
###############################################################################
FROM ubuntu:24.04@sha256:e3f92abc0967a6c19d0dfa2d55838833e947b9d74edbcb0113e48535ad4be12a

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

# Copy required binaries
COPY --from=build $WORKDIR/$BUILD_OUTPUT_DIR/bin/taraxad /usr/local/bin/taraxad
COPY --from=build $WORKDIR/$BUILD_OUTPUT_DIR/bin/taraxa-bootnode /usr/local/bin/taraxa-bootnode
COPY --from=build /opt/runtime-libraries/ /usr/local/lib/

# Copy scripts
COPY scripts/taraxa-sign.py /usr/local/bin/taraxa-sign

# Set LD_LIBRARY_PATH so taraxad binary finds shared libs
ENV LD_LIBRARY_PATH=$LD_LIBRARY_PATH:/usr/local/lib

COPY docker-entrypoint.sh /entrypoint.sh

ENTRYPOINT ["/entrypoint.sh"]
