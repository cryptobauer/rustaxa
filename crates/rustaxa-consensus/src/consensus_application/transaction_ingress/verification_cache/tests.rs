use super::*;
use crate::consensus_application::{
    ConsensusApplication, ConsensusApplicationBootstrap, consensus_application_test_bootstrap,
};
use crate::transaction::queue::TransactionQueueInsertStatus;
use crate::{
    NETWORK_EFFECT_KIND_MARK_PEER_KNOWN, NetworkTransactionPacketContext,
    NetworkTransactionPacketReport,
};
use ethereum_types::{H160, U256};
use rlp::{Rlp, RlpStream};
use rustaxa_types::transaction::{LegacyTransactionInput, LegacyTransactionSigner};
use rustaxa_types::{FinalChainAccountBalance, GenesisAccount};

fn transaction_input(nonce: u64) -> LegacyTransactionInput {
    LegacyTransactionInput {
        nonce: nonce.into(),
        value: 3.into(),
        gas_price: 2.into(),
        gas: 21_000,
        data: Vec::new(),
        receiver: Some(H160::repeat_byte(0x44)),
        chain_id: 2_999,
    }
}

fn transaction_fixture(
    name: &str,
    queue_size: usize,
    signers: &[LegacyTransactionSigner],
) -> ConsensusApplicationBootstrap {
    let mut config =
        consensus_application_test_bootstrap(crate::test_paths::new_path(name), vec![], 0);
    config.consensus.pbft.network_identity.chain_id = 2_999;
    config.consensus.dag_transaction.transaction.queue_max_size = queue_size;
    config.final_chain.genesis_accounts = signers
        .iter()
        .map(|signer| GenesisAccount {
            address: signer.address().0,
            balance: FinalChainAccountBalance::new_account(U256::from(1_000_000)),
        })
        .collect();
    config
}

fn packet(
    root: &ConsensusApplication,
    members: &[&[u8]],
    peer_id: [u8; 64],
    id: u64,
) -> Result<NetworkTransactionPacketReport> {
    let mut packet = RlpStream::new_list(2);
    packet.begin_list(members.len());
    for member in members {
        packet.append_raw(member, 1);
    }
    packet.begin_list(0);
    root.network_api.ingest_transaction_packet(
        NetworkTransactionPacketContext {
            transport_lane: 0,
            peer_id,
            source_payload_id: id,
        },
        &packet.out(),
    )
}

