"""Exercise readiness and dashboard activity with the shared sender lock."""

import json
import select
import subprocess
import sys
import time
from collections.abc import Iterator
from concurrent.futures import ThreadPoolExecutor
from contextlib import contextmanager
from pathlib import Path
from threading import Barrier, Event
from typing import Any

import pytest
from eth_account import Account
from web3 import Web3

from simulations.framework import compose_dashboard as dashboard
from simulations.framework import compose_ready as ready
from simulations.framework.compose_node import INIT_SUCCESS_FILE, READY_SUCCESS_FILE
from simulations.tests.test_sender_ownership import prepare
from simulations.tests.test_simulation import rpc_server
from simulations.workloads.simulation_workload import (
    TRANSFER_VALUE,
    WorkloadError,
    sender_ownership,
)

PRIOR_LAUNCH = b"a" * 32 + b"\n"
NEXT_LAUNCH = b"b" * 32 + b"\n"
FINAL_LAUNCH = b"c" * 32 + b"\n"
PRIOR_REPORT = b'{ "prior": true }\n'


class ReadyNetwork:
    def __init__(self, path: Path) -> None:
        self.wallets = prepare(path)
        self.state = self.wallets.parent.parent
        self.journal = self.state / "dashboard-workload"
        self.journal.mkdir()
        self.consumed = self.journal / ".activity-launch"
        self.consumed.write_bytes(PRIOR_LAUNCH)
        self.init = path / INIT_SUCCESS_FILE
        self.marker = path / READY_SUCCESS_FILE
        self.evidence = path / "evidence"
        self.evidence.mkdir()
        self.report = self.evidence / "readiness.json"
        self.report.write_bytes(PRIOR_REPORT)
        (self.state / "run.json").write_text(
            json.dumps(
                {"nodes": [ready.RPC_NODE], "chain_id": 641, "genesis_sha256": "test"}
            )
        )
        _, self.dashboard_sender = [
            entry["address"]
            for entry in json.loads(self.wallets.read_text())["senders"]
        ]
        self.payments: list[tuple[str, bytes | None, bytes]] = []
        self.transactions: set[str] = set()
        self.stop = Event()

    def reply(self, call: dict[str, Any]) -> dict[str, Any]:
        method = call["method"]
        params = call["params"]
        result: object
        if method == "eth_chainId":
            result = hex(641)
        elif method in ("eth_blockNumber", "eth_gasPrice"):
            result = "0x1"
        elif method == "eth_getTransactionCount":
            result = "0x0"
        elif method == "eth_getBalance":
            result = hex(TRANSFER_VALUE if params[1] == "0x1" else 0)
        elif method == "eth_sendRawTransaction":
            raw = bytes.fromhex(params[0].removeprefix("0x"))
            sender = Account.recover_transaction(raw)
            tx_hash = Web3.to_hex(Web3.keccak(raw))
            self.transactions.add(tx_hash)
            marker = self.marker.read_bytes() if self.marker.exists() else None
            self.payments.append((sender, marker, self.consumed.read_bytes()))
            if sender == self.dashboard_sender:
                self.stop.set()
            result = tx_hash
        elif method == "eth_getTransactionReceipt":
            result = (
                {
                    "status": "0x1",
                    "transactionHash": params[0],
                    "blockNumber": "0x1",
                    "blockHash": "block-1",
                }
                if params[0] in self.transactions
                else None
            )
        else:
            assert method == "eth_getBlockByNumber"
            result = {"hash": "block-1"}
        return {"jsonrpc": "2.0", "id": call["id"], "result": result}


@pytest.fixture
def network(tmp_path: Path, monkeypatch: pytest.MonkeyPatch) -> Iterator[ReadyNetwork]:
    network = ReadyNetwork(tmp_path)
    monkeypatch.setattr(dashboard, "STORAGE", tmp_path)
    monkeypatch.setattr(dashboard, "WALLETS", network.wallets)
    monkeypatch.setattr(dashboard, "JOURNAL", network.journal)
    monkeypatch.setattr(ready, "POLL_SECONDS", 0.01)
    monkeypatch.setenv("RUSTAXA_TIMEOUT", "5")
    with rpc_server(network.reply) as url:
        monkeypatch.setattr(dashboard, "DASHBOARD_RPC", url)
        monkeypatch.setattr(ready, "rpc_urls", lambda names: dict.fromkeys(names, url))
        yield network


