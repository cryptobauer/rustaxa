"""Exercise signed transfer shapes with a deterministic clock and RPC."""

import json
import os
import subprocess
import sys
from collections.abc import Callable, Sequence
from pathlib import Path
from types import SimpleNamespace
from typing import Any

import pytest
from eth_account import Account
from web3 import Web3

from simulations.workloads import simulation_workload, transfer_scenarios
from simulations.workloads.transfer_measurements import (
    RECEIPT_SAMPLE_LIMIT,
    LatencyDistribution,
    ReceiptMeasurements,
)


class Clock:
    now = 100.0

    def monotonic(self) -> float:
        return self.now

    def sleep(self, seconds: float) -> None:
        self.now += seconds


class FakeRpc:
    def __init__(self, clock: Clock) -> None:
        self.clock = clock
        self.delay: Callable[[float], float] = lambda _: 0.20
        self.receipt_batch_delay: Callable[[float], float] = lambda _: 0
        self.receipt_batch_error = False
        self.ambiguous_submission = False
        self.reject: Callable[[float], bool] = lambda _: False
        self.status = "0x1"
        self.accepted: dict[str, tuple[float, int]] = {}

    def __enter__(self) -> "FakeRpc":
        return self

    def __exit__(self, *_: object) -> None:
        pass

    def call(self, method: str, params: Sequence[str], deadline: float) -> str:
        if self.clock.now >= deadline:
            raise simulation_workload.RequestNotSent("Request deadline expired.")
        if method in {"eth_chainId", "eth_gasPrice"}:
            return "0x1"
        assert method == "eth_sendRawTransaction"
        if self.reject(self.clock.now):
            raise simulation_workload.RejectedTransaction("Transfer rejected.")
        tx_hash = Web3.to_hex(Web3.keccak(hexstr=params[0]))
        assert tx_hash not in self.accepted
        self.accepted[tx_hash] = (
            self.clock.now + self.delay(self.clock.now),
            len(self.accepted) + 1,
        )
        if self.ambiguous_submission:
            raise simulation_workload.WorkloadError("No response for the transfer.")
        return tx_hash

    def batch(
        self, method: str, params: Sequence[Sequence[str]], deadline: float
    ) -> list[Any]:
        assert self.clock.now < deadline
        if method == "eth_getTransactionCount":
            return ["0x0"] * len(params)
        assert method == "eth_getTransactionReceipt"
        if self.receipt_batch_error:
            raise simulation_workload.WorkloadError(
                "No response for the receipt batch."
            )
        self.clock.sleep(self.receipt_batch_delay(self.clock.now))
        replies = []
        for (tx_hash,) in params:
            available, block = self.accepted[tx_hash]
            replies.append(
                {**make_receipt(tx_hash, block), "status": self.status}
                if self.clock.now >= available
                else None
            )
        return replies


def make_receipt(tx_hash: str, block: int) -> dict[str, str]:
    return {
        "transactionHash": tx_hash,
        "blockHash": f"0x{block:064x}",
        "blockNumber": hex(block),
        "status": "0x1",
    }


