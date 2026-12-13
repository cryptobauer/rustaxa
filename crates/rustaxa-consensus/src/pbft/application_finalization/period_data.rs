//! Canonical PeriodData decoding and assembly for PBFT finalization.

use super::*;
use crate::pbft_execution_validation::PbftExecutionRequest;
use rustaxa_types::keccak256 as keccak;
use std::borrow::Cow;

#[cfg(test)]
mod tests;

pub(super) fn decode_finalization(
    request: &PbftApplicationFinalizationRequest,
) -> Result<DecodedFinalization> {
    decode_finalization_with_request(request, None)
}

pub(super) fn decode_finalization_with_request(
    request: &PbftApplicationFinalizationRequest,
    checked: Option<&PbftExecutionRequest>,
) -> Result<DecodedFinalization> {
    let period_data = Rlp::new(&request.period_data_rlp);
    ensure!(
        matches!(period_data.item_count()?, 4 | 5),
        "PBFT_APPLICATION_FINALIZATION_PERIOD_DATA_SHAPE"
    );
    let block = period_data
        .at(0)
        .context("PBFT_APPLICATION_FINALIZATION_BLOCK")?;
    let link = PbftBlockLink::try_from(SignedPbftBlockRlp::new(block.as_raw()))?;
    let cert = request
        .current_cert_vote_rlps
        .first()
        .context("PBFT_APPLICATION_FINALIZATION_CERT_EMPTY")
        .and_then(|vote| inspect_canonical_pbft_vote(vote))?;
    ensure!(
        cert.status == PbftCanonicalVoteInspectionStatus::Valid,
        "PBFT_APPLICATION_FINALIZATION_CERT_INVALID"
    );

    let dag_bundle = period_data.at(2)?;
    let mut ordered_dag_hashes = Vec::new();
    if !dag_bundle.is_empty() {
        let bundle = FinalizedDagBlockBundleRlp::new(dag_bundle.as_raw());
        for block in bundle.canonical_blocks()? {
            ordered_dag_hashes.push(keccak(&block?));
        }
    }
    let transactions = period_data.at(3)?;
    let mut ordered_transaction_hashes = Vec::new();
    let mut transaction_senders = Vec::new();
    for (position, tx) in transactions.iter().enumerate() {
        let envelope = decode_period_transaction(tx.as_raw(), position, checked)?;
        ordered_transaction_hashes.push(envelope.hash);
        transaction_senders.push(
            envelope
                .sender
                .context("PBFT_APPLICATION_FINALIZATION_TRANSACTION_SENDER")?
                .into(),
        );
    }
    let pillar_hash = if block.item_count()? == 9 {
        let extra_bytes = block.at(7)?.data()?;
        let extra = Rlp::new(extra_bytes);
        extra
            .at(5)
            .ok()
            .and_then(|value| value.data().ok())
            .filter(|bytes| bytes.len() == 32)
            .map(H256::from_slice)
    } else {
        None
    };
    Ok(DecodedFinalization {
        link,
        period_data_rlp: request.period_data_rlp.clone(),
        ordered_dag_hashes,
        ordered_transaction_hashes,
        transaction_senders,
        cert,
        has_pillar_block: pillar_hash.is_some(),
        pillar_hash,
        previous_cert_vote_rlps: Vec::new(),
    })
}

pub(super) fn previous_cert_vote_rlps(
    pbft: &PbftService,
    decoded: &DecodedFinalization,
) -> Result<Vec<Vec<u8>>> {
    if decoded.link.period <= 1 {
        return Ok(Vec::new());
    }
    let period_data = Rlp::new(&decoded.period_data_rlp);
    let block = period_data.at(0)?;
    let rewards = block.at(6)?;
    ensure!(
        rewards.is_list(),
        "PBFT_APPLICATION_FINALIZATION_REWARD_HASHES_NOT_LIST"
    );
    let mut hashes = Vec::with_capacity(rewards.item_count()?);
    for index in 0..rewards.item_count()? {
        hashes.push(rewards.val_at(index)?);
    }
    let selection = pbft.select_reward_vote_payloads(decoded.link.period, hashes)?;
    ensure!(
        selection.accepted,
        "PBFT_APPLICATION_FINALIZATION_REWARD_VOTES_UNAVAILABLE"
    );
    Ok(selection
        .selected_records
        .into_iter()
        .map(|record| record.vote_rlp)
        .collect())
}

