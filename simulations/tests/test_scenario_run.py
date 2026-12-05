"""Check scenario isolation, evidence collection, and cleanup on failures."""

import json
import shlex
import shutil
from collections.abc import Mapping
from contextlib import nullcontext
from pathlib import Path
from typing import Any
from unittest.mock import Mock

import pytest

from simulations.framework import scenario_run
from simulations.framework.catalog import Scenario
from simulations.framework.compose_project import Simulation, SimulationError


@pytest.mark.parametrize(
    "outcome", ["pass", "threshold", "startup", "collect", "interrupt"]
)
def test_scenario_cleanup_preserves_failure_state(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch, outcome: str
) -> None:
    steps = []

    class TestSimulation(Simulation):
        def up(self) -> dict[str, Any]:
            self.run_state.mkdir(parents=True)
            if outcome != "startup":
                self.manifest.touch()
            (self.state / "database").write_bytes(b"database bytes")
            if outcome == "startup":
                raise SimulationError("controlled startup failure")
            self.metadata.update(
                nodes=["consensus-node-0", "rpc-node-0"],
                images={},
                chain_id=7,
                genesis_sha256="genesis",
                launcher_revision="revision",
            )
            return {}

        def engine_info(self) -> dict[str, object]:
            return {"engine": "docker"}

        def collect(self, *, endpoints: Mapping[str, str] | None = None) -> None:
            steps.append("collect")
            (self.artifacts / "nodes.log").write_text("diagnostic")
            if outcome == "collect":
                raise SimulationError("controlled collection failure")

        def down(self) -> None:
            steps.append("reset" if self.args.reset else "down")
            pending = json.loads((self.artifacts / "scenario-report.json").read_text())
            assert pending["cleanup_status"] == "pending"
            assert pending["passed"] is False
            if outcome == "interrupt":
                raise KeyboardInterrupt
            if self.args.reset:
                shutil.rmtree(self.state)

    def behavior(
        instance: Simulation, scenario: Scenario, initial: dict[str, Any]
    ) -> dict[str, Any]:
        return {"passed": outcome != "threshold", "failures": ["threshold"]}

    monkeypatch.setattr(scenario_run, "Simulation", TestSimulation)
    monkeypatch.setattr(scenario_run, "_behavior", behavior)
    report: dict[str, Any] = {}
    with pytest.raises(KeyboardInterrupt) if outcome == "interrupt" else nullcontext():
        report = scenario_run.run_scenario(
            Scenario(
                id="demo/example",
                category="demo",
                purpose="Check lifecycle.",
                profile="demo",
                driver="demo",
                parameters={},
                expect={},
                digest="definition-digest",
            ),
            state_dir=tmp_path / "state",
            artifacts=tmp_path / "artifacts",
            timeout=30,
            validator_image="validator:test",
            tools_image="tools:test",
        )
    if outcome == "interrupt":
        (path,) = (tmp_path / "artifacts").glob("*/scenario-report.json")
        provisional = json.loads(path.read_text())
        assert provisional["cleanup_status"] == "pending"
        assert provisional["passed"] is False
        assert (Path(provisional["state_path"]) / "database").exists()
        return
    assert json.loads(Path(report["report_path"]).read_text()) == report
    assert (
        Path(report["report_path"]).with_name("nodes.log").read_text() == "diagnostic"
    )
    assert report["scenario_digest"] == "definition-digest"
    assert report["cleanup_status"] == "complete"
    assert report["passed"] == (outcome == "pass")
    assert report["state_retained"] == (outcome != "pass")
    assert steps == ["collect", "reset" if outcome == "pass" else "down"]
    assert report["run_id"] in report["resume_command"]
    resume = shlex.split(report["resume_command"])
    assert resume[resume.index("docker") + 1] == "compose"
    assert "compose.yaml" in resume[resume.index("-f") + 1]
    if report["state_retained"]:
        assert (
            Path(report["state_path"]) / "database"
        ).read_bytes() == b"database bytes"


