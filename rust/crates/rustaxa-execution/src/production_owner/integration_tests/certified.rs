//! Exercises verified certificate preparation and publication through production ingress.

use super::*;
use crate::production_owner::publication_tests::save_image;
use rustaxa_consensus::verified_votes::PbftVoteType;

struct FirstWritePorts(AtomicU64);
impl FirstWritePorts {
    fn reject<T>(&self) -> Result<T> {
        self.0.fetch_add(1, Ordering::Relaxed);
        bail!("PRODUCTION_FIRST_WRITE_UNEXPECTED_CALLBACK")
    }
}
impl ConsensusSigningPort for FirstWritePorts {
    fn sign_digest(&self, _: &ConsensusSignRequest) -> Result<ConsensusSignReport> {
        self.reject()
    }
    fn prove_vrf(&self, _: &ConsensusVrfRequest) -> Result<ConsensusVrfReport> {
        self.reject()
    }
}
impl ConsensusTransportPort for FirstWritePorts {
    fn transport_status(&self) -> ConsensusTransportStatus {
        ConsensusTransportStatus {
            available: true,
            packet_queue_over_limit: false,
        }
    }
    fn gossip_vote(&self, _: &GossipVoteRequest) -> Result<ConsensusTransportReport> {
        self.reject()
    }
    fn gossip_vote_bundle(&self, _: &GossipVoteBundleRequest) -> Result<ConsensusTransportReport> {
        self.reject()
    }
    fn gossip_pillar_vote(&self, _: &GossipPillarVoteRequest) -> Result<ConsensusTransportReport> {
        self.reject()
    }
    fn gossip_dag_block(&self, _: &GossipDagBlockRequest) -> Result<ConsensusTransportReport> {
        self.reject()
    }
    fn report_malicious_peer(
        &self,
        _: &ReportMaliciousPeerRequest,
    ) -> Result<ConsensusTransportReport> {
        self.reject()
    }
}
impl ConsensusObserverPort for FirstWritePorts {
    fn observe(&self, request: &ConsensusObservationRequest) -> Result<ConsensusObservationReport> {
        TestPorts.observe(request)
    }
}

