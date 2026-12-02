use super::*;
use crate::consensus_application::consensus_application_test_bootstrap;
use rustaxa_types::{FinalChainAccountBalance, FinalChainNonce};
use std::path::PathBuf;

fn amount(value: u64) -> DposTokenAmount {
    ethereum_types::U256::from(value).into()
}
fn account(value: &[u8]) -> Account {
    Account {
        nonce: FinalChainNonce::zero(),
        balance: FinalChainAccountBalance::from_snapshot_bytes(value).unwrap(),
        storage_root_hash: [0; 32],
        code_hash: [0; 32],
        code_size: 0,
    }
}
fn fixture() -> (NativeConfigurationSeed, ConsensusApplicationConfig) {
    let bootstrap = consensus_application_test_bootstrap(PathBuf::new(), vec![], 0);
    let mut config = bootstrap.consensus;
    let dpos = GenesisDposConfig {
        eligibility_balance_threshold: amount(1),
        vote_eligibility_balance_step: amount(2),
        validator_maximum_stake: amount(3),
        minimum_deposit: amount(4),
        commission_change_delta: 5,
        commission_change_frequency: 6,
        delegation_delay: 7,
        dag_vdf_sortition_total_vote_count_until_period: 8.into(),
    };
    let rewards = FinalChainRewardsConfig {
        committee_size: 1,
        magnolia_period: 2.into(),
        phalaenopsis_period: 3.into(),
        aspen_part_one_period: 4.into(),
        fix_claim_all_block_num: 5.into(),
        fix_redelegate_block_num: 6.into(),
        aspen_part_two_period: 7.into(),
        redelegations: vec![
            RedelegationCorrection {
                validator: [11; 20],
                delegator: [12; 20],
                amount: amount(13),
            },
            RedelegationCorrection {
                validator: [14; 20],
                delegator: [15; 20],
                amount: amount(16),
            },
        ],
        max_block_author_reward_percent: 9,
        dag_proposers_reward_percent: 10,
        yield_percentage: 11,
        dpos_blocks_per_year: 12,
        dpos_delegation_locking_period: 13,
        cornus_period: 14.into(),
        cornus_delegation_locking_period: 15,
        genesis_balance_sum: Some(amount(16)),
        aspen_max_supply: amount(17),
        aspen_generated_rewards: amount(18),
        cacti_period: 19.into(),
        cacti_delegation_locking_period: 20,
        magnolia_jail_time: 21,
        cacti_jail_time: 22,
        rewards_distribution_frequency: vec![(24.into(), 25), (26.into(), 27)],
    };
    config.pbft.network_identity.chain_id = 9;
    config.pbft.network_identity.genesis_hash = [10; 32];
    config.pbft.process_synced_policy.chain_id = 9;
    config.pbft.magnolia_activation_period = rewards.magnolia_period.as_u64();
    config.pbft.cacti_block = rewards.cacti_period.as_u64();
    config.pbft.cornus_activation_period = rewards.cornus_period.as_u64();
    config.pbft.committee_size = u64::from(rewards.committee_size);
    config.pbft.process_synced_policy.dpos_blocks_per_year = rewards.dpos_blocks_per_year;
    config.pbft.ficus_activation_period = 5;
    config.dag_proposer.cornus_activation_period = config.pbft.cornus_activation_period;
    let accounts = HashMap::from([([1; 20], account(&[2])), ([3; 20], account(&[]))]);
    let validators = vec![
        GenesisValidator {
            address: [4; 20],
            vrf_key: [5; 32],
            total_stake: vec![6],
            delegations: vec![([7; 20], vec![8]), ([9; 20], vec![10])],
            metadata: GenesisValidatorMetadata {
                owner: [11; 20],
                commission: 12,
                description: "description".into(),
                endpoint: "endpoint".into(),
            },
        },
        GenesisValidator {
            address: [13; 20],
            vrf_key: [14; 32],
            total_stake: vec![],
            delegations: vec![],
            metadata: GenesisValidatorMetadata::default(),
        },
    ];
    let seed = NativeConfigurationInput::capture(
        1.into(),
        2,
        H256([3; 32]),
        true,
        5.into(),
        &accounts,
        &validators,
        &dpos,
        Some(amount(6)),
    )
    .finish(&rewards);
    (seed, config)
}
fn root(
    seed: &NativeConfigurationSeed,
    config: &ConsensusApplicationConfig,
) -> Result<ExecutionConfiguration, ConfigurationUnavailable> {
    ExecutionConfiguration::compose(
        H256([10; 32]),
        &seed.fixed(CorrectionStage::Historical),
        config,
        [17; 20],
    )
}

