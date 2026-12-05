"""Exercise adaptive discovery through the signed-transfer driver."""

from collections.abc import Sequence
from pathlib import Path
from typing import Any

import pytest
from eth_account._utils.legacy_transactions import Transaction
from hexbytes import HexBytes

from simulations.tests.test_transfer_scenarios import (
    FakeRpc,
    fake_network,
    run_scenario,
)
from simulations.workloads import (
    adaptive_measurements,
    adaptive_transfers,
    simulation_workload,
)
from simulations.workloads.adaptive_transfers import AdaptiveWorker

# Register the shared wallet, RPC and clock fixture in this module.
__all__ = ["fake_network"]


@pytest.fixture
def adaptive_network(
    fake_network: tuple[FakeRpc, Path, Path], monkeypatch: pytest.MonkeyPatch
) -> tuple[FakeRpc, Path, Path]:
    fake, _, _ = fake_network
    monkeypatch.setattr(adaptive_transfers, "time", simulation_workload.time)
    monkeypatch.setattr(adaptive_measurements, "time", simulation_workload.time)
    monkeypatch.setattr(adaptive_transfers, "Rpc", lambda _: fake)
    nonces: list[int] = []
    original_call = fake.call
    original_batch = fake.batch

    def block(tag: str) -> dict[str, Any]:
        # Finalized blocks are a prefix, including an empty block at height 0.
        transactions: list[str] = []
        for tx_hash, (available, _) in fake.accepted.items():
            if available > fake.clock.now:
                break
            transactions.append(tx_hash)
        height = len(transactions) if tag == "finalized" else int(tag, 16)
        return {
            "number": hex(height),
            "hash": f"0x{height:064x}",
            "parentHash": f"0x{max(0, height - 1):064x}",
            "transactions": transactions[height - 1 : height] if height else [],
        }

    def call(method: str, params: Sequence[str], deadline: float) -> Any:
        if method == "eth_getBlockByNumber":
            return block(params[0])
        if method == "eth_sendRawTransaction":
            nonce = Transaction.from_bytes(HexBytes(params[0])).nonce
            assert nonce == len(nonces)
            nonces.append(nonce)
            # A separate open file description cannot take the production lock.
            with (
                pytest.raises(
                    simulation_workload.WorkloadError, match="owns this project"
                ),
                simulation_workload.sender_ownership(fake_network[1]),
            ):
                pytest.fail("Another runner acquired the sender lock")
        return original_call(method, params, deadline)

    def batch(
        method: str, params: Sequence[Sequence[str]], deadline: float
    ) -> list[Any]:
        if method == "eth_getBlockByNumber":
            return [block(args[0]) for args in params]
        return original_batch(method, params, deadline)

    monkeypatch.setattr(fake, "call", call)
    monkeypatch.setattr(fake, "batch", batch)
    return fake_network


def discover(network: tuple[FakeRpc, Path, Path], **overrides: Any) -> dict[str, Any]:
    return run_scenario(
        network,
        parameters={
            "shape": "adaptive",
            "start_rate_tps": 2,
            "max_rate_tps": 8,
            "rate_factor": 2,
            "max_rates": 3,
            "warmup_seconds": 2,
            "measure_seconds": 2,
            "offering_timeout_seconds": 25,
            "drain_timeout_seconds": 3,
            "max_pending": 64,
            **overrides,
        },
        expect={
            "min_generator_coverage": 0.95,
            "min_finalized_fraction": 0.9,
            "backlog_growth_fraction": 0.1,
            "min_backlog_growth": 2,
            "max_poll_delay_seconds": 0.5,
        },
    )


