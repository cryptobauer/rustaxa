# Rustaxa

`rustaxad` is the Rust validator for the Taraxa PBFT blockchain. Cargo builds the validator and the companion discovery service, `taraxa-bootnode`.

```sh
make build
rust/target/release/rustaxad --version
make check
```

For prerequisites and release image instructions, see the [build guide](doc/building.md). To generate a wallet, configure a node, or start the container, see the [quickstart](doc/quickstart_guide.md).

- [Contributing](doc/contributing.md)
- [Public RPC](doc/RPC.md)
- [Crate review inventory](doc/rust_crate_review_inventory.md)
- [EVM compatibility](doc/evm_incompatibilities.md)
