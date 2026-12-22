//! Provides signed PBFT proposals, period data, and candidate DAG fixtures.

use super::*;
use k256::ecdsa::signature::hazmat::PrehashSigner;

pub(super) fn pbft_block_rlp(period: u64, timestamp: u64) -> (Vec<u8>, PbftBlockLink) {
    let mut stream = rlp::RlpStream::new_list(8);
    stream.append(&H256::from_low_u64_be(period));
    stream.append(&H256::from_low_u64_be(period + 1));
    stream.append(&H256::from_low_u64_be(period + 2));
    stream.append(&H256::from_low_u64_be(period + 3));
    stream.append(&period);
    stream.append(&timestamp);
    stream.append(&H256::from_low_u64_be(period + 4));
    stream.append(&vec![0u8; 65]);
    let rlp = stream.out().to_vec();
    let link =
        PbftBlockLink::try_from(SignedPbftBlockRlp::new(&rlp)).expect("decode should succeed");
    (rlp, link)
}

pub(super) fn pbft_block_rlp_with_pivot(
    previous: H256,
    pivot: H256,
    period: u64,
) -> (Vec<u8>, PbftBlockLink) {
    let mut stream = RlpStream::new_list(8);
    stream.append(&previous);
    stream.append(&pivot);
    stream.append(&H256::zero());
    stream.append(&H256::zero());
    stream.append(&period);
    stream.append(&0_u64);
    stream.append(&H256::zero());
    stream.append(&vec![0_u8; 65]);
    let rlp = stream.out().to_vec();
    let link =
        PbftBlockLink::try_from(SignedPbftBlockRlp::new(&rlp)).expect("PBFT block should decode");
    (rlp, link)
}

pub(super) fn proposed_admission_block_rlp(
    period: u64,
    pivot_hash: H256,
    order_hash: H256,
) -> (Vec<u8>, PbftBlockLink) {
    proposed_admission_block_rlp_with_shape(period, pivot_hash, order_hash, false, true)
}

pub(super) fn proposed_admission_block_rlp_with_shape(
    period: u64,
    pivot_hash: H256,
    order_hash: H256,
    invalid_timestamp: bool,
    valid_signature: bool,
) -> (Vec<u8>, PbftBlockLink) {
    let append_unsigned_fields = |stream: &mut RlpStream| {
        stream.append(&H256::zero());
        stream.append(&pivot_hash);
        stream.append(&order_hash);
        stream.append(&H256::zero());
        stream.append(&period);
        if invalid_timestamp {
            stream.append(&H256::repeat_byte(0x55));
        } else {
            stream.append(&0_u64);
        }
        stream.begin_list(0);
    };
    let mut unsigned = RlpStream::new_list(7);
    append_unsigned_fields(&mut unsigned);
    let signature = if valid_signature {
        let signing_key = SigningKey::from_slice(&[0x63; 32]).unwrap();
        let mut digest = [0_u8; 32];
        let mut hasher = Keccak::v256();
        hasher.update(&unsigned.out());
        hasher.finalize(&mut digest);
        let (signature, recovery_id) = signing_key.sign_prehash(&digest).unwrap();
        let mut bytes = signature.to_bytes().to_vec();
        bytes.push(recovery_id.to_byte());
        bytes
    } else {
        vec![0_u8; 65]
    };
    let mut stream = RlpStream::new_list(8);
    append_unsigned_fields(&mut stream);
    stream.append(&signature);
    let rlp = stream.out().to_vec();
    let link = PbftBlockLink::try_from(SignedPbftBlockRlp::new(&rlp))
        .expect("proposed PBFT block should decode");
    (rlp, link)
}

pub(super) fn period_data_with_pbft_block(block_rlp: &[u8]) -> Vec<u8> {
    let mut period_data = RlpStream::new_list(4);
    period_data.append_raw(block_rlp, 1);
    period_data.begin_list(0);
    period_data.begin_list(0);
    period_data.begin_list(0);
    period_data.out().to_vec()
}

pub(super) fn candidate_dag_block_rlp(pivot: H256, gas_estimation: u64) -> Vec<u8> {
    candidate_dag_block_rlp_at_level(pivot, 1, gas_estimation)
}

pub(super) fn candidate_dag_block_rlp_at_level(
    pivot: H256,
    level: u64,
    gas_estimation: u64,
) -> Vec<u8> {
    proposal_block_with_hashes(pivot, level, gas_estimation, &[])
}

