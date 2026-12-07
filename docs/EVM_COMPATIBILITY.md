# EVM compatibility

Taraxa runs Ethereum contract bytecode under a Taraxa execution profile. It accepts
legacy Ethereum transactions and implements a subset of Ethereum JSON-RPC. No
single Ethereum fork describes the profile. Use this inventory to select a compiler
target, plan an integration, or assess an execution change.

See the [proposed work packages](evm_compatibility_work_packages.md) for future
compatibility changes and the decisions each package needs.

## Reference networks and evidence

Inventory reviewed on 2026-12-06.

| Reference | Evidence |
| --- | --- |
| Ethereum mainnet | Osaka is the execution part of Fusaka. BPO1 and BPO2 subsequently changed blob parameters. BPO2 took effect on 2026-01-07 UTC. Glamsterdam has no mainnet activation date. [Fusaka and BPO schedule][fusaka] · [Glamsterdam status][glamsterdam] |
| Taraxa mainnet, chain ID 841 | Taraxa reported Cacti active at PBFT period 24,350,801. The project directed operators to C++ v1.14.2. Its genesis schedules Ficus at 11,616,000, Cornus at 15,610,000, and Soleirolia at 17,380,000. The retained mainnet snapshot ends at period 25,706,949, with block hash `0xe5b61be65207997d9d30536500b4bd8be3fc2bbe3ec00c38343f20282c6e5065` and a 2026-03-05 timestamp. Rustaxa replay matched the stored transfer receipts at that period and staking claim receipts and state roots at three earlier Cacti periods. [Activation announcement][cacti-live] · [Operator guidance][taraxa-docs] · [v1.14.2 genesis][upstream-genesis] · [Retained mainnet replay][mainnet-replay] |
| Taraxa deployment evidence | Taraxa announced the shutdown of its public RPC and explorer. The published client, genesis and retained mainnet blocks establish the reference profile. They do not establish the current finalized period or which binaries operators run. [Shutdown announcement][rpc-shutdown] |
| Rustaxa | Source baseline `42ca67e06803b0a9cd66553915dc64f524da64c4`. The production transition selects the Taraxa profile by period. The separate correction stages have no network activation mapping. [Mainnet genesis][rust-genesis] · [Production selection][selection] · [Correction stages][corrections] |

The tables describe behavior in the cited code and recorded fork activations.
**Available** means the feature exists for the stated period. It does not certify
all Ethereum fixtures. **Different** identifies a behavior that applications may
observe. **Absent** means the implementation lacks the feature. **Outside scope**
covers Ethereum network rules that Taraxa replaces with its own protocol.

## Contract execution

The pinned Go VM defines what the upstream client executes. Rustaxa starts with
REVM's Istanbul instruction table and overrides selected instructions and gas
rules. It executes legacy bytecode through Taraxa's own frame, state, and fee
logic. [Go instruction table][go-opcodes] · [Rustaxa profile][profile] · [Frame driver][driver]

