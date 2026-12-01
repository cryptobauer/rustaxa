# Rustaxa

Rustaxa runs a Taraxa blockchain validator (`rustaxad`) and a peer discovery service (`taraxa-bootnode`). Build the validator from the repository root.

```sh
make build
rust/target/release/rustaxad --version
```

| Task | Guide |
| --- | --- |
| Install build tools, build either executable, or build the container | [Build and test](doc/building.md) |
| Start one node, query its finalized height, or reopen its stores | [Operator quickstart](doc/quickstart_guide.md) |
| Start several nodes on a private chain with a funded faucet | [Local development network](scripts/local-net/README.md) |
| Call the node or subscribe to events | [JSON-RPC and WebSocket](doc/RPC.md) |
| Check contract and transaction behavior | [EVM compatibility](doc/evm_incompatibilities.md) |
| Understand finalization and validator rewards | [PBFT paper](doc/pbft/pbft.pdf) · [Reward distribution](doc/rewards_distribution.md) |
| Review a crate or submit changes | [Review inventory](doc/rust_crate_review_inventory.md) · [Repository guidelines](AGENTS.md) |
| Qualify execution or recovery changes | [Release checks](doc/evm_cutover_validation.md) · [Python integration tests](tests/py/README.md) |
