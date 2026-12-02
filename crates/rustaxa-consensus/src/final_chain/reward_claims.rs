//! Settles delegator and commission claims with their retained reward cursors.

use super::*;

impl FinalChain {
    pub(super) fn pending_delegator_reward(
        &self,
        snapshot: &DposSnapshot,
        validator: [u8; 20],
        delegator: [u8; 20],
        stake: DposTokenAmount,
    ) -> Result<U256, anyhow::Error> {
        let current_reward_per_stake =
            self.current_validator_reward_per_stake_exact(snapshot, validator)?;
        let cursor_block = snapshot
            .reward_reference_graph
            .read_cursor(&validator, &delegator)?;
        let cursor = snapshot
            .reward_reference_graph
            .load_node(&NodeKey {
                validator,
                block: cursor_block,
            })?
            .reward_per_stake;
        let reward = snapshot.reward_reference_graph.reward_from_cursor(
            &cursor,
            current_reward_per_stake,
            stake,
            self.dpos_validator_maximum_stake,
        )?;
        Ok(u256_from_big_endian(&DposRewardGraph::reward_to_u256_abi(
            &reward,
        )))
    }

    pub(super) fn apply_dpos_delegator_reward_claim(
        &self,
        snapshot: &mut DposSnapshot,
        accounts: &mut (impl DposAccountPort + ?Sized),
        validator: [u8; 20],
        delegator: [u8; 20],
    ) -> Result<Vec<ReceiptLog>, anyhow::Error> {
        self.apply_dpos_delegator_reward_claim_with_cursor(
            snapshot,
            accounts,
            validator,
            delegator,
            true,
            RewardIndexRegressionPolicy::Reject,
        )
    }

    /// Claims the reward while optionally leaving the old cursor in place for
    /// an operation-specific full/partial removal transcript.
    pub(super) fn apply_dpos_delegator_reward_claim_with_cursor(
        &self,
        snapshot: &mut DposSnapshot,
        accounts: &mut (impl DposAccountPort + ?Sized),
        validator: [u8; 20],
        delegator: [u8; 20],
        move_cursor: bool,
        regression_policy: RewardIndexRegressionPolicy,
    ) -> Result<Vec<ReceiptLog>, anyhow::Error> {
        let delegator_stake = snapshot
            .delegations
            .get(&validator)
            .ok_or_else(|| {
                anyhow::anyhow!("Rust FinalChain::finalize DPoS delegation does not exist")
            })?
            .get(&delegator)
            .cloned()
            .ok_or_else(|| {
                anyhow::anyhow!("Rust FinalChain::finalize DPoS delegator stake does not exist")
            })?;
        let previous_cursor_block = snapshot
            .reward_reference_graph
            .read_cursor(&validator, &delegator)?;
        let previous_cursor = snapshot
            .reward_reference_graph
            .load_node(&NodeKey {
                validator,
                block: previous_cursor_block,
            })?
            .reward_per_stake;
        let block = snapshot.reward_reference_graph.current_block()?;
        let metadata_write = match snapshot
            .reward_reference_graph
            .load_node(&NodeKey { validator, block })
        {
            Ok(_) => false,
            Err(DposRewardGraphError::MissingNode { .. }) => true,
            Err(error) => return Err(error.into()),
        };
        let loaded_count = checked_dpos_undelegations_count_for_validator(snapshot, validator)?;
        let reward_cursor = self.checkpoint_validator_reward_per_stake(snapshot, validator)?;
        let reward_exact = match snapshot.reward_reference_graph.reward_from_cursor(
            &previous_cursor,
            reward_cursor.clone(),
            delegator_stake.amount(),
            self.dpos_validator_maximum_stake,
        ) {
            Ok(reward) => reward,
            Err(DposRewardGraphError::ArithmeticUnderflow {
                left: "current_rps",
                right: "cursor_rps",
            }) if regression_policy
                == RewardIndexRegressionPolicy::LegacyFixActivationZeroPayout =>
            {
                BigUint::from(0u8)
            }
            Err(error) => return Err(error.into()),
        };
        if reward_exact != BigUint::default() {
            let dpos_contract_balance = accounts.account(DPOS_CONTRACT_ADDRESS)?.balance;
            if dpos_contract_balance < BigInt::from(reward_exact.clone()) {
                anyhow::bail!(
                    "Rust FinalChain::finalize DPoS contract balance insufficient for reward claim"
                );
            }
        }
        let reward = DposTokenAmount::try_from_be_slice(&reward_exact.to_bytes_be())
            .map_err(|error| anyhow::anyhow!(error))?;

        if move_cursor {
            snapshot
                .delegation_reward_cursors
                .entry(validator)
                .or_default()
                .insert(
                    delegator,
                    StoredDposRewardIndex::canonical_after_mutation(reward_cursor.clone()),
                );
            self.synchronize_reward_reference_graph_cursor(snapshot, validator, delegator)?;
        }

        if metadata_write {
            self.record_current_validator_metadata_write(snapshot, validator, loaded_count)?;
        }
        if reward.is_zero() {
            return Ok(Vec::new());
        }

        transfer_dpos_contract_balance(
            accounts,
            delegator,
            &reward_exact,
            "Rust FinalChain::finalize DPoS contract balance insufficient for reward claim",
        )?;
        Ok(vec![dpos_rewards_claimed_log(
            delegator, validator, reward,
        )?])
    }

