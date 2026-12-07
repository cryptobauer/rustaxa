#[test]
fn rejects_missing_relay_when_overload_is_allowed_but_no_packets_are_lost() -> anyhow::Result<()> {
    use super::*;

    use rustaxa_execution::production_owner::socket_host::benchmark::{BenchmarkSink, Pipeline};
    use rustaxa_network::peers::SessionId;

    use crate::{fixtures::Fixture, workload::node};

    let storage = tempfile::tempdir()?;
    let args = "--case paced --groups 1 --warmup-groups 0 --allow-overload --sinks 2";
    let options =
        Options::parse(args.split_whitespace().map(str::to_owned))?.context("paced options")?;
    let fixture = Fixture::new(storage.path())?;
    let traffic = Traffic::prepare(&fixture, &options)?;
    let application = fixture.open(&storage.path().join("node"))?;
    let sink = BenchmarkSink::new(false);
    let pipeline = Pipeline::start(&application, sink.clone(), None, options.gossip_interval)?;
    let checkpoint = pipeline.barrier(false)?;
    pipeline.stop();
    let loss = packet_loss(&checkpoint, &checkpoint, &Admission::default());
    ensure!(
        options.allow_overload && !loss,
        "Expected an actual lossless run"
    );
    let source = PeerRef::new(node(1), SessionId(1));
    let targets = [
        PeerRef::new(node(2), SessionId(2)),
        PeerRef::new(node(3), SessionId(3)),
    ];
    let transactions = transaction_packet(&traffic.transactions, &[]);
    let mut write = sink.writer();
    for target in &targets {
        write(target, VOTE, &traffic.vote.packet)?;
        write(target, TRANSACTION, &transactions)?;
    }
    write(&targets[0], DAG, &traffic.dag.packet)?;
    write(&targets[0], DAG, &traffic.dag.packet)?;
    let error = validate_outputs(
        &sink.snapshot(),
        &traffic,
        &targets,
        &[&source],
        &options,
        1,
        loss,
    )
    .unwrap_err();
    assert!(
        error
            .to_string()
            .contains("Designated sink vote and DAG totals")
    );
    sink.reset();
    for target in &targets {
        write(target, VOTE, &traffic.vote.packet)?;
        write(target, DAG, &traffic.dag.packet)?;
        write(target, TRANSACTION, &transactions)?;
    }
    validate_outputs(
        &sink.snapshot(),
        &traffic,
        &targets,
        &[&source],
        &options,
        1,
        loss,
    )?;
    Ok(())
}

#[test]
fn rejects_two_individually_sorted_writes_in_reverse_nonce_order() -> anyhow::Result<()> {
    use rustaxa_execution::production_owner::socket_host::benchmark::BenchmarkSink;
    use rustaxa_network::peers::SessionId;

    use crate::{fixtures::Fixture, workload::node};

    use super::*;

    let storage = tempfile::tempdir()?;
    let options = Options::parse(
        "--case smoke --groups 1"
            .split_whitespace()
            .map(str::to_owned),
    )?
    .context("smoke options")?;
    let traffic = Traffic::prepare(&Fixture::new(storage.path())?, &options)?;
    let source = PeerRef::new(node(1), SessionId(1));
    let target = PeerRef::new(node(2), SessionId(2));
    let sink = BenchmarkSink::new(true);
    let packets = [
        transaction_packet(&traffic.transactions[..4], &[]),
        transaction_packet(&traffic.transactions[4..], &[]),
    ];
    let validate = |first: usize, second: usize| -> Result<Value> {
        sink.reset();
        let mut write = sink.writer();
        write(&target, VOTE, &traffic.vote.packet)?;
        write(&target, DAG, &traffic.dag.packet)?;
        write(&target, TRANSACTION, &packets[first])?;
        write(&target, TRANSACTION, &packets[second])?;
        validate_outputs(
            &sink.seal(),
            &traffic,
            std::slice::from_ref(&target),
            &[&source],
            &options,
            2,
            false,
        )
    };
    validate(0, 1)?;
    let error = validate(1, 0).unwrap_err();
    assert!(error.to_string().contains("out of nonce order"));
    Ok(())
}

#[test]
fn archived_steady_command_preserves_the_fixture_digest() -> anyhow::Result<()> {
    use super::*;

    use crate::fixtures::Fixture;

    let storage = tempfile::tempdir()?;
    let args = "--case steady --groups 1024 --warmup-groups 128 --gossip-ms 20";
    let options =
        Options::parse(args.split_whitespace().map(str::to_owned))?.context("steady options")?;
    let traffic = Traffic::prepare(&Fixture::new(storage.path())?, &options)?;
    assert_eq!(
        format!("{:#x}", traffic.digest),
        "0x8d7b16b1749d1a24983553e147eb0382540a8e43f1120eccfeaa3e5bf99f5fa5"
    );
    Ok(())
}