def test_scenario_does_not_touch_preexisting_state(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    existing = tmp_path / "state" / "existing"
    existing.mkdir(parents=True)
    (existing / "database").write_bytes(b"previous run")

    class TestSimulation(Simulation):
        def __init__(self, args: Any) -> None:
            super().__init__(args)
            self.state = existing

        def up(self) -> dict[str, Any]:
            pytest.fail("must not start an existing run")

    monkeypatch.setattr(scenario_run, "Simulation", TestSimulation)
    with pytest.raises(SimulationError, match="Scenario state already exists"):
        scenario_run.run_scenario(
            Scenario(
                "demo/example", "demo", "Check reuse.", "demo", "demo", {}, {}, ""
            ),
            state_dir=tmp_path / "state",
            artifacts=tmp_path / "artifacts",
            timeout=30,
            validator_image="validator:test",
            tools_image="tools:test",
        )
    assert (existing / "database").read_bytes() == b"previous run"
    assert not (tmp_path / "artifacts").exists()


def test_soak_rss_limit_uses_peaks_even_after_samples_are_evicted() -> None:
    report = {
        "passed": True,
        "resource_samples": [
            {"node_processes": {"rpc-node-0": {"resident_memory_kib": 60}}}
        ],
        "peak_resident_memory_kib": {"rpc-node-0": 120},
    }
    scenario_run._check_resources(report, {"max_node_rss_kib": 100}, {}, {}, 1)
    assert report["passed"] is False
    assert report["failures"] == ["max_node_rss_kib"]


@pytest.mark.parametrize(
    "transactions,value", [(["other", "payment"], "0x1"), (["payment"], "0x2")]
)
def test_payment_demo_rejects_inconsistent_rpc_data(
    monkeypatch: pytest.MonkeyPatch, transactions: list[str], value: str
) -> None:
    simulation = Mock(spec=Simulation)
    simulation.args = Mock(timeout=10)
    receipt = {
        "transaction_hash": "payment",
        "block_hash": "block",
        "block_number": 7,
        "recipient": "recipient",
        "balance_before": 3,
        "balance_after": 4,
    }
    transaction = {
        "hash": "payment",
        "blockHash": "block",
        "transactionIndex": "0x0",
        "to": "recipient",
        "value": value,
    }
    block = {"hash": "block", "number": "0x7", "transactions": transactions}
    monkeypatch.setattr(scenario_run, "call", Mock(side_effect=[transaction, block]))
    with pytest.raises(SimulationError, match="Payment details disagree"):
        scenario_run._payment_inclusion(simulation, receipt)


@pytest.mark.parametrize("fault", ["none", "restarted", "inspect-timeout"])
def test_adaptive_caller_checks_node_instances_and_preserves_windows(
    tmp_path: Path,
    monkeypatch: pytest.MonkeyPatch,
    fault: str,
) -> None:
    from subprocess import TimeoutExpired

    from simulations.scenario_suite import test_scenario as assert_scenario
    from simulations.workloads import transfer_scenarios

    simulation = Mock(spec=Simulation)
    simulation.run_state = tmp_path
    simulation.args = Mock(timeout=30)
    simulation.nodes = ["rpc-node-0"]
    initial = {"rpc-node-0": {"id": "before", "running": True}}
    endpoints = {"rpc-node-0": "http://127.0.0.1:7777"}
    simulation.node_instances.return_value = (
        {"rpc-node-0": {"id": "after", "running": True}}
        if fault == "restarted"
        else initial
    )
    if fault == "inspect-timeout":
        simulation.node_instances.side_effect = TimeoutExpired(
            ["docker", "inspect"], 15
        )
    simulation.wait.side_effect = lambda detail, probe, deadline: probe()
    scenario = Scenario(
        "stress/adaptive-congestion",
        "stress",
        "Find congestion.",
        "integration",
        "signed-transfers",
        {"shape": "adaptive"},
        {},
        "",
    )

    def workload(*args: Any, on_receipt: Any) -> dict[str, Any]:
        assert args[0] == endpoints["rpc-node-0"]
        on_receipt(
            {"transactionHash": "payment", "blockHash": "hash", "blockNumber": "0x1"}, 0
        )
        return {
            "passed": True,
            "discovery_passed": True,
            "stop_reason": "ceiling_reached",
            "last_healthy_rate_tps": 2,
            "windows": [{"rate_tps": 2}],
            "report_path": str(tmp_path / "scenario-report.json"),
        }

    monkeypatch.setattr(transfer_scenarios, "run_transfer_scenario", workload)
    report = scenario_run._traffic(
        simulation, scenario, endpoints=endpoints, initial_nodes=initial
    )
    assert report["windows"] == [{"rate_tps": 2}]
    assert report["verified_receipt_samples"] == 1
    assert simulation.check_receipt.call_args.kwargs["endpoints"] == endpoints
    if fault == "none":
        assert_scenario(scenario, report)
    else:
        assert report["stop_reason"] == "execution_error"
        assert report["last_healthy_rate_tps"] is None
        assert not report["discovery_passed"]
        with pytest.raises(pytest.fail.Exception, match="stress/adaptive-congestion"):
            assert_scenario(scenario, report)


@pytest.mark.parametrize(
    "fault",
    [
        "none",
        "receipt_hash",
        "receipt_height",
        "block_height",
        "membership",
        "malformed",
    ],
)
def test_receipt_agreement_validates_identity_and_block_membership(
    tmp_path: Path,
    monkeypatch: pytest.MonkeyPatch,
    fault: str,
) -> None:
    import time
    from argparse import Namespace

    from simulations.framework import compose_project

    receipt = {
        "transactionHash": "payment",
        "blockNumber": "0x1",
        "blockHash": "canonical",
        "status": "0x1",
    }
    block: dict[str, Any] = {
        "number": "0x1",
        "hash": "canonical",
        "transactions": ["payment"],
    }
    if fault == "receipt_hash":
        receipt["transactionHash"] = "other"
    elif fault == "receipt_height":
        receipt["blockNumber"] = "0x2"
    elif fault == "block_height":
        block["number"] = "0x2"
    elif fault == "membership":
        block["transactions"] = []
    elif fault == "malformed":
        del receipt["status"]
    simulation = Simulation(
        Namespace(
            state_dir=tmp_path / "state",
            artifacts=tmp_path / "reports",
            run_id="receipt-check",
            profile="demo",
        )
    )
    simulation.metadata["nodes"] = ["rpc-node-0"]
    monkeypatch.setattr(compose_project, "call", Mock(side_effect=[receipt, block]))
    with (
        nullcontext()
        if fault == "none"
        else pytest.raises(SimulationError, match="has not confirmed")
    ):
        simulation.check_receipt(
            {
                "transaction_hash": "payment",
                "block_hash": "canonical",
                "block_number": 1,
            },
            time.monotonic() + 10,
            endpoints={"rpc-node-0": "http://127.0.0.1:7777"},
        )


def test_compose_timeout_stops_the_provider_process_group(
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    import signal
    from subprocess import Popen, TimeoutExpired

    from simulations.framework import compose_project

    command = ["docker", "compose", "up"]
    child = Mock(pid=42)
    child.communicate.side_effect = TimeoutExpired(command, 10)
    manager = Mock(spec=Popen)
    manager.__enter__ = Mock(return_value=child)
    manager.__exit__ = Mock(return_value=False)
    popen = Mock(return_value=manager)
    kill_group = Mock()
    monkeypatch.setattr(compose_project.subprocess, "Popen", popen)
    monkeypatch.setattr(compose_project.os, "killpg", kill_group)
    with pytest.raises(TimeoutExpired):
        compose_project.execute(command, timeout=10, stop_process_group=True)
    assert popen.call_args.kwargs["start_new_session"]
    kill_group.assert_called_once_with(42, signal.SIGKILL)
