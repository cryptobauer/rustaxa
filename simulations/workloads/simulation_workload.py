#!/usr/bin/env python3
"""Run signed transfer workloads through the public Rustaxa RPC endpoint."""

import argparse
import fcntl
import hashlib
import json
import math
import os
import random
import re
import statistics
import tempfile
import time
from collections.abc import Iterator, Sequence
from concurrent.futures import ThreadPoolExecutor
from contextlib import contextmanager
from dataclasses import dataclass, field
from pathlib import Path
from typing import Any, TypedDict

import requests
from eth_account import Account
from eth_account.datastructures import SignedTransaction
from eth_account.signers.local import LocalAccount
from eth_typing import ChecksumAddress
from web3 import Web3


class Submission(TypedDict):
    nonce: int
    hash: str


TRANSFER_GAS = 21_000
TRANSFER_VALUE = 10**9
POLL_SECONDS = 0.25
RPC_SECONDS = 2
BATCH_SIZE = 100


class WorkloadError(Exception):
    """An error whose text is safe to include in the report."""


class RpcError(WorkloadError):
    """The node returned an explicit RPC error."""


class RejectedTransaction(RpcError):
    """The validator rejected the transaction before admission."""


class KnownTransaction(RejectedTransaction):
    """The validator already has this exact transaction hash."""


class RequestNotSent(WorkloadError):
    """The local deadline expired before the HTTP request started."""


class SubmissionInterrupted(WorkloadError):
    """The request may have reached the validator before interruption."""


class Rpc:
    def __init__(self, url: str) -> None:
        self.url = url
        self.session = requests.Session()
        self.session.trust_env = False

    def __enter__(self) -> "Rpc":
        return self

    def __exit__(self, *_: object) -> None:
        self.session.close()

    def exchange(
        self,
        method: str,
        arguments: Sequence[Sequence[object]],
        deadline: float,
        batch: bool = False,
    ) -> list[Any]:
        calls: list[dict[str, Any]] = [
            {"jsonrpc": "2.0", "id": index, "method": method, "params": params}
            for index, params in enumerate(arguments)
        ]
        timeout = min(deadline - time.monotonic(), RPC_SECONDS)
        if timeout <= 0:
            raise RequestNotSent(
                f"Deadline reached before {method}. The request was never sent."
            )
        try:
            response = self.session.post(
                self.url,
                json=calls if batch else calls[0],
                timeout=timeout,
                allow_redirects=False,
            )
            response.raise_for_status()
            if response.status_code != 200:
                raise ValueError
            payload = response.json()
            replies_by_id = {
                reply["id"]: reply for reply in (payload if batch else [payload])
            }
            if len(replies_by_id) != len(calls):
                raise ValueError
            replies = [replies_by_id[call["id"]] for call in calls]
        except (requests.RequestException, ValueError, TypeError, KeyError):
            raise WorkloadError(f"No valid response for {method}.") from None
        # RPC rejection messages can contain the complete signed transaction.
        if not batch and method == "eth_sendRawTransaction":
            error = replies[0].get("error")
            message = error.get("message") if isinstance(error, dict) else None
            if isinstance(message, str) and message.startswith(
                "Transaction is rejected."
            ):
                reason = message.rpartition("\nReason: ")[2]
                if reason == "Transaction already in transactions pool" or re.fullmatch(
                    r"Transaction already finalized in period[0-9]+", reason
                ):
                    raise KnownTransaction(
                        "The validator already knows the transaction."
                    )
                raise RejectedTransaction("The validator rejected the transaction.")
        if any("error" in reply for reply in replies):
            raise RpcError(f"RPC error for {method}.")
        if any("result" not in reply for reply in replies):
            raise WorkloadError(f"No result for {method}.")
        return [reply["result"] for reply in replies]

    def call(self, method: str, params: Sequence[object], deadline: float) -> Any:
        return self.exchange(method, [params], deadline)[0]

    def batch(
        self, method: str, arguments: Sequence[Sequence[object]], deadline: float
    ) -> list[Any]:
        return self.exchange(method, arguments, deadline, batch=True)


@dataclass
class Sender:
    account: LocalAccount
    journal: Path
    nonce: int = 0
    submission: Submission | None = None
    uncertain: bool = False


