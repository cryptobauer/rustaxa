"""Forward the validator dashboard and generate payments for the Compose demo."""

import argparse
import asyncio
import fcntl
import json
import math
import os
import signal
import sys
import time
from collections.abc import Sequence
from contextlib import ExitStack, suppress
from pathlib import Path
from threading import Event

from eth_account.datastructures import SignedTransaction
from web3 import Web3

from simulations.framework.compose_init import atomic_write
from simulations.framework.compose_node import (
    READINESS_LOCK_FILE,
    READY_SUCCESS_FILE,
    demo_stopping,
    read_init_marker,
    read_success_marker,
    signal_demo_stop,
)
from simulations.workloads.simulation_workload import (
    BATCH_SIZE,
    POLL_SECONDS,
    RPC_SECONDS,
    KnownTransaction,
    RejectedTransaction,
    Rpc,
    Sender,
    Submission,
    WorkloadError,
    open_wallets,
    recipient_addresses,
    reconcile_other_journals,
    save_submission,
    sender_ownership,
    sign,
)

DASHBOARD_RPC = "http://rpc-node-0:7777"
STORAGE = Path("/storage")
WALLETS = STORAGE / "run/inputs/senders.json"
JOURNAL = STORAGE / "run/dashboard-workload"
PAYMENT_RECIPIENT = recipient_addresses(0)[0]
RETRY_SECONDS = 5.0
UPSTREAM_GRACE_SECONDS = 3.0


async def copy_stream(
    source: asyncio.StreamReader, destination: asyncio.StreamWriter
) -> None:
    while data := await source.read(64 * 1024):
        destination.write(data)
        await destination.drain()
    destination.write_eof()
    await destination.drain()


async def forward(
    client: asyncio.StreamReader,
    client_writer: asyncio.StreamWriter,
    upstream_port: int,
) -> None:
    writers = [client_writer]
    try:
        upstream, upstream_writer = await asyncio.open_connection(
            "127.0.0.1", upstream_port
        )
        writers.append(upstream_writer)
        copies = [
            asyncio.create_task(copy_stream(client, upstream_writer)),
            asyncio.create_task(copy_stream(upstream, client_writer)),
        ]
        try:
            await asyncio.gather(*copies)
        finally:
            for task in copies:
                task.cancel()
            await asyncio.gather(*copies, return_exceptions=True)
    except OSError:
        pass
    finally:
        for writer in writers:
            writer.close()
        for writer in writers:
            with suppress(OSError):
                await writer.wait_closed()


async def monitor_upstream(
    upstream_port: int,
    startup_timeout: float,
    stop: asyncio.Event,
    started_ns: int | None = None,
) -> None:
    def stopping() -> bool:
        return stop.is_set() or (
            started_ns is not None and demo_stopping(STORAGE, started_ns)
        )

    loop = asyncio.get_running_loop()
    deadline = loop.time() + startup_timeout
    started = False
    unavailable_since = None
    while not stopping():
        probe_timeout = (
            POLL_SECONDS if started else min(POLL_SECONDS, deadline - loop.time())
        )
        if probe_timeout <= 0:
            if stopping():
                return
            raise WorkloadError("Timed out waiting for the validator dashboard.")
        try:
            _, writer = await asyncio.wait_for(
                asyncio.open_connection("127.0.0.1", upstream_port), probe_timeout
            )
        except (OSError, asyncio.TimeoutError):
            if started:
                now = loop.time()
                if unavailable_since is None:
                    unavailable_since = now
                elif now - unavailable_since >= UPSTREAM_GRACE_SECONDS:
                    if stopping():
                        return
                    raise WorkloadError(
                        "Validator dashboard became unavailable."
                    ) from None
        else:
            writer.close()
            started = True
            unavailable_since = None
        pause = (
            POLL_SECONDS
            if started
            else max(0, min(POLL_SECONDS, deadline - loop.time()))
        )
        with suppress(asyncio.TimeoutError):
            await asyncio.wait_for(stop.wait(), pause)