def test_confirms_congestion_and_drains_once(
    adaptive_network: tuple[FakeRpc, Path, Path], monkeypatch: pytest.MonkeyPatch
) -> None:
    rpc, wallets, _ = adaptive_network
    rpc.delay = lambda now: 0.2 if now < 104 else max(0.2, 110.5 - now)
    drains: list[int] = []
    drain = AdaptiveWorker.drain

    def record_drain(worker: AdaptiveWorker, deadline: float) -> None:
        drains.append(len(worker.pending))
        drain(worker, deadline)

    monkeypatch.setattr(AdaptiveWorker, "drain", record_drain)
    report = discover(adaptive_network)
    assert report["passed"], report
    assert report["stop_reason"] == "congestion_found"
    assert report["last_healthy_rate_tps"] == 2
    assert report["first_congested_rate_tps"] == 4
    _, healthy, higher_warmup, candidate, confirmation = report["windows"]
    assert healthy["decision"]["action"] == "increase"
    assert higher_warmup["backlog_end"] == candidate["backlog_start"]
    assert candidate["decision"]["action"] == "hold"
    assert confirmation["name"] == "confirmation"
    assert candidate["backlog_end"] == confirmation["backlog_start"]
    for phase in report["windows"]:
        assert phase["accepted"] == phase["scheduled"]
    assert drains == [confirmation["backlog_end"]]
    assert report["drain"]["outstanding_after_drain"] == 0
    assert sum(phase["accepted"] for phase in report["windows"]) == len(rpc.accepted)
    assert sum(
        cohort["sample_count"] for cohort in report["submission_cohorts"]
    ) == len(rpc.accepted)
    assert report["submission_cohorts"][-1]["p95_seconds"] > 0
    with simulation_workload.sender_ownership(wallets):
        pass


def test_slow_generator_cannot_report_congestion(
    adaptive_network: tuple[FakeRpc, Path, Path], monkeypatch: pytest.MonkeyPatch
) -> None:
    rpc = adaptive_network[0]
    send = AdaptiveWorker.send

    def slow_send(worker: AdaptiveWorker, *args: Any) -> None:
        send(worker, *args)
        rpc.clock.sleep(0.72)

    monkeypatch.setattr(AdaptiveWorker, "send", slow_send)
    report = discover(adaptive_network)
    assert not report["passed"], report
    assert report["stop_reason"] == "generator_limited"
    assert report["first_congested_rate_tps"] is None
    assert (
        "warmup:submission_coverage"
        in report["windows"][-1]["generator_limits_for_verdict"]
    )


def test_slow_receipt_polls_cannot_report_congestion(
    adaptive_network: tuple[FakeRpc, Path, Path], monkeypatch: pytest.MonkeyPatch
) -> None:
    rpc = adaptive_network[0]
    # The chain advances independently while receipt responses are delayed.
    poll = AdaptiveWorker.poll_until

    def slow_poll(
        worker: AdaptiveWorker, request_deadline: float, cutoff: float
    ) -> None:
        if 102 <= rpc.clock.now < 104:
            rpc.receipt_batch_delay = lambda _: 0.6
        else:
            rpc.receipt_batch_delay = lambda _: 0
        poll(worker, request_deadline, cutoff)

    monkeypatch.setattr(AdaptiveWorker, "poll_until", slow_poll)
    report = discover(adaptive_network)
    assert not report["passed"]
    assert report["stop_reason"] == "measurement_inconclusive", report
    assert report["first_congested_rate_tps"] is None
    assert "receipt_poll_delay" in report["windows"][-1]["measurement_issues"]


def test_partial_confirmation_is_inconclusive(
    adaptive_network: tuple[FakeRpc, Path, Path],
) -> None:
    adaptive_network[0].delay = lambda now: 0.2 if now < 104 else max(0.2, 110.5 - now)
    report = discover(adaptive_network, offering_timeout_seconds=9)
    assert not report["passed"]
    assert report["stop_reason"] == "time_limit"
    assert report["congestion_pending"]
    assert report["last_healthy_rate_tps"] == 2
    candidate, confirmation = report["windows"][-2:]
    assert not confirmation["complete"]
    assert (
        confirmation["scheduled_start_monotonic"] == candidate["offered_end_monotonic"]
    )
    assert (
        confirmation["scheduled_end_monotonic"]
        == confirmation["offered_end_monotonic"]
        == report["offering_deadline_monotonic"]
    )
    assert confirmation["scheduled"] == confirmation["attempted"] == 4
    assert confirmation["skipped_before_offer"] == 0
    assert report["drain"]["outstanding_after_drain"] == 0


