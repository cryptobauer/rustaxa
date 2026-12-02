use super::*;

pub(super) fn validate_zero_effect_reward_request(
    request: &FinalChainEvmRewardsRequest,
) -> Result<()> {
    ensure!(
        request.transaction_fees.is_empty() && request.transaction_gas_used.is_empty(),
        "nonempty transaction rewards"
    );
    ensure!(
        request.period.as_u64() == 1
            && request.block_gas_used.is_zero()
            && request.finalized_dag_block_count == 0
            && request.distribution_stats.len() == 1,
        "nonzero fixture reward work: {:?}",
        request.distribution_stats
    );
    let distributions =
        crate::rewards_stats::decode_rewards_block_distributions(&request.distribution_stats)?;
    let distribution = distributions
        .first()
        .context("missing fixture distribution")?;
    ensure!(
        distributions.len() == 1
            && distribution.period == request.period.as_u64()
            && distribution.block_author.0 == request.block_author
            && distribution.blocks_per_year == 0
            && distribution.validators_stats.is_empty()
            && distribution.total_dag_blocks_count == 0
            && distribution.total_votes_weight == 0
            && distribution.max_votes_weight == 0,
        "nonzero fixture distribution: {:?}",
        distributions
    );
    Ok(())
}

pub(super) fn commit_empty_period(
    chain: &FinalChain,
    owner: ConcreteStateLifecycle,
    path: &Path,
    pbft_block_rlp: Vec<u8>,
) -> Result<ConcreteStateLifecycle> {
    let prior = owner.observation()?;
    ensure!(
        prior.committed.period.is_genesis()
            && prior.generation == 0
            && prior.pending_marker_rlp.is_empty()
            && chain.last_block_number_typed()?.is_genesis()
            && chain.rewards_config.magnolia_period.as_u64() == 7
            && chain.rewards_config.yield_percentage == 0,
        "fixture requires fresh genesis and zero-yield pre-Magnolia period one"
    );
    let chain_id = chain.concrete_chain_identity()?;
    let leaf = EmptyLeaf {
        path: path.to_owned(),
        chain_id,
        owner: RefCell::new(Some(owner)),
        staged: RefCell::new(None),
    };
    initialize_and_recover_final_chain_application_state_at_joint_startup(chain, &leaf)?;
    let request = FinalChainExecutionRequest {
        pbft_block_rlp,
        transactions: Vec::<FinalizationTransaction>::new(),
        finalized_dag_blocks: Vec::<FinalizationDagBlock>::new(),
        blocks_per_year: 0,
        cert_votes: Vec::new(),
        block_gas_limit: 1_000_000.into(),
        mode: FINAL_CHAIN_EXECUTION_MODE_EXTERNAL_EVM_ALLOWED,
    };
    let publication = execute_final_chain_application_task(
        chain,
        request,
        Default::default(),
        false,
        [0; 20],
        &leaf,
    )?;
    ensure!(
        publication.period.as_u64() == 1 && publication.error_code.is_empty(),
        "period one publication failed"
    );
    ensure!(leaf.staged.borrow().is_none(), "staged fixture remains");
    let result = leaf
        .owner
        .into_inner()
        .ok_or_else(|| anyhow::anyhow!("owner unavailable"))?;
    let observed = result.observation()?;
    let descriptor = chain.committed_state_descriptor()?;
    ensure!(
        observed.identity.chain_id == chain_id && observed.committed.period.as_u64() == 1,
        "period one identity mismatch"
    );
    ensure!(
        observed.committed.period == descriptor.period
            && observed.committed.state_root == descriptor.state_root,
        "published descriptor mismatch"
    );
    ensure!(
        observed.pending_marker_rlp.is_empty(),
        "pending marker remains"
    );
    let provenance = decode_concrete_state_provenance(&observed.provenance_rlp)?;
    ensure!(
        provenance.identity == observed.identity
            && provenance.committed_state.period == observed.committed.period.as_u64()
            && provenance.committed_state.root == observed.committed.state_root,
        "committed provenance mismatch"
    );
    Ok(result)
}