async def serve_relay(
    stop: asyncio.Event,
    startup_timeout: float,
    upstream_port: int,
    listen_port: int,
    started_ns: int | None = None,
) -> None:
    clients: dict[asyncio.Task[None], asyncio.StreamWriter] = {}
    closing = False

    def handle(client: asyncio.StreamReader, writer: asyncio.StreamWriter) -> None:
        if closing:
            writer.close()
            return
        task = asyncio.create_task(forward(client, writer, upstream_port))
        clients[task] = writer
        task.add_done_callback(lambda finished: clients.pop(finished, None))

    server = await asyncio.start_server(handle, "0.0.0.0", listen_port)
    try:
        await monitor_upstream(upstream_port, startup_timeout, stop, started_ns)
    finally:
        closing = True
        server.close()
        for task, writer in clients.items():
            writer.close()
            task.cancel()
        await asyncio.gather(*clients, return_exceptions=True)
        await server.wait_closed()


async def relay(startup_timeout: float) -> None:
    stop = asyncio.Event()
    loop = asyncio.get_running_loop()
    for signum in (signal.SIGINT, signal.SIGTERM):
        loop.add_signal_handler(signum, stop.set)
    await serve_relay(stop, startup_timeout, 8080, 8081, time.time_ns())
    with suppress(OSError):
        signal_demo_stop(STORAGE)


def activity_stopping(stop: Event, started_ns: int | None) -> bool:
    return stop.is_set() or (
        started_ns is not None and demo_stopping(STORAGE, started_ns)
    )


class Payment(Submission):
    gas_price: int


class PaymentRecordError(WorkloadError):
    """A stored dashboard payment cannot be resumed."""


def load_payment(sender: Sender) -> Payment | None:
    try:
        saved = json.loads(sender.journal.read_text())
        if (
            not isinstance(saved, dict)
            or type(saved.get("nonce")) is not int
            or saved["nonce"] < 0
            or not isinstance(saved.get("hash"), str)
            or type(saved.get("gas_price")) is not int
            or saved["gas_price"] < 0
        ):
            raise ValueError
        return {
            "nonce": saved["nonce"],
            "hash": saved["hash"],
            "gas_price": saved["gas_price"],
        }
    except FileNotFoundError:
        return None
    except (OSError, ValueError):
        raise PaymentRecordError("Cannot read a dashboard payment record.") from None