@pytest.fixture
def fake_network(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> tuple[FakeRpc, Path, Path]:
    clock = Clock()
    fake = FakeRpc(clock)
    workload_time = SimpleNamespace(
        monotonic=clock.monotonic, sleep=clock.sleep, process_time=lambda: 0.0
    )
    monkeypatch.setattr(simulation_workload, "time", workload_time)
    monkeypatch.setattr(transfer_scenarios, "time", workload_time)
    monkeypatch.setattr(transfer_scenarios, "Rpc", lambda _: fake)
    accounts = [Account.from_key(f"0x{index:064x}") for index in (1, 2)]
    wallets = tmp_path / "wallets.json"
    wallets.write_text(
        json.dumps(
            {
                "chain_id": 1,
                "senders": [
                    {"address": account.address, "private_key": account.key.hex()}
                    for account in accounts
                ],
            }
        )
    )
    return fake, wallets, tmp_path / "journal"


def run_scenario(
    fake_network: tuple[FakeRpc, Path, Path],
    *,
    parameters: dict[str, Any] | None = None,
    expect: dict[str, Any] | None = None,
    on_start: Callable[[float, float], None] | None = None,
    on_receipt: transfer_scenarios.ReceiptObserver | None = None,
) -> dict[str, Any]:
    _, wallets, journal = fake_network
    return transfer_scenarios.run_transfer_scenario(
        "http://unused",
        wallets,
        journal,
        {
            "rates_tps": [2],
            "warmup_seconds": 0,
            "measure_seconds": 2,
            "drain_timeout_seconds": 3,
            "seed": 17,
            "workers": 1,
            "max_pending": 16,
            "senders": 2,
            **(parameters or {}),
        },
        expect or {},
        on_start=on_start,
        on_receipt=on_receipt,
    )


def test_steady_counts_and_observers(fake_network: tuple[FakeRpc, Path, Path]) -> None:
    starts = []
    receipts = []
    report = run_scenario(
        fake_network,
        parameters={"warmup_seconds": 1},
        expect={
            "min_finalized_ratio": 1,
            "min_finalized_tps": 2,
            "max_p95_seconds": 0.25,
        },
        on_start=lambda *times: starts.append(times),
        on_receipt=lambda receipt, observed: receipts.append((receipt, observed)),
    )
    assert report["passed"], report
    assert starts == [(101, 103)]
    assert len(receipts) == 6
    assert sum(101 <= observed < 103 for _, observed in receipts) == 4
    (stage,) = report["stages"]
    assert stage["warmup"]["submitted"] == 2
    assert stage["measurement"]["submitted"] == 4
    assert stage["measurement"]["finalized_tps"] == 2
    assert stage["measurement"]["achieved_submission_tps"] == 2
    assert stage["measurement"]["p95_finalization_seconds"] == 0.25
    assert stage["drain"]["outstanding_after_drain"] == 0
    assert len(report["receipt_samples"]) == RECEIPT_SAMPLE_LIMIT


def test_threshold_miss_fails_steady(fake_network: tuple[FakeRpc, Path, Path]) -> None:
    report = run_scenario(
        fake_network,
        expect={"min_finalized_tps": 3, "max_p95_seconds": 0.125},
    )
    assert not report["passed"]
    assert report["failures"] == ["min_finalized_tps", "max_p95_seconds"]


def test_receipt_observed_after_drain_cutoff_is_outstanding(
    fake_network: tuple[FakeRpc, Path, Path],
) -> None:
    fake_network[0].delay = lambda _: 2.2
    fake_network[0].receipt_batch_delay = lambda start: 0.6 if start == 101.75 else 0
    receipts = []
    report = run_scenario(
        fake_network,
        parameters={"rates_tps": [1], "measure_seconds": 1, "drain_timeout_seconds": 1},
        on_receipt=lambda receipt, _: receipts.append(receipt),
    )
    assert not report["passed"]
    assert not receipts
    assert report["receipt_samples"] == []
    (stage,) = report["stages"]
    assert stage["drain"]["outstanding_after_drain"] == 1
    assert stage["drain"]["finalized"] == 0
    assert stage["measurement"]["finalized"] == 0


def test_journal_write_cannot_extend_submission_window(
    fake_network: tuple[FakeRpc, Path, Path], monkeypatch: pytest.MonkeyPatch
) -> None:
    fake, _, journal = fake_network
    save = simulation_workload.save_submission

    def slow_save(
        sender: simulation_workload.Sender,
        submission: simulation_workload.Submission | None,
    ) -> None:
        save(sender, submission)
        if submission is not None:
            fake.clock.sleep(1)

    monkeypatch.setattr(simulation_workload, "save_submission", slow_save)
    report = run_scenario(
        fake_network, parameters={"rates_tps": [1], "measure_seconds": 1}
    )
    assert not report["passed"]
    assert fake.accepted == {}
    assert list(journal.iterdir()) == []
    assert report["stages"][0]["measurement"]["submission_not_sent"] == 1


@pytest.mark.parametrize("crossing_expected", [True, False])
def test_staircase_records_first_miss(
    fake_network: tuple[FakeRpc, Path, Path], crossing_expected: bool
) -> None:
    fake_network[0].delay = lambda submitted: 0.20 if submitted < 102 else 0.60
    report = run_scenario(
        fake_network,
        parameters={"shape": "staircase", "rates_tps": [1, 2, 4]},
        expect={"max_p95_seconds": 0.3, "expect_threshold_crossing": crossing_expected},
    )
    assert report["passed"] is crossing_expected
    assert report["last_passing_rate_tps"] == 1
    assert report["first_missed_threshold"] == {
        "rate_tps": 2,
        "failures": ["max_p95_seconds"],
    }
    assert report["lower_bound_tps"] is None
    assert report["stages"][-1]["drain"]["successful_finalized"] > 0
    assert report["stages"][-1]["pending_cleared"]


@pytest.mark.parametrize("crossing_expected", [True, False])
def test_staircase_reports_lower_bound(
    fake_network: tuple[FakeRpc, Path, Path], crossing_expected: bool
) -> None:
    report = run_scenario(
        fake_network,
        parameters={"shape": "staircase", "rates_tps": [1, 2, 4]},
        expect={"expect_threshold_crossing": crossing_expected},
    )
    assert report["passed"] is not crossing_expected
    assert report["lower_bound_tps"] == 4
    assert report["first_missed_threshold"] is None


def test_staircase_cannot_advance_with_undrained_work(
    fake_network: tuple[FakeRpc, Path, Path],
) -> None:
    fake_network[0].delay = lambda _: 60
    report = run_scenario(
        fake_network,
        parameters={"shape": "staircase", "rates_tps": [1, 2]},
        expect={"outstanding_after_drain": 2, "min_finalized_ratio": 0},
    )
    assert not report["passed"]
    assert report["failures"] == ["staircase_drain_incomplete"]
    assert len(report["stages"]) == 1
    assert report["lower_bound_tps"] is None


def test_staircase_fails_on_unsuccessful_receipt(
    fake_network: tuple[FakeRpc, Path, Path],
) -> None:
    fake_network[0].status = "0x0"
    report = run_scenario(
        fake_network,
        parameters={"shape": "staircase", "rates_tps": [1, 2]},
        expect={"expect_threshold_crossing": True},
    )
    assert not report["passed"]
    assert report["failures"] == ["failed_receipts"]
    assert report["first_missed_threshold"] is None
    assert report["receipt_samples"] == []
    assert report["stages"][0]["measurement"]["successful_finalized"] == 0


@pytest.mark.parametrize("failure", ["unresolved_submission", "receipt_poll_errors"])
def test_staircase_execution_errors_do_not_count_as_threshold_crossings(
    fake_network: tuple[FakeRpc, Path, Path], failure: str
) -> None:
    fake = fake_network[0]
    fake.ambiguous_submission = failure == "unresolved_submission"
    fake.receipt_batch_error = failure == "receipt_poll_errors"
    fake.delay = lambda _: 30
    report = run_scenario(
        fake_network,
        parameters={"shape": "staircase", "rates_tps": [1, 2], "measure_seconds": 1},
        expect={"expect_threshold_crossing": True},
    )
    assert not report["passed"]
    assert report["failures"] == [failure]
    assert report["first_missed_threshold"] is None


def test_sustained_throughput_excludes_drain_and_counts_warmup_carryover(
    fake_network: tuple[FakeRpc, Path, Path],
) -> None:
    fake_network[0].delay = lambda submitted: 1.25 if submitted < 101 else 2
    report = run_scenario(
        fake_network,
        parameters={
            "shape": "staircase",
            "rates_tps": [2, 4],
            "warmup_seconds": 1,
        },
        expect={"min_finalized_tps": 1.5},
    )
    (stage,) = report["stages"]
    assert stage["warmup"]["successful_finalized"] == 2
    assert stage["measurement"]["achieved_submission_tps"] == 2
    assert stage["measurement"]["successful_finalized"] == 4
    assert stage["measurement"]["p95_finalization_seconds"] == 2
    assert stage["measurement"]["finalized_during_window"] == 2
    assert stage["measurement"]["finalized_tps"] == 1
    assert stage["drain"]["successful_finalized"] == 4
    assert stage["pending_cleared"]
    assert report["first_missed_threshold"] == {
        "rate_tps": 2,
        "failures": ["min_finalized_tps"],
    }
    assert not report["passed"]


@pytest.mark.parametrize("shape", ["steady", "staircase"])
@pytest.mark.parametrize("delayed_warmup", [True, False])
def test_capacity_qualification_requires_clean_warmup(
    fake_network: tuple[FakeRpc, Path, Path], shape: str, delayed_warmup: bool
) -> None:
    if delayed_warmup:
        fake_network[0].receipt_batch_delay = lambda start: (
            0.6 if start == 100.25 else 0
        )
    rates = [8, 16] if shape == "staircase" else [8]
    report = run_scenario(
        fake_network,
        parameters={"shape": shape, "rates_tps": rates, "warmup_seconds": 2},
        expect={"min_finalized_tps": 7, "max_p95_seconds": 0.5},
    )
    stage = report["stages"][0]
    warmup = stage["warmup"]
    measurement = stage["measurement"]
    assert (warmup["skipped_schedule"] > 0) is delayed_warmup
    assert warmup["generator_limits"] == (
        ["skipped_schedule"] if delayed_warmup else []
    )
    assert measurement["achieved_submission_tps"] == 8
    assert measurement["submitted"] == measurement["scheduled"] == 16
    assert measurement["generator_limits"] == []
    assert stage["threshold_failures"] == []
    assert (report["passed"], report["inconclusive"]) == (
        not delayed_warmup,
        delayed_warmup,
    )
    assert report["failures"] == (["generator_saturated"] if delayed_warmup else [])
    assert stage["generator_limits"] == warmup["generator_limits"]
    assert stage["generator_limits_by_phase"] == {
        "warmup": warmup["generator_limits"],
        "measurement": [],
    }
    if shape == "staircase":
        assert report["first_inconclusive_rate_tps"] == (8 if delayed_warmup else None)
        assert report["first_missed_threshold"] is None
        assert report["lower_bound_tps"] == (None if delayed_warmup else 16)
        assert [stage["rate_tps"] for stage in report["stages"]] == (
            [8] if delayed_warmup else [8, 16]
        )


def test_staircase_generator_saturation_is_inconclusive(
    fake_network: tuple[FakeRpc, Path, Path],
) -> None:
    fake_network[0].delay = lambda _: 0.90
    report = run_scenario(
        fake_network,
        parameters={"shape": "staircase", "rates_tps": [2, 4], "max_pending": 1},
        expect={"expect_threshold_crossing": True, "min_finalized_tps": 2},
    )
    assert not report["passed"]
    assert report["inconclusive"]
    assert report["first_missed_threshold"] is None
    assert report["first_inconclusive_rate_tps"] == 2
    assert report["lower_bound_tps"] is None
    assert "min_finalized_tps" in report["stages"][0]["threshold_failures"]
    assert report["stages"][0]["generator_limits"] == ["skipped_pending_limit"]


@pytest.mark.parametrize(
    ("burst_delay", "remaining", "cleared_after"),
    [
        (1.0, 4, 0.75),
        (3.0, 8, 2.75),
    ],
)
def test_burst_carries_pending_across_phases(
    fake_network: tuple[FakeRpc, Path, Path],
    burst_delay: float,
    remaining: int,
    cleared_after: float,
) -> None:
    fake_network[0].delay = lambda submitted: (
        burst_delay if 102 <= submitted < 104 else 0.20
    )
    report = run_scenario(
        fake_network,
        parameters={"shape": "burst", "rates_tps": [1, 4, 1], "recovery_seconds": 2},
        expect={
            "recovery_timeout_seconds": 1.5,
            "recovery_observation_seconds": 2.5,
            "max_recovery_p95_ratio": 1.5,
        },
    )
    (stage,) = report["stages"]
    assert stage["recovery"]["observation_deadline_seconds"] == 2.5
    assert stage["recovery"]["burst_outstanding_at_recovery_start"] == remaining
    assert stage["recovery"]["burst_backlog_clear_seconds"] == cleared_after
    assert stage["recovery"]["recovery_p95_ratio"] == 1
    assert stage["phases"]["recovery"]["submitted"] == 2
    assert (report["failures"] == ["recovery_timeout_seconds"]) is (cleared_after > 1.5)
    assert report["passed"] is (cleared_after <= 1.5)


def test_burst_checks_recovery_latency(
    fake_network: tuple[FakeRpc, Path, Path],
) -> None:
    fake_network[0].delay = lambda submitted: 0.50 if submitted >= 104 else 0.20
    report = run_scenario(
        fake_network,
        parameters={"shape": "burst", "rates_tps": [1, 4, 1], "recovery_seconds": 2},
        expect={"recovery_timeout_seconds": 1.5, "max_recovery_p95_ratio": 1.5},
    )
    assert not report["passed"]
    assert report["failures"] == ["max_recovery_p95_ratio"]


@pytest.mark.parametrize(
    ("deadline", "lower_bound", "verdict"),
    [(1.5, 0.50, "threshold_exceeded"), (1.25, 0.25, "insufficient_observations")],
)
def test_burst_late_recovery_receipt_prevents_pass(
    fake_network: tuple[FakeRpc, Path, Path],
    deadline: float,
    lower_bound: float,
    verdict: str,
) -> None:
    def delay(submitted: float) -> float:
        if 102 <= submitted < 104:
            return 1.0
        return 2.0 if submitted == 105 else 0.20

    fake_network[0].delay = delay
    report = run_scenario(
        fake_network,
        parameters={"shape": "burst", "rates_tps": [1, 4, 1], "recovery_seconds": 2},
        expect={"recovery_timeout_seconds": deadline, "max_recovery_p95_ratio": 1.5},
    )
    (stage,) = report["stages"]
    recovery = stage["recovery"]
    assert recovery["baseline_p95_seconds"] == 0.25
    assert recovery["burst_backlog_clear_seconds"] == 0.75
    phase = stage["phases"]["recovery"]
    assert phase["successful_finalized"] == 2
    assert phase["p95_finalization_seconds"] == 2.0
    assert stage["drain"]["successful_finalized"] == 1
    assert not report["passed"], recovery
    assert report["failures"] == ["max_recovery_p95_ratio"]
    assert recovery["recovery_cohort_size"] == 2
    assert recovery["recovery_receipts_by_deadline"] == 1
    assert recovery["recovery_p95_required_receipts"] == 2
    assert recovery["recovery_p95_seconds"] is None
    assert recovery["recovery_p95_lower_bound_seconds"] == lower_bound
    assert recovery["recovery_p95_limit_seconds"] == 0.375
    assert recovery["recovery_latency_verdict"] == verdict


def test_burst_one_late_receipt_can_fall_outside_p95_rank(
    fake_network: tuple[FakeRpc, Path, Path],
) -> None:
    def delay(submitted: float) -> float:
        if submitted < 104:
            return 0.20
        return 2.0 if submitted == 106.375 else 0.05

    fake_network[0].delay = delay
    report = run_scenario(
        fake_network,
        parameters={"shape": "burst", "rates_tps": [1, 4, 8], "recovery_seconds": 2.5},
        expect={"recovery_timeout_seconds": 2.5, "max_recovery_p95_ratio": 1.0},
    )
    (stage,) = report["stages"]
    recovery = stage["recovery"]
    assert stage["phases"]["recovery"]["successful_finalized"] == 20
    assert stage["drain"]["p95_finalization_seconds"] >= 2.0
    assert recovery["recovery_cohort_size"] == 20
    assert recovery["recovery_receipts_by_deadline"] == 19
    assert recovery["recovery_p95_required_receipts"] == 19
    assert recovery["recovery_p95_seconds"] == recovery["recovery_p95_limit_seconds"]
    assert recovery["recovery_latency_verdict"] == "passed"
    assert report["passed"], report["failures"]


@pytest.mark.parametrize("observation_seconds", [1.5, 3])
def test_burst_observation_can_continue_after_submissions_end(
    fake_network: tuple[FakeRpc, Path, Path], observation_seconds: float
) -> None:
    fake_network[0].delay = lambda submitted: 2.0 if submitted == 105 else 0.20
    report = run_scenario(
        fake_network,
        parameters={"shape": "burst", "rates_tps": [1, 4, 1], "recovery_seconds": 2},
        expect={
            "recovery_timeout_seconds": 1.5,
            "recovery_observation_seconds": observation_seconds,
            "max_recovery_p95_ratio": 8,
        },
    )
    (stage,) = report["stages"]
    recovery = stage["recovery"]
    assert recovery["deadline_seconds"] == 1.5
    assert recovery["observation_deadline_seconds"] == observation_seconds
    assert stage["phases"]["recovery"]["submitted"] == 2
    assert stage["drain"]["successful_finalized"] == 1
    assert recovery["recovery_cohort_size"] == 2
    assert recovery["recovery_p95_required_receipts"] == 2
    assert recovery["recovery_receipts_by_deadline"] == (
        2 if observation_seconds == 3 else 1
    )
    assert report["passed"] is (observation_seconds == 3)


def test_burst_baseline_includes_receipt_after_baseline_phase(
    fake_network: tuple[FakeRpc, Path, Path],
) -> None:
    fake_network[0].delay = lambda submitted: 1.25 if submitted == 101 else 0.20
    report = run_scenario(
        fake_network,
        parameters={"shape": "burst", "rates_tps": [1, 4, 1], "recovery_seconds": 2},
        expect={"recovery_timeout_seconds": 1.0, "max_recovery_p95_ratio": 1.5},
    )
    (stage,) = report["stages"]
    assert stage["recovery"]["baseline_receipts"] == 2
    assert stage["recovery"]["baseline_p95_seconds"] == 1.25
    assert stage["recovery"]["recovery_cohort_size"] == 1
    assert stage["phases"]["recovery"]["submitted"] == 2
    assert report["passed"], report["failures"]


def test_burst_counts_transfer_still_outstanding_after_drain(
    fake_network: tuple[FakeRpc, Path, Path],
) -> None:
    fake_network[0].delay = lambda submitted: 10.0 if submitted == 105 else 0.20
    report = run_scenario(
        fake_network,
        parameters={"shape": "burst", "rates_tps": [1, 4, 1], "recovery_seconds": 2},
        expect={"recovery_timeout_seconds": 1.5, "max_recovery_p95_ratio": 1.5},
    )
    (stage,) = report["stages"]
    assert stage["drain"]["outstanding_after_drain"] == 1
    assert stage["recovery"]["recovery_cohort_size"] == 2
    assert stage["recovery"]["recovery_receipts_by_deadline"] == 1
    assert stage["recovery"]["recovery_p95_lower_bound_seconds"] == 0.50
    assert stage["recovery"]["recovery_latency_verdict"] == "threshold_exceeded"
    assert "max_recovery_p95_ratio" in report["failures"]


def test_burst_includes_rejected_recovery_submission(
    fake_network: tuple[FakeRpc, Path, Path],
) -> None:
    fake_network[0].reject = lambda submitted: submitted == 105
    report = run_scenario(
        fake_network,
        parameters={"shape": "burst", "rates_tps": [1, 4, 1], "recovery_seconds": 2},
        expect={
            "recovery_timeout_seconds": 1.5,
            "max_recovery_p95_ratio": 1.5,
            "max_rejected": 1,
            "min_finalized_ratio": 0.90,
        },
    )
    (stage,) = report["stages"]
    assert stage["phases"]["recovery"]["rejected"] == 1
    assert stage["recovery"]["recovery_cohort_size"] == 2
    assert stage["recovery"]["recovery_receipts_by_deadline"] == 1
    assert stage["recovery"]["recovery_latency_verdict"] == "threshold_exceeded"
    assert report["failures"] == ["max_recovery_p95_ratio"]


@pytest.mark.parametrize("max_drift", [0.25, 0.5])
def test_soak_compares_equal_windows(
    fake_network: tuple[FakeRpc, Path, Path], max_drift: float
) -> None:
    fake_network[0].delay = lambda submitted: 0.60 if submitted >= 102 else 0.20
    report = run_scenario(
        fake_network,
        parameters={
            "shape": "soak",
            "rates_tps": [1],
            "measure_seconds": 4,
            "window_seconds": 2,
        },
        expect={"max_p95_drift_seconds": max_drift},
    )
    (stage,) = report["stages"]
    assert [window["offset_seconds"] for window in stage["windows"]] == [0, 2]
    assert [window["successful_finalized"] for window in stage["windows"]] == [2, 2]
    assert stage["p95_drift_seconds"] == 0.5
    assert report["passed"] is (max_drift == 0.5)
    assert report["failures"] == ([] if max_drift == 0.5 else ["max_p95_drift_seconds"])


def test_latency_and_receipt_storage_is_bounded() -> None:
    latencies = LatencyDistribution()
    receipts = ReceiptMeasurements()
    for number in range(20_000):
        latencies.add(number / 1000)
        receipts.add(make_receipt(f"0x{number:064x}", number), 0.25, True)
    assert latencies.count == receipts.successful == 20_000
    assert len(latencies.buckets) <= 1000 + 64 * 21 + 1
    p95 = latencies.percentile(0.95)
    assert p95 is not None and 18.999 <= p95 < 19.25
    assert len(receipts.samples) == RECEIPT_SAMPLE_LIMIT
    assert receipts.samples[-1]["blockNumber"] == hex(19_999)


def test_repeated_burst_middle_failure_reaches_exact_pytest_entry_point(
    fake_network: tuple[FakeRpc, Path, Path], tmp_path: Path
) -> None:
    from simulations.tests.test_repeated_burst import middle_cycle_report

    report = middle_cycle_report(fake_network)
    report_path = tmp_path / "scenario-report.json"
    report["report_path"] = str(report_path)
    report_path.write_text(json.dumps(report))
    (tmp_path / "recorded_cycle.py").write_text(
        "import json\n"
        "import os\n"
        "from pathlib import Path\n"
        "from simulations.framework import scenario_run\n"
        "def pytest_configure(config):\n"
        "    path = Path(os.environ['RECORDED_CYCLE_REPORT'])\n"
        "    scenario_run.run_scenario = lambda *args, **kwargs: json.loads(path.read_text())\n"
    )
    root = Path(__file__).resolve().parents[2]
    result = subprocess.run(
        [
            sys.executable,
            "-m",
            "pytest",
            "-p",
            "recorded_cycle",
            "-q",
            "simulations/scenario_suite.py::test_scenario[stress/repeated-burst-recovery]",
        ],
        cwd=root,
        env=os.environ
        | {
            "PYTHONPATH": os.pathsep.join((str(tmp_path), str(root))),
            "RECORDED_CYCLE_REPORT": str(report_path),
        },
        capture_output=True,
        text=True,
        check=False,
    )
    assert result.returncode == pytest.ExitCode.TESTS_FAILED, (
        result.stdout + result.stderr
    )
    assert "Cycle 2 failed the" in result.stdout
    assert "max_recovery_p95_ratio" in result.stdout
    assert str(report_path) in result.stdout
