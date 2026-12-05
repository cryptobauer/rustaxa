"""Run coordinated RPC and validator recovery scenarios."""

import json
import subprocess
import time
from collections.abc import Mapping
from concurrent.futures import Future, ThreadPoolExecutor
from dataclasses import asdict, dataclass, field
from pathlib import Path
from threading import Event, Lock
from typing import Any

from simulations.framework.compose_project import (
    RPC_NODE,
    Simulation,
    SimulationError,
    call,
    execute,
    remaining,
)
from simulations.workloads.simulation_workload import (
    RequestNotSent,
    Rpc,
    Window,
    WorkloadError,
)
from simulations.workloads.transfer_measurements import LatencyDistribution
from simulations.workloads.transfer_scenarios import run_transfer_scenario

COMPARE_METRICS = (
    "accepted",
    "achieved_submission_tps",
    "finalized_tps",
    "p95_finalization_seconds",
)
RECEIPT_WINDOWS = ("before", "during", "after")
SCENARIO_ERRORS = (
    OSError,
    ValueError,
    KeyError,
    TypeError,
    SimulationError,
    subprocess.TimeoutExpired,
)


@dataclass(frozen=True)
class FinalizedTransfer:
    transaction_hash: str
    block_hash: str
    block_number: int

    @classmethod
    def from_receipt(cls, receipt: Mapping[str, Any]) -> "FinalizedTransfer":
        return cls(
            receipt["transactionHash"],
            receipt["blockHash"],
            int(receipt["blockNumber"], 16),
        )


def transfer_inputs(simulation: Simulation) -> tuple[str, Path, Path]:
    journal = simulation.run_state / "workload"
    journal.mkdir(mode=0o700, exist_ok=True)
    return (
        simulation.endpoint(RPC_NODE),
        simulation.run_state / "inputs/senders.json",
        journal,
    )


def check_agreement(simulation: Simulation, receipts: list[FinalizedTransfer]) -> None:
    deadline = time.monotonic() + simulation.args.timeout

    def check() -> None:
        for receipt in receipts:
            simulation.check_receipt(asdict(receipt), deadline)

    simulation.wait("Finalized receipt agreement failed", check, deadline)


@dataclass
class ReadCounts:
    submitted: int = 0
    errors: int = 0


def read_blocks(
    url: str,
    window: Window,
    cancelled: Event,
    latencies: LatencyDistribution,
    latency_lock: Lock,
) -> ReadCounts:
    counts = ReadCounts()
    with Rpc(url) as rpc:
        while not cancelled.is_set() and (now := time.monotonic()) < window.end:
            if window.due_slot(now) is None:
                cancelled.wait(max(0, window.next_event() - now))
                continue
            try:
                block = rpc.call("eth_getBlockByNumber", ["latest", False], window.end)
                if not isinstance(block["hash"], str) or int(block["number"], 16) < 0:
                    raise ValueError
            except RequestNotSent:
                break
            except (KeyError, TypeError, ValueError, WorkloadError):
                counts.errors += 1
            else:
                completed_at = time.monotonic()
                if completed_at >= window.end:
                    counts.errors += 1
                else:
                    with latency_lock:
                        latencies.add(completed_at - now)
            counts.submitted += 1
    return counts


def compare_transfers(
    control: Mapping[str, Any], mixed: Mapping[str, Any]
) -> dict[str, Any]:
    comparison = {}
    for name in COMPARE_METRICS:
        baseline = control.get(name)
        concurrent = mixed.get(name)
        comparison[name] = {
            "control": baseline,
            "mixed": concurrent,
            "change": concurrent - baseline
            if baseline is not None and concurrent is not None
            else None,
        }
    return comparison