class Activity:
    def __init__(self, rpc: Rpc, chain_id: int, senders: list[Sender]) -> None:
        self.rpc = rpc
        self.chain_id = chain_id
        self.senders = senders
        self.pending: dict[Path, Payment] = {}
        self.retry_at: dict[Path, float] = {}
        self.next_sender = 0

    def restore(self, deadline: float = math.inf) -> None:
        for start in range(0, len(self.senders), BATCH_SIZE):
            group = self.senders[start : start + BATCH_SIZE]
            nonces = self.rpc.batch(
                "eth_getTransactionCount",
                [[sender.account.address, "latest"] for sender in group],
                min(deadline, time.monotonic() + RPC_SECONDS),
            )
            for sender, nonce in zip(group, nonces, strict=True):
                sender.nonce = int(nonce, 16)
                payment = load_payment(sender)
                if payment is None:
                    continue
                if sender.nonce < payment["nonce"]:
                    raise PaymentRecordError(
                        "A dashboard payment record is ahead of the chain."
                    )
                if sender.nonce > payment["nonce"]:
                    save_submission(sender, None)
                else:
                    self.pending[sender.journal] = payment
                    self.retry_at[sender.journal] = 0.0

    def transmit(
        self,
        sender: Sender,
        payment: Payment,
        signed: SignedTransaction,
        *,
        first_attempt: bool = False,
    ) -> None:
        if Web3.to_hex(signed.hash) != payment["hash"]:
            raise WorkloadError("Cannot reproduce the recorded dashboard payment.")
        self.retry_at[sender.journal] = time.monotonic() + RETRY_SECONDS
        try:
            result = self.rpc.call(
                "eth_sendRawTransaction",
                [Web3.to_hex(signed.raw_transaction)],
                time.monotonic() + RPC_SECONDS,
            )
        except KnownTransaction:
            return
        except RejectedTransaction:
            if first_attempt:
                save_submission(sender, None)
                del self.pending[sender.journal]
                del self.retry_at[sender.journal]
                raise WorkloadError(
                    "The validator rejected the dashboard payment."
                ) from None
            raise WorkloadError(
                "The validator rejected a dashboard payment retry. "
                "The earlier submission is still pending reconciliation."
            ) from None
        except WorkloadError:
            # An RPC error can also mean the validator already has this payment.
            return
        if result != payment["hash"]:
            raise WorkloadError("The node returned an unexpected transaction hash.")

    def offer(self, gas_price: int) -> None:
        for _ in self.senders:
            sender = self.senders[self.next_sender]
            self.next_sender = (self.next_sender + 1) % len(self.senders)
            if sender.journal in self.pending:
                continue
            signed = sign(sender, PAYMENT_RECIPIENT, self.chain_id, gas_price)
            payment: Payment = {
                "nonce": sender.nonce,
                "hash": Web3.to_hex(signed.hash),
                "gas_price": gas_price,
            }
            # Record enough to reproduce the same signed transaction after an interruption.
            save_submission(sender, payment)
            self.pending[sender.journal] = payment
            self.transmit(sender, payment, signed, first_attempt=True)
            return

    def poll(self, stop: Event, started_ns: int | None = None) -> None:
        senders = [sender for sender in self.senders if sender.journal in self.pending]
        for start in range(0, len(senders), BATCH_SIZE):
            if activity_stopping(stop, started_ns):
                return
            group = senders[start : start + BATCH_SIZE]
            payments = [self.pending[sender.journal] for sender in group]
            try:
                receipts = self.rpc.batch(
                    "eth_getTransactionReceipt",
                    [[payment["hash"]] for payment in payments],
                    time.monotonic() + RPC_SECONDS,
                )
            except WorkloadError:
                return
            for sender, payment, receipt in zip(group, payments, receipts, strict=True):
                if activity_stopping(stop, started_ns):
                    return
                if receipt is None:
                    if time.monotonic() >= self.retry_at[sender.journal]:
                        signed = sign(
                            sender,
                            PAYMENT_RECIPIENT,
                            self.chain_id,
                            payment["gas_price"],
                        )
                        self.transmit(sender, payment, signed)
                    continue
                if (
                    receipt["transactionHash"] != payment["hash"]
                    or int(receipt["status"], 16) != 1
                ):
                    raise WorkloadError(
                        "The receipt did not confirm the dashboard payment."
                    )
                sender.nonce += 1
                save_submission(sender, None)
                del self.pending[sender.journal]
                del self.retry_at[sender.journal]

    def run(
        self, interval: float, gas_price: int, stop: Event, started_ns: int
    ) -> None:
        next_send = next_poll = time.monotonic()
        while not activity_stopping(stop, started_ns):
            now = time.monotonic()
            if now >= next_poll:
                self.poll(stop, started_ns)
                next_poll = time.monotonic() + POLL_SECONDS
            if time.monotonic() >= next_send and not activity_stopping(
                stop, started_ns
            ):
                next_send = time.monotonic() + interval
                self.offer(gas_price)
            stop.wait(max(0, min(next_send, next_poll) - time.monotonic()))


def readiness_launch(storage: Path) -> bytes | None:
    with suppress(FileNotFoundError):
        launch = read_init_marker(storage)
        if launch is not None and launch == read_success_marker(
            storage / READY_SUCCESS_FILE
        ) == read_init_marker(storage):
            return launch
    return None


def wait_readiness(
    storage: Path,
    deadline: float,
    stop: Event,
    consumed: bytes | None = None,
    *,
    started_ns: int | None = None,
) -> bytes | None:
    while not activity_stopping(stop, started_ns):
        remaining = deadline - time.monotonic()
        if remaining <= 0:
            raise WorkloadError(
                "Timed out waiting for the dashboard network readiness check."
            )
        launch = readiness_launch(storage)
        if launch is not None and launch != consumed:
            return launch
        stop.wait(min(POLL_SECONDS, remaining))
    return None


def prepare_activity(rpc: Rpc, deadline: float) -> tuple[Activity, int] | None:
    chain_id, senders = open_wallets(str(WALLETS), JOURNAL)
    rpc_deadline = min(deadline, time.monotonic() + RPC_SECONDS)
    try:
        actual_chain = int(rpc.call("eth_chainId", [], rpc_deadline), 16)
    except WorkloadError:
        return None
    if actual_chain != chain_id:
        raise WorkloadError("RPC chain ID does not match the sender wallet file.")
    # The readiness job uses the first wallet.
    accounts = senders[1:] or senders
    reconcile_other_journals(rpc, WALLETS, accounts, deadline)
    try:
        gas_price = int(rpc.call("eth_gasPrice", [], rpc_deadline), 16)
        activity = Activity(rpc, chain_id, accounts)
        activity.restore(deadline)
    except PaymentRecordError:
        raise
    except WorkloadError:
        return None
    return activity, gas_price


