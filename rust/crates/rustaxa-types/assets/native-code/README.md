# Native protocol bytecode

The files here contain raw EVM bytes used by [native_code.rs](../../src/native_code.rs) to install account code at the Aspen and Cornus hardforks. The selector records each account address and bytecode SHA-256 digest. Its tests check the byte lengths, Keccak256 hashes, and update order.

Both pinned revisions of the Taraxa Go reference have the same bytes and OP addresses.

- Public revision `6c7e5338b22d5e596cc2365a88d1f94840e1ee1b`
- Local revision `bb0ab67c8cda1220aed74ecb01d2c4ca7c9bb418`

Read the sources from the `submodules/taraxa-evm` Git history.

- `taraxa/state/contracts/dpos/solidity/dpos_contract_solidity_structs.go` defines `AspenDposImplBytecode` and `CornusDposImplBytecode`.
- `taraxa/state/state_transition/op_stack/precompiles.go` defines `OpPrecompiles`. Use the account address in the Rust selector to find the corresponding map entry.

To reproduce an asset, decode the hex string passed to `common.Hex2Bytes` in the Go definition and check the result against the SHA-256 digest in the selector.
