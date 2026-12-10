use super::*;
use rustaxa_storage::{
    ConcreteAccountMutation, ConcreteCheckpointReaders, ConcreteStateLifecycle,
    ConcreteStateMutationBatch, ConcreteStorageMutation,
};
use rustaxa_types::codec::rlp::concrete_lifecycle::decode_concrete_storage_catalog;
use rustaxa_types::concrete_lifecycle::ConcreteStorageSlot;
use rustaxa_types::concrete_state::{
    ConcreteAccount, ConcreteAccountBalance, ConcreteAccountRecord, ConcreteStorageKey,
};

fn validators() -> Vec<GenesisValidator> {
    vec![GenesisValidator {
        address: VALIDATOR,
        vrf_key: [0; 32],
        total_stake: U256::from(10_000).to_big_endian().to_vec(),
        delegations: vec![(VALIDATOR, U256::from(10_000).to_big_endian().to_vec())],
        metadata: GenesisValidatorMetadata {
            owner: OWNER,
            commission: 100,
            ..Default::default()
        },
    }]
}

pub(super) fn with_real_owner(
    rewards: FinalChainRewardsConfig,
    dpos: GenesisDposConfig,
    test: impl FnOnce(Arc<FinalChain>, Arc<ConcreteCheckpointReaders>),
) {
    with_arc_chain_dpos_config(
        "owned-delayed-genesis-plan",
        rewards.clone(),
        FinalChainBlockNumber::MAX,
        dpos.clone(),
        |plan| {
            plan.storage
                .metadata()
                .set_genesis_hash_if_empty(&[7; 32])
                .unwrap();
            let chain_id = plan.concrete_chain_identity().unwrap();
            let genesis = plan.dpos_snapshot_at_finalized_block(0.into()).unwrap();
            let mut storage = Vec::new();
            for ((address, key), candidates) in
                canonical_concrete_precompile_storage(&genesis, false).unwrap()
            {
                // Slashing has no genesis account before Magnolia.
                if address == SLASHING_CONTRACT_ADDRESS {
                    assert!(genesis.slashing_jail_blocks.is_empty());
                    assert!(genesis.slashing_jailed_validators.is_empty());
                    assert!(genesis.slashing_double_voting_proofs.is_empty());
                    assert_eq!(key[31], 2);
                    assert_eq!(candidates, vec![vec![0xc0]]);
                    continue;
                }
                let value = candidates.first().unwrap().clone();
                if !value.is_empty() {
                    storage.push(ConcreteStorageMutation {
                        address,
                        key: ConcreteStorageKey(key),
                        value: Some(value),
                    });
                }
            }
            let mut catalog = storage
                .iter()
                .map(|row| ConcreteStorageSlot {
                    address: row.address,
                    key: row.key.0,
                })
                .collect::<Vec<_>>();
            catalog.sort_unstable();
            assert!(catalog.windows(2).all(|pair| pair[0] < pair[1]));
            let accounts = plan
                .account_snapshot_map_at_block(0.into())
                .unwrap()
                .into_iter()
                .map(|(address, account)| {
                    assert_eq!(account.storage_root_hash, [0; 32]);
                    assert_eq!(account.code_hash, [0; 32]);
                    assert_eq!(account.code_size, 0);
                    let mut rlp = rlp::RlpStream::new_list(5);
                    rlp.append(&account.nonce.to_bytes());
                    rlp.append(account.balance.as_u256());
                    rlp.append_empty_data();
                    rlp.append_empty_data();
                    rlp.append(&0_u64);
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
                            physical_rlp: rlp.out().to_vec(),
                        },
                    }
                })
                .collect();
            let native_path = temp_db_path("owned-delayed-native");
            let concrete_path = native_path.with_extension("concrete");
            let lifecycle = ConcreteStateLifecycle::create_fresh_exclusive(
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
            let genesis_identity = lifecycle.prior_reader().identity();
            let native_storage = Arc::new(Storage::new(Config::new(native_path.clone())).unwrap());
            native_storage
                .metadata()
                .set_genesis_hash_if_empty(&[7; 32])
                .unwrap();
            let reopen = || {
                Arc::new(
                    FinalChain::new_with_genesis_state_root(
                        native_storage.clone(),
                        1_000_000.into(),
                        0,
                        H256(genesis_identity.state_root),
                        true,
                        Vec::new(),
                        validators(),
                        dpos.clone(),
                        rewards.clone(),
                    )
                    .unwrap(),
                )
            };
            let first = reopen();
            assert_eq!(first.concrete_chain_identity().unwrap(), chain_id);
            let lifecycle = commit_empty_period(
                &first,
                lifecycle,
                &concrete_path,
                owned_test_signed_block(1),
            )
            .unwrap();
            let parent_identity = lifecycle.prior_reader().identity();
            assert_eq!(parent_identity.period, 1.into());
            assert_eq!(
                first.committed_state_descriptor().unwrap().state_root,
                parent_identity.state_root
            );
            drop(first);
            let chain = reopen();
            assert_eq!(chain.last_block_number_typed().unwrap(), 1.into());
            let selected = if dpos.delegation_delay == 0 {
                parent_identity
            } else {
                genesis_identity
            };
            let reader = Arc::new(lifecycle.open_retained_checkpoint(selected).unwrap());
            assert_eq!(reader.committed_identity(), parent_identity);
            assert!(reader.retained_identities().contains(&selected));
            test(chain, reader);
            drop(lifecycle);
            drop(native_storage);
            std::fs::remove_dir_all(native_path).unwrap();
            std::fs::remove_dir_all(concrete_path).unwrap();
        },
    );
}

