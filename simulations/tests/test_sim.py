"""Focused regression tests for the simulation commands."""

import io
import json
import shutil
import socket
import subprocess
import sys
import tempfile
import unittest
from argparse import Namespace
from collections.abc import Callable, Iterator
from contextlib import contextmanager, redirect_stderr, redirect_stdout
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path
from threading import Thread
from types import SimpleNamespace
from typing import Any
from unittest.mock import patch

from eth_account import Account
from eth_account._utils.legacy_transactions import Transaction
from web3 import Web3

from simulations.framework import lifecycle as sim
from simulations.workloads import sim_workload as workload

HERE = Path(__file__).resolve().parents[1]


def replace_method(
    test: unittest.TestCase, instance: sim.Simulation, name: str, method: object
) -> None:
    replacement = patch.object(instance, name, method)
    replacement.start()
    test.addCleanup(replacement.stop)


class PathTests(unittest.TestCase):
    def test_reset_preserves_legacy_evidence_with_a_different_artifact_root(
        self,
    ) -> None:
        report = {
            "nodes.log": b"collected node logs\n",
            "topology.json": b'{"services":{}}\n',
            "environment.json": b'{"chain_id":641}\n',
            "status.json": b'{"nodes":{}}\n',
            "resources.json": b'{"node_disk_kib":{}}\n',
        }
        for files, has_lock in (
            (report, True),
            ({"nodes.log": report["nodes.log"]}, False),
            ({"stress-1700000000000000000.json": b"{}\n"}, False),
            ({"receipt-0x" + "a" * 64 + ".json": b"{}\n"}, False),
        ):
            with (
                self.subTest(files=sorted(files), has_lock=has_lock),
                tempfile.TemporaryDirectory() as temporary,
            ):
                root = Path(temporary)
                state_root = root / "state"
                artifacts_root = root / "new-artifacts"
                instance = sim.Simulation(
                    Namespace(
                        engine="docker",
                        state_dir=state_root,
                        artifacts=artifacts_root,
                        run_id="legacy",
                    )
                )
                state = instance.state
                legacy_artifacts = state / "previous-output" / instance.project
                legacy_artifacts.mkdir(parents=True)
                node = state / "rpc-node-0"
                originals = {
                    instance.manifest: b'{"engine":"docker"}\n',
                    instance.compose_file: b'{"services":{}}\n',
                    node / "wallet.json": b'{"test-wallet":true}\n',
                    node / "genesis.json": b'{"chain_id":641}\n',
                    node / "config.toml": b'data_path = "/node/data"\n',
                    node / "data/logs/Taraxa_00000.log": b"ordinary validator log\n",
                    node / "data/db/db/LOG": b"ordinary database log\n",
                    node / "data/db/state_db/000001.sst": b"database data\0\n",
                }
                if has_lock:
                    originals[instance.lock_file] = b""
                originals.update(
                    {
                        legacy_artifacts / name: contents
                        for name, contents in files.items()
                    }
                )
                for path, contents in originals.items():
                    path.parent.mkdir(parents=True, exist_ok=True)
                    path.write_bytes(contents)
                before = sorted(root.rglob("*"))
                argv = [
                    "sim",
                    "--run-id",
                    "legacy",
                    "--state-dir",
                    str(state_root),
                    "--artifacts",
                    str(artifacts_root),
                    "down",
                    "--reset",
                ]
                stderr = io.StringIO()
                with (
                    patch.object(sys, "argv", argv),
                    patch.object(sim, "execute") as execute,
                    redirect_stderr(stderr),
                ):
                    self.assertEqual(sim.main(), 1)
                execute.assert_not_called()
                self.assertIn(str(legacy_artifacts), stderr.getvalue())
                self.assertIn(
                    f"Move the evidence files outside {state}", stderr.getvalue()
                )
                self.assertIn("retrying down --reset", stderr.getvalue())
                self.assertEqual(sorted(root.rglob("*")), before)
                for path, contents in originals.items():
                    self.assertEqual(path.read_bytes(), contents)

                recovered = root / "recovered-evidence"
                shutil.move(legacy_artifacts, recovered)
                # An active container forces the normal Compose teardown path.
                engine_results = [
                    SimpleNamespace(stdout=value) for value in ("089abc\n", "", "")
                ]
                with (
                    patch.object(sys, "argv", argv),
                    patch.object(sim, "execute", side_effect=engine_results) as execute,
                ):
                    self.assertEqual(sim.main(), 0)
                self.assertIn("down", execute.call_args.args[0])
                self.assertFalse(state.exists())
                self.assertEqual(
                    {file.name: file.read_bytes() for file in recovered.iterdir()},
                    files,
                )

    def test_rejects_overlaps_before_start_or_reset(self) -> None:
        for overlap in ("equal", "nested", "symlink", "artifact_ancestor"):
            for action in ("up", "down"):
                with (
                    self.subTest(overlap=overlap, action=action),
                    tempfile.TemporaryDirectory() as temporary,
                ):
                    root = Path(temporary)
                    state_root = root / "state"
                    artifacts_root = root / "evidence"
                    args = Namespace(
                        engine="docker",
                        state_dir=state_root,
                        artifacts=artifacts_root,
                        run_id="paths",
                    )
                    instance = sim.Simulation(args)
                    if overlap == "equal":
                        artifacts_root = state_root
                    elif overlap == "nested":
                        artifacts_root = instance.state / "evidence"
                    else:
                        artifacts_root.mkdir()
                        target = instance.state if overlap == "symlink" else state_root
                        instance.artifacts.symlink_to(target, target_is_directory=True)
                    if action == "down":
                        instance.state.mkdir(parents=True)
                        instance.manifest.write_text("{}")
                    before = sorted(root.rglob("*"))
                    stderr = io.StringIO()
                    argv = [
                        "sim",
                        "--run-id",
                        "paths",
                        "--state-dir",
                        str(state_root),
                        "--artifacts",
                        str(artifacts_root),
                        action,
                    ]
                    if action == "down":
                        argv.append("--reset")
                    with (
                        patch.object(sys, "argv", argv),
                        patch.object(sim, "execute") as execute,
                        redirect_stderr(stderr),
                    ):
                        self.assertEqual(sim.main(), 1)
                    execute.assert_not_called()
                    artifacts = (artifacts_root / instance.project).resolve()
                    self.assertIn(
                        f"State path {instance.state} overlaps artifact path {artifacts}",
                        stderr.getvalue(),
                    )
                    self.assertEqual(sorted(root.rglob("*")), before)

    def test_disjoint_collected_evidence_survives_reset(self) -> None:
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)
            args = Namespace(
                engine="docker",
                state_dir=root / "state",
                artifacts=root / "evidence",
                run_id="paths",
                action="collect",
                reset=True,
            )
            instance = sim.Simulation(args)
            instance.state.mkdir(parents=True)
            metadata = dict.fromkeys(
                (
                    "launcher_revision",
                    "images",
                    "chain_id",
                    "genesis_sha256",
                    "profile",
                    "nodes",
                )
            )
            instance.manifest.write_text(json.dumps(metadata | {"engine": "docker"}))
            instance.compose_file.write_text("{}")
            replace_method(
                self,
                instance,
                "compose",
                lambda *a, **kw: SimpleNamespace(stdout="node log"),
            )
            replace_method(
                self, instance, "command", lambda *a, **kw: SimpleNamespace(stdout="")
            )
            for method in ("engine_info", "status", "resource_sample"):
                replace_method(self, instance, method, dict)
            with redirect_stdout(io.StringIO()):
                self.assertEqual(instance.main(), 0)
            evidence = {
                path.name: path.read_bytes() for path in instance.artifacts.iterdir()
            }
            self.assertEqual(evidence["nodes.log"], b"node log")
            args.action = "down"
            self.assertEqual(instance.main(), 0)
            self.assertFalse(instance.state.exists())
            for name, contents in evidence.items():
                self.assertEqual((instance.artifacts / name).read_bytes(), contents)