@pytest.mark.parametrize("marker_change", ["prior", "generation", "consumed"])
def test_activity_releases_senders_while_waiting_for_readiness(
    network: ReadyNetwork, monkeypatch: pytest.MonkeyPatch, marker_change: str
) -> None:
    waiting = Barrier(2, timeout=6)
    before_lock = Barrier(2, timeout=6)
    changed = Event()
    published = Event()
    original_wait = network.stop.wait

    def wait_for_publish(timeout: float | None = None) -> bool:
        if not published.is_set():
            waiting.wait()
            assert published.wait(6)
        return original_wait(min(timeout or 0, 0.01))

    monkeypatch.setattr(network.stop, "wait", wait_for_publish)
    if marker_change != "prior":
        network.init.write_bytes(NEXT_LAUNCH)
        network.marker.write_bytes(NEXT_LAUNCH)

        @contextmanager
        def change_between_check_and_lock(wallets: Path) -> Iterator[None]:
            if not changed.is_set():
                before_lock.wait()
                assert changed.wait(6)
            with sender_ownership(wallets):
                yield

        monkeypatch.setattr(
            dashboard, "sender_ownership", change_between_check_and_lock
        )

    with ThreadPoolExecutor(max_workers=1) as executor:
        activity = executor.submit(
            dashboard.run_activity, 1, 8080, 15, network.stop, time.time_ns()
        )
        try:
            if marker_change != "prior":
                before_lock.wait()
                with sender_ownership(network.wallets):
                    if marker_change == "generation":
                        network.init.write_bytes(FINAL_LAUNCH)
                        network.marker.unlink()
                    else:
                        network.consumed.write_bytes(NEXT_LAUNCH)
                changed.set()
            waiting.wait()
            assert network.payments == []
            if marker_change != "generation":
                network.init.write_bytes(FINAL_LAUNCH)
            assert ready.main(network.state, network.evidence) == 0
            assert network.marker.read_bytes() == FINAL_LAUNCH
            consumed = NEXT_LAUNCH if marker_change == "consumed" else PRIOR_LAUNCH
            assert network.consumed.read_bytes() == consumed
            published.set()
            activity.result(6)
        finally:
            network.stop.set()
            changed.set()
            published.set()

    assert len(network.payments) == 2
    assert network.payments[0][0] != network.dashboard_sender
    assert network.payments[1] == (network.dashboard_sender, FINAL_LAUNCH, FINAL_LAUNCH)


def test_interrupted_before_consumption_requires_current_invocation(
    network: ReadyNetwork, monkeypatch: pytest.MonkeyPatch
) -> None:
    # Prior readiness succeeded, but activity was interrupted before consuming it.
    network.init.write_bytes(NEXT_LAUNCH)
    network.marker.write_bytes(NEXT_LAUNCH)
    monkeypatch.setenv("RUSTAXA_DASHBOARD_LAUNCH", FINAL_LAUNCH.decode().strip())
    waiting = Event()
    initialized = Event()
    original_wait = network.stop.wait

    def wait_for_init(timeout: float | None = None) -> bool:
        waiting.set()
        assert initialized.wait(5)
        return original_wait(0)

    monkeypatch.setattr(network.stop, "wait", wait_for_init)
    with ThreadPoolExecutor(max_workers=1) as executor:
        activity = executor.submit(
            dashboard.run_activity, 1, 8080, 10, network.stop, time.time_ns()
        )
        try:
            assert waiting.wait(5)
            assert network.payments == []
            with sender_ownership(network.wallets):
                network.init.write_bytes(FINAL_LAUNCH)
                network.marker.unlink()
            assert ready.main(network.state, network.evidence) == 0
            initialized.set()
            activity.result(5)
        finally:
            initialized.set()
            network.stop.set()

    assert network.payments[0][0] != network.dashboard_sender
    assert network.payments[1:] == [
        (network.dashboard_sender, FINAL_LAUNCH, FINAL_LAUNCH)
    ]


def test_readiness_contender_leaves_saved_success_untouched(
    network: ReadyNetwork,
) -> None:
    hold = """
import sys
from simulations.workloads.simulation_workload import sender_ownership
with sender_ownership(sys.argv[1]):
    print('locked', flush=True)
    sys.stdin.readline()
"""
    with subprocess.Popen(
        [sys.executable, "-c", hold, str(network.wallets)],
        stdin=subprocess.PIPE,
        stdout=subprocess.PIPE,
        text=True,
    ) as owner:
        try:
            assert owner.stdout is not None
            assert select.select([owner.stdout], [], [], 6)[0]
            assert owner.stdout.readline() == "locked\n"
            assert ready.main(network.state, network.evidence) == 1
            assert network.payments == []
            assert network.report.read_bytes() == PRIOR_REPORT
            assert network.marker.read_bytes() == PRIOR_LAUNCH
        finally:
            owner.communicate("release\n", timeout=6)
    assert owner.returncode == 0

    network.init.write_bytes(FINAL_LAUNCH)
    assert ready.main(network.state, network.evidence) == 0
    assert len(network.payments) == 1
    assert network.report.read_bytes() != PRIOR_REPORT
    assert network.marker.read_bytes() == FINAL_LAUNCH


