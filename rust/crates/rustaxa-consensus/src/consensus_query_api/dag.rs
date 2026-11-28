//! Reads DAG blocks and reconstructs finalized DAG views from canonical bundles.

use super::*;

impl ConsensusQueryApi {
    /// Returns a public DAG block view by block hash.
    ///
    /// The query reads canonical DAG block bytes and finalized period metadata
    /// from Rust storage. It does not expand transaction hashes into
    /// transaction objects and it does not consult a live `DagManager` or
    /// `PbftManager`. Missing DAG block bytes return `found == false`;
    /// malformed block or VDF bytes are returned as errors for public adapters
    /// to map to their existing invalid-params behavior.
    pub fn dag_block_by_hash(&self, hash: [u8; 32]) -> Result<DagBlockView> {
        let requested_hash = H256::from(hash);
        let Some(block_rlp) = self.storage.dag().by_hash_rlp_optional(requested_hash)? else {
            return Ok(DagBlockView::default());
        };
        let block = DagBlock::try_from(DagBlockRlp::new(&block_rlp))
            .context("CONSENSUS_QUERY_DAG_BLOCK_DECODE")?;
        let finalized = self.storage.dag().period_optional(requested_hash)?;
        let sender = block
            .recover_sender()
            .context("CONSENSUS_QUERY_DAG_BLOCK_SENDER")?;
        let (has_vdf, vdf_proof, vdf_sol1, vdf_sol2, vdf_difficulty) = if block.level > 0 {
            let vdf = decode_vdf_sortition_payload(&block.vdf)
                .context("CONSENSUS_QUERY_DAG_BLOCK_VDF_DECODE")?;
            (
                true,
                vdf.vrf_proof.to_vec(),
                vdf.vdf_solution_proof,
                vdf.vdf_solution_output,
                vdf.difficulty,
            )
        } else {
            (false, Vec::new(), Vec::new(), Vec::new(), 0)
        };
        let hash = keccak256(&block_rlp).into();

        Ok(DagBlockView {
            found: true,
            pivot: block.pivot.into(),
            level: block.level,
            tips: block.tips.into_iter().map(Into::into).collect(),
            transactions: block.transactions.into_iter().map(Into::into).collect(),
            trx_estimations: block.gas_estimation,
            signature: block.signature.to_vec(),
            block_rlp,
            hash,
            sender: sender.into(),
            timestamp: block.timestamp,
            finalized_period_found: finalized.is_some(),
            finalized_period: finalized.map(|(period, _)| period).unwrap_or_default(),
            finalized_position: finalized.map(|(_, position)| position).unwrap_or_default(),
            has_vdf,
            vdf_proof,
            vdf_sol1,
            vdf_sol2,
            vdf_difficulty,
        })
    }

    /// Returns public DAG block views for a contiguous level window.
    ///
    /// The query reads level indexes and DAG block bytes from Rust storage and
    /// materializes the same stable DTO as [`Self::dag_block_by_hash`]. Missing
    /// block payloads referenced by a level index are skipped, matching the
    /// legacy storage query behavior during transitional repair windows.
    pub fn dag_blocks_by_level(
        &self,
        level: u64,
        number_of_levels: u32,
    ) -> Result<Vec<DagBlockView>> {
        let hashes = self
            .storage
            .dag()
            .hashes_at_level_range(level, number_of_levels)?;
        let mut views = Vec::with_capacity(hashes.len());
        for hash in hashes {
            let view = self.dag_block_by_hash(hash.into())?;
            if view.found {
                views.push(view);
            }
        }
        Ok(views)
    }

    /// Returns finalized DAG block views embedded in one PBFT period.
    ///
    /// The query reads Rust-owned period data, reconstructs canonical DAG block
    /// bytes from the compact finalized DAG bundle, and returns public DAG
    /// views in bundle order. Missing period data returns an empty vector,
    /// matching the legacy debug/GraphQL query behavior. Malformed period data
    /// or DAG bundle bytes are returned as errors for public adapters to map to
    /// their existing invalid-params behavior.
    pub fn finalized_dag_blocks_by_period(&self, period: u64) -> Result<Vec<DagBlockView>> {
        let period_data = self.storage.period().data_raw(period)?;
        if period_data.is_empty() {
            return Ok(Vec::new());
        }
        let period_rlp = Rlp::new(&period_data);
        finalized_dag_block_views(
            period_rlp
                .at(DAG_BLOCKS_POS_IN_PERIOD_DATA)
                .context("CONSENSUS_QUERY_PERIOD_DAG_BUNDLE")?
                .as_raw(),
            period,
        )
    }
}