pub(super) fn proposal_block_with_hashes(
    pivot: H256,
    level: u64,
    gas_estimation: u64,
    transactions: &[H256],
) -> Vec<u8> {
    let mut vdf = RlpStream::new_list(4);
    vdf.append(&vec![0x11_u8; 80]);
    vdf.append(&vec![0x22_u8]);
    vdf.append(&vec![0x33_u8]);
    vdf.append(&1_u16);
    let mut block = RlpStream::new_list(8);
    block.append(&pivot);
    block.append(&level);
    block.append(&0_u64);
    block.append(&vdf.out().to_vec());
    block.begin_list(0);
    block.append_list::<H256, _>(transactions);
    block.append(&&[0_u8; 65][..]);
    block.append(&gas_estimation);
    block.out().to_vec()
}

pub(super) fn finalized_prefix_candidate(
    dag: &DagTransactionService,
    storage: &Storage,
    genesis: H256,
) -> Result<([H256; 3], [H256; 3], Vec<u8>)> {
    dag.lock_dag()?.state.advance_empty_period(1)?;
    let prior_period =
        include_bytes!("../../../../tests/fixtures/finalization_order/cpp-period.rlp");
    let prior_transaction = Rlp::new(prior_period).at(3)?.at(0)?.as_raw().to_vec();
    let members = [
        rustaxa_types::keccak256(&prior_transaction),
        H256::repeat_byte(0xb1),
        H256::repeat_byte(0xc1),
    ];
    let decoded = rustaxa_types::LegacyTransactionEnvelope::decode(&prior_transaction)?;
    anyhow::ensure!(
        decoded.signature_valid && decoded.hash == members[0],
        "prior-period fixture transaction is not signed"
    );
    storage.period().write(1, prior_period)?;
    let mut pivot = genesis;
    let mut blocks = [H256::zero(); 3];
    for (index, transaction) in members.iter().enumerate() {
        let level = index as u64 + 1;
        let bytes = proposal_block_with_hashes(pivot, level, 1, &[*transaction]);
        let block = dag_manager_block_from_rlp(&bytes)?;
        pivot = block.hash;
        dag.lock_dag()?.state.add_block(block)?;
        save_dag_block_to_storage(storage, pivot, level, 0, &bytes)?;
        blocks[index] = pivot;
    }
    Ok((members, blocks, prior_transaction))
}

pub(super) fn selected_finalized_prefix_anchor(
    dag: &DagTransactionService,
    storage: Arc<Storage>,
    genesis: H256,
    blocks: [H256; 3],
) -> Result<H256> {
    let service = PbftService::restore(storage, config(1))?;
    service.complete_bootstrap();
    service.begin_proposal_session(native_proposal_fact(
        2,
        genesis,
        vec![genesis, blocks[0], blocks[1], blocks[2]],
        100,
    ));
    let proposal = service
        .proposal_with_hash_limit(dag, 2, || false)?
        .expect("proposal");
    assert_eq!(proposal.action, PbftManagerProposalAction::BuildProposal);
    Ok(proposal.anchor_hash)
}

pub(super) fn nonfinalized_references(
    storage: &Storage,
    members: &[H256],
    limit: usize,
) -> Result<usize> {
    members[..limit].iter().try_fold(0, |count, hash| {
        Ok(count + usize::from(!storage.transaction().finalized(*hash)?))
    })
}

pub(super) fn assert_finalized_prefix_selection(
    dag: &DagTransactionService,
    storage: Arc<Storage>,
    genesis: H256,
    members: [H256; 3],
    blocks: [H256; 3],
) -> Result<()> {
    let order = dag
        .prepare_pbft_proposal_blocks(2, blocks[2], 2, 2)?
        .expect("candidate order");
    assert_eq!((order.hash_prefix, order.extended_prefix), (2, 2));
    assert_eq!(order.blocks.len(), blocks.len());
    assert_eq!(
        order
            .blocks
            .iter()
            .map(|block| block.hash)
            .collect::<Vec<_>>(),
        blocks
    );
    assert_eq!(
        nonfinalized_references(&storage, &members, order.hash_prefix)?,
        1
    );
    assert_eq!(
        nonfinalized_references(&storage, &members, order.blocks.len())?,
        2
    );
    assert_eq!(
        selected_finalized_prefix_anchor(dag, storage, genesis, blocks)?,
        blocks[1]
    );
    Ok(())
}

