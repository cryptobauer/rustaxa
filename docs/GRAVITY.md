# Rustaxa architecture

Use this document for design decisions about the Rustaxa validator and peer discovery service. The voting, retention and execution rules below apply to validators. Cite the relevant rule ID when a decision involves a trade-off. Follow accepted rules within their scope. Proposed checks describe evidence to collect.

## Forces and rules

| ID and authority | Rule | Pressure and practical cost |
| --- | --- | --- |
| P1 · Principle · project decision | Rustaxa can develop and test candidate consensus rules. Activation on the Taraxa chain requires network agreement. | Maintainers need room to improve the protocol. Peers need a common rule for each period. A candidate can require separate network tests and activation planning. |
| C1 · Constraint · repository guidelines | Preserve active consensus and historical replay by period. Maintain supported wire, storage and public API contracts through upgrades. Verify protocol bytes with independent vectors or replay. | Peers, operators and RPC clients depend on these contracts. An internal rewrite can require compatibility work even when its Rust types compile. |
| I1 · Invariant · project decision | A validator that votes must have the state and history that the active protocol requires for that vote. | Pruning saves disk. A time-based retention policy alone cannot establish that a record is safe to delete. |
| P2 · Principle · project decision | Follow Taraxa’s lite-node approach. Full history is optional. Retain recent history to help returning peers catch up. Use 24 hours offline as the current operating target. | A longer window helps more peers recover and costs operators disk space. Revisit the target when rejoin results or operator needs change. |
| P3 · Principle · project decision | Assess throughput and validator hardware cost for each proposal. | Higher finalized throughput can raise the cost of running a validator. Report the workload, topology, hardware, finalized rate and resource use so maintainers can judge the gain. |
| P4 · Principle · project decision | Protect timely voting under load. Operators choose how to share remaining capacity between peer synchronization and public RPC. | Both services consume validator resources. Operator priorities affect how quickly a returning peer can catch up and how long RPC clients wait. |
| P5 · Principle · project decision | Beyond the lite-node window, a returning validator can sync from a full node with the missing periods. An operator can also download a recent snapshot, unpack it and start the validator. | A full node must retain and serve the missing history. For manual snapshot recovery, the operator chooses and trusts the source. The project currently requires neither a specific proof of provenance nor source selection inside the validator. Normal startup and voting requirements still apply. |
| P6 · Principle · project decision | Support ordinary sync across coordinated activation from existing verified state after the operator upgrades the validator. | Operators can miss activation while offline. Releases must qualify replay under the rules on each side of the boundary. |
| I2 · Invariant · project decision | The validator must not sign with its validator key while syncing. Resume automatically only after catch-up ends, the validator is eligible and it can exclude conflicts with earlier signatures by the same key. | A snapshot may predate the key’s last vote. Uncertainty can extend the time the validator cannot vote. |
| P7 · Principle · project decision | Under sustained load, expose voting readiness, the last finalized period, peer sync progress and RPC pressure by default. Keep these signals inexpensive and detailed tracing optional. | Operators need to locate a stall even when the validator has little capacity for diagnostics. |
| P8 · Principle · project decision | During a bootnode outage, connected validators continue through existing peers. Restarting nodes can reconnect to reachable known peers. A fresh node needs a reachable peer address from configuration or discovery. | Retaining peer addresses reduces dependence on bootnode availability. An address can become stale. |
| C2 · Constraint · repository guidelines | Prefer direct composition. When a domain needs a dependency interface, it owns the narrow trait and infrastructure supplies the adapter. Keep domain decisions independent of storage and wire formats. | Storage and encoding can evolve separately from voting and execution logic. Changes across a boundary require checks through the production caller. |

C1 and C2 inherit their scope and details from the [repository guidelines](../AGENTS.md). For persistence changes, the release guide describes how to interrupt publication, reopen the paired stores and finalize the next signed period. [Release qualification](RELEASE_QUALIFICATION.md)

## Implementation evidence

The rules above remain binding. Partial evidence covers only the path named here.
An unverified scenario still needs a result. Update this table when implementation
or qualification changes.