// This encoder uses the RLP byte rules directly, without the production RLP builder.
enum Item {
    Bytes(Vec<u8>),
    List(Vec<Item>),
}
fn b(bytes: &[u8]) -> Item {
    Item::Bytes(bytes.to_vec())
}
fn n(value: u64, width: usize) -> Item {
    let mut bytes = vec![0; width];
    let source = value.to_be_bytes();
    let count = width.min(8);
    bytes[width - count..].copy_from_slice(&source[8 - count..]);
    b(&bytes)
}
fn l(items: Vec<Item>) -> Item {
    Item::List(items)
}
fn encode(item: &Item) -> Vec<u8> {
    let (payload, offset) = match item {
        Item::Bytes(value) if value.len() == 1 && value[0] < 128 => return value.clone(),
        Item::Bytes(value) => (value.clone(), 128u8),
        Item::List(values) => (values.iter().flat_map(encode).collect(), 192u8),
    };
    let mut result = if payload.len() < 56 {
        vec![offset + payload.len() as u8]
    } else {
        let bytes = (payload.len() as u64).to_be_bytes();
        let start = bytes.iter().position(|byte| *byte != 0).unwrap();
        let mut prefix = vec![offset + 55 + (8 - start) as u8];
        prefix.extend(&bytes[start..]);
        prefix
    };
    result.extend(payload);
    result
}
fn expected_native() -> Item {
    l(vec![
        b(b"rustaxa-final-chain-constructor-configuration"),
        n(1, 2),
        n(1, 8),
        n(2, 8),
        b(&[3; 32]),
        n(1, 1),
        n(5, 8),
        l(vec![
            l(vec![b(&[1; 20]), b(&[2])]),
            l(vec![b(&[3; 20]), b(&[])]),
        ]),
        l(vec![
            l(vec![
                b(&[4; 20]),
                b(&[5; 32]),
                b(&[6]),
                l(vec![
                    l(vec![b(&[7; 20]), b(&[8])]),
                    l(vec![b(&[9; 20]), b(&[10])]),
                ]),
                b(&[11; 20]),
                n(12, 2),
                b(b"description"),
                b(b"endpoint"),
            ]),
            l(vec![
                b(&[13; 20]),
                b(&[14; 32]),
                b(&[]),
                l(vec![]),
                b(&[0; 20]),
                n(0, 2),
                b(&[]),
                b(&[]),
            ]),
        ]),
        l(vec![
            n(1, 32),
            n(2, 32),
            n(3, 32),
            n(4, 32),
            n(5, 2),
            n(6, 4),
            n(7, 8),
            n(8, 8),
        ]),
        l(vec![
            n(1, 4),
            n(2, 8),
            n(3, 8),
            n(4, 8),
            n(5, 8),
            n(6, 8),
            n(7, 8),
            l(vec![
                l(vec![b(&[11; 20]), b(&[12; 20]), n(13, 32)]),
                l(vec![b(&[14; 20]), b(&[15; 20]), n(16, 32)]),
            ]),
            n(9, 2),
            n(10, 2),
            n(11, 2),
            n(12, 4),
            n(13, 8),
            n(14, 8),
            n(15, 8),
            l(vec![n(16, 32)]),
            n(17, 32),
            n(18, 32),
            n(19, 8),
            n(20, 8),
            n(21, 8),
            n(22, 8),
            l(vec![
                l(vec![n(24, 8), n(25, 4)]),
                l(vec![n(26, 8), n(27, 4)]),
            ]),
        ]),
        l(vec![n(6, 32)]),
        l(vec![n(0, 1), n(0, 1)]),
    ])
}
fn expected_root() -> Vec<u8> {
    encode(&l(vec![
        b(b"rustaxa-execution-configuration"),
        n(1, 2),
        n(9, 8),
        b(&[10; 32]),
        b(&[1; 32]),
        n(100, 8),
        expected_native(),
        l(vec![b(&[17; 20]), n(10, 8), n(10_000_000, 8)]),
        l(vec![
            n(100, 4),
            n(19, 8),
            n(100, 4),
            n(1500, 4),
            n(500, 4),
            n(10, 4),
            n(10, 4),
            n(400, 4),
            n(12, 4),
        ]),
        l(vec![n(1_000_000, 8), n(14, 8), n(1_000_000, 8)]),
    ]))
}

mod input_order;
mod preparation;
mod schema;