def run_mixed_rpc(
    simulation: Simulation, parameters: Mapping[str, Any], expect: Mapping[str, Any]
) -> dict[str, Any]:
    inputs = transfer_inputs(simulation)
    transfer_parameters = dict(parameters)
    rate = transfer_parameters.pop("read_rate_tps")
    workers = transfer_parameters.pop("read_workers")
    transfer_expect = dict(expect)
    max_errors = transfer_expect.pop("max_read_errors")
    min_ratio = transfer_expect.pop("min_read_success_ratio")

    control = run_transfer_scenario(*inputs, transfer_parameters, transfer_expect)
    agreement_errors: dict[str, str] = {}
    failures: list[str] = []

    def check_phase(name: str, report: dict[str, Any]) -> None:
        if not report["passed"]:
            failures.extend(f"{name}: {failure}" for failure in report["failures"])
        samples = report.get("receipt_samples", [])
        try:
            if not samples:
                raise SimulationError("No successful receipt sample")
            check_agreement(simulation, [FinalizedTransfer.from_receipt(samples[-1])])
        except SCENARIO_ERRORS as error:
            failures.append(f"{name}: receipt_agreement")
            agreement_errors[name] = str(error)

    check_phase("transfer_only_control", control)
    cancelled = Event()
    latencies = LatencyDistribution()
    latency_lock = Lock()
    read_futures: list[Future[ReadCounts]] = []
    windows: list[Window] = []
    duration = 0.0
    with ThreadPoolExecutor(max_workers=workers) as pool:

        def start_reads(start: float, end: float) -> None:
            nonlocal duration
            duration = end - start
            for index in range(workers):
                window = Window(start, duration, rate, index, workers)
                if window.counts.offered:
                    windows.append(window)
                    read_futures.append(
                        pool.submit(
                            read_blocks,
                            inputs[0],
                            window,
                            cancelled,
                            latencies,
                            latency_lock,
                        )
                    )

        try:
            mixed = run_transfer_scenario(
                *inputs, transfer_parameters, transfer_expect, on_start=start_reads
            )
        finally:
            cancelled.set()
        counts = [future.result() for future in read_futures]
    check_phase("mixed_transfers", mixed)

    scheduled = sum(window.counts.offered for window in windows)
    submitted = sum(count.submitted for count in counts)
    errors = sum(count.errors for count in counts)
    succeeded = submitted - errors
    success_ratio = succeeded / scheduled if scheduled else 0.0
    if not submitted:
        failures.append("no_read_requests")
    if errors > max_errors:
        failures.append("max_read_errors")
    if success_ratio < min_ratio:
        failures.append("min_read_success_ratio")
    control_measurement = (control.get("stages") or [{}])[0].get("measurement", {})
    mixed_measurement = (mixed.get("stages") or [{}])[0].get("measurement", {})
    return {
        "passed": not failures,
        "failures": failures,
        "agreement_errors": agreement_errors,
        "transfer_only_control": control,
        "mixed_transfers": mixed,
        "comparison": compare_transfers(control_measurement, mixed_measurement),
        "reads": {
            "method": "eth_getBlockByNumber",
            "measurement_seconds": duration,
            "offered_tps": rate,
            "scheduled": scheduled,
            "submitted": submitted,
            "skipped_schedule": scheduled - submitted,
            "succeeded": succeeded,
            "errors": errors,
            "success_ratio_of_scheduled": success_ratio,
            "achieved_tps": submitted / duration if duration else 0.0,
            "p95_seconds": latencies.percentile(0.95),
        },
    }


@dataclass
class RestartEvidence:
    measurement: tuple[float, float] = (0, 0)
    stop_requested: float = float("inf")
    offline_from: float = float("inf")
    offline_until: float = float("inf")
    during_tip: int = 0
    after_from: float = float("inf")
    after_tip: int = 0
    receipts: dict[str, tuple[FinalizedTransfer, float]] = field(default_factory=dict)
    lock: Lock = field(default_factory=Lock)

    def observe(self, receipt: Mapping[str, Any], observed_at: float) -> None:
        final = FinalizedTransfer.from_receipt(receipt)
        with self.lock:
            if not self.measurement[0] <= observed_at < self.measurement[1]:
                return
            if observed_at < self.stop_requested:
                window = "before"
            elif (
                self.offline_from <= observed_at < self.offline_until
                and final.block_number > self.during_tip
            ):
                window = "during"
            elif observed_at >= self.after_from and final.block_number > self.after_tip:
                window = "after"
            else:
                return
            self.receipts.setdefault(window, (final, observed_at))


