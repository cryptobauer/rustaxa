# Rustaxa glossary

## Validator operation and peer synchronization

**Lite node.** A validator that can prune history. It must retain the data required to vote under the active protocol. It also retains recent history to help peers catch up. Rustaxa uses `--light` for the configuration option. [Configuration](../crates/rustaxa-config/src/services.rs)

**Full node (peer recovery).** A node that retains and serves the older finalized periods a returning validator needs beyond the lite-node window.

**Known peer (discovery).** A peer for which the node already has connection information, for example from configuration or a previous session. Reachability can change.

**Snapshot (operator recovery).** A packaged copy of node data that an operator downloads and unpacks before starting the validator.

**Catch-up window.** The interval of recent history that a returning peer can obtain from serving nodes. In an operating target, express the interval as time offline. In configuration, the validator uses a count of periods derived from configured timing. [Retention rule](GRAVITY.md)

The exact records required for a vote depend on the active protocol. Identify them from its validation path when changing pruning.

## Use and maintain

For new internal domain names, use an imperative verb for a command and the past tense for an event. For example, a command could be called `FinalizePeriod` and the event that records its outcome could be called `PeriodFinalized`. Preserve established protocol and public API names.

A glossary entry defines a term. A change to required behavior needs a separate decision in the document that owns the contract. Record the source of that decision when updating the term.

Domain experts and developers maintain this shared language together. Use terms consistently within the domain where each meaning applies. Preserve external interface names and document their mappings. When a meaning changes or differs between contexts, propose wording with a concrete example and obtain a project decision. Check affected references and boundary cases. Keep unconfirmed meanings marked as proposed and record deferred questions.
