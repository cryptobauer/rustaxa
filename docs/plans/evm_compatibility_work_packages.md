# EVM compatibility work packages

**Status:** Proposed working plan. Each protocol change requires a separate
activation decision.

**Scope:** Contract execution, signed transactions, and application tooling on
Taraxa. The [compatibility inventory](../EVM_COMPATIBILITY.md) owns current behavior
and measured results. [Gravity](../GRAVITY.md) owns accepted architecture rules.

**Completion:** Close this plan when every package has shipped, moved to an
owned work item, or received a recorded deferral. Put shipped behavior and test
evidence in the compatibility inventory. Put accepted architecture decisions in
Gravity. Update the inventory's link when this plan is retired.

## How to choose

Use Ethereum's activated rules as the starting point for behavior that contracts,
wallets, and indexers can observe. Prefer an exact match where the meaning and
inputs carry over. If a rule depends on Ethereum's chain architecture or has
unacceptable costs for Taraxa, describe how the alternative affects applications
and how users can detect the difference. Preserve Taraxa's PBFT and DAG ordering,
staking, and history model as design boundaries.
[Ethereum Execution Specs][eels] · [Gravity](../GRAVITY.md)

Use application workflows to set priorities. A signed type-2 deployment from a
standard wallet or SDK measures a concrete gain in portability. The 4,781-case
fixture run helps locate gaps. It includes many variants of the same feature
and omits network admission and period reward distribution.
[State fixture results](../EVM_COMPATIBILITY.md#state-fixture-run-on-2026-12-06)

Start **1, 2, and 3** in parallel. Design **4 and 5** together, with signed
type-2 submission as the first major interoperability milestone. Develop **6
and 7** as separate candidates so their migration and resource costs can be
reviewed independently. Start **8 or 9** when an application requirement
justifies the work. This order is for development. Activation can group
packages that share rules.

## Work packages

### 1. Repeatable compatibility tests

Turn the one-off comparison into a reproducible repository workflow. Pin the
Ethereum spec and fixtures. Maintain a small set for routine checks and a
larger qualification corpus. Record agreements, expected Taraxa differences,
unresolved differences, and cases that could not run. Keep Go or C++ replay for
historical Taraxa behavior. Use EELS and release-node tests for new
Ethereum-facing semantics. For each package, name an application workflow
and the fixture families that qualify it. This package can start before a
protocol decision. [Existing results](../EVM_COMPATIBILITY.md#state-fixture-run-on-2026-12-06) · [Release qualification](../RELEASE_QUALIFICATION.md)

### 2. Wallet, developer, and indexer RPC

Qualify the legacy workflow with standard tooling now. Improve the fields,
selectors, errors, gas estimates, receipts, logs, and subscriptions those tools
use. Check a supported Solidity target, token deployment, a state-changing
call, revert decoding, and event indexing across reconnect. Preserve Taraxa's
finalized view and document `pending`, `safe`, `finalized`, and pruned history
semantics. Add fee methods when package 5 can expose the required fee data.
Treat account proofs as separate storage work. A proof method needs a
commitment and retention contract that the client can verify.
[Rustaxa RPC](../RPC.md) · [Ethereum Execution API][execution-api]

### 3. Portable instructions and frame behavior

Qualify additive instructions such as CLZ and correct transient storage
rollback to match Ethereum. Preserve Taraxa's legacy transient opcode aliases
pending evidence about their use. Use the isolated rollback correction as a
starting point. Keep its activation choice separate from the other corrections
that Rustaxa can test in the same profile. Check zero and stack limits for CLZ,
and nested revert, call context, static calls, and cleanup between transactions
for transient storage. Include PUSH0 and MCOPY regression cases. Full EIP-1153
parity also needs the related storage rules in package 4.
[CLZ][clz] · [Transient storage][transient] · [Correction stages](../../crates/rustaxa-types/src/evm_correction.rs)

### 4. State access, refunds, and resource pricing

Design a coherent schedule for warm and cold access, access-list effects,
storage writes, refunds, and beneficiary access. Evaluate calldata pricing and
the calldata floor with an explicit byte and resource budget. This work changes
gas estimates, stipends, out-of-gas boundaries, and potentially persisted
results for existing contracts. Lowering nonzero calldata prices can allow
more bytes through a gas-limited DAG. Measure propagation, execution, disk I/O,
and voting under traffic with high calldata use and cold state access before
choosing limits. Compare gas-based controls with explicit byte limits. Use
Taraxa's workload to decide whether to adopt Ethereum's numerical gas and
size limits. Package 5 needs these access-list semantics before it can claim
type-1 or type-2 parity. [State access pricing][cold] · [Refund reductions][refunds] · [Calldata floor][calldata]

### 5. Typed transactions and fee market

Implement typed-envelope and receipt support across submission, pool admission,
DAG transport, finalized execution, storage, RPC, and replay. Keep legacy
transactions in the workflow. Prepare the codec independently and qualify
types 1 and 2 with the gas rules from package 4. Define fee-cap admission,
replacement behavior, effective gas price, refunds, and the BASEFEE block
context. Test a type-2 transaction signed by a standard SDK through
finalization, receipt lookup, and restart on multiple validators.

Decide the base fee update and the disposition of fees explicitly. Ethereum's
EIP-1559 uses parent block gas, an elastic gas target, and a burned base fee.
Taraxa needs to identify the relevant finalized gas measure, define how fees
and replacement interact with DAG ordering and nonce gaps, and evaluate the
effect on validator income and load. Compare a burned base fee with Taraxa
fee distribution. Check who can influence the base fee and who benefits from
that change under each policy. Publish the resulting fee and receipt semantics.
[Typed envelopes][typed] · [Access lists][access] · [EIP-1559][fee-market]

### 6. Contract creation and account lifecycle

Review the reserved runtime code prefix, initcode metering and size limits,
empty-account handling, and modern SELFDESTRUCT semantics. Ethereum deprecated
SELFDESTRUCT and then limited deletion to the creation transaction. Treat
modern semantics as the candidate for portability and measure reliance on
Taraxa's current deletion behavior before activation. Include proxies, CREATE2
redeployment, contracts with existing storage, and contracts created and
destroyed in the same transaction. Coordinate the destruction refund with
package 4. Check code, storage, balance, and receipts on both sides of
activation. The reserved code prefix also matters for package 8.
[Code prefix][code-prefix] · [Initcode][initcode] · [Deprecation][deprecation] · [SELFDESTRUCT semantics][selfdestruct]

### 7. Precompile behavior and execution cost

Expand independent vectors for P-256 and the existing cryptographic precompiles.
Match Ethereum's input encoding, output, and failure behavior where feasible,
with explicit gas checks. Qualify BLS12-381 subgroup checks and gas behavior
against the Cacti registry. Evaluate modern MODEXP bounds and pricing together.
Compare BN254 prices with execution cost on Taraxa hardware before adopting
lower prices. Preserve historical address assignments for replay and check
address and ABI collisions with Taraxa extensions such as Falcon. Decide KZG
verification separately from blob transport. An application that verifies
commitments may only need the precompile.
[BLS12-381][bls] · [P-256][p256] · [MODEXP bounds][modexp-bounds] · [MODEXP pricing][modexp-gas] · [KZG and blobs][blobs]

### 8. Smart accounts and sponsored transactions

Test contract-based smart accounts with an ERC-4337 bundler as a separate
application workflow. Taraxa already has EntryPoint deployments. If wallets
need type 4, design EIP-7702 after packages 4 and 5 and the relevant account
rules in package 6. Review the EIP's prerequisites against Taraxa's profile.
Check delegation persistence, authorization nonce and chain ID, replacement
and propagation, storage behavior, simulation, and sponsorship under
concurrent DAG submission. Qualify a wallet and bundler flow before
scheduling activation.
[Installed contracts](../EVM_COMPATIBILITY.md#precompiles-and-native-contracts) · [ERC-4337][erc4337] · [EIP-7702][delegation]

### 9. Ethereum-specific block context and data availability

Defer blob transactions, sidecars, a separate blob fee market, and data
availability changes until a rollup or comparable workload requires them.
Evaluate bandwidth, retention, and historical availability together. Expose
blob opcodes only when the corresponding block and transaction inputs have a
defined meaning. For PREVRANDAO, require a deterministic, consensus-bound
Taraxa source with documented bias and predictability before changing
opcode 0x44. Review state-backed block-hash history if an application needs it,
including its update during period finalization and availability after pruning.
Beacon roots, withdrawals, validator requests, and the Engine API remain
outside these work packages because they serve Ethereum's consensus
architecture. [Blob transactions][blobs] · [PREVRANDAO][randomness] · [Block history contract][hash-history]

## Decisions before activation

The starting wallet, compiler, and indexer are open choices. Select them from
the first applications the team wants to migrate. Fee policy, account
migration, and validator resource limits are also open. Resolve those within
the affected package with the following checks.

- **Existing contracts.** Compare old and candidate outcomes for deployed
  contracts, native calls, and system transactions with fixed inputs. Record
  affected workflows and any migration or disclosure they require.
- **Validator load.** Compare candidate and active rules on the same hardware
  and topology. Include calldata-heavy, state-heavy, and precompile-heavy
  traffic. Record offered and finalized load, vote timing, CPU, memory,
  storage I/O, and peer traffic. Maintainers still need to set acceptable
  bounds for the intended network and operator hardware. Gravity P2, P3,
  and P4 apply.
- **Fork boundary.** Preserve canonical bytes, receipts, and roots for prior
  periods. Validate the last old period and first new period, then restart and
  sync a validator that missed activation. Check proposal verification and
  publication with the actual wire formats. Gravity C1, I1, P1, and P6 apply.
  [Release qualification](../RELEASE_QUALIFICATION.md)

Ethereum's revisions are evidence for evaluating earlier designs. It reduced
storage refunds and removed the destruction refund in EIP-3529, then restricted
deletion in EIP-6780. The draft EIP-8200 proposes replacing some native
precompile implementations with EVM bytecode and changing their gas costs.
Use such drafts as design input and record the compatibility and validator cost
of any change before activation.
[Refund reductions][refunds] · [SELFDESTRUCT semantics][selfdestruct] · [Draft EIP-8200][evmification]

[eels]: https://github.com/ethereum/execution-specs
[execution-api]: https://ethereum.github.io/execution-apis/docs/quickstart/
[clz]: https://eips.ethereum.org/EIPS/eip-7939
[transient]: https://eips.ethereum.org/EIPS/eip-1153
[cold]: https://eips.ethereum.org/EIPS/eip-2929
[refunds]: https://eips.ethereum.org/EIPS/eip-3529
[calldata]: https://eips.ethereum.org/EIPS/eip-7623
[typed]: https://eips.ethereum.org/EIPS/eip-2718
[access]: https://eips.ethereum.org/EIPS/eip-2930
[fee-market]: https://eips.ethereum.org/EIPS/eip-1559
[code-prefix]: https://eips.ethereum.org/EIPS/eip-3541
[initcode]: https://eips.ethereum.org/EIPS/eip-3860
[deprecation]: https://eips.ethereum.org/EIPS/eip-6049
[selfdestruct]: https://eips.ethereum.org/EIPS/eip-6780
[bls]: https://eips.ethereum.org/EIPS/eip-2537
[p256]: https://eips.ethereum.org/EIPS/eip-7951
[modexp-bounds]: https://eips.ethereum.org/EIPS/eip-7823
[modexp-gas]: https://eips.ethereum.org/EIPS/eip-7883
[erc4337]: https://eips.ethereum.org/EIPS/eip-4337
[delegation]: https://eips.ethereum.org/EIPS/eip-7702
[blobs]: https://eips.ethereum.org/EIPS/eip-4844
[randomness]: https://eips.ethereum.org/EIPS/eip-4399
[hash-history]: https://eips.ethereum.org/EIPS/eip-2935
[evmification]: https://eips.ethereum.org/EIPS/eip-8200
