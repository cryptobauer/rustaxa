"""Focused regression tests for the simulation commands."""

import json
import socket
import subprocess
import sys
import tempfile
import unittest
from argparse import Namespace
from collections.abc import Callable, Iterator
from contextlib import contextmanager
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path
from threading import Thread
from typing import Any, cast
from unittest.mock import MagicMock, Mock, patch

import pytest
from eth_account import Account
from eth_account._utils.legacy_transactions import Transaction
from web3 import Web3

from simulations.framework import compose_project
from simulations.framework import compose_ready as ready
from simulations.workloads import simulation_workload as workload

HERE = Path(__file__).resolve().parents[1]


@pytest.mark.parametrize("collision", ["equal", "nested", "symlink"])
def test_state_and_evidence_cannot_overlap(tmp_path: Path, collision: str) -> None:
    state = tmp_path / "state"
    options = Namespace(run_id="test", state_dir=state, profile="demo")
    project = compose_project.Simulation(
        Namespace(**vars(options), artifacts=tmp_path / "reports")
    )
    if collision == "equal":
        artifacts = state
    elif collision == "nested":
        artifacts = project.state / "nested"
    else:
        artifacts = tmp_path / "alias"
        artifacts.symlink_to(state)
    with pytest.raises(
        compose_project.SimulationError, match="overlaps artifact path"
    ) as error:
        compose_project.Simulation(Namespace(**vars(options), artifacts=artifacts))
    assert str(project.state) in str(error.value)
    assert not state.exists()


@pytest.mark.parametrize(
    "evidence_name",
    [
        "nodes.log",
        "topology.json",
        "topology.yaml",
        "scenario-report.json",
        "stress-1700000000000000000.json",
        "receipt-0x" + "a" * 64 + ".json",
    ],
)
def test_reset_checks_for_legacy_evidence(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch, evidence_name: str
) -> None:
    simulation = compose_project.Simulation(
        Namespace(
            run_id="test",
            state_dir=tmp_path / "state",
            artifacts=tmp_path / "evidence",
            profile="demo",
            reset=True,
        )
    )
    data = simulation.run_state / "consensus-node-0/data"
    data.mkdir(parents=True)
    database = data / "ordinary.log"
    database.write_bytes(b"database log")
    legacy_report = simulation.state / "legacy-reports" / evidence_name
    legacy_report.parent.mkdir()
    legacy_report.write_bytes(b"legacy evidence")
    compose = Mock()
    monkeypatch.setattr(simulation, "compose", compose)
    engine = Mock(return_value=subprocess.CompletedProcess([], 0, ""))
    monkeypatch.setattr(compose_project, "execute", engine)
    with pytest.raises(
        compose_project.SimulationError, match="Move the evidence"
    ) as error:
        simulation.down()
    assert str(legacy_report) in str(error.value)
    compose.assert_not_called()
    engine.assert_not_called()
    assert database.read_bytes() == b"database log"
    assert legacy_report.read_bytes() == b"legacy evidence"

    simulation.artifacts.mkdir(parents=True)
    recovered = simulation.artifacts / evidence_name
    legacy_report.rename(recovered)
    simulation.down()
    compose.assert_called_once()
    assert not simulation.state.exists()
    assert recovered.read_bytes() == b"legacy evidence"


