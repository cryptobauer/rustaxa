//! Reads finalized PBFT blocks, version metadata, and certificate votes.

use super::*;

use super::dag::finalized_dag_hashes;

impl PbftCertVoteRlp {
    /// Returns the Debug RPC voter and the original signature for an unweighted stored vote.
    /// Invalid signatures use the address of an all-zero public key, as in the C++ Vote
    /// reader. Invalid field widths or malformed sortition data fail the query.
    pub fn voter_and_signature(&self) -> Result<(H160, ethereum_types::H520)> {
        let vote = crate::slashing::decode_legacy_pbft_vote(&self.vote_rlp)?;
        let voter = (vote.signature[64] <= 3)
            .then(|| {
                crate::slashing::recover_validator_address(
                    &vote.metadata.vote_hash,
                    &vote.signature,
                )
            })
            .flatten()
            .unwrap_or_else(|| H160::from_slice(&keccak256(&[0; 64]).as_bytes()[12..]));
        Ok((voter, ethereum_types::H520(vote.signature)))
    }
}

impl ConsensusQueryApi {
    /// Returns the canonical PBFT block hash for a finalized period.
    ///
    /// The hash is derived from the signed PBFT block embedded at item 0 of the
    /// stored `PeriodData` RLP, matching the legacy public block hash contract.
    /// Missing period data returns `found == false`; malformed period data is an
    /// error so public formatters can preserve their existing invalid-params
    /// behavior.
    pub fn pbft_block_hash_by_period(&self, period: u64) -> Result<QueryHashLookup> {
        let period_data = self.storage.period().data_raw(period)?;
        if period_data.is_empty() {
            return Ok(QueryHashLookup::default());
        }
        let period_rlp = Rlp::new(&period_data);
        Ok(QueryHashLookup {
            found: true,
            hash: keccak256(
                period_rlp
                    .at(PBFT_BLOCK_POS_IN_PERIOD_DATA)
                    .context("CONSENSUS_QUERY_PERIOD_DATA_PBFT_BLOCK")?
                    .as_raw(),
            )
            .into(),
        })
    }

    /// Returns a finalized PBFT schedule-block view by period.
    ///
    /// The query decodes the signed PBFT block and finalized DAG block bundle
    /// from Rust-owned period storage. Missing period data returns
    /// `found == false`; malformed PBFT or DAG bundle bytes are errors so
    /// public adapters can preserve their existing invalid-params behavior.
    pub fn pbft_schedule_block_by_period(&self, period: u64) -> Result<PbftScheduleBlockView> {
        let period_data = self.storage.period().data_raw(period)?;
        if period_data.is_empty() {
            return Ok(PbftScheduleBlockView::default());
        }
        pbft_schedule_block_view_from_period_data(&period_data)
    }

    /// Returns PBFT author and semantic-version facts by finalized period.
    ///
    /// The query decodes the signed PBFT block and extra-data payload from
    /// Rust-owned period storage. Missing period data returns `found == false`;
    /// malformed PBFT bytes, unrecoverable author, or missing/invalid
    /// extra-data is an error so public adapters keep their existing
    /// invalid-params behavior instead of silently omitting a validator.
    pub fn pbft_node_version_by_period(&self, period: u64) -> Result<PbftNodeVersionView> {
        let period_data = self.storage.period().data_raw(period)?;
        if period_data.is_empty() {
            return Ok(PbftNodeVersionView::default());
        }
        pbft_node_version_view_from_period_data(&period_data)
    }

    /// Returns previous-block PBFT cert-vote bytes embedded in one finalized period.
    ///
    /// The query reads only Rust-owned period storage and reconstructs canonical
    /// full vote RLP payloads from the optimized cert-vote bundle. Missing
    /// period data or empty cert-vote bundles return `found == false`, matching
    /// legacy debug RPC behavior. Malformed period-data or non-cert vote-bundle
    /// shape is returned as an error so public adapters can preserve
    /// invalid-params handling.
    pub fn pbft_previous_block_cert_votes_by_period(
        &self,
        period: u64,
    ) -> Result<PbftPeriodCertVotesView> {
        let period_data = self.storage.period().data_raw(period)?;
        if period_data.is_empty() {
            return Ok(PbftPeriodCertVotesView::default());
        }
        let period_rlp = Rlp::new(&period_data);
        let votes_bundle_rlp = period_rlp
            .at(CERT_VOTES_POS_IN_PERIOD_DATA)
            .context("CONSENSUS_QUERY_PERIOD_CERT_VOTES")?;
        pbft_period_cert_votes_view_from_bundle(period, &votes_bundle_rlp)
    }
}

