use super::*;

#[test]
fn checkpoint_expiry_list_cleanup_reopens_with_scalar_and_proof() -> Result<()> {
    use rustaxa_storage::{
        ConcreteAccountMutation, ConcreteStateLifecycle, ConcreteStateMutationBatch,
        ConcreteStorageMutation,
    };
    use rustaxa_types::FinalChainNonce;
    use rustaxa_types::concrete_lifecycle::ConcreteStorageSlot;
    use rustaxa_types::concrete_state::{
        ConcreteAccount, ConcreteAccountBalance, ConcreteAccountRecord,
    };
    let path = crate::test_paths::new_path("frozen-eligibility-expiry-reopen");
    let record = || {
        let mut r = rlp::RlpStream::new_list(5);
        r.append_empty_data();
        r.append_empty_data();
        r.append_empty_data();
        r.append_empty_data();
        r.append(&0_u64);
        ConcreteAccountRecord {
            account: ConcreteAccount {
                nonce: FinalChainNonce::zero(),
                balance: ConcreteAccountBalance::new(Default::default()),
                storage_root: None,
                code_hash: None,
                code_size: 0,
            },
            physical_rlp: r.out().to_vec(),
        }
    };
    let fixture: serde_json::Value = serde_json::from_slice(include_bytes!(
        "../../../../../tests/fixtures/actual-source108-aggregate-boundary.json"
    ))?;
    let decode = |s: &str| -> Vec<u8> {
        (0..s.len())
            .step_by(2)
            .map(|i| u8::from_str_radix(&s[i..i + 2], 16).unwrap())
            .collect()
    };
    let validator: [u8; 20] = decode(
        fixture["rows"][0]["planner_facts"]["certificate_votes"][0]["validator"]
            .as_str()
            .unwrap(),
    )
    .try_into()
    .unwrap();
    let proof_key = ConcreteStorageKey(
        decode(fixture["proof_marker_slot"]["key"].as_str().unwrap())
            .try_into()
            .unwrap(),
    );
    let proof_value = decode(fixture["proof_marker_slot"]["value"].as_str().unwrap());
    let scalar_value = decode(fixture["jail_scalar_slot"]["value"].as_str().unwrap());
    let jail = fixture["jail_scalar_slot"]["period"].as_u64().unwrap();
    assert_eq!(rlp::Rlp::new(&scalar_value).as_val::<u64>()?, jail);
    let nonempty = decode(fixture["list_slot"]["nonempty"].as_str().unwrap());
    let empty = decode(fixture["list_slot"]["cleaned"].as_str().unwrap());
    let stake_key = ConcreteStorageKey(hash(&[&[0, 0], &validator]));
    let jail_key = ConcreteStorageKey(hash(&[&[0], &validator]));
    assert_eq!(
        jail_key.0.to_vec(),
        decode(fixture["jail_scalar_slot"]["key"].as_str().unwrap())
    );
    let total_key = ConcreteStorageKey(hash(&[&[4]]));
    let mut list_key = [0; 32];
    list_key[31] = 2;
    let list_key = ConcreteStorageKey(list_key);
    assert_eq!(
        list_key.0.to_vec(),
        decode(fixture["list_slot"]["key"].as_str().unwrap())
    );
    let mut stake = rlp::RlpStream::new_list(4);
    stake.append(&U256::from(150));
    stake.append(&0_u16);
    stake.append(&0_u64);
    stake.append(&0_u64);
    let mut list = rlp::RlpStream::new_list(1);
    list.append(&H160(validator));
    let list_bytes = list.out().to_vec();
    assert_eq!(list_bytes, nonempty);
    let rows = vec![
        (FE, stake_key, stake.out().to_vec()),
        (FE, total_key, vec![10]),
        (EE, jail_key, scalar_value.clone()),
        (EE, proof_key, proof_value.clone()),
        (
            EE,
            ConcreteStorageKey(hash(&[&[0], &[9; 20]])),
            rlp::encode(&0_u64).to_vec(),
        ),
        (EE, list_key, list_bytes),
    ];
    let mut catalog: Vec<ConcreteStorageSlot> = rows
        .iter()
        .map(|(address, key, _)| ConcreteStorageSlot {
            address: *address,
            key: key.0,
        })
        .collect();
    catalog.sort_unstable();
    assert_eq!(catalog.len(), 6);
    assert!(catalog.windows(2).all(|pair| pair[0] < pair[1]));
    let storage = rows
        .into_iter()
        .map(|(address, key, value)| ConcreteStorageMutation {
            address,
            key,
            value: Some(value),
        })
        .collect();
    let mut lifecycle = ConcreteStateLifecycle::create_fresh_exclusive(
        &path,
        [7; 32],
        ConcreteStateMutationBatch {
            accounts: vec![
                ConcreteAccountMutation::Upsert {
                    address: FE,
                    record: record(),
                },
                ConcreteAccountMutation::Upsert {
                    address: EE,
                    record: record(),
                },
            ],
            storage,
            ..Default::default()
        },
        catalog.clone(),
    )?;
    let identity = lifecycle.prior_reader().identity();
    let reader = Arc::new(lifecycle.open_retained_checkpoint(identity)?);
    let mut scheduler =
        super::super::super::reward_scheduler::FinalChainRewardSchedulerRuntime::new(0.into());
    scheduler.authorize_joint_startup(3, 0.into())?;
    scheduler.complete_recovery(3)?;
    let basis = scheduler.basis(3, 0.into(), 1.into(), [1; 32])?;
    let bound_view = FrozenEligibility::from_owner(reader, identity, [1; 32], (3, 1), 0, 1, basis)?;
    let view = &bound_view.state;
    let mut policy = EligibilityPolicy {
        period: jail + 1,
        cacti: true,
        magnolia: true,
        aspen: true,
        threshold: 100.into(),
        step: 30.into(),
        maximum: 1000.into(),
    };
    assert_eq!(view.jail_block(validator)?, Some(jail));
    assert_eq!(view.jail_block([9; 20])?, Some(0));
    assert_eq!(view.jail_block([10; 20])?, None);
    assert_eq!(view.jailed_validators()?, vec![validator]);
    assert_eq!(view.jail_block(validator)?, Some(jail));
    assert_eq!(view.jailed_validators()?, vec![validator]);
    assert!(bound_view.validate_binding([1; 32], 3, 1, 0, 1).is_ok());
    assert!(bound_view.validate_binding([2; 32], 3, 1, 0, 1).is_err());
    assert!(bound_view.validate_binding([1; 32], 4, 1, 0, 1).is_err());
    assert!(bound_view.validate_binding([1; 32], 3, 2, 0, 1).is_err());
    assert!(bound_view.validate_binding([1; 32], 3, 1, 1, 1).is_err());
    assert!(bound_view.validate_binding([1; 32], 3, 1, 0, 2).is_err());
    assert!(view.eligible(validator, &policy)?);
    assert_eq!(view.validator_votes(validator, &policy)?, 5);
    assert_eq!(view.total_votes(&policy)?, 5);
    let cached_path = crate::test_paths::new_path("cached-eligibility-expiry-reopen");
    let cached_storage = Arc::new(rustaxa_storage::Storage::new(
        rustaxa_storage::Config::new(cached_path.clone()),
    )?);
    let cached = crate::final_chain::FinalChain::new_with_rewards_config(
        Arc::clone(&cached_storage),
        1_000_000.into(),
        0,
        vec![],
        vec![],
        rustaxa_types::GenesisDposConfig::default(),
        rustaxa_types::FinalChainRewardsConfig::default(),
    )?;
    let mut cached_snapshot = cached.dpos_snapshot(0.into())?;
    cached_snapshot.total_vote_count = 10;
    cached_snapshot.vote_counts.insert(validator, 5);
    cached_snapshot.slashing_jail_blocks.insert(validator, jail);
    cached_snapshot.slashing_jailed_validators = vec![validator];
    assert_eq!(
        cached.dpos_effective_total_vote_count(&cached_snapshot, policy.period.into())?,
        view.total_votes(&policy)?,
    );
    drop(cached);
    drop(cached_storage);
    let _ = std::fs::remove_dir_all(cached_path);
    assert!(!view.eligible([9; 20], &policy)?);
    assert_eq!(view.validator_votes([9; 20], &policy)?, 0);
    policy.period = 0;
    assert!(!view.eligible(validator, &policy)?);
    policy.period = 1;
    assert!(!view.eligible(validator, &policy)?);
    assert_eq!(view.validator_votes(validator, &policy)?, 0);
    assert_eq!(view.total_votes(&policy)?, 5);
    policy.cacti = false;
    assert!(view.eligible(validator, &policy)?);
    assert_eq!(view.total_votes(&policy)?, 5);
    policy.cacti = true;
    policy.magnolia = false;
    assert!(view.eligible(validator, &policy)?);
    assert_eq!(view.total_votes(&policy)?, 5);
    policy.step = 10.into();
    assert!(view.total_votes(&policy).is_err());
    policy.step = 30.into();
    policy.magnolia = true;
    for head in (jail - 1)..=(jail + 5) {
        policy.period = head;
        assert_eq!(view.jail_block(validator)?, Some(jail));
        assert_eq!(view.slot(EE, proof_key.0)?, Some(proof_value.clone()));
        assert_eq!(view.slot(EE, list_key.0)?, Some(nonempty.clone()));
        assert_eq!(view.total_votes(&policy)?, 5);
    }
    let observed = lifecycle.observation()?;
    let marker = rustaxa_types::concrete_lifecycle::FinalChainConcreteExecutionMarker {
        identity: observed.identity,
        generation: 1,
        plan_hash: [4; 32],
        period: 1,
        prior_state: rustaxa_types::concrete_lifecycle::FinalChainConcreteState {
            period: identity.period.as_u64(),
            root: identity.state_root,
        },
        transactions_hash: [5; 32],
        rewards_hash: [6; 32],
    };
    let marker_rlp =
        rustaxa_types::codec::rlp::concrete_lifecycle::encode_concrete_execution_marker(&marker);
    lifecycle.stage_execution(&marker_rlp)?;
    let prepared = lifecycle.prepare(
        1.into(),
        ConcreteStateMutationBatch {
            storage: vec![ConcreteStorageMutation {
                address: EE,
                key: list_key,
                value: Some(empty.clone()),
            }],
            ..Default::default()
        },
    )?;
    assert_eq!(view.jail_block(validator)?, Some(jail));
    assert_eq!(view.jailed_validators()?, vec![validator]);
    use rustaxa_storage::ConcreteCommitApproval;
    use rustaxa_types::codec::rlp::concrete_lifecycle::{
        concrete_storage_slot_catalog_hash, encode_concrete_state_provenance,
        encode_concrete_storage_catalog,
    };
    use rustaxa_types::concrete_lifecycle::FinalChainConcreteStateProvenance;
    let catalog_hash = concrete_storage_slot_catalog_hash(catalog.iter().copied());
    let projection_hash = [8; 32];
    let next = prepared.next_identity();
    let provenance = FinalChainConcreteStateProvenance {
        identity: marker.identity,
        generation: marker.generation,
        plan_hash: marker.plan_hash,
        committed_state: rustaxa_types::concrete_lifecycle::FinalChainConcreteState {
            period: next.period.as_u64(),
            root: next.state_root,
        },
        transactions_hash: marker.transactions_hash,
        rewards_hash: marker.rewards_hash,
        projection_hash,
        catalog_hash,
    };
    let approval = ConcreteCommitApproval {
        marker_rlp,
        provenance_rlp: encode_concrete_state_provenance(&provenance),
        catalog_rlp: encode_concrete_storage_catalog(catalog.iter().copied()),
        projection_hash,
        catalog_hash,
    };
    let committed = lifecycle.commit_approved(prepared, approval)?;
    assert_eq!(view.jail_block(validator)?, Some(jail));
    assert_eq!(view.jailed_validators()?, vec![validator]);
    assert_eq!(view.slot(EE, proof_key.0)?, Some(proof_value.clone()));
    assert!(bound_view.validate_binding([2; 32], 4, 2, 1, 2).is_err());
    drop(bound_view);
    let reopened = ConcreteStateLifecycle::open(&path, [7; 32], committed.committed)?;
    let next_reader = Arc::new(reopened.open_retained_checkpoint(committed.committed)?);
    let mut restarted =
        super::super::super::reward_scheduler::FinalChainRewardSchedulerRuntime::new(1.into());
    restarted.authorize_joint_startup(4, 1.into())?;
    restarted.complete_recovery(4)?;
    let next_basis = restarted.basis(4, 1.into(), 2.into(), [2; 32])?;
    assert_ne!(basis, next_basis);
    let bound_next_view = FrozenEligibility::from_owner(
        next_reader,
        committed.committed,
        [2; 32],
        (4, 2),
        1,
        2,
        next_basis,
    )?;
    let next_view = &bound_next_view.state;
    assert_eq!(next_view.jail_block(validator)?, Some(jail));
    assert!(next_view.jailed_validators()?.is_empty());
    assert_eq!(next_view.slot(EE, proof_key.0)?, Some(proof_value.clone()));
    policy.step = 30.into();
    policy.magnolia = true;
    policy.period = jail + 5;
    for head in (jail - 1)..=(jail + 5) {
        policy.period = head;
        assert_eq!(next_view.jail_block(validator)?, Some(jail));
        assert_eq!(next_view.slot(EE, proof_key.0)?, Some(proof_value.clone()));
        assert_eq!(next_view.slot(EE, list_key.0)?, Some(empty.clone()));
        assert_eq!(next_view.total_votes(&policy)?, 10);
    }
    assert_eq!(next_view.total_votes(&policy)?, 10);
    assert!(
        bound_next_view
            .validate_binding([1; 32], 3, 1, 0, 1)
            .is_err()
    );
    assert!(
        bound_next_view
            .validate_binding([2; 32], 4, 2, 1, 2)
            .is_ok()
    );
    drop(bound_next_view);
    drop(reopened);
    let reader = Arc::new(ConcreteCheckpointReaders::open_read_only(
        &path,
        committed.committed,
        [committed.committed],
    )?);
    let bound_read_only = FrozenEligibility::from_owner(
        reader,
        committed.committed,
        [2; 32],
        (4, 2),
        1,
        2,
        next_basis,
    )?;
    let read_only = &bound_read_only.state;
    assert_eq!(read_only.jail_block(validator)?, Some(jail));
    assert!(read_only.jailed_validators()?.is_empty());
    assert_eq!(read_only.slot(EE, proof_key.0)?, Some(proof_value.clone()));
    assert_eq!(read_only.total_votes(&policy)?, 10);
    drop(bound_read_only);
    std::fs::remove_dir_all(path)?;
    Ok(())
}
