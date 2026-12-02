//! Delegation cursors and restore operations for loaded reward nodes.

use super::*;

impl DposRewardGraph {
    /// Creates or moves a delegation cursor with explicit count bookkeeping.
    /// Same-key writes preserve legacy load-copy/decrement-delete/increment/
    /// write-last ordering, including count inflation and node resurrection.
    pub fn write_cursor(
        &mut self,
        validator: Validator,
        delegator: Delegator,
        new_block: u64,
    ) -> Result<(), DposRewardGraphError> {
        self.apply_mutation(|graph| {
            let cursor_key = (validator, delegator);
            let new_node = NodeKey {
                validator,
                block: new_block,
            };
            if !graph.nodes.contains_key(&new_node) {
                return Err(DposRewardGraphError::MissingNode {
                    validator,
                    block: new_block,
                });
            }

            let previous = graph.delegation_cursors.get(&cursor_key).copied();
            if let Some(previous_block) = previous {
                if previous_block == new_block {
                    // Preserve Go's load-copy-write ordering when the cursor and
                    // current node alias: decrement/delete the persisted node,
                    // then increment and write the earlier loaded copy last.
                    let mut loaded = graph.load_node(&new_node)?;
                    graph.decrement_count(&new_node)?;
                    loaded.count =
                        loaded
                            .count
                            .checked_add(1)
                            .ok_or(DposRewardGraphError::CountOverflow {
                                validator,
                                block: new_block,
                            })?;
                    graph.nodes.insert(new_node, loaded);
                    return Ok(());
                }
                graph.decrement_count(&NodeKey {
                    validator,
                    block: previous_block,
                })?;
            }

            graph.increment_count(&new_node)?;
            graph.delegation_cursors.insert(cursor_key, new_block);
            Ok(())
        })
    }

    /// Writes one delegation cursor, creating it when no prior cursor exists.
    ///
    /// This mirrors legacy create-or-update cursor semantics by preserving
    /// overwrite ordering for existing cursors and introducing a new count
    /// reference when the delegation had no cursor yet.
    pub fn write_or_create_cursor(
        &mut self,
        validator: Validator,
        delegator: Delegator,
        new_block: u64,
    ) -> Result<(), DposRewardGraphError> {
        self.apply_mutation(|graph| {
            let cursor_key = (validator, delegator);
            if graph.delegation_cursors.contains_key(&cursor_key) {
                return graph.write_cursor(validator, delegator, new_block);
            }
            let new_node = NodeKey {
                validator,
                block: new_block,
            };
            if !graph.nodes.contains_key(&new_node) {
                return Err(DposRewardGraphError::MissingNode {
                    validator,
                    block: new_block,
                });
            }
            graph.increment_count(&new_node)?;
            graph.delegation_cursors.insert(cursor_key, new_block);
            Ok(())
        })
    }

    /// Replays a legacy write of an earlier-loaded node copy.
    ///
    /// Pre-fix repeated full same-validator redelegation loaded the current
    /// node before deleting the source cursor, then persisted that earlier
    /// copy after the deletion. The bounded post-fix source-current full removal
    /// also restores count2 after cursor deletion reduces it to1. The live head
    /// keeps that node present. The replacement must retain the exact loaded
    /// reward accumulator and count; it may only restore bookkeeping that the
    /// staged mutation reduced, never lower or invent a new node.
    pub fn restore_loaded_node(
        &mut self,
        key: NodeKey,
        loaded: Node,
    ) -> Result<(), DposRewardGraphError> {
        self.apply_mutation(|graph| {
            let current = graph
                .nodes
                .get(&key)
                .ok_or(DposRewardGraphError::MissingNode {
                    validator: key.validator,
                    block: key.block,
                })?;
            if loaded.count == 0 || loaded.count < current.count {
                return Err(DposRewardGraphError::CountMismatch {
                    validator: key.validator,
                    block: key.block,
                });
            }
            graph.nodes.insert(key, loaded);
            Ok(())
        })
    }

    /// Restores the current node loaded before a full undelegation.
    ///
    /// Go writes this earlier copy after deleting the delegation cursor. The
    /// cursor must be absent and the node must match the exact preceding
    /// decrement, including its reward index. A captured count-one node may
    /// have been deleted. Invalid inputs leave the graph unchanged.
    pub(crate) fn restore_undelegation_node(
        &mut self,
        key: NodeKey,
        delegator: Delegator,
        loaded: Node,
    ) -> Result<(), DposRewardGraphError> {
        self.apply_mutation(|graph| {
            let mismatch = || DposRewardGraphError::CountMismatch {
                validator: key.validator,
                block: key.block,
            };
            if graph.current_block()? != key.block
                || graph
                    .delegation_cursors
                    .contains_key(&(key.validator, delegator))
            {
                return Err(mismatch());
            }
            let count = loaded.count.checked_sub(1).ok_or_else(mismatch)?;
            match graph.nodes.get(&key) {
                Some(current)
                    if count != 0
                        && current.count == count
                        && current.reward_per_stake == loaded.reward_per_stake => {}
                None if count == 0 => {}
                _ => return Err(mismatch()),
            }
            graph.nodes.insert(key, loaded);
            Ok(())
        })
    }

    /// Returns one delegation's block-key cursor.
    /// Missing cursors and incomplete provenance are hard errors.
    pub fn read_cursor(
        &self,
        validator: &Validator,
        delegator: &Delegator,
    ) -> Result<u64, DposRewardGraphError> {
        self.ensure_complete()?;
        self.delegation_cursors
            .get(&(*validator, *delegator))
            .copied()
            .ok_or(DposRewardGraphError::MissingCursor {
                validator: *validator,
                delegator: *delegator,
            })
    }

    /// Removes a cursor and decrements its node, deleting the node at count one.
    /// All failures leave the graph unchanged.
    pub fn delete_cursor(
        &mut self,
        validator: &Validator,
        delegator: &Delegator,
    ) -> Result<u64, DposRewardGraphError> {
        let mut removed_block = None;
        self.apply_mutation(|graph| {
            let cursor_key = (*validator, *delegator);
            let block = graph.delegation_cursors.remove(&cursor_key).ok_or(
                DposRewardGraphError::MissingCursor {
                    validator: *validator,
                    delegator: *delegator,
                },
            )?;
            graph.decrement_count(&NodeKey {
                validator: *validator,
                block,
            })?;
            removed_block = Some(block);
            Ok(())
        })?;
        removed_block.ok_or(DposRewardGraphError::MissingCursor {
            validator: *validator,
            delegator: *delegator,
        })
    }
}
