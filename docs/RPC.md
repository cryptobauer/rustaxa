# Validator JSON-RPC

The [operator example](example_config.toml) serves JSON-RPC over HTTP on port 7777 and WebSocket on port 8777. Send positional parameters in a JSON array. Query the running node to see which modules are enabled.

```sh
curl -sS http://127.0.0.1:7777 -H 'Content-Type: application/json' \
  -d '{"jsonrpc":"2.0","id":1,"method":"rpc_modules","params":[]}'
```

The base response lists `eth`, `net`, and `taraxa`. A node with optional diagnostic methods enabled also lists `debug` or `test`. An unknown method returns JSON-RPC error `-32601`.

## HTTP request limits

The listener accepts up to 8,192 live connections. Additional connections wait
in the kernel listen queue. Up to 3,072 connections can process HTTP at once.
A socket waits for the first byte before it requests a processing slot. The
30-second header deadline includes both waits. The HTTP parser returns HTTP 431 if the request head exceeds its 32 KiB buffer.
The maximum request body is 1 MiB. The listener
permits up to 32 larger or chunked uploads at once. A request with a declared
body length of 4 KiB or less can proceed without a large upload slot.

The listener gives a request 30 seconds to acquire upload capacity and send
its body. It returns HTTP 408 if that deadline expires and HTTP 413 for a body
over the size limit. Synchronous dispatch uses the configured RPC worker
count. At most 64 calls can hold reply slots, including calls that wait for a
worker. Each connection closes after its reply or 30 seconds after dispatch
completes if the reply has not flushed to the socket. [HTTP listener](../crates/rustaxa-public-api/src/http.rs)

## Ethereum and network queries

| Task | Methods and behavior |
| --- | --- |
| Identify the chain | `eth_chainId` returns a hex quantity, or null for chain zero. `net_version` returns a decimal string. |
| Read the finalized chain | `eth_blockNumber`, `eth_getBlockByNumber`, `eth_getBlockByHash`, `eth_getTransactionByHash`, `eth_getTransactionReceipt`, and `eth_getBlockReceipts`. Block responses include the `totalReward` field. |
| Read account state | `eth_getBalance`, `eth_getTransactionCount`, `eth_getCode`, `eth_getStorageAt`, and `eth_getStorageRoot`. For account reads, `pending` selects the same state as `latest`. |
| Execute or submit | `eth_call`, `eth_estimateGas`, `eth_gasPrice`, and `eth_sendRawTransaction`. Submit a signed legacy transaction envelope. |
| Read logs | Use `eth_getLogs` for a query, or create a filter with `eth_newFilter` and poll it with `eth_getFilterChanges`. Release the filter with `eth_uninstallFilter`. |
| Inspect the network | `net_peerCount` counts ready peers. `net_listening` reports whether the P2P listener is running. `eth_syncing` returns false when idle and an object with `startingBlock`, `currentBlock`, and `highestBlock` during sync. |

For parameter decoding, result fields, and additional registered methods, see the [RPC handlers](../crates/rustaxa-public-api/src/rpc). For transaction encoding, see [EVM compatibility](EVM_COMPATIBILITY.md).

## Chain RPC methods

Use hexadecimal strings such as `"0x10"` for period and level arguments. Pass boolean flags as JSON booleans. Missing data has a method-specific result.

| Method | Parameters in order | Result |
| --- | --- | --- |
| `taraxa_protocolVersion` | none | Protocol version as a hex quantity |
| `taraxa_getVersion` | none | Build metadata for this executable |
| `taraxa_getConfig` | none | Selected chain genesis |
| `taraxa_getNodeVersions` | none | Versions observed in recent PBFT blocks and validator vote counts |
| `taraxa_getChainStats` | none | PBFT period, executed DAG block count, and executed transaction count |
| `taraxa_dagBlockLevel`, `taraxa_dagBlockPeriod` | none | Latest DAG level or period |
| `taraxa_getDagBlockByHash` | hash, full transactions | DAG block, or null for an unknown hash |
| `taraxa_getDagBlockByLevel` | level, full transactions | Array of DAG blocks |
| `taraxa_getScheduleBlockByPeriod` | period | PBFT schedule block including ordered DAG hashes, or null |
| `taraxa_pbftBlockHashByPeriod` | period | PBFT hash, or an empty string |
| `taraxa_getPeriodLambda` | period | Stored lambda as a hex quantity, or an empty string |
| `taraxa_yield`, `taraxa_totalSupply` | period | DPoS yield or total supply as a hex quantity |
| `taraxa_getPillarBlockData` | period, include signatures | Pillar data, or null if unavailable or outside a pillar period |

