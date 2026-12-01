# Build and test

Run these commands from the repository root. The Cargo workspace is under `rust/`.

## Ubuntu 24.04

Install the native build tools for RocksDB, bindgen, and GMP. With rustup installed, select the Rust version used by CI and install the formatting and lint components.

```sh
sudo apt-get update
sudo apt-get install build-essential clang-18 cmake libclang-18-dev m4 pkg-config
rustup toolchain install 1.100.0 --profile minimal --component rustfmt --component clippy
export RUSTUP_TOOLCHAIN=1.100.0
```

## Release executables

```sh
make build
rust/target/release/rustaxad --version
cargo build --manifest-path rust/Cargo.toml --locked --release -p rustaxa-bootnode
rust/target/release/taraxa-bootnode --version
```

The validator runs the chain. The bootnode provides peer discovery. To start a validator, follow the [operator quickstart](quickstart_guide.md).

## Container image

Build from a Git checkout so the image can embed the revision. The release image contains both executables.

```sh
docker build -t rustaxa .
docker run --rm rustaxa rustaxad --version
```

## Development checks

`make check` checks formatting, runs Clippy, and runs the workspace tests with all features. To exercise a single crate first, substitute its Cargo package name in the focused command.

```sh
cargo test --manifest-path rust/Cargo.toml --locked -p rustaxa-network
make check
```

For wallet, proof, or VRF changes, run the [draft-03 reference vectors](vrf_compatibility.md). Toolchain or target changes also require checking that the release signer clears SHA-512 working registers on x86-64 Linux.

```sh
cargo test --manifest-path rust/Cargo.toml --locked -p rustaxa-vdf --test vrf_draft03
```

Use the [Python integration tests](../tests/py/README.md) for public node behavior and the [release qualification guide](evm_cutover_validation.md) for execution and restart changes. Branch and commit conventions are in the [repository guidelines](../AGENTS.md).
