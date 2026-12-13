//! Compare local period construction and the sync input check with the C++ period.

use super::*;
use crate::pbft::execution_inputs::PbftInputCapture;
use crate::pbft::execution_validation::*;
use rustaxa_types::codec::rlp::dag::FinalizedDagBlockBundleRlp;
use rustaxa_types::pbft::PbftBlockMetadata;

#[test]
fn publish_and_sync_cpp_finalization_order() -> Result<()> {
    let reference = include_bytes!("../../../../tests/fixtures/finalization_order/cpp-period.rlp");
    let period = Rlp::new(reference);
    let block = period.at(0)?.as_raw();
    let metadata = PbftBlockMetadata::try_from(SignedPbftBlockRlp::new(block))?;
    let link = PbftBlockLink::try_from(SignedPbftBlockRlp::new(block))?;
    let bundle = FinalizedDagBlockBundleRlp::new(period.at(2)?.as_raw());
    let first = bundle.canonical_block_rlp(0)?;
    let genesis: H256 = Rlp::new(&first).val_at(0)?;
    let dir = tempfile::tempdir()?;
    let storage = Arc::new(Storage::new(Config::new(dir.path().into()))?);
    let service = PbftService::restore(storage.clone(), config(1))?;
    let dag = block_support::dag_service_with_genesis(storage.clone(), genesis);
    final_chain_with_pillar_voters(storage.clone(), &[]);
    let head = serde_json::json!({
        "head_hash": H256::zero(),
        "last_pbft_block_hash": link.prev_block_hash,
        "size": 0,
        "non_empty_size": 0
    });
    storage
        .pbft()
        .write_head(H256::zero(), &serde_json::to_vec(&head)?)?;
    let limits = PbftExecutionInputLimits {
        maximum_bytes: 16384,
        maximum_transactions: 3,
        maximum_dag_blocks: 2,
    };
    let capture = |bytes: &[u8]| -> Result<_> {
        let PbftInputCapture::Ready(input) =
            dag.snapshot_synced_pbft_execution_inputs(block, bytes, limits)?
        else {
            anyhow::bail!("missing reference period inputs")
        };
        Ok(input)
    };
    let input = capture(reference)?;
    let context = PbftExecutionContext::new(PbftExecutionContextFacts {
        schedule: PbftExecutionSchedule::new(841, [1; 32], [2; 32], None),
        period: 1.into(),
        previous_pbft_hash: link.prev_block_hash.0,
        prior: input.prior(),
        delayed: input.prior(),
        native_prior_digest: [0; 32],
        concrete_provenance_digest: [0; 32],
        concrete_generation: 0,
        owner_generation: 0,
        state_api_epoch: 1,
        instruction_phase: PbftInstructionPhase::Ficus,
        cornus: true,
        author: metadata.author.0,
        timestamp: metadata.timestamp,
        gas_limit: 1_000_000,
        system_policy_digest: [0; 32],
    })?;
    let snapshot = input.clone().into_snapshot(&context, vec![], limits)?;
    let checked = PbftExecutionRequest::new(Arc::new(snapshot.clone()), context.clone())?;
    let recheck = |bytes: &[u8], rewards: Vec<Vec<u8>>| {
        crate::VerifiedCertificateEvidence::check_recapture_for_test(
            checked.clone(),
            input.clone(),
            capture(bytes)?,
            rewards,
        )
    };
    assert!(recheck(reference, vec![])?);
    assert!(recheck(reference, vec![vec![0xff]]).is_err());
    let transactions = period.at(3)?;
    assert!(
        snapshot
            .transactions()
            .iter()
            .map(|tx| tx.rlp.as_slice())
            .eq(transactions.iter().map(|tx| tx.as_raw()))
    );
    let mut wrong = RlpStream::new_list(4);
    for i in 0..3 {
        wrong.append_raw(period.at(i)?.as_raw(), 1);
    }
    wrong.begin_list(3);
    for i in [2, 0, 1] {
        wrong.append_raw(transactions.at(i)?.as_raw(), 1);
    }
    let wrong = wrong.out();
    let error = recheck(&wrong, vec![]).unwrap_err();
    assert!(
        error
            .to_string()
            .contains("transaction order differs from finalized DAG order")
    );
    assert!(matches!(
        capture(&wrong)?.into_snapshot(&context, vec![], limits),
        Err(PbftExecutionInputError::InvalidStructure(reason)) if reason == "transaction order differs from finalized DAG order"
    ));

    for block in snapshot.dag_blocks() {
        let facts = dag_manager_block_from_rlp(&block.block_rlp)?;
        let level = facts.level;
        dag.lock_dag()?.state.add_block(facts)?;
        save_dag_block_to_storage(&storage, block.hash, level, 0, &block.block_rlp)?;
    }
    for tx in snapshot.transactions() {
        dag.lock_transaction()?
            .sidecar
            .insert_non_finalized(tx.hash, tx.rlp.clone())?;
    }
    for execution in [None, Some(&checked)] {
        let request =
        crate::pbft::application_finalization::build_certified_application_finalization_request(
            &service,
            &dag,
            block.to_vec(),
            vec![],
            true,
            execution,
        )?;
        assert_eq!(request.period_data_rlp, reference);
    }
    Ok(())
}
