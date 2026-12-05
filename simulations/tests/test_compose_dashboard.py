"""Check the dashboard relay and payment journal."""

import asyncio
import json
import os
import signal
import socket
import time
from collections.abc import Callable, Sequence
from contextlib import nullcontext
from pathlib import Path
from threading import Event
from types import FrameType
from typing import Any

import pytest
from eth_account import Account

from simulations.framework import compose_dashboard
from simulations.framework.compose_dashboard import (
    Activity,
    forward,
    main,
    monitor_upstream,
    relay,
    run_activity,
    serve_relay,
    wait_readiness,
)
from simulations.framework.compose_node import (
    DEMO_STOP_FILE,
    INIT_SUCCESS_FILE,
    READY_SUCCESS_FILE,
    signal_demo_stop,
)
from simulations.tests.test_simulation import rpc_server
from simulations.workloads.simulation_workload import Rpc, Sender, WorkloadError


def test_relay_forwards_both_directions_after_client_half_close() -> None:
    request = b"request\n" * 16_384
    response = b"response\n" * 16_384

    async def upstream(
        reader: asyncio.StreamReader, writer: asyncio.StreamWriter
    ) -> None:
        assert await reader.read() == request
        writer.write(response)
        await writer.drain()
        writer.close()
        await writer.wait_closed()

    async def check() -> None:
        async with await asyncio.start_server(upstream, "127.0.0.1", 0) as target:
            target_port = target.sockets[0].getsockname()[1]

            async def handle(
                reader: asyncio.StreamReader, writer: asyncio.StreamWriter
            ) -> None:
                await forward(reader, writer, target_port)

            async with await asyncio.start_server(handle, "127.0.0.1", 0) as relay:
                port = relay.sockets[0].getsockname()[1]
                reader, writer = await asyncio.open_connection("127.0.0.1", port)
                try:
                    writer.write(request)
                    await writer.drain()
                    writer.write_eof()
                    assert await reader.read() == response
                finally:
                    writer.close()
                    await writer.wait_closed()

    asyncio.run(asyncio.wait_for(check(), timeout=5))


