//! Signals from the PBFT decision, DAG admission, and preparation owners.

use super::{Counter, Export, Gauge, Histogram, ValueHistogram, metrics_enabled};
use std::sync::LazyLock;
use std::time::{Duration, Instant};

pub static CERT_DECISIONS: Counter<5> = Counter::new(
    "rustaxa_pbft_cert_decisions_total",
    "Certificate vote decisions after matching soft quorum.",
    ["outcome"],
    [
        ["missing_proposal"],
        ["missing_dag"],
        ["qualification_failed"],
        ["deferred"],
        ["admitted"],
    ],
);

const CERT_STAGES: [[&str; 1]; 7] = [
    ["soft_quorum"],
    ["qualified"],
    ["cert_task"],
    ["local_admission"],
    ["certificate_selected"],
    ["published"],
    ["cert_quorum"],
];

pub static CERT_COMPLETED: Gauge<7> = Gauge::new(
    "rustaxa_pbft_cert_stage_last_completed_timestamp_seconds",
    "Local Unix time of the latest completion of each PBFT certification stage.",
    ["stage"],
    CERT_STAGES,
);

pub static CERT_COMPLETED_PERIOD: Gauge<7> = Gauge::new(
    "rustaxa_pbft_cert_stage_last_completed_period",
    "Candidate period for the latest completion of each PBFT certification stage.",
    ["stage"],
    CERT_STAGES,
);

pub static CERT_COMPLETED_ROUND: Gauge<7> = Gauge::new(
    "rustaxa_pbft_cert_stage_last_completed_round",
    "Candidate round for the latest completion of each PBFT certification stage.",
    ["stage"],
    CERT_STAGES,
);

const IN_FLIGHT_STAGES: [[&str; 1]; 2] = [["local_admission"], ["publication"]];

pub static CERT_IN_FLIGHT: Gauge<2> = Gauge::new(
    "rustaxa_pbft_cert_stage_in_flight_timestamp_seconds",
    "Local Unix time when the current certification stage started, if active.",
    ["stage"],
    IN_FLIGHT_STAGES,
);

pub static CERT_IN_FLIGHT_PERIOD: Gauge<2> = Gauge::new(
    "rustaxa_pbft_cert_stage_in_flight_period",
    "Candidate period under the current certification stage, if active.",
    ["stage"],
    IN_FLIGHT_STAGES,
);

pub struct CertStageInFlight(usize);

impl CertStageInFlight {
    pub fn start(index: usize, period: u64) -> Self {
        CERT_IN_FLIGHT_PERIOD.set(index, period);
        CERT_IN_FLIGHT.set(index, unix_seconds());
        Self(index)
    }
}

impl Drop for CertStageInFlight {
    fn drop(&mut self) {
        CERT_IN_FLIGHT.clear(self.0);
        CERT_IN_FLIGHT_PERIOD.clear(self.0);
    }
}

pub static DAG_ADMISSION: Counter<5> = Counter::new(
    "rustaxa_dag_ingress_blocks_total",
    "DAG block admission decisions, including members of sync responses.",
    ["outcome"],
    [
        ["fresh"],
        ["duplicate"],
        ["missing_dependency"],
        ["invalid"],
        ["handler_error"],
    ],
);

pub static DAG_REPAIR: Counter<5> = Counter::new(
    "rustaxa_dag_repair_total",
    "Repair request sends, cooldown decisions, and missing dependency outcomes.",
    ["outcome"],
    [
        ["sent"],
        ["cooldown"],
        ["resolved"],
        ["disconnected"],
        ["tracking_limit"],
    ],
);

static REPAIR_CLOCK: LazyLock<Instant> = LazyLock::new(Instant::now);

pub fn repair_elapsed_milliseconds() -> u64 {
    u64::try_from(REPAIR_CLOCK.elapsed().as_millis()).unwrap_or(u64::MAX)
}

pub struct DagRepairAge(Gauge<1, 0>);

impl DagRepairAge {
    pub fn update(&self, oldest: Option<u64>) {
        match oldest {
            Some(start) => self.0.set(0, start),
            None => self.0.clear(0),
        }
    }
}

impl Export for DagRepairAge {
    #[cfg(test)]
    fn series_limit(&self) -> usize {
        1
    }

    fn write(&self, text: &mut String) {
        self.0.family.header(text, "gauge");
        if let Some(start) = self.0.get(0) {
            let age = repair_elapsed_milliseconds().saturating_sub(start) / 1000;
            self.0.family.sample(text, 0, "", None, age);
        }
    }
}

pub static DAG_REPAIR_OLDEST: DagRepairAge = DagRepairAge(Gauge::new(
    "rustaxa_dag_repair_oldest_seconds",
    "Monotonic age of the oldest outstanding missing DAG dependency, if any.",
    [],
    [[]],
));

pub static DAG_SKIP: Counter<17> = Counter::new(
    "rustaxa_dag_proposal_skips_total",
    "Evaluated DAG proposal skips before starting VDF work.",
    ["reason"],
    [
        ["missing_proposal_period"],
        ["missing_vrf_key"],
        ["vrf_key_mismatch"],
        ["dpos_unavailable"],
        ["not_eligible"],
        ["zero_denominator"],
        ["pool_empty"],
        ["non_finalized_transaction_limit"],
        ["period_not_ready"],
        ["non_finalized_dag_limit"],
        ["low_difficulty_dag_pressure"],
        ["stale_vdf_retry"],
        ["stale_vdf_reset"],
        ["packed_transactions_empty"],
        ["missing_vdf_input"],
        ["packing_throttled"],
        ["stale_observation"],
    ],
);

pub static DAG_MEMBERS: ValueHistogram<3> = ValueHistogram::new(
    "rustaxa_dag_proposal_members",
    "Member count at the DAG proposer selection and construction boundaries.",
    ["stage"],
    [["eligible"], ["selected"], ["included"]],
);

