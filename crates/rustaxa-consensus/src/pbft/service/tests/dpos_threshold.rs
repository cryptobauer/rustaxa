//! Checks vote thresholds and native DPoS count and eligibility.

use super::*;

fn threshold_fact(period: u64) -> PbftTwoTPlusOneThresholdFact {
    PbftTwoTPlusOneThresholdFact {
        pbft_period: period,
        vote_type: PbftVoteType::Cert,
        current_pbft_chain_size: 0,
        committee_size: 100,
        number_of_proposers: 20,
        has_total_dpos_votes_count: false,
        total_dpos_votes_count: 0,
        future_dpos_state: false,
        unknown_error: false,
    }
}

#[test]
fn composed_threshold_uses_native_chain_and_final_chain_state() {
    let (_path, storage) = temp_storage("pbft_service_threshold_ready");
    let service = PbftService::restore(storage.clone(), config(0)).unwrap();
    let voter = voter_from_secret(&NODE_SECRET);
    let final_chain = final_chain_with_vote_validator(
        storage,
        voter,
        vrf::public_key_from_secret(&VRF_SECRET).unwrap(),
        5_000,
    );

    let mut request = threshold_fact(0);
    request.has_total_dpos_votes_count = true;
    request.total_dpos_votes_count = 999;
    request.future_dpos_state = true;
    request.unknown_error = true;
    let plan = service
        .verified_votes_two_t_plus_one_threshold_with_final_chain(&final_chain, request)
        .unwrap();

    assert_eq!(plan.status, PbftTwoTPlusOneThresholdStatus::Available);
    assert!(plan.has_threshold);
    assert_eq!(plan.threshold, 4);
}

#[test]
fn composed_threshold_reports_future_final_chain_state() {
    let (_path, storage) = temp_storage("pbft_service_threshold_future");
    let service = PbftService::restore(storage.clone(), config(0)).unwrap();
    let voter = voter_from_secret(&NODE_SECRET);
    let final_chain = final_chain_with_vote_validator(
        storage,
        voter,
        vrf::public_key_from_secret(&VRF_SECRET).unwrap(),
        5_000,
    );

    let plan = service
        .verified_votes_two_t_plus_one_threshold_with_final_chain(&final_chain, threshold_fact(1))
        .unwrap();

    assert_eq!(plan.status, PbftTwoTPlusOneThresholdStatus::FutureDposState);
    assert!(!plan.has_threshold);
    assert_eq!(plan.error_code, "PBFT_TWO_T_PLUS_ONE_FUTURE_DPOS_STATE");
}

#[test]
fn composed_threshold_cache_hit_skips_final_chain_state() {
    let (_path, storage) = temp_storage("pbft_service_threshold_cache");
    let service = PbftService::restore(storage.clone(), config(0)).unwrap();
    let voter = voter_from_secret(&NODE_SECRET);
    let final_chain = final_chain_with_vote_validator(
        storage,
        voter,
        vrf::public_key_from_secret(&VRF_SECRET).unwrap(),
        5_000,
    );
    let mut seeded = threshold_fact(1);
    seeded.current_pbft_chain_size = 1;
    seeded.has_total_dpos_votes_count = true;
    seeded.total_dpos_votes_count = 100;
    let seeded_plan = service
        .verified_votes()
        .lock()
        .unwrap()
        .plan_two_t_plus_one_threshold(seeded);
    assert!(seeded_plan.cached);

    let cached = service
        .verified_votes_two_t_plus_one_threshold_with_final_chain(&final_chain, threshold_fact(1))
        .unwrap();

    assert_eq!(cached.status, PbftTwoTPlusOneThresholdStatus::Available);
    assert_eq!(cached.threshold, seeded_plan.threshold);
    assert!(cached.cache_hit);
}