@contextmanager
def sender_ownership(wallets: str | Path) -> Iterator[None]:
    """Reserve the funded accounts until the runner and its workers exit."""
    try:
        # The wallet directory is shared by every runner and is never replaced
        # during nonce journal updates.
        descriptor = os.open(
            Path(wallets).resolve().parent, os.O_RDONLY | os.O_DIRECTORY
        )
    except OSError:
        raise WorkloadError("Cannot open the funded sender directory.") from None
    try:
        try:
            fcntl.flock(descriptor, fcntl.LOCK_EX | fcntl.LOCK_NB)
        except BlockingIOError:
            raise WorkloadError(
                "Another workload owns this project's funded senders."
            ) from None
        yield
    finally:
        os.close(descriptor)


def open_wallets(path: str, journal: Path) -> tuple[int, list[Sender]]:
    try:
        data = json.loads(Path(path).read_text())
        chain_id = data["chain_id"]
        if type(chain_id) is not int or chain_id <= 0:
            raise ValueError
        senders = []
        addresses = set()
        for entry in data["senders"]:
            account = Account.from_key(entry["private_key"])
            if Web3.to_checksum_address(entry["address"]) != account.address:
                raise ValueError
            if account.address in addresses:
                raise ValueError
            addresses.add(account.address)
            senders.append(Sender(account, journal / f"{account.address}.json"))
        if not senders:
            raise ValueError
        return chain_id, senders
    except (OSError, ValueError, KeyError, TypeError):
        raise WorkloadError("Invalid sender wallet file.") from None


def save_submission(sender: Sender, submission: Submission | None) -> None:
    if submission is None:
        sender.journal.unlink(missing_ok=True)
    else:
        with tempfile.NamedTemporaryFile(
            mode="w", dir=sender.journal.parent, delete=False
        ) as output:
            json.dump(submission, output)
        os.replace(output.name, sender.journal)
    sender.submission = submission


def submit(rpc: Rpc, sender: Sender, signed: SignedTransaction, deadline: float) -> str:
    previous = sender.submission
    tx_hash = Web3.to_hex(signed.hash)
    # Save the nonce before sending. An interrupted RPC call may still admit it.
    save_submission(sender, {"nonce": sender.nonce, "hash": tx_hash})
    try:
        reply = rpc.call(
            "eth_sendRawTransaction", [Web3.to_hex(signed.raw_transaction)], deadline
        )
    except (RejectedTransaction, RequestNotSent):
        save_submission(sender, previous)
        raise
    except KeyboardInterrupt:
        raise SubmissionInterrupted(
            "Interrupted while submitting a transfer."
        ) from None
    if reply != tx_hash:
        raise WorkloadError("The node returned an unexpected transaction hash.")
    return tx_hash


def init_nonces(rpc: Rpc, senders: list[Sender], deadline: float) -> None:
    for sender in senders:
        try:
            sender.submission = json.loads(sender.journal.read_text())
        except FileNotFoundError:
            continue
        except (OSError, ValueError):
            raise WorkloadError(
                f"Cannot read the nonce record for {sender.account.address}."
            ) from None
        entry = sender.submission
        if (
            not isinstance(entry, dict)
            or type(entry.get("nonce")) is not int
            or entry["nonce"] < 0
            or not isinstance(entry.get("hash"), str)
        ):
            raise WorkloadError(f"Invalid nonce record for {sender.account.address}.")

    pending = senders
    while pending and time.monotonic() < deadline:
        waiting = []
        for start in range(0, len(pending), BATCH_SIZE):
            group = pending[start : start + BATCH_SIZE]
            try:
                nonces = rpc.batch(
                    "eth_getTransactionCount",
                    [[sender.account.address, "latest"] for sender in group],
                    deadline,
                )
            except WorkloadError:
                waiting.extend(group)
                continue
            for sender, nonce in zip(group, nonces, strict=True):
                sender.nonce = int(nonce, 16)
                if (
                    sender.submission is not None
                    and sender.nonce <= sender.submission["nonce"]
                ):
                    waiting.append(sender)
        pending = waiting
        if pending:
            time.sleep(max(0, min(POLL_SECONDS, deadline - time.monotonic())))
    if pending:
        sender = pending[0]
        if sender.submission is None:
            raise WorkloadError(
                f"Cannot read the finalized nonce for {sender.account.address}."
            )
        entry = sender.submission
        raise WorkloadError(
            f"Previous transfer {entry['hash']} at nonce {entry['nonce']} for "
            f"{sender.account.address} has not been reconciled. Check its receipt and retry "
            "after the finalized nonce advances, or start a fresh run."
        )