/// Derives the FinalChain execution request from canonical period data, including DAG
/// authors, VDF difficulty and cert vote weights.
pub(crate) fn final_chain_execution_request_from_period_data(
    period_data_rlp: &[u8],
    previous_cert_vote_rlps: &[Vec<u8>],
    previous_cert_vote_weights: &[u64],
    blocks_per_year: u32,
    block_gas_limit: FinalChainGas,
) -> Result<crate::FinalChainExecutionRequest> {
    decode_final_chain_execution_request(
        period_data_rlp,
        previous_cert_vote_rlps,
        previous_cert_vote_weights,
        blocks_per_year,
        block_gas_limit,
        None,
    )
}

/// Decodes PeriodData after the owner binds the transition to this execution request.
pub(crate) fn final_chain_execution_request_for_publication(
    period_data_rlp: &[u8],
    request: &PbftExecutionRequest,
    previous_cert_vote_weights: &[u64],
    blocks_per_year: u32,
) -> Result<crate::FinalChainExecutionRequest> {
    decode_final_chain_execution_request(
        period_data_rlp,
        request.snapshot().reward_votes(),
        previous_cert_vote_weights,
        blocks_per_year,
        request.context().facts().gas_limit.into(),
        Some(request),
    )
}

fn decode_period_transaction<'a>(
    transaction_rlp: &[u8],
    position: usize,
    checked_request: Option<&'a PbftExecutionRequest>,
) -> Result<Cow<'a, LegacyTransactionEnvelope>> {
    match checked_request.and_then(|request| {
        request
            .snapshot()
            .matching_transaction(position, transaction_rlp)
    }) {
        Some(envelope) => Ok(Cow::Borrowed(envelope)),
        None => LegacyTransactionEnvelope::decode(transaction_rlp).map(Cow::Owned),
    }
}

fn decode_final_chain_execution_request(
    period_data_rlp: &[u8],
    previous_cert_vote_rlps: &[Vec<u8>],
    previous_cert_vote_weights: &[u64],
    blocks_per_year: u32,
    block_gas_limit: FinalChainGas,
    checked_request: Option<&PbftExecutionRequest>,
) -> Result<crate::FinalChainExecutionRequest> {
    let period_data = Rlp::new(period_data_rlp);
    ensure!(
        matches!(period_data.item_count()?, 4 | 5),
        "FINAL_CHAIN_PERIOD_DATA_SHAPE"
    );
    let pbft_block_rlp = period_data.at(0)?.as_raw().to_vec();

    let transactions = period_data
        .at(3)?
        .iter()
        .enumerate()
        .map(|(position, transaction)| {
            let envelope =
                decode_period_transaction(transaction.as_raw(), position, checked_request)?
                    .into_owned();
            Ok(FinalizationTransaction {
                hash: envelope.hash.into(),
                sender: envelope
                    .sender
                    .context("FINAL_CHAIN_TRANSACTION_SENDER_MISSING")?
                    .into(),
                receiver: envelope.receiver.map(Into::into),
                nonce: rustaxa_types::FinalChainNonce::from_bytes(
                    &crate::final_chain_execution::u256_to_nonce_bytes(envelope.nonce),
                )?,
                value: envelope.value.into(),
                gas_price: envelope.gas_price.into(),
                gas_limit: envelope.gas.into(),
                data: envelope.data,
                rlp: envelope.rlp,
            })
        })
        .collect::<Result<Vec<_>>>()?;

    let dag_bundle = period_data.at(2)?;
    let finalized_dag_blocks = if dag_bundle.is_empty() {
        Vec::new()
    } else {
        let bundle = FinalizedDagBlockBundleRlp::new(dag_bundle.as_raw());
        bundle
            .canonical_blocks()?
            .map(|block| {
                let canonical_rlp = block?;
                let block = DagBlock::try_from(DagBlockRlp::new(&canonical_rlp))?;
                let author = block
                    .recover_sender()
                    .context("FINAL_CHAIN_DAG_AUTHOR_RECOVERY_FAILED")?;
                let difficulty = Rlp::new(&block.vdf).val_at(3)?;
                Ok(FinalizationDagBlock {
                    author: author.into(),
                    difficulty,
                    transaction_hashes: block.transactions.into_iter().map(Into::into).collect(),
                })
            })
            .collect::<Result<Vec<_>>>()?
    };

    ensure!(
        previous_cert_vote_weights.is_empty()
            || previous_cert_vote_weights.len() == previous_cert_vote_rlps.len(),
        "FINAL_CHAIN_REWARD_CERT_VOTE_WEIGHT_COUNT_MISMATCH"
    );
    let cert_votes = previous_cert_vote_rlps
        .iter()
        .enumerate()
        .map(|(index, vote_rlp)| {
            let vote = inspect_canonical_pbft_vote(vote_rlp)?;
            ensure!(
                vote.status == PbftCanonicalVoteInspectionStatus::Valid && vote.signature_valid,
                "FINAL_CHAIN_REWARD_CERT_VOTE_INVALID"
            );
            let weight = previous_cert_vote_weights
                .get(index)
                .copied()
                .or_else(|| vote.has_embedded_weight.then_some(vote.embedded_weight))
                .ok_or_else(|| anyhow::anyhow!("FINAL_CHAIN_REWARD_CERT_VOTE_WEIGHT_MISSING"))?;
            Ok(crate::RewardCertVoteFact {
                voter: vote.recovered_voter,
                weight,
                period: vote.period,
            })
        })
        .collect::<Result<Vec<_>>>()?;

    Ok(crate::FinalChainExecutionRequest {
        pbft_block_rlp,
        transactions,
        finalized_dag_blocks,
        blocks_per_year,
        cert_votes,
        block_gas_limit,
        mode: crate::FINAL_CHAIN_EXECUTION_MODE_EXTERNAL_EVM_ALLOWED,
    })
}