fn pbft_schedule_block_view_from_period_data(period_data: &[u8]) -> Result<PbftScheduleBlockView> {
    let period_rlp = Rlp::new(period_data);
    let pbft_block = period_rlp
        .at(PBFT_BLOCK_POS_IN_PERIOD_DATA)
        .context("CONSENSUS_QUERY_SCHEDULE_PBFT_BLOCK")?;
    let pbft_block_rlp = pbft_block.as_raw();
    let item_count = pbft_block
        .item_count()
        .context("CONSENSUS_QUERY_SCHEDULE_PBFT_ITEM_COUNT")?;
    anyhow::ensure!(
        item_count == 8 || item_count == 9,
        "CONSENSUS_QUERY_SCHEDULE_INVALID_PBFT_FIELD_COUNT"
    );

    let metadata = PbftBlockMetadata::try_from(SignedPbftBlockRlp::new(pbft_block_rlp))
        .context("CONSENSUS_QUERY_SCHEDULE_PBFT_METADATA")?;
    let has_extra_data = item_count == 9;
    let extra_data = if has_extra_data {
        decode_pbft_extra_data(
            pbft_block
                .at(PBFT_EXTRA_DATA_POS)
                .context("CONSENSUS_QUERY_SCHEDULE_EXTRA_DATA")?
                .data()
                .context("CONSENSUS_QUERY_SCHEDULE_EXTRA_DATA_BYTES")?,
        )?
    } else {
        PbftBlockExtraDataView::default()
    };
    let signature_pos = if has_extra_data {
        PBFT_SIGNATURE_WITH_EXTRA_POS
    } else {
        PBFT_SIGNATURE_WITHOUT_EXTRA_POS
    };
    let signature = pbft_block
        .at(signature_pos)
        .context("CONSENSUS_QUERY_SCHEDULE_SIGNATURE")?
        .data()
        .context("CONSENSUS_QUERY_SCHEDULE_SIGNATURE_BYTES")?
        .try_into()
        .context("CONSENSUS_QUERY_SCHEDULE_INVALID_SIGNATURE_LENGTH")?;

    let dag_blocks_order = finalized_dag_hashes(
        period_rlp
            .at(DAG_BLOCKS_POS_IN_PERIOD_DATA)
            .context("CONSENSUS_QUERY_SCHEDULE_DAG_BUNDLE")?
            .as_raw(),
    )?;

    Ok(PbftScheduleBlockView {
        found: true,
        prev_block_hash: pbft_block
            .val_at::<H256>(PBFT_PREV_HASH_POS)
            .context("CONSENSUS_QUERY_SCHEDULE_PREV_HASH")?,
        dag_block_hash_as_pivot: pbft_block
            .val_at::<H256>(PBFT_PIVOT_HASH_POS)
            .context("CONSENSUS_QUERY_SCHEDULE_PIVOT_HASH")?,
        order_hash: pbft_block
            .val_at::<H256>(PBFT_ORDER_HASH_POS)
            .context("CONSENSUS_QUERY_SCHEDULE_ORDER_HASH")?,
        final_chain_hash: pbft_block
            .val_at::<H256>(PBFT_FINAL_CHAIN_HASH_POS)
            .context("CONSENSUS_QUERY_SCHEDULE_FINAL_CHAIN_HASH")?,
        period: pbft_block
            .val_at(PBFT_PERIOD_POS)
            .context("CONSENSUS_QUERY_SCHEDULE_PERIOD")?,
        timestamp: pbft_block
            .val_at(PBFT_TIMESTAMP_POS)
            .context("CONSENSUS_QUERY_SCHEDULE_TIMESTAMP")?,
        block_hash: keccak256(pbft_block_rlp),
        signature: H520(signature),
        beneficiary: metadata.author,
        reward_votes: pbft_block
            .list_at::<H256>(PBFT_REWARD_VOTES_POS)
            .context("CONSENSUS_QUERY_SCHEDULE_REWARD_VOTES")?,
        has_extra_data: extra_data.found,
        extra_data,
        dag_blocks_order,
    })
}

