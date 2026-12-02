# Rustaxa

Rustaxa runs a Taraxa blockchain validator (`rustaxad`) and a peer discovery service (`taraxa-bootnode`). The Cargo workspace is at the repository root, with packages under `crates/`. Build the validator with Cargo.

```sh
cargo build --locked --release
target/release/rustaxad --version
```

| Task | Guide |
| --- | --- |
| Install build tools and build either executable | [Build and test](docs/building.md) |
| Start one node, query its finalized height, or reopen its stores | [Operator quickstart](docs/quickstart_guide.md) |
| Start several nodes on a private chain with a funded faucet | [Local development network](scripts/local-net/README.md) |
| Call the node or subscribe to events | [JSON-RPC and WebSocket](docs/RPC.md) |
| Check contract and transaction behavior | [EVM compatibility](docs/evm_incompatibilities.md) |
| Understand finalization and validator rewards | PBFT paper ([PDF](https://github.com/Taraxa-project/taraxa-node/blob/a0e85fe31eb03573cd92c165a5f81035cec9907e/doc/pbft/pbft.pdf), [LaTeX](https://github.com/Taraxa-project/taraxa-node/blob/a0e85fe31eb03573cd92c165a5f81035cec9907e/doc/pbft/latex/pbft.tex)) · [Reward distribution](docs/rewards_distribution.md) |
| Review a crate or submit changes | [Review inventory](docs/rust_crate_review_inventory.md) · [Repository guidelines](AGENTS.md) |
| Qualify execution or recovery changes | [Release checks](docs/evm_cutover_validation.md) · [Python integration tests](tests/py/README.md) |

## License

Rustaxa's own code is available under the [MIT license](LICENSE), which retains the upstream Taraxa notice. Third-party material carries its own terms.

- Embedded EVM contracts: [corresponding source downloads](crates/rustaxa-types/assets/native-code/README.md#corresponding-source-downloads) and [notices](third_party/contracts/NOTICES.md).
- Consensus and cryptography: [Boost.Math binomial calculation](crates/rustaxa-pbft-voting/src/validation/binomial/LICENSE_1_0.txt), [Taraxa VDF](crates/rustaxa-vdf/LICENSE-Taraxa-VDF), [Algorand VRF](crates/rustaxa-vdf/LICENSE-Algorand-VRF) and [VRF test vectors](crates/rustaxa-vdf/tests/fixtures/vrf_draft03/LICENSE).
- Peer encryption: [vendored Reth ECIES and licenses](vendor/reth-ecies/UPSTREAM.md).
