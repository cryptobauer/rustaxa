"""Exercise sender ownership through independent workload processes."""

import json
import subprocess
import sys
from pathlib import Path
from threading import Event
from typing import Any

import pytest
from eth_account import Account
from eth_account._utils.legacy_transactions import Transaction
from web3 import Web3

from simulations.tests.test_simulation import rpc_server

DASHBOARD = """
import os
import sys
from pathlib import Path
from simulations.framework import compose_dashboard as app
wallets = Path(sys.argv[1])
app.STORAGE = wallets.parents[2]
app.WALLETS = wallets
app.JOURNAL = wallets.parent.parent / 'dashboard-workload'
app.DASHBOARD_RPC = sys.argv[2]
os.environ['RUSTAXA_TIMEOUT'] = '6'
raise SystemExit(app.main(['activity']))
"""


def prepare(root: Path) -> Path:
    wallets = root / "run/inputs/senders.json"
    wallets.parent.mkdir(parents=True)
    wallets.write_text(
        json.dumps(
            {
                "chain_id": 641,
                "senders": [
                    {"address": account.address, "private_key": account.key.hex()}
                    for account in (Account.create(), Account.create())
                ],
            }
        )
    )
    token = "a" * 32 + "\n"
    (root / ".init-success").write_text(token)
    (root / ".ready-success").write_text(token)
    return wallets


def command(wallets: Path, url: str, seed: int = 0) -> list[str]:
    return [
        sys.executable,
        "-m",
        "simulations.workloads.simulation_workload",
        "load",
        "--rpc",
        url,
        "--wallets",
        str(wallets),
        "--journal",
        str(wallets.parent.parent / "workload"),
        "--duration",
        "0.1",
        "--timeout",
        "1.0",
        "--seed",
        str(seed),
    ]


@pytest.mark.parametrize("dashboard", [False, True])
def test_contender_cannot_use_the_held_senders(tmp_path: Path, dashboard: bool) -> None:
    wallets = prepare(tmp_path / "primary")
    other = prepare(tmp_path / "other")
    holding = Event()
    release = Event()
    sent: list[tuple[int, str]] = []
    finalized: dict[str, dict[str, str]] = {}

    def reply(call: dict[str, Any]) -> dict[str, Any]:
        method = call["method"]
        result: object
        if method == "eth_chainId":
            result = hex(641)
        elif method == "eth_gasPrice":
            result = "0x1"
        elif method == "eth_getTransactionCount":
            result = hex(len(finalized))
        elif method == "eth_sendRawTransaction":
            raw = bytes.fromhex(call["params"][0].removeprefix("0x"))
            tx_hash = Web3.to_hex(Web3.keccak(raw))
            result = tx_hash
            sent.append((Transaction.from_bytes(raw).nonce, tx_hash))
            if not holding.is_set():
                holding.set()
                release.wait(8)
            else:
                finalized[tx_hash] = {"transactionHash": tx_hash, "status": "0x1"}
        else:
            assert method == "eth_getTransactionReceipt"
            result = finalized.get(call["params"][0])
        return {"jsonrpc": "2.0", "id": call["id"], "result": result}

    with rpc_server(reply) as url:
        first = (
            [sys.executable, "-c", DASHBOARD, str(wallets), url]
            if dashboard
            else [*command(wallets, url), "--timeout", "10"]
        )
        with subprocess.Popen(
            first, stdout=subprocess.PIPE, stderr=subprocess.PIPE
        ) as owner:
            try:
                assert holding.wait(5), (
                    "First runner did not record and submit a payment"
                )
                journal = wallets.parent.parent / (
                    "dashboard-workload" if dashboard else "workload"
                )
                record = next(journal.glob("0x*.json"))
                before = record.read_bytes()
                contender = subprocess.run(
                    command(wallets, url, 1), capture_output=True, text=True, timeout=5
                )
                assert contender.returncode == 1
                assert (
                    "Another workload owns this project's funded senders"
                    in contender.stdout
                )
                assert record.read_bytes() == before
                assert len(sent) == 1

                with rpc_server(reply) as other_url:
                    independent = subprocess.run(
                        command(other, other_url),
                        capture_output=True,
                        text=True,
                        timeout=5,
                    )
                    assert independent.returncode == 0, independent.stdout

                owner.kill()
                owner.wait(timeout=3)
                assert record.read_bytes() == before
                # The first request was admitted even though its reply never reached the owner.
                first_hash = sent[0][1]
                finalized.clear()
                waiting = subprocess.run(
                    command(wallets, url, 2), capture_output=True, text=True, timeout=5
                )
                assert waiting.returncode == 1
                assert "has not been reconciled" in waiting.stdout
                assert record.read_bytes() == before
                assert len(sent) == 2
                finalized[first_hash] = {"transactionHash": first_hash, "status": "0x1"}
                recovered = subprocess.run(
                    command(wallets, url, 2), capture_output=True, text=True, timeout=5
                )
                assert recovered.returncode == 0, recovered.stdout
                assert sent[-1][0] == 1
            finally:
                if owner.poll() is None:
                    owner.kill()
                release.set()