fn pbft_node_version_view_from_period_data(period_data: &[u8]) -> Result<PbftNodeVersionView> {
    let period_rlp = Rlp::new(period_data);
    let pbft_block = period_rlp
        .at(PBFT_BLOCK_POS_IN_PERIOD_DATA)
        .context("CONSENSUS_QUERY_NODE_VERSION_PBFT_BLOCK")?;
    let metadata = PbftBlockMetadata::try_from(SignedPbftBlockRlp::new(pbft_block.as_raw()))
        .context("CONSENSUS_QUERY_NODE_VERSION_PBFT_METADATA")?;
    let extra_data = if pbft_block
        .item_count()
        .context("CONSENSUS_QUERY_NODE_VERSION_PBFT_ITEM_COUNT")?
        == 9
    {
        decode_pbft_extra_data(
            pbft_block
                .at(PBFT_EXTRA_DATA_POS)
                .context("CONSENSUS_QUERY_NODE_VERSION_EXTRA_DATA")?
                .data()
                .context("CONSENSUS_QUERY_NODE_VERSION_EXTRA_DATA_BYTES")?,
        )?
    } else {
        PbftBlockExtraDataView::default()
    };
    anyhow::ensure!(
        extra_data.found,
        "CONSENSUS_QUERY_NODE_VERSION_EXTRA_DATA_MISSING"
    );

    Ok(PbftNodeVersionView {
        found: true,
        beneficiary: metadata.author.into(),
        major_version: extra_data.major_version,
        minor_version: extra_data.minor_version,
        patch_version: extra_data.patch_version,
    })
}

fn pbft_period_cert_votes_view_from_bundle(
    requested_period: u64,
    votes_bundle_rlp: &Rlp<'_>,
) -> Result<PbftPeriodCertVotesView> {
    let item_count = votes_bundle_rlp
        .item_count()
        .context("CONSENSUS_QUERY_PERIOD_CERT_VOTES_BUNDLE_SHAPE")?;
    anyhow::ensure!(
        item_count == PBFT_VOTES_BUNDLE_FIELDS,
        "CONSENSUS_QUERY_PERIOD_CERT_VOTES_BUNDLE_SHAPE"
    );

    let block_hash = votes_bundle_rlp
        .val_at::<H256>(PBFT_VOTES_BUNDLE_BLOCK_HASH_POS)
        .context("CONSENSUS_QUERY_PERIOD_CERT_VOTES_BLOCK_HASH")?;
    let certified_period = votes_bundle_rlp
        .val_at::<u64>(PBFT_VOTES_BUNDLE_PERIOD_POS)
        .context("CONSENSUS_QUERY_PERIOD_CERT_VOTES_PERIOD")?;
    let round = votes_bundle_rlp
        .val_at::<u64>(PBFT_VOTES_BUNDLE_ROUND_POS)
        .context("CONSENSUS_QUERY_PERIOD_CERT_VOTES_ROUND")?;
    let step = votes_bundle_rlp
        .val_at::<u64>(PBFT_VOTES_BUNDLE_STEP_POS)
        .context("CONSENSUS_QUERY_PERIOD_CERT_VOTES_STEP")?;
    anyhow::ensure!(
        step == PBFT_CERT_VOTE_STEP,
        "CONSENSUS_QUERY_PERIOD_CERT_VOTES_NON_CERT_STEP"
    );

    let optimized_votes = votes_bundle_rlp
        .at(PBFT_VOTES_BUNDLE_VOTES_POS)
        .context("CONSENSUS_QUERY_PERIOD_CERT_VOTES_LIST")?;
    let vote_count = optimized_votes
        .item_count()
        .context("CONSENSUS_QUERY_PERIOD_CERT_VOTES_LIST_SHAPE")?;
    if vote_count == 0 {
        return Ok(PbftPeriodCertVotesView::default());
    }

    let mut votes = Vec::with_capacity(vote_count);
    for optimized_vote in optimized_votes.iter() {
        let proof = optimized_vote
            .at(PBFT_OPTIMIZED_VOTE_PROOF_POS)
            .context("CONSENSUS_QUERY_PERIOD_CERT_VOTE_PROOF")?
            .data()
            .context("CONSENSUS_QUERY_PERIOD_CERT_VOTE_PROOF_BYTES")?
            .to_vec();
        let signature = optimized_vote
            .at(PBFT_OPTIMIZED_VOTE_SIGNATURE_POS)
            .context("CONSENSUS_QUERY_PERIOD_CERT_VOTE_SIGNATURE")?
            .data()
            .context("CONSENSUS_QUERY_PERIOD_CERT_VOTE_SIGNATURE_BYTES")?
            .to_vec();

        votes.push(PbftCertVoteRlp {
            vote_rlp: reconstruct_optimized_vote(
                block_hash,
                certified_period,
                round,
                step,
                &proof,
                &signature,
            ),
        });
    }

    Ok(PbftPeriodCertVotesView {
        found: true,
        period: requested_period,
        certified_period,
        round,
        step,
        block_hash: block_hash.into(),
        votes,
    })
}

