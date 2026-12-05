"""Allocate isolated scenario runs and preserve their evidence."""

from __future__ import annotations

import argparse
import json
import os
import shlex
import time
from collections import deque
from concurrent.futures import ThreadPoolExecutor
from pathlib import Path
from threading import Event, Lock
from typing import TYPE_CHECKING, Any
from uuid import uuid4

from simulations.framework.compose_project import (
    RPC_NODE,
    Simulation,
    SimulationError,
    call,
    remaining,
    write_json,
)
from simulations.framework.net_inputs import node_names

if TYPE_CHECKING:
    from simulations.framework.catalog import Scenario


def _resume(simulation: Simulation) -> str:
    command = [
        "env",
        *(f"{key}={value}" for key, value in simulation.compose_settings().items()),
        "docker",
        "compose",
        *simulation.compose_options,
    ]

    def check_job(name: str) -> str:
        find = shlex.join(
            [
                "docker",
                "ps",
                "-a",
                "-q",
                "--filter",
                f"label=com.docker.compose.project={simulation.project}",
                "--filter",
                f"label=com.docker.compose.service={name}",
            ]
        )
        return f'test "$(docker wait "$({find})")" = 0'

    nodes = node_names(5 if simulation.args.profile == "integration" else 1, 1)
    return " &&\n".join(
        [
            shlex.join([*command, "up", "-d", "--no-build", "init"]),
            check_job("init"),
            shlex.join(
                [*command, "up", "-d", "--no-deps", "--no-build", *nodes, "ready"]
            ),
            check_job("ready"),
        ]
    )


def _verify_receipt(
    simulation: Simulation, transaction: dict[str, Any], deadline: float
) -> None:
    simulation.wait(
        "Finalized receipt agreement failed",
        lambda: simulation.check_receipt(transaction, deadline),
        deadline,
    )


def _payment_inclusion(
    simulation: Simulation, original: dict[str, Any]
) -> dict[str, Any]:
    deadline = time.monotonic() + simulation.args.timeout
    url = simulation.endpoint(RPC_NODE, deadline)
    tx_hash = original["transaction_hash"]
    transfer = call(
        url, "eth_getTransactionByHash", tx_hash, timeout=remaining(deadline, 2)
    )
    block = call(
        url,
        "eth_getBlockByHash",
        original["block_hash"],
        False,
        timeout=remaining(deadline, 2),
    )
    if not transfer or not block:
        raise SimulationError("Finalized payment or block is missing")
    index = int(transfer["transactionIndex"], 16)
    transactions = block["transactions"]
    value = int(transfer["value"], 16)
    if (
        transfer["hash"] != tx_hash
        or transfer["blockHash"] != original["block_hash"]
        or block["hash"] != original["block_hash"]
        or int(block["number"], 16) != original["block_number"]
        or not 0 <= index < len(transactions)
        or transactions[index] != tx_hash
        or transfer["to"].lower() != original["recipient"].lower()
        or value != original["balance_after"] - original["balance_before"]
    ):
        raise SimulationError(
            "Payment details disagree with the block or recipient balance"
        )
    return {
        "passed": True,
        "payment": original,
        "transaction_index": index,
        "value_wei": value,
    }


def _behavior(
    simulation: Simulation, scenario: Scenario, initial: dict[str, Any]
) -> dict[str, Any]:
    original = initial["readiness_transfer"]
    if scenario.driver == "payment-inclusion":
        return _payment_inclusion(simulation, original)

    if scenario.driver == "demo":
        simulation.compose("stop", timeout=simulation.args.timeout)
        resumed = simulation.up()
        if resumed["genesis_sha256"] != initial["genesis_sha256"]:
            raise SimulationError("Genesis changed during resume")
        _verify_receipt(
            simulation, original, time.monotonic() + simulation.args.timeout
        )
        return {"passed": True, "original_receipt": original, "resumed": resumed}

    submission_node = RPC_NODE
    if scenario.driver == "rpc-restart":
        node = RPC_NODE
        submission_node = "consensus-node-0"
    else:
        node = scenario.parameters.get("node", "consensus-node-0")
        if node == RPC_NODE or node not in simulation.nodes:
            raise SimulationError(f"Select a validator in the run, got {node}")
    simulation.compose("stop", node, timeout=simulation.args.timeout)
    time.sleep(scenario.parameters.get("offline_seconds", 0))
    budget = simulation.args.timeout
    result = simulation.workload(
        ["demo"], max(0.1, budget - 1), outer_timeout=budget, rpc_node=submission_node
    )
    if result.returncode or not result.stdout:
        raise SimulationError(
            f"Transfer via {submission_node} failed while {node} was offline"
        )
    offline_receipt = json.loads(result.stdout)
    simulation.compose("start", node, timeout=simulation.args.timeout)
    resumed = simulation.ready()
    deadline = time.monotonic() + simulation.args.timeout
    _verify_receipt(simulation, original, deadline)
    _verify_receipt(simulation, offline_receipt, deadline)
    return {
        "passed": True,
        ("rpc_node" if node == RPC_NODE else "validator"): node,
        "submission_node": submission_node,
        "original_receipt": original,
        "offline_receipt": offline_receipt,
        "resumed": resumed,
    }


