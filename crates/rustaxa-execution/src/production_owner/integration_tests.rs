//! Exercises the production owner process and detached transitions.

mod certified;

use certified::run_certified_fixture_checks;

use super::*;
use anyhow::Context;
use std::sync::atomic::{AtomicU64, Ordering};

#[derive(Clone, Copy)]
enum Behavior {
    Ingress,
    Stop,
    Error,
    Panic,
    WrongReport,
    Replace,
}

struct TestProcess<'a> {
    application: &'a ProductionApplication,
    transactions: &'a [Vec<u8>],
    behavior: Behavior,
    waits: AtomicU64,
    generation: AtomicU64,
    last_tick: AtomicU64,
    durable_transaction_count: u64,
}

impl ConsensusProcessPort for TestProcess<'_> {
    fn now_millis(&self) -> u64 {
        self.waits.load(Ordering::Relaxed) * 100
    }
    fn unix_time_seconds(&self) -> u64 {
        1
    }
    fn stop_requested(&self, _: u64) -> bool {
        false
    }
    fn wait(&self, request: &ConsensusWaitRequest) -> Result<ConsensusWaitReport> {
        let index = self.waits.fetch_add(1, Ordering::Relaxed);
        let generation = self.generation.load(Ordering::Relaxed);
        if generation == 0 {
            self.generation
                .store(request.effect_id.generation, Ordering::Relaxed);
        } else {
            ensure!(
                generation == request.effect_id.generation,
                "PRODUCTION_TEST_RUNTIME_RESTARTED"
            );
        }
        let tick = self
            .application
            .inner
            .application
            .integration_runtime_tick()?;
        ensure!(
            tick > self.last_tick.swap(tick, Ordering::Relaxed),
            "PRODUCTION_TEST_STALE_TICK_REUSED"
        );
        ensure!(
            self.application.network_client().cancel_egress(17).is_err(),
            "PRODUCTION_TEST_WAIT_REENTRY_ACCEPTED"
        );
        if !matches!(self.behavior, Behavior::Ingress | Behavior::Replace) {
            let application = self.application.clone();
            let transaction = self.transactions[0].clone();
            std::thread::spawn(move || -> Result<()> {
                let report = application
                    .network_client()
                    .submit_transaction_from_native_state(transaction)?;
                ensure!(
                    !report.transaction_observed,
                    "PRODUCTION_TEST_DUPLICATE_EFFECT"
                );
                Ok(())
            })
            .join()
            .map_err(|_| anyhow::anyhow!("PRODUCTION_TEST_DUPLICATE_INGRESS_UNWOUND"))??;
        }
        match self.behavior {
            Behavior::Ingress if (index as usize) < self.transactions.len() => {
                let application = self.application.clone();
                let transaction = self.transactions[index as usize].clone();
                std::thread::spawn(move || -> Result<()> {
                    let client = application.network_client();
                    let report = client.submit_transaction_from_native_state(transaction)?;
                    ensure!(
                        report.accepted && report.transaction_observed,
                        "PRODUCTION_TEST_TRANSACTION_REFUSED: {}",
                        report.message
                    );
                    ensure!(
                        application
                            .query_client()
                            .live_transaction_is_known(report.transaction_hash.0)?,
                        "PRODUCTION_TEST_TRANSACTION_NOT_OBSERVED"
                    );
                    Ok(())
                })
                .join()
                .map_err(|_| anyhow::anyhow!("PRODUCTION_TEST_INGRESS_UNWOUND"))??;
                let pool = self.application.query_client().transaction_pool_status()?;
                ensure!(
                    pool.queue_size == index + 1
                        && pool.transaction_count == self.durable_transaction_count,
                    "PRODUCTION_TEST_TRANSACTION_COUNTS: {pool:?}"
                );
            }
            Behavior::Ingress | Behavior::Stop => {
                return Ok(ConsensusWaitReport {
                    effect_id: request.effect_id,
                    outcome: ConsensusWaitOutcome::Stopped,
                });
            }
            Behavior::Error => bail!("PRODUCTION_TEST_CALLBACK_ERROR"),
            Behavior::Panic => panic!("PRODUCTION_TEST_CALLBACK_UNWIND"),
            Behavior::WrongReport => {
                return Ok(ConsensusWaitReport {
                    effect_id: ConsensusEffectId {
                        generation: request.effect_id.generation,
                        sequence: request.effect_id.sequence + 1,
                    },
                    outcome: ConsensusWaitOutcome::Elapsed,
                });
            }
            Behavior::Replace => {
                let application = self.application.clone();
                std::thread::spawn(move || {
                    application
                        .inner
                        .application
                        .integration_replace_runtime_tick()
                })
                .join()
                .map_err(|_| anyhow::anyhow!("PRODUCTION_TEST_REPLACEMENT_UNWOUND"))??;
            }
        }
        Ok(ConsensusWaitReport {
            effect_id: request.effect_id,
            outcome: ConsensusWaitOutcome::Elapsed,
        })
    }
}

