# Build and test

Run these commands from the repository root.

## Ubuntu 24.04

Install the native build tools for RocksDB, bindgen, and GMP. Install rustup before running Cargo. The repository toolchain file selects Rust 1.100.0 with rustfmt and Clippy.

```sh
sudo apt-get update
sudo apt-get install build-essential clang-18 cmake libclang-18-dev m4 pkg-config
```

## Release executables

```sh
cargo build --locked --release
target/release/rustaxad --version
cargo build --locked --release -p rustaxa-bootnode
target/release/taraxa-bootnode --version
```

Release builds check integer overflow in workspace crates. Use explicit wrapping operations for arithmetic that must wrap.

The validator runs the chain. The bootnode provides peer discovery. To start a validator, follow the [operator quickstart](quickstart_guide.md).

## Development checks

Install [just](https://just.systems/man/en/installation.html) for the build and check recipes and the Git pre-commit hook. Run `just --list` to see the available recipes.

`just check` checks formatting, runs Clippy for all workspace targets, builds the Rustdoc documentation, and runs the workspace tests. Clippy checks both the default feature set and all features. Rustdoc and the tests use all features. The workspace manifest sets the lint levels. To test a single crate first, use its Cargo package name in the focused command.

```sh
cargo test --locked -p rustaxa-network
just check
```

For wallet, proof, or VRF changes, run the [draft-03 reference vectors](vrf_compatibility.md). Toolchain or target changes also require checking that the release signer clears SHA-512 working registers on x86-64 Linux.

```sh
cargo test --locked -p rustaxa-vdf --test vrf-draft03
```

Use the [Validator black-box tests](../crates/rustaxa-blackbox/README.md) for public node behavior and the [release qualification guide](evm_cutover_validation.md) for execution and restart changes. Branch and commit conventions are in the [repository guidelines](../AGENTS.md).