def _traffic(simulation: Simulation, scenario: Scenario) -> dict[str, Any]:
    if scenario.driver in {"mixed-rpc", "restart-under-load"}:
        from simulations.framework.scenario_handlers import (
            run_mixed_rpc,
            run_restart_under_load,
        )

        run = (
            run_mixed_rpc if scenario.driver == "mixed-rpc" else run_restart_under_load
        )
        return run(simulation, scenario.parameters, scenario.expect)

    from simulations.workloads.transfer_scenarios import run_transfer_scenario

    samples: dict[str, dict[str, Any]] = {}
    lock = Lock()

    def remember(receipt: dict[str, Any], observed_at: float) -> None:
        with lock:
            block = receipt["blockHash"]
            if block in samples:
                return
            if len(samples) >= 8:
                del samples[tuple(samples)[1]]
            samples[block] = {
                "transaction_hash": receipt["transactionHash"],
                "block_hash": block,
                "block_number": int(receipt["blockNumber"], 16),
            }

    journal = simulation.run_state / "workload"
    journal.mkdir(mode=0o700, exist_ok=True)
    report = run_transfer_scenario(
        simulation.endpoint(RPC_NODE),
        simulation.run_state / "inputs/senders.json",
        journal,
        scenario.parameters,
        scenario.expect,
        on_receipt=remember,
    )
    report["receipt_agreement"] = list(samples.values())
    deadline = time.monotonic() + simulation.args.timeout
    if report["passed"] and not samples:
        report["failures"] = [*report.get("failures", []), "no_successful_receipts"]
        report["passed"] = False
    try:
        for sample in samples.values():
            _verify_receipt(simulation, sample, deadline)
    except SimulationError as error:
        report["failures"] = [*report.get("failures", []), str(error)]
        report["passed"] = False
    return report


def _sample(simulation: Simulation) -> dict[str, object]:
    try:
        return simulation.resource_sample()
    except Exception as error:
        return {"error": str(error), "sampled_at_unix": time.time()}


def _measure(simulation: Simulation, scenario: Scenario) -> dict[str, Any]:
    samples: deque[dict[str, object]] = deque(maxlen=118)
    peaks: dict[str, int] = {}
    stopped = Event()

    def sample() -> dict[str, object]:
        current = _sample(simulation)
        processes = current.get("node_processes")
        if isinstance(processes, dict):
            for node, stats in processes.items():
                rss = stats.get("resident_memory_kib")
                if isinstance(rss, int):
                    peaks[node] = max(peaks.get(node, 0), rss)
        return current

    first = sample()

    def capture() -> None:
        while not stopped.wait(5):
            samples.append(sample())

    with ThreadPoolExecutor(max_workers=1) as pool:
        future = pool.submit(capture)
        try:
            report = _traffic(simulation, scenario)
        except Exception as error:
            report = {"passed": False, "failure": str(error)}
        finally:
            stopped.set()
        future.result()

    last = sample()
    report["resource_samples"] = [first, *samples, last]
    report["peak_resident_memory_kib"] = peaks
    _check_resources(report, scenario.expect, first, last, len(simulation.nodes))
    return report


