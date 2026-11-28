# Finalization order fixture

The first DAG block contains A2 and B1. Its child contains A1. The letter identifies the signer and the number is the transaction nonce. The C++ reference emits B1, A1, A2.

`signed-inputs.txt` contains the original signed inputs for the period-10 snapshot test. That block has no previous certificate. For publication, the fixture uses the same three signed transactions and signs two linked DAG blocks and a PBFT block for period 1 on a funded chain with chain ID 841.

`cpp-period.rlp` contains the bytes read from C++ period storage at reference commit `52dc668debd1a48216857afae0e1dd123b12b542`. The comparison driver took the signed DAG and PBFT blocks from the Rust publication, rebuilt the transaction list by traversing the DAG blocks, called `PbftManager::reorderTransactions`, saved the period, and ran C++ FinalChain. A fresh Rust owner with the same genesis admitted the C++ period and its certificate through PBFT sync and published it. All three runs produced the same period bytes, successful receipts, and roots.

| Output | Reference value |
| --- | --- |
| Period SHA-256 | `121a10c68d1cf075d01d9104e0f078309a263b2243e54fc9764d82b675e32cd3` |
| B1 receipt RLP | `c901825208825208c080` |
| A1 receipt RLP | `c90182520882a410c080` |
| A2 receipt RLP | `c90182520882f618c080` |
| Transaction root | `fc1268406e0add20967ba91b09c1922e4b4565b391dd93bf2a1dd8fcf5c6e498` |
| Receipt root | `31d0ecf97b56e9a5656bd50bf74cd8cbef0237c2c426c75fa8a72ac9c954ba4d` |
| Genesis state root | `830632f6bd1fd4bfcde3583587b91659b9167cb3b2c61804302ecb014f54b5ab` |
| Final state root | `c59257c36933b87c70f311558a111e72ed996f58c0cb30a872124af5178923c1` |

Run `cargo test --manifest-path rust/Cargo.toml -p rustaxa-consensus --lib finalization_order` to check the original snapshot, stable nonce ties, local period encoding, and sync order validation against these fixtures.