def container_state(container: str, deadline: float) -> dict[str, Any]:
    result = execute(
        ["docker", "inspect", "--format", "{{json .State}}", container],
        timeout=remaining(deadline, 10),
    )
    state = json.loads(result.stdout)
    if not isinstance(state, dict):
        raise SimulationError("Container state is unavailable")
    return state


def finalized_tip(url: str, deadline: float) -> tuple[int, str]:
    block = call(
        url, "eth_getBlockByNumber", "latest", False, timeout=remaining(deadline, 2)
    )
    return int(block["number"], 16), block["hash"]


def check_catch_up(
    simulation: Simulation, node: str, tip: tuple[int, str], deadline: float
) -> int:
    height, block_hash = tip

    def check() -> int:
        url = simulation.endpoint(node, deadline)
        chain_id = int(call(url, "eth_chainId", timeout=remaining(deadline, 2)), 16)
        caught_height, _ = finalized_tip(url, deadline)
        block = call(
            url,
            "eth_getBlockByNumber",
            hex(height),
            False,
            timeout=remaining(deadline, 2),
        )
        if (
            chain_id != simulation.metadata["chain_id"]
            or caught_height < height
            or not block
            or block["hash"] != block_hash
        ):
            raise SimulationError(f"{node} has not confirmed block {height}")
        return caught_height

    return simulation.wait("Validator catch-up failed", check, deadline)


def restart_validator(
    simulation: Simulation,
    url: str,
    node: str,
    offline_seconds: float,
    evidence: RestartEvidence,
    cancelled: Event,
) -> dict[str, Any]:
    start, end = evidence.measurement
    stop_at = start + (end - start - offline_seconds) / 2
    details: dict[str, Any] = {"node": node}
    errors = []
    stop_attempted = False
    before = None
    ids = execute(
        [
            "docker",
            "ps",
            "-a",
            "-q",
            "--filter",
            f"label=com.docker.compose.project={simulation.project}",
            "--filter",
            f"label=com.docker.compose.service={node}",
        ],
        timeout=remaining(stop_at, 10),
    ).stdout.split()
    if len(ids) != 1:
        raise SimulationError(f"Expected one container for {node}")
    container = ids[0]
    details["container_id"] = container
    try:
        before = container_state(container, stop_at)
        if before["Status"] != "running":
            raise SimulationError(f"{node} was not running before the restart")
        if cancelled.wait(max(0, stop_at - time.monotonic())):
            raise SimulationError("Transfer workload ended before the restart")
        with evidence.lock:
            evidence.stop_requested = time.monotonic()
        details["stop_requested_offset_seconds"] = evidence.stop_requested - start
        stop_attempted = True
        stop_deadline = end - offline_seconds
        simulation.compose("stop", node, timeout=remaining(stop_deadline, 30))
        offline = container_state(container, stop_deadline)
        if offline["Status"] not in {"exited", "stopped"}:
            raise SimulationError(f"{node} did not stop")
        stopped_at = time.monotonic()
        offline_until = stopped_at + offline_seconds
        offline_height, _ = finalized_tip(url, offline_until)
        with evidence.lock:
            evidence.during_tip = offline_height
            evidence.offline_from = time.monotonic()
        interrupted = cancelled.wait(max(0, offline_until - time.monotonic()))
        with evidence.lock:
            evidence.offline_until = time.monotonic()
        final_state = container_state(container, end)
        if interrupted or any(
            final_state[key] != offline[key]
            for key in ("Status", "StartedAt", "FinishedAt")
        ):
            raise SimulationError(
                f"{node} did not stay stopped for the requested interval"
            )
        details["offline_seconds"] = evidence.offline_until - stopped_at
        details["offline_receipt_window"] = {
            "start_offset_seconds": evidence.offline_from - start,
            "end_offset_seconds": evidence.offline_until - start,
            "start_height": offline_height,
        }
    except SCENARIO_ERRORS as error:
        with evidence.lock:
            evidence.offline_until = time.monotonic()
            evidence.offline_from = float("inf")
            evidence.receipts.pop("during", None)
        errors.append(str(error))
    finally:
        if stop_attempted:
            with evidence.lock:
                evidence.offline_until = min(evidence.offline_until, time.monotonic())
            deadline = time.monotonic() + simulation.args.timeout
            try:
                simulation.compose("start", node, timeout=remaining(deadline, 30))
                running = container_state(container, deadline)
                if running["Status"] != "running" or (
                    before and running["StartedAt"] == before["StartedAt"]
                ):
                    raise SimulationError(
                        f"{node} did not restart the original container"
                    )
                tip = finalized_tip(url, deadline)
                with evidence.lock:
                    evidence.after_tip = tip[0]
                    evidence.after_from = time.monotonic()
                details["restart_offset_seconds"] = evidence.after_from - start
                details["catch_up_target"] = {"height": tip[0], "block_hash": tip[1]}
                details["caught_up_height"] = check_catch_up(
                    simulation, node, tip, deadline
                )
            except SCENARIO_ERRORS as error:
                errors.append(str(error))
    return details | {"errors": errors}