fn encode_finalized_dag_bundle(blocks: &[crate::dag::DagSyncBlockRlp]) -> Result<Vec<u8>> {
    let mut transaction_positions = HashMap::<H256, usize>::new();
    let mut transaction_hashes = Vec::new();
    let mut per_block = Vec::new();
    for stored in blocks {
        let block = DagBlock::try_from(DagBlockRlp::new(&stored.block_rlp))?;
        let mut indexes = Vec::new();
        for hash in block.transactions {
            let next = transaction_positions.len();
            let index = *transaction_positions.entry(hash).or_insert_with(|| {
                transaction_hashes.push(hash);
                next
            });
            indexes.push(index);
        }
        per_block.push(indexes);
    }
    let mut stream = RlpStream::new_list(3);
    stream.begin_list(transaction_hashes.len());
    for hash in transaction_hashes {
        stream.append(&hash);
    }
    stream.begin_list(per_block.len());
    for indexes in per_block {
        stream.begin_list(indexes.len());
        for index in indexes {
            stream.append(&index);
        }
    }
    stream.begin_list(blocks.len());
    for stored in blocks {
        let block = Rlp::new(&stored.block_rlp);
        stream.begin_list(7);
        for field in 0..5 {
            stream.append_raw(block.at(field)?.as_raw(), 1);
        }
        stream.append_raw(block.at(6)?.as_raw(), 1);
        stream.append_raw(block.at(7)?.as_raw(), 1);
    }
    Ok(stream.out().to_vec())
}

/// Votes selected for a certified proposal, or the exact missing input to request.
pub(crate) enum CertifiedPillarVotes {
    NotRequired,
    Ready(Vec<crate::pillar_vote_service::PillarVoteRecord>),
    Missing { period: u64, hash: [u8; 32] },
}