def _check_resources(
    report: dict[str, Any],
    expect: dict[str, Any],
    first: dict[str, object],
    last: dict[str, object],
    node_count: int,
) -> None:
    failures = report.setdefault("failures", [])
    if "max_disk_growth_kib" in expect:
        start = first.get("node_disk_kib")
        end = last.get("node_disk_kib")
        if (
            not isinstance(start, dict)
            or not isinstance(end, dict)
            or set(start) != set(end)
            or not start
        ):
            failures.append("disk_growth_measurement_unavailable")
        else:
            growth = {key: end[key] - start[key] for key in start}
            report["node_disk_growth_kib"] = growth
            if max(growth.values()) > expect["max_disk_growth_kib"]:
                failures.append("max_disk_growth_kib")
    if "max_node_rss_kib" in expect:
        peaks = report["peak_resident_memory_kib"]
        if len(peaks) < node_count:
            failures.append("rss_measurement_unavailable")
        elif max(peaks.values()) > expect["max_node_rss_kib"]:
            failures.append("max_node_rss_kib")
    report["passed"] = report["passed"] and not failures


def run_scenario(
    scenario: Scenario,
    *,
    state_dir: Path,
    artifacts: Path,
    timeout: int,
    validator_image: str,
    tools_image: str,
) -> dict[str, Any]:
    run_id = f"sc-{scenario.id.split('/')[-1][:22]}-{uuid4().hex[:10]}"
    simulation = Simulation(
        argparse.Namespace(
            state_dir=state_dir,
            artifacts=artifacts,
            run_id=run_id,
            timeout=timeout,
            profile=scenario.profile,
            senders=scenario.parameters.get("senders", 8),
            validator_image=validator_image,
            tools_image=tools_image,
            reset=False,
        )
    )
    report_path = simulation.artifacts / "scenario-report.json"
    report: dict[str, Any] = {
        "scenario_id": scenario.id,
        "scenario_digest": scenario.digest,
        "purpose": scenario.purpose,
        "driver": scenario.driver,
        "profile": scenario.profile,
        "parameters": scenario.parameters,
        "expect": scenario.expect,
        "overrides": scenario.overrides,
        "run_id": run_id,
        "state_path": str(simulation.state),
        "report_path": str(report_path),
        "resume_command": _resume(simulation),
        "passed": False,
    }
    with simulation.lock():
        if os.path.lexists(simulation.state):
            raise SimulationError(
                f"Scenario state already exists at {simulation.state}"
            )
        simulation.artifacts.mkdir(parents=True, exist_ok=False)
        started = time.monotonic()
        try:
            initial = simulation.up()
            report["environment"] = {
                **simulation.engine_info(),
                "images": simulation.metadata["images"],
                "launcher_revision": simulation.metadata["launcher_revision"],
                "cpu_count": os.cpu_count(),
                "host_memory_bytes": os.sysconf("SC_PHYS_PAGES")
                * os.sysconf("SC_PAGE_SIZE"),
                "chain_id": simulation.metadata["chain_id"],
                "genesis_sha256": simulation.metadata["genesis_sha256"],
            }
            expected_nodes = 2 if scenario.profile == "demo" else 6
            if len(simulation.nodes) != expected_nodes:
                raise SimulationError(f"Profile requires {expected_nodes} nodes")
            if scenario.driver in {
                "demo",
                "payment-inclusion",
                "rpc-restart",
                "validator-restart",
            }:
                report.update(_behavior(simulation, scenario, initial))
            else:
                report.update(_measure(simulation, scenario))
        except Exception as error:
            report["failure"] = str(error)
            report["passed"] = False
        finally:
            report["elapsed_seconds"] = time.monotonic() - started
            if simulation.state.exists():
                try:
                    simulation.collect()
                except Exception as error:
                    report["collection_failure"] = str(error)
                    report["passed"] = False
                report["scenario_passed"] = report["passed"]
                # An interrupted teardown must not leave a completed verdict.
                pending = report | {
                    "passed": False,
                    "cleanup_status": "pending",
                    "state_retained": simulation.state.exists(),
                }
                try:
                    write_json(report_path, pending)
                except OSError as error:
                    report["collection_failure"] = str(error)
                    report["passed"] = False
                simulation.args.reset = report["passed"]
                try:
                    simulation.down()
                    report["cleanup_status"] = "complete"
                except Exception as error:
                    report["teardown_failure"] = str(error)
                    report["cleanup_status"] = "failed"
                    report["passed"] = False
            report["state_retained"] = simulation.state.exists()
            write_json(report_path, report)
    return report
