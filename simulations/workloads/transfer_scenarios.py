"""Run signed transfer scenarios through the public RPC endpoint."""

import math
import random
import time
from bisect import bisect_right
from collections.abc import Callable, Mapping, Sequence
from concurrent.futures import ThreadPoolExecutor
from dataclasses import dataclass, field
from pathlib import Path
from threading import Lock
from typing import Any

from eth_typing import ChecksumAddress

from simulations.workloads.adaptive_transfers import run_adaptive
from simulations.workloads.simulation_workload import (
    Counts,
    Pending,
    Rpc,
    Sender,
    Window,
    Worker,
    WorkloadError,
    init_nonces,
    open_wallets,
    recipient_addresses,
    reconcile_other_journals,
    sender_ownership,
    summarize,
)
from simulations.workloads.transfer_measurements import (
    SOAK_WINDOW_LIMIT,
    LatencyDistribution,
    ReceiptMeasurements,
    sample_receipt,
)

ReceiptObserver = Callable[[dict[str, Any], float], None]


@dataclass(frozen=True)
class Phase:
    name: str
    start: float
    duration: float
    rate: int

    @property
    def end(self) -> float:
        return self.start + self.duration


@dataclass
class CycleMeasurements:
    burst_index: int
    observation_cutoff: float
    pending: int = 0
    peak_outstanding: int = 0
    last_burst_receipt: float = 0
    burst_receipts_after_burst: int = 0
    recovery_latencies: LatencyDistribution = field(default_factory=LatencyDistribution)
    recovery_lower_bounds: LatencyDistribution = field(
        default_factory=LatencyDistribution
    )
    recovery_failed: int = 0
    recovery_rejected: int = 0

    @property
    def recovery_index(self) -> int:
        return self.burst_index + 1

    def record_receipt(
        self,
        origin: int,
        item: Pending,
        observed_at: float,
        burst_end: float,
        successful: bool,
    ) -> None:
        self.pending -= 1
        if origin == self.burst_index:
            self.last_burst_receipt = max(observed_at, self.last_burst_receipt)
            if observed_at >= burst_end:
                self.burst_receipts_after_burst += 1
        elif item.submitted_at < self.observation_cutoff:
            if observed_at > self.observation_cutoff:
                self.record_outstanding(item.submitted_at)
            elif successful:
                latency = observed_at - item.submitted_at
                self.recovery_latencies.add(latency)
                self.recovery_lower_bounds.add(latency)
            else:
                self.recovery_failed += 1

    def record_outstanding(self, submitted_at: float) -> None:
        if submitted_at < self.observation_cutoff:
            self.recovery_lower_bounds.add(self.observation_cutoff - submitted_at)


