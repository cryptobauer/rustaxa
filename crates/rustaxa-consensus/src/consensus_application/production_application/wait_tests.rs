use super::*;
use crate::consensus_application_runtime::RuntimeWaitOutcome;
use crate::{ConsensusEffectId, ConsensusWaitOutcome, ConsensusWaitReport, ConsensusWaitRequest};
use rustaxa_storage::ConcreteStateLifecycle;

struct Fixture {
    application: BoundConsensusApplication,
    storage: Arc<Storage>,
    owner: Arc<ApplicationOwner>,
    _concrete: Arc<ApplicationConcreteState>,
}
fn fixture() -> Result<Fixture> {
    restore_fixture(false)
}

fn restore_fixture(remove_policy: bool) -> Result<Fixture> {
    restore_configured_fixture(remove_policy, |_| {})
}

fn restore_configured_fixture(
    remove_policy: bool,
    configure: impl Fn(&mut ConsensusApplicationBootstrap),
) -> Result<Fixture> {
    let path = crate::test_paths::new_path("bound-wait");
    std::fs::create_dir(&path)?;
    let chain: [u8; 32] = concrete_chain_config_identity(H256::repeat_byte(1));
    let mut preparation =
        super::super::tests::execution_configuration_bootstrap(path.join("native-inputs"));
    configure(&mut preparation);
    preparation.final_chain.state_api_committed_root = H256::zero();
    let preparation = preparation.bootstrap()?;
    let (batch, catalog) = preparation.final_chain.concrete_genesis_inputs_for_test()?;
    drop(preparation);
    let concrete = ConcreteStateLifecycle::create_fresh_exclusive(
        path.join("state_db"),
        chain,
        batch,
        catalog,
    )?;
    let observed = concrete.observation()?;
    let configuration = || {
        let mut config = super::super::tests::execution_configuration_bootstrap(path.clone());
        configure(&mut config);
        config.final_chain.state_api_committed_root = H256(observed.committed.state_root);
        config
    };
    let initial = configuration().bootstrap()?;
    let header = initial.query_api().final_chain_block_by_number(0)?;
    let (native, accounts) = initial
        .final_chain
        .genesis_snapshots_for_integration_test()?;
    drop(initial);
    let storage = Arc::new(Storage::open_existing(Config::new(path.clone()))?);
    let empty = RlpStream::new_list(0).out();
    storage.final_chain().write_block_header_with_snapshots(
        0,
        H256(header.hash),
        &header.stored_header_rlp,
        &empty,
        Some(&native),
        Some(&accounts),
    )?;
    let mut pair = RlpStream::new_list(4);
    pair.append(&1_u64)
        .append(&[1_u8; 32].as_slice())
        .append(&observed.identity.database_id.as_slice())
        .append(&observed.identity.chain_id.as_slice());
    storage
        .final_chain()
        .write_concrete_state_pairing(&pair.out())?;
    if remove_policy {
        let mut batch = storage.create_write_batch();
        storage.batch_delete_raw(
            &mut batch,
            Column::Status,
            &[StatusField::FinalChainRootPolicy as u8],
        )?;
        storage.commit_write_batch_with_sync(batch, true)?;
    }
    let owner = Arc::new(storage.claim_application_owner()?);
    let admission = ProductionAdmissionPolicy {
        transaction_max_gas: 1_000_000.into(),
        transaction_min_gas_price: U256::one(),
    };
    let schedule = BoundConsensusApplication::prepare_existing_component_schedule(
        &configuration(),
        &storage,
        &owner,
        &observed,
        &admission,
    )?;
    let concrete = Arc::new(ApplicationConcreteState::new(Arc::clone(&owner), concrete)?);
    let application = BoundConsensusApplication::restore_existing_components(
        configuration(),
        Arc::clone(&storage),
        Arc::clone(&owner),
        schedule,
        Arc::clone(&concrete),
        admission,
    )?;
    Ok(Fixture {
        application,
        storage,
        owner,
        _concrete: concrete,
    })
}

