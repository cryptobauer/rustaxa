"""Verify a finalized funded transfer before Compose starts demo traffic."""

from __future__ import annotations

import fcntl
import hashlib
import json
import os
import sys
import time
from collections.abc import Callable
from contextlib import suppress
from pathlib import Path
from typing import Any

from eth_typing import ChecksumAddress
from web3 import Web3

from simulations.framework.compose_init import atomic_write
from simulations.framework.compose_node import (
    READINESS_LOCK_FILE,
    READY_SUCCESS_FILE,
    read_init_marker,
)
from simulations.framework.compose_project import (
    RPC_NODE,
    SimulationError,
    call,
    remaining,
    write_json,
)
from simulations.workloads.simulation_workload import (
    POLL_SECONDS,
    TRANSFER_VALUE,
    Rpc,
    Sender,
    WorkloadError,
    init_nonces,
    open_wallets,
    sender_ownership,
    sign,
)

READINESS_ERRORS = (
    OSError,
    KeyError,
    TypeError,
    ValueError,
    SimulationError,
    WorkloadError,
)


def verify_receipt(
    urls: dict[str, str], transfer: dict[str, Any], deadline: float
) -> None:
    for name, url in urls.items():
        receipt = call(
            url,
            "eth_getTransactionReceipt",
            transfer["transaction_hash"],
            timeout=remaining(deadline, 2),
        )
        block = call(
            url,
            "eth_getBlockByNumber",
            hex(transfer["block_number"]),
            False,
            timeout=remaining(deadline, 2),
        )
        if (
            not receipt
            or not block
            or int(receipt["status"], 16) != 1
            or receipt["transactionHash"] != transfer["transaction_hash"]
            or int(receipt["blockNumber"], 16) != transfer["block_number"]
            or receipt["blockHash"] != transfer["block_hash"]
            or block["hash"] != transfer["block_hash"]
        ):
            raise SimulationError(f"{name} has not confirmed the readiness transfer")


def retry(check: Callable[[], object], deadline: float, description: str) -> None:
    last = "deadline reached"
    while time.monotonic() < deadline:
        try:
            check()
            remaining(deadline, 1)
            return
        except (OSError, ValueError, SimulationError) as error:
            last = str(error)
        time.sleep(max(0, min(0.5, deadline - time.monotonic())))
    raise SimulationError(f"{description} failed: {last}")


def payment(
    rpc: Rpc, sender: Sender, chain: int, record: Path, deadline: float
) -> dict[str, Any]:
    try:
        saved = json.loads(record.read_text())
    except FileNotFoundError:
        init_nonces(rpc, [sender], deadline)
        gas = int(rpc.call("eth_gasPrice", [], deadline), 16)
        address = payment_recipient(sender)
        before = int(rpc.call("eth_getBalance", [address, "latest"], deadline), 16)
        signed = sign(sender, address, chain, gas)
        saved = {
            "nonce": sender.nonce,
            "gas_price": gas,
            "balance_before": before,
            "hash": Web3.to_hex(signed.hash),
        }
        write_json(record, saved)
    sender.nonce = saved["nonce"]
    address = payment_recipient(sender)
    signed = sign(sender, address, chain, saved["gas_price"])
    tx_hash = Web3.to_hex(signed.hash)
    if tx_hash != saved["hash"]:
        raise SimulationError("Cannot reproduce the recorded readiness payment")

    def send() -> None:
        try:
            result = rpc.call(
                "eth_sendRawTransaction",
                [Web3.to_hex(signed.raw_transaction)],
                deadline,
            )
        except WorkloadError:
            # An ambiguous response can also mean the validator already has this payment.
            return
        if result != tx_hash:
            raise SimulationError("Unexpected transaction hash for readiness payment")

    next_send = 0.0
    while time.monotonic() < deadline:
        try:
            receipt = rpc.call("eth_getTransactionReceipt", [tx_hash], deadline)
        except WorkloadError:
            receipt = None
        if receipt is not None:
            if receipt["transactionHash"] != tx_hash or int(receipt["status"], 16) != 1:
                raise SimulationError("The readiness payment did not succeed")
            after = int(
                rpc.call("eth_getBalance", [address, receipt["blockNumber"]], deadline),
                16,
            )
            if after - saved["balance_before"] != TRANSFER_VALUE:
                raise SimulationError("Readiness payment did not increase the balance")
            return {
                "transaction_hash": tx_hash,
                "block_number": int(receipt["blockNumber"], 16),
                "block_hash": receipt["blockHash"],
                "recipient": address,
                "balance_before": saved["balance_before"],
                "balance_after": after,
            }
        if time.monotonic() >= next_send:
            send()
            next_send = time.monotonic() + 5
        time.sleep(max(0, min(POLL_SECONDS, deadline - time.monotonic())))
    raise SimulationError(f"Timed out waiting for readiness payment {tx_hash}")


def payment_recipient(sender: Sender) -> ChecksumAddress:
    address = hashlib.sha256(
        f"{sender.account.address}:compose-ready:{sender.nonce}".encode()
    ).digest()[:20]
    return Web3.to_checksum_address(address.hex())


