//! Checks vote admission across a FinalChain state change.

use super::*;

#[test]
fn network_retries_the_same_future_vote_after_final_chain_advances() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let storage = Arc::new(Storage::new(Config::new(dir.path().into()))?);
    let mut policy = config(0);
    policy.committee_size = 5;
    let service = PbftService::restore_with_deferred_manager_step(storage.clone(), policy)?;
    service.enable_validator_vote_metrics();
    let chain = final_chain_with_vote_validator(
        storage,
        voter_from_secret(&NODE_SECRET),
        vrf::public_key_from_secret(&VRF_SECRET)?,
        5_000,
    );
    let vote = generated_vote_at_period(H256::repeat_byte(0x76), 2);
    let first = service.admit_network_verified_vote(&chain, &vote.vote_rlp, &[])?;
    assert_eq!(
        first.validation.status,
        PbftVoteValidationStatus::FutureDposState
    );
    assert!(!first.transaction.outcome.replay.inserted);
    assert_eq!(first.transport_facts(), PbftVoteAdmissionFacts::default());

    let (_, period) = signed_period_one_sync_packet(H256::from_low_u64_be(3));
    chain.finalize_block(Rlp::new(&period).at(0)?.as_raw().to_vec(), vec![], vec![])?;
    let retry = service.admit_network_verified_vote(&chain, &vote.vote_rlp, &[])?;
    assert!(retry.validation.accepted, "{:?}", retry.validation.status);
    assert!(retry.transport_facts().accepted);
    assert!(retry.transaction.outcome.replay.inserted);
    assert_eq!(
        service.validator_vote_counts(),
        ValidatorVoteCounts::default()
    );
    Ok(())
}