    /// Applies a `claimRewards(address)`-style reward claim and converts missing
    /// delegation pairs into deterministic contract-failure outcomes.
    ///
    /// The `claimRewards` handler must return `status_code = 0` when the sender has
    /// no delegation to the requested validator, matching legacy contract behavior.
    /// All other validation failures (state invariants, arithmetic overflow/underflow,
    /// and contract balance insufficiency) remain hard errors so callers can abort
    /// execution with a diagnostics-bearing error.
    pub(super) fn apply_dpos_delegator_reward_claim_for_contract(
        &self,
        snapshot: &mut DposSnapshot,
        accounts: &mut (impl DposAccountPort + ?Sized),
        validator: [u8; 20],
        delegator: [u8; 20],
    ) -> Result<DposApplyOutcome, anyhow::Error> {
        let Some(delegations) = snapshot.delegations.get(&validator) else {
            return Ok(DposApplyOutcome::mutation_contract_failure(
                DposContractError::NonExistentDelegation,
            ));
        };
        if !delegations.contains_key(&delegator) {
            return Ok(DposApplyOutcome::mutation_contract_failure(
                DposContractError::NonExistentDelegation,
            ));
        }
        Ok(DposApplyOutcome::success(
            self.apply_dpos_delegator_reward_claim(snapshot, accounts, validator, delegator)?,
        ))
    }

    pub(super) fn apply_dpos_claim_all_rewards(
        &self,
        snapshot: &mut DposSnapshot,
        accounts: &mut (impl DposAccountPort + Clone),
        delegator: [u8; 20],
        batch: Option<u32>,
    ) -> Result<DposApplyOutcome, anyhow::Error> {
        let validators = snapshot
            .delegator_validators
            .get(&delegator)
            .cloned()
            .unwrap_or_default();
        let Some(batch) = batch else {
            return self.apply_dpos_claim_all_reward_set(
                snapshot,
                accounts,
                delegator,
                &validators,
                Vec::new(),
            );
        };
        let is_end = dpos_claim_all_rewards_batch_is_end(validators.len(), batch)?;
        let start = usize::try_from(batch)
            .map_err(|_| anyhow::anyhow!("claimAllRewards batch index does not fit into usize"))?
            .checked_mul(DPOS_CLAIM_ALL_REWARDS_MAX_COUNT)
            .ok_or_else(|| anyhow::anyhow!("claimAllRewards batch start offset overflow"))?;
        let claim_count = usize::try_from(dpos_batch_items_count(
            u64::try_from(validators.len()).map_err(|_| {
                anyhow::anyhow!("claimAllRewards validator count does not fit into uint64")
            })?,
            batch,
            u64::try_from(DPOS_CLAIM_ALL_REWARDS_MAX_COUNT).map_err(|_| {
                anyhow::anyhow!("claimAllRewards page size does not fit into uint64")
            })?,
        )?)
        .map_err(|_| anyhow::anyhow!("claimAllRewards item count does not fit into usize"))?;
        if start > 0 && start >= validators.len() {
            return Ok(DposApplyOutcome::success_with(
                Vec::new(),
                abi_word_from_bool(is_end).to_vec(),
            ));
        }
        let selected_validators = validators
            .iter()
            .skip(start)
            .take(claim_count)
            .copied()
            .collect::<Vec<_>>();
        self.apply_dpos_claim_all_reward_set(
            snapshot,
            accounts,
            delegator,
            &selected_validators,
            abi_word_from_bool(is_end).to_vec(),
        )
    }