class StageMeasurements:
    def __init__(
        self,
        phases: Sequence[Phase],
        soak_windows: int,
        recovery_timeout: float,
        recovery_observation_seconds: float | None = None,
        *,
        latest_observation_at: float = math.inf,
    ) -> None:
        self.phases = phases
        self.ends = [phase.end for phase in phases]
        self.submission = [ReceiptMeasurements() for _ in phases]
        self.observation = [ReceiptMeasurements() for _ in phases]
        self.measurement = ReceiptMeasurements()
        self.drain = ReceiptMeasurements()
        self.outstanding = 0
        self.peak_outstanding = 0
        self.window_seconds = phases[1].duration / soak_windows if soak_windows else 0
        self.windows = [ReceiptMeasurements() for _ in range(soak_windows)]
        self.recovery_timeout = recovery_timeout
        self.recovery_observation_seconds = (
            recovery_timeout
            if recovery_observation_seconds is None
            else recovery_observation_seconds
        )
        self.cycles = [
            CycleMeasurements(
                index,
                min(
                    phase.end + self.recovery_observation_seconds, latest_observation_at
                ),
            )
            for index, phase in enumerate(phases)
            if phase.name == "burst" and recovery_timeout
        ]
        self.cycles_by_origin = {
            origin: cycle
            for cycle in self.cycles
            for origin in (cycle.burst_index, cycle.recovery_index)
        }
        self.lock = Lock()

    def pending(self, origin: int) -> None:
        with self.lock:
            self.outstanding += 1
            self.peak_outstanding = max(self.peak_outstanding, self.outstanding)
            if (cycle := self.cycles_by_origin.get(origin)) is not None:
                cycle.pending += 1
                cycle.peak_outstanding = max(cycle.peak_outstanding, cycle.pending)

    def receipt(
        self,
        origin: int,
        item: Pending,
        receipt: dict[str, Any],
        observed_at: float,
        successful: bool,
    ) -> None:
        latency = observed_at - item.submitted_at
        index = bisect_right(self.ends, observed_at)
        with self.lock:
            self.outstanding -= 1
            self.submission[origin].add(receipt, latency, successful)
            if origin > 0:
                self.measurement.add(receipt, latency, successful)
            if index == len(self.phases):
                self.drain.add(receipt, latency, successful)
            else:
                self.observation[index].add(receipt, latency, successful)
            if self.windows and index == 1:
                elapsed = observed_at - self.phases[1].start
                window = min(len(self.windows) - 1, int(elapsed / self.window_seconds))
                self.windows[window].add(receipt, latency, successful)
            if (cycle := self.cycles_by_origin.get(origin)) is not None:
                cycle.record_receipt(
                    origin, item, observed_at, self.ends[cycle.burst_index], successful
                )

    def record_recovery_outstanding(self, origin: int, submitted_at: float) -> None:
        cycle = self.cycles_by_origin.get(origin)
        if cycle is not None and origin == cycle.recovery_index:
            with self.lock:
                cycle.record_outstanding(submitted_at)

    def record_recovery_rejection(self, origin: int, submitted_at: float) -> None:
        cycle = self.cycles_by_origin.get(origin)
        if (
            cycle is not None
            and origin == cycle.recovery_index
            and submitted_at < cycle.observation_cutoff
        ):
            with self.lock:
                cycle.recovery_rejected += 1


class ScenarioWorker(Worker):
    def __init__(
        self,
        rpc: Rpc,
        senders: list[Sender],
        capacity: int,
        chain_id: int,
        gas_price: int,
        windows: Sequence[Window],
        measurements: StageMeasurements,
        on_receipt: ReceiptObserver | None,
    ) -> None:
        super().__init__(rpc, senders, capacity, chain_id, gas_price, windows)
        self.measurements = measurements
        self.on_receipt = on_receipt
        self.origins = {
            id(window.counts): index for index, window in enumerate(windows)
        }

    def submit(
        self,
        slot: int,
        window: Window,
        recipients: Sequence[ChecksumAddress],
        deadline: float,
        *,
        slot_expiry: float | None = None,
    ) -> None:
        super().submit(
            slot, window, recipients, min(window.end, deadline), slot_expiry=slot_expiry
        )

    def observe_pending(self, tx_hash: str, item: Pending) -> None:
        self.measurements.pending(self.origins[id(item.counts)])

    def observe_rejection(self, counts: Counts, submitted_at: float) -> None:
        self.measurements.record_recovery_rejection(
            self.origins[id(counts)], submitted_at
        )

    def record_recovery_outstanding(self) -> None:
        for item in self.pending.values():
            self.measurements.record_recovery_outstanding(
                self.origins[id(item.counts)], item.submitted_at
            )

    def observe_receipt(
        self,
        item: Pending,
        receipt: dict[str, Any],
        observed_at: float,
        successful: bool,
    ) -> None:
        self.measurements.receipt(
            self.origins[id(item.counts)], item, receipt, observed_at, successful
        )
        if successful and self.on_receipt is not None:
            self.on_receipt(receipt, observed_at)


def run_worker(
    url: str,
    senders: list[Sender],
    capacity: int,
    chain_id: int,
    gas_price: int,
    windows: Sequence[Window],
    recipients: Sequence[ChecksumAddress],
    deadline: float,
    measurements: StageMeasurements,
    on_receipt: ReceiptObserver | None,
) -> list[Counts]:
    with Rpc(url) as rpc:
        worker = ScenarioWorker(
            rpc,
            senders,
            capacity,
            chain_id,
            gas_price,
            windows,
            measurements,
            on_receipt,
        )
        worker.run_windows(recipients, deadline)
        if measurements.cycles:
            worker.record_recovery_outstanding()
    return [window.counts for window in windows]


