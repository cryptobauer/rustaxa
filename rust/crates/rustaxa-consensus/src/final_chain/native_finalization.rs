//! Finalizes the legacy native block path and credits period fees and rewards.

use super::*;

impl FinalChain {
    /// Finalizes a PBFT block using the Rust-owned native transfer executor.
    pub fn finalize_block(
        &self,
        pbft_block_rlp: Vec<u8>,
        transactions: Vec<FinalizationTransaction>,
        finalized_dag_blocks: Vec<FinalizationDagBlock>,
    ) -> Result<(Vec<u8>, Vec<Vec<u8>>), anyhow::Error> {
        self.finalize_block_with_rewards_context(
            pbft_block_rlp,
            transactions,
            finalized_dag_blocks,
            0,
        )
    }

    /// Finalizes a PBFT block with caller-supplied reward-rate context.
    pub fn finalize_block_with_rewards_context(
        &self,
        pbft_block_rlp: Vec<u8>,
        transactions: Vec<FinalizationTransaction>,
        finalized_dag_blocks: Vec<FinalizationDagBlock>,
        blocks_per_year: u32,
    ) -> Result<(Vec<u8>, Vec<Vec<u8>>), anyhow::Error> {
        self.finalize_block_with_rewards_facts(
            pbft_block_rlp,
            transactions,
            finalized_dag_blocks,
            blocks_per_year,
            Vec::new(),
        )
    }

    /// Finalizes a PBFT block with caller-supplied reward-rate and cert-vote
    /// facts.
    pub fn finalize_block_with_rewards_facts(
        &self,
        pbft_block_rlp: Vec<u8>,
        transactions: Vec<FinalizationTransaction>,
        finalized_dag_blocks: Vec<FinalizationDagBlock>,
        blocks_per_year: u32,
        cert_votes: Vec<RewardCertVoteFact>,
    ) -> Result<(Vec<u8>, Vec<Vec<u8>>), anyhow::Error> {
        let pbft =
            rustaxa_types::PbftBlockMetadata::try_from(SignedPbftBlockRlp::new(&pbft_block_rlp))?;
        let block_number = FinalChainBlockNumber::new(pbft.period);
        self.finalize_block_with_rewards_facts_at(
            pbft_block_rlp,
            transactions,
            finalized_dag_blocks,
            blocks_per_year,
            cert_votes,
            block_number,
        )
    }

