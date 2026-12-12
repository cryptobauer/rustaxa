//! Checks account proof reuse against a concurrent certified publication.

use super::*;
use ethereum_types::H160;
use rlp::RlpStream;
use rustaxa_types::dashboard::{DetailRequest, DetailStatus};
use rustaxa_types::transaction::{LegacyTransactionInput, LegacyTransactionSigner};
use rustaxa_types::validator_signals::{
    configure_capture,
    network::{PEER_TRANSACTION_MEMBERS, PeerTransactionOutcome, sample_packet},
    write_capture,
};
use std::sync::mpsc::sync_channel;

fn packet(first: &[u8], second: &[u8]) -> Vec<u8> {
    let mut packet = RlpStream::new_list(2);
    packet
        .begin_list(2)
        .append_raw(first, 1)
        .append_raw(second, 1)
        .begin_list(0);
    packet.out().to_vec()
}

fn packet_context(source_payload_id: u64) -> NetworkTransactionPacketContext {
    NetworkTransactionPacketContext {
        transport_lane: 0,
        peer_id: [0x41; 64],
        source_payload_id,
    }
}

#[test]
fn packet_account_reads_follow_certified_publication() -> Result<()> {
    configure_capture();
    let mut sample_ids = (2_000..).filter(|&id| sample_packet(id));
    let before_id = sample_ids.next().unwrap();
    let after_id = sample_ids.next().unwrap();
    let root = tempfile::tempdir()?;
    let second_secret = [0x56; 32];
    let second_sender = LegacyTransactionSigner::new(&second_secret)?.address();
    let (selected, vrf) =
        super::super::fixture_tests::select_fixture(root.path(), true, |genesis| {
            let address = format!("{second_sender:#x}");
            genesis["initial_balances"][&address] = "0x100000000000000000000".into();
        })?;
    rustaxa_consensus::production_bootstrap::prepare_disposable_native_fixture(&selected)?;
    let selected = Arc::new(selected);
    let application = open(&selected, &vrf)?;
    let secret = [0x55; 32];
    let signer = LegacyTransactionSigner::new(&secret)?;
    let publication = candidate(&application, &selected, secret, 0, vrf, false)?;
    let bound = &application.inner.application;
    bound.integration_retain_finalization_candidate(&publication.block)?;
    let sign = |nonce| {
        rustaxa_consensus::production_bootstrap::signed_fixture_transaction(
            &selected, secret, nonce,
        )
    };
    let first = sign(3)?;
    let second = rustaxa_consensus::production_bootstrap::signed_fixture_transaction(
        &selected,
        second_secret,
        0,
    )?;
    let first_packet = packet(&first, &second);
    #[cfg(feature = "packet_pipeline_bench")]
    use rustaxa_consensus::consensus_application::benchmark_tx;
    #[cfg(feature = "packet_pipeline_bench")]
    benchmark_tx::enable(|| None, None);

    let report = std::thread::scope(|scope| -> Result<_> {
        let (prepared_identity, wait_until_prepared) = sync_channel(0);
        let (begin_publish, wait_to_publish) = sync_channel(0);
        let (checked_reservation, wait_until_checked) = sync_channel(0);
        let (published, wait_until_published) = sync_channel(1);
        let publisher = &application;
        let sender = signer.address().0;
        scope.spawn(move || -> Result<()> {
            let prepared = match prepare_scheduled(publisher, &publication.block) {
                Ok(prepared) => prepared,
                Err(error) => {
                    prepared_identity
                        .send(Err(error))
                        .map_err(|_| anyhow::anyhow!("missing preparation receiver"))?;
                    return Ok(());
                }
            };
            prepared_identity.send(Ok(prepared.next_identity()))?;
            wait_to_publish.recv()?;
            let status = publisher
                .query_client()
                .dashboard_detail(DetailRequest::Balance {
                    period: 0,
                    address: sender,
                })
                .map(|(status, _)| status);
            checked_reservation.send(status)?;
            let result = publisher.publish_verified_transition(prepared);
            published
                .send(result)
                .map_err(|_| anyhow::anyhow!("missing publication receiver"))
        });

        let expected = wait_until_prepared.recv_timeout(Duration::from_secs(5))??;
        let mut members = 0;
        let report = bound.integration_ingest_transaction_packet_observed(
            packet_context(before_id),
            &first_packet,
            || {
                members += 1;
                if members == 1 {
                    begin_publish.send(()).expect("publication thread");
                    let status = wait_until_checked
                        .recv_timeout(Duration::from_secs(5))
                        .expect("protected read attempt")
                        .expect("protected read status");
                    assert_eq!(status, DetailStatus::Busy);
                }
            },
        )?;
        assert_eq!(members, 2);
        #[cfg(feature = "packet_pipeline_bench")]
        {
            let costs = benchmark_tx::report().to_json();
            assert_eq!(costs["account_primary"]["calls"], 1);
            assert_eq!(costs["account_concrete"]["calls"], 2);
            assert_eq!(costs["current_head"]["calls"], 2);
            assert_eq!(costs["durable_location"]["calls"], 2);
        }
        let committed = wait_until_published.recv_timeout(Duration::from_secs(5))??;
        assert_eq!(committed, expected);
        Ok(report)
    })?;
    assert!(report.decision.payload_accepted);
    assert_eq!(report.transactions.len(), 2);
    for (member, bytes) in report.transactions.iter().zip([&first, &second]) {
        assert!(member.submission.accepted && member.observe_transaction);
        assert_eq!(&member.transaction_rlp, bytes);
    }

    let query = application.query_client();
    assert_eq!(query.final_chain_last_block_number()?, 1);
    let account = query
        .finalized_account(None, signer.address().0)?
        .context("finalized sender")?;
    assert_eq!(account.nonce.as_u64(), Some(3));
    let stale = signer.sign(&LegacyTransactionInput {
        nonce: 0.into(),
        value: 2.into(),
        gas_price: selected.transaction_min_gas_price().max(1).into(),
        gas: 21_000,
        data: Vec::new(),
        receiver: Some(H160::repeat_byte(0x79)),
        chain_id: selected.bootstrap().pbft_config.chain_id,
    })?;
    let hash = rustaxa_types::keccak256(&stale);
    assert!(!query.transaction_by_hash(hash.0)?.found);

    let follow_up = application
        .network_client()
        .ingest_transaction_packet(packet_context(after_id), &packet(&stale, &sign(5)?))?;
    assert!(follow_up.decision.payload_accepted);
    assert_eq!(follow_up.transactions.len(), 2);
    let stale = &follow_up.transactions[0];
    assert_eq!(stale.submission.transaction_hash, hash);
    assert_eq!(
        stale.submission.message,
        "Transaction could not be inserted"
    );
    assert!(!stale.submission.accepted && !stale.observe_transaction);
    let fresh = &follow_up.transactions[1];
    assert!(fresh.submission.accepted && fresh.observe_transaction);
    let capture = write_capture().context("Missing peer transaction capture")?;
    let find = |id: u64| {
        capture
            .lines()
            .find(|line| {
                line.contains("stage=peer_transaction_batch")
                    && line.contains(&format!("packet_id={id} "))
            })
            .context("Missing sampled transaction batch")
    };
    let before = find(before_id)?;
    let after = find(after_id)?;
    for line in [before, after] {
        assert!(line.contains("verification_misses=2 "));
        assert!(line.contains("proofs="));
        assert!(line.contains("nodes_fetched="));
    }
    assert!(before.contains("period=0 state_root="));
    assert!(before.contains("distinct_senders=2 "));
    assert!(before.contains("state_lookups=2 "));
    assert!(after.contains("period=1 state_root="));
    assert!(after.contains("distinct_senders=1 "));
    assert!(after.contains("state_lookups=1 "));
    assert_ne!(
        before.split_once("state_root=").unwrap().1,
        after.split_once("state_root=").unwrap().1,
    );
    Ok(())
}