| Feature | Taraxa behavior and Ethereum difference |
| --- | --- |
| Core instructions and state | **Available.** Stack arithmetic and logic, hashing, memory, calldata, jumps, persistent storage, account and code queries, logs, value transfers, the CALL family, CREATE and CREATE2, return data, and REVERT. Taraxa uses its own gas and state rules. [Instruction table][go-opcodes] · [Frame tests][frame-tests] |
| Byzantium and Constantinople instructions | **Available.** STATICCALL, RETURNDATASIZE, RETURNDATACOPY, REVERT, shifts, EXTCODEHASH and CREATE2. Taraxa preserves its own copy validation and frame-admission order. [Go instruction table][go-opcodes] · [Rustaxa profile][profile] |
| Istanbul-era environment and storage | **Different.** CHAINID and SELFBALANCE are available. Taraxa charges 68 gas per nonzero transaction calldata byte. Istanbul charges 16 under [EIP-2028](https://eips.ethereum.org/EIPS/eip-2028). Taraxa SLOAD costs 800 gas. Its net SSTORE schedule uses 200 gas for no-op and dirty writes. KECCAK256 has a 6-gas base plus 6 gas per input word, before memory expansion. Ethereum's Istanbul BN254 gas reductions are absent. [Go instruction table][go-opcodes] · [Transaction codec][tx] · [Rustaxa profile][profile] · [BN254 implementation][curves] |
| Berlin state-access pricing | **Absent.** EIP-2929 warm and cold account and storage charging, and EIP-2930 access-list processing. Code that relies on a fixed gas stipend or exact gas can behave differently. [Berlin and later forks][fork-backfill] · [Rustaxa profile][profile] |
| London fee and execution rules | **Absent.** BASEFEE (`0x48`, EIP-3198), EIP-1559 base-fee pricing, EIP-3529 refund reductions, and the EIP-3541 ban on deploying runtime code that starts with `0xef`. [Code deposit][deposit] · [London specifications][fork-backfill] · [Profile boundary test][profile-tests] · [Fee settlement][envelope] |
| Paris block context | **Different.** Opcode `0x44` retains DIFFICULTY behavior. Taraxa does not supply the beacon-chain randomness defined by PREVRANDAO (EIP-4399). CHAINID, block number, timestamp, beneficiary, gas limit and BLOCKHASH use Taraxa's chain context. [Paris specifications][fork-backfill] · [Go instruction table][go-opcodes] · [Rustaxa host][host] |
| Shanghai | **Available.** PUSH0 (`0x5f`, EIP-3855) exists in the Californicum profile. **Absent.** The Istanbul-based creation path does not apply EIP-3860 initcode metering and its size limit, or EIP-3651 warm beneficiary access. Beacon-chain withdrawals (EIP-4895) are **outside scope**. [Shanghai specifications][fork-backfill] · [Rustaxa profile][profile] · [Creation path][create] |
| Cancun memory copy | **Available from Ficus.** MCOPY (`0x5e`, EIP-5656). [Rustaxa profile][profile] · [MCOPY vectors][mcopy] |
| Cancun transient storage | **Different.** Californicum and later keep legacy TLOAD/TSTORE at `0xb3`/`0xb4`. Cacti also accepts Ethereum's `0x5c`/`0x5d`. Historical transient writes are not reverted with a reverted frame as EIP-1153 requires. Rustaxa has an isolated correction. [EIP-1153][transient-eip] · [Rustaxa profile][profile] · [Correction tests][transient-tests] |
| Cancun SELFDESTRUCT | **Different.** Taraxa keeps the historical deletion lifecycle and refund rules. Ethereum's EIP-6780 normally preserves code and storage after SELFDESTRUCT, except for a contract created in that transaction. The isolated Rustaxa refund correction does not implement EIP-6780. [EIP-6780][selfdestruct-eip] · [Taraxa lifecycle][lifecycle] · [Correction stages][corrections] |
| Cancun blobs and beacon roots | **Absent.** BLOBHASH and BLOBBASEFEE (`0x49` and `0x4a`), blob transactions KZG point evaluation, and the EIP-4788 beacon-root system contract. [Dencun specifications][dencun] · [Go instruction table][go-opcodes] · [Go precompiles][go-precompiles] |
| Prague | **Absent.** EIP-7702 EOA code delegation, EIP-7623 calldata cost floor, and EIP-2935 state-backed block-hash history. BLS12-381 is **different** as shown below. EIP-7685 execution requests and the associated Ethereum validator operations are **outside scope**. [Pectra specifications][pectra] · [Rustaxa profile][profile] · [Transaction codec][tx] · [Production transition][selection] |
| Osaka and BPO | **Absent.** CLZ (`0x1e`, EIP-7939), Ethereum's Osaka MODEXP bounds and repricing, and blob fee and capacity updates. P-256 is available from Cacti, with the qualification below. Ethereum's transaction gas cap, RLP block size limit and gas-limit defaults are **different** from Taraxa's own limits. PeerDAS, proposer lookahead and eth/69 are **outside scope**. [Fusaka specifications][fusaka] · [Rustaxa profile][profile] · [MODEXP][modexp] · [Taraxa genesis][rust-genesis] |

| Earlier Ethereum fork | Contract and transaction rules to compare |
| --- | --- |
| Frontier and Homestead | **Available.** Legacy accounts, Keccak transaction hashes, secp256k1 signatures, DELEGATECALL, and failure on insufficient code-deposit gas. Contract creation pays a 53,000 intrinsic gas base and 200 gas per byte of runtime code. [Go instruction table][go-opcodes] · [Transaction codec][tx] · [Code deposit][deposit] |
| Tangerine Whistle and Spurious Dragon | **Available.** CALL gas forwarding uses the EIP-150 63/64 limit. Legacy EIP-155 signatures, the 24,576-byte runtime code limit and 50 gas per EXP exponent byte are present. Check empty-account cleanup and account commitments against both networks' state fixtures. [Frame rules][frame] · [Gas table][go-gas] · [Transaction codec][tx] · [Journal lifecycle][lifecycle] |
| Byzantium | **Available.** Return data, REVERT and STATICCALL, status receipts, and precompiles for MODEXP and BN254. See the precompile and receipt rows for Taraxa differences. [Go instruction table][go-opcodes] · [Go precompiles][go-precompiles] · [Receipt encoding][receipts] |
| Constantinople and Petersburg | **Available.** Shifts, EXTCODEHASH and CREATE2. Taraxa applies its own net SSTORE schedule. [Go instruction table][go-opcodes] · [Rustaxa profile][profile] |

Earlier Ethereum upgrades also changed proof-of-work difficulty, rewards,
historical state migrations and networking. Those parts are **outside scope**.
An exhaustive fixture run for the older instruction and state rules remains
open. [Ethereum fork history][eth-history] · [Legacy Ethereum fixtures][legacy-fixtures]

## Precompiles and native contracts

Short addresses below are left-padded to 20 bytes. For Ficus and Cacti, the Go
registry and Rustaxa dispatch give the same address assignments in this inventory.
Test gas and invalid input separately from successful output.
[Go precompiles][go-precompiles] · [Rustaxa dispatch][dispatch]

| Address | Feature | Taraxa behavior |
| --- | --- | --- |
| `0x01`–`0x04` | ECRECOVER, SHA-256, RIPEMD-160, identity | **Available** in all profiles. ECRECOVER and transaction signature admission use separate rules. [Original precompiles][original] |
| `0x05` | MODEXP | **Different.** Original EIP-198 pricing and Taraxa's historical length handling. Berlin EIP-2565 and Osaka EIPs 7823 and 7883 are absent. [MODEXP][modexp] · [Fusaka specifications][fusaka] |
| `0x06`–`0x08` | BN254 add, multiply, pairing | **Different.** Original pricing (500, 40,000, and 100,000 plus 80,000 per pair). Ethereum's EIP-1108 repricing is absent. [BN254 implementation][curves] · [EIP-1108][bn-eip] |
| `0x09` | BLAKE2F | **Available from Ficus.** [Rustaxa dispatch][dispatch] |
| `0x0a` | KZG point evaluation | **Absent.** [Go precompiles][go-precompiles] |
| `0x0b`–`0x13` in Ficus, `0x0b`–`0x11` in Cacti | BLS12-381 | **Different.** Ficus has nine operations, including dedicated G1 and G2 multiply. Cacti removes those two entries and uses the seven address assignments in EIP-2537. Taraxa retains different gas and input validation rules. For example, Taraxa G1ADD costs 600 gas and Ethereum charges 375. [Taraxa BLS registry][bls] · [EIP-2537][bls-eip] |
| `0x0100` | P-256 verification | **Available from Cacti.** The address and 6,900 gas cost match EIP-7951. Ethereum-vector parity for the full input domain remains unverified in this inventory. [Taraxa P-256][p256] · [EIP-7951][p256-eip] |
| `0xfa1c` | Falcon-512 verification | **Taraxa extension from Cacti.** Use the Taraxa ABI and gas schedule. [Falcon implementation][falcon] |
| Taraxa native addresses | Staking, slashing and other system execution | **Taraxa extensions.** DPoS at `0xfe`, slashing at `0xee`, and bridge system transactions follow the Taraxa period and state rules. Ethereum system contracts and the Ethereum Engine API are outside this compatibility scope. [Native execution][native] · [System transaction planning][system-plan] |

Taraxa also installs application contract bytecode at protocol-selected
addresses. Examples include Safe, MultiSend, Permit2, CreateX, and EntryPoint
v0.6 and v0.7. The native code selector records the deployment periods,
addresses and bytecode. ERC-4337 wallet support also requires a compatible
bundler. Bundler availability remains unverified. [Native code selector][native-code] ·
[Contract sources][native-assets] · [ERC-4337][erc4337]

## Sending transactions

Encode signed transactions as a nine-field legacy RLP list. The validator accepts
legacy and EIP-155 signing payloads and hashes the received bytes. Configure
clients to use a legacy transaction with one `gasPrice` and sign for chain ID
841 on mainnet. [Rustaxa transaction decoder][tx] · [Upstream v1.14.2 decoder][cpp-tx]

| Feature | Taraxa behavior |
| --- | --- |
| Legacy transactions | **Available.** Native value transfer, contract creation and contract call. Contract calls can use standard Ethereum ABI encoding. [Transaction decoder][tx] · [RPC contract test][blackbox] |
| Typed envelopes | **Absent.** EIP-2718 framing and types 1 (EIP-2930), 2 (EIP-1559), 3 (EIP-4844), and 4 (EIP-7702). A working `eth_call` does not establish that the wallet's signed transaction type will be accepted. [Transaction decoder][tx] · [Upstream decoder][cpp-tx] |
| Fees, ordering and nonces | **Different.** Taraxa uses a single gas price, its own admission limits, and finalized DAG order. Gaps can occur in a sender's nonces. Under Cornus, if a sender cannot cover the gas fee and the transaction nonce is at least the account nonce, execution charges the affordable gas and advances the account nonce to the transaction nonce plus one. [Admission and settlement][envelope] · [Mainnet limits][rust-genesis] |
| Receipts and commitments | **Different.** Ethereum-style transaction hashes, logs and receipts serve applications. Taraxa orders and publishes execution by finalized period, with its own block context, rewards, receipt construction and state commitment rules. Validate canonical Taraxa results by replay. [Period transition][selection] · [RPC block encoding][block-rpc] · [Retained mainnet replay][mainnet-replay] |

## JSON-RPC and tooling

The [RPC guide](RPC.md) owns the Rustaxa interface. The upstream C++ method list is
a reference for historical clients. Both source trees expose the same 34 of 51
`eth_*` and `net_*` method names in the Execution API source baseline. The comparison checks registration. Each
method's parameters, response fields and errors require separate tests. Endpoint
configuration and retention also affect availability. [Rustaxa registrations][rpc-source] ·
[Upstream ETH RPC][cpp-rpc] · [Ethereum Execution API][execution-api] · [API source baseline][execution-api-source]

| Surface | Rustaxa behavior |
| --- | --- |
| Network and state reads | Core `eth_chainId`, `eth_blockNumber`, `eth_syncing`, block, transaction, receipt, account, code, and storage reads, plus `net_*`. Account reads map `pending`, `safe`, and `finalized` to the latest finalized state. History depends on retained data. [RPC guide](RPC.md) · [Block selectors][selectors] |
| Simulation and submission | `eth_call`, `eth_estimateGas`, `eth_gasPrice`, and `eth_sendRawTransaction` are available. Calls use legacy transaction fields. State and block overrides, access lists, and modern fee fields are outside the supported call interface. The node accepts locally signed legacy bytes. [Call handlers][calls] · [Call parameters][call-parameters] |
| Filter and subscription workflows | Logs, block and pending filters, and WebSocket subscriptions are available. The head and log subscriptions deliver finalized data. Validate the payload and ordering contract your indexer uses. [RPC guide](RPC.md#websocket-subscriptions) |
| Fee and configuration methods absent in both clients | `eth_baseFee`, `eth_blobBaseFee`, `eth_feeHistory`, `eth_maxPriorityFeePerGas`, `eth_capabilities`, `eth_config`. |
| State and block methods absent in both clients | `eth_getBlockAccessList`, `eth_getHeaderByHash`, `eth_getHeaderByNumber`, `eth_getProof`, `eth_getStorageValues`. |
| Simulation and signing methods absent in both clients | `eth_createAccessList`, `eth_fillTransaction`, `eth_sendTransaction`, `eth_sign`, `eth_signTransaction`, `eth_simulateV1`. |
| Diagnostics | Debug and OpenEthereum-style tracing require `--rpc.debug`. They have their own methods and result contracts. [RPC guide](RPC.md#optional-diagnostics) |

## Compiling contracts

Pin both the Solidity compiler and `evmVersion`. Test deployment and calls on
the target Taraxa profile. The local five-validator release test passed
deployment, calls, gas estimates, receipts, logs, and filters for a Solidity
0.6.12 fixture built for Byzantium. This run used Rustaxa release revision
`1f96305fa9fbd17a4bd36a438c71b4cf7a38f104`, which has the same VM and RPC
source as the inventory baseline and differs in packet handling.
A compiler can emit Shanghai's PUSH0 and the resulting contract can still
depend on a different gas or creation rule.
[Solidity compiler targets][solidity] · [Solidity fixture][greeter] · [RPC contract test][blackbox]

## Validation against Ethereum and Taraxa

Use the Ethereum executable specs and fixtures to measure Ethereum behavior.
Use the pinned upstream client and Taraxa replay to establish Taraxa behavior.
A difference between those results identifies a compatibility gap. Changing
active Taraxa rules requires network agreement. [Ethereum Execution Specs][eels] ·
[Fixture releases][fixtures] · [Architecture decisions](GRAVITY.md) ·
[Release qualification](evm_cutover_validation.md)

1. Pin a fixture release and fork for each feature. Start with Istanbul for the
   inherited instruction families, the legacy fixtures for earlier rules, and
   Berlin through Osaka/BPO2 for later changes. Preserve the fixture ID, fork,
   inputs, and reference result.
2. Run applicable state fixtures through Rustaxa's execution entry points with
   equivalent prestate, bytecode, transaction and block inputs. Compare admission,
   return data or revert, gas, logs and post-state. Compare raw transaction bytes
   and encoded receipts or roots only where both protocols specify the same
   encoding and commitment. Use bytecode tests for VM features, and block or
   transaction fixtures for rules such as type-2 admission and fee settlement.
3. Run the same relevant cases against the pinned Taraxa Go VM or C++ release.
   Record matches, expected Taraxa differences, unexpected Rustaxa differences,
   and cases that could not run. Preserve divergent inputs. The existing
   reference tests cover instruction gates, frames, gas and precompiles. The
   state fixture comparison below uses a separate test runner. Full
   conformance and upstream Go replay of the differences remain open.
4. Exercise RPC schemas and errors independently against the [Execution API
   tests][rpc-tests]. Use the release validator for deploy, call, estimate,
   send, receipt, logs, and restart. A working VM fixture cannot establish RPC
   compatibility. On a reachable mainnet endpoint, capture chain ID, client
   version, finalized period and hash, then use read-only calls to check the
   applicable fork. Use retained data for historical and restart tests.
   [Black-box suite][blackbox] · [Retained mainnet replay][mainnet-replay]

### State fixture run on 2026-12-06

The Ethereum Execution Layer Specification (EELS) Python transition tool ran
the selected [tests@v21.0.3 fixtures][fixture-baseline] at Ethereum revision
`391d8a05d5cb182542ac7e7330c858b6ee03f990`. The comparison used Rustaxa
revision `42ca67e06803b0a9cd66553915dc64f524da64c4`, historical Cacti rules,
and Cornus envelope rules. Additional probes covered Californicum, Ficus, and
the isolated transient rollback correction.

The reference run checked the published Ethereum state root, logs hash, and
rejection expectation. For successful admission, it also checked the receipt's
transaction hash against the exact signed fixture bytes. Rustaxa decoded those
bytes with its legacy decoder and ran the transaction through the ordinary CALL
or CREATE driver with the active stateless precompile registry. The runner used
the fixture chain ID 1 and block context, and an in-memory account reader.

A match means agreement on the result fields that the fixture exposes. These
are admission, receipt status where available, total gas used, ordered logs,
and account existence, nonce, balance, code and storage after fee adjustments.
The comparison reverses each chain's sender fee debit and Ethereum's beneficiary
credit for executions admitted by both chains. The Rustaxa transaction driver
runs before its period reward distribution. Rejection comparisons retain all
state changes. Ethereum roots checked the reference run. The test did not
construct or compare a Taraxa commitment.

The run compared **4,781 cases** across 16 Ethereum fork configurations from
Frontier through Osaka, BPO1, and BPO2. The corpus contains 4,755 released cases
and 26 locally generated probes. EELS reproduced the published reference
results for all selected cases after the runner supplied the omitted block hash
in one Frontier fixture and preserved the original signatures on unprotected
legacy transactions.

| Result | Cases |
| --- | ---: |
| Both executed and all compared fields matched | 523 |
| Both rejected, with no observed state difference | 442 |
| Admission differed | 1,099 |
| Both rejected, with different state effects | 4 |
| Both executed, with a gas, status, log, or state difference | 2,713 |

Rustaxa's legacy decoder rejected 1,087 typed transactions that Ethereum
accepted. Of those, 325 were type 1, 193 type 2, 501 type 3, and 68 type 4.
The other 12 admission differences were legacy transactions accepted by the
Rustaxa driver and rejected by EELS. These outcomes describe the decoder and
execution driver. The run did not apply Rustaxa's network admission checks.
Gas differed in 2,710 of the 3,236 cases that both drivers executed.

| Feature | Observed result |
| --- | --- |
| PUSH0 | The isolated legacy probe matched at 21,004 gas on Californicum, Ficus, and Cacti. The ten released Shanghai cases matched receipt status, logs, and normalized state. Nine differed in total gas. [Ethereum PUSH0 tests][push0-fixture] |
| MCOPY | The isolated memory copy and log matched at 21,667 gas on Ficus and Cacti. Californicum rejected the opcode. |
| BASEFEE and CLZ | Ethereum executed both probes and emitted the expected log. Rustaxa stopped at the unavailable opcode in each case. [EIP-3198][basefee-eip] |
| BLOBHASH and BLOBBASEFEE | The BPO2 reference probes executed and logged a result. Rustaxa stopped at the unavailable opcode, even with a legacy envelope. The probes exercised contract instructions. They did not exercise BPO2 block or blob fee transitions. |
| Transient storage rollback | The released Cancun CALLCODE case left the caller's slot 1 at 1 on historical Cacti. EELS left it at zero. The isolated rollback correction matched storage. Gas still differed, with 28,513 on Ethereum, 43,363 on historical Cacti, and 23,563 with the correction. [Ethereum transient storage tests][transient-fixture] |
| P-256 | Two Osaka probes used legacy transactions so they reached the precompile on both chains. Both matched the recorded return size and value for one valid signature and one invalid signature. Total transaction gas differed. These two probes do not establish EIP-7951 parity for all inputs. |

This run covers selected single-transaction state fixtures. It does not qualify
Ethereum block validation, Engine API, RPC behavior, state commitments, reward
distribution, or a full fork. The state fixture comparison does not check direct
return or revert bytes. A probe can expose them through storage or logs.

## Slashing proof signatures

When verifying slashing proofs, Rust follows the pinned default Go recovery backend. In this path, bit `0x04` in the recovery byte marks compressed-key metadata. Bytes 0 through 7 select recovery coordinates after clearing that bit. Bytes 8 and above are invalid. Valid high-S aliases recover by normalizing the local signature and toggling parity. The signed bytes remain the input to the transaction hash.

Existing Magnolia checks and proof ordering still apply. For replay, use the hash, gas, receipts, and state roots for the actual signed bytes. [Slashing verification](../crates/rustaxa-consensus/src/slashing/verification.rs) · [Recovery vectors](../crates/rustaxa-consensus/src/slashing/tests/signature_recovery.rs)

[fusaka]: https://eips.ethereum.org/EIPS/eip-7607
[glamsterdam]: https://ethereum.org/roadmap/glamsterdam/
[cacti-live]: https://w.twstalker.com/taraxa_project/status/2016627329993212055
[taraxa-docs]: https://github.com/Taraxa-project/taraxa-documentation
[upstream-genesis]: https://github.com/Taraxa-project/taraxa-node/blob/cacfeb64791255cafa8a638dc0d536361fc732fb/libraries/cli/include/cli/config_jsons/mainnet/mainnet_genesis.json
[mainnet-replay]: ../crates/rustaxa-execution/src/production_transition/tests/retained_mainnet.rs
[rpc-shutdown]: https://w.twstalker.com/taraxa_project/status/2031039710278058142
[rust-genesis]: ../crates/rustaxa-config/assets/genesis/mainnet.json
[selection]: ../crates/rustaxa-execution/src/production_transition.rs
[corrections]: ../crates/rustaxa-types/src/evm_correction.rs
[go-opcodes]: https://github.com/Taraxa-project/taraxa-evm/blob/6c7e5338b22d5e596cc2365a88d1f94840e1ee1b/core/vm/jump_table.go
[go-precompiles]: https://github.com/Taraxa-project/taraxa-evm/blob/6c7e5338b22d5e596cc2365a88d1f94840e1ee1b/core/vm/contracts.go
[profile]: ../crates/rustaxa-evm/src/profile.rs
[driver]: ../crates/rustaxa-evm/src/driver.rs
[frame-tests]: ../crates/rustaxa-evm/tests/nested-frame-reference.rs
[curves]: ../crates/rustaxa-evm/src/curve_precompiles.rs
[fork-backfill]: https://eips.ethereum.org/EIPS/eip-7568
[profile-tests]: ../crates/rustaxa-evm/tests/profile-reference.rs
[envelope]: ../crates/rustaxa-evm/src/envelope.rs
[host]: ../crates/rustaxa-evm/src/host.rs
[create]: ../crates/rustaxa-evm/src/driver/create_frame.rs
[mcopy]: ../crates/rustaxa-evm/tests/mcopy-reference.rs
[transient-eip]: https://eips.ethereum.org/EIPS/eip-1153
[transient-tests]: ../crates/rustaxa-evm/tests/corrected_rules/transient_storage.rs
[selfdestruct-eip]: https://eips.ethereum.org/EIPS/eip-6780
[lifecycle]: ../crates/rustaxa-evm/src/journal/lifecycle.rs
[dencun]: https://eips.ethereum.org/EIPS/eip-7569
[pectra]: https://eips.ethereum.org/EIPS/eip-7600
[eth-history]: https://ethereum.org/en/history/
[dispatch]: ../crates/rustaxa-evm/src/driver/stateless_dispatch.rs
[original]: ../crates/rustaxa-evm/src/stateless.rs
[modexp]: ../crates/rustaxa-evm/src/modexp.rs
[bn-eip]: https://eips.ethereum.org/EIPS/eip-1108
[bls]: ../crates/rustaxa-evm/src/bls.rs
[bls-eip]: https://eips.ethereum.org/EIPS/eip-2537
[p256]: ../crates/rustaxa-evm/src/p256.rs
[p256-eip]: https://eips.ethereum.org/EIPS/eip-7951
[falcon]: ../crates/rustaxa-evm/src/falcon.rs
[native]: ../crates/rustaxa-execution/src/native.rs
[system-plan]: ../crates/rustaxa-execution/src/production_transition.rs
[tx]: ../crates/rustaxa-types/src/transaction.rs
[cpp-tx]: https://github.com/Taraxa-project/taraxa-node/blob/cacfeb64791255cafa8a638dc0d536361fc732fb/libraries/types/transaction/src/transaction.cpp#L42-L67
[blackbox]: ../crates/rustaxa-blackbox/README.md
[block-rpc]: ../crates/rustaxa-public-api/src/rpc/block/header.rs
[rpc-source]: ../crates/rustaxa-public-api/src/rpc_service.rs
[cpp-rpc]: https://github.com/Taraxa-project/taraxa-node/blob/cacfeb64791255cafa8a638dc0d536361fc732fb/libraries/core_libs/network/rpc/eth/Eth.cpp
[execution-api]: https://ethereum.github.io/execution-apis/docs/quickstart/
[selectors]: ../crates/rustaxa-public-api/src/rpc/account/parameters.rs
[calls]: ../crates/rustaxa-public-api/src/rpc/calls.rs
[call-parameters]: ../crates/rustaxa-public-api/src/rpc/calls/parameters.rs
[solidity]: https://docs.soliditylang.org/en/latest/using-the-compiler.html#setting-the-evm-version-to-target
[greeter]: ../crates/rustaxa-blackbox/tests/fixtures/Greeter.sol
[eels]: https://github.com/ethereum/execution-specs
[fixtures]: https://github.com/ethereum/execution-specs/releases
[rpc-tests]: https://ethereum.github.io/execution-apis/docs/tests/
[deposit]: ../crates/rustaxa-evm/src/frame.rs
[frame]: ../crates/rustaxa-evm/src/driver/call_frame.rs
[go-gas]: https://github.com/Taraxa-project/taraxa-evm/blob/6c7e5338b22d5e596cc2365a88d1f94840e1ee1b/core/vm/gas_table.go
[receipts]: ../crates/rustaxa-execution/src/result_codec.rs
[legacy-fixtures]: https://github.com/ethereum/tests/releases
[execution-api-source]: https://github.com/ethereum/execution-apis/tree/ea956d3f4e433b6896d5d7b23fd0e6f96aef424c/src
[native-code]: ../crates/rustaxa-types/src/native_code.rs
[native-assets]: ../crates/rustaxa-types/assets/native-code/README.md
[erc4337]: https://eips.ethereum.org/EIPS/eip-4337
[fixture-baseline]: https://github.com/ethereum/execution-specs/releases/tag/tests%40v21.0.3
[basefee-eip]: https://eips.ethereum.org/EIPS/eip-3198
[push0-fixture]: https://github.com/ethereum/execution-specs/blob/tests%40v21.0.3/tests/shanghai/eip3855_push0/test_push0.py
[transient-fixture]: https://github.com/ethereum/execution-specs/blob/tests%40v21.0.3/tests/cancun/eip1153_tstore/test_tstorage.py
