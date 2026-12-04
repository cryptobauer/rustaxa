//! Canonical genesis storage bytes for the legacy chain identity.

use crate::codec::rlp::dag::encode_signed_dag_block;
use crate::dag::DagBlock;
use ethereum_types::{H160, H256, U256};
use rlp::RlpStream;
use std::collections::BTreeMap;

/// Fields committed to by the storage genesis identity.
/// Fork schedules and runtime values that are outside the legacy encoding
/// are held by the configuration owner.
pub struct StorageGenesis<'a> {
    pub dag_block: &'a DagBlock,
    pub gas_price: [u64; 3],
    pub sortition_changes: u16,
    pub sortition_targets: [u16; 2],
    pub sortition_changing_interval: u16,
    pub sortition_computation_interval: u16,
    pub pbft: [u64; 6],
    pub chain_id: u64,
    pub initial_balances: &'a BTreeMap<H160, U256>,
    pub dpos: &'a GenesisDpos,
    pub dag_gas_limit: u64,
    pub dag_shard: u16,
}

/// DPoS fields stored in the identity, with original validator order.
pub struct GenesisDpos {
    pub eligibility_balance_threshold: U256,
    pub vote_eligibility_balance_step: U256,
    pub validator_maximum_stake: U256,
    pub minimum_deposit: U256,
    pub max_block_author_reward: u16,
    pub dag_proposers_reward: u16,
    pub commission_change_delta: u16,
    pub commission_change_frequency: u32,
    pub delegation_delay: u32,
    pub delegation_locking_period: u32,
    pub blocks_per_year: u32,
    pub yield_percentage: u16,
    pub validators: Vec<GenesisValidator>,
}

/// Validator fields stored in the identity. Delegations sort by address.
pub struct GenesisValidator {
    pub address: H160,
    pub owner: H160,
    pub vrf_key: H256,
    pub commission: u16,
    pub endpoint: String,
    pub description: String,
    pub delegations: BTreeMap<H160, U256>,
}

/// Encodes the proof carried by a level-zero DAG genesis block.
/// It has an all-zero VRF proof, two empty solutions, and zero difficulty.
pub fn encode_default_genesis_vdf() -> Vec<u8> {
    let mut stream = RlpStream::new_list(4);
    stream.append(&[0_u8; 80].as_slice());
    stream.append_empty_data();
    stream.append_empty_data();
    stream.append(&0_u16);
    stream.out().to_vec()
}

/// Encodes the storage genesis as a six-element list. The DAG block and
/// parameter encodings are byte strings. State is a nested list.
pub fn encode_storage_genesis(genesis: &StorageGenesis<'_>) -> Vec<u8> {
    let mut stream = RlpStream::new_list(6);
    stream.append(&encode_signed_dag_block(genesis.dag_block));
    let mut gas_price = RlpStream::new_list(2);
    // The legacy encoder puts the third integer after the two-element list.
    for field in genesis.gas_price {
        gas_price.append(&field);
    }
    stream.append(&gas_price.out().as_ref());

    let mut sortition = RlpStream::new_list(4);
    sortition.append(&genesis.sortition_changes);
    sortition.append_list(&genesis.sortition_targets);
    sortition.append(&genesis.sortition_changing_interval);
    sortition.append(&genesis.sortition_computation_interval);
    stream.append(&sortition.out().as_ref());

    let mut pbft = RlpStream::new();
    pbft.append_list(&genesis.pbft);
    stream.append(&pbft.out().as_ref());

    stream.begin_list(3);
    stream.begin_list(1).append(&genesis.chain_id);
    append_balances(&mut stream, genesis.initial_balances);
    append_dpos(&mut stream, genesis.dpos);

    let mut dag = RlpStream::new_list(2);
    dag.append(&genesis.dag_gas_limit);
    let mut shard = RlpStream::new_list(1);
    shard.append(&genesis.dag_shard);
    dag.append(&shard.out().as_ref());
    stream.append(&dag.out().as_ref());
    stream.out().to_vec()
}

fn append_balances(stream: &mut RlpStream, balances: &BTreeMap<H160, U256>) {
    stream.begin_list(balances.len());
    for (address, balance) in balances {
        stream.begin_list(2).append(address).append(balance);
    }
}

/// Encodes the configuration saved by Taraxa StateAPI in its DPoS history column.
pub fn encode_dpos_config(dpos: &GenesisDpos) -> Vec<u8> {
    let mut stream = RlpStream::new();
    append_dpos(&mut stream, dpos);
    stream.out().to_vec()
}

fn append_dpos(stream: &mut RlpStream, dpos: &GenesisDpos) {
    stream.begin_list(13);
    stream.append(&dpos.eligibility_balance_threshold);
    stream.append(&dpos.vote_eligibility_balance_step);
    stream.append(&dpos.validator_maximum_stake);
    stream.append(&dpos.minimum_deposit);
    stream.append(&dpos.max_block_author_reward);
    stream.append(&dpos.dag_proposers_reward);
    stream.append(&dpos.commission_change_delta);
    stream.append(&dpos.commission_change_frequency);
    stream.append(&dpos.delegation_delay);
    stream.append(&dpos.delegation_locking_period);
    stream.append(&dpos.blocks_per_year);
    stream.append(&dpos.yield_percentage);
    stream.begin_list(dpos.validators.len());
    for validator in &dpos.validators {
        stream.begin_list(7);
        stream.append(&validator.address);
        stream.append(&validator.owner);
        stream.append(&validator.vrf_key);
        stream.append(&validator.commission);
        stream.append(&validator.endpoint);
        stream.append(&validator.description);
        append_balances(stream, &validator.delegations);
    }
}
