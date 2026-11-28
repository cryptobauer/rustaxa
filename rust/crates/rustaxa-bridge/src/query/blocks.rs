//! Converts PBFT, pillar, DAG, and transaction history to public CXX carriers.

use crate::ffi::{rustaxa_ffi, BridgeConsensusQueryApi};
use anyhow::Result;

fn hashes_to_ffi(hashes: Vec<[u8; 32]>) -> Vec<rustaxa_ffi::DagHash> {
    hashes
        .into_iter()
        .map(|hash| rustaxa_ffi::DagHash { hash })
        .collect()
}

fn pbft_extra_data_view_to_ffi(
    view: rustaxa_consensus::PbftBlockExtraDataView,
) -> rustaxa_ffi::PbftBlockExtraDataView {
    rustaxa_ffi::PbftBlockExtraDataView {
        found: view.found,
        major_version: view.major_version,
        minor_version: view.minor_version,
        patch_version: view.patch_version,
        net_version: view.net_version,
        node_implementation: view.node_implementation,
        has_pillar_block_hash: view.has_pillar_block_hash,
        pillar_block_hash: view.pillar_block_hash,
    }
}

fn pbft_schedule_block_view_to_ffi(
    view: rustaxa_consensus::PbftScheduleBlockView,
) -> rustaxa_ffi::PbftScheduleBlockView {
    rustaxa_ffi::PbftScheduleBlockView {
        found: view.found,
        prev_block_hash: view.prev_block_hash,
        dag_block_hash_as_pivot: view.dag_block_hash_as_pivot,
        order_hash: view.order_hash,
        final_chain_hash: view.final_chain_hash,
        period: view.period,
        timestamp: view.timestamp,
        block_hash: view.block_hash,
        signature: view.signature,
        beneficiary: view.beneficiary,
        reward_votes: hashes_to_ffi(view.reward_votes),
        has_extra_data: view.has_extra_data,
        extra_data: pbft_extra_data_view_to_ffi(view.extra_data),
        dag_blocks_order: hashes_to_ffi(view.dag_blocks_order),
    }
}

fn pbft_node_version_view_to_ffi(
    view: rustaxa_consensus::PbftNodeVersionView,
) -> rustaxa_ffi::PbftNodeVersionView {
    rustaxa_ffi::PbftNodeVersionView {
        found: view.found,
        beneficiary: view.beneficiary,
        major_version: view.major_version,
        minor_version: view.minor_version,
        patch_version: view.patch_version,
    }
}

fn pbft_cert_vote_rlp_to_ffi(
    vote: rustaxa_consensus::PbftCertVoteRlp,
) -> rustaxa_ffi::PbftCertVoteRlp {
    rustaxa_ffi::PbftCertVoteRlp {
        vote_rlp: vote.vote_rlp,
    }
}

fn pbft_period_cert_votes_view_to_ffi(
    view: rustaxa_consensus::PbftPeriodCertVotesView,
) -> rustaxa_ffi::PbftPeriodCertVotesView {
    rustaxa_ffi::PbftPeriodCertVotesView {
        found: view.found,
        period: view.period,
        certified_period: view.certified_period,
        round: view.round,
        step: view.step,
        block_hash: view.block_hash,
        votes: view
            .votes
            .into_iter()
            .map(pbft_cert_vote_rlp_to_ffi)
            .collect(),
    }
}

fn pillar_vote_count_change_to_ffi(
    change: rustaxa_consensus::PillarBlockViewVoteCountChange,
) -> rustaxa_ffi::PillarValidatorVoteCountChange {
    rustaxa_ffi::PillarValidatorVoteCountChange {
        address: change.address,
        vote_count_change: change.vote_count_change,
    }
}

fn pillar_signature_to_ffi(
    signature: rustaxa_consensus::PillarBlockViewSignature,
) -> rustaxa_ffi::PillarBlockViewSignature {
    rustaxa_ffi::PillarBlockViewSignature {
        r: signature.r,
        vs: signature.vs,
    }
}