pub(super) fn run_certified_fixture_checks(
    application: &ProductionApplication,
    selected: &rustaxa_native_config::SelectedProductionConfig,
    secret: [u8; 32],
    vrf_secret: [u8; 64],
) -> Result<String> {
    use rustaxa_consensus::pbft_vote_generation::{
        PbftVoteGenerationInput, PbftVoteWeightFacts, generate_pbft_vote_with_weight,
    };
    use rustaxa_evm::contracts::{CodeExecutionStatus, TransactionExecutionResult};
    let config =
        rustaxa_consensus::production_bootstrap::application_bootstrap_from_selected(selected)?;
    let validators = &selected.bootstrap().final_chain_genesis_validators;
    ensure!(
        validators.len() == 2 && validators[0].vrf_key != validators[1].vrf_key,
        "PRODUCTION_TEST_DISTINCT_VALIDATORS"
    );
    let secrets = [[0x66; 32], [0x77; 32]];
    let vrf_secrets = [
        vrf_secret,
        [
            0x90, 0xf5, 0x9a, 0x7e, 0xe7, 0xa3, 0x92, 0xc8, 0x11, 0xc5, 0xd2, 0x99, 0xb5, 0x57,
            0xa4, 0xe0, 0x9e, 0x61, 0x0d, 0xe7, 0xd1, 0x09, 0xd6, 0xb3, 0xfc, 0xb1, 0x9a, 0xb8,
            0xd5, 0x1c, 0x9a, 0x0d, 0x93, 0x1f, 0x5e, 0x7d, 0xb0, 0x7c, 0x99, 0x69, 0xe4, 0x38,
            0xdb, 0x7e, 0x28, 0x7e, 0xab, 0xba, 0xac, 0xa4, 0x9c, 0xa4, 0x14, 0xf5, 0xf3, 0xa4,
            0x02, 0xea, 0x69, 0x97, 0xad, 0xe4, 0x00, 0x81,
        ],
    ];
    let certificate_secret = secrets[0];
    let transactions = (0..3)
        .map(|nonce| {
            rustaxa_consensus::production_bootstrap::signed_fixture_transaction(
                selected, secret, nonce,
            )
        })
        .collect::<Result<Vec<_>>>()?;
    for transaction in &transactions {
        let report = application
            .network_client()
            .submit_transaction_from_native_state(transaction.clone())?;
        ensure!(
            report.accepted && report.transaction_observed,
            "PRODUCTION_TEST_CERT_TRANSACTION_ADMISSION"
        );
    }
    let raw: Vec<_> = transactions
        .iter()
        .map(|t| t.transaction_rlp.clone())
        .collect();
    let (candidate, empty, _) = application
        .inner
        .application
        .integration_transition_candidates(
            &raw,
            certificate_secret,
            config
                .final_chain
                .genesis_timestamp
                .checked_add(1)
                .context("certified timestamp")?,
        )?;
    let block = rustaxa_types::pbft::PbftBlockLink::try_from(
        rustaxa_types::codec::rlp::pbft::SignedPbftBlockRlp::new(&candidate),
    )?;
    let total = application
        .query_client()
        .final_chain_dpos_eligible_total_vote_count(0)?;
    let counts = validators
        .iter()
        .map(|validator| {
            application
                .query_client()
                .final_chain_dpos_eligible_vote_count(0, validator.address)
        })
        .collect::<Result<Vec<_>>>()?;
    ensure!(
        counts[0] > 0
            && counts[0] == counts[1]
            && counts[0].checked_mul(2) == Some(total)
            && config.consensus.pbft.committee_size >= total,
        "PRODUCTION_TEST_EQUAL_NATIVE_VOTERS"
    );
    let generate = |index: usize, round: u64| {
        generate_pbft_vote_with_weight(
            PbftVoteGenerationInput {
                block_hash: block.block_hash,
                vote_type: PbftVoteType::Cert,
                period: block.period,
                round,
                step: 3,
                node_secret: secrets[index],
                vrf_secret: vrf_secrets[index],
                expected_voter: ethereum_types::H160(validators[index].address),
                expected_vrf_public_key: validators[index].vrf_key,
            },
            PbftVoteWeightFacts {
                voter_dpos_vote_count: counts[index],
                total_dpos_vote_count: total,
                committee_size: config.consensus.pbft.committee_size,
                number_of_proposers: config.consensus.pbft.number_of_proposers,
            },
        )
    };
    let mut first_votes = Vec::new();
    let mut first_weights = Vec::new();
    for round in [1, 2] {
        let mut inputs = Vec::new();
        for index in 0..2 {
            let vote = generate(index, round)?;
            ensure!(
                vote.accepted && vote.has_weight && vote.weight > 0,
                "PRODUCTION_TEST_CERT_GENERATION: {}",
                vote.error_code
            );
            if round == 1 {
                first_votes.push(vote.vote_rlp.clone());
                first_weights.push(vote.weight);
            }
            inputs.push(vote.vote_rlp);
        }
        application
            .inner
            .application
            .integration_admit_current_certificate(&candidate, inputs)?;
    }
    let threshold = total.checked_mul(2).context("fixture threshold overflow")? / 3 + 1;
    ensure!(
        first_weights[0] < threshold
            && first_weights[0]
                .checked_add(first_weights[1])
                .context("fixture sum overflow")?
                >= threshold,
        "PRODUCTION_TEST_REAL_QUORUM_CASE"
    );
    application
        .inner
        .application
        .integration_retain_certificate_test_input(
            &first_votes[0],
            first_weights[0],
            Some((3, secrets[0])),
        )?;
    let other = generate(1, 3)?;
    ensure!(
        other.accepted && other.has_weight,
        "PRODUCTION_TEST_OTHER_CERT"
    );
    application
        .inner
        .application
        .integration_retain_certificate_test_input(&other.vote_rlp, other.weight, None)?;
    for index in 0..2 {
        let vote = generate(index, 4)?;
        ensure!(
            vote.accepted && vote.has_weight,
            "PRODUCTION_TEST_WEIGHT_CERT"
        );
        let weight = if index == 0 {
            vote.weight
                .checked_add(1)
                .context("fixture weight overflow")?
        } else {
            vote.weight
        };
        application
            .inner
            .application
            .integration_retain_certificate_test_input(&vote.vote_rlp, weight, None)?;
    }
    let partial = generate(0, 5)?;
    ensure!(
        partial.accepted && partial.has_weight && partial.weight < threshold,
        "PRODUCTION_TEST_PARTIAL_CERT"
    );
    application
        .inner
        .application
        .integration_retain_certificate_test_input(&partial.vote_rlp, partial.weight, None)?;
    application
        .inner
        .application
        .integration_retain_finalization_candidate(&candidate)?;
    // Admission and proposed-cache setup precede the complete state baseline.
    let before = application
        .inner
        .application
        .integration_transition_database_images()?;
    let path = config.storage_path.join("certified-transition-evidence");
    std::fs::create_dir(&path)?;
    save_image(&before.0, &path.join("before-primary.rlp"))?;
    save_image(&before.1, &path.join("before-concrete.rlp"))?;
    let retained_inputs = application
        .inner
        .application
        .integration_certificate_input_snapshot()?;
    let unchanged = || -> Result<()> {
        ensure!(
            application
                .inner
                .application
                .integration_certificate_input_snapshot()?
                == retained_inputs,
            "PRODUCTION_CERTIFICATE_INPUT_CHANGED"
        );

        let after = application
            .inner
            .application
            .integration_transition_database_images()?;
        if after != before {
            save_image(&after.0, &path.join("failed-primary.rlp"))?;
            save_image(&after.1, &path.join("failed-concrete.rlp"))?;
            bail!("PRODUCTION_CERTIFIED_DATABASE_CHANGED");
        }
        Ok(())
    };
    let process = TestProcess {
        application,
        transactions: &transactions,
        behavior: Behavior::Stop,
        waits: AtomicU64::new(0),
        generation: AtomicU64::new(0),
        last_tick: AtomicU64::new(0),
        durable_transaction_count: application
            .query_client()
            .transaction_pool_status()?
            .transaction_count,
    };
    let ports = FirstWritePorts(AtomicU64::new(0));
    let attempt = application.inner.application.run(
        &process,
        &ports,
        &ports,
        &ProductionExecutionState::Network(application),
        &ports,
    );
    eprintln!("PRODUCTION_FIRST_WRITE_ATTEMPT: {attempt:?}");
    unchanged()?;
    ensure!(
        ports.0.load(Ordering::Relaxed) == 0,
        "PRODUCTION_FIRST_WRITE_CALLBACK"
    );
    ensure!(
        process.waits.load(Ordering::Relaxed) == 0,
        "PRODUCTION_FIRST_WRITE_WAIT"
    );
    let error = attempt
        .err()
        .context("production finalization did not refuse")?;
    ensure!(
        error.to_string()
            == "PRODUCTION_EXECUTION_PLAN_UNAVAILABLE: certified preparation before writes",
        "PRODUCTION_FIRST_WRITE_WRONG_REFUSAL: {error}"
    );
    let mut control_entered = false;
    let control: Result<()> = application
        .inner
        .application
        .with_verified_certified_transition_preparation(
            &candidate,
            1,
            |_context, _builder, _native| {
                control_entered = true;
                bail!("PRODUCTION_VERIFIED_CALLBACK_CONTROL")
            },
        );
    unchanged()?;
    ensure!(
        control_entered
            && control
                .err()
                .context("verified control accepted")?
                .to_string()
                == "PRODUCTION_VERIFIED_CALLBACK_CONTROL",
        "PRODUCTION_VERIFIED_CALLBACK_CONTROL_FAILED"
    );
    let admitted = application.prepare_certified_transition(&candidate, 1)?;
    ensure!(
        admitted.into_verified().is_err(),
        "PRODUCTION_ADMITTED_RESULT_QUALIFIED"
    );
    unchanged()?;
    for (round, reason) in [(3, "proof"), (4, "sidecar"), (5, "quorum")] {
        let mut entered = false;
        let boundary: Result<()> = application
            .inner
            .application
            .with_verified_certified_transition_preparation(
                &candidate,
                round,
                |_context, _builder, _native| {
                    entered = true;
                    bail!("PRODUCTION_UNQUALIFIED_KERNEL_ENTRY")
                },
            );
        ensure!(
            !entered && boundary.is_err(),
            "PRODUCTION_UNQUALIFIED_KERNEL_ENTERED"
        );
        unchanged()?;
        let error = application
            .prepare_verified_certified_transition(&candidate, round)
            .err()
            .context("unqualified retained input accepted")?;
        if reason == "proof" {
            ensure!(
                error
                    .downcast_ref::<ProductionCertificateProofError>()
                    .is_some()
                    && error.to_string().contains("INVALID_VRF_PROOF"),
                "PRODUCTION_CERTIFICATE_WRONG_PROOF_ERROR: {error}"
            );
        } else {
            ensure!(
                error
                    .downcast_ref::<ProductionPreparationUnavailable>()
                    .is_some()
                    && error.to_string().contains(reason),
                "PRODUCTION_CERTIFICATE_WRONG_SOURCE_ERROR: {error}"
            );
        }
        unchanged()?;
    }
    let first = application.prepare_verified_certified_transition(&candidate, 1)?;
    ensure!(
        first.results().count() == 3,
        "PRODUCTION_CERTIFIED_RESULT_COUNT"
    );
    for ((transaction, result), input) in first.results().zip(&raw) {
        let mut h = Keccak::v256();
        let mut bytes = [0; 32];
        h.update(input);
        h.finalize(&mut bytes);
        ensure!(
            bytes == transaction.hash,
            "PRODUCTION_CERTIFIED_INPUT_ORDER"
        );
        ensure!(
            matches!(result,TransactionExecutionResult::Executed(r)if matches!(r.status,CodeExecutionStatus::Success)&&r.gas_used.as_u64()==21000&&r.logs.is_empty()),
            "PRODUCTION_CERTIFIED_RESULT"
        );
    }
    let recipient = first
        .changed_accounts()
        .iter()
        .find(|row| row.address == [0x79; 20])
        .context("certified recipient")?;
    ensure!(
        matches!(&recipient.account,rustaxa_types::concrete_state::ConcreteRead::Present(row)if row.account.balance.value()==&num_bigint::BigUint::from(3_u8)),
        "PRODUCTION_CERTIFIED_RECIPIENT_BALANCE"
    );
    let root = first.next_identity();
    let digest = first.request_digest();
    let certificate_digest = first.certificate_digest();
    ensure!(
        certificate_digest != [0; 32],
        "PRODUCTION_CERTIFICATE_EVIDENCE_EMPTY"
    );
    unchanged()?;
    drop(first);
    unchanged()?;
    let second = application.prepare_verified_certified_transition(&candidate, 2)?;
    ensure!(
        second.results().count() == 3
            && second.request_digest() != digest
            && second.certificate_digest() != certificate_digest,
        "PRODUCTION_CERTIFICATE_ROUND_BINDING"
    );
    unchanged()?;
    drop(second);
    unchanged()?;
    let fresh = application.prepare_verified_certified_transition(&candidate, 1)?;
    ensure!(
        fresh.next_identity() == root
            && fresh.request_digest() == digest
            && fresh.results().count() == 3
            && fresh.certificate_digest() == certificate_digest,
        "PRODUCTION_CERTIFIED_FRESH_ATTEMPT"
    );
    drop(fresh);
    unchanged()?;
    for (block, round) in [(&candidate, 99), (&empty, 1)] {
        let error = application
            .prepare_verified_certified_transition(block, round)
            .err()
            .context("missing certificate accepted")?;
        ensure!(
            error
                .downcast_ref::<ProductionPreparationUnavailable>()
                .is_some(),
            "PRODUCTION_CERTIFIED_REFUSAL_CLASS: {error}"
        );
        unchanged()?;
    }
    let after = application
        .inner
        .application
        .integration_transition_database_images()?;
    save_image(&after.0, &path.join("after-primary.rlp"))?;
    save_image(&after.1, &path.join("after-concrete.rlp"))?;
    Ok(format!(
        "CERTIFIED_TRANSITION_CHECKS_PASSED: first_write_guard=true signer_transport_effects=0 normal_runtime=true fully_checked=true rejected_before_kernel=true callback_abort_clean=true validators=2 proof_sidecar_quorum_refused=true weak_conversion_refused=true retained_inputs_unchanged=true rounds=2 ordered=3 native_rewards_finished=true fresh=true missing_and_mismatched_refused=true primary_columns={} concrete_columns={} complete_WAL_images_equal=true",
        before.0.columns.len(),
        before.1.columns.len()
    ))
}