def summarize_phase(
    counts: Sequence[Counts],
    duration: float,
    submitted: ReceiptMeasurements,
    observed: Sequence[ReceiptMeasurements],
) -> dict[str, Any]:
    report = summarize(counts, duration)
    successful_during_window = sum(receipts.successful for receipts in observed)
    finalized_during_window = sum(
        receipts.successful + receipts.failed for receipts in observed
    )
    limits = [
        key
        for key in (
            "skipped_schedule",
            "skipped_pending_limit",
            "skipped_unconfirmed_nonce",
            "submission_not_sent",
        )
        if report[key]
    ]
    report.update(
        submitted.report(duration),
        duration_seconds=duration,
        scheduled=report["offered"],
        unknown=report["submission_unknown"],
        outstanding_after_drain=report["outstanding"],
        achieved_submission_tps=report["submitted"] / duration if duration else 0,
        finalized_during_window=finalized_during_window,
        finalized_tps=successful_during_window / duration if duration else 0,
        generator_limits=limits,
        generator_saturated=bool(limits),
    )
    return report


def evaluate_stage(stage: dict[str, Any], expect: Mapping[str, Any]) -> list[str]:
    measurement = stage["measurement"]
    failures = []
    if stage["drain"]["outstanding_after_drain"] > expect.get(
        "outstanding_after_drain", 0
    ):
        failures.append("outstanding_after_drain")
    if measurement["finalized_ratio"] < expect.get("min_finalized_ratio", 0.99):
        failures.append("min_finalized_ratio")
    if measurement["rejected"] > expect.get("max_rejected", 0):
        failures.append("max_rejected")
    if measurement["finalized_tps"] < expect.get("min_finalized_tps", 0):
        failures.append("min_finalized_tps")
    p95 = measurement["p95_finalization_seconds"]
    if "max_p95_seconds" in expect and (p95 is None or p95 > expect["max_p95_seconds"]):
        failures.append("max_p95_seconds")
    return failures


def report_recovery(
    measurements: StageMeasurements,
    cycle: CycleMeasurements,
    burst_outstanding: int,
    expect: Mapping[str, Any],
) -> tuple[dict[str, Any], list[str]]:
    recovery_start = measurements.phases[cycle.recovery_index].start
    cleared_after = (
        None
        if burst_outstanding
        else max(0.0, cycle.last_burst_receipt - recovery_start)
    )
    baseline = measurements.submission[1]
    baseline_p95 = baseline.latency.percentile(0.95)
    cohort_size = (
        cycle.recovery_lower_bounds.count
        + cycle.recovery_failed
        + cycle.recovery_rejected
    )
    rank = math.ceil(0.95 * cohort_size)
    observed = cycle.recovery_latencies
    # Use the same cohort rank for the upper bound from successful receipts
    # and the lower bound that includes the age of each missing receipt.
    upper_bounds = observed.rank_bounds(rank)
    lower_bounds = cycle.recovery_lower_bounds.rank_bounds(rank)
    recovery_p95 = upper_bounds[1] if upper_bounds is not None else None
    recovery_p95_lower_bound = lower_bounds[0] if lower_bounds is not None else None
    recovery_ratio = (
        recovery_p95 / baseline_p95
        if baseline_p95 and recovery_p95 is not None
        else None
    )
    ratio_limit = expect.get("max_recovery_p95_ratio")
    latency_limit = (
        baseline_p95 * ratio_limit
        if baseline_p95 is not None and ratio_limit is not None
        else None
    )
    verdict = "not_configured"
    if ratio_limit is not None:
        if latency_limit is None or not cohort_size:
            verdict = "insufficient_observations"
        elif recovery_p95 is not None and recovery_p95 <= latency_limit:
            verdict = "passed"
        # A rejected or reverted transfer cannot supply a successful receipt.
        elif (
            recovery_p95_lower_bound is None or recovery_p95_lower_bound > latency_limit
        ):
            verdict = "threshold_exceeded"
        else:
            verdict = "insufficient_observations"
    recovery = {
        "deadline_seconds": measurements.recovery_timeout,
        "observation_deadline_seconds": measurements.recovery_observation_seconds,
        "peak_outstanding": cycle.peak_outstanding,
        "burst_outstanding_at_recovery_start": (
            burst_outstanding + cycle.burst_receipts_after_burst
        ),
        "burst_backlog_clear_seconds": cleared_after,
        "baseline_p95_seconds": baseline_p95,
        "recovery_p95_seconds": recovery_p95,
        "recovery_p95_ratio": recovery_ratio,
        "baseline_receipts": baseline.successful,
        "recovery_cohort_size": cohort_size,
        "recovery_receipts_by_deadline": observed.count + cycle.recovery_failed,
        "recovery_p95_required_receipts": rank,
        "recovery_p95_lower_bound_seconds": recovery_p95_lower_bound,
        "recovery_p95_limit_seconds": latency_limit,
        "recovery_latency_verdict": verdict,
    }
    failures = []
    if len(measurements.cycles) == 1:
        missed_deadline = (
            cleared_after is None or cleared_after > measurements.recovery_timeout
        )
    else:
        # Compare clock times to avoid rounding the elapsed clearance time.
        deadline = recovery_start + measurements.recovery_timeout
        missed_deadline = cleared_after is None or cycle.last_burst_receipt > deadline
    if missed_deadline:
        failures.append("recovery_timeout_seconds")
    if verdict in {"threshold_exceeded", "insufficient_observations"}:
        failures.append("max_recovery_p95_ratio")
    return recovery, failures