For example, `["0x10",false]` requests the DAG blocks at level 16 with transaction hashes. [Chain RPC handlers](../crates/rustaxa-public-api/src/rpc/chain.rs)

When requested, Pillar block signatures contain `r` and `vs`. The top bit
of `vs` holds the recovery ID parity. The other 255 bits come from `s`.
An even recovery ID clears the top bit even if it was set in the stored
signature. The archived C++ implementation retained that bit for these votes.
[Historical comparison](https://github.com/cryptobauer/rustaxa/blob/e911d417525e5eb6e49ab0732b45a45217bc96fe/doc/rust_types_review.md#protocol-decisions-for-separate-review) ·
[Vote encoding](../crates/rustaxa-types/src/pillar/vote.rs) ·
[RPC fields](../crates/rustaxa-public-api/src/rpc/chain/encoding.rs)

## WebSocket subscriptions

The listener accepts frames and messages up to 16 MiB each. It caps both
compression windows at 14 bits when negotiating `permessage-deflate`.
For fragmented compressed messages, keep both the combined compressed payload
and the decoded message within the message limit.
[Listener](../crates/rustaxa-public-api/src/websocket.rs) ·
[Negotiation](../crates/rustaxa-public-api/src/websocket/upgrade.rs)

When changing the transport, test the limit and the first byte above it,
fragmented messages with an intervening ping, compression negotiation,
slow subscribers and shutdown. [Listener tests](../crates/rustaxa-public-api/src/websocket/tests.rs)

On an open WebSocket connection, send a subscription request such as the following.

```json
{"jsonrpc":"2.0","id":1,"method":"eth_subscribe","params":["newHeads"]}
```

The response contains a subscription ID. Subsequent `eth_subscription` notifications carry that ID in `params.subscription` and the event in `params.result`. Pass the ID to `eth_unsubscribe` on the same connection to stop delivery.

| Topic | Event payload |
| --- | --- |
| `newHeads` | Finalized block header with transaction hashes |
| `newPendingTransactions` | Transaction hash |
| `logs` | A matching finalized log. An optional filter object selects addresses and topics. |
| `newDagBlocks` | Admitted DAG block hash. Pass `true` as the second parameter for the block object. |
| `newDagBlocksFinalized` | Finalized DAG pivot hash in `block` and its PBFT `period` |
| `newPbftBlocks` | PBFT block hash. Pass `true` for the schedule block object. |
| `newPillarBlockData` | Pillar block data. Pass `true` to include signatures. |

## Optional diagnostics

Start the validator with `--rpc.debug` for historical period, staking, and execution queries. For example, `debug_getPeriodTransactionsWithReceipts`, `debug_getPeriodDagBlocks`, and `debug_getPreviousBlockCertVotes` each take a period string. The certificate response includes the round, total vote count, and votes, or an empty object when the bundle is absent. Debug also enables `debug_traceCall`, `debug_traceTransaction`, `trace_call`, `trace_replayTransaction`, and `trace_replayBlockTransactions`. [Debug queries](../crates/rustaxa-public-api/src/rpc/diagnostics/debug.rs) · [Trace parameters](../crates/rustaxa-public-api/src/rpc/diagnostics/trace.rs)

For a development network, `--rpc.enable-test-rpc` enables `get_account_address`, `get_peer_count`, `get_all_nodes`, `get_node_status`, `get_sortition_change`, `send_coin_transaction`, and `send_coin_transactions`. These wire names have no module prefix. [Test method parameters and results](../crates/rustaxa-public-api/src/rpc/diagnostics/test.rs)