def test_activity_waits_for_sender_release_after_readiness_publishes(
    network: ReadyNetwork, monkeypatch: pytest.MonkeyPatch
) -> None:
    published = Event()
    retrying = Event()
    released = Event()
    waits = 0
    network.init.write_bytes(FINAL_LAUNCH)
    publish_success = ready.publish_success

    def publish(
        storage: Path,
        report_path: Path,
        report: dict[str, Any],
        observed_launch: bytes,
        deadline: float,
    ) -> None:
        publish_success(storage, report_path, report, observed_launch, deadline)
        with (
            pytest.raises(WorkloadError, match="owns this project's funded senders"),
            sender_ownership(network.wallets),
        ):
            pytest.fail("Readiness released ownership before publishing success")
        published.set()
        assert retrying.wait(6)

    def wait_for_release(timeout: float | None = None) -> bool:
        nonlocal waits
        waits += 1
        if waits == 2:
            retrying.set()
            assert released.wait(6)
        return network.stop.is_set()

    monkeypatch.setattr(ready, "publish_success", publish)
    monkeypatch.setattr(network.stop, "wait", wait_for_release)

    with ThreadPoolExecutor(max_workers=2) as executor:
        readiness = executor.submit(ready.main, network.state, network.evidence)
        try:
            assert published.wait(6)
            activity = executor.submit(
                dashboard.run_activity, 1, 8080, 15, network.stop, time.time_ns()
            )
            assert readiness.result(6) == 0
            released.set()
            activity.result(6)
        finally:
            network.stop.set()
            retrying.set()
            released.set()

    assert len(network.payments) == 2
    assert network.payments[1] == (network.dashboard_sender, FINAL_LAUNCH, FINAL_LAUNCH)


def test_activity_reports_contention_from_another_workload(
    network: ReadyNetwork, monkeypatch: pytest.MonkeyPatch
) -> None:
    network.init.write_bytes(FINAL_LAUNCH)
    network.marker.write_bytes(FINAL_LAUNCH)

    def unexpected_wait(timeout: float | None = None) -> bool:
        pytest.fail(
            "Activity waited for a sender owner without an active readiness job"
        )

    monkeypatch.setattr(network.stop, "wait", unexpected_wait)
    with (
        sender_ownership(network.wallets),
        pytest.raises(WorkloadError, match="owns this project's funded senders"),
    ):
        dashboard.run_activity(1, 8080, 15, network.stop, time.time_ns())
    assert network.payments == []
    assert network.consumed.read_bytes() == PRIOR_LAUNCH


@pytest.mark.parametrize("stale_init", [False, True])
def test_readiness_reports_initialization_timeout(
    stale_init: bool,
    network: ReadyNetwork,
    monkeypatch: pytest.MonkeyPatch,
    capsys: pytest.CaptureFixture[str],
) -> None:
    if stale_init:
        monkeypatch.setenv("RUSTAXA_DASHBOARD_LAUNCH", FINAL_LAUNCH.decode().strip())
    else:
        network.init.unlink()
    monkeypatch.setenv("RUSTAXA_TIMEOUT", "0")
    assert ready.main(network.state, network.evidence) == 1
    assert "Timed out waiting for project initialization" in capsys.readouterr().err
    assert network.report.read_bytes() == PRIOR_REPORT
    assert network.marker.read_bytes() == PRIOR_LAUNCH
    assert network.payments == []


def test_readiness_cleans_failed_publication_with_sender_ownership(
    network: ReadyNetwork, monkeypatch: pytest.MonkeyPatch
) -> None:
    publish_success = ready.publish_success
    unlink = Path.unlink
    published = False

    def fail_after_publish(
        storage: Path,
        report_path: Path,
        report: dict[str, Any],
        observed_launch: bytes,
        deadline: float,
    ) -> None:
        nonlocal published
        publish_success(storage, report_path, report, observed_launch, deadline)
        published = True
        raise ready.SimulationError("Publication failed")

    def check_cleanup(path: Path, missing_ok: bool = False) -> None:
        if published and path in (network.marker, network.report):
            with (
                pytest.raises(
                    WorkloadError, match="owns this project's funded senders"
                ),
                sender_ownership(network.wallets),
            ):
                pytest.fail("Readiness released ownership before failure cleanup")
        unlink(path, missing_ok)

    monkeypatch.setattr(ready, "publish_success", fail_after_publish)
    monkeypatch.setattr(Path, "unlink", check_cleanup)
    assert ready.main(network.state, network.evidence) == 1
    assert not network.marker.exists()
    assert not network.report.exists()
    assert (
        network.evidence / "readiness-error.txt"
    ).read_text() == "Publication failed\n"