def execution_failures(
    first: Mapping[str, Any],
    second: Mapping[str, Any],
    threshold_failures: Sequence[str],
) -> list[str]:
    failures = []
    if first["failed_receipts"] or second["failed_receipts"]:
        failures.append("failed_receipts")
    if first["submission_unknown"] or second["submission_unknown"]:
        failures.append("unresolved_submission")
    if threshold_failures and (
        first["receipt_poll_errors"] or second["receipt_poll_errors"]
    ):
        failures.append("receipt_poll_errors")
    return failures


def report_repeated_burst(
    stage: dict[str, Any],
    measurements: StageMeasurements,
    reports: Sequence[dict[str, Any]],
    expect: Mapping[str, Any],
) -> list[str]:
    stage_start = measurements.phases[0].start
    cycle_reports = []
    first_failed_cycle = None
    stage_failures: list[str] = []
    for number, cycle in enumerate(measurements.cycles, 1):
        burst = reports[cycle.burst_index]
        recovery = reports[cycle.recovery_index]
        stats, thresholds = report_recovery(
            measurements, cycle, burst["outstanding_after_drain"], expect
        )
        stage_failures.extend(key for key in thresholds if key not in stage_failures)
        if burst["rejected"] + recovery["rejected"] > expect.get("max_rejected", 0):
            thresholds.append("max_rejected")
        outstanding = (
            burst["outstanding_after_drain"] + recovery["outstanding_after_drain"]
        )
        if outstanding > expect.get("outstanding_after_drain", 0):
            thresholds.append("outstanding_after_drain")
        generator_limits = list(
            dict.fromkeys(burst["generator_limits"] + recovery["generator_limits"])
        )
        failures = execution_failures(burst, recovery, thresholds)
        if generator_limits:
            failures.append("generator_saturated")
        failures.extend(thresholds)
        if failures and first_failed_cycle is None:
            first_failed_cycle = {"cycle": number, "criterion": failures[0]}
        burst_phase = measurements.phases[cycle.burst_index]
        recovery_phase = measurements.phases[cycle.recovery_index]
        cycle_reports.append(
            {
                **stats,
                "cycle": number,
                "burst_start_offset_seconds": burst_phase.start - stage_start,
                "recovery_start_offset_seconds": recovery_phase.start - stage_start,
                "recovery_end_offset_seconds": recovery_phase.end - stage_start,
                "backlog_deadline_offset_seconds": (
                    recovery_phase.start - stage_start + measurements.recovery_timeout
                ),
                "observation_cutoff_offset_seconds": cycle.observation_cutoff
                - stage_start,
                "burst": burst,
                "recovery": recovery,
                "outstanding_after_drain": outstanding,
                "generator_limits": generator_limits,
                "failures": failures,
                "passed": not failures,
            }
        )
    stage.update(
        phases={"baseline": reports[1]},
        cycles=cycle_reports,
        first_failed_cycle=first_failed_cycle,
    )
    return stage_failures


