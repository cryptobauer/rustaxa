//! Exercise imported slashing against the Go fixture's signed votes and storage keys.

use crate::final_chain::{
    SLASHING_CONTRACT_ADDRESS, SLASHING_GET_JAIL_BLOCK_SELECTOR,
    SLASHING_GET_JAILED_VALIDATORS_SELECTOR,
};
use crate::native_projection_context::FinalChainNativeRawRead;
use crate::native_session::{context_replay::ContextRead, *};
use anyhow::Result;
use rustaxa_types::concrete_state::{ConcreteRead, ConcreteStorageKey};

pub(super) const OFFENDER: [u8; 20] = [
    0x58, 0xda, 0x99, 0x0a, 0x8f, 0x4a, 0x3a, 0x6c, 0xa7, 0xcb, 0x63, 0x15, 0xd6, 0x8a, 0x14, 0x01,
    0x05, 0x91, 0x73, 0x52,
];

fn hex_bytes(text: &str) -> Vec<u8> {
    (0..text.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&text[i..i + 2], 16).unwrap())
        .collect()
}

fn run(
    session: &mut FinalChainPreparedNativeSession,
    request: &mut FinalChainNativeRequest,
    state: &dyn FinalChainNativeStateRead,
) -> Result<FinalChainNativeOutcome> {
    request.id.sequence += 1;
    let quote = session.prepare(request, state)?;
    match session.invoke(request, quote, state)? {
        FinalChainNativeInvocationResult::Completed(outcome) => Ok(outcome),
        _ => anyhow::bail!("Expected completed slashing invocation"),
    }
}

struct JournalRead<'a>(&'a rustaxa_storage::ConcreteCheckpointReaders);

impl FinalChainNativeStateRead for JournalRead<'_> {
    fn account(
        &self,
        address: [u8; 20],
    ) -> Result<FinalChainNativeAccount, FinalChainNativeStateReadError> {
        ConcreteCheckpointNativeStateRead::new(self.0, self.0.committed_identity())?
            .account(address)
    }

    fn raw_storage(
        &self,
        address: [u8; 20],
        key: &ConcreteStorageKey,
    ) -> Result<ConcreteRead<Vec<u8>>, FinalChainNativeStateReadError> {
        let id = self.0.committed_identity();
        Ok(self
            .0
            .verify_storage_path_at(id, address, *key)?
            .native_value(id, self.0.storage_at(id, address, *key))?)
    }
}

