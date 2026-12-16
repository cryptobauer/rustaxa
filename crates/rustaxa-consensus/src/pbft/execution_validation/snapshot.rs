//! Validate and decode the inputs to a PBFT execution snapshot.

use super::*;

impl PbftExecutionSnapshot {
    /// Resolves unique DAG references and orders included transactions for finalization.
    /// Missing bytes remain unavailable and cannot be silently omitted.
    pub fn new(
        block_rlp: Vec<u8>,
        dag: Vec<DagSyncBlockRlp>,
        lookups: Vec<PbftExecutionTransactionLookup>,
        reward_votes: Vec<Vec<u8>>,
        context: &PbftExecutionContext,
        limits: PbftExecutionInputLimits,
    ) -> std::result::Result<Self, PbftExecutionInputError> {
        Self::new_with_sources(
            block_rlp,
            dag,
            lookups,
            reward_votes,
            context,
            limits,
            Default::default(),
        )
    }

    pub(crate) fn new_with_sources(
        block_rlp: Vec<u8>,
        dag: Vec<DagSyncBlockRlp>,
        lookups: Vec<PbftExecutionTransactionLookup>,
        reward_votes: Vec<Vec<u8>>,
        context: &PbftExecutionContext,
        limits: PbftExecutionInputLimits,
        sources: SignedSources<'_>,
    ) -> std::result::Result<Self, PbftExecutionInputError> {
        let mut bytes = block_rlp.len() as u64;
        let mut charge = |amount: usize| -> std::result::Result<(), PbftExecutionInputError> {
            bytes = bytes
                .checked_add(amount as u64)
                .ok_or(PbftExecutionInputError::LocalLimit)?;
            if bytes > limits.maximum_bytes {
                return Err(PbftExecutionInputError::LocalLimit);
            }
            Ok(())
        };
        charge(0)?;
        for block in &dag {
            charge(block.block_rlp.len())?;
        }
        for lookup in &lookups {
            charge(match lookup {
                PbftExecutionTransactionLookup::Included { rlp, .. } => rlp.len(),
                PbftExecutionTransactionLookup::Finalized { location_rlp, .. } => {
                    location_rlp.len()
                }
                PbftExecutionTransactionLookup::Missing { .. } => 0,
            })?;
        }
        for vote in &reward_votes {
            charge(vote.len())?;
        }
        if dag.len() as u64 > limits.maximum_dag_blocks
            || lookups.len() as u64 > limits.maximum_transactions
        {
            return Err(PbftExecutionInputError::LocalLimit);
        }
        Self::resolve(block_rlp, dag, lookups, reward_votes, context, sources).map_err(|error| {
            match error.downcast::<MissingInput>() {
                Ok(missing) => PbftExecutionInputError::MissingTransaction(missing.0),
                Err(error) => PbftExecutionInputError::InvalidStructure(format!("{error:#}")),
            }
        })
    }