def test_late_candidate_sample_cannot_shift_confirmation_slots(
    adaptive_network: tuple[FakeRpc, Path, Path], monkeypatch: pytest.MonkeyPatch
) -> None:
    rpc = adaptive_network[0]
    rpc.delay = lambda now: 0.2 if now < 104 else max(0.2, 108.55 - now)
    sample = adaptive_transfers.ChainSampler.sample
    call = rpc.call
    submission_times: list[float] = []

    def delay_candidate_sample(*args: Any, **kwargs: Any) -> dict[str, Any]:
        report = sample(*args, **kwargs)
        if 108 <= rpc.clock.now < 108.1:
            rpc.clock.sleep(0.375)
        return report

    def record_submission(method: str, params: Sequence[str], deadline: float) -> Any:
        if method == "eth_sendRawTransaction":
            submission_times.append(rpc.clock.now)
        return call(method, params, deadline)

    monkeypatch.setattr(
        adaptive_transfers.ChainSampler, "sample", delay_candidate_sample
    )
    monkeypatch.setattr(rpc, "call", record_submission)
    report = discover(adaptive_network, max_rate_tps=4, offering_timeout_seconds=10.75)

    assert report["stop_reason"] == "generator_limited", report
    assert report["stop_detail"] == "confirmation:submission_coverage"
    assert not report["passed"]
    assert report["congestion_pending"]
    assert report["last_healthy_rate_tps"] == 2
    assert report["first_congested_rate_tps"] is None
    candidate, confirmation = report["windows"][-2:]
    assert candidate["decision"]["action"] == "hold"
    assert confirmation["name"] == "confirmation"
    assert confirmation["offering_complete"]
    start = confirmation["scheduled_start_monotonic"]
    end = confirmation["scheduled_end_monotonic"]
    assert start == candidate["offered_end_monotonic"]
    assert end == pytest.approx(start + 2)
    assert confirmation["offered_end_monotonic"] == end
    assert confirmation["pre_offer_delay_seconds"] == pytest.approx(0.375)
    assert confirmation["scheduled"] == 8
    assert confirmation["attempted"] == 7
    assert confirmation["skipped_before_offer"] == confirmation["skipped_schedule"] == 1
    assert confirmation["generator_coverage"] == pytest.approx(7 / 8)
    assert [
        time - start for time in submission_times if time >= start
    ] == pytest.approx([0.375, 0.5, 0.75, 1, 1.25, 1.5, 1.75])
    assert report["drain"]["outstanding_after_drain"] == 0


@pytest.mark.parametrize(
    ("phase_name", "phase_start"), [("warmup", 104), ("measurement", 106)]
)
@pytest.mark.parametrize("poll_fails", [False, True], ids=["clean", "receipt-error"])
def test_partial_later_phase_keeps_receipt_poll_error(
    adaptive_network: tuple[FakeRpc, Path, Path],
    monkeypatch: pytest.MonkeyPatch,
    phase_name: str,
    phase_start: float,
    poll_fails: bool,
) -> None:
    rpc = adaptive_network[0]
    batch = rpc.batch
    failed_at: list[float] = []
    cutoff = phase_start + 1

    def fail_one_receipt_batch(
        method: str, params: Sequence[Sequence[str]], deadline: float
    ) -> list[Any]:
        now = rpc.clock.now
        if (
            poll_fails
            and method == "eth_getTransactionReceipt"
            and phase_start < now < cutoff
            and not failed_at
        ):
            failed_at.append(now)
            raise simulation_workload.WorkloadError(
                "No response for the receipt batch."
            )
        return batch(method, params, deadline)

    monkeypatch.setattr(rpc, "batch", fail_one_receipt_batch)
    report = discover(adaptive_network, offering_timeout_seconds=cutoff - 100)

    assert report["stop_reason"] == (
        "measurement_inconclusive" if poll_fails else "time_limit"
    ), report
    assert report["stop_detail"] == ("receipt_poll_errors" if poll_fails else None)
    assert report["passed"] is not poll_fails
    assert report["last_healthy_rate_tps"] == 2
    assert report["first_congested_rate_tps"] is None
    assert not report["congestion_pending"]
    phase = report["windows"][-1]
    assert phase["name"] == phase_name
    assert phase["rate_tps"] == 4
    assert not phase["complete"]
    assert 0 < phase["attempted"] == phase["scheduled"]
    assert len(failed_at) == phase["poll_errors"] == int(poll_fails)
    assert ("receipt_poll_errors" in phase["measurement_issues"]) is poll_fails
    assert report["drain"]["outstanding_after_drain"] == 0


