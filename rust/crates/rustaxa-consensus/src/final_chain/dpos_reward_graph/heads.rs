//! Create, attach, move, and remove validator reward heads.

use super::*;

impl DposRewardGraph {
    /// Atomically inserts a checkpoint node and assigns the requested references.
    ///
    /// Existing requested references are moved from their prior nodes, whose
    /// counts are decremented first. A stale validator head is retained when
    /// another cursor still references its node. `node.count` must already
    /// include every requested reference at the new checkpoint; it is not
    /// incremented here.
    /// Extra positive count is preserved as legacy orphan bookkeeping, while
    /// duplicate nodes and undercounted references fail
    /// without changing the graph.
    pub fn bootstrap_node(
        &mut self,
        key: NodeKey,
        node: Node,
        validator_head: bool,
        delegators: &[Delegator],
    ) -> Result<(), DposRewardGraphError> {
        self.apply_mutation(|graph| {
            if graph.nodes.contains_key(&key) {
                return Err(DposRewardGraphError::DuplicateNode {
                    validator: key.validator,
                    block: key.block,
                });
            }
            let mut unique_delegators = BTreeSet::new();
            for delegator in delegators {
                if !unique_delegators.insert(*delegator) {
                    return Err(DposRewardGraphError::DuplicateCursor {
                        validator: key.validator,
                        delegator: *delegator,
                    });
                }
            }

            if validator_head
                && let Some(previous_block) = graph.validator_heads.get(&key.validator).copied()
                && !graph.stale_validator_heads.contains(&key.validator)
            {
                graph.decrement_count(&NodeKey {
                    validator: key.validator,
                    block: previous_block,
                })?;
            }
            for delegator in &unique_delegators {
                if let Some(previous_block) = graph
                    .delegation_cursors
                    .get(&(key.validator, *delegator))
                    .copied()
                {
                    graph.decrement_count(&NodeKey {
                        validator: key.validator,
                        block: previous_block,
                    })?;
                }
            }

            graph.nodes.insert(key, node);
            if validator_head {
                graph.validator_heads.insert(key.validator, key.block);
                graph.stale_validator_heads.remove(&key.validator);
            }
            for delegator in unique_delegators {
                graph
                    .delegation_cursors
                    .insert((key.validator, delegator), key.block);
            }
            Ok(())
        })
    }

    /// Returns a validator's explicit reward checkpoint head.
    /// Missing heads and incomplete provenance are hard errors.
    pub fn read_validator_head(&self, validator: &Validator) -> Result<u64, DposRewardGraphError> {
        self.ensure_complete()?;
        self.validator_heads
            .get(validator)
            .copied()
            .ok_or(DposRewardGraphError::MissingHead {
                validator: *validator,
            })
    }

    /// Moves or creates a validator-head reference and adjusts both node counts.
    /// Missing nodes, count bounds, and stale conflicts fail atomically.
    #[cfg(test)]
    pub fn attach_validator_head(
        &mut self,
        validator: Validator,
        head_block: u64,
    ) -> Result<(), DposRewardGraphError> {
        self.apply_mutation(|graph| {
            let head_node_key = NodeKey {
                validator,
                block: head_block,
            };
            if !graph.nodes.contains_key(&head_node_key) {
                return Err(DposRewardGraphError::MissingNode {
                    validator,
                    block: head_block,
                });
            }

            if let Some(previous_block) = graph.validator_heads.get(&validator).copied() {
                if previous_block == head_block {
                    graph.stale_validator_heads.remove(&validator);
                    return Ok(());
                }
                graph.decrement_count(&NodeKey {
                    validator,
                    block: previous_block,
                })?;
                graph.increment_count(&head_node_key)?;
                graph.validator_heads.insert(validator, head_block);
                graph.stale_validator_heads.remove(&validator);
                return Ok(());
            }

            graph.increment_count(&head_node_key)?;
            graph.validator_heads.insert(validator, head_block);
            graph.stale_validator_heads.remove(&validator);
            Ok(())
        })
    }

    /// Corrects a stale validator head without changing stored counts.
    /// A stale node may remain live only while a delegation cursor retains it;
    /// an unreferenced live stale node is conflicting validator state. The
    /// affected cursor must identify an existing `head_block`, preventing
    /// rebinding to an arbitrary orphan.
    pub fn rebind_stale_validator_head(
        &mut self,
        validator: Validator,
        affected_delegator: Delegator,
        head_block: u64,
    ) -> Result<(), DposRewardGraphError> {
        self.apply_mutation(|graph| {
            if !graph.stale_validator_heads.contains(&validator) {
                return Err(DposRewardGraphError::MissingStaleHead { validator });
            }
            let stale_block = graph
                .validator_heads
                .get(&validator)
                .copied()
                .ok_or(DposRewardGraphError::MissingStaleHead { validator })?;
            if graph.nodes.contains_key(&NodeKey {
                validator,
                block: stale_block,
            }) && !graph
                .delegation_cursors
                .iter()
                .any(|((cursor_validator, _), block)| {
                    *cursor_validator == validator && *block == stale_block
                })
            {
                return Err(DposRewardGraphError::StaleHeadConflict { validator });
            }
            if stale_block == head_block {
                return Err(DposRewardGraphError::MissingStaleHead { validator });
            }
            if !graph.nodes.contains_key(&NodeKey {
                validator,
                block: head_block,
            }) {
                return Err(DposRewardGraphError::MissingNode {
                    validator,
                    block: head_block,
                });
            }
            if graph
                .delegation_cursors
                .get(&(validator, affected_delegator))
                .copied()
                != Some(head_block)
            {
                return Err(DposRewardGraphError::DanglingCursor {
                    validator,
                    delegator: affected_delegator,
                    block: head_block,
                });
            }
            graph.validator_heads.insert(validator, head_block);
            graph.stale_validator_heads.remove(&validator);
            Ok(())
        })
    }