    /// Claims one ordered validator set for a claim-all mutation.
    ///
    /// Canonical sets execute directly, keeping charged work proportional to
    /// the selected claims. If an inconsistent later entry lacks a delegation,
    /// preceding claims are replayed on clones only to preserve legacy
    /// first-error ordering without publishing partial state on the business
    /// failure path.
    pub(super) fn apply_dpos_claim_all_reward_set(
        &self,
        snapshot: &mut DposSnapshot,
        accounts: &mut (impl DposAccountPort + Clone),
        delegator: [u8; 20],
        validators: &[[u8; 20]],
        code_retval: Vec<u8>,
    ) -> Result<DposApplyOutcome, anyhow::Error> {
        let first_missing = validators.iter().position(|validator| {
            !snapshot
                .delegations
                .get(validator)
                .is_some_and(|delegations| delegations.contains_key(&delegator))
        });
        if let Some(missing_index) = first_missing {
            if missing_index > 0 {
                let mut staged_snapshot = snapshot.clone();
                let mut staged_accounts = accounts.clone();
                for validator in &validators[..missing_index] {
                    self.apply_dpos_delegator_reward_claim(
                        &mut staged_snapshot,
                        &mut staged_accounts,
                        *validator,
                        delegator,
                    )?;
                }
            }
            return Ok(DposApplyOutcome::mutation_contract_failure(
                DposContractError::ClaimAllValidator {
                    source: Box::new(DposContractError::NonExistentDelegation),
                    validator: validators[missing_index],
                },
            ));
        }

        let mut logs = Vec::new();
        for validator in validators {
            logs.extend(
                self.apply_dpos_delegator_reward_claim(snapshot, accounts, *validator, delegator)?,
            );
        }
        Ok(DposApplyOutcome::success_with(logs, code_retval))
    }

    pub(super) fn apply_dpos_commission_reward_claim(
        &self,
        snapshot: &mut DposSnapshot,
        accounts: &mut (impl DposAccountPort + ?Sized),
        owner: [u8; 20],
        validator: [u8; 20],
        block_number: FinalChainBlockNumber,
    ) -> Result<DposApplyOutcome, anyhow::Error> {
        let Some(metadata) = snapshot.validator_metadata.get(&validator) else {
            return Ok(DposApplyOutcome::mutation_contract_failure(
                DposContractError::WrongOwnerAcc,
            ));
        };
        if metadata.owner != owner {
            return Ok(DposApplyOutcome::mutation_contract_failure(
                DposContractError::WrongOwnerAcc,
            ));
        }
        let is_zero_stake = snapshot
            .total_stakes
            .get(&validator)
            .map(StoredDposTokenAmount::is_zero)
            .ok_or_else(|| {
                anyhow::anyhow!(
                    "Rust FinalChain::finalize DPoS commission claim on missing validator stake row"
                )
            })?;

        let reward = snapshot
            .commission_rewards
            .get(&validator)
            .map(StoredDposTokenAmount::amount)
            .unwrap_or_default();
        let reward_exact = BigUint::from_bytes_be(&u256_to_big_endian(reward.as_u256()));
        let dpos_contract_balance = accounts.account(DPOS_CONTRACT_ADDRESS)?.balance;
        if BigInt::from(reward_exact.clone()) > dpos_contract_balance {
            anyhow::bail!(
                "Rust FinalChain::finalize DPoS contract balance insufficient for commission reward claim"
            );
        }

        // Before Phalaenopsis the Go contract does not persist the cleared
        // rewards row for a Magnolia validator retained by pending withdrawals.
        // Its next claim therefore transfers the same pool again.
        let retain_commission_pool = is_zero_stake
            && self.magnolia_active(block_number)
            && dpos_undelegations_count_for_validator(snapshot, validator) != 0
            && block_number < self.dpos_phalaenopsis_period;
        if !retain_commission_pool {
            snapshot
                .commission_rewards
                .insert(validator, StoredDposTokenAmount::default());
        }
        // The native contract invokes `SubBalance` and `AddBalance` even for a
        // zero commission pool. The account port preserves those lifecycle
        // operations for staged execution and the legacy map implementation.
        transfer_dpos_contract_balance(
            accounts,
            owner,
            &reward_exact,
            "Rust FinalChain::finalize DPoS contract balance insufficient for commission reward claim",
        )?;

        if is_zero_stake
            && (!self.magnolia_active(block_number)
                || dpos_undelegations_count_for_validator(snapshot, validator) == 0)
        {
            remove_dpos_validator(snapshot, validator, false)?;
        }

        Ok(DposApplyOutcome::success(vec![
            dpos_commission_rewards_claimed_log(owner, validator, reward)?,
        ]))
    }
}