def test_late_successful_receipt_does_not_invalidate_partial_measurement(
    adaptive_network: tuple[FakeRpc, Path, Path], monkeypatch: pytest.MonkeyPatch
) -> None:
    rpc = adaptive_network[0]
    batch = rpc.batch
    late_hashes: set[str] = set()
    cutoff = 107

    def return_batch_after_cutoff(
        method: str, params: Sequence[Sequence[str]], deadline: float
    ) -> list[Any]:
        now = rpc.clock.now
        if method == "eth_getTransactionReceipt" and 106.7 < now < cutoff:
            rpc.receipt_batch_delay = lambda _: cutoff + 0.125 - now
            try:
                receipts = batch(method, params, deadline)
            finally:
                rpc.receipt_batch_delay = lambda _: 0
            late_hashes.update(
                receipt["transactionHash"]
                for receipt in receipts
                if receipt is not None
            )
            return receipts
        return batch(method, params, deadline)

    monkeypatch.setattr(rpc, "batch", return_batch_after_cutoff)
    report = discover(adaptive_network, offering_timeout_seconds=cutoff - 100)

    assert late_hashes
    assert report["passed"], report
    assert report["stop_reason"] == "time_limit"
    assert report["last_healthy_rate_tps"] == 2
    assert report["first_congested_rate_tps"] is None
    phase = report["windows"][-1]
    assert phase["name"] == "measurement"
    assert not phase["complete"]
    assert phase["poll_errors"] == 0
    assert phase["poll_unobserved"] == 1
    assert "receipt_poll_errors" not in phase["measurement_issues"]
    assert late_hashes.isdisjoint(
        sample["transactionHash"] for sample in phase["receipt_samples"]
    )
    assert late_hashes <= {
        sample["transactionHash"] for sample in report["drain"]["receipt_samples"]
    }
    assert report["drain"]["outstanding_after_drain"] == 0


def test_drain_timeout_keeps_discovery_verdict(
    adaptive_network: tuple[FakeRpc, Path, Path],
) -> None:
    adaptive_network[0].delay = lambda now: 0.2 if now < 104 else 30
    report = discover(adaptive_network)
    assert not report["passed"]
    assert report["stop_reason"] == "congestion_found"
    assert report["failures"] == ["drain_timeout"]
    assert report["drain"]["outstanding_after_drain"] > 0
    assert report["drain"]["duration_seconds"] == pytest.approx(3)
    assert report["submission_cohorts"][-1]["outstanding"] > 0


def test_interruption_stops_offering_and_drains(
    adaptive_network: tuple[FakeRpc, Path, Path], monkeypatch: pytest.MonkeyPatch
) -> None:
    rpc = adaptive_network[0]
    original = AdaptiveWorker.offer

    def interrupted(worker: AdaptiveWorker, *args: Any) -> None:
        if rpc.clock.now > 101:
            raise KeyboardInterrupt
        original(worker, *args)

    monkeypatch.setattr(AdaptiveWorker, "offer", interrupted)
    report = discover(adaptive_network)
    assert not report["passed"]
    assert "interrupted" in report["failures"]
    assert report["drain"]["outstanding_after_drain"] == 0


def test_interrupt_after_admission_reconciles_payment(
    adaptive_network: tuple[FakeRpc, Path, Path], monkeypatch: pytest.MonkeyPatch
) -> None:
    rpc, _, journal = adaptive_network
    original = rpc.call

    def interrupt(method: str, params: Sequence[str], deadline: float) -> Any:
        result = original(method, params, deadline)
        if method == "eth_sendRawTransaction":
            raise KeyboardInterrupt
        return result

    monkeypatch.setattr(rpc, "call", interrupt)
    report = discover(adaptive_network)
    assert not report["passed"]
    assert report["stop_reason"] == "execution_error"
    assert "interrupted" in report["failures"]
    assert len(rpc.accepted) == 1
    assert report["windows"][0]["ambiguous_submitted"] == 1
    assert report["drain"]["ambiguous_reconciled"] == 1
    assert report["drain"]["outstanding_after_drain"] == 0
    assert len(list(journal.iterdir())) == 1