| Rule | Status and evidence |
| --- | --- |
| P1 | Activation policy. Check network agreement for each proposed activation. |
| C1 | Partial. [Execution fixtures and restart checks](RELEASE_QUALIFICATION.md#publication-and-recovery-fixtures) cover selected cases. Qualify the affected versions for each change. |
| I1 | Partial. [Vote preparation](../crates/rustaxa-consensus/src/pbft/service/vote_signing.rs) reads eligibility from prior state. The minimum safe retention set needs proof for each protocol version. |
| P2 | Target. [Configuration](../crates/rustaxa-config/src/services.rs) computes the retention window but rejects local Light mode. A 24-hour rejoin remains unverified. |
| P3 | Evaluation policy. Measure each proposal on its intended workload. |
| P4 | Unverified. The overload scenario needs evidence of operator control over sync and RPC priority and its effect on voting. |
| P5 | Partial. [Startup](../crates/rustaxa-execution/src/production_owner/startup.rs) opens a matched store pair. Manual snapshot recovery and catch-up from a full node need end-to-end qualification. |
| P6 | Unverified. Replay across activation must pass for the releases involved. |
| I2 | Partial. The [PBFT manager test](../crates/rustaxa-consensus/src/pbft/manager/tests/tick.rs) checks that sync skips vote rebroadcast and certificate push but still runs the filter step. The [runner](../crates/rustaxa-consensus/src/consensus_application_runtime/runner.rs) dispatches [pillar votes](../crates/rustaxa-consensus/src/consensus_application_runtime/pillar.rs) before that check. The [synced period handler](../crates/rustaxa-consensus/src/pbft/service/synced_period.rs) can request a slashing transaction signature. Full enforcement remains unverified. |
| P7 | Partial. [Metrics](validator_metrics.md) expose progress on a configured listener. Default visibility and overhead under load need measurement. |
| P8 | Partial. [Discovery](../crates/rustaxa-network/src/discovery/persistence.rs) persists peer information. Qualify reconnection and fresh joins during an outage. |
| C2 | Design policy. Review the [crate boundaries](ARCHITECTURE.md) and the production caller for each change. |

## Decision scenarios

- **Peer rejoin (I1, P2).** An operator restarts a previously synchronized validator after 24 hours offline. While the chain advances, the returning node requests missing periods from ordinary lite validators. Check whether it reaches the finalized head and resumes voting. Record the available period range, catch-up time and disk use. Period production and pruning affect actual coverage.
- **Overload (P4).** While a validator votes, a returning peer and public RPC clients compete for capacity. Exercise the operator’s chosen priority. Observe vote participation, peer lag over time and RPC latency or rejection. The 24-hour history target alone establishes no transfer-rate guarantee.
- **Extended recovery (I1, P5).** After 48 hours offline, a validator encounters peers with only 24 hours of history. Test sync from a full node with the missing periods. Separately, exercise download, unpack and startup with a recent compatible snapshot. Check that the node catches up and resumes eligible voting. Snapshot source selection is manual. Qualification of this recovery scenario remains open. A double-voting proof requires conflicting signed votes and cannot attest to snapshot contents. [Proof verification](../crates/rustaxa-consensus/src/slashing/verification.rs)
- **Protocol experiment (P1, C1, P3).** A maintainer proposes a consensus change to raise throughput. Compare the candidate with the active rules under the same offered load on isolated networks. Check that the existing configuration still reproduces agreed protocol results. Compare finalized transactions and hardware cost before deciding whether to pursue activation. The project has set no universal throughput threshold in this decision.
- **Offline across activation (P1, P6).** Stop a validator before activation, advance the network across activation and install the upgraded binary. With the needed history available from peers, start from the existing stores. Compare the last pre-activation and first post-activation finalized results with the network, then check catch-up and eligible voting. This is a release expectation. Execution of this scenario remains unverified.
- **Restart after pruning (I1, P2).** An operator restarts a lite validator after cleanup. Check that it can restore the finalized state and validate the next period with the retained data. Exercise records near the pruning boundary. Determine the safe deletion point from the active protocol and recovery path. [Production startup](../crates/rustaxa-execution/src/production_owner/startup.rs)
- **Signing after restore (I2, P5).** An operator stops a validator, restores an older database, and starts it with the same key. Observe the signer during catch-up, including PBFT votes, pillar votes, DAG proposals and slashing transactions. Require zero new signatures from the validator key during sync. Check that a stalled sync or an unresolved earlier vote cannot enable signing. Verify automatic resumption after safe catch-up and eligibility.
- **Diagnosing a stall (P4, P7).** Under sustained RPC load, have an operator inspect a validator whose reported finalized height has stopped advancing. With default diagnostics alone, check that the operator can read voting readiness, finalized progress, peer progress and RPC pressure. Measure collection overhead under the same load. [Validator metrics](validator_metrics.md)
- **Bootnode outage (P8).** Take the configured bootnodes offline while enough ordinary validators remain connected to finalize. Check that finalized periods advance. Restart one node with a reachable known peer and check that it reconnects. Start a fresh node with a configured reachable ordinary peer and check that it joins. [Peer persistence](../crates/rustaxa-network/src/discovery/persistence.rs)

## Domain language

Read [GLOSSARY.md](GLOSSARY.md) before work that uses domain concepts. Use the binding definitions in their stated contexts and follow the glossary maintenance instructions.

## Use and maintenance

The project decisions cover purpose, protocol evolution, voting correctness, peer service and performance trade-offs. Repository rules cover ownership and dependency direction. The precise voting data for each protocol version and the disk cost of the catch-up target require evidence from the affected implementation. The scenarios above are proposed checks.

Preserve rule IDs. Record the reason, scope and authority for a revision or exception. Mark replaced rules as superseded. Agent-derived rules remain proposals until accepted. Use an authorized exception within its scope. For any other conflict, propose a compliant design or ask for a decision. A principle exception cannot waive a constraint or invariant.

For later edits, apply these practices to the affected decision:

- **QAW (Quality Attribute Workshop).** Identify the stakeholder, trigger, component, operating conditions, response and success measure. Ask about unresolved priorities and retain explicit deferrals.
- **TOGAF architecture principles.** State each rule, its reason, the choices it permits and the costs it imposes. Compare a plausible alternative when a rule is disputed.
- **ATAM (Architecture Tradeoff Analysis Method).** Apply the rules to priority scenarios. Identify assumptions, risks and interactions between qualities. Distinguish targets and estimates from measurements.