    /// Finalizes a PBFT block using an already-admitted typed block identity.
    ///
    /// The PBFT metadata period must match `block_number`; the typed identity
    /// then drives all storage keys and header-derived state so callers cannot
    /// accidentally materialize a header from a second raw period value.
    pub fn finalize_block_with_rewards_facts_at(
        &self,
        pbft_block_rlp: Vec<u8>,
        transactions: Vec<FinalizationTransaction>,
        finalized_dag_blocks: Vec<FinalizationDagBlock>,
        blocks_per_year: u32,
        cert_votes: Vec<RewardCertVoteFact>,
        block_number: FinalChainBlockNumber,
    ) -> Result<(Vec<u8>, Vec<Vec<u8>>), anyhow::Error> {
        let pbft =
            rustaxa_types::PbftBlockMetadata::try_from(SignedPbftBlockRlp::new(&pbft_block_rlp))?;
        if FinalChainBlockNumber::new(pbft.period) != block_number {
            anyhow::bail!("FINAL_CHAIN_BLOCK_NUMBER_METADATA_MISMATCH");
        }
        let transaction_count = self.transaction_count(block_number)?;
        if transaction_count != transactions.len() as u64 {
            anyhow::bail!(
                "Rust FinalChain::finalize transaction count mismatch: period data has {transaction_count}, bridge provided {}",
                transactions.len()
            );
        }

        let NativeExecution {
            accounts: mut account_snapshot,
            receipts,
            gas_used,
            transaction_fees,
            mut dpos_snapshot,
        } = self.execute_native_transactions(block_number, &transactions)?;
        let pre_magnolia_fee_reward_period = self.pre_magnolia_fee_reward_period(block_number);
        let rewards_stats_plan = self.native_rewards_stats_plan(
            &pbft,
            block_number,
            NativeRewardsExecutedInputs {
                finalized_transactions: &transactions,
                finalized_dag_blocks: &finalized_dag_blocks,
                transaction_fees: &transaction_fees,
            },
            blocks_per_year,
            cert_votes,
        )?;
        let mut dpos_fee_rewards = if pre_magnolia_fee_reward_period {
            BTreeMap::new()
        } else {
            rewards_stats_plan.fee_rewards_by_validator.clone()
        };
        retain_existing_validator_fee_rewards(&mut dpos_fee_rewards, &dpos_snapshot);
        let MintedRewardPlan {
            dpos_rewards: mut dpos_reward_deltas,
            total_minted_reward,
            supply_after,
        } = self.plan_minted_rewards(
            block_number,
            &rewards_stats_plan.distribution_stats,
            &dpos_snapshot,
        )?;
        if pre_magnolia_fee_reward_period {
            self.credit_pre_magnolia_pbft_fee_reward(
                &mut account_snapshot,
                pbft.author.into(),
                total_transaction_fees(&transaction_fees)?,
            )?;
        } else {
            merge_reward_map(
                &mut dpos_reward_deltas.commission_rewards,
                &dpos_fee_rewards,
            )?;
            self.credit_post_magnolia_dpos_fee_rewards(&mut account_snapshot, &dpos_fee_rewards)?;
        }
        self.credit_dpos_contract_minted_rewards(&mut account_snapshot, total_minted_reward)?;
        self.apply_dpos_reward_deltas(&mut dpos_snapshot, dpos_reward_deltas, supply_after)?;
        self.apply_redelegate_hardfork_corrections(&mut dpos_snapshot, block_number)?;
        let encoded_receipts = encode_native_receipts(&receipts);
        let receipts_rlp = encode_receipts_rlp(&encoded_receipts);
        let parent_hash = self
            .block_hash(self.last_block_number_typed()?)?
            .map(|bytes| h256_from_slice(&bytes, "parent final-chain hash"))
            .transpose()?
            .unwrap_or_default();
        let header_log_bloom = block_log_bloom(&receipts);
        let mut indexed_log_bloom = header_log_bloom;
        add_bloom_value(&mut indexed_log_bloom, pbft.author.as_bytes());
        let stored_header = StoredFinalChainBlockHeader {
            parent_hash,
            state_root: synthetic_state_root(block_number.as_u64()),
            transactions_root: ordered_root(
                transactions
                    .iter()
                    .map(|transaction| transaction.rlp.as_slice()),
            ),
            receipts_root: ordered_root(encoded_receipts.iter().map(|receipt| receipt.as_slice())),
            log_bloom: header_log_bloom,
            gas_used,
            total_reward: total_minted_reward,
        };
        let stored_header_rlp = StoredBlockHeaderRlpOwned::from(&stored_header);
        let full_header = LegacyBlockHeaderRlp::try_from(
            LegacyBlockHeaderRlpInput::new(
                StoredBlockHeaderRlp::new(stored_header_rlp.as_bytes()),
                self.block_gas_limit.as_u64(),
                self.genesis_timestamp,
            )
            .block_number(block_number)
            .signed_pbft_block(SignedPbftBlockRlp::new(&pbft_block_rlp)),
        )?;
        let dpos_snapshot_rlp = encode_dpos_snapshot_rlp(&dpos_snapshot)?;
        let account_snapshot_rlp = encode_account_snapshot_rlp(&account_snapshot);
        let execution_status = self.finalization_execution_status(
            finalized_dag_blocks.len() as u64,
            transactions.len() as u64,
        )?;
        let transaction_index_updates = transactions
            .iter()
            .enumerate()
            .map(|(position, transaction)| {
                let position = FinalChainTransactionPosition::try_from(position)
                    .map_err(|_| anyhow::anyhow!("FINAL_CHAIN_TRANSACTION_POSITION_EXCEEDS_U32"))?;
                Ok(FinalChainTransactionIndexUpdate {
                    transaction_hash: H256::from(transaction.hash),
                    position: position.as_u32(),
                    is_system: false,
                    system_transaction_rlp: None,
                    receipt_rlp: encoded_receipts[position.as_u32() as usize].as_slice(),
                })
            })
            .collect::<Result<Vec<_>, anyhow::Error>>()?;
        let rewards_stats_storage_update = rewards_stats_plan
            .storage_update
            .as_ref()
            .map(OwnedRewardsStatsUpdate::as_storage_update);
        self.storage
            .final_chain()
            .write_block(FinalChainBlockPublication {
                dpos_snapshot_rlp: Some(&dpos_snapshot_rlp),
                account_snapshot_rlp: Some(&account_snapshot_rlp),
                execution_status: Some(execution_status),
                rewards_stats_update: rewards_stats_storage_update,
                log_bloom_index_update: Some(FinalChainLogBloomIndexUpdate {
                    block_number: block_number.as_u64(),
                    bloom: &indexed_log_bloom,
                }),
                transaction_index_updates: &transaction_index_updates,
                ..FinalChainBlockPublication::new(
                    block_number.as_u64(),
                    full_header.hash()?,
                    stored_header_rlp.as_bytes(),
                    receipts_rlp.as_slice(),
                )
            })?;
        self.insert_account_snapshot(block_number, account_snapshot)?;
        self.insert_dpos_snapshot(block_number, dpos_snapshot)?;
        self.commit_rewards_stats_runtime(
            block_number,
            rewards_stats_plan.runtime_after_commit,
            rewards_stats_plan.expected_prior_head,
            rewards_stats_plan.expected_runtime_generation,
        )?;

        Ok((full_header.into_vec(), encoded_receipts))
    }