#[test]
fn production_restore_accepts_a_matching_head_without_a_root_policy() -> Result<()> {
    let fixture = restore_fixture(true)?;
    let storage = &fixture.storage;
    let key = [StatusField::FinalChainRootPolicy as u8];
    assert!(storage.get_raw(Column::Status, &key)?.is_none());

    let config = super::super::tests::execution_configuration_bootstrap(PathBuf::new());
    let mut committed = read_committed_identity(storage)?;
    BoundConsensusApplication::check_legacy_primary(&config, storage, committed)?;
    committed.state_root[0] ^= 1;
    let error = BoundConsensusApplication::check_legacy_primary(&config, storage, committed)
        .expect_err("mismatched concrete root");
    assert!(error.to_string().contains("committed identities differ"));
    committed.state_root[0] ^= 1;
    for raw in [
        vec![],
        vec![1],
        0_u64.to_le_bytes().to_vec(),
        2_u64.to_le_bytes().to_vec(),
    ] {
        write_status(storage, &key, &raw)?;
        let error = BoundConsensusApplication::check_legacy_primary(&config, storage, committed)
            .expect_err("unsupported or corrupt root policy");
        assert!(error.to_string().contains("PRODUCTION_STATUS_MISMATCH"));
        assert_eq!(storage.get_raw(Column::Status, &key)?, Some(raw));
    }
    Ok(())
}

#[test]
fn production_restore_distinguishes_execution_tail_mismatches() -> Result<()> {
    let fixture = restore_fixture(true)?;
    let storage = &fixture.storage;
    let config = super::super::tests::execution_configuration_bootstrap(PathBuf::new());
    let base = read_committed_identity(storage)?;
    let ahead = ConcreteStateIdentity {
        period: 1.into(),
        ..base
    };
    let err = BoundConsensusApplication::check_legacy_primary(&config, storage, ahead).unwrap_err();
    assert!(err.to_string().contains("concrete commit is ahead"));
    assert!(err.to_string().contains("primary=0 concrete=1 pbft=0"));

    // Use a retained primary header at the proposed base to distinguish an
    // interrupted execution commit from stores taken from different forks.
    for (concrete, message) in [
        (base, "Validate and replay retained periods"),
        (
            ConcreteStateIdentity {
                state_root: [0x47; 32],
                ..base
            },
            "different state root",
        ),
    ] {
        let err =
            super::restore_sources::check_execution_heads(storage, ahead, concrete, 1).unwrap_err();
        assert!(err.to_string().contains(message));
        assert!(err.to_string().contains("primary=1 concrete=0 pbft=1"));
    }
    assert_eq!(read_committed_identity(storage)?, base);
    Ok(())
}

#[test]
fn production_admission_uses_selected_limits_and_the_committed_cornus_boundary() -> Result<()> {
    let fixture = fixture()?;
    let source = &fixture.application.source;
    let boundary = source.cornus_period;
    for (head, active) in [(boundary - 1, false), (boundary, true)] {
        let bytes = vec![0xf8, 0x42];
        let request = fixture
            .application
            .core
            .ingress
            .transaction_policy
            .at_head(bytes.clone(), head);
        assert_eq!(request.transaction_rlp, bytes);
        assert_eq!(request.expected_chain_id, source.schedule.chain_id());
        assert_eq!(request.maximum_gas_limit, 1_000_000);
        assert_eq!(request.minimum_gas_price, U256::one());
        assert_eq!(request.last_block_number, head);
        assert_eq!(request.cornus_active, active);
    }
    Ok(())
}

fn write_status(storage: &Storage, key: &[u8], value: &[u8]) -> Result<()> {
    let mut batch = storage.create_write_batch();
    storage.batch_put_raw(&mut batch, Column::Status, key, value)?;
    storage.commit_write_batch_with_sync(batch, true)?;
    Ok(())
}