struct TestPorts;
impl ConsensusTransportPort for TestPorts {
    fn transport_status(&self) -> ConsensusTransportStatus {
        ConsensusTransportStatus {
            available: false,
            packet_queue_over_limit: false,
        }
    }
    fn gossip_vote(&self, _: &GossipVoteRequest) -> Result<ConsensusTransportReport> {
        bail!("PRODUCTION_TEST_UNEXPECTED_GOSSIP")
    }
    fn gossip_vote_bundle(&self, _: &GossipVoteBundleRequest) -> Result<ConsensusTransportReport> {
        bail!("PRODUCTION_TEST_UNEXPECTED_GOSSIP")
    }
    fn gossip_pillar_vote(&self, _: &GossipPillarVoteRequest) -> Result<ConsensusTransportReport> {
        bail!("PRODUCTION_TEST_UNEXPECTED_GOSSIP")
    }
    fn report_malicious_peer(
        &self,
        _: &ReportMaliciousPeerRequest,
    ) -> Result<ConsensusTransportReport> {
        bail!("PRODUCTION_TEST_UNEXPECTED_PEER_REPORT")
    }
}
impl ConsensusObserverPort for TestPorts {
    fn observe(&self, _: &ConsensusObservationRequest) -> Result<ConsensusObservationReport> {
        bail!("PRODUCTION_TEST_UNEXPECTED_OBSERVATION")
    }
}