pub static DAG_PACK_STOP: Counter<2> = Counter::new(
    "rustaxa_dag_proposal_pack_stops_total",
    "Selection stop reasons at the proposer packing owner.",
    ["reason"],
    [["snapshot_exhausted"], ["planner_limit"]],
);

pub static DAG_GAS: Gauge<2> = Gauge::new(
    "rustaxa_dag_proposal_gas",
    "Estimated selected gas and active DAG gas limit of the latest selection.",
    ["kind"],
    [["estimated"], ["limit"]],
);

pub static PBFT_ORDERED_WORK: Gauge<4> = Gauge::new(
    "rustaxa_pbft_ordered_work",
    "Latest published PBFT period workload and gas budget.",
    ["kind"],
    [
        ["dag_blocks"],
        ["user_transactions"],
        ["executed_gas"],
        ["gas_limit"],
    ],
);

#[derive(Clone, Copy)]
pub enum PreparationOutcome {
    RejectedBefore,
    Applied,
    PredecessorChanged,
    InputsChanged,
    Unavailable,
    Failed,
    StalePublication,
    Ready,
}

pub struct PreparationSample {
    started: Option<Instant>,
    elapsed: Option<Duration>,
    entered: bool,
    transactions: u64,
}

impl PreparationSample {
    pub fn start() -> Self {
        Self {
            started: metrics_enabled().then(Instant::now),
            elapsed: None,
            entered: false,
            transactions: 0,
        }
    }

    pub fn enter(&mut self, transactions: usize) {
        self.entered = true;
        self.transactions = transactions as u64;
    }

    pub fn complete(&mut self) {
        self.elapsed = self.started.map(|started| started.elapsed());
    }

    pub fn finish(&self, outcome: PreparationOutcome) {
        self.record(
            outcome,
            &PREPARATION,
            &PREPARATION_TRANSACTIONS,
            &PREPARATION_TIME,
        );
    }

    pub fn finish_proposal(&self, outcome: PreparationOutcome) {
        self.record(
            outcome,
            &PROPOSAL_PREPARATION,
            &PROPOSAL_PREPARATION_TRANSACTIONS,
            &PROPOSAL_PREPARATION_TIME,
        );
    }

    fn record(
        &self,
        outcome: PreparationOutcome,
        decisions: &Counter<8>,
        transactions: &Counter<8>,
        time: &Histogram<8>,
    ) {
        let outcome = if self.entered {
            outcome
        } else {
            PreparationOutcome::RejectedBefore
        } as usize;
        decisions.increment(outcome);
        if self.entered {
            transactions.add(outcome, self.transactions);
            if let Some(elapsed) = self.elapsed {
                time.observe(outcome, elapsed);
            }
        }
    }
}

const PREPARATION_OUTCOMES: [[&str; 1]; 8] = [
    ["rejected_before_preparation"],
    ["applied"],
    ["predecessor_changed"],
    ["inputs_changed"],
    ["unavailable"],
    ["failed"],
    ["stale_publication"],
    ["ready"],
];

pub static PROPOSAL_PREPARATION: Counter<8> = Counter::new(
    "rustaxa_pbft_proposal_preparation_total",
    "PBFT proposal proof preparation and final revalidation outcomes.",
    ["outcome"],
    PREPARATION_OUTCOMES,
);

pub static PROPOSAL_PREPARATION_TRANSACTIONS: Counter<8> = Counter::new(
    "rustaxa_pbft_proposal_preparation_transactions_total",
    "User transaction references in PBFT proposal proof preparations by outcome.",
    ["outcome"],
    PREPARATION_OUTCOMES,
);

pub static PROPOSAL_PREPARATION_TIME: Histogram<8> = Histogram::new(
    "rustaxa_pbft_proposal_preparation_seconds",
    "Elapsed PBFT proposal proof preparation time by final revalidation outcome.",
    ["outcome"],
    PREPARATION_OUTCOMES,
);

pub static PREPARATION: Counter<8> = Counter::new(
    "rustaxa_pbft_preparation_total",
    "PBFT preparation handoff outcomes.",
    ["outcome"],
    PREPARATION_OUTCOMES,
);

pub static PREPARATION_TRANSACTIONS: Counter<8> = Counter::new(
    "rustaxa_pbft_preparation_transactions_total",
    "User transaction references in PBFT preparation by handoff outcome.",
    ["outcome"],
    PREPARATION_OUTCOMES,
);

pub static PREPARATION_TIME: Histogram<8> = Histogram::new(
    "rustaxa_pbft_preparation_seconds",
    "Elapsed preparation time, excluding publication, by handoff outcome.",
    ["outcome"],
    PREPARATION_OUTCOMES,
);

pub static FAMILIES: &[&dyn Export] = &[
    &CERT_DECISIONS,
    &CERT_COMPLETED,
    &CERT_COMPLETED_PERIOD,
    &CERT_COMPLETED_ROUND,
    &CERT_IN_FLIGHT,
    &CERT_IN_FLIGHT_PERIOD,
    &DAG_ADMISSION,
    &DAG_REPAIR,
    &DAG_REPAIR_OLDEST,
    &DAG_SKIP,
    &DAG_MEMBERS,
    &DAG_PACK_STOP,
    &DAG_GAS,
    &PBFT_ORDERED_WORK,
    &PREPARATION,
    &PREPARATION_TRANSACTIONS,
    &PREPARATION_TIME,
    &PROPOSAL_PREPARATION,
    &PROPOSAL_PREPARATION_TRANSACTIONS,
    &PROPOSAL_PREPARATION_TIME,
];

pub fn unix_seconds() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |age| age.as_secs())
}
