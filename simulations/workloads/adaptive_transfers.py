"""Keep one set of transfer workers alive through rate discovery and drain."""

import math
import time
from collections.abc import Callable, Iterable, Mapping, Sequence
from concurrent.futures import Future, ThreadPoolExecutor, wait
from contextlib import ExitStack
from functools import partial
from threading import Event
from typing import Any

from eth_account.datastructures import SignedTransaction
from eth_typing import ChecksumAddress

from simulations.workloads.adaptive_controller import (
    Controller,
    Decision,
    WindowSnapshot,
)
from simulations.workloads.adaptive_measurements import (
    AdaptiveMeasurements,
    ChainSampler,
)
from simulations.workloads.simulation_workload import (
    RPC_SECONDS,
    Pending,
    Rpc,
    Sender,
    Window,
    Worker,
    WorkloadError,
)

ReceiptObserver = Callable[[dict[str, Any], float], None]
CHAIN_SAMPLE_SECONDS = 3


class AdaptiveWindow(Window):
    def __init__(
        self, first_slot: float, end: float, rate: int, index: int, worker_count: int
    ) -> None:
        super().__init__(
            first_slot, max(0.0, end - first_slot), rate, index, worker_count
        )
        self.end = end
        slot = self.slot_at(end)
        self.slots = max(0, slot + (self.start + slot / self.rate < end))
        self.counts.offered = len(range(index, self.slots, worker_count))

    def slot_at(self, now: float) -> int:
        slot = math.floor((now - self.start) * self.rate)
        # Compare absolute slot times at floating-point boundaries.
        if self.start + (slot + 1) / self.rate <= now:
            return slot + 1
        if self.start + slot / self.rate > now:
            return slot - 1
        return slot

    def skip_before(self, now: float) -> int:
        expired = self.slots if now >= self.end else min(self.slots, self.slot_at(now))
        missed = len(range(self.next_slot, expired, self.stride))
        self.counts.skipped_schedule += missed
        self.next_slot += missed * self.stride
        return missed

    def due_slot(self, now: float) -> int | None:
        if now >= self.end or self.next_slot >= self.slots or now < self.next_event():
            return None
        due = min(self.slots - 1, self.slot_at(now))
        missed = (max(self.next_slot, due) - self.next_slot) // self.stride
        self.counts.skipped_schedule += missed
        slot = self.next_slot + missed * self.stride
        self.next_slot = slot + self.stride
        if now >= self.start + (slot + 1) / self.rate:
            self.counts.skipped_schedule += 1
            return None
        return slot


class AdaptiveWorker(Worker):
    def __init__(
        self,
        rpc: Rpc,
        senders: list[Sender],
        capacity: int,
        chain_id: int,
        gas_price: int,
        measurements: AdaptiveMeasurements,
        on_receipt: ReceiptObserver | None,
    ) -> None:
        super().__init__(rpc, senders, capacity, chain_id, gas_price, [])
        self.measurements = measurements
        self.on_receipt = on_receipt
        self.poll_due = 0.0

    def send(self, sender: Sender, signed: SignedTransaction, deadline: float) -> None:
        started = time.monotonic()
        try:
            super().send(sender, signed, deadline)
        finally:
            self.measurements.record_submission(started, time.monotonic())

    def observe_pending(self, tx_hash: str, item: Pending) -> None:
        accepted_at = time.monotonic()
        if len(self.pending) == 1:
            self.poll_due = max(accepted_at, self.poll_at)
        self.measurements.accept(tx_hash, item.submitted_at, accepted_at, item.accepted)

    def observe_poll(
        self, started: float, finished: float, observed: bool, rpc_failed: bool
    ) -> None:
        self.measurements.record_poll(
            started,
            finished,
            not rpc_failed,
            max(0.0, started - self.poll_due),
            unobserved=not observed and not rpc_failed,
        )

    def record_receipt(
        self, tx_hash: str, item: Pending, receipt: dict[str, Any], observed_at: float
    ) -> None:
        try:
            if (
                receipt.get("transactionHash") != tx_hash
                or int(receipt["status"], 16) not in (0, 1)
                or int(receipt["blockNumber"], 16) < 0
                or len(receipt["blockHash"]) != 66
                or not receipt["blockHash"].startswith("0x")
            ):
                raise ValueError
            int(receipt["blockHash"], 16)
        except (KeyError, TypeError, ValueError, AttributeError):
            raise WorkloadError("The node returned an invalid receipt.") from None
        super().record_receipt(tx_hash, item, receipt, observed_at)

    def observe_receipt(
        self,
        item: Pending,
        receipt: dict[str, Any],
        observed_at: float,
        successful: bool,
    ) -> None:
        self.measurements.receipt(
            receipt["transactionHash"], receipt, observed_at, successful
        )
        if successful and self.on_receipt is not None:
            self.on_receipt(receipt, observed_at)

    def poll_until(self, request_deadline: float, observation_deadline: float) -> None:
        self.poll(request_deadline, observation_deadline=observation_deadline)
        self.poll_due = self.poll_at

    def offer(
        self,
        window: AdaptiveWindow,
        recipients: Sequence[ChecksumAddress],
        offering_deadline: float,
        cancelled: Event,
    ) -> None:
        try:
            # A poll started in this phase can finish at the worker barrier.
            poll_deadline = min(offering_deadline, window.end + RPC_SECONDS)
            while not cancelled.is_set() and (now := time.monotonic()) < window.end:
                if self.pending and now >= self.poll_at:
                    self.poll_until(poll_deadline, offering_deadline)
                    now = time.monotonic()
                if cancelled.is_set():
                    break
                slot = window.due_slot(now)
                if slot is not None:
                    self.submit(
                        slot,
                        window,
                        recipients,
                        window.end,
                        slot_expiry=min(
                            window.end, window.start + (slot + 1) / window.rate
                        ),
                    )
                else:
                    wake_at = min(window.next_event(), window.end)
                    if self.pending:
                        wake_at = min(wake_at, self.poll_at)
                    time.sleep(max(0, min(0.25, wake_at - time.monotonic())))
        except (WorkloadError, KeyboardInterrupt):
            cancelled.set()
            raise
        finally:
            window.finish()

    def drain(self, deadline: float) -> None:
        while self.pending and time.monotonic() < deadline:
            time.sleep(max(0, min(self.poll_at, deadline) - time.monotonic()))
            if time.monotonic() < deadline:
                self.poll_until(deadline, deadline)