fn pillar_block_data_view_to_ffi(
    view: rustaxa_consensus::PillarBlockDataView,
) -> rustaxa_ffi::PillarBlockDataView {
    rustaxa_ffi::PillarBlockDataView {
        found: view.found,
        pbft_period: view.pbft_period,
        state_root: view.state_root,
        previous_pillar_block_hash: view.previous_pillar_block_hash,
        bridge_root: view.bridge_root,
        epoch: view.epoch,
        validator_vote_count_changes: view
            .validator_vote_count_changes
            .into_iter()
            .map(pillar_vote_count_change_to_ffi)
            .collect(),
        block_hash: view.block_hash,
        signatures: view
            .signatures
            .into_iter()
            .map(pillar_signature_to_ffi)
            .collect(),
    }
}

fn dag_block_view_to_ffi(view: rustaxa_consensus::DagBlockView) -> rustaxa_ffi::DagBlockPublicView {
    rustaxa_ffi::DagBlockPublicView {
        found: view.found,
        pivot: view.pivot,
        level: view.level,
        tips: hashes_to_ffi(view.tips),
        transactions: hashes_to_ffi(view.transactions),
        trx_estimations: view.trx_estimations,
        signature: view.signature,
        block_rlp: view.block_rlp,
        hash: view.hash,
        sender: view.sender,
        timestamp: view.timestamp,
        finalized_period_found: view.finalized_period_found,
        finalized_period: view.finalized_period,
        finalized_position: view.finalized_position,
        has_vdf: view.has_vdf,
        vdf_proof: view.vdf_proof,
        vdf_sol1: view.vdf_sol1,
        vdf_sol2: view.vdf_sol2,
        vdf_difficulty: view.vdf_difficulty,
    }
}

fn transaction_view_to_ffi(
    view: rustaxa_consensus::TransactionView,
) -> rustaxa_ffi::TransactionPublicView {
    rustaxa_ffi::TransactionPublicView {
        found: view.found,
        hash: view.hash,
        source: view.source,
        location_found: view.location_found,
        block_number: view.block_number,
        transaction_index: view.transaction_index,
        is_system: view.is_system,
        block_hash_found: view.block_hash_found,
        block_hash: view.block_hash,
        transaction_rlp: view.transaction_rlp,
    }
}

fn transaction_receipt_view_to_ffi(
    view: rustaxa_consensus::TransactionReceiptView,
) -> rustaxa_ffi::TransactionReceiptPublicView {
    rustaxa_ffi::TransactionReceiptPublicView {
        found: view.found,
        transaction_hash: view.transaction_hash,
        transaction_source: view.transaction_source,
        transaction_rlp: view.transaction_rlp,
        receipt_rlp: view.receipt_rlp,
        block_number: view.block_number,
        transaction_index: view.transaction_index,
        is_system: view.is_system,
        block_hash_found: view.block_hash_found,
        block_hash: view.block_hash,
    }
}

impl BridgeConsensusQueryApi {
    /// Returns a stable PBFT schedule-block public view by finalized period.
    pub fn consensus_query_pbft_schedule_block_by_period(
        &self,
        period: u64,
    ) -> Result<rustaxa_ffi::PbftScheduleBlockView> {
        crate::ffi::dispatch_client!(self, QueryBackend, api, {
            api.pbft_schedule_block_by_period(period)
                .map(pbft_schedule_block_view_to_ffi)
        })
    }

    /// Returns PBFT author and semantic-version facts by finalized period.
    pub fn consensus_query_pbft_node_version_by_period(
        &self,
        period: u64,
    ) -> Result<rustaxa_ffi::PbftNodeVersionView> {
        crate::ffi::dispatch_client!(self, QueryBackend, api, {
            api.pbft_node_version_by_period(period)
                .map(pbft_node_version_view_to_ffi)
        })
    }

    /// Returns previous-block PBFT cert-vote bytes by finalized period.
    pub fn consensus_query_pbft_previous_block_cert_votes_by_period(
        &self,
        period: u64,
    ) -> Result<rustaxa_ffi::PbftPeriodCertVotesView> {
        crate::ffi::dispatch_client!(self, QueryBackend, api, {
            api.pbft_previous_block_cert_votes_by_period(period)
                .map(pbft_period_cert_votes_view_to_ffi)
        })
    }