use crate::concrete_state_projection::*;
use crate::final_chain_execution::*;
use anyhow::{Result, ensure};
use rustaxa_storage::{ConcreteCommitApproval, PreparedConcreteState};
use std::path::Path;

struct EmptyStaged {
    prepared: PreparedConcreteState,
    projection: FinalChainConcreteStateProjection,
    provenance: Vec<u8>,
}
struct EmptyLeaf {
    path: PathBuf,
    chain_id: [u8; 32],
    owner: RefCell<Option<ConcreteStateLifecycle>>,
    staged: RefCell<Option<EmptyStaged>>,
}
impl FinalChainExecutionLeaf for EmptyLeaf {
    fn load_committed_state_descriptor(
        &self,
        request: &FinalChainExternalEvmPreflightRequest,
    ) -> Result<FinalChainExternalEvmPreflightReport> {
        let owner = self.owner.borrow();
        let observed = owner
            .as_ref()
            .ok_or_else(|| anyhow::anyhow!("owner unavailable"))?
            .observation()?;
        ensure!(
            observed.identity.chain_id == request.concrete_chain_identity
                && self.chain_id == request.concrete_chain_identity,
            "chain identity"
        );
        Ok(FinalChainExternalEvmPreflightReport {
            request_id: request.request_id,
            state_api_epoch: 91,
            committed: FinalChainExternalEvmCommittedStateDescriptor {
                period: observed.committed.period,
                state_root: observed.committed.state_root,
            },
            concrete_provenance_rlp: observed.provenance_rlp,
            pending_concrete_marker_rlp: observed.pending_marker_rlp,
            succeeded: true,
            error_code: String::new(),
        })
    }
    fn load_system_transaction_facts(
        &self,
        request: &FinalChainSystemTransactionFactsRequest,
    ) -> Result<FinalChainSystemTransactionPlanFact> {
        ensure!(!request.is_pillar_block_period, "pillar period unsupported");
        let owner = self.owner.borrow();
        let owner = owner
            .as_ref()
            .ok_or_else(|| anyhow::anyhow!("owner unavailable"))?;
        ensure!(
            matches!(
                owner
                    .prior_reader()
                    .account(request.bridge_contract_address)?,
                ConcreteRead::Absent | ConcreteRead::Tombstone
            ),
            "bridge account must be absent"
        );
        Ok(FinalChainSystemTransactionPlanFact {
            request_id: request.request_id,
            period: request.period,
            is_pillar_block_period: false,
            bridge_contract_address: request.bridge_contract_address,
            bridge_contract_found: false,
            bridge_contract_has_code: false,
            should_finalize_epoch: false,
            system_account_nonce: FinalChainNonce::zero(),
            block_gas_limit: request.block_gas_limit,
        })
    }
    fn execute_transactions(
        &self,
        request: &FinalChainEvmExecutionRequest,
    ) -> Result<FinalChainEvmExecutionReport> {
        ensure!(
            request.transactions.is_empty(),
            "empty fixture received transactions"
        );
        ensure!(self.staged.borrow().is_none(), "fixture already staged");
        let mut owner = self.owner.borrow_mut();
        let owner = owner
            .as_mut()
            .ok_or_else(|| anyhow::anyhow!("owner unavailable"))?;
        owner.stage_execution(&request.concrete_marker_rlp)?;
        let marker = decode_concrete_execution_marker(&request.concrete_marker_rlp)?;
        let prior_identity = owner.prior_reader().identity();
        let prepared = owner.prepare(request.period, ConcreteStateMutationBatch::default())?;
        let identity = prepared.next_identity();
        ensure!(
            identity.state_root == prior_identity.state_root,
            "empty fixture batch changed the prior root"
        );
        let catalog = decode_concrete_storage_catalog(&owner.observation()?.catalog_rlp)?;
        let reader = owner.prior_reader();
        ensure!(
            reader.identity() == prior_identity,
            "fixture prior reader changed"
        );
        let mut storage = Vec::with_capacity(catalog.len());
        for slot in &catalog {
            let value = match reader.storage(slot.address, ConcreteStorageKey(slot.key))? {
                ConcreteRead::Present(value) if !value.is_empty() => value,
                _ => anyhow::bail!("fresh fixture catalog slot is not live"),
            };
            storage.push(
                crate::concrete_state_projection::FinalChainConcreteStorageProjection {
                    contract: slot.address,
                    key: slot.key,
                    value,
                },
            );
        }
        let projection = FinalChainConcreteStateProjection {
            version: Default::default(),
            identity: marker.identity,
            generation: marker.generation,
            plan_hash: marker.plan_hash,
            prior_state: marker.prior_state,
            post_transaction_state: FinalChainConcreteState {
                period: request.period.as_u64(),
                root: identity.state_root,
            },
            post_rewards_state: FinalChainConcreteState {
                period: request.period.as_u64(),
                root: identity.state_root,
            },
            transaction_effects: Vec::new(),
            accounts: Vec::new(),
            storage,
            invocations: Vec::new(),
            rewards_input: Vec::new(),
            catalog_hash:
                rustaxa_types::codec::rlp::concrete_lifecycle::concrete_storage_slot_catalog_hash(
                    catalog.iter().copied(),
                ),
        };
        *self.staged.borrow_mut() = Some(EmptyStaged {
            prepared,
            projection,
            provenance: Vec::new(),
        });
        Ok(FinalChainEvmExecutionReport {
            request_id: request.request_id,
            state_api_epoch: request.state_api_epoch,
            status: FINAL_CHAIN_EVM_REPORT_STATUS_SUCCESS,
            prior_state: request.prior_state,
            concrete_marker_rlp: request.concrete_marker_rlp.clone(),
            concrete_plan_hash: request.concrete_plan_hash,
            transactions_hash: request.transactions_hash,
            rewards_hash: request.rewards_hash,
            post_transaction_state_root: identity.state_root,
            cumulative_gas_used: 0.into(),
            results: Vec::new(),
        })
    }
    fn distribute_rewards(
        &self,
        request: &FinalChainEvmRewardsRequest,
    ) -> Result<FinalChainEvmRewardsReport> {
        validate_zero_effect_reward_request(request)?;
        let mut staged = self.staged.borrow_mut();
        let staged = staged
            .as_mut()
            .ok_or_else(|| anyhow::anyhow!("fixture not staged"))?;
        ensure!(
            staged.projection.post_transaction_state.root == request.post_transaction_state_root,
            "rewards prior root"
        );
        staged.projection.rewards_input =
            encode_concrete_rewards_input(&request.distribution_stats);
        let projection = encode_concrete_state_projection(&staged.projection);
        let projection_hash = concrete_state_bytes_digest(&projection);
        let marker = decode_concrete_execution_marker(&request.concrete_marker_rlp)?;
        staged.provenance = encode_concrete_state_provenance(&FinalChainConcreteStateProvenance {
            identity: marker.identity,
            generation: marker.generation,
            plan_hash: marker.plan_hash,
            committed_state: staged.projection.post_rewards_state,
            transactions_hash: marker.transactions_hash,
            rewards_hash: marker.rewards_hash,
            projection_hash,
            catalog_hash: staged.projection.catalog_hash,
        });
        Ok(FinalChainEvmRewardsReport {
            request_id: request.request_id,
            state_api_epoch: request.state_api_epoch,
            period: request.period,
            status: FINAL_CHAIN_EVM_REWARDS_REPORT_STATUS_SUCCESS,
            prior_state: request.prior_state,
            post_transaction_state_root: request.post_transaction_state_root,
            post_rewards_state_root: staged.projection.post_rewards_state.root,
            concrete_marker_rlp: request.concrete_marker_rlp.clone(),
            concrete_plan_hash: request.concrete_plan_hash,
            transactions_hash: request.transactions_hash,
            rewards_hash: request.rewards_hash,
            concrete_projection_rlp: projection,
            concrete_projection_hash: projection_hash,
            concrete_provenance_rlp: staged.provenance.clone(),
            total_reward: Vec::new(),
        })
    }
    fn commit_staged_state(
        &self,
        request: &FinalChainExternalEvmStateCommitIntent,
    ) -> Result<FinalChainExternalEvmStateCommitResult> {
        let staged = self
            .staged
            .borrow_mut()
            .take()
            .ok_or_else(|| anyhow::anyhow!("fixture not staged"))?;
        ensure!(
            encode_concrete_state_projection(&staged.projection) == request.concrete_projection_rlp
                && staged.provenance == request.concrete_provenance_rlp,
            "projection mismatch"
        );
        let owner = self
            .owner
            .borrow_mut()
            .take()
            .ok_or_else(|| anyhow::anyhow!("owner unavailable"))?;
        let approval = ConcreteCommitApproval {
            marker_rlp: request.concrete_marker_rlp.clone(),
            provenance_rlp: request.concrete_provenance_rlp.clone(),
            catalog_rlp: owner.observation()?.catalog_rlp,
            projection_hash: request.concrete_projection_hash,
            catalog_hash: staged.projection.catalog_hash,
        };
        let observed = owner.commit_approved(staged.prepared, approval)?;
        ensure!(
            observed.pending_marker_rlp.is_empty()
                && observed.provenance_rlp == request.concrete_provenance_rlp,
            "commit observation mismatch"
        );
        let reopened = ConcreteStateLifecycle::open(&self.path, self.chain_id, observed.committed)?;
        *self.owner.borrow_mut() = Some(reopened);
        Ok(FinalChainExternalEvmStateCommitResult {
            request_id: request.request_id,
            state_api_epoch: request.state_api_epoch,
            plan_id: request.plan_id,
            period: request.period,
            publication_block_hash: request.publication_block_hash,
            prior_state: request.prior_state,
            post_transaction_state_root: request.post_transaction_state_root,
            post_rewards_state_root: request.post_rewards_state_root,
            concrete_marker_rlp: request.concrete_marker_rlp.clone(),
            concrete_projection_rlp: request.concrete_projection_rlp.clone(),
            concrete_projection_hash: request.concrete_projection_hash,
            concrete_provenance_rlp: request.concrete_provenance_rlp.clone(),
            committed_state: Some(FinalChainExternalEvmCommittedStateDescriptor {
                period: observed.committed.period,
                state_root: observed.committed.state_root,
            }),
            status: FINAL_CHAIN_EVM_LIFECYCLE_STATUS_COMMITTED,
            error_code: String::new(),
        })
    }
}

mod rewards;
use rewards::{commit_empty_period, validate_zero_effect_reward_request};