def report_soak(
    stage: dict[str, Any], measurements: StageMeasurements, expect: Mapping[str, Any]
) -> list[str]:
    seconds = measurements.window_seconds
    windows = [
        {
            "offset_seconds": index * seconds,
            "duration_seconds": seconds,
            **window.report(seconds),
        }
        for index, window in enumerate(measurements.windows)
    ]
    first_p95 = windows[0]["p95_finalization_seconds"]
    drift = None
    if all(window["p95_finalization_seconds"] is not None for window in windows):
        drift = (
            max(window["p95_finalization_seconds"] for window in windows) - first_p95
        )
    stage["windows"] = windows
    stage["p95_drift_seconds"] = drift
    failures = []
    if any(window["successful_finalized"] == 0 for window in windows):
        failures.append("no_finalization_progress")
    if "max_p95_drift_seconds" in expect and (
        drift is None or drift > expect["max_p95_drift_seconds"]
    ):
        failures.append("max_p95_drift_seconds")
    return failures


def report_stage(
    counts: Sequence[Sequence[Counts]],
    measurements: StageMeasurements,
    elapsed: float,
    cpu_seconds: float,
    expect: Mapping[str, Any],
    *,
    shape: str,
) -> dict[str, Any]:
    phases = measurements.phases
    scheduled_seconds = sum(phase.duration for phase in phases)
    drain_seconds = max(0, elapsed - scheduled_seconds)
    reports = [
        {
            "rate_tps": phase.rate,
            "duration_seconds": phase.duration,
            **summarize_phase(phase_counts, phase.duration, submitted, [observed]),
        }
        for phase, phase_counts, submitted, observed in zip(
            phases,
            counts,
            measurements.submission,
            measurements.observation,
            strict=True,
        )
    ]
    warmup = reports[0]
    duration = sum(phase.duration for phase in phases[1:])
    measurement = summarize_phase(
        [count for phase_counts in counts[1:] for count in phase_counts],
        duration,
        measurements.measurement,
        measurements.observation[1:],
    )
    outstanding = warmup["outstanding"] + measurement["outstanding"]
    drain = {
        **measurements.drain.report(drain_seconds),
        "duration_seconds": drain_seconds,
        "outstanding_at_start": outstanding
        + measurements.drain.successful
        + measurements.drain.failed,
        "outstanding_after_drain": outstanding,
    }
    generator_limits = measurement["generator_limits"]
    stage = {
        "rate_tps": phases[1].rate,
        "warmup": warmup,
        "measurement": measurement,
        "drain": drain,
        "drain_seconds": drain_seconds,
        "pending_cleared": outstanding == 0,
        "peak_outstanding": measurements.peak_outstanding,
        "generator_cpu_seconds": cpu_seconds,
        "elapsed_seconds": elapsed,
    }
    if shape in {"steady", "staircase"}:
        stage["generator_limits_by_phase"] = {
            "warmup": warmup["generator_limits"],
            "measurement": generator_limits,
        }
        generator_limits = list(
            dict.fromkeys(warmup["generator_limits"] + generator_limits)
        )
    stage["generator_limits"] = generator_limits
    stage["inconclusive"] = bool(generator_limits)
    threshold_failures = evaluate_stage(stage, expect)
    if len(measurements.cycles) > 1:
        threshold_failures.extend(
            report_repeated_burst(stage, measurements, reports, expect)
        )
    elif measurements.cycles:
        stage["phases"] = {
            phase.name: report
            for phase, report in zip(phases[1:], reports[1:], strict=True)
        }
        (cycle,) = measurements.cycles
        recovery, failures = report_recovery(
            measurements,
            cycle,
            reports[cycle.burst_index]["outstanding_after_drain"],
            expect,
        )
        recovery["peak_outstanding"] = measurements.peak_outstanding
        stage["recovery"] = recovery
        threshold_failures.extend(failures)
    if measurements.windows:
        threshold_failures.extend(report_soak(stage, measurements, expect))
    execution = execution_failures(warmup, measurement, threshold_failures)
    failures = execution + threshold_failures
    if generator_limits:
        failures.append("generator_saturated")
    stage.update(
        passed=not failures,
        failures=failures,
        execution_failures=execution,
        threshold_failures=threshold_failures,
    )
    return stage