def test_relay_shutdown_closes_an_idle_forwarded_client(
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    async def upstream(
        reader: asyncio.StreamReader, writer: asyncio.StreamWriter
    ) -> None:
        try:
            if data := await reader.read(1):
                writer.write(data)
                await writer.drain()
                await reader.read()
        finally:
            writer.close()
            await writer.wait_closed()

    async def check() -> None:
        stop = asyncio.Event()
        bound: asyncio.Future[int] = asyncio.get_running_loop().create_future()
        start_server = asyncio.start_server

        async def start_relay_server(
            handler: Callable[[asyncio.StreamReader, asyncio.StreamWriter], None],
            address: str,
            port: int,
        ) -> asyncio.Server:
            server = await start_server(handler, "127.0.0.1", port)
            bound.set_result(server.sockets[0].getsockname()[1])
            return server

        async with await start_server(upstream, "127.0.0.1", 0) as target:
            monkeypatch.setattr(asyncio, "start_server", start_relay_server)
            upstream_port = target.sockets[0].getsockname()[1]
            relay = asyncio.create_task(serve_relay(stop, 1, upstream_port, 0))
            reader, writer = await asyncio.open_connection("127.0.0.1", await bound)
            try:
                writer.write(b"a")
                await writer.drain()
                assert await reader.readexactly(1) == b"a"
                stop.set()
                await relay
                assert await reader.read() == b""
            finally:
                stop.set()
                writer.close()
                await writer.wait_closed()

    asyncio.run(asyncio.wait_for(check(), timeout=5))


def test_relay_fails_if_validator_dashboard_never_listens() -> None:
    async def check(port: int) -> None:
        stop = asyncio.Event()
        with pytest.raises(WorkloadError, match="Timed out waiting for the validator"):
            await monitor_upstream(port, 0.05, stop)
        asyncio.get_running_loop().call_soon(stop.set)
        await monitor_upstream(port, 1, stop)

    with socket.socket() as target:
        target.bind(("127.0.0.1", 0))
        asyncio.run(asyncio.wait_for(check(target.getsockname()[1]), timeout=5))


def test_relay_publishes_stop_only_after_a_successful_exit(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    monkeypatch.setattr(compose_dashboard, "STORAGE", tmp_path)
    marker = tmp_path / DEMO_STOP_FILE
    fail_startup = False

    async def serve(
        stop: asyncio.Event,
        timeout: float,
        upstream_port: int,
        listen_port: int,
        started_ns: int | None = None,
    ) -> None:
        if fail_startup:
            raise WorkloadError("Dashboard was unavailable.")

    monkeypatch.setattr(compose_dashboard, "serve_relay", serve)
    asyncio.run(relay(1))
    assert marker.is_file()
    marker.unlink()
    fail_startup = True
    with pytest.raises(WorkloadError, match="Dashboard was unavailable"):
        asyncio.run(relay(1))
    assert not marker.exists()


def test_relay_exits_after_sustained_validator_loss(
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    grace = 0.2
    monkeypatch.setattr(compose_dashboard, "UPSTREAM_GRACE_SECONDS", grace)
    monkeypatch.setattr(compose_dashboard, "POLL_SECONDS", 0.01)

    async def check() -> None:
        accepted = asyncio.Event()
        refused = asyncio.Event()
        open_connection = asyncio.open_connection

        async def track_connection(
            host: str, port: int
        ) -> tuple[asyncio.StreamReader, asyncio.StreamWriter]:
            try:
                return await open_connection(host, port)
            except OSError:
                refused.set()
                raise

        def upstream(
            reader: asyncio.StreamReader, writer: asyncio.StreamWriter
        ) -> None:
            accepted.set()
            writer.close()

        monkeypatch.setattr(asyncio, "open_connection", track_connection)
        async with await asyncio.start_server(upstream, "127.0.0.1", 0) as target:
            port = target.sockets[0].getsockname()[1]
            monitor = asyncio.create_task(monitor_upstream(port, 1, asyncio.Event()))
            await accepted.wait()

        await refused.wait()
        refused.clear()
        accepted.clear()
        async with await asyncio.start_server(upstream, "127.0.0.1", port):
            await accepted.wait()
            await asyncio.sleep(grace)

        await refused.wait()
        assert not monitor.done()
        with pytest.raises(
            WorkloadError, match="Validator dashboard became unavailable"
        ):
            await monitor

    asyncio.run(asyncio.wait_for(check(), timeout=5))


class PaymentRpc(Rpc):
    def __init__(self) -> None:
        self.sent: list[object] = []
        self.nonce = 0
        self.payment_hash: str | None = None
        self.lose_reply = False

    def call(self, method: str, params: Sequence[object], deadline: float) -> str:
        assert method == "eth_sendRawTransaction"
        self.sent.append(params[0])
        if self.lose_reply:
            raise WorkloadError("No valid reply for eth_sendRawTransaction.")
        assert self.payment_hash is not None
        return self.payment_hash

    def batch(
        self, method: str, arguments: Sequence[Sequence[object]], deadline: float
    ) -> list[Any]:
        if method == "eth_getTransactionCount":
            return [hex(self.nonce) for _ in arguments]
        assert method == "eth_getTransactionReceipt"
        if self.nonce > 0:
            return [{"transactionHash": self.payment_hash, "status": "0x1"}]
        return [None for _ in arguments]


def test_activity_reuses_recorded_payment_after_uncertain_submission(
    tmp_path: Path,
) -> None:
    wallet = Account.from_key(b"\x01" * 32)
    journal = tmp_path / "payment.json"
    rpc = PaymentRpc()
    original = Activity(rpc, 501, [Sender(wallet, journal)])
    original.restore()
    rpc.lose_reply = True
    original.offer(1)
    record = json.loads(journal.read_text())
    assert record == {"nonce": 0, "hash": record["hash"], "gas_price": 1}
    original.offer(2)
    assert len(rpc.sent) == 1

    rpc.lose_reply = False
    rpc.payment_hash = record["hash"]
    restarted = Activity(rpc, 501, [Sender(wallet, journal)])
    restarted.restore()
    restarted.poll(Event())
    assert rpc.sent == [rpc.sent[0], rpc.sent[0]]
    assert json.loads(journal.read_text()) == record

    rpc.nonce = 1
    restarted.poll(Event())
    assert not journal.exists()
    rpc.lose_reply = True
    restarted.offer(2)
    next_payment = json.loads(journal.read_text())
    assert next_payment["nonce"] == 1
    assert next_payment["gas_price"] == 2
    assert next_payment["hash"] != record["hash"]

    rpc.nonce = 2
    completed = Activity(rpc, 501, [Sender(wallet, journal)])
    completed.restore()
    assert not journal.exists()
    assert len(rpc.sent) == 3


def test_activity_rejects_invalid_rate(
    monkeypatch: pytest.MonkeyPatch, capsys: pytest.CaptureFixture[str]
) -> None:
    monkeypatch.setenv("RUSTAXA_TPS", "0")
    with pytest.raises(SystemExit) as result:
        main(["activity"])
    assert result.value.code == 2
    assert "RUSTAXA_TPS must be a positive integer" in capsys.readouterr().err


@pytest.mark.parametrize("signum", [signal.SIGINT, signal.SIGTERM])
def test_activity_publishes_stop_after_a_signal(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch, signum: signal.Signals
) -> None:
    handlers: dict[
        signal.Signals, Callable[[signal.Signals, FrameType | None], None]
    ] = {}
    monkeypatch.setattr(compose_dashboard, "STORAGE", tmp_path)
    monkeypatch.setattr(signal, "signal", handlers.__setitem__)

    def run(
        interval: float, port: int, timeout: float, stop: Event, started_ns: int
    ) -> None:
        handlers[signum](signum, None)
        assert stop.is_set()

    monkeypatch.setattr(compose_dashboard, "run_activity", run)
    assert main(["activity"]) == 0
    assert (tmp_path / DEMO_STOP_FILE).is_file()


def test_activity_stops_after_a_node_publishes_a_current_marker(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    monkeypatch.setattr(compose_dashboard, "STORAGE", tmp_path)
    stop = Event()
    started_ns = time.time_ns() - 1_000_000_000
    marker = tmp_path / DEMO_STOP_FILE
    marker.touch()
    os.utime(marker, ns=(started_ns - 1, started_ns - 1))
    payments: list[int] = []
    activity = Activity(PaymentRpc(), 501, [])

    def offer(gas_price: int) -> None:
        payments.append(gas_price)
        signal_demo_stop(tmp_path)
        if len(payments) > 1:
            stop.set()

    monkeypatch.setattr(activity, "offer", offer)
    activity.run(0, 1, stop, started_ns)
    assert payments == [1]
    assert not stop.is_set()
    assert (
        wait_readiness(tmp_path, time.monotonic() + 1, stop, started_ns=started_ns)
        is None
    )


def test_activity_waits_for_readiness_in_the_same_launch(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    stop = Event()
    init = tmp_path / INIT_SUCCESS_FILE
    ready = tmp_path / READY_SUCCESS_FILE
    launch = b"1" * 32 + b"\n"
    prior_launch = b"2" * 32 + b"\n"
    updates = iter(
        (
            (init, b""),
            (ready, b""),
            (init, launch),
            (ready, prior_launch),
            (ready, launch),
        )
    )

    def update_marker(timeout: float) -> bool:
        path, content = next(updates)
        path.write_bytes(content)
        return False

    monkeypatch.setattr(stop, "wait", update_marker)
    assert wait_readiness(tmp_path, time.monotonic() + 1, stop) == launch
    assert next(updates, None) is None


def test_activity_stops_waiting_on_timeout_or_shutdown(tmp_path: Path) -> None:
    stop = Event()
    with pytest.raises(WorkloadError, match="Timed out waiting"):
        wait_readiness(tmp_path, 0, stop)
    stop.set()
    assert not wait_readiness(tmp_path, time.monotonic() + 1, stop)


def test_activity_startup_retries_and_only_consumes_the_current_launch(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    init = tmp_path / INIT_SUCCESS_FILE
    ready = tmp_path / READY_SUCCESS_FILE
    first = b"1" * 32 + b"\n"
    second = b"2" * 32 + b"\n"
    init.write_bytes(first)
    ready.write_bytes(first)
    wallet = Account.from_key(b"\x01" * 32)
    monkeypatch.setattr(compose_dashboard, "STORAGE", tmp_path)
    wallets = tmp_path / "inputs" / "senders.json"
    wallets.parent.mkdir()
    monkeypatch.setattr(compose_dashboard, "WALLETS", wallets)
    monkeypatch.setattr(compose_dashboard, "JOURNAL", tmp_path)
    monkeypatch.setattr(compose_dashboard, "POLL_SECONDS", 0.01)
    monkeypatch.setattr(Activity, "run", lambda *_: None)
    monkeypatch.setattr(
        compose_dashboard,
        "open_wallets",
        lambda *_: (501, [Sender(wallet, tmp_path / "payment.json")]),
    )

    class StartupRpc(PaymentRpc):
        chain_checks = 0
        wrong_chain = False

        def call(self, method: str, params: Sequence[object], deadline: float) -> str:
            if method == "eth_chainId":
                self.chain_checks += 1
                if self.chain_checks == 1:
                    raise WorkloadError("RPC is not ready.")
                return hex(502 if self.wrong_chain else 501)
            assert method == "eth_gasPrice"
            init.write_bytes(second)
            ready.write_bytes(second)
            return "0x1"

    rpc = StartupRpc()
    monkeypatch.setattr(compose_dashboard, "Rpc", lambda _: nullcontext(rpc))
    run_activity(1, 8080, 1, Event(), time.time_ns())
    assert rpc.chain_checks == 3
    assert (tmp_path / ".activity-launch").read_bytes() == second
    with pytest.raises(WorkloadError, match="Timed out waiting"):
        run_activity(1, 8080, 0.05, Event(), time.time_ns())
    assert rpc.chain_checks == 3

    init.write_bytes(first)
    ready.write_bytes(first)
    rpc.wrong_chain = True
    with pytest.raises(WorkloadError, match="chain ID does not match"):
        run_activity(1, 8080, 1, Event(), time.time_ns())
    assert rpc.chain_checks == 4


@pytest.mark.parametrize(
    "reason",
    [
        "Transaction already in transactions pool",
        "Transaction already finalized in period7",
    ],
)
def test_duplicate_retry_waits_for_the_finalized_receipt(
    tmp_path: Path, reason: str
) -> None:
    sender = Sender(Account.create(), tmp_path / "payment.json")
    submissions = 0
    finalized = False

    def reply(call: dict[str, Any]) -> dict[str, Any]:
        nonlocal submissions
        result: Any = None
        if call["method"] == "eth_sendRawTransaction":
            submissions += 1
            if submissions == 1:
                result = json.loads(sender.journal.read_text())["hash"]
            else:
                return {
                    "id": call["id"],
                    "error": {
                        "message": f"Transaction is rejected.\nRLP: omitted\nReason: {reason}"
                    },
                }
        else:
            assert call["method"] == "eth_getTransactionReceipt"
            if finalized:
                result = {"transactionHash": call["params"][0], "status": "0x1"}
        return {"id": call["id"], "result": result}

    with rpc_server(reply) as url, Rpc(url) as rpc:
        activity = Activity(rpc, 501, [sender])
        activity.offer(1)
        record = sender.journal.read_bytes()
        activity.retry_at[sender.journal] = 0
        activity.poll(Event())
        assert sender.journal.read_bytes() == record
        assert submissions == 2
        finalized = True
        activity.poll(Event())
        assert sender.nonce == 1
        assert not sender.journal.exists()


@pytest.mark.parametrize("ambiguous", [False, True])
def test_rejection_exits_and_preserves_only_ambiguous_payments(
    tmp_path: Path, ambiguous: bool
) -> None:
    from simulations.workloads.simulation_workload import RejectedTransaction

    class RejectingRpc(PaymentRpc):
        def call(self, method: str, params: Sequence[object], deadline: float) -> str:
            self.sent.append(params[0])
            if ambiguous and len(self.sent) == 1:
                raise WorkloadError("No valid reply for eth_sendRawTransaction.")
            raise RejectedTransaction("The validator rejected the transaction.")

    rpc = RejectingRpc()
    sender = Sender(Account.create(), tmp_path / "payment.json")
    activity = Activity(rpc, 501, [sender])
    activity.restore()
    if ambiguous:
        activity.offer(1)
        record = sender.journal.read_bytes()
        activity.retry_at[sender.journal] = 0
        with pytest.raises(WorkloadError, match="dashboard payment"):
            activity.poll(Event())
        assert sender.journal.read_bytes() == record
        assert rpc.sent == [rpc.sent[0], rpc.sent[0]]
        rpc.nonce = 1
        rpc.payment_hash = json.loads(record)["hash"]
        activity.poll(Event())
        assert sender.nonce == 1
    else:
        with pytest.raises(WorkloadError, match="dashboard payment"):
            activity.offer(1)
        assert sender.nonce == 0
        assert len(rpc.sent) == 1
    assert not sender.journal.exists()
    assert not activity.pending


def test_activity_reports_definitive_rejection_as_failure(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch, capsys: pytest.CaptureFixture[str]
) -> None:
    from simulations.workloads.simulation_workload import RejectedTransaction

    class RejectingRpc(PaymentRpc):
        def call(self, method: str, params: Sequence[object], deadline: float) -> str:
            self.sent.append(params[0])
            raise RejectedTransaction("response including signed payload")

    rpc = RejectingRpc()
    sender = Sender(Account.create(), tmp_path / "payment.json")

    def run(
        interval: float, port: int, timeout: float, stop: Event, started_ns: int
    ) -> None:
        activity = Activity(rpc, 501, [sender])
        activity.run(interval, 1, stop, started_ns)

    monkeypatch.setattr(compose_dashboard, "STORAGE", tmp_path)
    monkeypatch.setattr(compose_dashboard, "run_activity", run)
    assert main(["activity"]) == 1
    diagnostic = capsys.readouterr().err
    assert diagnostic == "The validator rejected the dashboard payment.\n"
    assert not sender.journal.exists()
    assert len(rpc.sent) == 1
