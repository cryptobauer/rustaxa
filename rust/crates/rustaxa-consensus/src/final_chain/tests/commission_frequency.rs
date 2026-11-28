use super::*;

#[test]
fn apply_dpos_commission_update_frequency_uses_elapsed_blocks_at_max_height() {
    let path = temp_db_path("finalize-dpos-commission-max-height-frequency");
    let storage = Arc::new(Storage::new(Config::new(path.clone())).unwrap());
    let owner = [0xC1; 20];
    let validator = [0xC2; 20];
    let final_chain = FinalChain::new(
        storage.clone(),
        100_000.into(),
        0,
        vec![genesis_account(owner, U256::from(1_000_000u64))],
        vec![genesis_validator_with_metadata(
            validator,
            U256::from(10_000u64),
            owner,
            1_000,
            "validator",
            "endpoint",
        )],
        GenesisDposConfig {
            eligibility_balance_threshold: DposTokenAmount::from(U256::from(1_000u64)),
            vote_eligibility_balance_step: DposTokenAmount::from(U256::from(1_000u64)),
            validator_maximum_stake: DposTokenAmount::from(U256::from(30_000u64)),
            minimum_deposit: DposTokenAmount::zero(),
            commission_change_delta: 0,
            commission_change_frequency: 4,
            delegation_delay: 0,
            dag_vdf_sortition_total_vote_count_until_period: 0.into(),
        },
    )
    .unwrap();

    let mut snapshot = final_chain.dpos_snapshot(0.into()).unwrap();
    snapshot
        .validator_metadata
        .get_mut(&validator)
        .unwrap()
        .last_commission_change = u64::MAX - 1;

    let too_early = final_chain
        .apply_dpos_commission_update(&mut snapshot, owner, validator, 1_100u16, u64::MAX.into())
        .unwrap();
    assert_eq!(too_early.status_code, 0);
    assert_eq!(
        snapshot
            .validator_metadata
            .get(&validator)
            .unwrap()
            .commission,
        1_000
    );

    drop(final_chain);
    drop(storage);
    let _ = std::fs::remove_dir_all(path);
}