pub(super) fn reconstruct_optimized_vote(
    hash: H256,
    period: u64,
    round: u64,
    step: u64,
    proof: &[u8],
    signature: &[u8],
) -> Vec<u8> {
    let mut sortition = RlpStream::new_list(4);
    sortition.append(&period);
    sortition.append(&round);
    sortition.append(&step);
    sortition.append(&proof);
    let sortition_rlp = sortition.out();

    let mut vote = RlpStream::new_list(3);
    vote.append(&hash);
    vote.append(&sortition_rlp.as_ref());
    vote.append(&signature);
    vote.out().to_vec()
}

/// Decodes previous-block certificate votes from canonical `PeriodData` bytes.
///
/// Startup recovery uses this crate-private projection to feed strict native
/// vote validation before FinalChain replay. Empty bundles return an empty
/// vector; malformed shapes fail before any replay effect is dispatched.
pub(crate) fn pbft_cert_votes_from_period_data_bytes(
    requested_period: u64,
    period_data_rlp: &[u8],
) -> Result<Vec<Vec<u8>>> {
    let period_data = Rlp::new(period_data_rlp);
    let bundle = period_data
        .at(CERT_VOTES_POS_IN_PERIOD_DATA)
        .context("CONSENSUS_STARTUP_PERIOD_CERT_VOTES")?;
    if bundle
        .item_count()
        .context("CONSENSUS_STARTUP_PERIOD_CERT_VOTES_SHAPE")?
        == 0
    {
        return Ok(Vec::new());
    }
    Ok(
        pbft_period_cert_votes_view_from_bundle(requested_period, &bundle)?
            .votes
            .into_iter()
            .map(|vote| vote.vote_rlp)
            .collect(),
    )
}

fn decode_pbft_extra_data(bytes: &[u8]) -> Result<PbftBlockExtraDataView> {
    anyhow::ensure!(
        bytes.len() <= PBFT_EXTRA_DATA_MAX_SIZE,
        "CONSENSUS_QUERY_PBFT_EXTRA_DATA_TOO_LARGE"
    );
    let rlp = Rlp::new(bytes);
    if rlp.item_count().ok() != Some(PBFT_EXTRA_DATA_FIELDS) {
        return Ok(PbftBlockExtraDataView::default());
    }
    let major_version = match rlp.val_at(0) {
        Ok(value) => value,
        Err(_) => return Ok(PbftBlockExtraDataView::default()),
    };
    let minor_version = match rlp.val_at(1) {
        Ok(value) => value,
        Err(_) => return Ok(PbftBlockExtraDataView::default()),
    };
    let patch_version = match rlp.val_at(2) {
        Ok(value) => value,
        Err(_) => return Ok(PbftBlockExtraDataView::default()),
    };
    let net_version = match rlp.val_at(3) {
        Ok(value) => value,
        Err(_) => return Ok(PbftBlockExtraDataView::default()),
    };
    let node_implementation = match rlp.val_at(4) {
        Ok(value) => value,
        Err(_) => return Ok(PbftBlockExtraDataView::default()),
    };
    let pillar_block_hash = match rlp.at(5).and_then(|value| value.data()) {
        Ok([]) => None,
        Ok(data) if data.len() == 32 => Some(H256::from_slice(data)),
        Ok(_) => return Ok(PbftBlockExtraDataView::default()),
        Err(_) => return Ok(PbftBlockExtraDataView::default()),
    };

    Ok(PbftBlockExtraDataView {
        found: true,
        major_version,
        minor_version,
        patch_version,
        net_version,
        node_implementation,
        has_pillar_block_hash: pillar_block_hash.is_some(),
        pillar_block_hash: pillar_block_hash.unwrap_or_default().into(),
    })
}