pub(super) fn finalized_dag_hashes(dag_bundle_rlp: &[u8]) -> Result<Vec<[u8; 32]>> {
    let bundle = Rlp::new(dag_bundle_rlp);
    if dag_bundle_is_empty(&bundle)? {
        return Ok(Vec::new());
    }
    anyhow::ensure!(
        bundle.item_count()? == 3,
        "CONSENSUS_QUERY_INVALID_FINALIZED_DAG_BUNDLE_FIELD_COUNT"
    );
    let compact_blocks = bundle
        .at(2)
        .context("CONSENSUS_QUERY_FINALIZED_DAG_COMPACT_BLOCKS")?;
    let finalized_bundle = FinalizedDagBlockBundleRlp::new(dag_bundle_rlp);
    let mut out = Vec::with_capacity(compact_blocks.item_count()?);
    for position in 0..compact_blocks.item_count()? {
        let canonical = finalized_bundle
            .canonical_block_rlp(position)
            .context("CONSENSUS_QUERY_FINALIZED_DAG_CANONICAL_BLOCK")?;
        out.push(keccak256(&canonical).into());
    }
    Ok(out)
}

fn finalized_dag_block_views(dag_bundle_rlp: &[u8], period: u64) -> Result<Vec<DagBlockView>> {
    let bundle = Rlp::new(dag_bundle_rlp);
    if dag_bundle_is_empty(&bundle)? {
        return Ok(Vec::new());
    }
    anyhow::ensure!(
        bundle.item_count()? == 3,
        "CONSENSUS_QUERY_INVALID_FINALIZED_DAG_BUNDLE_FIELD_COUNT"
    );
    let compact_blocks = bundle
        .at(2)
        .context("CONSENSUS_QUERY_FINALIZED_DAG_COMPACT_BLOCKS")?;
    let finalized_bundle = FinalizedDagBlockBundleRlp::new(dag_bundle_rlp);
    let mut out = Vec::with_capacity(compact_blocks.item_count()?);
    for position in 0..compact_blocks.item_count()? {
        let canonical = finalized_bundle
            .canonical_block_rlp(position)
            .context("CONSENSUS_QUERY_FINALIZED_DAG_CANONICAL_BLOCK")?;
        out.push(finalized_dag_block_view_from_canonical_rlp(
            &canonical,
            period,
            position as u32,
        )?);
    }
    Ok(out)
}

fn finalized_dag_block_view_from_canonical_rlp(
    block_rlp: &[u8],
    period: u64,
    position: u32,
) -> Result<DagBlockView> {
    let block = DagBlock::try_from(DagBlockRlp::new(block_rlp))
        .context("CONSENSUS_QUERY_FINALIZED_DAG_BLOCK_DECODE")?;
    let sender = block
        .recover_sender()
        .context("CONSENSUS_QUERY_FINALIZED_DAG_BLOCK_SENDER")?;
    let (has_vdf, vdf_proof, vdf_sol1, vdf_sol2, vdf_difficulty) = if block.level > 0 {
        let vdf = decode_vdf_sortition_payload(&block.vdf)
            .context("CONSENSUS_QUERY_FINALIZED_DAG_BLOCK_VDF_DECODE")?;
        (
            true,
            vdf.vrf_proof.to_vec(),
            vdf.vdf_solution_proof,
            vdf.vdf_solution_output,
            vdf.difficulty,
        )
    } else {
        (false, Vec::new(), Vec::new(), Vec::new(), 0)
    };

    Ok(DagBlockView {
        found: true,
        pivot: block.pivot.into(),
        level: block.level,
        tips: block.tips.into_iter().map(Into::into).collect(),
        transactions: block.transactions.into_iter().map(Into::into).collect(),
        trx_estimations: block.gas_estimation,
        signature: block.signature.to_vec(),
        block_rlp: block_rlp.to_vec(),
        hash: keccak256(block_rlp).into(),
        sender: sender.into(),
        timestamp: block.timestamp,
        finalized_period_found: true,
        finalized_period: period,
        finalized_position: position,
        has_vdf,
        vdf_proof,
        vdf_sol1,
        vdf_sol2,
        vdf_difficulty,
    })
}

fn dag_bundle_is_empty(bundle: &Rlp<'_>) -> Result<bool> {
    if bundle.is_list() {
        return Ok(false);
    }
    Ok(bundle.data()?.is_empty())
}