pub fn run_native_fixture_checks(
    application: &ProductionApplication,
    selected: &rustaxa_config::SelectedProductionConfig,
    secret: [u8; 32],
    vrf_secret: [u8; 64],
) -> Result<String> {
    let config =
        rustaxa_consensus::production_bootstrap::application_bootstrap_from_selected(selected)?;
    let identity = config
        .consensus
        .signing_identities
        .first()
        .context("fixture signing identity")?;
    ensure!(
        application
            .query_client()
            .final_chain_dpos_eligible_vote_count(0, identity.address)?
            == 0,
        "PRODUCTION_TEST_LOCAL_KEY_MUST_BE_INELIGIBLE"
    );
    if selected.bootstrap().final_chain_genesis_validators.len() == 2 {
        return run_certified_fixture_checks(application, selected, secret, vrf_secret);
    }
    let initial_pool = application.query_client().transaction_pool_status()?;
    ensure!(
        initial_pool.queue_size == 0,
        "PRODUCTION_TEST_INITIAL_QUEUE_NOT_EMPTY"
    );
    let durable_transaction_count = initial_pool.transaction_count;
    let transactions = (0..3)
        .map(|nonce| {
            rustaxa_consensus::production_bootstrap::signed_fixture_transaction(
                selected, secret, nonce,
            )
        })
        .collect::<Result<Vec<_>>>()?;
    for behavior in [
        Behavior::Ingress,
        Behavior::Stop,
        Behavior::Error,
        Behavior::WrongReport,
        Behavior::Panic,
        Behavior::Stop,
        Behavior::Replace,
    ] {
        let process = TestProcess {
            application,
            transactions: &transactions,
            behavior,
            waits: AtomicU64::new(0),
            generation: AtomicU64::new(0),
            last_tick: AtomicU64::new(0),
            durable_transaction_count,
        };
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            application.run(
                &process,
                |_| bail!("PRODUCTION_TEST_UNEXPECTED_SIGNING"),
                &TestPorts,
                &TestPorts,
            )
        }));
        match behavior {
            Behavior::Panic => ensure!(result.is_err(), "PRODUCTION_TEST_CALLBACK_DID_NOT_UNWIND"),
            Behavior::Error | Behavior::WrongReport | Behavior::Replace => {
                let result =
                    result.map_err(|_| anyhow::anyhow!("PRODUCTION_TEST_UNEXPECTED_UNWIND"))?;
                let error = match result {
                    Ok(_) => bail!("PRODUCTION_TEST_ERROR_BECAME_SUCCESS"),
                    Err(error) => error,
                };
                let expected = match behavior {
                    Behavior::Error => "PRODUCTION_TEST_CALLBACK_ERROR",
                    Behavior::WrongReport => "STALE_EFFECT_REPORT",
                    Behavior::Replace => "SESSION_REPLACED",
                    _ => unreachable!(),
                };
                ensure!(error.to_string().contains(expected), "{error}");
                if matches!(behavior, Behavior::Replace) {
                    ensure!(
                        application.inner.application.integration_runtime_tick()? > 0,
                        "PRODUCTION_TEST_REPLACEMENT_REMOVED"
                    );
                }
            }
            Behavior::Ingress | Behavior::Stop => {
                let exit =
                    result.map_err(|_| anyhow::anyhow!("PRODUCTION_TEST_UNEXPECTED_UNWIND"))??;
                ensure!(
                    exit.reason == ConsensusRunReason::Stopped,
                    "PRODUCTION_TEST_STOP_RESULT"
                );
                if matches!(behavior, Behavior::Ingress) {
                    ensure!(
                        process.waits.load(Ordering::Relaxed) == 4,
                        "PRODUCTION_TEST_WAIT_COUNT"
                    );
                }
            }
        }
        if !matches!(behavior, Behavior::Replace) {
            ensure!(
                application
                    .inner
                    .application
                    .integration_runtime_tick()
                    .is_err(),
                "PRODUCTION_TEST_SUSPENDED_CURSOR_RETAINED"
            );
        }
        let pool = application.query_client().transaction_pool_status()?;
        ensure!(
            pool.queue_size == 3 && pool.transaction_count == durable_transaction_count,
            "PRODUCTION_TEST_PRIOR_TRANSACTION_EFFECT_CHANGED: {pool:?}"
        );
    }
    let transition = run_transition_checks(application, selected, secret, &transactions)?;
    Ok(format!(
        "7 native runtime cases passed; 3 transactions admitted during waits in one run; fresh tick IDs; shutdown, callback errors, unwind, wrong report, and exact replacement preserved; {transition}"
    ))
}

