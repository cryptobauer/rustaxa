use super::*;

const VALIDATOR: [u8; 20] = [0x11; 20];
const OWNER: [u8; 20] = [0x22; 20];

fn legacy_row(facts: ValidatorFacts) -> Vec<u8> {
    let mut stream = rlp::RlpStream::new_list(4);
    stream
        .append(&facts.0)
        .append(&facts.1)
        .append(&facts.2)
        .append(&facts.3);
    stream.out().to_vec()
}

fn extended_row(facts: ValidatorFacts) -> Vec<u8> {
    let legacy = legacy_row(facts);
    let mut stream = rlp::RlpStream::new_list(2);
    stream.append_raw(&legacy, 1).append(&facts.4);
    stream.out().to_vec()
}

#[test]
fn checkpoint_commission_preserves_full_width_and_untouched_fields() {
    let stake = U256::from_big_endian(&[0xff; 32]);
    let facts = (stake, 100, 7, u64::MAX - 1, 19);
    let mut port = CheckpointJournalCommissionPort::from_reads(
        VALIDATOR,
        &ConcreteRead::Present(extended_row(facts)),
        &ConcreteRead::Present(OWNER.to_vec()),
        true,
    )
    .unwrap();

    let outcome =
        apply_set_commission(&mut port, OWNER, 125, FinalChainBlockNumber::new(10), 0, 0).unwrap();

    assert_eq!(outcome.status_code, 1);
    let replacement = port.take_authenticated_update().unwrap().replacement;
    assert_eq!(
        replacement,
        extended_row((stake, 125, 10, u64::MAX - 1, 19))
    );
    let decoded = decode_validator_facts(&replacement, true).unwrap();
    assert_eq!(decoded, (stake, 125, 10, u64::MAX - 1, 19));
}

#[test]
fn active_extended_serializer_upgrades_legacy_fallback() {
    let facts = (U256::from(99), 100, 7, 8, 0);
    let mut port = CheckpointJournalCommissionPort::from_reads(
        VALIDATOR,
        &ConcreteRead::Present(legacy_row(facts)),
        &ConcreteRead::Present(OWNER.to_vec()),
        true,
    )
    .unwrap();

    apply_set_commission(&mut port, OWNER, 101, FinalChainBlockNumber::new(8), 0, 0).unwrap();

    let replacement = port.take_authenticated_update().unwrap().replacement;
    assert_eq!(replacement, extended_row((U256::from(99), 101, 8, 8, 0)));
    assert_eq!(rlp::Rlp::new(&replacement).item_count().unwrap(), 2);
    assert_eq!(
        decode_validator_facts(&replacement, true).unwrap(),
        (U256::from(99), 101, 8, 8, 0)
    );
}

#[test]
fn checkpoint_dependencies_fail_closed_and_failure_does_not_replace() {
    let facts = (U256::from(99), 100, 7, 8, 0);
    assert!(matches!(
        CheckpointJournalCommissionPort::from_reads(
            VALIDATOR,
            &ConcreteRead::Tombstone,
            &ConcreteRead::Present(OWNER.to_vec()),
            true,
        ),
        Err(FinalChainNativeSessionError::RawIntegrity(_))
    ));
    assert!(matches!(
        CheckpointJournalCommissionPort::from_reads(
            VALIDATOR,
            &ConcreteRead::Present(extended_row(facts)),
            &ConcreteRead::Absent,
            true,
        ),
        Err(FinalChainNativeSessionError::RawIntegrity(_))
    ));

    let mut port = CheckpointJournalCommissionPort::from_reads(
        VALIDATOR,
        &ConcreteRead::Present(extended_row(facts)),
        &ConcreteRead::Present(OWNER.to_vec()),
        true,
    )
    .unwrap();
    let outcome = apply_set_commission(
        &mut port,
        [0x33; 20],
        101,
        FinalChainBlockNumber::new(8),
        0,
        0,
    )
    .unwrap();
    assert_eq!(outcome.status_code, 0);
    assert!(port.take_authenticated_update().is_none());
}