#[test]
fn cache_hit_preserves_ordered_source_knowledge_across_peers() -> Result<()> {
    let signers = [
        LegacyTransactionSigner::new(&[0x33; 32])?,
        LegacyTransactionSigner::new(&[0x34; 32])?,
    ];
    let config = transaction_fixture("transaction_cache_peers", 64, &signers);
    let path = config.storage_path.clone();
    let root = config.bootstrap()?;
    let first = signers[0].sign(&transaction_input(1))?;
    let second = signers[1].sign(&transaction_input(1))?;
    let first_report = packet(&root, &[&first, &second], [7; 64], 1)?;
    assert!(first_report.decision.payload_accepted);
    for member in &first_report.transactions {
        assert!(member.submission.accepted && member.observe_transaction);
    }
    let hash = first_report.transactions[0].submission.transaction_hash;
    let admitted = &root.ingress.admitted_transactions;
    assert_eq!(
        admitted.lookup(hash, &first),
        Some(LegacyTransactionEnvelope::decode(&first)?)
    );
    assert!(admitted.lookup(hash, &second).is_none());
    let replay = packet(&root, &[&second.clone(), &first.clone()], [8; 64], 2)?;
    assert!(replay.decision.payload_accepted);
    let effects = root.network_api.drain_work(0, 2, true, 8)?.effects;
    assert_eq!(replay.transactions.len(), 2);
    assert_eq!(effects.len(), 2);
    for (index, (member, effect)) in replay.transactions.iter().zip(&effects).enumerate() {
        let original = &first_report.transactions[1 - index];
        assert_eq!(member.transaction_rlp, original.transaction_rlp);
        assert_eq!(
            member.submission.transaction_hash,
            original.submission.transaction_hash
        );
        assert_eq!(
            member.submission.queue_status,
            Some(TransactionQueueInsertStatus::Known)
        );
        assert!(!member.observe_transaction);
        assert_eq!(effect.kind, NETWORK_EFFECT_KIND_MARK_PEER_KNOWN);
        assert_eq!(effect.peer_id, [8; 64]);
        assert_eq!(effect.object_hash, member.submission.transaction_hash.0);
    }
    assert_eq!(root.ingress.transaction_verification_cache.stats().hits, 2);

    let replacement = signers[0].sign(&LegacyTransactionInput {
        gas_price: 3.into(),
        ..transaction_input(1)
    })?;
    let changed = packet(&root, &[&replacement], [8; 64], 3)?;
    assert_ne!(
        changed.transactions[0].submission.transaction_hash,
        first_report.transactions[0].submission.transaction_hash
    );
    assert!(changed.transactions[0].observe_transaction);

    let fields = Rlp::new(&replacement);
    let mut invalid = RlpStream::new_list(9);
    for index in 0..7 {
        invalid.append_raw(fields.at(index)?.as_raw(), 1);
    }
    invalid.append(&0u8).append(&0u8);
    let invalid = invalid.out();
    let invalid_only: &[&[u8]] = &[&invalid];
    let known_then_invalid: &[&[u8]] = &[&replacement, &invalid];
    for (id, members) in [(4, invalid_only), (5, known_then_invalid)] {
        let error = packet(&root, members, [8; 64], id).unwrap_err();
        assert_eq!(error.to_string(), "PUBLIC_TRANSACTION_SENDER_MISSING");
        assert!(
            root.network_api
                .drain_work(0, id, true, 8)?
                .effects
                .is_empty()
        );
    }
    let stats = root.ingress.transaction_verification_cache.stats();
    assert_eq!(stats.hits, 3);
    assert_eq!(stats.misses, 5);
    assert!(stats.retained_entries <= 3);
    drop(root);
    std::fs::remove_dir_all(path)?;
    Ok(())
}

#[test]
fn cache_hit_checks_the_current_head_and_cornus_rules() -> Result<()> {
    let signers = [LegacyTransactionSigner::new(&[0x33; 32])?];
    let mut config = transaction_fixture("transaction_cache_cornus", 64, &signers);
    config.consensus.pbft.cornus_activation_period = 1;
    let path = config.storage_path.clone();
    let root = config.bootstrap()?;
    let bytes = signers[0].sign(&LegacyTransactionInput {
        gas: 20_999,
        ..transaction_input(1)
    })?;
    let error = root
        .ingress
        .submit_packet_member_at_head(&bytes, &mut Some(1))
        .unwrap_err();
    assert_eq!(
        error.to_string(),
        "PUBLIC_TRANSACTION_ACCOUNT_FACTS_HEAD_MISMATCH"
    );
    assert_eq!(
        root.ingress
            .transaction_verification_cache
            .stats()
            .retained_entries,
        1
    );

    let hash = LegacyTransactionEnvelope::decode(&bytes)?.hash;
    assert!(
        root.ingress
            .admitted_transactions
            .lookup(hash, &bytes)
            .is_none()
    );
    let reference = include_bytes!("../../../../tests/fixtures/finalization_order/cpp-period.rlp");
    let block = Rlp::new(reference).at(0)?.as_raw().to_vec();
    root.final_chain.finalize_block(block, vec![], vec![])?;
    let error = root
        .ingress
        .submit_packet_member_at_head(&bytes, &mut Some(0))
        .unwrap_err();
    assert_eq!(
        error.to_string(),
        "PUBLIC_TRANSACTION_ACCOUNT_FACTS_HEAD_MISMATCH"
    );

    let result = packet(&root, &[&bytes], [8; 64], 1)?;
    let member = &result.transactions[0];
    assert!(!member.submission.accepted && !member.observe_transaction);
    assert_eq!(member.submission.message, "intrinsic gas too low");
    assert_eq!(root.ingress.transaction_verification_cache.stats().hits, 2);
    drop(root);
    std::fs::remove_dir_all(path)?;
    Ok(())
}