def reconcile_other_journals(
    rpc: Rpc,
    wallets: str | Path,
    senders: list[Sender],
    deadline: float,
    *,
    check_readiness: bool = False,
) -> None:
    """Check payments left by a different Compose runner before reusing a nonce."""
    path = Path(wallets).resolve()
    if path.name != "senders.json" or path.parent.name != "inputs":
        return
    state = path.parent.parent
    for directory in (state / "workload", state / "dashboard-workload"):
        pending = []
        for sender in senders:
            other = directory / sender.journal.name
            if other != sender.journal.resolve() and other.is_file():
                pending.append(Sender(sender.account, other))
        if pending:
            init_nonces(rpc, pending, deadline)
    if check_readiness:
        record = state / "readiness-payment.json"
        if record.is_file():
            init_nonces(rpc, [Sender(senders[0].account, record)], deadline)


def sign(
    sender: Sender, recipient: ChecksumAddress, chain_id: int, gas_price: int
) -> SignedTransaction:
    signed = sender.account.sign_transaction(
        {
            "nonce": sender.nonce,
            "to": recipient,
            "value": TRANSFER_VALUE,
            "gas": TRANSFER_GAS,
            "gasPrice": gas_price,
            "chainId": chain_id,
        }
    )
    if not isinstance(signed, SignedTransaction):
        raise WorkloadError("The signer returned an invalid transaction.")
    return signed


def demo(
    rpc: Rpc, faucet: Sender, chain_id: int, gas_price: int, seed: int, deadline: float
) -> dict[str, Any]:
    init_nonces(rpc, [faucet], deadline)
    recipient_bytes = hashlib.sha256(
        f"{faucet.account.address}:{seed}:{faucet.nonce}".encode()
    ).digest()[:20]
    recipient = Web3.to_checksum_address(recipient_bytes.hex())
    before = int(rpc.call("eth_getBalance", [recipient, "latest"], deadline), 16)
    signed = sign(faucet, recipient, chain_id, gas_price)
    tx_hash = submit(rpc, faucet, signed, deadline)
    last_poll_error = None
    while time.monotonic() < deadline:
        try:
            receipt = rpc.call("eth_getTransactionReceipt", [tx_hash], deadline)
        except WorkloadError as error:
            last_poll_error = error
        else:
            if receipt is not None:
                break
        time.sleep(min(POLL_SECONDS, max(0, deadline - time.monotonic())))
    else:
        message = "Timed out waiting for the demo receipt."
        if last_poll_error is not None:
            message = f"{message} {last_poll_error}"
        raise WorkloadError(message)
    if receipt["transactionHash"] != tx_hash or int(receipt["status"], 16) != 1:
        raise WorkloadError("The demo receipt did not confirm a successful transfer.")
    after = int(
        rpc.call("eth_getBalance", [recipient, receipt["blockNumber"]], deadline), 16
    )
    if after - before != TRANSFER_VALUE:
        raise WorkloadError(
            "The demo recipient balance did not increase by the transfer value."
        )
    return {
        "transaction_hash": tx_hash,
        "block_hash": receipt["blockHash"],
        "block_number": int(receipt["blockNumber"], 16),
        "recipient": recipient,
        "balance_before": before,
        "balance_after": after,
    }


@dataclass
class Counts:
    offered: int = 0
    accepted: int = 0
    rejected: int = 0
    submission_not_sent: int = 0
    submission_unknown: int = 0
    finalized: int = 0
    failed_receipts: int = 0
    finalized_during_window: int = 0
    skipped_schedule: int = 0
    skipped_pending_limit: int = 0
    skipped_unconfirmed_nonce: int = 0
    receipt_poll_errors: int = 0
    latencies: list[float] = field(default_factory=list)


@dataclass
class Pending:
    sender: Sender
    counts: Counts
    submitted_at: float
    accepted: bool