def health_snapshot(
    urls: dict[str, str], chain_id: int, deadline: float
) -> dict[str, dict[str, Any]]:
    nodes = {}
    for name, url in urls.items():
        chain = int(call(url, "eth_chainId", timeout=remaining(deadline, 2)), 16)
        if chain != chain_id:
            raise SimulationError(f"{name} returned the wrong chain ID")
        height = call(url, "eth_blockNumber", timeout=remaining(deadline, 2))
        nodes[name] = {"healthy": True, "height": int(height, 16)}
    return nodes


def rpc_urls(names: list[str]) -> dict[str, str]:
    return {name: f"http://{name}:7777" for name in names}


def run(state: Path, evidence: Path, deadline: float) -> dict[str, Any]:
    started = time.monotonic()
    metadata = json.loads((state / "run.json").read_text())
    urls = rpc_urls(metadata["nodes"])
    retry(
        lambda: health_snapshot(urls, metadata["chain_id"], deadline),
        deadline,
        "RPC readiness",
    )
    wallets = state / "inputs/senders.json"
    with Rpc(urls[RPC_NODE]) as rpc:
        journal = state / "workload"
        journal.mkdir(mode=0o700, exist_ok=True)
        chain, senders = open_wallets(str(wallets), journal)
        if chain != metadata["chain_id"]:
            raise SimulationError("Sender chain ID differs from the prepared chain ID")
        record = state / "readiness-payment.json"
        transfer = payment(rpc, senders[0], chain, record, deadline)
        retry(
            lambda: verify_receipt(urls, transfer, deadline),
            deadline,
            "Receipt agreement",
        )
        remaining(deadline, 1)
        health = health_snapshot(urls, chain, deadline)
        remaining(deadline, 1)
        result = {
            "chain_id": chain,
            "genesis_sha256": metadata["genesis_sha256"],
            "readiness_transfer": transfer,
            "nodes": metadata["nodes"],
            "health": health,
            "elapsed_seconds": time.monotonic() - started,
        }
        write_json(evidence / f"receipt-{transfer['transaction_hash']}.json", transfer)
        write_json(evidence / "readiness.json", result)
        record.unlink(missing_ok=True)
        return result


def publish_success(
    storage: Path,
    report_path: Path,
    report: dict[str, Any],
    observed_launch: bytes,
    deadline: float,
) -> None:
    descriptor = os.open(storage, os.O_RDONLY | os.O_DIRECTORY)
    try:
        while True:
            try:
                fcntl.flock(descriptor, fcntl.LOCK_SH | fcntl.LOCK_NB)
                break
            except BlockingIOError:
                time.sleep(remaining(deadline, 0.1))
        remaining(deadline, 1)
        launch = read_init_marker(storage)
        if launch is None:
            raise SimulationError("Project initialization did not succeed")
        if launch != observed_launch:
            # The provider can start readiness before a resumed init job.
            urls = rpc_urls(report["nodes"])
            verify_receipt(urls, report["readiness_transfer"], deadline)
            report["health"] = health_snapshot(urls, report["chain_id"], deadline)
            remaining(deadline, 1)
            write_json(report_path, report)
        remaining(deadline, 1)
        atomic_write(storage / READY_SUCCESS_FILE, launch.decode("ascii"))
    finally:
        os.close(descriptor)


def main(state: Path = Path("/storage/run"), evidence: Path = Path("/evidence")) -> int:
    report_path = evidence / "readiness.json"
    error_path = evidence / "readiness-error.txt"
    storage = state.parent
    marker = storage / READY_SUCCESS_FILE
    try:
        budget = int(os.getenv("RUSTAXA_TIMEOUT", "90"))
        deadline = time.monotonic() + budget
        while (launch := read_init_marker(storage)) is None:
            try:
                time.sleep(remaining(deadline, POLL_SECONDS))
            except SimulationError:
                raise SimulationError(
                    "Timed out waiting for project initialization"
                ) from None
        with (state / READINESS_LOCK_FILE).open("a") as lock:
            try:
                fcntl.flock(lock, fcntl.LOCK_EX | fcntl.LOCK_NB)
            except BlockingIOError:
                print(
                    "Another readiness job is using this project state", file=sys.stderr
                )
                return 1
            with sender_ownership(state / "inputs/senders.json"):
                try:
                    marker.unlink(missing_ok=True)
                    report_path.unlink(missing_ok=True)
                    error_path.unlink(missing_ok=True)
                    report = run(state, evidence, deadline)
                    publish_success(storage, report_path, report, launch, deadline)
                except READINESS_ERRORS as error:
                    for path in (marker, report_path):
                        with suppress(OSError):
                            path.unlink(missing_ok=True)
                    with suppress(OSError):
                        error_path.write_text(f"{error}\n")
                    raise
    except READINESS_ERRORS as error:
        print(f"Readiness failed: {error}", file=sys.stderr)
        return 1
    print(json.dumps(report), flush=True)
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
