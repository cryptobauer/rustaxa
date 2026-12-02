//! Hard errors, normal failures and successful slash retry in nested calls.

use super::*;

#[test]
fn successful_slash_parent_revert_keeps_proof_for_same_attempt_retry() {
    let key = k256::ecdsa::SigningKey::from_slice(&[0x52; 32]).unwrap();
    let public = key.verifying_key().to_encoded_point(false);
    let offender: [u8; 20] = keccak256(&public.as_bytes()[1..]).0[12..]
        .try_into()
        .unwrap();
    let path = scratch("slash-retry");
    let storage = Arc::new(Storage::new(Config::new(path.clone())).unwrap());
    let chain = FinalChain::new_with_rewards_config(
        storage.clone(),
        1_000_000.into(),
        0,
        vec![],
        vec![rustaxa_types::GenesisValidator {
            address: offender,
            vrf_key: [0; 32],
            total_stake: ethereum_types::U256::from(10_000).to_big_endian().to_vec(),
            delegations: vec![(
                offender,
                ethereum_types::U256::from(10_000).to_big_endian().to_vec(),
            )],
            metadata: rustaxa_types::GenesisValidatorMetadata {
                owner: offender,
                ..Default::default()
            },
        }],
        GenesisDposConfig {
            eligibility_balance_threshold: ethereum_types::U256::one().into(),
            ..Default::default()
        },
        FinalChainRewardsConfig {
            cornus_period: 0.into(),
            magnolia_jail_time: 2,
            ..Default::default()
        },
    )
    .unwrap()
    .with_correction_stage(STAGE);
    let owner = Owner {
        chain,
        storage,
        path,
    };
    let input = signed_proof();
    let root = [0xef; 20];
    let mut state = Reader::funded();
    let mut child = parent_code(20_000);
    child.pop();
    child.extend_from_slice(&[0x60, 0, 0x60, 0, 0xfd]);
    state.add_code(PARENT, child);
    let mut outer = vec![0x36, 0x60, 0, 0x60, 0, 0x37];
    for (address, slot) in [(PARENT, 1), (SLASH, 2)] {
        outer.extend_from_slice(&[0x60, 0, 0x60, 0, 0x36, 0x60, 0, 0x60, 0, 0x73]);
        outer.extend_from_slice(&address);
        outer.extend_from_slice(&[0x61, 0xff, 0xff, 0xf1, 0x15, 0x60, slot, 0x55]);
    }
    outer.push(0);
    state.add_code(root, outer);

    for _ in 0..2 {
        let mut journal = ExecutionJournal::new_with_correction_stage(state.clone(), STAGE);
        let mut port = mixed_native::MixedNativeExecutionPort::new(
            owner
                .chain
                .begin_native_session(1.into(), 0.into())
                .unwrap(),
        );
        let mut sequence = PeriodConsensusSequence::new(1.into());
        let result = completed(
            run(
                &mut journal,
                &mut port,
                &mut sequence,
                &tx(root, 1, input.clone()),
            )
            .unwrap(),
        );
        assert_eq!(result.status, CodeExecutionStatus::Success);
        assert!(result.logs.is_empty());
        assert_eq!(sequence.next_sequence(), 2);
        assert_eq!(
            journal.account(SENDER).unwrap().nonce,
            FinalChainNonce::from_u64(2)
        );
        assert_eq!(
            journal
                .account(SENDER)
                .unwrap()
                .balance
                .value()
                .to_biguint()
                .unwrap(),
            BigUint::from(10_000_000_u64 - result.gas_used.as_u64())
        );
        assert_eq!(
            journal.account(SLASH).unwrap().nonce,
            FinalChainNonce::from_u64(1)
        );
        assert_eq!(
            journal.ordinary_storage(PARENT, slot_one()).unwrap().1,
            BigUint::default()
        );
        let contexts = port.take_contexts();
        assert_eq!(contexts.len(), 2);
        assert_eq!(contexts[0].raw_mutations.len(), 3);
        assert!(contexts[1].raw_mutations.is_empty());
        let jail_key = ConcreteStorageKey(keccak256([vec![0], offender.to_vec()].concat()).0);
        let mut list_key = [0; 32];
        list_key[31] = 2;
        let mut list = RlpStream::new_list(1);
        list.append(&offender.as_slice());
        assert_eq!(
            journal.raw_storage(SLASH, jail_key).unwrap(),
            ConcreteRead::Present(vec![3])
        );
        assert_eq!(
            journal
                .raw_storage(SLASH, ConcreteStorageKey(list_key))
                .unwrap(),
            ConcreteRead::Present(list.out().to_vec())
        );
        let settled = journal.settle_transaction().unwrap();
        assert_eq!(settled.native_invocations.len(), 2);
        let first = &settled.native_invocations[0];
        assert_eq!(
            first.disposition,
            ConsensusNativeDisposition::OuterFrameReverted
        );
        assert_eq!(first.status, CodeExecutionStatus::Success);
        assert_eq!(first.gas_used.as_u64(), 20_000);
        assert_eq!(first.logs.len(), 1);
        let retry = &settled.native_invocations[1];
        assert_eq!(
            retry.disposition,
            ConsensusNativeDisposition::OwnFrameReverted
        );
        assert_eq!(
            retry.status,
            CodeExecutionStatus::Failure(CodeExecutionError::Native(NativeContractFailure {
                error: "Existing double voting proof".into()
            }))
        );
        assert_eq!(retry.gas_used.as_u64(), 20_000);
        assert!(retry.logs.is_empty());
        assert!(retry.output.is_empty());
        assert!(settled.logs.is_empty());
        assert_eq!(settled.writes.ordinary_storage.len(), 2);
        assert!(
            settled
                .writes
                .ordinary_storage
                .iter()
                .all(|write| write.address == root && write.value == BigUint::from(1_u8))
        );
    }
}
#[test]
fn actual_nested_call_hard_error_prevents_parent_continuation() {
    let owner = Owner::new();
    for input in malformed_inputs() {
        let mut state = Reader::funded();
        state.add_code(PARENT, parent_code(20_000));
        let mut journal = ExecutionJournal::new_with_correction_stage(state, STAGE);
        let mut port = mixed_native::MixedNativeExecutionPort::new(
            owner
                .chain
                .begin_native_session(1.into(), 0.into())
                .unwrap(),
        );
        let mut sequence = PeriodConsensusSequence::new(1.into());
        let error = run(
            &mut journal,
            &mut port,
            &mut sequence,
            &tx(PARENT, 1, input),
        )
        .unwrap_err();
        let ExecutionDriverError::Native(error) = error else {
            panic!("native hard error expected: {error:?}")
        };
        assert_hard(error);
        assert_eq!(sequence.next_sequence(), 1);
        assert!(journal.logs().is_empty());
        assert_eq!(
            journal
                .ordinary_storage(
                    PARENT,
                    ConcreteStorageKey({
                        let mut k = [0; 32];
                        k[31] = 1;
                        k
                    })
                )
                .unwrap()
                .1,
            BigUint::default()
        );
    }
}

