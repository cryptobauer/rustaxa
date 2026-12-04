use super::*;

#[test]
fn logical_proof_preserves_account_absence_and_tombstone() {
    for account in [ConcreteRead::Absent, ConcreteRead::Tombstone] {
        let path = VerifiedPath {
            account: account.clone(),
            path: ConcreteStoragePath::NonMember,
        };
        assert_eq!(path.logical().unwrap(), None);
        let forged = VerifiedPath {
            account,
            path: ConcreteStoragePath::Member(vec![1]),
        };
        assert!(forged.logical().is_err());
    }
}

#[test]
fn physical_vote_rule_keeps_threshold_rounding_and_aspen_assignment() {
    let p = EligibilityPolicy {
        period: 5,
        cacti: true,
        magnolia: true,
        aspen: true,
        threshold: 100.into(),
        step: 30.into(),
        maximum: 150.into(),
    };
    assert_eq!(votes(99.into(), &p).unwrap(), 0);
    assert_eq!(votes(100.into(), &p).unwrap(), 3);
    assert_eq!(votes(120.into(), &p).unwrap(), 4);
    assert_eq!(votes(150.into(), &p).unwrap(), 5);
    assert!(votes(180.into(), &p).is_err());
}

#[test]
fn physical_vote_rule_rejects_bad_policy_and_overflow() {
    let mut p = EligibilityPolicy {
        period: 0,
        cacti: false,
        magnolia: false,
        aspen: false,
        threshold: 1.into(),
        step: 1.into(),
        maximum: U256::MAX,
    };
    assert!(votes(U256::MAX, &p).is_err());
    p.step = U256::zero();
    assert!(votes(1.into(), &p).is_err());
    p.step = 1.into();
    p.threshold = 2.into();
    p.maximum = 1.into();
    assert!(votes(2.into(), &p).is_err());
}

#[test]
fn checkpoint_nonmembership_cache_and_reopen_keep_exact_identity() -> Result<()> {
    use rustaxa_storage::{
        ConcreteCheckpointReaders, ConcreteStateLifecycle, ConcreteStateMutationBatch,
    };
    let path = crate::test_paths::new_path("frozen-eligibility");
    let lifecycle = ConcreteStateLifecycle::create_fresh_exclusive(
        &path,
        [7; 32],
        ConcreteStateMutationBatch::default(),
        vec![],
    )?;
    let identity = lifecycle.prior_reader().identity();
    let reader = Arc::new(lifecycle.open_retained_checkpoint(identity)?);
    let mut scheduler =
        super::super::reward_scheduler::FinalChainRewardSchedulerRuntime::new(0.into());
    scheduler.authorize_joint_startup(3, 0.into())?;
    scheduler.complete_recovery(3)?;
    let basis = scheduler.basis(3, 0.into(), 1.into(), [1; 32])?;
    let bad = ConcreteStateIdentity {
        period: identity.period,
        state_root: [9; 32],
    };
    assert!(
        FrozenEligibility::from_owner(Arc::clone(&reader), bad, [1; 32], (3, 1), 0, 1, basis)
            .is_err()
    );
    let view =
        FrozenEligibility::from_owner(Arc::clone(&reader), identity, [1; 32], (3, 1), 0, 1, basis)?;
    let mut unavailable =
        FrozenEligibility::from_owner(Arc::clone(&reader), identity, [1; 32], (3, 1), 0, 1, basis)?;
    unavailable.state.identity = bad;
    assert!(unavailable.state.jail_block([8; 20]).is_err());
    assert!(unavailable.state.jailed_validators().is_err());
    drop(unavailable);
    let policy = EligibilityPolicy {
        period: 0,
        cacti: true,
        magnolia: true,
        aspen: false,
        threshold: 100.into(),
        step: 10.into(),
        maximum: 1000.into(),
    };
    assert!(!view.state.eligible([8; 20], &policy)?);
    assert_eq!(view.state.jail_block([8; 20])?, None);
    assert!(view.state.jailed_validators()?.is_empty());
    let count = view.state.cache.borrow().len();
    assert!(!view.state.eligible([8; 20], &policy)?);
    assert_eq!(view.state.cache.borrow().len(), count);
    assert_eq!(view.state.total_votes(&policy)?, 0);
    assert!(view.validate_binding([2; 32], 3, 1, 0, 1).is_err());
    assert!(view.validate_binding([1; 32], 4, 1, 0, 1).is_err());
    assert!(view.validate_binding([1; 32], 3, 2, 0, 1).is_err());
    assert!(view.validate_binding([1; 32], 3, 1, 1, 1).is_err());
    assert!(view.validate_binding([1; 32], 3, 1, 0, 2).is_err());
    drop(view);
    drop(reader);
    drop(lifecycle);
    let reader = Arc::new(ConcreteCheckpointReaders::open_read_only(
        &path,
        identity,
        [identity],
    )?);
    let reopened = FrozenEligibility::from_owner(reader, identity, [1; 32], (3, 1), 0, 1, basis)?;
    assert!(!reopened.state.eligible([8; 20], &policy)?);
    assert_eq!(reopened.state.jail_block([8; 20])?, None);
    assert!(reopened.state.jailed_validators()?.is_empty());
    drop(reopened);
    std::fs::remove_dir_all(path)?;
    Ok(())
}