class Window:
    def __init__(
        self, start: float, duration: float, rate: int, index: int, worker_count: int
    ) -> None:
        self.start = start
        self.end = start + duration
        self.rate = rate
        self.slots = math.ceil(duration * rate)
        self.next_slot = index
        self.stride = worker_count
        self.counts = Counts(offered=len(range(index, self.slots, worker_count)))

    def due_slot(self, now: float) -> int | None:
        if now >= self.end or self.next_slot >= self.slots:
            return None
        due = min(self.slots - 1, math.floor((now - self.start) * self.rate))
        if due < self.next_slot:
            return None
        missed = (due - self.next_slot) // self.stride
        slot = self.next_slot + missed * self.stride
        self.counts.skipped_schedule += missed
        self.next_slot = slot + self.stride
        return slot

    def next_event(self) -> float:
        if self.next_slot >= self.slots:
            return self.end
        return self.start + self.next_slot / self.rate

    def finish(self) -> None:
        self.counts.skipped_schedule += len(
            range(self.next_slot, self.slots, self.stride)
        )


class Worker:
    def __init__(
        self,
        rpc: Rpc,
        senders: list[Sender],
        capacity: int,
        chain_id: int,
        gas_price: int,
        windows: Sequence[Window],
    ) -> None:
        self.rpc = rpc
        self.senders = senders
        self.capacity = capacity
        self.chain_id = chain_id
        self.gas_price = gas_price
        self.windows = windows
        self.pending: dict[str, Pending] = {}
        self.poll_at = 0.0

    def submit(
        self,
        slot: int,
        window: Window,
        recipients: Sequence[ChecksumAddress],
        deadline: float,
        *,
        slot_expiry: float | None = None,
    ) -> None:
        counts = window.counts
        sender = self.senders[(slot // window.stride) % len(self.senders)]
        if sender.uncertain:
            counts.skipped_unconfirmed_nonce += 1
            return
        if len(self.pending) >= self.capacity:
            counts.skipped_pending_limit += 1
            return
        recipient = recipients[slot % len(recipients)]
        signed = sign(sender, recipient, self.chain_id, self.gas_price)
        submitted_at = time.monotonic()
        if submitted_at >= (window.end if slot_expiry is None else slot_expiry):
            counts.skipped_schedule += 1
            return
        tx_hash = Web3.to_hex(signed.hash)
        interrupted = False
        try:
            self.send(sender, signed, deadline)
        except RejectedTransaction:
            counts.rejected += 1
            self.observe_rejection(counts, submitted_at)
            return
        except RequestNotSent:
            counts.submission_not_sent += 1
            return
        except WorkloadError as error:
            counts.submission_unknown += 1
            sender.uncertain = True
            interrupted = isinstance(error, SubmissionInterrupted)
        else:
            counts.accepted += 1
            sender.nonce += 1
        item = Pending(sender, counts, submitted_at, not sender.uncertain)
        self.pending[tx_hash] = item
        self.observe_pending(tx_hash, item)
        if interrupted:
            raise KeyboardInterrupt

    def send(self, sender: Sender, signed: SignedTransaction, deadline: float) -> None:
        submit(self.rpc, sender, signed, deadline)

    def observe_pending(self, tx_hash: str, item: Pending) -> None:
        pass

    def observe_rejection(self, counts: Counts, submitted_at: float) -> None:
        pass

    def poll(
        self, deadline: float, *, observation_deadline: float | None = None
    ) -> None:
        hashes = list(self.pending)[:BATCH_SIZE]
        if not hashes:
            return
        batch = [(tx_hash, self.pending[tx_hash]) for tx_hash in hashes]
        started = time.monotonic()
        observed = False
        rpc_failed = False
        try:
            try:
                receipts = self.rpc.batch(
                    "eth_getTransactionReceipt", [[h] for h in hashes], deadline
                )
            except WorkloadError as error:
                rpc_failed = not isinstance(error, RequestNotSent)
                for counts in {
                    id(item.counts): item.counts for _, item in batch
                }.values():
                    counts.receipt_poll_errors += 1
            else:
                observed_at = time.monotonic()
                cutoff = (
                    deadline if observation_deadline is None else observation_deadline
                )
                for (tx_hash, item), receipt in zip(batch, receipts, strict=True):
                    if receipt is not None and observed_at < cutoff:
                        self.record_receipt(tx_hash, item, receipt, observed_at)
                        del self.pending[tx_hash]
                observed = observed_at < cutoff
        finally:
            for tx_hash in hashes:
                # Rotate outstanding hashes so each batch gets a turn.
                if (pending_item := self.pending.pop(tx_hash, None)) is not None:
                    self.pending[tx_hash] = pending_item
            finished = time.monotonic()
            self.observe_poll(started, finished, observed, rpc_failed)
            self.poll_at = finished + POLL_SECONDS

    def observe_poll(
        self, started: float, finished: float, observed: bool, rpc_failed: bool
    ) -> None:
        pass

    def record_receipt(
        self, tx_hash: str, item: Pending, receipt: dict[str, Any], observed_at: float
    ) -> None:
        if receipt["transactionHash"] != tx_hash:
            raise WorkloadError(
                "The node returned a receipt for a different transaction."
            )
        counts = item.counts
        if not item.accepted:
            counts.accepted += 1
            counts.submission_unknown -= 1
            item.sender.nonce += 1
            item.sender.uncertain = False
        counts.finalized += 1
        successful = int(receipt["status"], 16) == 1
        if not successful:
            counts.failed_receipts += 1
        self.observe_receipt(item, receipt, observed_at, successful)

    def observe_receipt(
        self,
        item: Pending,
        receipt: dict[str, Any],
        observed_at: float,
        successful: bool,
    ) -> None:
        for window in self.windows:
            if window.start <= observed_at < window.end:
                window.counts.finalized_during_window += 1
        item.counts.latencies.append(observed_at - item.submitted_at)

    def run_windows(
        self, recipients: Sequence[ChecksumAddress], deadline: float
    ) -> None:
        for window in self.windows:
            while (now := time.monotonic()) < window.end:
                if self.pending and now >= self.poll_at:
                    self.poll(deadline)
                    now = time.monotonic()
                slot = window.due_slot(now)
                if slot is not None:
                    self.submit(slot, window, recipients, deadline)
                    continue
                wake_at = min(window.next_event(), window.end)
                if self.pending:
                    wake_at = min(wake_at, self.poll_at)
                time.sleep(max(0, wake_at - time.monotonic()))
            window.finish()
        while self.pending and time.monotonic() < deadline:
            time.sleep(max(0, min(self.poll_at, deadline) - time.monotonic()))
            if time.monotonic() < deadline:
                self.poll(deadline)

    def run(
        self, recipients: Sequence[ChecksumAddress], deadline: float
    ) -> tuple[Counts, Counts]:
        self.run_windows(recipients, deadline)
        warmup, measurement = self.windows
        return warmup.counts, measurement.counts


def run_worker(
    url: str,
    senders: list[Sender],
    capacity: int,
    chain_id: int,
    gas_price: int,
    windows: Sequence[Window],
    recipients: Sequence[ChecksumAddress],
    deadline: float,
) -> tuple[Counts, Counts]:
    with Rpc(url) as rpc:
        worker = Worker(rpc, senders, capacity, chain_id, gas_price, windows)
        return worker.run(recipients, deadline)


def summarize(counts: Sequence[Counts], duration: float) -> dict[str, Any]:
    report = {
        key: sum(getattr(count, key) for count in counts)
        for key in vars(counts[0])
        if key != "latencies"
    }
    latencies = sorted(latency for count in counts for latency in count.latencies)
    report["outstanding"] = (
        report["accepted"] - report["finalized"] + report["submission_unknown"]
    )
    report["submitted"] = (
        report["accepted"] + report["rejected"] + report["submission_unknown"]
    )
    report["finalized_ratio"] = (report["finalized"] - report["failed_receipts"]) / max(
        1, report["offered"]
    )
    report["finalized_tps"] = (
        report["finalized_during_window"] / duration if duration else 0
    )
    report["median_finalization_seconds"] = (
        statistics.median(latencies) if latencies else None
    )
    report["p95_finalization_seconds"] = (
        latencies[math.ceil(0.95 * len(latencies)) - 1] if latencies else None
    )
    report["generator_saturated"] = report["skipped_schedule"] > 0
    return report


def evaluate(
    args: argparse.Namespace, measurement: dict[str, Any], warmup: dict[str, Any]
) -> list[str]:
    failures = []
    if measurement["submission_not_sent"] or warmup["submission_not_sent"]:
        failures.append("submission_not_sent")
    if measurement["outstanding"] or warmup["outstanding"]:
        failures.append("finalization_timeout")
    if measurement["failed_receipts"] or warmup["failed_receipts"]:
        failures.append("failed_receipts")
    if measurement["finalized_ratio"] < args.min_finalized_ratio:
        failures.append("min_finalized_ratio")
    if measurement["rejected"] > args.max_rejected:
        failures.append("max_rejected")
    if (
        args.min_finalized_tps is not None
        and measurement["finalized_tps"] < args.min_finalized_tps
    ):
        failures.append("min_finalized_tps")
    p95 = measurement["p95_finalization_seconds"]
    if args.max_p95_seconds is not None and (p95 is None or p95 > args.max_p95_seconds):
        failures.append("max_p95_seconds")
    return failures


def recipient_addresses(seed: int) -> list[ChecksumAddress]:
    return [
        Web3.to_checksum_address(
            hashlib.sha256(f"{seed}:{index}".encode()).digest()[:20].hex()
        )
        for index in range(64)
    ]


def workload(
    args: argparse.Namespace,
    rpc: Rpc,
    chain_id: int,
    senders: list[Sender],
    setup_deadline: float,
    report: dict[str, Any],
) -> None:
    senders = senders[1:]
    if not senders:
        raise WorkloadError(
            "Load and stress require at least one funded sender besides the faucet."
        )
    init_nonces(rpc, senders, setup_deadline)
    random.Random(args.seed).shuffle(senders)
    recipients = recipient_addresses(args.seed)
    workers = min(args.workers, len(senders), args.max_pending)
    report.update(
        duration_seconds=args.duration,
        warmup_seconds=args.warmup,
        timeout_seconds=args.timeout,
        sender_count=len(senders),
        workers=workers,
        max_pending=args.max_pending,
        seed=args.seed,
        rates=args.rates,
        thresholds={
            "min_finalized_ratio": args.min_finalized_ratio,
            "min_finalized_tps": args.min_finalized_tps,
            "max_rejected": args.max_rejected,
            "max_p95_seconds": args.max_p95_seconds,
        },
        results=[],
    )
    first_failed_rate = None
    if args.scenario == "stress":
        report["first_failed_rate"] = None
    with ThreadPoolExecutor(max_workers=workers) as pool:
        for rate in args.rates:
            gas_deadline = time.monotonic() + args.timeout
            gas_price = int(rpc.call("eth_gasPrice", [], gas_deadline), 16)
            cpu_start = time.process_time()
            start = time.monotonic()
            measurement_start = start + args.warmup
            end = measurement_start + args.duration
            deadline = end + args.timeout
            futures = [
                pool.submit(
                    run_worker,
                    args.rpc,
                    senders[index::workers],
                    args.max_pending // workers + (index < args.max_pending % workers),
                    chain_id,
                    gas_price,
                    [
                        Window(start, args.warmup, rate, index, workers),
                        Window(measurement_start, args.duration, rate, index, workers),
                    ],
                    recipients,
                    deadline,
                )
                for index in range(workers)
            ]
            warm_counts, measured_counts = zip(
                *(future.result() for future in futures), strict=True
            )
            elapsed = time.monotonic() - start
            cpu_seconds = time.process_time() - cpu_start
            warmup = summarize(warm_counts, args.warmup)
            measurement = summarize(measured_counts, args.duration)
            drain_seconds = max(0, elapsed - args.warmup - args.duration)
            measurement["finalized_tps_with_drain"] = measurement["finalized"] / (
                args.duration + drain_seconds
            )
            failures = evaluate(args, measurement, warmup)
            pending_cleared = not (measurement["outstanding"] or warmup["outstanding"])
            result = {
                "rate_tps": rate,
                "warmup": warmup,
                "measurement": measurement,
                "pending_cleared": pending_cleared,
                "drain_seconds": drain_seconds,
                "generator_cpu_seconds": cpu_seconds,
                "elapsed_seconds": elapsed,
                "passed": not failures,
                "failures": failures,
            }
            report["results"].append(result)
            if failures and first_failed_rate is None:
                first_failed_rate = rate
                if args.scenario == "stress":
                    report["first_failed_rate"] = rate
            if not pending_cleared:
                break
    report["passed"] = first_failed_rate is None


def parse_args() -> argparse.Namespace:
    parser = argparse.ArgumentParser(description=__doc__, allow_abbrev=False)
    parser.add_argument("scenario", choices=("demo", "load", "stress"))
    parser.add_argument("--rpc", required=True)
    parser.add_argument("--wallets", required=True)
    parser.add_argument("--journal", required=True, type=Path)
    parser.add_argument(
        "--timeout", type=float, default=60, help="Seconds for setup and receipt drain."
    )
    parser.add_argument(
        "--rates", help="Comma-separated integer rates in transactions per second."
    )
    parser.add_argument(
        "--duration", type=float, default=10, help="Measured seconds at each rate."
    )
    parser.add_argument(
        "--warmup",
        type=float,
        default=0,
        help="Warm-up seconds before each measurement.",
    )
    parser.add_argument("--seed", type=int, default=0)
    parser.add_argument("--workers", type=int, default=4)
    parser.add_argument("--max-pending", type=int, default=256)
    parser.add_argument(
        "--min-finalized-ratio",
        type=float,
        default=0.99,
        help="Minimum fraction of offered slots with successful receipts after drain.",
    )
    parser.add_argument(
        "--min-finalized-tps",
        type=float,
        help="Minimum rate of finalized receipts observed during measurement.",
    )
    parser.add_argument("--max-rejected", type=int, default=0)
    parser.add_argument("--max-p95-seconds", type=float)
    args = parser.parse_args()
    default_rates = "1,5,10" if args.scenario == "stress" else "1"
    try:
        args.rates = [int(rate) for rate in (args.rates or default_rates).split(",")]
    except ValueError:
        parser.error("--rates requires a comma-separated list of integers.")
    if any(rate <= 0 for rate in args.rates):
        parser.error("--rates must be positive.")
    if args.scenario == "load" and len(args.rates) != 1:
        parser.error("Load requires one rate.")
    if args.scenario == "stress" and args.rates != sorted(set(args.rates)):
        parser.error("Stress rates must increase.")
    for name in (
        "timeout",
        "duration",
        "warmup",
        "min_finalized_tps",
        "max_p95_seconds",
    ):
        value = getattr(args, name)
        if value is not None and (not math.isfinite(value) or value < 0):
            parser.error(f"--{name.replace('_', '-')} must be finite and nonnegative.")
    if (
        not args.timeout
        or not args.duration
        or args.workers <= 0
        or args.max_pending <= 0
    ):
        parser.error(
            "--timeout, --duration, --workers, and --max-pending must be positive."
        )
    if not 0 <= args.min_finalized_ratio <= 1 or args.max_rejected < 0:
        parser.error(
            "Set --min-finalized-ratio between 0 and 1 and --max-rejected to 0 or more."
        )
    return args


def main() -> int:
    args = parse_args()
    report = {"scenario": args.scenario, "passed": False}
    try:
        deadline = time.monotonic() + args.timeout
        with sender_ownership(args.wallets), Rpc(args.rpc) as rpc:
            args.journal.mkdir(mode=0o700, parents=True, exist_ok=True)
            chain_id, senders = open_wallets(args.wallets, args.journal)
            if int(rpc.call("eth_chainId", [], deadline), 16) != chain_id:
                raise WorkloadError(
                    "RPC chain ID does not match the sender wallet file."
                )
            report["chain_id"] = chain_id
            is_demo = args.scenario == "demo"
            reconcile_other_journals(
                rpc,
                args.wallets,
                senders[:1] if is_demo else senders[1:],
                deadline,
                check_readiness=is_demo,
            )
            if is_demo:
                gas_price = int(rpc.call("eth_gasPrice", [], deadline), 16)
                report.update(
                    demo(rpc, senders[0], chain_id, gas_price, args.seed, deadline),
                    passed=True,
                )
            else:
                workload(args, rpc, chain_id, senders, deadline, report)
    except WorkloadError as error:
        report["error"] = str(error)
    except Exception as error:
        report["error"] = f"Unexpected workload error ({type(error).__name__})."
    print(json.dumps(report, sort_keys=True, allow_nan=False))
    return 0 if report["passed"] else 1


if __name__ == "__main__":
    raise SystemExit(main())