#[test]
fn cache_hit_rechecks_an_overflow_evicted_pool_member() -> Result<()> {
    let signers = (1..=21)
        .map(|n| LegacyTransactionSigner::new(&[n; 32]))
        .collect::<Result<Vec<_>>>()?;
    let config = transaction_fixture("transaction_cache_pool_eviction", 20, &signers);
    let path = config.storage_path.clone();
    let root = config.bootstrap()?;
    let original = signers[0].sign(&transaction_input(1))?;
    let result = packet(&root, &[&original], [7; 64], 1)?;
    let hash = result.transactions[0].submission.transaction_hash;
    assert!(result.transactions[0].observe_transaction);
    let cache = &root.ingress.transaction_verification_cache;
    let original_index = cache.hash.hash_one(original.as_slice()) as usize % SET_COUNT;

    let mut last = Vec::new();
    for (index, signer) in signers.iter().enumerate().skip(1) {
        let bytes = (1..)
            .map(|nonce| {
                signer.sign(&LegacyTransactionInput {
                    gas_price: 3.into(),
                    ..transaction_input(nonce)
                })
            })
            .find(|result| {
                !matches!(result, Ok(bytes) if cache.hash.hash_one(bytes.as_slice()) as usize % SET_COUNT == original_index)
            })
            .unwrap()?;
        let result = packet(&root, &[&bytes], [7; 64], index as u64 + 1)?;
        assert!(result.transactions[0].observe_transaction);
        last = bytes;
    }
    assert!(!root.dag_transaction.transaction_is_known(hash.0)?);
    let retry = packet(&root, &[&original], [8; 64], 22)?;
    assert_eq!(
        retry.transactions[0].submission.queue_status,
        Some(TransactionQueueInsertStatus::Overflow)
    );
    assert!(!retry.transactions[0].observe_transaction);

    let mut period_data = RlpStream::new_list(5);
    period_data
        .begin_list(0)
        .begin_list(0)
        .begin_list(0)
        .begin_list(1)
        .append_raw(&last, 1)
        .begin_list(0);
    let finalized = root
        .dag_transaction
        .transaction_update_finalized_status_from_period_data(1, 32, vec![], &period_data.out())?;
    assert_eq!(finalized.queue_erased.len(), 1);
    let retry = packet(&root, &[&original], [8; 64], 23)?;
    assert!(retry.transactions[0].observe_transaction);
    assert_eq!(retry.transactions[0].submission.transaction_hash, hash);
    assert_eq!(cache.stats().hits, 2);
    drop(root);
    std::fs::remove_dir_all(path)?;
    Ok(())
}

#[test]
fn cache_evicts_over_capacity_and_counts_retained_allocations() -> Result<()> {
    let signer = LegacyTransactionSigner::new(&[0x33; 32])?;
    let cache = TransactionVerificationCache::default();
    let mut evicted = None;
    for nonce in 0..=(WAYS * SET_COUNT) as u64 {
        let bytes = signer.sign(&transaction_input(nonce))?;
        if evicted.is_none() {
            let hash = cache.hash.hash_one(bytes.as_slice()) as usize;
            let state = cache.state.lock().unwrap();
            let set = &state.sets[hash % SET_COUNT];
            evicted = set.entries[set.insertion_index(hash)].as_deref().cloned();
        }
        let envelope = cache.decode(&bytes)?;
        assert_eq!(envelope.nonce, nonce.into());
        assert_eq!(envelope.rlp, bytes);
    }
    let stats = cache.stats();
    assert_eq!(stats.hits, 0);
    assert_eq!(stats.misses, (WAYS * SET_COUNT) as u64 + 1);
    assert!(stats.evictions > 0);
    assert_eq!(
        stats.retained_entries as u64 + stats.evictions,
        stats.misses
    );
    assert!(stats.retained_entries <= WAYS * SET_COUNT);
    assert!(
        stats.retained_bytes
            <= stats.retained_entries
                * (size_of::<LegacyTransactionEnvelope>() + MAX_ENTRY_BUFFER_BYTES)
    );
    let state = cache.state.lock().unwrap();
    let actual_bytes: usize = state
        .sets
        .iter()
        .flat_map(|set| &set.entries)
        .filter_map(Option::as_deref)
        .map(envelope_bytes)
        .sum();
    assert_eq!(actual_bytes, stats.retained_bytes);
    drop(state);

    let evicted = evicted.unwrap();
    assert_eq!(cache.decode(&evicted.rlp)?, evicted);
    assert_eq!(cache.stats().misses, stats.misses + 1);
    Ok(())
}

