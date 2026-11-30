//! Converts PBFT, pillar, DAG, and transaction history to public CXX carriers.

use crate::ffi::{rustaxa_ffi, BridgeConsensusQueryApi};
use anyhow::Result;
use rustaxa_public_api::rpc::taraxa::{pbft_schedule_block_json, pillar_block_json};

fn hashes_to_ffi(hashes: Vec<[u8; 32]>) -> Vec<rustaxa_ffi::DagHash> {
    hashes
        .into_iter()
        .map(|hash| rustaxa_ffi::DagHash { hash })
        .collect()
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
    /// Formats the stored PBFT period for Taraxa RPC and WebSocket subscribers.
    /// Missing periods return JSON null. Storage and block decoding errors propagate.
    pub fn consensus_query_pbft_schedule_block_json(&self, period: u64) -> Result<String> {
        let view = crate::ffi::dispatch_client!(self, QueryBackend, api, {
            api.pbft_schedule_block_by_period(period)
        })?;
        Ok(pbft_schedule_block_json(view).to_string())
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

    /// Returns Debug RPC certificate votes in stored order. Missing votes yield an
    /// empty object. Malformed votes and failed historical DPoS reads propagate.
    pub fn consensus_query_previous_cert_votes_json(&self, period: u64) -> Result<String> {
        crate::ffi::dispatch_client!(self, QueryBackend, api, {
            let bundle = api.pbft_previous_block_cert_votes_by_period(period)?;
            if !bundle.found {
                return Ok("{}".into());
            }
            let total = api.final_chain_dpos_eligible_total_vote_count(
                bundle.certified_period.wrapping_sub(1),
            )?;
            Ok(
                rustaxa_public_api::rpc::diagnostics::previous_cert_votes_json(bundle, total)?
                    .to_string(),
            )
        })
    }

    /// Returns the Taraxa RPC object for a finalized pillar period, or JSON null
    /// when the block or vote bundle is absent. If requested, signatures follow
    /// the stored order, including an empty list. Read errors propagate to RPC.
    pub fn consensus_query_pillar_block_json(
        &self,
        period: u64,
        include_signatures: bool,
    ) -> Result<String> {
        let data = crate::ffi::dispatch_client!(self, QueryBackend, api, {
            api.pillar_block_data_by_period(period)
        })?;
        Ok(match data {
            Some(data) => pillar_block_json(data, include_signatures).to_string(),
            None => "null".into(),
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

#[test]
fn pillar_rpc_matches_cpp_with_and_without_signatures() {
    use serde_json::Value;

    let fixture: Value =
        serde_json::from_str(include_str!("../../tests/fixtures/pillar-block-data.json")).unwrap();
    let bytes: Vec<u8> = serde_json::from_value(fixture["rlp"].clone()).unwrap();
    let data = rustaxa_types::PillarBlockData::decode_rlp(&bytes).unwrap();
    let mut expected = fixture["with_signatures"].clone();
    for include_signatures in [true, false] {
        if !include_signatures {
            expected.as_object_mut().unwrap().remove("signatures");
        }
        let response = pillar_block_json(data.clone(), include_signatures);
        assert_eq!(response, expected);
    }
}

#[cfg(test)]
#[test]
fn previous_certificate_votes_match_cpp_for_original_signatures_and_order() {
    let reference: serde_json::Value = serde_json::from_str(include_str!(
        "../../tests/fixtures/previous-cert-votes.json"
    ))
    .unwrap();
    let raw: Vec<Vec<u8>> = serde_json::from_value(reference["votes"].clone()).unwrap();
    let bundle = rustaxa_consensus::PbftPeriodCertVotesView {
        found: true,
        block_hash: ethereum_types::H256::from_low_u64_be(42).0,
        round: 2,
        votes: raw
            .into_iter()
            .map(|vote_rlp| rustaxa_consensus::PbftCertVoteRlp { vote_rlp })
            .collect(),
        ..Default::default()
    };
    let actual =
        rustaxa_public_api::rpc::diagnostics::previous_cert_votes_json(bundle, u64::MAX).unwrap();
    assert_eq!(actual, reference["expected"]);
}

#[cfg(test)]
#[test]
fn stored_pbft_schedules_match_cpp_responses() {
    use rustaxa_storage::{Config, Storage};
    use serde_json::Value;
    use std::sync::Arc;

    let cases: Vec<Value> =
        serde_json::from_str(include_str!("../../tests/fixtures/pbft-schedules.json")).unwrap();
    let dir = tempfile::tempdir().unwrap();
    let db = Arc::new(Storage::new(Config::new(dir.path().into())).unwrap());
    let query = rustaxa_consensus::ConsensusQueryApi::new(db.clone());
    for (index, case) in cases.iter().enumerate() {
        let period = 60 + index as u64;
        let bytes: Vec<u8> = serde_json::from_value(case["period_rlp"].clone()).unwrap();
        db.period().write(period, &bytes).unwrap();
        let view = query.pbft_schedule_block_by_period(period).unwrap();
        assert_eq!(pbft_schedule_block_json(view), case["response"]);
    }
    assert_eq!(
        pbft_schedule_block_json(query.pbft_schedule_block_by_period(63).unwrap()).to_string(),
        "null"
    );
}