def test_warmup_limit_cannot_disappear_at_budget_expiry(
    adaptive_network: tuple[FakeRpc, Path, Path], monkeypatch: pytest.MonkeyPatch
) -> None:
    rpc = adaptive_network[0]
    send = AdaptiveWorker.send

    def slow_send(worker: AdaptiveWorker, *args: Any) -> None:
        send(worker, *args)
        if rpc.clock.now >= 104:
            rpc.clock.sleep(0.7)

    monkeypatch.setattr(AdaptiveWorker, "send", slow_send)
    report = discover(adaptive_network, offering_timeout_seconds=6.25)
    assert not report["passed"]
    assert report["stop_reason"] == "generator_limited"
    assert report["last_healthy_rate_tps"] == 2
    assert report["windows"][-1]["name"] == "warmup"
    assert report["stop_detail"] == "warmup:submission_coverage"


def test_delayed_warmup_receipts_cannot_establish_a_healthy_bound(
    adaptive_network: tuple[FakeRpc, Path, Path], monkeypatch: pytest.MonkeyPatch
) -> None:
    rpc = adaptive_network[0]
    rpc.delay = lambda now: 0.2 if now < 102 else max(104.5 - now, 0.2)
    original = rpc.batch

    def delay_visibility(
        method: str, params: Sequence[Sequence[str]], deadline: float
    ) -> list[Any]:
        if method == "eth_getTransactionReceipt" and rpc.clock.now < 102:
            return [None] * len(params)
        return original(method, params, deadline)

    monkeypatch.setattr(rpc, "batch", delay_visibility)
    report = discover(adaptive_network, max_rate_tps=2)
    assert not report["passed"]
    assert report["stop_reason"] == "measurement_inconclusive"
    assert report["stop_detail"] == "chain_and_receipts_disagree_on_congestion"
    assert report["last_healthy_rate_tps"] is None
    phase = report["windows"][-1]
    assert phase["successful_finalized"] == phase["accepted"] == 4
    assert phase["chain_start"]["finalized_pending"] == 4
    assert phase["chain"]["height_advance"] == 0


def test_healthy_ceiling_passes(
    adaptive_network: tuple[FakeRpc, Path, Path],
) -> None:
    report = discover(adaptive_network, max_rate_tps=2)
    assert report["passed"]
    assert report["stop_reason"] == "ceiling_reached"
    assert report["last_healthy_rate_tps"] == 2
    assert not report["congestion_pending"]


def test_measurement_limit_survives_a_late_chain_sample(
    adaptive_network: tuple[FakeRpc, Path, Path], monkeypatch: pytest.MonkeyPatch
) -> None:
    rpc = adaptive_network[0]
    send = AdaptiveWorker.send
    sample = adaptive_transfers.ChainSampler.sample

    def slow_send(worker: AdaptiveWorker, *args: Any) -> None:
        send(worker, *args)
        if rpc.clock.now >= 106:
            rpc.clock.sleep(0.45)

    def late_sample(*args: Any, **kwargs: Any) -> dict[str, Any]:
        report = sample(*args, **kwargs)
        if rpc.clock.now >= 108:
            rpc.clock.sleep(1.5)
        return report

    monkeypatch.setattr(AdaptiveWorker, "send", slow_send)
    monkeypatch.setattr(adaptive_transfers.ChainSampler, "sample", late_sample)
    report = discover(adaptive_network, offering_timeout_seconds=9)
    assert not report["passed"]
    assert report["stop_reason"] == "generator_limited"
    assert report["last_healthy_rate_tps"] == 2
    phase = report["windows"][-1]
    assert phase["name"] == "measurement"
    assert phase["offering_complete"]
    assert not phase["complete"]
    assert phase["generator_limits_for_verdict"] == ["measurement:submission_coverage"]


def test_poll_near_phase_boundary_has_time_to_complete(
    adaptive_network: tuple[FakeRpc, Path, Path], monkeypatch: pytest.MonkeyPatch
) -> None:
    rpc = adaptive_network[0]
    batch = rpc.batch

    def require_rpc_budget(
        method: str, params: Sequence[Sequence[str]], deadline: float
    ) -> list[Any]:
        if method == "eth_getTransactionReceipt" and deadline - rpc.clock.now < 0.3:
            raise simulation_workload.WorkloadError("Receipt request timed out.")
        return batch(method, params, deadline)

    monkeypatch.setattr(rpc, "batch", require_rpc_budget)
    report = discover(adaptive_network, max_rate_tps=2)
    assert report["passed"]
    assert report["stop_reason"] == "ceiling_reached"
    assert not any(phase["poll_errors"] for phase in report["windows"])