def generator_limits(phase: Mapping[str, Any], minimum: float) -> list[str]:
    limits = [
        reason for reason in phase["generator_limits"] if reason != "skipped_schedule"
    ]
    if phase["offering_complete"] and phase["attempted"] < minimum * phase["scheduled"]:
        limits.append("submission_coverage")
    return [f"{phase['name']}:{limit}" for limit in limits]


def window_issues(
    phase: Mapping[str, Any],
    start_chain: Mapping[str, Any],
    end_chain: Mapping[str, Any],
    max_poll_delay: float,
) -> list[str]:
    issues = list(dict.fromkeys([*start_chain["issues"], *end_chain["issues"]]))
    if phase["poll_errors"]:
        issues.append("receipt_poll_errors")
    if (
        max(phase["poll_max_seconds"], phase["poll_max_overdue_seconds"])
        > max_poll_delay
    ):
        issues.append("receipt_poll_delay")
    if phase["accepted"] and phase["poll_calls"] == phase["poll_unobserved"]:
        issues.append("missing_receipt_polls")
    return issues


def phase_errors(phase: Mapping[str, Any]) -> list[str]:
    return [
        reason
        for reason, count in (
            ("rejected_transactions", phase["rejected"]),
            ("failed_receipts", phase["failed_receipts"]),
            ("ambiguous_submissions", phase["ambiguous_submitted"]),
        )
        if count
    ]


def publish_decision(phase: dict[str, Any], decision: Decision) -> None:
    phase["decision"] = {
        "action": decision.action,
        "reason": decision.reason,
        "detail": decision.detail,
        "next_rate_tps": decision.rate_tps,
    }
    phase["decision_at_monotonic"] = time.monotonic()
    print(
        f"Adaptive {phase['name']} at {phase['rate_tps']} TPS. "
        f"Attempted {phase['attempted_tps']:.2f} TPS, "
        f"accepted {phase['accepted_tps']:.2f} TPS, "
        f"observed {phase['finalized_tps']:.2f} finalized TPS, "
        f"{phase['backlog_end']} accepted pending. {decision.reason}.",
        flush=True,
    )