    fn resolve(
        block_rlp: Vec<u8>,
        dag: Vec<DagSyncBlockRlp>,
        lookups: Vec<PbftExecutionTransactionLookup>,
        reward_votes: Vec<Vec<u8>>,
        context: &PbftExecutionContext,
        sources: SignedSources<'_>,
    ) -> Result<Self> {
        exact_rlp(&block_rlp)?;
        ensure!(
            matches!(Rlp::new(&block_rlp).item_count()?, 8 | 9),
            "PBFT_EXECUTION_BLOCK_SHAPE"
        );
        let link = PbftBlockLink::try_from(SignedPbftBlockRlp::new(&block_rlp))?;
        let metadata = PbftBlockMetadata::try_from(SignedPbftBlockRlp::new(&block_rlp))?;
        ensure!(
            link.period == context.facts.period.as_u64()
                && link.prev_block_hash.0 == context.facts.previous_pbft_hash,
            "PBFT_EXECUTION_BLOCK_CONTEXT_MISMATCH"
        );
        ensure!(
            metadata.author.0 == context.facts.author
                && metadata.timestamp == context.facts.timestamp,
            "PBFT_EXECUTION_BLOCK_FACTS_MISMATCH"
        );
        let expected_order: H256 = Rlp::new(&block_rlp).val_at(2)?;
        let mut order = RlpStream::new_list(1);
        order.begin_list(dag.len());
        let mut seen_blocks = BTreeSet::new();
        let mut seen_transactions = BTreeSet::new();
        let mut expected = Vec::new();
        for block in &dag {
            exact_rlp(&block.block_rlp)?;
            ensure!(
                Rlp::new(&block.block_rlp).item_count()? == 8,
                "PBFT_EXECUTION_DAG_SHAPE"
            );
            ensure!(
                hash(&block.block_rlp) == block.hash.0 && seen_blocks.insert(block.hash),
                "PBFT_EXECUTION_DAG_IDENTITY_MISMATCH"
            );
            let decoded = DagBlock::try_from(DagBlockRlp::new(&block.block_rlp))?;
            ensure!(
                decoded.recover_sender().is_some(),
                "PBFT_EXECUTION_DAG_SIGNATURE"
            );
            order.append(&block.hash.0.as_slice());
            for transaction in decoded.transactions {
                if seen_transactions.insert(transaction) {
                    expected.push(transaction);
                }
            }
        }
        let observed_order = if dag.is_empty() {
            H256::zero()
        } else {
            H256(hash(&order.out()))
        };
        ensure!(
            expected_order == observed_order,
            "PBFT_EXECUTION_DAG_ORDER_MISMATCH"
        );
        ensure!(
            (link.pivot_dag_block_hash == H256::zero() && dag.is_empty())
                || seen_blocks.contains(&link.pivot_dag_block_hash),
            "PBFT_EXECUTION_DAG_PIVOT_MISMATCH"
        );
        let mut resolved = BTreeMap::new();
        for lookup in lookups {
            ensure!(
                resolved.insert(lookup.hash(), lookup).is_none(),
                "PBFT_EXECUTION_DUPLICATE_LOOKUP"
            );
        }
        ensure!(
            resolved.keys().all(|key| seen_transactions.contains(key)),
            "PBFT_EXECUTION_UNEXPECTED_LOOKUP"
        );
        let prior = sources
            .previous
            .map(|batch| batch.index(context))
            .unwrap_or_default();
        let mut transactions = Vec::new();
        let mut finalized = Vec::new();
        for transaction in expected {
            match resolved
                .remove(&transaction)
                .ok_or(MissingInput(transaction))?
            {
                PbftExecutionTransactionLookup::Included { hash, rlp } => {
                    exact_rlp(&rlp)?;
                    // Only the signed decode is immutable. Rebuild the DAG order,
                    // exclusions, policy checks and request digest for this attempt.
                    let envelope = match prior.get(&hash) {
                        Some(tx) if tx.rlp == rlp => (*tx).clone(),
                        _ => match sources.admitted.and_then(|set| set.lookup(hash, &rlp)) {
                            Some(tx) => tx,
                            None => LegacyTransactionEnvelope::decode_owned(rlp)?,
                        },
                    };
                    ensure!(
                        envelope.hash == hash
                            && envelope.signature_valid
                            && envelope.sender.is_some(),
                        "PBFT_EXECUTION_TRANSACTION_IDENTITY"
                    );
                    ensure!(
                        envelope.chain_id == context.facts.schedule.chain_id,
                        "PBFT_EXECUTION_TRANSACTION_CHAIN"
                    );
                    transactions.push(envelope);
                }
                PbftExecutionTransactionLookup::Finalized {
                    hash,
                    period,
                    location_rlp,
                } => {
                    ensure!(
                        period <= context.facts.prior.period && !location_rlp.is_empty(),
                        "PBFT_EXECUTION_FINALIZED_EXCLUSION"
                    );
                    exact_rlp(&location_rlp)?;
                    finalized.push((hash, period, location_rlp));
                }
                PbftExecutionTransactionLookup::Missing { hash } => {
                    return Err(MissingInput(hash).into());
                }
            }
        }
        drop(prior);
        order_finalized_transactions(&mut transactions)?;
        let expected_votes: Vec<H256> = Rlp::new(&block_rlp).list_at(6)?;
        let mut vote_hashes = Vec::new();
        for vote in &reward_votes {
            exact_rlp(vote)?;
            let inspection = crate::pbft_vote_validation::inspect_canonical_pbft_vote(vote)?;
            ensure!(
                inspection.signature_valid,
                "PBFT_EXECUTION_REWARD_VOTE_SIGNATURE"
            );
            vote_hashes.push(inspection.vote_hash);
        }
        ensure!(
            expected_votes == vote_hashes
                && vote_hashes.iter().copied().collect::<BTreeSet<_>>().len() == vote_hashes.len(),
            "PBFT_EXECUTION_REWARD_VOTE_INPUTS"
        );
        let mut out = RlpStream::new_list(7);
        out.append(&b"rustaxa-pbft-execution-snapshot".as_slice())
            .append(&1_u8)
            .append(&block_rlp);
        out.begin_list(dag.len());
        for block in &dag {
            out.append(&block.block_rlp);
        }
        out.begin_list(transactions.len());
        for transaction in &transactions {
            out.append(&transaction.rlp);
        }
        out.begin_list(finalized.len() + reward_votes.len());
        for (hash, period, location) in &finalized {
            out.begin_list(4)
                .append(&0_u8)
                .append(&hash.0.as_slice())
                .append(&period.as_u64())
                .append(location);
        }
        for vote in &reward_votes {
            out.begin_list(2).append(&1_u8).append(vote);
        }
        out.append(&context.digest.as_slice());
        let digest = hash(&out.out());
        Ok(Self {
            block_rlp,
            link,
            metadata,
            dag,
            transactions: Arc::new(transactions),
            finalized,
            reward_votes,
            context_digest: context.digest,
            digest,
        })
    }

    pub fn digest(&self) -> [u8; 32] {
        self.digest
    }
    pub fn block_rlp(&self) -> &[u8] {
        &self.block_rlp
    }
    pub fn link(&self) -> PbftBlockLink {
        self.link
    }
    pub fn metadata(&self) -> &PbftBlockMetadata {
        &self.metadata
    }
    pub fn dag_blocks(&self) -> &[DagSyncBlockRlp] {
        &self.dag
    }
    pub fn transactions(&self) -> &[LegacyTransactionEnvelope] {
        &self.transactions
    }
    /// Only the same signed bytes at the same position can reuse a checked sender.
    pub(crate) fn matching_transaction(
        &self,
        position: usize,
        bytes: &[u8],
    ) -> Option<&LegacyTransactionEnvelope> {
        self.transactions.get(position).filter(|tx| tx.rlp == bytes)
    }

    pub fn finalized_exclusions(&self) -> &[(H256, FinalChainBlockNumber, Vec<u8>)] {
        &self.finalized
    }
    pub fn reward_votes(&self) -> &[Vec<u8>] {
        &self.reward_votes
    }
}