#[derive(Clone, Copy)]
enum WaitBehavior {
    SameThread,
    OtherThread,
    Error,
    Panic,
    WrongEffect,
}
struct WaitProcess<'a> {
    fixture: &'a Fixture,
    behavior: WaitBehavior,
}
impl ConsensusProcessPort for WaitProcess<'_> {
    fn now_millis(&self) -> u64 {
        1
    }
    fn unix_time_seconds(&self) -> u64 {
        1
    }
    fn stop_requested(&self, _: u64) -> bool {
        false
    }
    fn wait(&self, request: &ConsensusWaitRequest) -> Result<ConsensusWaitReport> {
        assert!(self.fixture.owner.begin_mutation().is_err());
        assert!(write_status(&self.fixture.storage, b"same-thread-wait", b"blocked").is_err());
        assert!(self.fixture.owner.try_wait_callback().is_err());
        {
            let read = self.fixture.owner.try_read(Duration::from_secs(1))?;
            assert!(read.is_current());
        }
        let mut effect_id = request.effect_id;
        match self.behavior {
            WaitBehavior::SameThread => {}
            WaitBehavior::OtherThread => {
                let owner = Arc::clone(&self.fixture.owner);
                let storage = Arc::clone(&self.fixture.storage);
                std::thread::spawn(move || -> Result<()> {
                    let _operation = owner.begin_mutation()?;
                    write_status(&storage, b"independent-wait", b"completed")?;
                    Ok(())
                })
                .join()
                .expect("independent writer")?;
            }
            WaitBehavior::Error => bail!("declared callback error"),
            WaitBehavior::Panic => panic!("declared callback unwind"),
            WaitBehavior::WrongEffect => {
                effect_id = ConsensusEffectId {
                    generation: effect_id.generation,
                    sequence: effect_id.sequence + 1,
                }
            }
        }
        Ok(ConsensusWaitReport {
            effect_id,
            outcome: ConsensusWaitOutcome::Elapsed,
        })
    }
}

#[test]
fn bound_wait_rejects_ingress_between_preparation_and_callback() -> Result<()> {
    struct NoWait;
    impl ConsensusProcessPort for NoWait {
        fn now_millis(&self) -> u64 {
            1
        }
        fn unix_time_seconds(&self) -> u64 {
            1
        }
        fn stop_requested(&self, _: u64) -> bool {
            false
        }
        fn wait(&self, _: &ConsensusWaitRequest) -> Result<ConsensusWaitReport> {
            bail!("stale preparation must not call process.wait")
        }
    }
    let fixture = fixture()?;
    let result = fixture
        .application
        .core
        .runtime
        .exercise_bound_wait_with_gap(&NoWait, || {
            fixture
                .application
                .network_build_status_packet(NetworkStatusPacketBuildRequest {
                    initial: true,
                    local_pbft_chain_size: 0,
                    local_pbft_round: 1,
                    local_dag_level: 0,
                })?;
            Ok(())
        })?;
    assert_eq!(result, RuntimeWaitOutcome::StaleWork);
    Ok(())
}

#[test]
fn bound_wait_allows_independent_ingress_but_rejects_its_stale_report() -> Result<()> {
    let fixture = fixture()?;
    let process = WaitProcess {
        fixture: &fixture,
        behavior: WaitBehavior::OtherThread,
    };
    let result = fixture
        .application
        .core
        .runtime
        .exercise_bound_wait(&process);
    assert_eq!(result?, RuntimeWaitOutcome::StaleWork);
    assert_eq!(
        fixture
            .storage
            .get_raw(Column::Status, b"independent-wait")?
            .as_deref(),
        Some(b"completed".as_slice())
    );
    assert!(
        fixture
            .storage
            .get_raw(Column::Status, b"same-thread-wait")?
            .is_none()
    );
    Ok(())
}