def run_restart_under_load(
    simulation: Simulation, parameters: Mapping[str, Any], expect: Mapping[str, Any]
) -> dict[str, Any]:
    inputs = transfer_inputs(simulation)
    transfer_parameters = dict(parameters)
    node = transfer_parameters.pop("node", "consensus-node-0")
    offline_seconds = transfer_parameters.pop("offline_seconds")
    if (
        simulation.metadata["profile"] != "integration"
        or node == RPC_NODE
        or node not in simulation.nodes
    ):
        raise SimulationError(
            "Restart under load requires a validator in the integration profile"
        )

    evidence = RestartEvidence()
    cancelled = Event()
    attempt: Future[dict[str, Any]] | None = None
    with ThreadPoolExecutor(max_workers=1) as pool:

        def start_restart(start: float, end: float) -> None:
            nonlocal attempt
            if end - start <= offline_seconds:
                raise SimulationError(
                    "Restart interval must fit inside the measurement window"
                )
            evidence.measurement = (start, end)
            attempt = pool.submit(
                restart_validator,
                simulation,
                inputs[0],
                node,
                offline_seconds,
                evidence,
                cancelled,
            )

        try:
            transfers = run_transfer_scenario(
                *inputs,
                transfer_parameters,
                expect,
                on_start=start_restart,
                on_receipt=evidence.observe,
            )
        finally:
            cancelled.set()
    try:
        if attempt is None:
            raise SimulationError("Transfer measurement did not start")
        restart = attempt.result()
    except SCENARIO_ERRORS as error:
        restart = {"node": node, "errors": [str(error)]}

    failures = [f"transfers: {failure}" for failure in transfers["failures"]]
    if restart["errors"]:
        failures.append("validator_restart")
    for window in RECEIPT_WINDOWS:
        if window not in evidence.receipts:
            failures.append(f"no_finalized_receipt_{window}_restart")
    agreement_error = None
    if evidence.receipts:
        try:
            check_agreement(
                simulation, [receipt for receipt, _ in evidence.receipts.values()]
            )
        except SCENARIO_ERRORS as error:
            failures.append("receipt_agreement")
            agreement_error = str(error)

    return {
        "passed": not failures,
        "failures": failures,
        "transfers": transfers,
        "restart": restart,
        "agreement_error": agreement_error,
        "receipts": {
            window: asdict(receipt)
            | {"measurement_offset_seconds": observed - evidence.measurement[0]}
            for window, (receipt, observed) in evidence.receipts.items()
        },
    }