    /// Reports whether transaction fees still belong to the PBFT beneficiary.
    ///
    /// The configured boundary is the Magnolia block number passed through the
    /// bridge. It is exclusive, matching legacy C++ reward planning:
    /// `period < magnolia_hf.block_num` credits gas fees to the PBFT block
    /// beneficiary, while Magnolia and later periods route fees through DPoS
    /// commission rewards. A zero boundary means Magnolia behavior is active
    /// from genesis.
    pub fn pre_magnolia_fee_reward_period(&self, block_number: FinalChainBlockNumber) -> bool {
        !self.rewards_config.magnolia_period.is_genesis()
            && block_number < self.rewards_config.magnolia_period
    }

    /// Credits legacy pre-Magnolia gas fees to the PBFT block beneficiary.
    ///
    /// Inputs are the beneficiary address decoded from the signed PBFT block and
    /// the total gas fee already deducted by transaction execution. The method
    /// creates an empty beneficiary account when needed, preserves nonce/code
    /// fields, and reports overflow without partially mutating account state.
    pub(super) fn credit_pre_magnolia_pbft_fee_reward(
        &self,
        accounts: &mut HashMap<[u8; 20], Account>,
        beneficiary: [u8; 20],
        reward: DposTokenAmount,
    ) -> Result<(), anyhow::Error> {
        if reward.is_zero() {
            return Ok(());
        }
        let account = accounts.entry(beneficiary).or_insert_with(empty_account);
        let balance = *account.balance.as_u256();
        account.balance.replace_after_mutation(
            balance
                .checked_add(reward.as_u256())
                .ok_or_else(|| anyhow::anyhow!("pre-Magnolia PBFT beneficiary reward overflow"))?,
        );
        Ok(())
    }

    /// Credits post-Magnolia fee rewards to the Rust DPoS contract account.
    ///
    /// Native rewards-stat planning separately records per-validator commission
    /// ownership in the DPoS snapshot. The executable account mutation mirrors
    /// the legacy DPoS precompile behavior for transaction fees by accumulating
    /// the distributed fee total on the DPoS contract balance before the
    /// account snapshot is persisted with final-chain visibility.
    pub(super) fn credit_post_magnolia_dpos_fee_rewards(
        &self,
        accounts: &mut (impl DposAccountPort + ?Sized),
        fee_rewards_by_validator: &BTreeMap<[u8; 20], DposTokenAmount>,
    ) -> Result<(), anyhow::Error> {
        let reward = fee_rewards_by_validator.values().try_fold(
            DposTokenAmount::zero(),
            |total, reward| {
                total
                    .checked_add(*reward)
                    .ok_or_else(|| anyhow::anyhow!("post-Magnolia DPoS fee reward total overflow"))
            },
        )?;
        if reward.is_zero() {
            return Ok(());
        }
        accounts
            .add_balance(
                DPOS_CONTRACT_ADDRESS,
                &BigUint::from_bytes_be(&u256_to_big_endian(reward.as_u256())),
            )
            .map_err(|error| {
                anyhow::anyhow!("DPoS contract fee reward balance overflow: {error}")
            })?;
        Ok(())
    }

    /// Credits fixed-yield minted rewards to the Rust DPoS contract account.
    ///
    /// The DPoS snapshot records ownership of the minted reward through
    /// commission and delegator pools. The executable account mutation mirrors
    /// legacy DPoS precompile accounting by increasing the DPoS contract
    /// balance by the minted total. Transaction fees are credited separately and
    /// are not included in `total_minted_reward`.
    pub(super) fn credit_dpos_contract_minted_rewards(
        &self,
        accounts: &mut (impl DposAccountPort + ?Sized),
        total_minted_reward: DposTokenAmount,
    ) -> Result<(), anyhow::Error> {
        let total_minted_reward = total_minted_reward.as_u256();
        if total_minted_reward.is_zero() {
            return Ok(());
        }
        accounts
            .add_balance(
                DPOS_CONTRACT_ADDRESS,
                &BigUint::from_bytes_be(&u256_to_big_endian(total_minted_reward)),
            )
            .map_err(|error| {
                anyhow::anyhow!("DPoS contract minted reward balance overflow: {error}")
            })?;
        Ok(())
    }

    pub(super) fn finalization_execution_status(
        &self,
        finalized_dag_block_delta: u64,
        executed_transaction_delta: u64,
    ) -> Result<FinalChainExecutionStatus, anyhow::Error> {
        let executed_dag_block_count = self
            .storage
            .metadata()
            .status_field(StatusField::ExecutedBlkCount as u8)?
            .checked_add(finalized_dag_block_delta)
            .ok_or_else(|| anyhow::anyhow!("executed DAG block count overflow"))?;
        let executed_transaction_count = self
            .storage
            .metadata()
            .status_field(StatusField::ExecutedTrxCount as u8)?
            .checked_add(executed_transaction_delta)
            .ok_or_else(|| anyhow::anyhow!("executed transaction count overflow"))?;
        Ok(FinalChainExecutionStatus {
            executed_dag_block_count,
            executed_transaction_count,
        })
    }
}
