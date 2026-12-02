//! Registers validators and applies authenticated metadata and commission changes.

use super::*;

impl FinalChain {
    pub(super) fn apply_dpos_validator_info_update(
        &self,
        snapshot: &mut DposSnapshot,
        owner: [u8; 20],
        validator: [u8; 20],
        description: Vec<u8>,
        endpoint: Vec<u8>,
    ) -> Result<DposApplyOutcome, anyhow::Error> {
        if endpoint.len() > DPOS_MAX_ENDPOINT_LENGTH {
            return Ok(DposApplyOutcome::mutation_contract_failure(
                DposContractError::MaxEndpointLengthExceeded,
            ));
        }
        if description.len() > DPOS_MAX_DESCRIPTION_LENGTH {
            return Ok(DposApplyOutcome::mutation_contract_failure(
                DposContractError::MaxDescriptionLengthExceeded,
            ));
        }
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
        if !snapshot.total_stakes.contains_key(&validator)
            && Self::dpos_validator_owned_rows_exist(snapshot, validator)
        {
            anyhow::bail!(
                "DPoS validator snapshot inconsistency: orphan rows found without stake row"
            );
        }
        let metadata = snapshot.validator_metadata.get_mut(&validator).unwrap();
        metadata.description = description;
        metadata.endpoint = endpoint;
        Ok(DposApplyOutcome::success(vec![
            dpos_validator_info_set_log(validator),
        ]))
    }

    pub(super) fn apply_dpos_commission_update(
        &self,
        snapshot: &mut DposSnapshot,
        owner: [u8; 20],
        validator: [u8; 20],
        commission: u16,
        block_number: FinalChainBlockNumber,
    ) -> Result<DposApplyOutcome, anyhow::Error> {
        let mut port =
            native_session::semantic_port::SnapshotCommissionPort::new(snapshot, validator);
        let outcome = native_session::semantic_port::apply_set_commission(
            &mut port,
            owner,
            commission,
            block_number,
            self.dpos_commission_change_frequency,
            self.dpos_commission_change_delta,
        )?;
        if outcome.status_code == 1 {
            let persisted_count =
                checked_dpos_undelegations_count_for_validator(snapshot, validator)?;
            record_validator_metadata_write(
                snapshot,
                validator,
                self.magnolia_active(block_number),
                persisted_count,
            )?;
        }
        Ok(outcome)
    }

