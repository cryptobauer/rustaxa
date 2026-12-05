"""Check the RPC comparison and restart evidence with a simulated network."""

import argparse
import json
import subprocess
import time
from collections.abc import Callable, Mapping
from pathlib import Path
from threading import Event, Lock
from types import SimpleNamespace
from typing import Any, TypeVar

import pytest

from simulations.framework import scenario_handlers as handlers
from simulations.framework.compose_project import RPC_NODE, Simulation, SimulationError

NODE = "consensus-node-0"
CONTAINER = "validator-container"
RPC_URL = "http://rpc"
VALIDATOR_URL = "http://validator"
T = TypeVar("T")


def receipt(height: int) -> dict[str, str]:
    return {
        "transactionHash": f"transaction-{height}",
        "blockHash": f"block-{height}",
        "blockNumber": hex(height),
        "status": "0x1",
    }


def transfer_report(height: int) -> dict[str, Any]:
    return {
        "passed": True,
        "failures": [],
        "receipt_samples": [receipt(height)],
        "stages": [{"measurement": {"accepted": height, "finalized_tps": height / 2}}],
    }


class Network(Simulation):
    def __init__(self, state: Path) -> None:
        self.state = state
        self.run_state = state
        self.args = argparse.Namespace(timeout=2)
        self.project = "test-project"
        self.metadata = {
            "profile": "integration",
            "chain_id": 641,
            "nodes": [NODE, RPC_NODE],
        }
        self.height = 1
        self.offline_height = 0
        self.status_name = "running"
        self.started = "first-start"
        self.finished = ""
        self.restarted = False
        self.refuse_stop = False
        self.stale_validator = False
        self.diverge = False
        self.commands: list[tuple[str, ...]] = []
        self.agreed: list[dict[str, Any]] = []

    def endpoint(self, node: str, deadline: float | None = None) -> str:
        return RPC_URL if node == RPC_NODE else VALIDATOR_URL

    def compose(self, *args: str, **options: Any) -> subprocess.CompletedProcess[str]:
        self.commands.append(args)
        if args[0] == "ps":
            assert f"label=com.docker.compose.project={self.project}" in args
            assert f"label=com.docker.compose.service={NODE}" in args
            output = CONTAINER
        elif args[0] == "inspect":
            assert args[-1] == CONTAINER
            output = json.dumps(
                {
                    "Status": self.status_name,
                    "StartedAt": self.started,
                    "FinishedAt": self.finished,
                }
            )
        elif args == ("stop", NODE):
            if not self.refuse_stop:
                self.offline_height = self.height
                self.status_name = "exited"
                self.finished = "stopped-for-restart"
            output = ""
        elif args == ("start", NODE):
            self.status_name = "running"
            self.started = "second-start"
            self.restarted = True
            output = ""
        else:
            raise AssertionError(args)
        return subprocess.CompletedProcess(args, 0, output)

    def wait(self, detail: str, probe: Callable[[], T], deadline: float) -> T:
        try:
            return probe()
        except SimulationError as error:
            raise SimulationError(f"{detail}: {error}") from error

    def check_receipt(
        self,
        transaction: dict[str, Any],
        deadline: float,
        *,
        endpoints: Mapping[str, str] | None = None,
    ) -> None:
        if self.diverge and self.restarted:
            raise SimulationError("Returning validator returned a different hash")
        self.agreed.append(transaction)

    def rpc_call(
        self, url: str, method: str, *params: object, timeout: float = 2
    ) -> object:
        if method == "eth_chainId":
            return hex(self.metadata["chain_id"])
        assert method == "eth_getBlockByNumber"
        tag = params[0]
        assert isinstance(tag, str)
        height = self.height if tag == "latest" else int(tag, 16)
        if self.stale_validator and url == VALIDATOR_URL:
            height = 1
        return {"number": hex(height), "hash": f"block-{height}"}


