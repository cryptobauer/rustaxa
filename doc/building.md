# Building taraxa-node

### Compile-Time Options (cmake)

#### CMAKE_BUILD_TYPE=[Release/Debug/RelWithDebInfo]

Specifies whether to build with or without optimization and without or with the symbol table for debugging. Unless you are specifically debugging or running tests, it is recommended to build as release.

## Container images

The Dockerfile builds the production validator and the Rust bootnode with Cargo by default. Set `RUSTAXA_ENABLE=OFF` to build the C++ reference image with CMake.

```sh
docker build --build-arg RUSTAXA_ENABLE=ON -t taraxa-node:rust .
docker build --build-arg RUSTAXA_ENABLE=OFF -t taraxa-node:cpp-reference .
```

The C++ reference build checks its CMake cache. The final image records the selected mode in the `org.taraxa.rustaxa-enable` label. The Docker Hub release tag and `latest` select Rust. The corresponding C++ tags end in `-cpp-reference`. Pull requests build both images locally on the CI runner.

The Cargo validator initializes an empty store or opens a qualified pair at `db/db` and
`db/state_db` under the data directory. Follow the [release qualification instructions](evm_cutover_validation.md)
to check the current head after restart.

Local Light mode is unsupported. The validator rejects `--light`, `--plugins light`, and
`is_light_node = true` before it opens stores or applies maintenance. Qualify previously pruned
stores before switching. Remote Light peers remain supported.

## Build the production validator on Ubuntu 24.04

Install Rust 1.100.0 and the native build tools for RocksDB, bindgen, and GMP.

```sh
sudo apt-get install build-essential clang-18 cmake libclang-18-dev m4 pkg-config
cd rust
cargo build --locked --release --bin taraxad
```

Install `rust/target/release/taraxad` as `/usr/local/bin/taraxad`. The Rust-enabled CMake
installer uses this Cargo release path by default. Set `TARAXAD_CARGO_ARTIFACT` at CMake
configure time if you built with a different Cargo target directory.

The validator uses the Rust implementation of Taraxa's draft-03 VRF. From `rust/`,
run `cargo test --locked -p rustaxa-vdf --test vrf_draft03` to check wallet, proof,
and output compatibility against the pinned C implementation's recorded results.
The signer clears SHA-512 working registers on x86-64 Linux. Toolchain or target
changes require checking the release machine code for that property.

## Build the CMake reference and fixtures

### 1. Install dependencies 

#### [Ubuntu 24.04]
    # Required packages
    sudo apt-get install -y \
        libtool \
        autoconf \
        ccache \
        cmake \
        clang \
        clang-format-18 \
        clang-tidy-18 \
        llvm-18 \
        golang-go \
        python3-full \
        zlib1g-dev \
        libzstd-dev \
        libsnappy-dev \
        libmicrohttpd-dev

    # Install conan package manager
    sudo python3 -m pip install conan==2.15.0

#### [MacOS]

First you need to get (Brew)[https://brew.sh/] package manager. After that you need to install dependencies with it. Clang-18 is used for compilation.

    brew update
    brew install coreutils go autoconf automake gflags git libtool llvm@18 make pkg-config cmake conan snappy zstd libmicrohttpd

### 2. Clone the Repository

    git clone https://github.com/Taraxa-project/taraxa-node.git
    cd taraxa-node
    git submodule update --init --recursive

### 3. Compile

In the devcontainer, build the retained Rust/CXX fixture composition from the repository root.

```sh
make configure CMAKE_BUILD_TYPE=Release
make build
```

The default build directory is `/build`.


### Known issues

#### Issues with conan cache

Sometimes conan cache goes wrong, so you should clean it up. You could face error like:
```
ERROR: boost/1.76.0: Error in package_info() method, line 1492
    raise ConanException("These libraries were expected to be built, but were not built: {}".format(non_built))
    ConanException: These libraries were expected to be built, but were not built: {'boost_math_c99l', 'boost_json', 'boost_math_c99', 'boost_nowide', 'boost_math_tr1l', 'boost_math_tr1f', 'boost_math_tr1', 'boost_math_c99f'}
```

It could be cleaned up with:

```
conan cache clean
```


## Run
### Running tests

    cd build
    make all_tests

    or

    cd build/tests
    ctest

### Run the Rust daemon

To generate operator inputs for a new devnet directory, run the following
commands. The config command writes the node TOML, genesis JSON and wallet
JSON. Store creation is a separate operation.

```sh
mkdir -p operator
cd operator
/build/bin/taraxad --command config --chain devnet \
  --config config.toml --genesis genesis.json --wallet wallet.json
```

To resume a qualified devnet store, use its matching genesis and wallet and
set the data directory to the parent of the storage base.

```sh
/build/bin/taraxad --config config.toml --genesis genesis.json \
  --wallet wallet.json --data-dir data
```

With default paths, `taraxad` reads `~/.taraxa/config.toml`,
`~/.taraxa/genesis.json` and `~/.taraxa/wallet.json`. Use
`taraxad --help` for the available commands. The C++ reference build uses
`config.json`. See the [operator example](example_config.toml) and
[release qualification instructions](evm_cutover_validation.md).