#[test]
fn oversized_combined_buffers_and_oversized_input_both_use_the_decoder() -> Result<()> {
    let signer = LegacyTransactionSigner::new(&[0x33; 32])?;
    let cache = TransactionVerificationCache::default();
    for data_size in [MAX_ENTRY_BUFFER_BYTES / 2, MAX_ENTRY_BUFFER_BYTES] {
        let bytes = signer.sign(&LegacyTransactionInput {
            data: vec![1; data_size],
            ..transaction_input(1)
        })?;
        let baseline = LegacyTransactionEnvelope::decode(&bytes)?;
        assert_eq!(cache.decode(&bytes)?, baseline);
        assert_eq!(cache.decode(&bytes)?, baseline);
    }
    assert_eq!(cache.stats().misses, 4);
    assert_eq!(cache.stats().retained_entries, 0);
    assert_eq!(cache.stats().retained_bytes, 0);
    Ok(())
}

#[test]
fn colliding_members_fill_the_set_and_keep_the_latest_hit() -> Result<()> {
    let signer = LegacyTransactionSigner::new(&[0x33; 32])?;
    let members = (0..=WAYS)
        .map(|nonce| {
            LegacyTransactionEnvelope::decode(&signer.sign(&transaction_input(nonce as u64))?)
        })
        .collect::<Result<Vec<_>>>()?;
    for choice in 0..WAYS - 1 {
        let cache = TransactionVerificationCache::default();
        for member in &members[..WAYS] {
            cache.remember(0, member);
        }
        assert_eq!(cache.stats().retained_entries, WAYS);
        assert_eq!(cache.stats().evictions, 0);
        cache.remember(0, &members[0]);
        cache.remember(choice * SET_COUNT, &members[WAYS]);
        assert_eq!(cache.stats().evictions, 1);
        let state = cache.state.lock().unwrap();
        let entries = &state.sets[0].entries;
        assert_eq!(entries[0].as_deref(), Some(&members[WAYS]));
        assert_eq!(entries[1].as_deref(), Some(&members[0]));
        assert!(
            !entries
                .iter()
                .flatten()
                .any(|entry| **entry == members[choice + 1])
        );
    }
    Ok(())
}

#[cfg(target_os = "linux")]
mod benchmark;

#[test]
fn packet_retry_after_head_change_can_miss_execution_cache() -> Result<()> {
    let signer = LegacyTransactionSigner::new(&[0x35; 32])?;
    let bytes = signer.sign(&transaction_input(1))?;
    let config = transaction_fixture("transaction_cache_retry", 64, &[signer]);
    let path = config.storage_path.clone();
    let root = config.bootstrap()?;
    let ingress = &root.ingress;
    let error = ingress
        .submit_packet_member_at_head(&bytes, &mut Some(1))
        .unwrap_err();
    assert_eq!(
        error.to_string(),
        "PUBLIC_TRANSACTION_ACCOUNT_FACTS_HEAD_MISMATCH"
    );
    let accepted = ingress.submit_packet_member_at_head(&bytes, &mut Some(0))?;
    assert!(accepted.accepted && accepted.transaction_observed);
    assert_eq!(ingress.transaction_verification_cache.stats().hits, 1);
    assert!(
        ingress
            .admitted_transactions
            .lookup(accepted.transaction_hash, &bytes)
            .is_none()
    );
    assert_eq!(
        LegacyTransactionEnvelope::decode(&bytes)?.hash,
        accepted.transaction_hash
    );
    drop(root);
    std::fs::remove_dir_all(path)?;
    Ok(())
}