#[test]
fn composed_service_collects_pbft_dpos_total_vote_count() {
    let (service, final_chain) = service_with_test_chain(5_000, NODE_SECRET);
    let ready = service
        .collect_dpos_total_vote_count(
            &final_chain,
            crate::pbft_vote_generation::PbftFinalChainDposTotalVoteCountRequest { period: 0 },
        )
        .expect("ready total-vote lookup should return data");

    assert_eq!(ready.status.as_u8(), 0);
    assert!(ready.status.is_ready());
    assert_eq!(ready.status.data_or_zero(), 5);
    assert_eq!(
        ready.last_block_number,
        rustaxa_types::FinalChainBlockNumber::GENESIS
    );

    let future = service
        .collect_dpos_total_vote_count(
            &final_chain,
            crate::pbft_vote_generation::PbftFinalChainDposTotalVoteCountRequest { period: 99 },
        )
        .expect("future total-vote lookup should be returned as unavailable data");
    assert_eq!(future.status.as_u8(), 1);
    assert!(future.status.is_unavailable());
    assert_eq!(
        future.status.error_code(),
        "PBFT_FINAL_CHAIN_TOTAL_VOTES_FUTURE_PERIOD"
    );
}

#[test]
fn composed_service_collects_pbft_dpos_wallet_aggregate_vote_count() {
    let (service, final_chain) = service_with_test_chain(5_000, NODE_SECRET);
    let validator = voter_from_secret(&NODE_SECRET);
    let ready = service
        .collect_dpos_wallet_aggregate_vote_count(
            &final_chain,
            crate::pbft_vote_generation::PbftFinalChainDposWalletAggregateVoteCountRequest {
                period: 0,
                eligible_wallet_period: 0,
                addresses: vec![H160::from(validator), H160::from([0xA1; 20])],
            },
        )
        .expect("ready aggregate vote lookup should return data");

    assert_eq!(ready.status.as_u8(), 0);
    assert!(ready.status.is_ready());
    assert!(ready.eligible_wallet_period_ready);
    assert_eq!(ready.status.data_or_zero(), 5);

    let duplicate = service
        .collect_dpos_wallet_aggregate_vote_count(
            &final_chain,
            crate::pbft_vote_generation::PbftFinalChainDposWalletAggregateVoteCountRequest {
                period: 0,
                eligible_wallet_period: 0,
                addresses: vec![H160::from(validator), H160::from(validator)],
            },
        )
        .expect("duplicate wallets remain part of the aggregate");
    assert_eq!(duplicate.status.data_or_zero(), 10);
    assert!(duplicate.eligible_wallet_period_ready);

    let empty_future = service
        .collect_dpos_wallet_aggregate_vote_count(
            &final_chain,
            crate::pbft_vote_generation::PbftFinalChainDposWalletAggregateVoteCountRequest {
                period: 99,
                eligible_wallet_period: 99,
                addresses: Vec::new(),
            },
        )
        .expect("empty aggregates do not require period state");
    assert!(empty_future.status.is_ready());
    assert_eq!(empty_future.status.data_or_zero(), 0);
    assert!(empty_future.eligible_wallet_period_ready);

    let ready_future = service
        .collect_dpos_wallet_aggregate_vote_count(
            &final_chain,
            crate::pbft_vote_generation::PbftFinalChainDposWalletAggregateVoteCountRequest {
                period: 0,
                eligible_wallet_period: 1,
                addresses: vec![H160::from(validator)],
            },
        )
        .expect("period mismatch must short-circuit with deterministic unavailable data");
    assert_eq!(ready_future.status.as_u8(), 1);
    assert!(ready_future.status.is_unavailable());
    assert!(!ready_future.eligible_wallet_period_ready);
    assert_eq!(
        ready_future.status.error_code(),
        "PBFT_FINAL_CHAIN_WALLET_AGGREGATE_PERIOD_MISMATCH"
    );

    let unavailable = service
        .collect_dpos_wallet_aggregate_vote_count(
            &final_chain,
            crate::pbft_vote_generation::PbftFinalChainDposWalletAggregateVoteCountRequest {
                period: 99,
                eligible_wallet_period: 99,
                addresses: vec![H160::from(validator)],
            },
        )
        .expect("future aggregate vote lookup should be returned as unavailable data");
    assert_eq!(unavailable.status.as_u8(), 1);
    assert!(unavailable.status.is_unavailable());
    assert!(unavailable.eligible_wallet_period_ready);
    assert_eq!(
        unavailable.status.error_code(),
        "PBFT_FINAL_CHAIN_WALLET_VOTES_FUTURE_PERIOD"
    );
}