    /// Applies a register-validator transaction into the DPoS snapshot.
    ///
    /// Inputs:
    /// - `registration`: parsed `registerValidator` payload (validator, proof, VRF key, metadata,
    ///   caller-funded initial delegation amount).
    /// - `block_number`: block height used as the validator metadata commission-change timestamp.
    ///
    /// Output:
    /// - `Ok(DposApplyOutcome)` with `status_code == 1` for successful registration, or
    ///   `status_code == 0` for Solidity-level contract failure.
    ///
    /// Edge behavior:
    /// - Replays duplicate or malformed registrations as contract failures and does not alter the
    ///   snapshot.
    /// - Treats orphaned registration-owned rows as hard corruption when canonical `total_stakes`
    ///   is missing, returning an explicit `Err`.
    /// - Performs all proof/stake/metadata checks and log construction before first mutation so the
    ///   success write path is infallible.
    pub(super) fn apply_dpos_registration(
        &self,
        snapshot: &mut DposSnapshot,
        registration: DposRegistration,
        block_number: FinalChainBlockNumber,
    ) -> Result<DposApplyOutcome, anyhow::Error> {
        match validate_dpos_registration_proof(&registration.proof, registration.validator)? {
            DposRegistrationProofValidation::Valid => {}
            DposRegistrationProofValidation::WrongProof => {
                return Ok(DposApplyOutcome::mutation_contract_failure(
                    DposContractError::WrongProof,
                ));
            }
            DposRegistrationProofValidation::RecoveryError(message) => {
                return Ok(DposApplyOutcome::mutation_contract_failure(
                    DposContractError::LegacyMessage(message),
                ));
            }
        }

        let validator = registration.validator;
        let owner = registration.metadata.owner;
        let full_stake = BigUint::from_bytes_be(&registration.stake);

        let minimum_stake = self.dpos_minimum_deposit.as_u256();
        if full_stake < BigUint::from_bytes_be(&minimum_stake.to_big_endian()) {
            return Ok(DposApplyOutcome::mutation_contract_failure(
                DposContractError::InsufficientDelegation,
            ));
        }
        if registration.metadata.endpoint.len() > DPOS_MAX_ENDPOINT_LENGTH {
            return Ok(DposApplyOutcome::mutation_contract_failure(
                DposContractError::MaxEndpointLengthExceeded,
            ));
        }
        if registration.metadata.description.len() > DPOS_MAX_DESCRIPTION_LENGTH {
            return Ok(DposApplyOutcome::mutation_contract_failure(
                DposContractError::MaxDescriptionLengthExceeded,
            ));
        }
        if registration.vrf_key.len() != 32 {
            return Ok(DposApplyOutcome::mutation_contract_failure(
                DposContractError::WrongVrfKey,
            ));
        }
        if registration.metadata.commission > DPOS_MAX_COMMISSION {
            return Ok(DposApplyOutcome::mutation_contract_failure(
                DposContractError::CommissionOverflow,
            ));
        }
        if snapshot.total_stakes.contains_key(&validator) {
            return Ok(DposApplyOutcome::mutation_contract_failure(
                DposContractError::ExistentValidator,
            ));
        }
        if Self::dpos_validator_owned_rows_exist(snapshot, validator) {
            return Err(anyhow::anyhow!(
                "DPoS registration snapshot inconsistency: orphan rows found without stake row"
            ));
        }

        let maximum_stake = self.dpos_validator_maximum_stake.as_u256();
        if full_stake > BigUint::from_bytes_be(&maximum_stake.to_big_endian()) {
            return Ok(DposApplyOutcome::mutation_contract_failure(
                DposContractError::ValidatorsMaxStakeExceeded,
            ));
        }
        let stake = u256_from_big_endian(&registration.stake);

        let vote_count = dpos_vote_count(
            &registration.stake,
            self.dpos_eligibility_balance_threshold,
            self.dpos_vote_eligibility_balance_step,
            self.dpos_validator_maximum_stake,
        )?;
        let total_vote_count = snapshot
            .total_vote_count
            .checked_add(vote_count)
            .ok_or_else(|| anyhow::anyhow!("DPoS total vote count overflow"))?;

        let mut logs = Vec::with_capacity(if stake.is_zero() { 1 } else { 2 });
        logs.push(dpos_validator_registered_log(validator));
        if !stake.is_zero() {
            logs.push(dpos_delegated_log(owner, validator, stake)?);
        }

        let graph_delegators = (!stake.is_zero())
            .then_some(owner)
            .into_iter()
            .collect::<Vec<_>>();
        let graph_count =
            u32::try_from(graph_delegators.len().checked_add(1).ok_or_else(|| {
                anyhow::anyhow!("reward reference graph validator count overflow")
            })?)?;
        let mut reward_reference_graph = snapshot.reward_reference_graph.clone();
        let graph_block = reward_reference_graph.current_block()?;
        reward_reference_graph.register_validator(
            NodeKey {
                validator,
                block: graph_block,
            },
            Node {
                reward_per_stake: DposRewardIndex::zero(),
                count: graph_count,
            },
            &graph_delegators,
        )?;

        snapshot.total_vote_count = total_vote_count;
        let stored_registration_stake =
            StoredDposTokenAmount::from_snapshot_bytes(&registration.stake, "registration stake")?;
        snapshot
            .total_stakes
            .insert(registration.validator, stored_registration_stake.clone());
        snapshot
            .commission_rewards
            .entry(registration.validator)
            .or_default();
        snapshot
            .delegator_rewards
            .entry(registration.validator)
            .or_default();
        let mut metadata = registration.metadata;
        metadata.last_commission_change = block_number.as_u64();
        snapshot
            .validator_metadata
            .insert(registration.validator, metadata);
        snapshot.validator_order.push(registration.validator);
        let mut vrf_key = [0u8; 32];
        vrf_key.copy_from_slice(&registration.vrf_key);
        snapshot.vrf_keys.insert(registration.validator, vrf_key);
        snapshot
            .vote_counts
            .insert(registration.validator, vote_count);
        if !stake.is_zero() {
            let mut delegations = BTreeMap::new();
            delegations.insert(owner, stored_registration_stake);
            snapshot
                .delegations
                .insert(registration.validator, delegations);
            add_delegator_validator(
                &mut snapshot.delegator_validators,
                owner,
                registration.validator,
            );
            let mut reward_cursors = BTreeMap::new();
            reward_cursors.insert(owner, StoredDposRewardIndex::default());
            snapshot
                .delegation_reward_cursors
                .insert(registration.validator, reward_cursors);
        }
        snapshot
            .validator_reward_per_stake
            .entry(registration.validator)
            .or_default();
        snapshot.reward_reference_graph = reward_reference_graph;
        record_owned_validator_creation(snapshot, validator, self.magnolia_active(block_number))?;
        Ok(DposApplyOutcome::success(logs))
    }

    pub(super) fn record_current_validator_metadata_write(
        &self,
        snapshot: &mut DposSnapshot,
        validator: [u8; 20],
        transient_count: u16,
    ) -> Result<()> {
        let period = snapshot.reward_reference_graph.current_block()?;
        record_validator_metadata_write(
            snapshot,
            validator,
            self.magnolia_active(period.into()),
            transient_count,
        )
    }
}
