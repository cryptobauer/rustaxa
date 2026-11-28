//! Runs slashing reads and verifies double-voting proofs against delayed state.

use super::*;

impl FinalChain {
    pub(super) fn apply_slashing_transaction(
        &self,
        snapshot: &mut DposSnapshot,
        validator_snapshot: Option<&DposSnapshot>,
        read_snapshot: Option<&DposSnapshot>,
        block_number: FinalChainBlockNumber,
        slashing_tx: SlashingTransaction,
    ) -> Result<DposApplyOutcome, anyhow::Error> {
        match slashing_tx {
            SlashingTransaction::CommitDoubleVotingProof(proof) => match *proof {
                Ok(proof) => self.apply_slashing_double_voting_proof(
                    snapshot,
                    validator_snapshot,
                    block_number,
                    proof,
                ),
                Err(_) => Ok(DposApplyOutcome::contract_failure()),
            },
            SlashingTransaction::GetJailBlock(validator) => match validator {
                Ok(validator) => Ok(DposApplyOutcome::success_with_return(
                    encode_slashing_jail_block(
                        read_snapshot.ok_or_else(|| {
                            anyhow::anyhow!("slashing jail-block read snapshot is unavailable")
                        })?,
                        validator,
                    ),
                )),
                Err(_) => Ok(DposApplyOutcome::contract_failure()),
            },
            SlashingTransaction::GetJailedValidators => Ok(DposApplyOutcome::success_with_return(
                encode_slashing_jailed_validators(read_snapshot.ok_or_else(|| {
                    anyhow::anyhow!("slashing jailed-validator read snapshot is unavailable")
                })?),
            )),
            SlashingTransaction::MethodNotSupported => Ok(DposApplyOutcome::contract_failure()),
        }
    }

    pub(super) fn apply_slashing_double_voting_proof(
        &self,
        snapshot: &mut DposSnapshot,
        validator_snapshot: Option<&DposSnapshot>,
        block_number: FinalChainBlockNumber,
        proof: VerifiedLegacyDoubleVotingProof,
    ) -> Result<DposApplyOutcome, anyhow::Error> {
        let reader = validator_snapshot.unwrap_or(snapshot);
        let offender: [u8; 20] = proof.offender.0;
        let member = reader
            .total_stakes
            .get(&offender)
            .map(StoredDposTokenAmount::as_u256)
            .unwrap_or_default()
            >= self.dpos_eligibility_balance_threshold.as_u256();
        let jailed = reader.slashing_jailed_validators.clone();
        self.apply_slashing_with_read_facts(snapshot, block_number, proof, member, &jailed)
    }

    /// Applies a verified proof using separately authenticated reader facts.
    /// Trace readers can retain cached bytes while current writes advance.
    pub(super) fn apply_slashing_with_read_facts(
        &self,
        snapshot: &mut DposSnapshot,
        block_number: FinalChainBlockNumber,
        proof: VerifiedLegacyDoubleVotingProof,
        validator_exists: bool,
        delayed_jailed: &[[u8; 20]],
    ) -> Result<DposApplyOutcome, anyhow::Error> {
        if !self.magnolia_active(block_number) {
            return Ok(DposApplyOutcome::contract_failure());
        }
        let mut offender = [0u8; 20];
        offender.copy_from_slice(proof.offender.as_bytes());
        if !validator_exists {
            return Ok(DposApplyOutcome::contract_failure());
        }
        let mut proof_key = [0u8; 32];
        proof_key.copy_from_slice(proof.proof_key.as_bytes());
        if !snapshot.slashing_double_voting_proofs.insert(proof_key) {
            return Ok(DposApplyOutcome::contract_failure());
        }
        let jail_time = if self.cacti_active(block_number) {
            self.rewards_config.cacti_jail_time
        } else {
            self.rewards_config.magnolia_jail_time
        };
        let jail_block = block_number
            .as_u64()
            .checked_add(jail_time)
            .ok_or_else(|| anyhow::anyhow!("slashing jail block overflow"))?;
        snapshot.slashing_jail_blocks.insert(offender, jail_block);
        if !delayed_jailed.contains(&offender) {
            let mut jailed = delayed_jailed.to_vec();
            jailed.push(offender);
            snapshot.slashing_jailed_validators = jailed;
        }
        Ok(DposApplyOutcome::success(vec![slashing_jailed_log(
            offender,
            block_number.as_u64(),
            jail_block,
        )?]))
    }
}