def stage_phases(
    start: float, rates: Sequence[int], parameters: Mapping[str, Any], shape: str
) -> list[Phase]:
    warmup = Phase("warmup", start, parameters["warmup_seconds"], rates[0])
    duration = parameters["measure_seconds"]
    if shape not in {"burst", "repeated-burst"}:
        return [warmup, Phase("measurement", warmup.end, duration, rates[0])]
    phases = [warmup, Phase("baseline", warmup.end, duration, rates[0])]
    cycles = parameters["cycles"] if shape == "repeated-burst" else 1
    for _ in range(cycles):
        burst = Phase("burst", phases[-1].end, duration, rates[1])
        recovery = Phase(
            "recovery", burst.end, parameters["recovery_seconds"], rates[2]
        )
        phases.extend((burst, recovery))
    return phases


def staircase_verdict(report: dict[str, Any], expect: Mapping[str, Any]) -> list[str]:
    last_passing_rate = None
    first_missed_threshold = None
    first_inconclusive_rate = None
    execution_failures = []
    for stage in report["stages"]:
        if stage["inconclusive"]:
            first_inconclusive_rate = stage["rate_tps"]
        if stage["execution_failures"]:
            execution_failures = stage["execution_failures"]
            break
        if stage["inconclusive"]:
            break
        if stage["passed"]:
            last_passing_rate = stage["rate_tps"]
        else:
            first_missed_threshold = {
                "rate_tps": stage["rate_tps"],
                "failures": stage["threshold_failures"],
            }
            break
    all_rates_passed = len(report["stages"]) == len(report["rates_tps"]) and all(
        stage["passed"] for stage in report["stages"]
    )
    report.update(
        last_passing_rate_tps=last_passing_rate,
        first_missed_threshold=first_missed_threshold,
        first_inconclusive_rate_tps=first_inconclusive_rate,
        lower_bound_tps=last_passing_rate if all_rates_passed else None,
        inconclusive=first_inconclusive_rate is not None,
    )
    if execution_failures:
        return execution_failures
    if first_inconclusive_rate is not None:
        return ["generator_saturated"]
    if first_missed_threshold is None and not all_rates_passed:
        return ["staircase_drain_incomplete"]
    if expect.get("expect_threshold_crossing", False):
        return [] if first_missed_threshold else ["expected_threshold_crossing"]
    return first_missed_threshold["failures"] if first_missed_threshold else []