pub(super) fn native_proposal_fact(
    period: u64,
    genesis: H256,
    ghost_path: Vec<H256>,
    pbft_gas_limit: u64,
) -> PbftManagerProposalInitialFact {
    PbftManagerProposalInitialFact {
        period,
        round: 1,
        previous_pbft_block_hash: H256::repeat_byte(0x81),
        last_period_dag_anchor_hash: genesis,
        dag_genesis_hash: genesis,
        dag_blocks_size: 10,
        ghost_path_move_back: 0,
        pbft_gas_limit,
        extra_data_required: false,
        extra_data_available: true,
        final_chain_hash_valid: true,
        final_chain_hash: H256::repeat_byte(0x82),
        wallets: vec![crate::pbft::manager::PbftManagerProposalWalletFact {
            wallet_index: 7,
            dpos_eligible: true,
            sortition_valid: true,
        }],
        ghost_path,
        has_non_finalized_fallback: false,
        non_finalized_fallback_hash: H256::zero(),
    }
}

pub(super) fn dynamic_lambda_fact(finalized_period: u64) -> PbftDynamicLambdaFact {
    PbftDynamicLambdaFact {
        dynamic_lambda_active: true,
        finalized_period,
        finalized_round: 1,
        pre_adjust_rounds_count_dynamic_lambda: 9,
        pre_adjust_dynamic_lambda: 1_500,
        config: crate::pbft::finalization::PbftDynamicLambdaConfig {
            cacti_block_num: 10,
            lambda_min: 500,
            lambda_max: 1_500,
            lambda_default: 2_000,
            lambda_change_interval: 10,
            lambda_change: 10,
            consensus_delay: 400,
            dpos_blocks_per_year: 500,
        },
    }
}

pub(super) fn dag_service(storage: Arc<Storage>) -> DagTransactionService {
    dag_service_with_genesis(storage, H256::repeat_byte(1))
}

pub(super) fn dag_service_with_genesis(
    storage: Arc<Storage>,
    genesis_hash: H256,
) -> DagTransactionService {
    DagTransactionService::restore(
        storage,
        DagTransactionServiceConfig {
            transaction: TransactionServiceConfig {
                queue_max_size: 16,
                gas_pricer_config: GasPricerConfig {
                    percentile: 50,
                    minimum_price: U256::one(),
                    history_blocks: 0,
                    is_light_node: false,
                    blocks_gas_pricer: false,
                },
                proposal_dag_gas_limit: 1_000_000,
            },
            dag: DagServiceConfig {
                genesis_hash,
                dag_expiry_limit: 32,
                max_levels_per_period: 100,
            },
            sortition: SortitionConfig {
                params: SortitionParams {
                    vrf: VrfParams {
                        threshold_upper: 0x100,
                    },
                    vdf: VdfParams {
                        difficulty_min: 1,
                        difficulty_max: 10,
                        difficulty_stale: 5,
                        lambda_bound: 100,
                    },
                },
                changes_count_for_average: 8,
                dag_efficiency_targets: (5_000, 10_000),
                changing_interval: 10,
                computation_interval: 5,
            },
        },
    )
    .expect("DAG transaction service restores")
}

pub(super) fn composed_block_validation_fact(
    period: u64,
    pivot_hash: H256,
) -> crate::pbft::manager::PbftManagerBlockValidationFact {
    use crate::pbft::manager::PbftManagerBlockValidationFactStatus as FactStatus;

    crate::pbft::manager::PbftManagerBlockValidationFact {
        block_hash: H256::repeat_byte(0x31),
        period,
        pivot_hash,
        pivot_is_null: false,
        dag_order_required: true,
        extra_data_required: false,
        extra_data_present: false,
        extra_data_pillar_hash_present: false,
        pillar_block_required: false,
        pbft_chain_status: FactStatus::NotChecked,
        final_chain_hash_status: FactStatus::NotChecked,
        reward_votes_status: FactStatus::NotChecked,
        pillar_block_status: FactStatus::NotRequired,
        dag_order_status: FactStatus::NotChecked,
        dag_weight_status: FactStatus::Valid,
    }
}

pub(super) fn composed_block_validation_candidate(
    fact: crate::pbft::manager::PbftManagerBlockValidationFact,
    previous_pbft_block_hash: H256,
    candidate_final_chain_hash: H256,
    expected_order_hash: H256,
    pbft_gas_limit: u64,
    reward_vote_hashes: Vec<H256>,
    pillar_block_hash: Option<H256>,
) -> PbftBlockValidationCandidate {
    PbftBlockValidationCandidate {
        fact,
        previous_pbft_block_hash,
        candidate_final_chain_hash,
        expected_order_hash,
        pbft_gas_limit,
        reward_vote_hashes,
        pillar_block_hash,
    }
}
