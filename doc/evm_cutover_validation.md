# Qualify execution and recovery changes

The validator resumes execution from a qualified pair of existing stores.
Keep the primary store, concrete state store, and their finalized history together.
Fresh bootstrap, migration from an operator store, and coordinated network activation
require separate qualification.

## Local checks

To exercise publication and recovery for ordinary and certified periods, run the following command from the repository root. Each case creates private temporary stores.

```sh
cargo test --manifest-path rust/Cargo.toml --locked -p rustaxa-execution --features production_integration_test fixture_tests
```

## Select cases for a changed execution path

| Changed behavior | Observation through the caller |
| --- | --- |
| Transaction admission or frame creation | Use a wide nonce, a nonce skip, a creation collision, or a nested revert as applicable. Compare address, gas, root, and the next call against the pinned Go reference. |
| Historical state reads | Bind the lookup to its period and root. Exercise present, absent, deleted, and unavailable history where the API distinguishes them. Check stored account bytes separately from the commitment encoding. |
| Commit or recovery | Interrupt on each side of publication using private store copies. Close all handles, reopen both stores, reconcile their finalized periods, read the prior receipt, and finalize the next signed period. |
| Gas estimation or replay | Check the minimum successful gas and its adjacent failure, or compare the ordered trace and error through the affected public method. |
| Fork or selector dispatch | Exercise the last supported case and its adjacent cases through normal dispatch. Check the error, gas, subsequent transaction, and durable result. Keep height limits from qualification fixtures out of production selection. |

## Release qualification

Follow the [two-peer restart instructions](https://github.com/cryptobauer/rustaxa/blob/b8a7bff2ab24532316854bcd2dadb341aec0cb45/doc/evm_research/two_peer_restart.md).
Verify the synced receipt before and after restart, historical Debug and
OpenEthereum RPC results, and finalization of the successor period.
That revision also holds the Go parity suites, witness capture tools,
and reference fixtures.

Qualify the release binary from the intended source tree with its actual Cargo features, generated inputs, and linked libraries. When packaging changes selection, check an input that distinguishes the old package from the new one. Preserve the original stores for replay.

Production-network continuation, performance qualification, and activation remain
release gates.