@pytest.mark.parametrize(
    "result", ["wrong_chain", "deadline", "healthy", "revalidated", "init_failed"]
)
def test_final_readiness_snapshot(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch, result: str
) -> None:
    evidence = tmp_path / "evidence"
    state = tmp_path / "state"
    (state / "inputs").mkdir(parents=True)
    evidence.mkdir()
    (tmp_path / ".init-success").write_text("a" * 32 + "\n")
    names = ["consensus-node-0", compose_project.RPC_NODE]
    (state / "run.json").write_text(
        json.dumps(
            {
                "nodes": names,
                "chain_id": 641,
                "genesis_sha256": "example",
            }
        )
    )
    receipt_checks = 0
    now = 100.0
    transfer = {"transaction_hash": "0x" + "a" * 64}

    def call(url: str, method: str, *, timeout: float) -> str:
        nonlocal now
        if method == "eth_chainId":
            return "0x1" if receipt_checks and result == "wrong_chain" else hex(641)
        assert method == "eth_blockNumber"
        if receipt_checks and result == "deadline" and compose_project.RPC_NODE in url:
            now += timeout
        return hex(1 + receipt_checks)

    def verify(*_: object) -> None:
        nonlocal receipt_checks, now
        receipt_checks += 1
        now = 101.5
        if result == "revalidated" and receipt_checks == 1:
            (tmp_path / ".init-success").write_text("b" * 32 + "\n")
        if result == "init_failed":
            (tmp_path / ".init-success").unlink()

    rpc = MagicMock()
    rpc.__enter__.return_value.call.return_value = "0x1"
    monkeypatch.setattr(ready, "call", call)
    monkeypatch.setattr(ready, "verify_receipt", verify)
    monkeypatch.setattr(ready.time, "monotonic", lambda: now)
    monkeypatch.setattr(ready, "Rpc", lambda _: rpc)
    monkeypatch.setattr(ready, "open_wallets", lambda *_: (641, [object()]))
    monkeypatch.setattr(ready, "payment", lambda *_: transfer)
    monkeypatch.setenv("RUSTAXA_TIMEOUT", "2")
    if result in {"healthy", "revalidated"}:
        assert ready.main(state, evidence) == 0
        report = json.loads((evidence / "readiness.json").read_text())
        expected_height = 3 if result == "revalidated" else 2
        assert report["health"] == {
            name: {"healthy": True, "height": expected_height} for name in names
        }
        marker = "b" if result == "revalidated" else "a"
        assert (tmp_path / ".ready-success").read_text() == marker * 32 + "\n"
    else:
        diagnostic = {
            "wrong_chain": "wrong chain",
            "deadline": "Deadline reached",
            "init_failed": "initialization did not succeed",
        }[result]
        assert ready.main(state, evidence) == 1
        assert diagnostic in (evidence / "readiness-error.txt").read_text()
        assert not (evidence / "readiness.json").exists()
        assert not (tmp_path / ".ready-success").exists()


@pytest.mark.parametrize("field", ["transactionHash", "blockNumber"])
def test_receipt_must_confirm_the_readiness_transaction(
    monkeypatch: pytest.MonkeyPatch,
    field: str,
) -> None:
    receipt = {
        "status": "0x1",
        "transactionHash": "hash",
        "blockHash": "block",
        "blockNumber": "0x1",
    }
    receipt[field] = "different" if field == "transactionHash" else "0x2"
    call = Mock(side_effect=[receipt, {"hash": "block"}])
    monkeypatch.setattr(ready, "call", call)
    with pytest.raises(compose_project.SimulationError, match="has not confirmed"):
        ready.verify_receipt(
            {"observer": "http://observer"},
            {"transaction_hash": "hash", "block_hash": "block", "block_number": 1},
            ready.time.monotonic() + 2,
        )


