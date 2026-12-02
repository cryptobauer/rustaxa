//! Setup of paired RocksDB stores for captured execution tests.

use super::*;

pub(super) fn with_fixture(
    delay: u64,
    parent: u64,
    boundary: Option<u64>,
    test: impl FnOnce(&mut Fixture),
) {
    let rewards = FinalChainRewardsConfig {
        magnolia_period: 0.into(),
        cornus_period: 0.into(),
        ..Default::default()
    };
    with_fixture_config(delay, parent, boundary, rewards, test);
}

pub(super) fn with_fixture_config(
    delay: u64,
    parent: u64,
    boundary: Option<u64>,
    rewards: FinalChainRewardsConfig,
    test: impl FnOnce(&mut Fixture),
) {
    let dpos = GenesisDposConfig {
        delegation_delay: delay,
        minimum_deposit: U256::from(1).into(),
        eligibility_balance_threshold: U256::from(1000).into(),
        vote_eligibility_balance_step: U256::from(1000).into(),
        validator_maximum_stake: U256::from(30_000).into(),
        ..Default::default()
    };
    with_arc_chain_dpos_config(
        "captured-probe-template",
        rewards.clone(),
        FinalChainBlockNumber::MAX,
        dpos.clone(),
        |template| {
            template
                .storage
                .metadata()
                .set_genesis_hash_if_empty(&[7; 32])
                .unwrap();
            let chain_id = template.concrete_chain_identity().unwrap();
            let initial = template.dpos_snapshot_at_finalized_block(0.into()).unwrap();
            let account_map = template.account_snapshot_map_at_block(0.into()).unwrap();
            let addresses = account_map.keys().copied().collect::<BTreeSet<_>>();
            let accounts = account_map
                .into_iter()
                .map(|(address, account)| {
                    let mut raw = rlp::RlpStream::new_list(5);
                    raw.append(&account.nonce.to_bytes())
                        .append(account.balance.as_u256());
                    raw.append_empty_data().append_empty_data().append(&0_u64);
                    ConcreteAccountMutation::Upsert {
                        address,
                        record: ConcreteAccountRecord {
                            account: ConcreteAccount {
                                nonce: account.nonce,
                                balance: ConcreteAccountBalance::new(BigUint::from_bytes_be(
                                    &account.balance.as_u256().to_big_endian(),
                                )),
                                storage_root: None,
                                code_hash: None,
                                code_size: 0,
                            },
                            physical_rlp: raw.out().to_vec(),
                        },
                    }
                })
                .collect();
            let storage = canonical_concrete_precompile_storage(
                &initial,
                rewards.magnolia_period.is_genesis(),
            )
            .unwrap()
            .into_iter()
            .filter_map(|((address, key), values)| {
                let value = values.into_iter().next().unwrap();
                (addresses.contains(&address) && !value.is_empty()).then_some(
                    ConcreteStorageMutation {
                        address,
                        key: ConcreteStorageKey(key),
                        value: Some(value),
                    },
                )
            })
            .collect::<Vec<_>>();
            let mut catalog = storage
                .iter()
                .map(|row| ConcreteStorageSlot {
                    address: row.address,
                    key: row.key.0,
                })
                .collect::<Vec<_>>();
            catalog.sort_unstable();
            let app_path = temp_db_path("captured-probe-app");
            let concrete_path = app_path.with_extension("concrete");
            let mut concrete = ConcreteStateLifecycle::create_fresh_exclusive(
                &concrete_path,
                chain_id,
                ConcreteStateMutationBatch {
                    accounts,
                    storage,
                    ..Default::default()
                },
                catalog,
            )
            .unwrap();
            let genesis = concrete.prior_reader().identity();
            let mut config = Config::new(app_path);
            config.db_write_buffer_size = 2 * 1024 * 1024;
            config.max_total_wal_size = 32 * 1024 * 1024;
            config.max_open_files = 32;
            let app = Arc::new(Storage::new(config.clone()).unwrap());
            app.metadata().set_genesis_hash_if_empty(&[7; 32]).unwrap();
            let validators = vec![GenesisValidator {
                address: VALIDATOR,
                vrf_key: [0; 32],
                total_stake: U256::from(10_000).to_big_endian().to_vec(),
                delegations: vec![(VALIDATOR, U256::from(10_000).to_big_endian().to_vec())],
                metadata: GenesisValidatorMetadata {
                    owner: OWNER,
                    commission: 100,
                    ..Default::default()
                },
            }];
            let open = || {
                FinalChain::new_with_genesis_state_root(
                    Arc::clone(&app),
                    1_000_000.into(),
                    0,
                    H256(genesis.state_root),
                    true,
                    vec![],
                    validators.clone(),
                    dpos.clone(),
                    rewards.clone(),
                )
                .unwrap()
                .with_correction_activation(boundary.map(Into::into))
            };
            let first = open();
            let mut state = first.dpos_snapshot_at_finalized_block(0.into()).unwrap();
            let mut identities = vec![genesis];
            for period in 1..=parent {
                concrete = commit_empty(concrete, &concrete_path, chain_id);
                let identity = concrete.prior_reader().identity();
                assert_eq!(identity.period.as_u64(), period);
                identities.push(identity);
                first
                    .advance_reward_reference_graph_block(&mut state, period.into())
                    .unwrap();
                let mut header = stored_header(&first, 0);
                header.state_root = H256(identity.state_root);
                put(
                    &app,
                    Column::FinalChainBlkByNumber,
                    period.to_le_bytes().to_vec(),
                    StoredBlockHeaderRlpOwned::from(&header).into_vec(),
                );
                put(
                    &app,
                    Column::FinalChainMeta,
                    native_key(period),
                    encode_dpos_snapshot_rlp(&state).unwrap(),
                );
            }
            put(
                &app,
                Column::FinalChainMeta,
                FinalChain::DB_META_LAST_NUMBER.to_le_bytes().to_vec(),
                parent.to_le_bytes().to_vec(),
            );
            let mut pairing = rlp::RlpStream::new_list(4);
            pairing
                .append(&1_u32)
                .append(&[7; 32].as_slice())
                .append(
                    &concrete
                        .observation()
                        .unwrap()
                        .identity
                        .database_id
                        .as_slice(),
                )
                .append(&chain_id.as_slice());
            put(
                &app,
                Column::FinalChainMeta,
                b"rustaxa:concrete_state_pairing:v1".to_vec(),
                pairing.out().to_vec(),
            );
            drop(first);
            let chain = open();
            assert_eq!(chain.concrete_chain_identity().unwrap(), chain_id);
            chain
                .authorize_reward_scheduler_joint_startup(EPOCH, parent.into())
                .unwrap();
            chain.complete_reward_scheduler_recovery(EPOCH).unwrap();
            let delayed = identities[parent.saturating_sub(delay) as usize];
            let reader = Arc::new(concrete.open_retained_checkpoint(delayed).unwrap());
            let mut fixture = Fixture {
                chain: Some(chain),
                reader: Some(reader),
                concrete: Some(concrete),
                app: Some(app),
                config,
                concrete_path,
                chain_id,
                delayed,
                native_snapshot: state,
            };
            test(&mut fixture);
        },
    );
}