fn run_transition_checks(
    application: &ProductionApplication,
    selected: &rustaxa_config::SelectedProductionConfig,
    secret: [u8; 32],
    transactions: &[Vec<u8>],
) -> Result<String> {
    use rustaxa_evm::contracts::{CodeExecutionStatus, TransactionExecutionResult};
    use rustaxa_types::concrete_state::ConcreteRead;
    let config =
        rustaxa_consensus::production_bootstrap::application_bootstrap_from_selected(selected)?;
    let timestamp = config
        .final_chain
        .genesis_timestamp
        .checked_add(1)
        .context("fixture timestamp")?;
    let (candidate, empty, bad_order) = application
        .inner
        .application
        .integration_transition_candidates(transactions, secret, timestamp)?;
    let before = application
        .inner
        .application
        .integration_transition_database_images()?;
    let path = config.storage_path.join("transition-evidence");
    std::fs::create_dir(&path)?;
    super::publication_tests::save_image(&before.0, &path.join("transition-before-primary.rlp"))?;
    super::publication_tests::save_image(&before.1, &path.join("transition-before-concrete.rlp"))?;
    let unchanged = |name: &str| -> Result<()> {
        let after = application
            .inner
            .application
            .integration_transition_database_images()?;
        if after != before {
            super::publication_tests::save_image(
                &after.0,
                &path.join(format!("transition-failed-{name}-primary.rlp")),
            )?;
            super::publication_tests::save_image(
                &after.1,
                &path.join(format!("transition-failed-{name}-concrete.rlp")),
            )?;
            bail!("PRODUCTION_TRANSITION_DATABASE_CHANGED: {name}");
        }
        Ok(())
    };
    let gas_request = DagGasEstimateRequest {
        effect_id: ConsensusEffectId {
            generation: 1,
            sequence: 9,
        },
        proposal_period: 0,
        transactions: transactions
            .iter()
            .map(|rlp| DagGasEstimateInput {
                hash: rustaxa_types::keccak256(rlp).0,
                transaction_rlp: rlp.clone(),
            })
            .collect(),
    };
    for _ in 0..2 {
        let report = application
            .inner
            .application
            .with_finalized_execution_state(gas_request.proposal_period.into(), |state| {
                crate::production_dag_gas::estimate(state, &gas_request)
            })?;
        ensure!(
            report.effect_id == gas_request.effect_id
                && report.estimates.len() == gas_request.transactions.len()
                && report
                    .estimates
                    .iter()
                    .zip(&gas_request.transactions)
                    .all(|(estimate, input)| estimate.hash == input.hash
                        && estimate.gas_used == 21_000),
            "PRODUCTION_DAG_BATCH_ESTIMATES"
        );
    }
    unchanged("dag-gas-estimates")?;
    let prepared = application.prepare_transition(&candidate)?;
    ensure!(
        prepared.results().count() == 3,
        "PRODUCTION_TRANSITION_RESULT_COUNT"
    );
    for ((transaction, result), request) in prepared.results().zip(transactions) {
        let mut hash = Keccak::v256();
        let mut expected = [0; 32];
        hash.update(request);
        hash.finalize(&mut expected);
        ensure!(
            transaction.hash == expected,
            "PRODUCTION_TRANSITION_INPUT_ORDER"
        );
        ensure!(
            matches!(result,TransactionExecutionResult::Executed(r)if matches!(r.status,CodeExecutionStatus::Success)&&r.gas_used.as_u64()==21_000&&r.logs.is_empty()),
            "PRODUCTION_TRANSITION_TRANSFER_RESULT"
        );
    }
    let recipient = prepared
        .changed_accounts()
        .iter()
        .find(|r| r.address == [0x79; 20])
        .context("prepared recipient account")?;
    ensure!(
        matches!(&recipient.account,ConcreteRead::Present(r)if r.account.balance.value()==&num_bigint::BigUint::from(3_u8)),
        "PRODUCTION_TRANSITION_RECIPIENT_BALANCE"
    );
    let identity = prepared.next_identity();
    let digest = prepared.request_digest();
    ensure!(
        identity.period.as_u64() == 1,
        "PRODUCTION_TRANSITION_PERIOD"
    );
    unchanged("prepared")?;
    drop(prepared);
    unchanged("dropped")?;
    let error = application
        .prepare_transition(&bad_order)
        .err()
        .context("bad order accepted")?;
    ensure!(
        error
            .to_string()
            .contains("PBFT_INPUT_CANDIDATE_ORDER_MISMATCH"),
        "PRODUCTION_TRANSITION_BAD_ORDER_ERROR: {error}"
    );
    unchanged("rejected")?;
    let fresh = application.prepare_transition(&candidate)?;
    ensure!(
        fresh.next_identity() == identity
            && fresh.request_digest() == digest
            && fresh.results().count() == 3,
        "PRODUCTION_TRANSITION_FRESH_RESULT"
    );
    drop(fresh);
    unchanged("fresh")?;
    let empty = application.prepare_transition(&empty)?;
    ensure!(
        empty.results().count() == 0,
        "PRODUCTION_TRANSITION_EMPTY_RESULT"
    );
    drop(empty);
    unchanged("empty")?;
    let after = application
        .inner
        .application
        .integration_transition_database_images()?;
    super::publication_tests::save_image(&after.0, &path.join("transition-after-primary.rlp"))?;
    super::publication_tests::save_image(&after.1, &path.join("transition-after-concrete.rlp"))?;
    Ok(format!(
        "PRODUCTION_TRANSITION_CHECKS_PASSED: ordered=3 recipient_balance=3 native_rewards_finished=true prepared_drop_unchanged=true bad_order_rejected=true fresh_valid=true empty_valid=true primary_columns={} concrete_columns={} complete_WAL_images_equal=true",
        before.0.columns.len(),
        before.1.columns.len()
    ))
}