def test_wait_keeps_the_previous_error_when_the_final_probe_expires(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    simulation = compose_project.Simulation(
        Namespace(
            run_id="test",
            state_dir=tmp_path / "state",
            artifacts=tmp_path / "evidence",
            profile="demo",
        )
    )
    now = 0.0

    def sleep(seconds: float) -> None:
        nonlocal now
        now += seconds

    def probe() -> None:
        nonlocal now
        if now == 0:
            raise compose_project.SimulationError(
                "The returning validator has no receipt"
            )
        now = 1.0
        raise subprocess.TimeoutExpired(["docker", "compose", "port"], 0.5)

    monkeypatch.setattr(compose_project.time, "monotonic", lambda: now)
    monkeypatch.setattr(compose_project.time, "sleep", sleep)
    with pytest.raises(
        compose_project.SimulationError, match="The returning validator has no receipt"
    ):
        simulation.wait("Receipt agreement failed", probe, 1.0)


def test_reset_retains_state_if_engine_left_containers(
    tmp_path: Path,
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    project = compose_project.Simulation(
        Namespace(
            run_id="test",
            state_dir=tmp_path / "state",
            artifacts=tmp_path / "evidence",
            profile="demo",
            reset=True,
        )
    )
    project.state.mkdir(parents=True)
    monkeypatch.setattr(project, "compose", Mock())
    monkeypatch.setattr(
        compose_project,
        "execute",
        Mock(
            side_effect=[
                subprocess.CompletedProcess([], 0, "container-id"),
                subprocess.CompletedProcess([], 0, ""),
            ]
        ),
    )
    with pytest.raises(compose_project.SimulationError, match="State retained"):
        project.down()
    assert project.state.is_dir()


def test_workload_preserves_signed_transfer_bytes(tmp_path: Path) -> None:
    sender = workload.Sender(
        Account.from_key("0x" + "11" * 32), tmp_path / "sender.json", nonce=3
    )
    recipient = Web3.to_checksum_address("0x" + "22" * 20)
    raw = (
        "0xf8650302825208942222222222222222222222222222222222222222843b9aca0080820525"
        "a01a1eaac280f08027670a15eb2342441c2df58c2e508130e8ed9894a59a956ad9"
        "a075ef3892430b60c0f1085bb7661d8af1967701c513ce1d2a714fa08731652cb0"
    )
    tx_hash = "0xa1927bceb3b70473d9901ecad17b504e1b6fbeb6c47e5eea00ac63c3da500cbc"
    rpc = Mock(spec=workload.Rpc)
    rpc.call.return_value = tx_hash

    signed = workload.sign(sender, recipient, 641, 2)

    assert workload.submit(rpc, sender, signed, 100) == tx_hash
    rpc.call.assert_called_once_with("eth_sendRawTransaction", [raw], 100)
    assert json.loads(sender.journal.read_text()) == {"nonce": 3, "hash": tx_hash}


@pytest.mark.parametrize("fault", ["before_request", "after_accept"])
def test_readiness_replays_only_the_recorded_payment(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch, fault: str
) -> None:
    record = tmp_path / "readiness-payment.json"
    sender = workload.Sender(Account.create(), tmp_path / "workload.json")
    submissions: list[str | None] = []
    accepted = None
    now = 100.0

    def sleep(seconds: float) -> None:
        nonlocal now
        now += seconds

    def call(method: str, args: list[str], end: float) -> str | dict[str, str] | None:
        nonlocal accepted
        assert now < end
        if method == "eth_getTransactionReceipt":
            if accepted:
                return {
                    "transactionHash": accepted,
                    "blockNumber": "0x1",
                    "blockHash": "block",
                    "status": "0x1",
                }
            return None
        if method == "eth_gasPrice":
            return "0x1"
        if method == "eth_getBalance":
            return hex(0 if args[1] == "latest" else workload.TRANSFER_VALUE)
        assert method == "eth_sendRawTransaction"
        assert record.exists()
        if fault == "before_request" and not submissions:
            submissions.append(None)
            raise KeyboardInterrupt
        submissions.append(args[0])
        accepted = Web3.to_hex(Web3.keccak(hexstr=args[0]))
        if fault == "after_accept":
            raise KeyboardInterrupt
        return accepted

    def nonce(*_: object) -> None:
        sender.nonce = 3

    rpc = cast(workload.Rpc, Mock(call=call))
    monkeypatch.setattr(ready, "init_nonces", nonce)
    monkeypatch.setattr(ready.time, "monotonic", lambda: now)
    monkeypatch.setattr(ready.time, "sleep", sleep)
    with pytest.raises(KeyboardInterrupt):
        ready.payment(rpc, sender, 641, record, 102)
    recorded = json.loads(record.read_text())
    assert recorded["nonce"] == 3
    result = ready.payment(rpc, sender, 641, record, 102)
    assert result["transaction_hash"] == recorded["hash"] == accepted
    assert len([raw for raw in submissions if raw]) == 1


@contextmanager
def rpc_server(
    reply: Callable[[dict[str, Any]], dict[str, Any] | None],
) -> Iterator[str]:
    class RpcHandler(BaseHTTPRequestHandler):
        def do_POST(self) -> None:
            calls = json.loads(self.rfile.read(int(self.headers["Content-Length"])))
            response = (
                [reply(call) for call in calls]
                if isinstance(calls, list)
                else reply(calls)
            )
            if response is None:
                self.connection.shutdown(socket.SHUT_RDWR)
                return
            self.send_response(200)
            self.end_headers()
            self.wfile.write(json.dumps(response).encode())

        def log_message(self, *_: object) -> None:
            pass

    with ThreadingHTTPServer(("127.0.0.1", 0), RpcHandler) as server:
        thread = Thread(target=server.serve_forever)
        thread.start()
        try:
            yield f"http://127.0.0.1:{server.server_port}"
        finally:
            server.shutdown()
            thread.join()


class NonceTests(unittest.TestCase):
    def test_deadline_after_journaling_does_not_submit_or_reserve_nonce(self) -> None:
        previous_submission: workload.Submission = {"nonce": 6, "hash": "0x" + "a" * 64}
        for previous in (None, previous_submission):
            with self.subTest(previous=previous is not None):
                self.check_deadline_after_journaling(previous)

    def check_deadline_after_journaling(
        self, previous: workload.Submission | None
    ) -> None:
        with tempfile.TemporaryDirectory() as root:
            path = Path(root)
            faucet, account = Account.create(), Account.create()
            wallets = path / "wallets.json"
            wallets.write_text(
                json.dumps(
                    {
                        "chain_id": 641,
                        "senders": [
                            {"address": signer.address, "private_key": signer.key.hex()}
                            for signer in (faucet, account)
                        ],
                    }
                )
            )
            sender = workload.Sender(account, path / f"{account.address}.json", nonce=7)
            workload.save_submission(sender, previous)
            submitted = []
            requests = []
            finalized: dict[str, dict[str, str]] = {}

            def reply(call: dict[str, Any]) -> dict[str, Any] | None:
                method = call["method"]
                result: str | dict[str, str] | None
                requests.append(method)
                if method == "eth_chainId":
                    result = hex(641)
                elif method == "eth_gasPrice":
                    result = "0x1"
                elif method == "eth_getTransactionCount":
                    result = "0x7"
                elif method == "eth_sendRawTransaction":
                    raw = bytes.fromhex(call["params"][0][2:])
                    submitted.append(Transaction.from_bytes(raw).nonce)
                    result = Web3.to_hex(Web3.keccak(raw))
                    finalized[result] = {"transactionHash": result, "status": "0x1"}
                else:
                    result = finalized.get(call["params"][0])
                return {"jsonrpc": "2.0", "id": call["id"], "result": result}

            with rpc_server(reply) as url, workload.Rpc(url) as rpc:
                clock = [0]
                save = workload.save_submission

                def expire_after_save(
                    sender: workload.Sender, entry: workload.Submission | None
                ) -> None:
                    save(sender, entry)
                    if entry != previous:
                        self.assertEqual(
                            json.loads(sender.journal.read_text())["nonce"], 7
                        )
                        clock[0] = 2

                window = workload.Window(0, 4, 1, 0, 1)
                worker = workload.Worker(rpc, [sender], 1, 641, 1, [window])
                with (
                    patch.object(workload, "save_submission", expire_after_save),
                    patch.object(workload.time, "monotonic", lambda: clock[0]),
                ):
                    worker.submit(0, window, [faucet.address], deadline=2)
                self.assertEqual(requests, [])
                self.assertEqual(window.counts.submission_not_sent, 1)
                self.assertEqual(window.counts.submission_unknown, 0)
                self.assertFalse(worker.pending)
                self.assertEqual(sender.submission, previous)
                if previous is None:
                    self.assertFalse(sender.journal.exists())
                else:
                    self.assertEqual(json.loads(sender.journal.read_text()), previous)
                result = subprocess.run(
                    [
                        sys.executable,
                        str(HERE / "workloads" / "simulation_workload.py"),
                        "load",
                        "--rpc",
                        url,
                        "--wallets",
                        str(wallets),
                        "--journal",
                        str(path),
                        "--duration",
                        "0.2",
                        "--timeout",
                        "0.7",
                    ],
                    capture_output=True,
                    text=True,
                    timeout=6,
                )
                self.assertEqual(result.returncode, 0, result.stdout)
                self.assertEqual(submitted, [7])

    def test_retry_reconciles_accepted_and_ambiguous_submissions(self) -> None:
        for lose_response in (False, True):
            with self.subTest(lose_response=lose_response):
                self.check_retry_reconciles_submission(lose_response)

    def check_retry_reconciles_submission(self, lose_response: bool) -> None:
        with tempfile.TemporaryDirectory() as root:
            path = Path(root)
            wallets = path / "wallets.json"
            accounts = [Account.create(), Account.create()]
            wallets.write_text(
                json.dumps(
                    {
                        "chain_id": 641,
                        "senders": [
                            {
                                "address": account.address,
                                "private_key": account.key.hex(),
                            }
                            for account in accounts
                        ],
                    }
                )
            )
            submitted = []
            finalized: dict[str, dict[str, str]] = {}

            def reply(call: dict[str, Any]) -> dict[str, Any] | None:
                method = call["method"]
                result: str | dict[str, str] | None
                if method == "eth_chainId":
                    result = hex(641)
                elif method == "eth_gasPrice":
                    result = "0x1"
                elif method == "eth_getTransactionCount":
                    result = hex(len(finalized))
                elif method == "eth_sendRawTransaction":
                    raw = bytes.fromhex(call["params"][0][2:])
                    nonce = Transaction.from_bytes(raw).nonce
                    result = Web3.to_hex(Web3.keccak(raw))
                    submitted.append((nonce, result))
                    if len(submitted) > 1:
                        finalized[result] = {"transactionHash": result, "status": "0x1"}
                    elif lose_response:
                        return None
                else:
                    result = finalized.get(call["params"][0])
                return {"jsonrpc": "2.0", "id": call["id"], "result": result}

            with rpc_server(reply) as url:

                def run(seed: int) -> tuple[int, dict[str, Any]]:
                    result = subprocess.run(
                        [
                            sys.executable,
                            str(HERE / "workloads" / "simulation_workload.py"),
                            "load",
                            "--rpc",
                            url,
                            "--wallets",
                            str(wallets),
                            "--journal",
                            str(path / "journal"),
                            "--duration",
                            "0.2",
                            "--timeout",
                            "0.35",
                            "--seed",
                            str(seed),
                        ],
                        capture_output=True,
                        text=True,
                        timeout=6,
                    )
                    return result.returncode, json.loads(result.stdout)

                code, report = run(0)
                self.assertEqual(code, 1)
                self.assertIn("finalization_timeout", report["results"][0]["failures"])
                self.assertEqual(len(submitted), 1)
                code, report = run(1)
                self.assertEqual(code, 1)
                self.assertIn("has not been reconciled", report["error"])
                self.assertEqual(len(submitted), 1)
                _, first = submitted[0]
                finalized[first] = {"transactionHash": first, "status": "0x1"}
                code, report = run(1)
                self.assertEqual(code, 0, report)
                self.assertEqual([nonce for nonce, _ in submitted], [0, 1])
                self.assertEqual(report["results"][0]["measurement"]["finalized"], 1)


if __name__ == "__main__":
    unittest.main()