pub(super) fn check(
    owner: &crate::FinalChain,
    session: &mut FinalChainPreparedNativeSession,
    request: &mut FinalChainNativeRequest,
    readers: &rustaxa_storage::ConcreteCheckpointReaders,
) -> Result<()> {
    let journal = JournalRead(readers);
    let state = &journal;
    let input: serde_json::Value = serde_json::from_str(include_str!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/tests/fixtures/native_session_inputs.json"
    )))?;
    let transaction = input["periods"][3]["transactions"]
        .as_array()
        .unwrap()
        .iter()
        .find(|tx| tx["name"] == "slash_a")
        .unwrap();
    request.contract = SLASHING_CONTRACT_ADDRESS;
    request.state_address = SLASHING_CONTRACT_ADDRESS;
    request.input = hex_bytes(transaction["input"].as_str().unwrap());
    let proof = run(session, request, state)?;
    assert_eq!(proof.status, FinalChainNativeStatus::Success);
    assert_eq!(proof.gas_used.as_u64(), 20_000);
    assert_eq!(proof.logs.len(), 1);
    assert_eq!(proof.logs[0].address, SLASHING_CONTRACT_ADDRESS);
    assert_eq!(&proof.logs[0].topics[1][12..], OFFENDER);
    assert!(matches!(
        proof.account_mutations.as_slice(),
        [FinalChainNativeOrdinaryMutation::NonceReplace { .. }]
    ));
    assert_eq!(proof.raw_mutations.len(), 3);
    // taraxa-evm 6c7e533, commitDoubleVotingProof and CleanupJailedValidators at period 10.
    let expected_writes = [
        (
            "e932daf5c76baf666702fc46ac446e9146eba213e750933c2029c8bac499f2c0",
            "0a",
        ),
        (
            "0000000000000000000000000000000000000000000000000000000000000002",
            "d59458da990a8f4a3a6ca7cb6315d68a140105917352",
        ),
        (
            "dc35efc475e49bffe215eea886063ea790bde40e358685c728d52129f16ae9db",
            "01",
        ),
    ];
    let mut rows = std::collections::BTreeMap::new();
    for (change, (key, expected)) in proof.raw_mutations.iter().zip(expected_writes) {
        assert_eq!(change.address, SLASHING_CONTRACT_ADDRESS);
        assert_eq!(change.key.0.to_vec(), hex_bytes(key));
        let FinalChainNativeRawOperation::Put(value) = &change.operation else {
            anyhow::bail!("Expected slashing storage put");
        };
        assert_eq!(value.as_bytes(), hex_bytes(expected));
        rows.insert(change.key.0, value.as_bytes().to_vec());
    }
    let root = |values: &std::collections::BTreeMap<[u8; 32], Vec<u8>>| {
        triehash::sec_trie_root::<keccak_hasher::KeccakHasher, _, _, _>(
            values
                .iter()
                .map(|(k, v)| (*k, rlp::encode(&v.as_slice()).to_vec())),
        )
    };
    assert_eq!(
        root(&rows).to_vec(),
        hex_bytes("bf4a799b27f6a04f5f722fc98e5b3526a9bf5009c9935fe433a9330cf426b1e0")
    );
    let clean_rows: Vec<_> = rows
        .iter()
        .map(|(key, value)| FinalChainNativeRawRead {
            address: SLASHING_CONTRACT_ADDRESS,
            key: ConcreteStorageKey(*key),
            value: ConcreteRead::Present(value.clone()),
        })
        .collect();
    let overlay = ContextRead::new(&[], &clean_rows)?;
    let mut scheduler =
        crate::final_chain::reward_scheduler::FinalChainRewardSchedulerRuntime::new(9.into());
    scheduler.authorize_joint_startup(1, 9.into())?;
    scheduler.complete_recovery(1)?;
    let basis = scheduler.basis(1, 9.into(), 10.into(), [1; 32])?;
    let cleanup = crate::native_session::rewards::test_trie_slashing_cleanup(basis, &overlay)?;
    assert_eq!(cleanup.len(), 1);
    assert_eq!(cleanup[0].key, proof.raw_mutations[1].key);
    let FinalChainNativeRawOperation::Put(list) = &cleanup[0].operation else {
        anyhow::bail!("Expected slashing list cleanup");
    };
    rows.insert(cleanup[0].key.0, list.as_bytes().to_vec());
    assert_eq!(
        root(&rows).to_vec(),
        hex_bytes("4c5e75fa6eb918f06282a80dfa4a9ae182f81c088a5f470ee877ed9543368ae6")
    );

    // A reverted frame can remove the new EE account while Go still remembers
    // the accepted proof until the block commits.
    let overlay = ContextRead::new(&[], &[])?;
    let duplicate = run(session, request, &overlay)?;
    assert_eq!(
        duplicate.status,
        FinalChainNativeStatus::ContractFailure {
            error: "Existing double voting proof".into()
        }
    );
    assert!(duplicate.raw_mutations.is_empty());
    overlay.validate_consumed()?;

    request.input = SLASHING_GET_JAILED_VALIDATORS_SELECTOR.to_vec();
    let list = run(session, request, state)?;
    assert_eq!(list.gas_used.as_u64(), 5_000);
    let mut expected = [0; 64];
    expected[31] = 32;
    assert_eq!(list.output, expected);
    request.input = SLASHING_GET_JAIL_BLOCK_SELECTOR.to_vec();
    request.input.extend_from_slice(&[0; 12]);
    request.input.extend_from_slice(&OFFENDER);
    let jail = run(session, request, state)?;
    assert_eq!(jail.output, [0; 32]);
    for (input, expected) in [
        (request.input.clone(), jail.output),
        (
            SLASHING_GET_JAILED_VALIDATORS_SELECTOR.to_vec(),
            list.output,
        ),
    ] {
        let result = owner.call(rustaxa_types::FinalChainCallRequest {
            block_number: 9.into(),
            sender: [0; 20],
            receiver: Some(SLASHING_CONTRACT_ADDRESS),
            value: Default::default(),
            gas_price: Default::default(),
            gas_limit: 100_000.into(),
            input,
        })?;
        assert!(result.code_err.is_empty());
        assert_eq!(result.code_retval, expected);
    }
    Ok(())
}
