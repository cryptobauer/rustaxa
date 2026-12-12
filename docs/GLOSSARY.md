# Rustaxa glossary

## General references

For shared blockchain and EVM terms such as *account*, *gas*, *nonce*, and *smart contract*, start with the [Ethereum glossary](https://ethereum.org/glossary/). For cryptographic terms such as *hash function* and *digital signature*, use the [NIST security glossary](https://csrc.nist.gov/glossary). For Taraxa consensus and Rustaxa behavior, use the entries below and their protocol sources.

## Consensus

**Period.** A numbered instance of PBFT consensus in which validators agree on one PBFT block. A period can take several rounds. If the last finalized period is 105, the validator works on period 106. [PBFT period selection](../crates/rustaxa-consensus/src/pbft/service/configuration.rs)

### Proposed consensus terms

**Round.** One attempt to agree on a PBFT block within a period. Each period starts in round 1. If enough next votes support moving on, validators can enter round 2 while the period number stays the same.

**Step.** A numbered stage within a round. The step determines which kind of vote a validator can cast. Together, the period, round, and step identify when a vote applies.

**PBFT vote.** A validator’s signed choice of a value at a particular period, round, and step. The value is a proposed PBFT block hash or, in steps that allow it, the null value.

| Vote kind | Purpose |
| --- | --- |
| Proposal vote | Identifies the block a selected proposer puts forward for the round. |
| Soft vote | Supports a candidate during the filtering step. Sufficient soft-vote weight allows validators to certify a valid candidate. |
| Cert vote | Supports certification of a particular valid block. |
| Next vote | Supports advancing to the next round with a particular value or with the null value. |

**Certificate (PBFT).** A set of valid cert votes for the same block, period, and round with enough combined voting weight to certify the block. A single validator can cast a cert vote before a certificate exists. [Taraxa PBFT protocol](https://github.com/Taraxa-project/taraxa-node/blob/a0e85fe31eb03573cd92c165a5f81035cec9907e/doc/pbft/pbft.pdf) · [Archived vote types](https://github.com/Taraxa-project/taraxa-node/blob/a0e85fe31eb03573cd92c165a5f81035cec9907e/libraries/types/vote/include/vote/vrf_sortition.hpp)

**Sortition (PBFT).** The verifiable selection process that determines a validator’s voting weight for a step. A validator with eligible stake can receive zero weight in that step.

**Vote weight.** The number of votes a validator’s signed PBFT vote contributes toward a threshold. Taraxa derives the weight using the sortition proof, eligible vote counts, and the committee parameters for the vote kind. [Archived vote generation](https://github.com/Taraxa-project/taraxa-node/blob/a0e85fe31eb03573cd92c165a5f81035cec9907e/libraries/core_libs/consensus/src/vote_manager/vote_manager.cpp#L622-L675) · [Rustaxa vote selection](../crates/rustaxa-consensus/src/pbft/service/vote_signing.rs)

### Proposed block and finalization terms

**DAG block.** A signed block in Taraxa’s directed acyclic graph. It references transactions by hash and links to earlier DAG blocks through its pivot and any additional tips. Several DAG blocks can contribute transactions to one finalized period. [Archived DAG block](https://github.com/Taraxa-project/taraxa-node/blob/a0e85fe31eb03573cd92c165a5f81035cec9907e/libraries/types/dag_block/include/dag/dag_block.hpp)

**PBFT block.** The block validators agree on for a period. It links to the preceding PBFT block and records a DAG anchor hash and a hash of the ordered DAG blocks. A proposed PBFT block can exist before validators certify it. [Archived PBFT block](https://github.com/Taraxa-project/taraxa-node/blob/a0e85fe31eb03573cd92c165a5f81035cec9907e/libraries/types/pbft_block/include/pbft/pbft_block.hpp)

**DAG anchor.** The DAG block a PBFT block selects as the reference for computing the period’s ordered DAG blocks. An empty period can carry a null anchor.

**Order hash.** The commitment to the ordered sequence of DAG block hashes for a period. A validator can derive that sequence from the anchor and check it against the order hash in the proposed PBFT block. [Archived anchor and order check](https://github.com/Taraxa-project/taraxa-node/blob/a0e85fe31eb03573cd92c165a5f81035cec9907e/libraries/core_libs/consensus/src/pbft/pbft_manager.cpp#L1805-L1826)

**Period data.** The data packaged for a period, including its PBFT block, DAG blocks, transactions, and cert votes for the **previous** PBFT block. Those previous-block votes matter when reading a period from storage or receiving it during peer sync. The package can also include pillar votes. [Archived period data](https://github.com/Taraxa-project/taraxa-node/blob/a0e85fe31eb03573cd92c165a5f81035cec9907e/libraries/types/pbft_block/include/pbft/period_data.hpp)

### Proposed DAG terminology

**Pivot and tips.** The pivot is the main parent a DAG block references. The tips listed in that block are additional parent references. The proposer builds its local *frontier* from its selected pivot and the other leaves it knows about. A DAG block has a pivot when proposed. A PBFT block later selects an anchor for finalization. [DAG reference rules](../crates/rustaxa-consensus/src/dag/references.rs)

**DAG level.** For a non-genesis DAG block, one plus the highest level among its referenced parents. Two blocks can share a level. To look up every block at a level, use `taraxa_getDagBlockByLevel`. To look up the ordered DAG blocks for a finalized period, use `taraxa_getScheduleBlockByPeriod`. [Reference validation](../crates/rustaxa-consensus/src/dag/references.rs) · [Chain RPC](RPC.md)

### Proposed cryptography and staking terms

**Verifiable random function (VRF).** A key holder computes an output and proof for a particular input. Others use the public key to verify the result. Taraxa uses VRF proofs in both PBFT voting and DAG proposal selection. Rustaxa follows the draft-03 encoding and verification behavior used on the chain. [VRF compatibility](vrf_compatibility.md)

**Verifiable delay function (VDF).** A computation that requires sequential work and yields a proof that others can check. A Taraxa DAG proposal carries a delay proof. The validator checks the proof and the required difficulty using the sortition parameters for the proposal. [DAG proof verification](../crates/rustaxa-consensus/src/dag/sortition_proof.rs) · [Taraxa DAG sortition implementation](https://github.com/Taraxa-project/taraxa-node/blob/a0e85fe31eb03573cd92c165a5f81035cec9907e/libraries/vdf/src/sortition.cpp)

**Delegation (DPoS).** A holder stakes TARA with a validator, which can be their own validator. In Taraxa’s delegated proof of stake (DPoS), eligible stake contributes to that validator’s ability to participate in consensus. [Taraxa validator guide](https://taraxa.gitbook.io/taraxa-network/become-a-validator/solicit-delegation)

**Eligible vote count.** The voting units that DPoS assigns to a validator at a given chain state. PBFT uses the count from the period before the vote as an input to sortition. An eligible validator can still receive zero vote weight for a particular step. [DPoS vote units](../crates/rustaxa-consensus/src/final_chain/claim_membership.rs) · [PBFT signing](../crates/rustaxa-consensus/src/pbft/service/vote_signing.rs)

**Reward votes.** Cert votes for the preceding PBFT block whose hashes the current PBFT block includes for reward accounting. Their weights contribute to the voter reward calculation. [Taraxa period data](https://github.com/Taraxa-project/taraxa-node/blob/a0e85fe31eb03573cd92c165a5f81035cec9907e/libraries/types/pbft_block/include/pbft/period_data.hpp) · [Validator rewards](rewards_distribution.md)

**Double-voting proof (PBFT).** Evidence that one validator signed conflicting block choices for the same period, round, and step. A repeated copy of an identical vote adds no evidence. The protocol permits a null and a non-null next vote from one signer at an odd finishing step. [Proof verification](../crates/rustaxa-consensus/src/slashing/verification.rs)

### Proposed execution and checkpoint terms

**Finalized height.** The height of the latest finalized block known to the node. Rustaxa exposes it through `eth_blockNumber`. A DAG level measures parent links in the graph, so a DAG level and a finalized height can differ on the same node. [Operator quickstart](quickstart_guide.md) · [RPC methods](RPC.md)

**Transaction nonce (Taraxa execution).** The sender sequence number carried by a signed transaction. Finalized DAG order can produce gaps in a sender’s transaction nonces. Check the active execution rules when reasoning about the account nonce after a gap. [EVM compatibility](EVM_COMPATIBILITY.md)

**Pillar block.** A periodic checkpoint linked to the preceding pillar block. It records its PBFT period, a state root, a bridge root, and changes in validator vote counts. The RPC method `taraxa_getPillarBlockData` accepts a period. Only designated periods have pillar data. [Pillar block fields](../crates/rustaxa-types/src/pillar/block.rs) · [Chain RPC](RPC.md)

**Pillar vote.** A validator’s signed vote for a pillar block hash at a period. It belongs to the checkpoint protocol. PBFT cert votes certify the PBFT block. [Pillar vote](../crates/rustaxa-types/src/pillar/vote.rs) · [Pillar vote handling](../crates/rustaxa-consensus/src/consensus_application_runtime/pillar.rs)

## Validator operation and peer synchronization

**Lite node.** A validator that can prune history. It must retain the data required to vote under the active protocol. It also retains recent history to help peers catch up. Rustaxa can communicate with remote lite nodes. The validator rejects local Light mode, including `--light`, `--plugins light` and `is_light_node = true`. [Configuration](../crates/rustaxa-config/src/services.rs)

**Full node (peer recovery).** A node that retains and serves the older finalized periods a returning validator needs beyond the lite-node window.

**Known peer (discovery).** A peer for which the node already has connection information, for example from configuration or a previous session. Reachability can change.

**Snapshot (operator recovery).** A packaged copy of node data that an operator downloads and unpacks before starting the validator.

**Catch-up window.** The interval of recent history that a returning peer can obtain from serving nodes. In an operating target, express the interval as time offline. The Light configuration code converts the target to a period count using the configured timing. Actual coverage depends on period production and pruning. [Retention rule](GRAVITY.md)

The exact records required for a vote depend on the active protocol. Identify them from its validation path when changing pruning.

## Use and maintain

For new internal domain names, use an imperative verb for a command and the past tense for an event. For example, a command could be called `FinalizePeriod` and the event that records its outcome could be called `PeriodFinalized`. Preserve established protocol and public API names.

A glossary entry defines a term. A change to required behavior needs a separate decision in the document that owns the contract. Record the source of that decision when updating the term.

Domain experts and developers maintain this shared language together. Use terms consistently within the domain where each meaning applies. Preserve external interface names and document their mappings. When a meaning changes or differs between contexts, propose wording with a concrete example and obtain a project decision. Check affected references and boundary cases. Keep unconfirmed meanings marked as proposed and record deferred questions.
