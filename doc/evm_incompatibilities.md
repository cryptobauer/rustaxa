# EVM compatibility

## Sending transactions

Encode signed transactions as a nine-field legacy RLP list. The validator accepts legacy and EIP-155 signing payloads and hashes the received bytes. Select a legacy transaction with a single gas price when configuring a client. The decoder rejects typed envelopes, including EIP-1559 fee-market transactions and EIP-4844 blob transactions. [Transaction decoder](../rust/crates/rustaxa-types/src/transaction.rs)

Finalized DAG order can leave gaps in a sender's transaction nonces. Under Cornus rules, if a sender cannot cover the gas fee and the transaction nonce is at least the account nonce, execution charges the affordable gas and sets the account nonce to the transaction nonce plus one. [Transaction execution](../rust/crates/rustaxa-evm/src/envelope.rs)

## Compiling contracts

Select an EVM target as well as a Solidity compiler version. The Python JSON-RPC suite compiles its contract with Solidity 0.6.12 and the Byzantium target. This combination is a tested example. [Integration compiler settings](../tests/py/common/eth/solidity.py)

## Slashing proof signatures

When verifying slashing proofs, Rust follows the pinned default Go recovery backend. In this path, bit `0x04` in the recovery byte marks compressed-key metadata. Bytes 0 through 7 select recovery coordinates after clearing that bit. Bytes 8 and above are invalid. Valid high-S aliases recover by normalizing the local signature and toggling parity. The signed bytes remain the input to the transaction hash.

Existing Magnolia checks and proof ordering still apply. For replay, use the hash, gas, receipts, and state roots for the actual signed bytes. [Slashing verification](../rust/crates/rustaxa-consensus/src/slashing/verification.rs) · [Recovery vectors](../rust/crates/rustaxa-consensus/src/slashing/tests/signature_recovery.rs)
