# Rustaxa

Rustaxa provides a validator (`rustaxad`) and a peer discovery service (`rustaxa-bootnode`) for the Taraxa chain. The Cargo workspace is at the repository root, with packages under `crates/`. Build the validator with Cargo.

```sh
cargo build --locked --release
target/release/rustaxad --version
```

| Task | Guide |
| --- | --- |
| Trace validator startup and period finalization | [Architecture overview](docs/ARCHITECTURE.md) |
| Install build tools and build either executable | [Build and test](docs/building.md) |
| Start one node, query its finalized height, or reopen its stores | [Operator quickstart](docs/quickstart_guide.md) |
| Watch finalized payments on a local private chain | [Live dashboard demo](simulations/README.md#run-the-live-dashboard) |
| Start a five-validator network for integration tests | [Compose integration network](simulations/README.md#integrate-with-another-test) |
| Call the node or subscribe to events | [JSON-RPC and WebSocket](docs/RPC.md) |
| Observe a running validator | [Logging](docs/logging.md) · [Validator metrics](docs/validator_metrics.md) · [Deployment monitoring](docs/deployment/monitoring.md) |
| Check contract and transaction behavior | [EVM compatibility](docs/EVM_COMPATIBILITY.md) |
| Understand finalization and validator rewards | PBFT paper ([PDF](https://github.com/Taraxa-project/taraxa-node/blob/a0e85fe31eb03573cd92c165a5f81035cec9907e/doc/pbft/pbft.pdf), [LaTeX](https://github.com/Taraxa-project/taraxa-node/blob/a0e85fe31eb03573cd92c165a5f81035cec9907e/doc/pbft/latex/pbft.tex)) · [Reward distribution](docs/rewards_distribution.md) |
| Review a crate or submit changes | [Crate review guide](docs/rust_crate_review_inventory.md) · [Repository guidelines](AGENTS.md) |
| Verify compatibility and qualify a validator release | [Release qualification](docs/RELEASE_QUALIFICATION.md) · [Validator black-box tests](crates/rustaxa-blackbox/README.md) |
| Test the dashboard or parsers | [Dashboard browser tests](docs/building.md#dashboard-browser-tests) · [Parser fuzzing](tests/fuzz/README.md) |

## License

Rustaxa's own code is available under the [MIT license](LICENSE), which retains the upstream copyright notice. Third-party material carries its own terms.

- Embedded EVM contracts: [corresponding source downloads](crates/rustaxa-types/assets/native-code/README.md#corresponding-source-downloads) and [notices](third_party/contracts/NOTICES.md).
- Consensus and cryptography: [Boost.Math binomial calculation](crates/rustaxa-pbft-voting/src/validation/binomial/LICENSE_1_0.txt), [Taraxa VDF](crates/rustaxa-vdf/LICENSE-Taraxa-VDF) and [Algorand VRF](crates/rustaxa-vdf/LICENSE-Algorand-VRF).
- Peer encryption: [vendored Reth ECIES and licenses](vendor/reth-ecies/UPSTREAM.md).