#[test]
fn zero_effect_reward_request_rejects_nonzero_or_mismatched_actual_rows() -> Result<()> {
    let data = vec![
        0xda, 0x94, 0x1a, 0x64, 0x2f, 0x0e, 0x3c, 0x3a, 0xf5, 0x45, 0xe7, 0xac, 0xbd, 0x38, 0xb0,
        0x72, 0x51, 0xb3, 0x99, 0x09, 0x14, 0xf1, 0x80, 0xc0, 0x80, 0x80, 0x80,
    ];
    let row = crate::rewards_stats::RewardsStatsPeriodRlp { period: 1, data };
    let decoded =
        crate::rewards_stats::decode_rewards_block_distributions(std::slice::from_ref(&row))?;
    let request = FinalChainEvmRewardsRequest {
        period: 1.into(),
        block_author: decoded[0].block_author.0,
        distribution_stats: vec![row],
        ..Default::default()
    };
    validate_zero_effect_reward_request(&request)?;
    let mut wrong = request.clone();
    wrong.period = 2.into();
    assert!(validate_zero_effect_reward_request(&wrong).is_err());
    let mut wrong = request.clone();
    wrong.distribution_stats[0].period = 2;
    assert!(validate_zero_effect_reward_request(&wrong).is_err());
    let mut wrong = request.clone();
    wrong.block_author = [0; 20];
    assert!(validate_zero_effect_reward_request(&wrong).is_err());
    let mut wrong = request.clone();
    wrong.block_gas_used = 1.into();
    assert!(validate_zero_effect_reward_request(&wrong).is_err());
    let mut wrong = request.clone();
    wrong.finalized_dag_block_count = 1;
    assert!(validate_zero_effect_reward_request(&wrong).is_err());
    let mut wrong = request.clone();
    wrong.transaction_gas_used.push(0.into());
    assert!(validate_zero_effect_reward_request(&wrong).is_err());
    let mut wrong = request.clone();
    wrong.transaction_fees.push(Vec::new());
    assert!(validate_zero_effect_reward_request(&wrong).is_err());
    let mut wrong = request.clone();
    wrong.distribution_stats.clear();
    assert!(validate_zero_effect_reward_request(&wrong).is_err());
    let mut wrong = request.clone();
    wrong
        .distribution_stats
        .push(wrong.distribution_stats[0].clone());
    assert!(validate_zero_effect_reward_request(&wrong).is_err());
    let mut wrong = request.clone();
    wrong.distribution_stats[0].data = vec![0xc0];
    assert!(validate_zero_effect_reward_request(&wrong).is_err());
    for field in [1, 3, 4, 5] {
        let source = rlp::Rlp::new(&request.distribution_stats[0].data);
        let mut changed = rlp::RlpStream::new_list(6);
        for index in 0..6 {
            if index == field {
                changed.append(&1_u64);
            } else {
                changed.append_raw(source.at(index)?.as_raw(), 1);
            }
        }
        let mut wrong = request.clone();
        wrong.distribution_stats[0].data = changed.out().to_vec();
        assert!(validate_zero_effect_reward_request(&wrong).is_err());
    }
    let source = rlp::Rlp::new(&request.distribution_stats[0].data);
    let mut changed = rlp::RlpStream::new_list(6);
    for index in 0..6 {
        if index == 2 {
            changed
                .begin_list(1)
                .begin_list(2)
                .append(&H160::zero())
                .begin_list(3)
                .append(&0_u32)
                .append(&0_u64)
                .append(&U256::zero());
        } else {
            changed.append_raw(source.at(index)?.as_raw(), 1);
        }
    }
    let mut wrong = request;
    wrong.distribution_stats[0].data = changed.out().to_vec();
    assert!(validate_zero_effect_reward_request(&wrong).is_err());
    Ok(())
}
