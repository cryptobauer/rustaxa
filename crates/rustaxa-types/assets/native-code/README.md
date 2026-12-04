# Native protocol bytecode

The files here contain raw EVM bytes used by [native_code.rs](../../src/native_code.rs) to install account code at the Aspen and Cornus hardforks. The selector records each account address and bytecode SHA-256 digest. Its tests check the byte lengths, Keccak256 hashes, and update order.

Both pinned revisions of the Taraxa Go reference have the same bytes and OP addresses.

- [Public revision `6c7e5338`](https://github.com/Taraxa-project/taraxa-evm/commit/6c7e5338b22d5e596cc2365a88d1f94840e1ee1b)
- [Fork revision `bb0ab67c`](https://github.com/cryptobauer/taraxa-evm/commit/bb0ab67c8cda1220aed74ecb01d2c4ca7c9bb418)

`AspenDposImplBytecode` and `CornusDposImplBytecode` define the DPoS implementations. [DPoS source](https://github.com/Taraxa-project/taraxa-evm/blob/6c7e5338b22d5e596cc2365a88d1f94840e1ee1b/taraxa/state/contracts/dpos/solidity/dpos_contract_solidity_structs.go)

`OpPrecompiles` contains the OP precompiles. Use the account address in the Rust selector to find the corresponding map entry. [OP precompile source](https://github.com/Taraxa-project/taraxa-evm/blob/6c7e5338b22d5e596cc2365a88d1f94840e1ee1b/taraxa/state/state_transition/op_stack/precompiles.go)

To reproduce an asset, decode the hex string passed to `common.Hex2Bytes` in the Go definition and check the result against the SHA-256 digest in the selector.

## Corresponding source downloads

The links below provide the source for the covered contract bytecode in this directory. The Sourcify deployment records include the compiler version, standard JSON input and installed runtime values. For CreateX and Permit2, use the pinned project sources listed below with their deployment values. Use the pinned Solmate imports when building Permit2.

| Embedded programs | Source and build files | Deployment records |
| --- | --- | --- |
| Safe and MultiSend | [Safe v1.3.0](https://github.com/safe-global/safe-contracts/tree/v1.3.0) | [safe](https://sourcify.dev/server/v2/contract/1/0x69f4d1788e39c87893c980c06edf4b7f686e2938?fields=all) · [safe-l2](https://sourcify.dev/server/v2/contract/1/0xfb1bffc9d739b8d520daf37df666da4c687191ea?fields=all) · [multi-send](https://sourcify.dev/server/v2/contract/1/0x998739bfdaadde7c933b942a68053933098f9eda?fields=all) · [multi-send-call-only](https://sourcify.dev/server/v2/contract/1/0xa1dabef33b3b82c7814b6d82a79e50f4ac44102b?fields=all) |
| EntryPoint and SenderCreator v0.6 | [Account Abstraction v0.6.0](https://github.com/eth-infinitism/account-abstraction/tree/v0.6.0) | [entry-point-v0.6.0](https://sourcify.dev/server/v2/contract/1/0x5ff137d4b0fdcd49dca30c7cf57e578a026d2789?fields=all) · [sender-creator-v0.6.0](https://sourcify.dev/server/v2/contract/1/0x7fc98430eaedbb6070b35b39d798725049088348?fields=all) |
| EntryPoint and SenderCreator v0.7 | [Account Abstraction v0.7.0](https://github.com/eth-infinitism/account-abstraction/tree/v0.7.0) | [entry-point-v0.7.0](https://sourcify.dev/server/v2/contract/1/0x0000000071727de22e5e9d8baf0edac6f37da032?fields=all) · [sender-creator-v0.7.0](https://sourcify.dev/server/v2/contract/1/0xefc2c1444ebcc4db75e7613d20c6a62ff67a167c?fields=all) |
| CreateX | [Source and build scripts](https://github.com/pcaversaccio/createx/tree/cbac803268835138f86a69bfe01fcf05a50e0447) · [Exact compiler input](https://raw.githubusercontent.com/pcaversaccio/createx/cbac803268835138f86a69bfe01fcf05a50e0447/artifacts/build-info/c6d951136e35b73916c5666d481ae5c8.json) | [createx](https://sourcify.dev/server/v2/contract/1/0xba5ed099633d3b313e4d5f7bdc1305d3c28ba5ed?fields=all) |
| Permit2 | [Deployment source and Foundry settings](https://github.com/Uniswap/permit2/tree/cc306b601f172c51bc04334a109e98340456620b) · [Solmate imports](https://github.com/transmissions11/solmate/tree/8d910d876f51c3b2585c9109409d601f600e68e1) | [permit2](https://sourcify.dev/server/v2/contract/1/0x000000000022d473030f116ddee9f6b43ac78ba3?fields=all) |

[License notices for all embedded contracts](../../../../third_party/contracts/NOTICES.md)
