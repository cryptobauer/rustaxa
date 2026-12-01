# Rustaxa bootnode review

The review covers all five tracked files under `rust/crates/rustaxa-bootnode` at `eb65cc53b`. CMake builds the Rust binary as `taraxa-bootnode` when `RUSTAXA_ENABLE` is set. The bootnode owns CLI parsing, key selection and chain selection. The network crate owns UDP discovery and seed resolution. [Build target](https://github.com/cryptobauer/rustaxa/blob/49cb9efa49cc7f2357df7387282a219a040b8951/programs/taraxa-bootnode/CMakeLists.txt) · [C++ reference](https://github.com/cryptobauer/rustaxa/blob/49cb9efa49cc7f2357df7387282a219a040b8951/programs/taraxa-bootnode/main.cpp)

## Production path

On chain 841, the bootnode reads the mainnet profile, decodes each seed identity and omits its own identity. The network resolver looks up each remaining hostname and gives its candidate route to the discovery loop. The loop sends a signed ping. A private process test mapped only `boot-node-0.mainnet.taraxa.io` to loopback and received the initial ping on the configured UDP port, 10002. [Chain selection](../rust/crates/rustaxa-bootnode/src/seeds.rs) · [Resolver](../rust/crates/rustaxa-network/src/discovery/seeds.rs) · [UDP worker](../rust/crates/rustaxa-network/src/discovery/receive.rs)

## Coverage

| Path within the crate | Caller and result | Decision |
| --- | --- | --- |
| `Cargo.toml` | The standalone binary uses the shared discovery library. It reads the config crate's three TOML profiles at build time without linking its VDF dependency. | Retain |
| `src/options.rs` | The CLI accepts the reference network and wallet options. The thread count is a compatibility option for the single UDP worker. | Retain |
| `src/main.rs` | Startup binds UDP and registers seeds before it prints the enode URI. Version output bypasses key creation. | B02 |
| `src/identity.rs` | Wallet selection reads the operator's JSON file. Default startup creates a private key with atomic publication or loads the existing key. Concurrent creators read the published key and sync its directory. | B01 |
| `src/seeds.rs` | Mainnet, testnet and devnet select seeds from the corresponding profile. Custom chains have no built-in seeds. | B02 |

## Findings and decisions

- **B01. Omit wallet characters from startup errors.** On invalid hex input, the command printed the decoder's error as well as the field error. The decoder included the offending character and its offset. The wallet loader now returns only the field error. A regression checks the full error chain for a synthetic malformed key. The process check verifies the complete stderr message and failure status. [Wallet loader](../rust/crates/rustaxa-bootnode/src/identity.rs)
- **B02. Use the bound discovery identity for seed selection.** Startup derived the secp256k1 public key for local-seed filtering and again in `Discovery::bind`. It now reads the identity computed by bind. The seed test exercises the production conversion for all three public chains, including the case where the local node appears in the profile. The change removes one public key derivation per start. Startup time was not measured. [Bootnode startup](../rust/crates/rustaxa-bootnode/src/main.rs) · [Discovery bind](../rust/crates/rustaxa-network/src/discovery.rs)

## Validation

| Check | Result |
| --- | --- |
| Locked package tests, all targets and features | Three passed, including concurrent first startup and wallet error formatting. |
| Locked package build, strict package Clippy and package format check | Passed. The vendored ECIES library emitted five deprecation warnings. |
| Built-in seed comparison with C++ JSON configurations | All ordered identity, hostname and port values matched for nine mainnet, three testnet and three devnet seeds. |
| Loopback startup and restart, custom chain | Two processes reported the same enode and the default key remained byte-identical with mode 0600. Both wallet hex encodings for scalar one produced the secp256k1 generator identity. |
| Startup failure and retry | A malformed wallet, a publicly readable default key and an occupied UDP port all produced failure before readiness. Restart after the port became available reused the original identity. |
| Configured mainnet seed through the Rust executable | With a process-local DNS fixture, the test socket received a discovery ping from the bootnode's bound port. The check stops at the first ping. |

The commands, exit statuses and private loopback fixture are in `/home/devbox/artifacts/rustaxa-cleanup/crate-reviews-0d6341c1a/bootnode/`. Restart evidence covers process termination. The checks did not simulate filesystem power loss or exchange packets with a live C++ node.