@pytest.mark.parametrize("read_errors", [False, True])
def test_mixed_rpc_compares_windows_and_reports_read_errors(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch, read_errors: bool
) -> None:
    network = Network(tmp_path)
    runs: list[tuple[Path, Path]] = []

    def transfer(
        url: str,
        wallets: Path,
        journal: Path,
        parameters: Mapping[str, Any],
        expect: Mapping[str, Any],
        *,
        on_start: Callable[[float, float], None] | None = None,
    ) -> dict[str, Any]:
        assert url == RPC_URL
        assert parameters == {"rates_tps": [2]}
        assert expect == {"max_rejected": 0}
        runs.append((wallets, journal))
        if on_start:
            assert len(network.agreed) == 1
            start = time.monotonic() + 0.02
            end = start + 0.25
            on_start(start, end)
            time.sleep(max(0, end - time.monotonic()))
        return transfer_report(len(runs))

    def read(
        rpc: handlers.Rpc, method: str, params: list[object], deadline: float
    ) -> object:
        assert rpc.url == RPC_URL
        assert method == "eth_getBlockByNumber"
        assert params == ["latest", False]
        if read_errors:
            raise handlers.WorkloadError("No valid response")
        return {"number": "0x1", "hash": "block-1"}

    monkeypatch.setattr(handlers, "run_transfer_scenario", transfer)
    monkeypatch.setattr(handlers.Rpc, "call", read)
    result = handlers.run_mixed_rpc(
        network,
        {"rates_tps": [2], "read_rate_tps": 16, "read_workers": 2},
        {"max_rejected": 0, "max_read_errors": 0, "min_read_success_ratio": 0.99},
    )
    assert runs == [(tmp_path / "inputs/senders.json", tmp_path / "workload")] * 2
    assert len(network.agreed) == 2
    assert result["comparison"]["finalized_tps"] == {
        "control": 0.5,
        "mixed": 1.0,
        "change": 0.5,
    }
    assert result["reads"]["scheduled"] == result["reads"]["submitted"] == 4
    if read_errors:
        assert result["passed"] is False
        assert result["failures"] == ["max_read_errors", "min_read_success_ratio"]
        assert result["reads"]["errors"] == 4
        assert result["reads"]["p95_seconds"] is None
    else:
        assert result["passed"] is True
        assert result["reads"]["errors"] == 0
        assert result["reads"]["p95_seconds"] is not None


@pytest.mark.parametrize("completed_at", [1.75, 2.0, 2.25])
def test_mixed_rpc_requires_read_completion_before_deadline(
    monkeypatch: pytest.MonkeyPatch, completed_at: float
) -> None:
    cancelled = Event()
    latencies = handlers.LatencyDistribution()
    window = handlers.Window(1.0, 1.0, 1, 0, 1)
    readings = iter((1.0, completed_at))

    def read(
        rpc: handlers.Rpc, method: str, params: list[object], deadline: float
    ) -> object:
        assert deadline == 2.0
        cancelled.set()
        return {"number": "0x1", "hash": "block-1"}

    monkeypatch.setattr(handlers, "time", SimpleNamespace(monotonic=readings.__next__))
    monkeypatch.setattr(handlers.Rpc, "call", read)

    counts = handlers.read_blocks(RPC_URL, window, cancelled, latencies, Lock())

    assert counts.submitted == 1
    if completed_at < window.end:
        assert counts.errors == 0
        assert latencies.percentile(0.95) == 0.75
    else:
        assert counts.errors == 1
        assert latencies.percentile(0.95) is None


@pytest.mark.parametrize(
    ("mode", "failure"),
    [
        ("healthy", None),
        ("refuse_stop", "validator_restart"),
        ("old_receipts", "no_finalized_receipt_during_restart"),
        ("stale_validator", "validator_restart"),
        ("diverge", "receipt_agreement"),
    ],
)
def test_restart_proves_all_three_windows_and_validator_agreement(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch, mode: str, failure: str | None
) -> None:
    network = Network(tmp_path)
    network.refuse_stop = mode == "refuse_stop"
    network.stale_validator = mode == "stale_validator"
    network.diverge = mode == "diverge"

    def transfer(
        url: str,
        wallets: Path,
        journal: Path,
        parameters: Mapping[str, Any],
        expect: Mapping[str, Any],
        *,
        on_start: Callable[[float, float], None],
        on_receipt: Callable[[dict[str, str], float], None],
    ) -> dict[str, Any]:
        assert url == RPC_URL
        assert parameters == {"rates_tps": [2]}
        start = time.monotonic() + 0.01
        end = start + 0.45
        on_start(start, end)
        while (now := time.monotonic()) < end:
            network.height += 1
            height = (
                network.offline_height
                if mode == "old_receipts" and network.status_name == "exited"
                else network.height
            )
            on_receipt(receipt(height), now)
            time.sleep(0.005)
        return transfer_report(network.height)

    monkeypatch.setattr(handlers, "run_transfer_scenario", transfer)
    monkeypatch.setattr(
        handlers,
        "execute",
        lambda args, **options: network.compose(*args[1:], **options),
    )
    monkeypatch.setattr(handlers, "call", network.rpc_call)
    result = handlers.run_restart_under_load(
        network, {"rates_tps": [2], "offline_seconds": 0.12}, {}
    )
    assert network.restarted
    assert ("stop", NODE) in network.commands
    assert ("start", NODE) in network.commands
    if failure is None:
        assert result["passed"] is True
        assert list(result["receipts"]) == ["before", "during", "after"]
        assert result["restart"]["offline_seconds"] >= 0.12
        assert (
            result["restart"]["caught_up_height"]
            >= result["restart"]["catch_up_target"]["height"]
        )
        assert [item["block_hash"] for item in network.agreed] == [
            item["block_hash"] for item in result["receipts"].values()
        ]
    else:
        assert result["passed"] is False
        assert failure in result["failures"]
    if mode in {"refuse_stop", "old_receipts"}:
        assert "during" not in result["receipts"]
