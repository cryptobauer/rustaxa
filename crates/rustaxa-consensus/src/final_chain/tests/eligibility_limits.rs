use super::*;

#[test]
fn genesis_dpos_vote_count_rejects_u64_overflow() {
    let path = temp_db_path("genesis-dpos-overflow");
    let storage = Arc::new(Storage::new(Config::new(path.clone())).unwrap());

    let err = match FinalChain::new(
        storage.clone(),
        0.into(),
        0,
        vec![],
        vec![genesis_validator(
            [0x40; 20],
            U256::from(u64::MAX) + U256::one(),
        )],
        GenesisDposConfig {
            eligibility_balance_threshold: DposTokenAmount::zero(),
            vote_eligibility_balance_step: DposTokenAmount::from(U256::one()),
            validator_maximum_stake: DposTokenAmount::from(U256::MAX),
            minimum_deposit: DposTokenAmount::zero(),
            commission_change_delta: 0,
            commission_change_frequency: 0,
            delegation_delay: 0,
            dag_vdf_sortition_total_vote_count_until_period: 0.into(),
        },
    ) {
        Ok(_) => panic!("expected genesis DPoS vote count overflow"),
        Err(err) => err,
    };

    assert!(err.to_string().contains("does not fit into u64"));

    drop(storage);
    let _ = std::fs::remove_dir_all(path);
}

#[test]
fn genesis_dpos_vote_count_rejects_stake_above_validator_maximum() {
    let path = temp_db_path("genesis-dpos-max-stake");
    let storage = Arc::new(Storage::new(Config::new(path.clone())).unwrap());

    let err = match FinalChain::new(
        storage.clone(),
        0.into(),
        0,
        vec![],
        vec![genesis_validator([0x50; 20], U256::from(10_001u64))],
        GenesisDposConfig {
            eligibility_balance_threshold: DposTokenAmount::zero(),
            vote_eligibility_balance_step: DposTokenAmount::from(U256::one()),
            validator_maximum_stake: DposTokenAmount::from(U256::from(10_000u64)),
            minimum_deposit: DposTokenAmount::zero(),
            commission_change_delta: 0,
            commission_change_frequency: 0,
            delegation_delay: 0,
            dag_vdf_sortition_total_vote_count_until_period: 0.into(),
        },
    ) {
        Ok(_) => panic!("expected genesis DPoS maximum stake rejection"),
        Err(err) => err,
    };

    assert!(err.to_string().contains("exceeds maximum stake"));

    drop(storage);
    let _ = std::fs::remove_dir_all(path);
}

#[test]
fn genesis_dpos_vdf_sortition_rejects_zero_vote_step_with_nonzero_maximum() {
    let path = temp_db_path("genesis-dpos-vdf-zero-step");
    let storage = Arc::new(Storage::new(Config::new(path.clone())).unwrap());

    let err = match FinalChain::new(
        storage.clone(),
        0.into(),
        0,
        vec![],
        vec![],
        GenesisDposConfig {
            eligibility_balance_threshold: DposTokenAmount::zero(),
            vote_eligibility_balance_step: DposTokenAmount::from(U256::zero()),
            validator_maximum_stake: DposTokenAmount::from(U256::from(10_000u64)),
            minimum_deposit: DposTokenAmount::zero(),
            commission_change_delta: 0,
            commission_change_frequency: 0,
            delegation_delay: 0,
            dag_vdf_sortition_total_vote_count_until_period: 0.into(),
        },
    ) {
        Ok(_) => panic!("expected zero DPoS vote step rejection"),
        Err(err) => err,
    };

    assert!(err.to_string().contains("vote step cannot be zero"));

    drop(storage);
    let _ = std::fs::remove_dir_all(path);
}