#[test]
fn composed_service_collects_pbft_dpos_wallet_eligibility() {
    let (service, final_chain) = service_with_test_chain(5_000, NODE_SECRET);
    let validator = voter_from_secret(&NODE_SECRET);
    let ready = service
        .collect_dpos_wallet_eligibility(
            &final_chain,
            crate::pbft_vote_generation::PbftFinalChainDposWalletEligibilityRequest {
                period: 0,
                address: H160::from(validator),
            },
        )
        .expect("ready wallet eligibility lookup should return data");
    assert_eq!(ready.status.as_u8(), 0);
    assert!(ready.status.is_ready());
    assert!(ready.is_eligible());
    assert_eq!(ready.vote_count(), 5);

    let zero_stake = service
        .collect_dpos_wallet_eligibility(
            &final_chain,
            crate::pbft_vote_generation::PbftFinalChainDposWalletEligibilityRequest {
                period: 0,
                address: H160::from([0xA1; 20]),
            },
        )
        .expect("zero-stake wallet lookup should be ready with zero values");
    assert_eq!(zero_stake.status.as_u8(), 0);
    assert!(zero_stake.status.is_ready());
    assert!(!zero_stake.is_eligible());
    assert_eq!(zero_stake.vote_count(), 0);
}

#[test]
fn composed_service_collects_pbft_dpos_wallet_eligibility_batch() {
    let (service, final_chain) = service_with_test_chain(5_000, NODE_SECRET);
    let validator = voter_from_secret(&NODE_SECRET);
    let ready = service
        .collect_dpos_wallet_eligibility_batch(
            &final_chain,
            crate::pbft_vote_generation::PbftFinalChainDposWalletEligibilityBatchRequest {
                period: 0,
                addresses: vec![H160::from(validator), H160::from([0xA1; 20])],
            },
        )
        .expect("ready wallet batch lookup should return data");
    assert_eq!(ready.status.as_u8(), 0);
    assert!(ready.status.is_ready());
    assert_eq!(ready.address_facts.len(), 2);
    assert_eq!(ready.address_facts[0].status.as_u8(), 0);
    assert_eq!(ready.address_facts[1].status.as_u8(), 0);
    assert!(ready.address_facts[0].is_eligible());
    assert_eq!(ready.address_facts[0].vote_count(), 5);
    assert!(!ready.address_facts[1].is_eligible());
    assert_eq!(ready.address_facts[1].vote_count(), 0);

    let empty_future = service
        .collect_dpos_wallet_eligibility_batch(
            &final_chain,
            crate::pbft_vote_generation::PbftFinalChainDposWalletEligibilityBatchRequest {
                period: 99,
                addresses: Vec::new(),
            },
        )
        .expect("empty batches do not require period state");
    assert!(empty_future.status.is_ready());
    assert!(empty_future.address_facts.is_empty());

    let unavailable = service
        .collect_dpos_wallet_eligibility_batch(
            &final_chain,
            crate::pbft_vote_generation::PbftFinalChainDposWalletEligibilityBatchRequest {
                period: 99,
                addresses: vec![H160::from(validator), H160::from([0xA1; 20])],
            },
        )
        .expect("future batch lookup should be returned as unavailable data");
    assert_eq!(unavailable.status.as_u8(), 1);
    assert!(unavailable.status.is_unavailable());
    assert_eq!(unavailable.address_facts[0].status.as_u8(), 1);
    assert_eq!(
        unavailable.address_facts[0].status.error_code(),
        "PBFT_FINAL_CHAIN_ADDRESS_FACT_FUTURE_PERIOD"
    );
}