#[test]
fn actual_nested_normal_failures_allow_parent_continuation() {
    let owner = Owner::new();
    let good_a = vote(&sortition(), 1);
    let good_b = vote(&sortition(), 2);
    for (input, gas) in [
        (vec![0xfa, 0xc7, 0xc9, 0x4a], 20_000),
        (abi(&good_a, &good_b), 20_000),
        (malformed_inputs()[0].clone(), 19_999),
    ] {
        let mut state = Reader::funded();
        state.add_code(PARENT, parent_code(gas));
        let mut journal = ExecutionJournal::new_with_correction_stage(state, STAGE);
        let mut port = mixed_native::MixedNativeExecutionPort::new(
            owner
                .chain
                .begin_native_session(1.into(), 0.into())
                .unwrap(),
        );
        let mut sequence = PeriodConsensusSequence::new(1.into());
        let result = completed(
            run(
                &mut journal,
                &mut port,
                &mut sequence,
                &tx(PARENT, 1, input),
            )
            .unwrap(),
        );
        assert_eq!(result.status, CodeExecutionStatus::Success);
        assert_eq!(result.logs.len(), 1);
        let settled = journal.settle_transaction().unwrap();
        assert_eq!(settled.native_invocations.len(), 1);
        let native = &settled.native_invocations[0];
        assert_eq!(native.required_gas.as_u64(), 20_000);
        assert_eq!(
            native.gas_used.as_u64(),
            if gas == 19_999 { 0 } else { 20_000 }
        );
        assert!(native.output.is_empty());
        assert!(native.logs.is_empty());
        assert_eq!(settled.writes.ordinary_storage.len(), 1);
        assert_eq!(
            settled.writes.ordinary_storage[0].value,
            BigUint::from(9_u8)
        );
        assert!(settled.writes.raw_storage.is_empty());
    }
}