#[test]
fn jail_getter_list_preserves_duplicates_and_rejects_invalid_rlp() {
    let mut list = rlp::RlpStream::new_list(3);
    list.append(&H160([8; 20]));
    list.append(&H160([9; 20]));
    list.append(&H160([8; 20]));
    let bytes = list.out().to_vec();
    assert_eq!(
        decode_jailed_validators(&bytes).unwrap(),
        vec![[8; 20], [9; 20], [8; 20]]
    );
    assert!(decode_jailed_validators(&[0xc0]).unwrap().is_empty());
    assert!(decode_jailed_validators(&[0xc0, 0]).is_err());
    assert!(decode_jailed_validators(&[0xc1, 0x01]).is_err());
    assert!(decode_jailed_validators(&vec![0; 1_048_577]).is_err());
}

mod expiry_cleanup;
mod total_votes;

#[test]
#[ignore = "requires the Taraxa mainnet lite snapshot at period 25706949"]
fn lite_snapshot_vote_counts_match_retained_certificate_inputs() -> Result<()> {
    use std::str::FromStr;
    let committed = ConcreteStateIdentity {
        period: 25_706_949.into(),
        state_root: ethereum_types::H256::from_str(
            "b12e770de99e3ca011ea30d63b1321d4d7a7ca7dfa4ba189fc4e8ca4c73d0227",
        )?
        .0,
    };
    let delayed = ConcreteStateIdentity {
        period: 25_706_942.into(),
        state_root: ethereum_types::H256::from_str(
            "dc4c6771a9ed227db8179b68783eefc78bb0f6a443c573d71457c8d516f8d041",
        )?
        .0,
    };
    let path = std::path::PathBuf::from(std::env::var("RUSTAXA_LITE_STATE_DB")?);
    let storage = rustaxa_storage::Storage::open_read_only(rustaxa_storage::Config::new(
        path.parent().unwrap().to_owned(),
    ))?;
    let reader = rustaxa_storage::ConcreteStateReader::open_read_only(path, committed)?;
    let (state, policy) = FinalizedEligibility::delayed(
        reader,
        &storage,
        25_706_947.into(),
        &rustaxa_types::FinalChainRewardsConfig {
            cacti_period: 24_350_801.into(),
            magnolia_period: 5_730_000.into(),
            aspen_part_one_period: 8_118_000.into(),
            ..Default::default()
        },
    )?;
    assert_eq!(state.identity, delayed);
    assert_eq!(policy.period, delayed.period.as_u64());
    let voter = H160::from_str("70b7ffd8269f116f7df6a46edd993263abd3eeb0")?.0;
    assert_eq!(state.total_votes(&policy)?, 534_879);
    assert_eq!(state.validator_votes(voter, &policy)?, 2_276);
    assert_eq!(
        state.vrf_key(voter)?,
        Some(
            ethereum_types::H256::from_str(
                "c56cb58b00a83ed36717c4be6fb2cb0c877afa3af19f79bd982d31464cfd6ded"
            )?
            .0
        )
    );
    let stakes = state.validator_stakes()?;
    assert_eq!(stakes.len(), 196);
    let known = stakes.iter().find(|stake| stake.address == voter).unwrap();
    assert_eq!(
        U256::from_big_endian(&known.stake),
        U256::from_str_radix("1e2113c98c578eff47e80", 16)?
    );
    let counts = state.validator_vote_counts(&policy)?;
    assert_eq!(
        counts.iter().map(|row| row.vote_count).sum::<u64>(),
        534_879
    );
    assert_eq!(
        U256::from_big_endian(&state.total_delegated()?),
        U256::from_str_radix("01bf514a24e16d72a14cec63", 16)?
    );
    Ok(())
}