#[test]
fn bound_wait_refuses_mutation_and_releases_fence_on_every_return() -> Result<()> {
    let fixture = fixture()?;
    for behavior in [
        WaitBehavior::SameThread,
        WaitBehavior::Error,
        WaitBehavior::WrongEffect,
    ] {
        let process = WaitProcess {
            fixture: &fixture,
            behavior,
        };
        let result = fixture
            .application
            .core
            .runtime
            .exercise_bound_wait(&process);
        match behavior {
            WaitBehavior::SameThread => assert!(matches!(result?, RuntimeWaitOutcome::Elapsed(_))),
            WaitBehavior::Error => assert!(
                result
                    .unwrap_err()
                    .to_string()
                    .contains("declared callback error")
            ),
            WaitBehavior::WrongEffect => assert!(
                result
                    .unwrap_err()
                    .to_string()
                    .contains("STALE_EFFECT_REPORT")
            ),
            _ => unreachable!(),
        }
        drop(fixture.owner.begin_mutation()?);
    }
    let process = WaitProcess {
        fixture: &fixture,
        behavior: WaitBehavior::Panic,
    };
    assert!(
        std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| fixture
            .application
            .core
            .runtime
            .exercise_bound_wait(&process)))
        .is_err()
    );
    drop(fixture.owner.begin_mutation()?);
    Ok(())
}

#[test]
fn runtime_callback_waits_for_a_long_query() -> Result<()> {
    let fixture = fixture()?;
    let composition = ApplicationComposition::Production(Arc::clone(&fixture.application.source));
    let query = fixture.owner.try_read(Duration::ZERO)?;
    let (started, ready) = std::sync::mpsc::sync_channel(0);
    let worker = std::thread::spawn(move || -> Result<Option<u64>> {
        started.send(())?;
        Ok(composition.callback()?.generation())
    });
    ready.recv()?;
    std::thread::sleep(READ_WAIT + Duration::from_millis(100));
    let generation = query.generation();
    drop(query);
    assert_eq!(worker.join().unwrap()?, Some(generation));
    Ok(())
}

#[test]
fn handoff_verifies_the_prior_root_and_both_final_chain_hash_indexes() -> Result<()> {
    let fixture = fixture()?;
    let storage = &fixture.storage;
    let bootstrap = super::super::tests::execution_configuration_bootstrap(PathBuf::new());
    let head = read_committed_identity(storage)?;
    BoundConsensusApplication::check_taraxa_handoff(&bootstrap, storage, head, Some(head))?;
    let mut other = head;
    other.state_root[0] ^= 1;
    assert!(
        BoundConsensusApplication::check_taraxa_handoff(&bootstrap, storage, head, Some(other))
            .unwrap_err()
            .to_string()
            .contains("Handoff base state root mismatch")
    );
    super::restore_handoff::check_prior_header(
        storage,
        ConcreteStateIdentity {
            period: 44.into(),
            state_root: [7; 32],
        },
    )?;
    let hash = storage.final_chain().block_hash_by_number(0)?.unwrap();
    let mut batch = storage.create_write_batch();
    storage.batch_put_raw(
        &mut batch,
        Column::FinalChainBlkNumberByHash,
        &hash,
        &1_u64.to_le_bytes(),
    )?;
    storage.commit_write_batch_with_sync(batch, true)?;
    assert!(
        BoundConsensusApplication::check_taraxa_handoff(&bootstrap, storage, head, None)
            .unwrap_err()
            .to_string()
            .contains("Invalid handoff FinalChain hash")
    );
    Ok(())
}