    /// Returns a stable pillar block-data public view by finalized pillar period.
    pub fn consensus_query_pillar_block_data_by_period(
        &self,
        period: u64,
    ) -> Result<rustaxa_ffi::PillarBlockDataView> {
        crate::ffi::dispatch_client!(self, QueryBackend, api, {
            api.pillar_block_data_by_period(period)
                .map(pillar_block_data_view_to_ffi)
        })
    }

    /// Returns a stable DAG public block view by block hash.
    pub fn consensus_query_dag_block_by_hash(
        &self,
        hash: &[u8; 32],
    ) -> Result<rustaxa_ffi::DagBlockPublicView> {
        crate::ffi::dispatch_client!(self, QueryBackend, api, {
            api.dag_block_by_hash(*hash).map(dag_block_view_to_ffi)
        })
    }

    /// Returns stable DAG public block views for a contiguous level window.
    pub fn consensus_query_dag_blocks_by_level(
        &self,
        level: u64,
        number_of_levels: u32,
    ) -> Result<Vec<rustaxa_ffi::DagBlockPublicView>> {
        crate::ffi::dispatch_client!(self, QueryBackend, api, {
            Ok(api
                .dag_blocks_by_level(level, number_of_levels)?
                .into_iter()
                .map(dag_block_view_to_ffi)
                .collect())
        })
    }

    /// Returns stable finalized DAG block views for one PBFT period.
    pub fn consensus_query_finalized_dag_blocks_by_period(
        &self,
        period: u64,
    ) -> Result<Vec<rustaxa_ffi::DagBlockPublicView>> {
        crate::ffi::dispatch_client!(self, QueryBackend, api, {
            Ok(api
                .finalized_dag_blocks_by_period(period)?
                .into_iter()
                .map(dag_block_view_to_ffi)
                .collect())
        })
    }

    /// Returns a stable public transaction payload view by transaction hash.
    pub fn consensus_query_transaction_by_hash(
        &self,
        hash: &[u8; 32],
    ) -> Result<rustaxa_ffi::TransactionPublicView> {
        crate::ffi::dispatch_client!(self, QueryBackend, api, {
            api.transaction_by_hash(*hash).map(transaction_view_to_ffi)
        })
    }

    /// Returns the transaction at an index in the selected finalized block.
    pub fn consensus_query_transaction_by_block_and_index(
        &self,
        block: rustaxa_ffi::FinalizedBlockTarget,
        transaction_index: u64,
    ) -> Result<rustaxa_ffi::TransactionPublicView> {
        crate::ffi::dispatch_client!(self, QueryBackend, api, {
            let view = if block.by_hash {
                api.transaction_by_block_hash_and_index(block.hash, transaction_index)?
            } else {
                api.transaction_by_block_number_and_index(block.number, transaction_index)?
            };
            Ok(transaction_view_to_ffi(view))
        })
    }

    /// Returns the transaction count in the selected finalized block.
    pub fn consensus_query_transaction_count_by_block(
        &self,
        block: rustaxa_ffi::FinalizedBlockTarget,
    ) -> Result<u64> {
        crate::ffi::dispatch_client!(self, QueryBackend, api, {
            if block.by_hash {
                api.transaction_count_by_block_hash(block.hash)
            } else {
                api.transaction_count_by_block_number(block.number)
            }
        })
    }

    /// Returns a stable public transaction receipt payload view by transaction hash.
    pub fn consensus_query_transaction_receipt_by_hash(
        &self,
        hash: &[u8; 32],
    ) -> Result<rustaxa_ffi::TransactionReceiptPublicView> {
        crate::ffi::dispatch_client!(self, QueryBackend, api, {
            api.transaction_receipt_by_hash(*hash)
                .map(transaction_receipt_view_to_ffi)
        })
    }

    /// Returns stable public transaction receipt views for one finalized block number.
    pub fn consensus_query_transaction_receipts_by_block_number(
        &self,
        block_number: u64,
    ) -> Result<Vec<rustaxa_ffi::TransactionReceiptPublicView>> {
        crate::ffi::dispatch_client!(self, QueryBackend, api, {
            Ok(api
                .transaction_receipts_by_block_number(block_number)?
                .into_iter()
                .map(transaction_receipt_view_to_ffi)
                .collect())
        })
    }
}