class ReadinessTests(unittest.TestCase):
    def test_final_health_failure_and_deadline_on_up_and_restart(self) -> None:
        for action in ("up", "restart"):
            for final_probe in ("unhealthy", "expired", "healthy"):
                with self.subTest(action=action, probe=final_probe):
                    self.check_final_health(action, final_probe)

    def check_final_health(self, action: str, final_probe: str) -> None:
        with tempfile.TemporaryDirectory() as root:
            path = Path(root)
            args = Namespace(
                engine="docker",
                state_dir=path / "state",
                artifacts=path / "evidence",
                run_id="regression",
                action=action,
                node="rpc-node-0",
                timeout=2,
            )
            instance = sim.Simulation(args)
            instance.state.mkdir(parents=True)
            instance.manifest.touch()
            instance.metadata["nodes"] = [args.node]
            for method in ("load", "check_state", "engine_info"):
                replace_method(self, instance, method, lambda: None)
            replace_method(
                self,
                instance,
                "compose",
                lambda *a, **kw: SimpleNamespace(stdout="node diagnostics"),
            )
            transfer = {"transaction_hash": "0x123"}
            replace_method(
                self,
                instance,
                "workload",
                lambda *a, **kw: SimpleNamespace(
                    stdout=json.dumps(transfer),
                    returncode=0,
                ),
            )
            clock = [0]
            deadlines = []

            def snapshot(deadline: float) -> dict[str, object]:
                self.assertEqual(deadline, 2)
                deadlines.append(deadline)
                if len(deadlines) > 1 and final_probe == "expired":
                    clock[0] = 3
                healthy = len(deadlines) == 1 or final_probe != "unhealthy"
                return {
                    "nodes": {
                        args.node: {"healthy": healthy, "error": "node unavailable"}
                    },
                    "sample": len(deadlines),
                }

            replace_method(self, instance, "status", snapshot)
            replace_method(
                self,
                instance,
                "check_receipt",
                lambda _, deadline: self.assertEqual(deadline, 2),
            )
            stdout, stderr = io.StringIO(), io.StringIO()
            with (
                patch.object(sim, "Simulation", return_value=instance),
                patch.object(
                    sys,
                    "argv",
                    ["sim", "--run-id", "regression", action]
                    + ([args.node] if action == "restart" else []),
                ),
                patch.object(sim.time, "monotonic", lambda: clock[0]),
                patch.object(
                    sim.time,
                    "sleep",
                    lambda delay: clock.__setitem__(0, clock[0] + delay),
                ),
                redirect_stdout(stdout),
                redirect_stderr(stderr),
            ):
                result = sim.main()
            if final_probe == "healthy":
                self.assertEqual(result, 0)
                self.assertEqual(json.loads(stdout.getvalue())["sample"], 2)
                self.assertEqual(len(deadlines), 2)
            else:
                self.assertEqual(result, 1)
                self.assertEqual(stdout.getvalue(), "")
                diagnostic = (instance.artifacts / "readiness-error.txt").read_text()
                self.assertIn("Final RPC readiness failed", diagnostic)
                self.assertIn(
                    "node unavailable"
                    if final_probe == "unhealthy"
                    else "Deadline reached",
                    diagnostic,
                )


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
                        str(HERE / "workloads" / "sim_workload.py"),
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
                            str(HERE / "workloads" / "sim_workload.py"),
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