    /// Decrements/deletes the node while retaining its head and stale marker.
    /// This also represents the current redelegation branch that retains a
    /// zero-stake validator for custody without persisting its new checkpoint.
    pub(crate) fn detach_validator_head(
        &mut self,
        validator: &Validator,
    ) -> Result<Option<u64>, DposRewardGraphError> {
        let mut detached = None;
        self.apply_mutation(|graph| {
            if graph.stale_validator_heads.contains(validator) {
                return Err(DposRewardGraphError::StaleHeadConflict {
                    validator: *validator,
                });
            }
            let Some(head_block) = graph.validator_heads.get(validator).copied() else {
                return Ok(());
            };
            graph.decrement_count(&NodeKey {
                validator: *validator,
                block: head_block,
            })?;
            graph.stale_validator_heads.insert(*validator);
            detached = Some(head_block);
            Ok(())
        })?;
        Ok(detached)
    }

    /// Removes a live validator head node and clears all references.
    /// This is used for normal validator deletion, where no stale marker should
    /// be retained after ownership transition.
    pub fn delete_validator_head(
        &mut self,
        validator: &Validator,
    ) -> Result<u64, DposRewardGraphError> {
        let mut deleted = None;
        self.apply_mutation(|graph| {
            if graph.stale_validator_heads.contains(validator) {
                return Err(DposRewardGraphError::StaleHeadConflict {
                    validator: *validator,
                });
            }
            let head_block = graph.validator_heads.remove(validator).ok_or(
                DposRewardGraphError::MissingHead {
                    validator: *validator,
                },
            )?;
            graph.decrement_count(&NodeKey {
                validator: *validator,
                block: head_block,
            })?;
            deleted = Some(head_block);
            Ok(())
        })?;
        deleted.ok_or(DposRewardGraphError::MissingHead {
            validator: *validator,
        })
    }

    /// Creates a validator graph root, replacing only a detached same-key
    /// orphan left by normal terminal deletion.
    ///
    /// Registration cannot coexist with a validator head or delegation cursor
    /// for the address. An unreferenced node at `key` is legacy storage that
    /// registration overwrites with reward-per-stake zero and fresh counts.
    pub fn register_validator(
        &mut self,
        key: NodeKey,
        node: Node,
        delegators: &[Delegator],
    ) -> Result<(), DposRewardGraphError> {
        self.apply_mutation(|graph| {
            if graph.validator_heads.contains_key(&key.validator) {
                return Err(DposRewardGraphError::DuplicateHead {
                    validator: key.validator,
                });
            }
            if let Some((_, existing_delegator)) = graph
                .delegation_cursors
                .keys()
                .find(|(validator, _)| *validator == key.validator)
                .copied()
            {
                return Err(DposRewardGraphError::DuplicateCursor {
                    validator: key.validator,
                    delegator: existing_delegator,
                });
            }
            let mut unique_delegators = BTreeSet::new();
            for delegator in delegators {
                if !unique_delegators.insert(*delegator) {
                    return Err(DposRewardGraphError::DuplicateCursor {
                        validator: key.validator,
                        delegator: *delegator,
                    });
                }
            }
            graph.nodes.insert(key, node);
            graph.validator_heads.insert(key.validator, key.block);
            graph.stale_validator_heads.remove(&key.validator);
            for delegator in unique_delegators {
                graph
                    .delegation_cursors
                    .insert((key.validator, delegator), key.block);
            }
            Ok(())
        })
    }

    /// Reproduces legacy terminal deletion that removes the head checkpoint
    /// regardless of its persisted count. Dangling live cursors make the staged
    /// graph invalid instead of being silently repaired.
    pub fn force_delete_validator_head(
        &mut self,
        validator: &Validator,
    ) -> Result<u64, DposRewardGraphError> {
        let mut deleted = None;
        self.apply_mutation(|graph| {
            if graph.stale_validator_heads.contains(validator) {
                return Err(DposRewardGraphError::StaleHeadConflict {
                    validator: *validator,
                });
            }
            let head_block = graph.validator_heads.remove(validator).ok_or(
                DposRewardGraphError::MissingHead {
                    validator: *validator,
                },
            )?;
            graph.nodes.remove(&NodeKey {
                validator: *validator,
                block: head_block,
            });
            deleted = Some(head_block);
            Ok(())
        })?;
        deleted.ok_or(DposRewardGraphError::MissingHead {
            validator: *validator,
        })
    }

    /// Persists the stale validator copy written by a pre-fix same-validator
    /// redelegation without changing any node count.
    ///
    /// The stale block may still resolve when another cursor retains it. The
    /// configured correction rejects that topology, matching the legacy panic.
    pub fn overwrite_validator_head_stale(
        &mut self,
        validator: Validator,
        stale_block: u64,
    ) -> Result<(), DposRewardGraphError> {
        self.apply_mutation(|graph| {
            if !graph.validator_heads.contains_key(&validator) {
                return Err(DposRewardGraphError::MissingHead { validator });
            }
            graph.validator_heads.insert(validator, stale_block);
            graph.stale_validator_heads.insert(validator);
            Ok(())
        })
    }
}