def run_transfer_scenario(
    rpc_url: str,
    wallets: Path,
    journal: Path,
    parameters: Mapping[str, Any],
    expect: Mapping[str, Any],
    *,
    on_start: Callable[[float, float], None] | None = None,
    on_receipt: ReceiptObserver | None = None,
) -> dict[str, Any]:
    """Run a validated scenario. Times passed to observers use the monotonic clock."""
    shape = parameters.get("shape", "steady")
    rates = parameters.get("rates_tps", [])
    timeout = parameters["drain_timeout_seconds"]
    report: dict[str, Any] = {
        "shape": shape,
        "rates_tps": rates,
        "passed": False,
        "failures": [],
        "stages": [],
        "receipt_samples": [],
    }
    if shape == "repeated-burst":
        report["first_failed_cycle"] = None
    try:
        journal.mkdir(mode=0o700, parents=True, exist_ok=True)
        chain_id, senders = open_wallets(str(wallets), journal)
        if "senders" in parameters and len(senders) != parameters["senders"]:
            raise WorkloadError("The sender wallet count does not match the scenario.")
        senders = senders[1:]
        if not senders:
            raise WorkloadError(
                "The scenario requires a funded sender besides the faucet."
            )
        max_pending = parameters["max_pending"]
        workers = min(parameters["workers"], len(senders), max_pending)
        seed = parameters["seed"]
        random.Random(seed).shuffle(senders)
        recipients = recipient_addresses(seed)
        soak_windows = 0
        if shape == "soak":
            ratio = parameters["measure_seconds"] / parameters["window_seconds"]
            soak_windows = round(ratio)
            if not (
                2 <= soak_windows <= SOAK_WINDOW_LIMIT
                and math.isclose(ratio, soak_windows)
            ):
                raise WorkloadError("Soak requires 2 to 256 equal measurement windows.")
        report.update(
            chain_id=chain_id,
            workers=workers,
            sender_count=len(senders),
            max_pending=max_pending,
        )
        with (
            sender_ownership(wallets),
            Rpc(rpc_url) as rpc,
            ThreadPoolExecutor(max_workers=workers) as pool,
        ):
            setup_deadline = time.monotonic() + timeout
            if int(rpc.call("eth_chainId", [], setup_deadline), 16) != chain_id:
                raise WorkloadError(
                    "RPC chain ID does not match the sender wallet file."
                )
            reconcile_other_journals(rpc, wallets, senders, setup_deadline)
            init_nonces(rpc, senders, setup_deadline)
            if shape == "adaptive":
                gas_price = int(rpc.call("eth_gasPrice", [], setup_deadline), 16)
                run_adaptive(
                    rpc,
                    rpc_url,
                    pool,
                    senders,
                    chain_id,
                    gas_price,
                    recipients,
                    parameters,
                    expect,
                    report,
                    on_receipt,
                )
                return report
            for stage_rates in (
                [[rate] for rate in rates] if shape == "staircase" else [rates]
            ):
                gas_price = int(
                    rpc.call("eth_gasPrice", [], time.monotonic() + timeout), 16
                )
                cpu_start = time.process_time()
                start = time.monotonic()
                phases = stage_phases(start, stage_rates, parameters, shape)
                deadline = phases[-1].end + timeout
                if on_start is not None and not report["stages"]:
                    on_start(phases[1].start, phases[-1].end)
                # Receipt polling discards results at the drain deadline.
                latest_observation_at = (
                    math.nextafter(deadline, -math.inf)
                    if shape == "repeated-burst"
                    else math.inf
                )
                measurements = StageMeasurements(
                    phases,
                    soak_windows,
                    expect.get(
                        "recovery_timeout_seconds",
                        parameters.get("recovery_seconds", 0),
                    ),
                    recovery_observation_seconds=expect.get(
                        "recovery_observation_seconds",
                        parameters["recovery_seconds"]
                        if shape == "repeated-burst"
                        else None,
                    ),
                    latest_observation_at=latest_observation_at,
                )
                futures = [
                    pool.submit(
                        run_worker,
                        rpc_url,
                        senders[index::workers],
                        max_pending // workers + (index < max_pending % workers),
                        chain_id,
                        gas_price,
                        [
                            Window(
                                phase.start, phase.duration, phase.rate, index, workers
                            )
                            for phase in phases
                        ],
                        recipients,
                        deadline,
                        measurements,
                        on_receipt,
                    )
                    for index in range(workers)
                ]
                counts = list(
                    zip(*(future.result() for future in futures), strict=True)
                )
                stage = report_stage(
                    counts,
                    measurements,
                    time.monotonic() - start,
                    time.process_time() - cpu_start,
                    expect,
                    shape=shape,
                )
                report["stages"].append(stage)
                for receipt in stage["measurement"]["receipt_samples"]:
                    sample_receipt(report["receipt_samples"], receipt)
                if not stage["passed"] or not stage["pending_cleared"]:
                    break
        if shape == "staircase":
            report["failures"] = staircase_verdict(report, expect)
        else:
            report["failures"] = report["stages"][0]["failures"]
            report["inconclusive"] = report["stages"][0]["inconclusive"]
            if shape == "repeated-burst":
                report["first_failed_cycle"] = report["stages"][0]["first_failed_cycle"]
        report["passed"] = not report["failures"]
    except WorkloadError as error:
        report["failures"] = ["workload_error"]
        report["error"] = str(error)
        if shape == "adaptive":
            report.update(
                stop_reason="execution_error",
                stop_detail=str(error),
                discovery_passed=False,
            )
    return report