pub(crate) fn certified_pillar_votes(
    pbft: &PbftService,
    block: &Rlp<'_>,
    period: u64,
) -> Result<CertifiedPillarVotes> {
    if block.item_count()? != 9 {
        return Ok(CertifiedPillarVotes::NotRequired);
    }
    let extra = Rlp::new(block.at(7)?.data()?);
    let Ok(hash) = <[u8; 32]>::try_from(extra.at(5)?.data()?) else {
        return Ok(CertifiedPillarVotes::NotRequired);
    };
    let lookup = pbft.pillar_verified_vote_payloads(period, &hash, true)?;
    if lookup.threshold_met && !lookup.votes.is_empty() {
        return Ok(CertifiedPillarVotes::Ready(lookup.votes));
    }
    let anchor = pbft.plan_pillar_current_anchor_decision(
        crate::pillar_chain::PillarCurrentAnchorDecisionRequest::SelectPreviousPeriod {
            pbft_period: period,
        },
    )?;
    ensure!(
        pbft.pillar_votes_required_for_period(period)
            && anchor.plan.selected
            && anchor
                .current_anchor
                .is_some_and(|current| current.hash.0 == hash),
        "PBFT_APPLICATION_FINALIZATION_PILLAR_REFERENCE"
    );
    Ok(CertifiedPillarVotes::Missing { period, hash })
}

/// Builds canonical PeriodData from a live certified proposal and enters the shared operation.
pub(crate) fn build_certified_application_finalization_request(
    pbft: &PbftService,
    dag: &DagTransactionService,
    proposed_block_rlp: Vec<u8>,
    current_cert_vote_rlps: Vec<Vec<u8>>,
    synchronous: bool,
    checked: Option<&PbftExecutionRequest>,
) -> Result<PbftApplicationFinalizationRequest> {
    let block = Rlp::new(&proposed_block_rlp);
    let link = PbftBlockLink::try_from(SignedPbftBlockRlp::new(&proposed_block_rlp))?;
    let reward_hashes: Vec<H256> = block.list_at(6)?;
    let previous_cert = if link.period == 1 {
        vec![0x80]
    } else {
        let selected = pbft.select_reward_vote_payloads(link.period, reward_hashes)?;
        ensure!(
            selected.accepted,
            "PBFT_APPLICATION_FINALIZATION_REWARD_VOTES"
        );
        build_optimized_pbft_vote_bundle(
            &selected.selected_records,
            selected.selected_block_hash,
            selected.selected_period,
            selected.selected_round,
            3,
        )?
        .bundle_rlp
    };
    let prepared = if link.pivot_dag_block_hash.is_zero() {
        None
    } else {
        dag.prepare_pbft_candidate_payload(link.period, link.pivot_dag_block_hash)?
    };
    let hydrated = prepared
        .map(|prepared| dag.hydrate_pbft_candidate_transactions(prepared.payload))
        .transpose()?;
    let dag_bundle = hydrated
        .as_ref()
        .map(|payload| encode_finalized_dag_bundle(&payload.storage.blocks))
        .transpose()?
        .unwrap_or_else(|| vec![0x80]);
    let mut transactions = hydrated
        .into_iter()
        .flat_map(|payload| payload.storage.transactions)
        .enumerate()
        .map(|(position, tx)| {
            decode_period_transaction(&tx.tx_rlp, position, checked).map(Cow::into_owned)
        })
        .collect::<Result<Vec<_>>>()?;
    crate::pbft::execution_validation::order_finalized_transactions(&mut transactions)?;

    let pillar_bundle = match certified_pillar_votes(pbft, &block, link.period)? {
        CertifiedPillarVotes::Ready(records) => {
            let votes = records
                .iter()
                .map(|record| PillarVote::decode_rlp(&record.vote_rlp))
                .collect::<Result<Vec<_>>>()?;
            Some(encode_optimized_pillar_votes_bundle_rlp(&votes)?)
        }
        CertifiedPillarVotes::Missing { .. } => bail!("PBFT_APPLICATION_FINALIZATION_PILLAR_VOTES"),
        CertifiedPillarVotes::NotRequired => None,
    };
    let period_data_rlp = rustaxa_types::codec::rlp::period::encode_period_data_with_pillar(
        &proposed_block_rlp,
        &previous_cert,
        &dag_bundle,
        transactions.iter().map(|tx| tx.rlp.as_slice()),
        pillar_bundle.as_deref(),
    );
    let request = PbftApplicationFinalizationRequest {
        period_data_rlp,
        current_cert_vote_rlps,
        synchronous,
    };
    Ok(request)
}