def run_adaptive(
    rpc: Rpc,
    rpc_url: str,
    pool: ThreadPoolExecutor,
    senders: list[Sender],
    chain_id: int,
    gas_price: int,
    recipients: Sequence[ChecksumAddress],
    parameters: Mapping[str, Any],
    expect: Mapping[str, Any],
    report: dict[str, Any],
    on_receipt: ReceiptObserver | None,
) -> None:
    controller = Controller(
        parameters["start_rate_tps"],
        parameters["rate_factor"],
        parameters["max_rate_tps"],
        parameters["max_rates"],
        expect["min_generator_coverage"],
        expect["min_finalized_fraction"],
        expect["backlog_growth_fraction"],
        expect["min_backlog_growth"],
    )
    measurements = AdaptiveMeasurements()
    chain = ChainSampler()
    cancelled = Event()
    worker_count = report["workers"]
    max_pending = parameters["max_pending"]
    phases: list[dict[str, Any]] = []
    rates: list[int] = []
    report.update(windows=phases, rates_tps=rates)
    cpu_started = time.process_time()
    started = time.monotonic()
    offering_deadline = started + parameters["offering_timeout_seconds"]
    execution_errors: list[str] = []
    last_boundary = started

    def sample_chain(receipts: Sequence[dict[str, Any]] = ()) -> dict[str, Any]:
        return chain.sample(
            rpc,
            measurements.accepted_pending(),
            min(offering_deadline, time.monotonic() + CHAIN_SAMPLE_SECONDS),
            receipt_samples=receipts,
        )

    def run_workers(
        tasks: Iterable[Callable[[], None]], *, drain: bool = False
    ) -> None:
        # Release workers after scheduling the whole phase. A partial launch
        # cannot submit or poll outside the phase after an interrupt.
        tasks = tuple(tasks)
        ready = Event()
        abort_launch = Event()
        futures: list[Future[None]] = []

        def run(task: Callable[[], None]) -> None:
            ready.wait()
            if not abort_launch.is_set():
                task()

        try:
            for task in tasks:
                futures.append(pool.submit(run, task))
        except KeyboardInterrupt:
            cancelled.set()
            abort_launch.set()
            execution_errors.append("interrupted")
        finally:
            ready.set()
        try:
            wait(futures)
        except KeyboardInterrupt:
            cancelled.set()
            execution_errors.append("interrupted")
            wait(futures)
        for future in futures:
            try:
                future.result()
            except KeyboardInterrupt:
                cancelled.set()
                execution_errors.append("interrupted")
            except WorkloadError as error:
                execution_errors.append(str(error))
        if abort_launch.is_set() and drain:
            # The first launch did no work. Retry within the same drain deadline.
            run_workers(tasks)

    with ExitStack() as stack:
        workers = [
            AdaptiveWorker(
                stack.enter_context(Rpc(rpc_url)),
                senders[index::worker_count],
                max_pending // worker_count + (index < max_pending % worker_count),
                chain_id,
                gas_price,
                measurements,
                on_receipt,
            )
            for index in range(worker_count)
        ]

        def offer(
            name: str,
            rate: int,
            duration: float,
            *,
            confirmation_of: Mapping[str, Any] | None = None,
        ) -> dict[str, Any] | None:
            nonlocal last_boundary
            start = max(time.monotonic(), last_boundary)
            schedule_start = start
            first_slot = start
            if confirmation_of is not None:
                schedule_start = confirmation_of["scheduled_end_monotonic"]
                first_slot = (
                    confirmation_of["first_scheduled_slot_monotonic"]
                    + confirmation_of["scheduled"] / rate
                )
            if schedule_start >= offering_deadline:
                return None
            offer_end = min(schedule_start + duration, offering_deadline)
            windows = [
                AdaptiveWindow(first_slot, offer_end, rate, index, worker_count)
                for index in range(worker_count)
            ]
            skipped_before_offer = sum(window.skip_before(start) for window in windows)
            measurements.begin(name, rate, start, max(start, offer_end))
            time.sleep(max(0, start - time.monotonic()))
            if start < offer_end:
                run_workers(
                    partial(
                        worker.offer, window, recipients, offering_deadline, cancelled
                    )
                    for worker, window in zip(workers, windows, strict=True)
                )
            last_boundary = math.nextafter(time.monotonic(), math.inf)
            phase = measurements.finish(
                last_boundary, [window.counts for window in windows]
            )
            offering_complete = (
                offer_end >= schedule_start + duration and not cancelled.is_set()
            )
            phase.update(
                name=name,
                offering_complete=offering_complete,
                complete=offering_complete,
                requested_seconds=duration,
                scheduled_start_monotonic=schedule_start,
                first_scheduled_slot_monotonic=first_slot,
                scheduled_end_monotonic=offer_end,
                pre_offer_delay_seconds=start - schedule_start,
                skipped_before_offer=skipped_before_offer,
                boundary_delay_seconds=max(0.0, last_boundary - offer_end),
            )
            phase["execution_errors"] = phase_errors(phase)
            return phase

        try:
            confirmation_of = None
            start_chain = sample_chain()
            report["initial_chain"] = start_chain
            execution_errors.extend(start_chain["errors"])
            while not execution_errors and (
                confirmation_of is not None or time.monotonic() < offering_deadline
            ):
                rate = controller.rate_tps
                if confirmation_of is None:
                    rates.append(rate)
                    if parameters["warmup_seconds"]:
                        warmup = offer("warmup", rate, parameters["warmup_seconds"])
                        if warmup is None:
                            break
                        phases.append(warmup)
                        execution_errors.extend(warmup["execution_errors"])
                        if (
                            not execution_errors
                            and time.monotonic() < offering_deadline
                        ):
                            start_chain = sample_chain(warmup["receipt_samples"])
                            warmup["chain"] = start_chain
                            execution_errors.extend(start_chain["errors"])
                        limits = generator_limits(
                            warmup, expect["min_generator_coverage"]
                        )
                        issues = window_issues(
                            warmup,
                            start_chain,
                            start_chain,
                            expect["max_poll_delay_seconds"],
                        )
                        warmup["generator_limits_for_verdict"] = limits
                        warmup["measurement_issues"] = issues
                        if execution_errors:
                            publish_decision(
                                warmup,
                                controller.stop_invalid(
                                    "execution_error", execution_errors[0]
                                ),
                            )
                            break
                        issue = (
                            issues[0]
                            if issues and warmup["complete"]
                            else "receipt_poll_errors"
                            if warmup["poll_errors"]
                            else None
                        )
                        if issue is not None:
                            publish_decision(
                                warmup,
                                controller.stop_invalid(
                                    "measurement_inconclusive", issue
                                ),
                            )
                            break
                        if limits:
                            publish_decision(
                                warmup,
                                controller.stop_invalid("generator_limited", limits[0]),
                            )
                            break
                if execution_errors or (
                    confirmation_of is None and time.monotonic() >= offering_deadline
                ):
                    break
                phase = offer(
                    "measurement" if confirmation_of is None else "confirmation",
                    rate,
                    parameters["measure_seconds"],
                    confirmation_of=confirmation_of,
                )
                if phase is None:
                    break
                phases.append(phase)
                execution_errors.extend(phase["execution_errors"])
                phase["chain_start"] = start_chain
                if time.monotonic() < offering_deadline and not execution_errors:
                    end_chain = sample_chain(phase["receipt_samples"])
                    phase["chain"] = end_chain
                    execution_errors.extend(end_chain["errors"])
                else:
                    end_chain = start_chain
                phase["complete"] &= time.monotonic() < offering_deadline
                limits = generator_limits(phase, expect["min_generator_coverage"])
                issues = window_issues(
                    phase, start_chain, end_chain, expect["max_poll_delay_seconds"]
                )
                phase["generator_limits_for_verdict"] = limits
                phase["measurement_issues"] = issues
                decision = controller.observe(
                    WindowSnapshot(
                        rate_tps=rate,
                        complete=phase["complete"],
                        scheduled=phase["scheduled"],
                        attempted=phase["attempted"],
                        accepted=phase["accepted"],
                        successful_finalized=phase["successful_finalized"],
                        backlog_start=phase["backlog_start"],
                        backlog_end=phase["backlog_end"],
                        duration_seconds=phase["duration_seconds"],
                        generator_limits=tuple(limits),
                        execution_errors=tuple(execution_errors),
                        measurement_issues=tuple(issues),
                        receipt_poll_errors=phase["poll_errors"],
                        finalized_pending=end_chain["finalized_pending"],
                        finalized_pending_start=start_chain["finalized_pending"],
                    )
                )
                publish_decision(phase, decision)
                if decision.action == "stop":
                    break
                start_chain = end_chain
                confirmation_of = phase if decision.action == "hold" else None
        except KeyboardInterrupt:
            execution_errors.append("interrupted")

        offering_finished = time.monotonic()
        if controller.report()["stop_reason"] is None:
            if execution_errors:
                controller.stop_invalid("execution_error", execution_errors[0])
            else:
                controller.finish_time_limit()
        drain_start = max(offering_finished, last_boundary)
        drain_deadline = drain_start + parameters["drain_timeout_seconds"]
        measurements.begin("drain", 0, drain_start, drain_start)
        time.sleep(max(0, drain_start - time.monotonic()))
        run_workers(
            (partial(worker.drain, drain_deadline) for worker in workers), drain=True
        )
        drain_end = math.nextafter(max(drain_start, time.monotonic()), math.inf)
        drain = measurements.finish(drain_end, [])

    report.update(controller.report())
    report["discovery_passed"] = report["passed"]
    failures = [] if report["passed"] else [report["stop_reason"]]
    if report["stop_detail"] and report["stop_detail"] not in failures:
        failures.append(report["stop_detail"])
    outstanding = measurements.outstanding()
    if outstanding:
        failures.append("drain_timeout")
    if drain["failed_receipts"]:
        failures.append("failed_receipts")
    failures.extend(execution_errors)
    report.update(
        passed=not failures,
        failures=list(dict.fromkeys(failures)),
        drain=drain
        | {
            "deadline_monotonic": drain_deadline,
            "outstanding_after_drain": outstanding,
        },
        submission_cohorts=measurements.report_cohorts(min(drain_deadline, drain_end)),
        receipt_samples=measurements.receipt_samples,
        offering_elapsed_seconds=offering_finished - started,
        offering_deadline_monotonic=offering_deadline,
        generator_cpu_seconds=time.process_time() - cpu_started,
    )