#[test]
fn persisted_vote_egress_survives_unrelated_writes_and_relay_followups() -> Result<()> {
    use crate::consensus_application_runtime::GossipVoteRequest;

    let fixture = fixture()?;
    let source = &fixture.application.source;
    let vote = GossipVoteRequest {
        effect_id: ConsensusEffectId {
            generation: 1,
            sequence: 12,
        },
        vote_rlp: vec![1, 2, 3],
        proposed_block_rlp: vec![4, 5, 6],
        rebroadcast: false,
    };
    let vote_packet = ProposalEgressPacket::Vote(
        vote.clone(),
        Some(crate::pbft_service::VoteHandoffSource::New),
    );
    let mut batch = {
        let scope = ApplicationOperationScope::Mutation(source, source.mutation()?);
        scope.bind_admitted_vote_egress(vec![vote_packet.clone()])?
    };
    let request = NetworkEgressPrepareRequest {
        family: NETWORK_EGRESS_FAMILY_PBFT_VOTE,
        transport_lane: 6,
        source_payload_id: vote.effect_id.sequence,
        source_peer_id: [0; 64],
        rebroadcast: false,
        object_hash: [0; 32],
        payload_bytes: vote.vote_rlp,
        related_payload_bytes: vote.proposed_block_rlp,
    };
    let unrelated_write = || -> Result<()> {
        let _operation = source.mutation()?;
        write_status(&fixture.storage, b"unrelated-vote-egress-write", b"present")
    };
    unrelated_write()?;
    let generation = batch.generation();
    assert!(
        source
            .begin_proposal_egress(generation, vote_packet)?
            .is_none()
    );
    let NextProposalEgress::Send(_, lease) = batch.next(source, generation)? else {
        bail!("the admitted vote must open after an unrelated write");
    };
    unrelated_write()?;
    {
        let _operation = source.mutation()?;
        let mut changed = request.clone();
        changed.related_payload_bytes.push(7);
        assert!(
            source
                .authorize_proposal_egress_preparation(&changed)
                .is_err()
        );
        source.authorize_proposal_egress_preparation(&request)?;
        source.note_proposal_egress_preparation(43, request.transport_lane)?;
    }
    unrelated_write()?;
    {
        let _operation = source.mutation()?;
        assert!(source.authorize_proposal_egress_plan(44).is_err());
        source.authorize_proposal_egress_plan(43)?;
        source.note_proposal_egress_plan()?;
    }
    unrelated_write()?;
    let operation = source.mutation()?;
    let generation = operation.generation();
    assert_eq!(
        source.authorize_proposal_egress_drain(6, request.source_payload_id, true),
        Some(true)
    );
    let mut drained = NetworkEffectBatch {
        status: NETWORK_EFFECT_BATCH_STATUS_OK,
        effects: vec![NetworkEffect {
            effect_id: 42,
            source_payload_id: request.source_payload_id,
            transport_lane: 6,
            kind: NETWORK_EFFECT_KIND_SEND_PACKET,
            peer_id: [1; 64],
            packet_kind: 0,
            payload_bytes: Vec::new(),
            object_kind: 0,
            object_hash: [0; 32],
            sync_kind: 0,
            sync_start: 0,
            reason_code: 0,
            dependency_id: 0,
            period: 0,
            round: 0,
        }],
        more_available: false,
        error_code: String::new(),
    };
    source.note_proposal_egress_drain(generation, 6, request.source_payload_id, true, &drained);
    drop(operation);
    assert_eq!(
        source.authorize_proposal_egress_drain(6, request.source_payload_id, true),
        Some(false)
    );
    let ordinary =
        fixture
            .application
            .network_drain_relay_followups(6, request.source_payload_id, 128)?;
    assert!(ordinary.effects.is_empty() && !ordinary.more_available);
    assert_eq!(
        source.authorize_proposal_egress_drain(6, request.source_payload_id, true),
        Some(false)
    );
    source.note_proposal_egress_acknowledgement(
        &[42],
        &NetworkEffectAck {
            status: NETWORK_EFFECT_ACK_STATUS_ACCEPTED,
            accepted_results: 1,
            failed_results: 0,
            error_code: String::new(),
        },
    );
    drained.effects.clear();
    source.note_proposal_egress_drain(generation, 6, request.source_payload_id, true, &drained);
    let completion = lease.finish()?;
    assert!(completion.complete);
    assert_eq!(completion.generation, generation);
    Ok(())
}

mod dag_delivery;
mod dashboard;
mod filter;

mod preparation_head;

mod submit;
