# Validator release qualification

Use this guide to verify compatibility and decide whether a validator release
can continue on an existing chain. For routine development checks, follow the
[repository guidelines](../AGENTS.md#changes-and-validation) and
[build guide](BUILDING.md#development-checks).

## Compatibility validation

Identify the supported releases, chain, period range and affected contracts.
Compare the candidate with the rules in force at each period. Use the
[execution cases](#select-cases-for-a-changed-execution-path) below to select
fixtures. For changes to the signer, build, compiler or target, include the
[VRF release checks](VRF_COMPATIBILITY.md#release-checks). Test upgrades
with the actual [release binary](#release-qualification).

For continuation tests, start with a qualified pair of existing stores.
Keep the primary store, concrete state store, and their finalized history together.
Fresh bootstrap, migration from an operator store, and coordinated network activation
require separate qualification.

For operator tasks, see [private chain replay](#replay-an-older-private-chain),
[staged upgrades](#upgrade-peers-in-stages) and
[downgrades](#downgrade-after-certified-v2-publication).

### Publication and recovery fixtures

To exercise publication and recovery for ordinary and certified periods, run both commands from the repository root. Each case creates private temporary stores.

```sh
cargo test --locked -p rustaxa-execution --features production_integration_test --lib fixture_tests
cargo test --locked -p rustaxa-execution --features production_integration_test --lib publication_tests::block_state_overlay::recovery
```

Confirm that both filters run tests. Check ordinary and certified execution,
restart at each interruption, recovery of v1 and v2 intents before the next
period, and rejection of changed v2 inputs before writes.

### Select cases for a changed execution path

| Changed behavior | Observation through the caller |
| --- | --- |
| Transaction admission or frame creation | Use a wide nonce, a nonce skip, a creation collision, or a nested revert as applicable. Compare address, gas, root and the next call with the reference for the applicable fork. |
| Historical state reads | Bind the lookup to its period and root. Exercise present, absent, deleted, and unavailable history where the API distinguishes them. Check stored account bytes separately from the commitment encoding. |
| Commit or recovery | Interrupt on each side of publication using private store copies. Close all handles, reopen both stores, reconcile their finalized periods, read the prior receipt, and finalize the next signed period. |
| Gas estimation or replay | Check the minimum successful gas and its adjacent failure, or compare the ordered trace and error through the affected public method. |
| Fork or selector dispatch | Exercise the last supported case and its adjacent cases through normal dispatch. Check the error, gas, subsequent transaction, and durable result. Keep height limits from qualification fixtures out of production selection. |

### Compare execution and RPC results

For ordering changes, compare the finalized transaction sequence with the
[C++ finalization fixture](../crates/rustaxa-consensus/tests/fixtures/finalization_order/README.md).
For staking changes, replay the [Go DPoS fixtures](../crates/rustaxa-execution/tests/fixtures/dpos_parity/README.md)
against their retained parent states.

Use the [EVM compatibility inventory](EVM_COMPATIBILITY.md#validation-against-ethereum-and-taraxa)
to select the reference implementation and fixture release.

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
3. For inherited Taraxa behavior, pin the relevant Go VM or C++ release and run matching cases. For later changes use the agreed rules for that period.
   Record matches, expected Taraxa differences, unexpected Rustaxa differences,
   and cases that could not run. Preserve divergent inputs. The existing
   reference tests cover instruction gates, frames, gas and precompiles.
4. Exercise RPC schemas and errors independently against the [Execution API
   tests](https://ethereum.github.io/execution-apis/docs/tests/). Use the release validator for deploy, call, estimate,
   send, receipt, logs, and restart. A working VM fixture cannot establish RPC
   compatibility. For production-network qualification on a reachable mainnet endpoint, capture chain ID, client
   version, finalized period and hash, then use read-only calls to check the
   applicable fork. Use retained data for historical and restart tests.
   [Black-box suite](../crates/rustaxa-blackbox/README.md) · [Retained mainnet replay](../crates/rustaxa-execution/src/production_transition/tests/retained_mainnet.rs)

### Replay an older private chain

Use the original genesis to replay an older private chain. During sync, the
validator checks the first delayed pre-Cornus commitment against local
execution and verifies the block's certificate. Later blocks use the rule
recorded in finalized local history. Fresh chains use the state-root rule
when proposing blocks.

To resume a pre-Cornus replay, a pruned database must retain the first
delayed commitment or enough records to verify its latest finalized
commitment. If both proofs are missing, restore a backup or sync a fresh
database.

## Release qualification

Follow the [black-box setup and commands](../crates/rustaxa-blackbox/README.md#run-the-tests)
for the candidate binary. Confirm these cases ran and passed.

| Change | Required observation |
| --- | --- |
| Execution or recovery | `finalized_roots_survive_restart` checks roots and receipts across shutdown and forced termination. `ethereum_contract_calls_and_filters` exercises contract calls and filters. |
| Startup or store identity | Also run `operator_restart` with the [qualified seed](../crates/rustaxa-blackbox/README.md#tests-with-a-seed). Check the restored height and rejection of inconsistent stores. |

### Upgrade peers in stages

During a rolling upgrade, the validator uses the older DAG repair interval
for peers that do not advertise period-based repair. A busy chain can take
longer to finalize transfers until the active validators finish the upgrade.
Check usable peers and finalized height during the rollout.

### Downgrade after certified v2 publication

1. Stop the validator. Keep a matched backup of both stores, preserve the
   latest signing history and keep only one signer for the identity.
2. If a v2 intent is pending, use a compatible v2 release. [Startup](../crates/rustaxa-execution/src/production_owner/startup.rs)
   recovers pending publication before starting consensus. Check that the
   intent has cleared, both stores agree on the finalized head and the
   latest receipt is readable. Stop the validator before switching releases.
3. Proceed only if the older release has been qualified to reopen this
   store format and follow the active protocol. Otherwise stay on the
   compatible release. Never discard an intent or roll back signing history.

There is no signing switch for this procedure. The validator must withhold
signatures while syncing and resume automatically after safe catch-up when
eligible. It may already be caught up at startup. Check
[I2](GRAVITY.md#decision-scenarios) at the signer because a signature can
exist before broadcast.

### Storage engine upgrades

Run the [comparator lifetime regression](../crates/rustaxa-storage/src/db/tests/database_options_and_integrity.rs)
with `cargo test --locked -p rustaxa-storage descriptor_comparator_releases_after_close_and_failed_open`.
Open a private copy of a matched store pair from the previous release with
the candidate. Read an old receipt, finalize a new transaction, restart and
check both receipts. Record both native RocksDB versions. For releases that
support reopening stores in both directions, also run the
[mixed-release case](../crates/rustaxa-blackbox/README.md#mixed-release-test).

### Two-peer sync and historical traces

Use two peers on an isolated test network with separate identities and
compatible stores. Keep enough validators online to finalize periods.
Enable `--rpc.debug` on the private test listeners. Keep the original stores
for replay.

1. Finalize a signed transaction on the source chain while the second peer
   is behind. Record the transaction hash, block hash and receipt.
2. Let the second peer sync the period. Compare the block hash and
   `eth_getTransactionReceipt` result on both peers.
3. For the same transaction, compare `debug_traceTransaction` and
   `trace_replayTransaction` with the expected historical results. Use the
   same trace options on each peer. [Trace parameters](../crates/rustaxa-public-api/src/rpc/diagnostics/trace.rs)
4. Restart the synced peer with its original store pair. Repeat the receipt
   and trace checks. Verify that both peers agree on the next finalized period.

### Protocol activation and catch-up

Run the [offline activation and signing scenarios](GRAVITY.md#decision-scenarios)
with the release pair under review. Record both activation boundary results,
catch-up progress and when the validator first signs after recovery.

## Release evidence

Record the revision, commands, results and any divergent inputs.
Qualify the release binary from the intended source tree with its actual Cargo features, generated inputs, and linked libraries. When packaging changes selection, check an input that distinguishes the old package from the new one.

Require matching finalized roots, receipts and applicable trace results,
successful recovery and progress through the next period. Investigate any
unexpected divergence. Record skipped cases and missing inputs as gaps.
For production continuation, compare with the target network. For performance,
record the workload, baseline, hardware, resource use and finalized rate against
the release targets. For activation, verify both sides of the boundary and
record network agreement. Local tests alone cannot qualify these gates.