def try_activity_ownership(resources: ExitStack) -> bool:
    # Take the locks in the same order as readiness. It can still hold the
    # senders just after it publishes success.
    with (WALLETS.parent.parent / READINESS_LOCK_FILE).open("a") as lock:
        try:
            fcntl.flock(lock, fcntl.LOCK_SH | fcntl.LOCK_NB)
        except BlockingIOError:
            return False
        resources.enter_context(sender_ownership(WALLETS))
        return True


def run_activity(
    interval: float, dashboard_port: int, timeout: float, stop: Event, started_ns: int
) -> None:
    deadline = time.monotonic() + timeout
    consumed_path = JOURNAL / ".activity-launch"
    while not activity_stopping(stop, started_ns):
        launch = wait_readiness(
            STORAGE,
            deadline,
            stop,
            read_success_marker(consumed_path),
            started_ns=started_ns,
        )
        if launch is None:
            return
        with ExitStack() as resources:
            if try_activity_ownership(resources):
                if activity_stopping(stop, started_ns):
                    return
                if (
                    readiness_launch(STORAGE) != launch
                    or read_success_marker(consumed_path) == launch
                    or time.monotonic() >= deadline
                ):
                    continue
                JOURNAL.mkdir(mode=0o700, parents=True, exist_ok=True)
                rpc = resources.enter_context(Rpc(DASHBOARD_RPC))
                startup = prepare_activity(rpc, deadline)
                if startup is not None:
                    if activity_stopping(stop, started_ns):
                        return
                    if (
                        readiness_launch(STORAGE) != launch
                        or time.monotonic() >= deadline
                    ):
                        continue
                    activity, gas_price = startup
                    atomic_write(consumed_path, launch.decode("ascii"))
                    if not activity_stopping(stop, started_ns):
                        print(
                            f"Open http://127.0.0.1:{dashboard_port} in a browser.",
                            flush=True,
                        )
                    activity.run(interval, gas_price, stop, started_ns)
                    return
        stop.wait(min(POLL_SECONDS, max(0, deadline - time.monotonic())))


def main(argv: Sequence[str] | None = None) -> int:
    started_ns = time.time_ns()
    parser = argparse.ArgumentParser(description=__doc__, allow_abbrev=False)
    parser.add_argument("command", choices=("relay", "activity"))
    args = parser.parse_args(argv)
    try:
        timeout = float(os.environ.get("RUSTAXA_TIMEOUT", "90"))
        if not math.isfinite(timeout) or timeout <= 0:
            raise ValueError
    except ValueError:
        parser.error("RUSTAXA_TIMEOUT must be finite and positive.")
    if args.command == "relay":
        try:
            asyncio.run(relay(timeout))
        except WorkloadError as error:
            print(error, file=sys.stderr)
            return 1
        return 0

    try:
        rate = int(os.environ.get("RUSTAXA_TPS", "1"))
        if rate < 1:
            raise ValueError
        interval = 1 / rate
    except (ValueError, OverflowError):
        parser.error("RUSTAXA_TPS must be a positive integer.")
    try:
        dashboard_port = int(os.environ.get("RUSTAXA_DASHBOARD_PORT", "8080"))
        if not 1 <= dashboard_port <= 65535:
            raise ValueError
    except ValueError:
        parser.error("RUSTAXA_DASHBOARD_PORT must be between 1 and 65535.")
    stop = Event()
    for signum in (signal.SIGINT, signal.SIGTERM):
        signal.signal(signum, lambda *_: stop.set())
    try:
        run_activity(interval, dashboard_port, timeout, stop, started_ns)
    except WorkloadError as error:
        print(error, file=sys.stderr)
        return 1
    except Exception as error:
        print(f"Dashboard activity failed ({type(error).__name__}).", file=sys.stderr)
        return 1
    finally:
        if stop.is_set():
            with suppress(OSError):
                signal_demo_stop(STORAGE)
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