#[test]
fn invalid_late_member_preserves_prior_pool_admission() -> Result<()> {
    let root = tempfile::tempdir()?;
    let (selected, vrf) = super::super::fixture_tests::fixture(root.path(), true)?;
    let selected = Arc::new(selected);
    let application = open(&selected, &vrf)?;
    let signed = rustaxa_consensus::production_bootstrap::signed_fixture_transaction;
    let first = signed(&selected, [0x55; 32], 3)?;
    let absent = signed(&selected, [0x57; 32], 0)?;
    let bound = &application.inner.application;

    let mut admitted = 0;
    let mut malformed = RlpStream::new_list(2);
    malformed
        .begin_list(4)
        .append_raw(&first, 1)
        .append_raw(&absent, 1)
        .begin_list(0)
        .append_raw(&first, 1);
    malformed.begin_list(0);
    let counted = |outcome| PEER_TRANSACTION_MEMBERS.get(outcome as usize);
    let (decoded, fresh, rejected, failed, skipped) = (
        counted(PeerTransactionOutcome::Decoded),
        counted(PeerTransactionOutcome::Fresh),
        counted(PeerTransactionOutcome::PoolRejected),
        counted(PeerTransactionOutcome::MemberError),
        counted(PeerTransactionOutcome::Unprocessed),
    );
    let error = bound
        .integration_ingest_transaction_packet_observed(packet_context(1), &malformed.out(), || {
            admitted += 1
        })
        .unwrap_err();
    assert!(
        error
            .to_string()
            .contains("PUBLIC_TRANSACTION_DECODE_FAILED")
    );
    assert_eq!(admitted, 2);
    assert!(counted(PeerTransactionOutcome::Decoded) >= decoded + 4);
    assert!(counted(PeerTransactionOutcome::Fresh) > fresh);
    assert!(counted(PeerTransactionOutcome::PoolRejected) > rejected);
    assert!(counted(PeerTransactionOutcome::MemberError) > failed);
    assert!(counted(PeerTransactionOutcome::Unprocessed) > skipped);

    let known = counted(PeerTransactionOutcome::Known);
    let replay =
        bound.network_ingest_transaction_packet(packet_context(2), &packet(&first, &absent))?;
    assert!(replay.decision.payload_accepted);
    assert_eq!(replay.transactions.len(), 2);
    assert!(counted(PeerTransactionOutcome::Known) > known);
    for member in replay.transactions {
        assert!(!member.submission.accepted && !member.observe_transaction);
    }
    Ok(())
}
