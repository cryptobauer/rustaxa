# Build rustaxad

## Build the production validator on Ubuntu 24.04

Install Rust 1.100.0 and the native build tools for RocksDB, bindgen, and GMP.

```sh
sudo apt-get install build-essential clang-18 cmake libclang-18-dev m4 pkg-config
cd rust
cargo build --locked --release --bin rustaxad
```

The executable is at `rust/target/release/rustaxad`. Run `make check` from the repository root to check formatting, run Clippy, and test the workspace, including the production-owner recovery fixtures.

Build the companion discovery executable with `cargo build --manifest-path rust/Cargo.toml --locked --release -p rustaxa-bootnode`. To build the release image with both executables, run `docker build -t rustaxa .` from a Git checkout. Verify it with `docker run --rm rustaxa rustaxad --version`.

The validator uses the Rust implementation of Taraxa's draft-03 VRF. From `rust/`,
run `cargo test --locked -p rustaxa-vdf --test vrf_draft03` to check wallet, proof,
and output compatibility against the pinned C implementation's recorded results.
The signer clears SHA-512 working registers on x86-64 Linux. Toolchain or target
changes require checking the release machine code for that property.

The Cargo validator initializes an empty store or opens a qualified pair at `db/db` and
`db/state_db` under the data directory. Follow the [release qualification instructions](evm_cutover_validation.md)
to check the current head after restart.

Local Light mode is unsupported. The validator rejects `--light`, `--plugins light`, and
`is_light_node = true` before it opens stores or applies maintenance. Qualify previously pruned
stores before switching. Remote Light peers remain supported.
