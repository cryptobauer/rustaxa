"""Measure adaptive transfer phases and verify finalized chain progress."""

import re
import time
from collections.abc import Iterator, Mapping, Sequence
from dataclasses import dataclass, field
from threading import Lock
from typing import Any

from .simulation_workload import Counts, Rpc, WorkloadError
from .transfer_measurements import (
    RECEIPT_SAMPLE_LIMIT,
    LatencyDistribution,
    sample_receipt,
)

MAX_SCANNED_BLOCKS = 256
BLOCK_SCAN_BATCH_SIZE = 64
PENDING_SAMPLE_LIMIT = 4
BLOCK_HASH = re.compile(r"0x[0-9a-fA-F]{64}")
BLOCK_QUANTITY = re.compile(r"0x(?:0|[1-9a-fA-F][0-9a-fA-F]{0,15})")
GENERATOR_LIMITS = (
    "skipped_schedule",
    "skipped_pending_limit",
    "skipped_unconfirmed_nonce",
    "submission_not_sent",
)


def latency_report(latency: LatencyDistribution) -> dict[str, Any]:
    return {
        "sample_count": latency.count,
        "p50_seconds": latency.percentile(0.5),
        "p95_seconds": latency.percentile(0.95),
        "p99_seconds": latency.percentile(0.99),
    }


@dataclass
class Cohort:
    name: str
    rate_tps: int
    start: float
    offer_end: float
    accepted: int = 0
    ambiguous: int = 0
    last_acceptance: float | None = None
    first_acceptance: float | None = None
    accepted_latency: LatencyDistribution = field(default_factory=LatencyDistribution)
    ambiguous_latency: LatencyDistribution = field(default_factory=LatencyDistribution)


@dataclass
class Transfer:
    cohort: Cohort
    submitted_at: float
    result_at: float
    accepted: bool


@dataclass
class Phase:
    cohort: Cohort
    backlog_start: int
    ambiguous_start: int
    backlog_peak: int
    latest_event: float | None = None
    successful: int = 0
    accepted_successful: int = 0
    accepted_terminal: int = 0
    ambiguous_reconciled: int = 0
    failed: int = 0
    poll_errors: int = 0
    poll_unobserved: int = 0
    poll_max_seconds: float = 0
    poll_max_overdue_seconds: float = 0
    submission_max_seconds: float = 0
    poll_latency: LatencyDistribution = field(default_factory=LatencyDistribution)
    submission_latency: LatencyDistribution = field(default_factory=LatencyDistribution)
    samples: list[dict[str, Any]] = field(default_factory=list)


def sample_observation(
    samples: list[dict[str, Any]],
    receipt: dict[str, Any],
    observed_at: float,
    transfer: Transfer,
) -> None:
    sample_receipt(samples, receipt)
    sample = samples[-1]
    if "observed_at_monotonic" not in sample:
        sample.update(
            observed_at_monotonic=observed_at,
            submitted_at_monotonic=transfer.submitted_at,
            submission_result_at_monotonic=transfer.result_at,
            accepted_at_monotonic=transfer.result_at if transfer.accepted else None,
        )


class AdaptiveMeasurements:
    """Record worker events between barriers and retain bounded cohort summaries."""

    def __init__(self) -> None:
        self._lock = Lock()
        self._phase: Phase | None = None
        self._last_end: float | None = None
        self._cohorts: list[Cohort] = []
        self._pending: dict[str, Transfer] = {}
        self._backlog = 0
        self.receipt_samples: list[dict[str, Any]] = []

    def begin(self, name: str, rate_tps: int, start: float, offer_end: float) -> None:
        with self._lock:
            if (
                self._phase is not None
                or offer_end < start
                or (self._last_end is not None and start < self._last_end)
            ):
                raise WorkloadError("Invalid adaptive phase start.")
            cohort = Cohort(name, rate_tps, start, offer_end)
            self._phase = Phase(
                cohort,
                self._backlog,
                len(self._pending) - self._backlog,
                self._backlog,
            )
            if name != "drain":
                self._cohorts.append(cohort)

    def _active_phase(self) -> Phase:
        if self._phase is None:
            raise WorkloadError("No active adaptive phase.")
        return self._phase

    def _record_event(self, start: float, end: float) -> Phase:
        phase = self._active_phase()
        if start < phase.cohort.start or end < start:
            raise WorkloadError("Adaptive event falls outside its phase.")
        phase.latest_event = (
            end if phase.latest_event is None else max(phase.latest_event, end)
        )
        return phase

    def accept(
        self, tx_hash: str, submitted_at: float, accepted_at: float, accepted: bool
    ) -> None:
        with self._lock:
            phase = self._active_phase()
            cohort = phase.cohort
            if (
                cohort.rate_tps <= 0
                or submitted_at >= cohort.offer_end
                or tx_hash in self._pending
            ):
                raise WorkloadError("Invalid adaptive submission record.")
            self._record_event(submitted_at, accepted_at)
            self._pending[tx_hash] = Transfer(
                cohort, submitted_at, accepted_at, accepted
            )
            if accepted:
                cohort.accepted += 1
                if (
                    cohort.first_acceptance is None
                    or accepted_at < cohort.first_acceptance
                ):
                    cohort.first_acceptance = accepted_at
                if (
                    cohort.last_acceptance is None
                    or accepted_at > cohort.last_acceptance
                ):
                    cohort.last_acceptance = accepted_at
                self._backlog += 1
                phase.backlog_peak = max(phase.backlog_peak, self._backlog)
            else:
                cohort.ambiguous += 1

    def receipt(
        self,
        tx_hash: str,
        receipt: dict[str, Any],
        observed_at: float,
        successful: bool,
    ) -> None:
        with self._lock:
            transfer = self._pending.get(tx_hash)
            if (
                transfer is None
                or receipt.get("transactionHash") != tx_hash
                or observed_at < transfer.result_at
            ):
                raise WorkloadError("Invalid adaptive receipt record.")
            phase = self._record_event(observed_at, observed_at)
            del self._pending[tx_hash]
            latency = observed_at - transfer.submitted_at
            if transfer.accepted:
                self._backlog -= 1
                transfer.cohort.accepted_latency.add(latency)
                phase.accepted_terminal += 1
                phase.accepted_successful += int(successful)
            else:
                transfer.cohort.ambiguous_latency.add(latency)
                phase.ambiguous_reconciled += 1
            if successful:
                phase.successful += 1
                for samples in (self.receipt_samples, phase.samples):
                    sample_observation(samples, receipt, observed_at, transfer)
            else:
                phase.failed += 1

    def record_poll(
        self,
        start: float,
        end: float,
        success: bool,
        overdue_seconds: float,
        *,
        unobserved: bool = False,
    ) -> None:
        with self._lock:
            phase = self._record_event(start, end)
            seconds = end - start
            phase.poll_latency.add(seconds)
            phase.poll_max_seconds = max(phase.poll_max_seconds, seconds)
            phase.poll_max_overdue_seconds = max(
                phase.poll_max_overdue_seconds, overdue_seconds
            )
            phase.poll_errors += int(not success)
            phase.poll_unobserved += int(unobserved)

    def record_submission(self, start: float, end: float) -> None:
        with self._lock:
            phase = self._record_event(start, end)
            seconds = end - start
            phase.submission_latency.add(seconds)
            phase.submission_max_seconds = max(phase.submission_max_seconds, seconds)

    def finish(self, end: float, counts: Sequence[Counts]) -> dict[str, Any]:
        with self._lock:
            phase = self._active_phase()
            cohort = phase.cohort
            if end < cohort.start or (
                phase.latest_event is not None and phase.latest_event >= end
            ):
                raise WorkloadError("Invalid adaptive phase end.")
            self._phase = None
            self._last_end = end
            duration = end - cohort.start
            counters = {
                name: sum(getattr(count, name) for count in counts)
                for name in GENERATOR_LIMITS
            }
            scheduled = sum(count.offered for count in counts)
            rejected = sum(count.rejected for count in counts)
            attempted = rejected + sum(
                count.accepted + count.submission_unknown for count in counts
            )
            ambiguous_end = len(self._pending) - self._backlog
            return {
                **counters,
                "name": cohort.name,
                "rate_tps": cohort.rate_tps,
                "offered_tps": cohort.rate_tps,
                "start_monotonic": cohort.start,
                "offered_end_monotonic": cohort.offer_end,
                "end_monotonic": end,
                "duration_seconds": duration,
                "scheduled": scheduled,
                "attempted": attempted,
                "rejected": rejected,
                "accepted": cohort.accepted,
                "successful_finalized": phase.successful,
                "accepted_successful_finalized": phase.accepted_successful,
                "accepted_terminal_receipts": phase.accepted_terminal,
                "failed_receipts": phase.failed,
                "first_acceptance_monotonic": cohort.first_acceptance,
                "last_acceptance_monotonic": cohort.last_acceptance,
                "scheduled_tps": scheduled / duration if duration else 0,
                "attempted_tps": attempted / duration if duration else 0,
                "achieved_submission_tps": attempted / duration if duration else 0,
                "accepted_tps": cohort.accepted / duration if duration else 0,
                "finalized_tps": phase.successful / duration if duration else 0,
                "generator_coverage": attempted / scheduled if scheduled else None,
                "backlog_start": phase.backlog_start,
                "backlog_end": self._backlog,
                "backlog_peak": phase.backlog_peak,
                "backlog_change": self._backlog - phase.backlog_start,
                "ambiguous_start": phase.ambiguous_start,
                "ambiguous_end": ambiguous_end,
                "ambiguous_submitted": cohort.ambiguous,
                "ambiguous_reconciled": phase.ambiguous_reconciled,
                "outstanding": self._backlog + ambiguous_end,
                "poll_calls": phase.poll_latency.count,
                "poll_errors": phase.poll_errors,
                "poll_unobserved": phase.poll_unobserved,
                "poll_max_seconds": phase.poll_max_seconds,
                "poll_max_overdue_seconds": phase.poll_max_overdue_seconds,
                "poll_latency": latency_report(phase.poll_latency),
                "submission_calls": phase.submission_latency.count,
                "submission_max_seconds": phase.submission_max_seconds,
                "submission_latency": latency_report(phase.submission_latency),
                "generator_limits": [
                    name for name in GENERATOR_LIMITS if counters[name]
                ],
                "receipt_samples": phase.samples,
            }

    def accepted_pending(self) -> set[str]:
        with self._lock:
            return {
                tx_hash
                for tx_hash, transfer in self._pending.items()
                if transfer.accepted
            }

    def outstanding(self) -> int:
        with self._lock:
            return len(self._pending)

    def report_cohorts(self, cutoff: float) -> list[dict[str, Any]]:
        with self._lock:
            remaining: dict[int, dict[bool, list[str]]] = {}
            for tx_hash, transfer in self._pending.items():
                sample = remaining.setdefault(id(transfer.cohort), {}).setdefault(
                    transfer.accepted, []
                )
                if len(sample) < PENDING_SAMPLE_LIMIT:
                    sample.append(tx_hash)
            return [
                {
                    "name": cohort.name,
                    "rate_tps": cohort.rate_tps,
                    "start_monotonic": cohort.start,
                    "offered_end_monotonic": cohort.offer_end,
                    "observation_cutoff_monotonic": cutoff,
                    "accepted": cohort.accepted,
                    **latency_report(cohort.accepted_latency),
                    "outstanding": cohort.accepted - cohort.accepted_latency.count,
                    "remaining_hashes": remaining.get(id(cohort), {}).get(True, []),
                    "ambiguous": {
                        "submitted": cohort.ambiguous,
                        **latency_report(cohort.ambiguous_latency),
                        "outstanding": cohort.ambiguous
                        - cohort.ambiguous_latency.count,
                        "remaining_hashes": remaining.get(id(cohort), {}).get(
                            False, []
                        ),
                    },
                }
                for cohort in self._cohorts
            ]


@dataclass(frozen=True)
class FinalizedBlock:
    height: int
    hash: str
    parent: str
    transactions: tuple[str, ...]


def read_block(payload: object) -> FinalizedBlock:
    if not isinstance(payload, dict):
        raise WorkloadError("The RPC did not return a finalized block.")
    number = payload.get("number")
    block_hash = payload.get("hash")
    parent = payload.get("parentHash")
    transactions = payload.get("transactions")
    if (
        not isinstance(number, str)
        or not BLOCK_QUANTITY.fullmatch(number)
        or not isinstance(block_hash, str)
        or not BLOCK_HASH.fullmatch(block_hash)
        or not isinstance(parent, str)
        or not BLOCK_HASH.fullmatch(parent)
        or not isinstance(transactions, list)
        or any(
            not isinstance(tx_hash, str) or not BLOCK_HASH.fullmatch(tx_hash)
            for tx_hash in transactions
        )
    ):
        raise WorkloadError("The RPC returned an invalid finalized block.")
    hashes = tuple(tx_hash.lower() for tx_hash in transactions)
    if len(set(hashes)) != len(hashes):
        raise WorkloadError("A finalized block contains duplicate transaction hashes.")
    return FinalizedBlock(int(number, 16), block_hash.lower(), parent.lower(), hashes)


def read_blocks(
    rpc: Rpc, heights: Sequence[int], deadline: float
) -> list[FinalizedBlock]:
    replies = rpc.batch(
        "eth_getBlockByNumber", [[hex(height), False] for height in heights], deadline
    )
    if len(replies) != len(heights):
        raise WorkloadError("The RPC returned an incomplete finalized block batch.")
    blocks = [read_block(reply) for reply in replies]
    if any(
        block.height != height for block, height in zip(blocks, heights, strict=True)
    ):
        raise WorkloadError("The RPC returned a finalized block at the wrong height.")
    return blocks


def scan_blocks(
    rpc: Rpc, previous: FinalizedBlock, head: FinalizedBlock, deadline: float
) -> Iterator[FinalizedBlock]:
    parent = previous
    for first in range(previous.height + 1, head.height + 1, BLOCK_SCAN_BATCH_SIZE):
        end = min(first + BLOCK_SCAN_BATCH_SIZE, head.height + 1)
        heights = range(first, min(end, head.height))
        blocks = read_blocks(rpc, heights, deadline) if heights else []
        if end > head.height:
            blocks.append(head)
        for block in blocks:
            if block.height != parent.height + 1 or block.parent != parent.hash:
                raise WorkloadError(
                    "Finalized RPC blocks do not form a continuous chain."
                )
            yield block
            parent = block


def receipt_claims(
    receipt_samples: Sequence[Mapping[str, Any]],
    head: FinalizedBlock,
) -> list[tuple[int, str, str]]:
    claims = []
    for sample in receipt_samples:
        number = sample.get("blockNumber")
        block_hash = sample.get("blockHash")
        tx_hash = sample.get("transactionHash")
        if (
            not isinstance(number, str)
            or not BLOCK_QUANTITY.fullmatch(number)
            or not isinstance(block_hash, str)
            or not BLOCK_HASH.fullmatch(block_hash)
            or not isinstance(tx_hash, str)
            or not BLOCK_HASH.fullmatch(tx_hash)
        ):
            raise WorkloadError(
                "A sampled receipt has invalid block or transaction identity."
            )
        height = int(number, 16)
        if height > head.height:
            raise WorkloadError("A sampled receipt is ahead of the finalized RPC head.")
        claims.append((height, block_hash.lower(), tx_hash.lower()))
    return claims


def check_receipts(
    rpc: Rpc,
    claims: Sequence[tuple[int, str, str]],
    known_blocks: Sequence[FinalizedBlock],
    deadline: float,
) -> None:
    blocks = {block.height: block for block in known_blocks}
    missing = sorted({height for height, _, _ in claims if height not in blocks})
    if missing:
        blocks.update(
            (block.height, block) for block in read_blocks(rpc, missing, deadline)
        )
    for height, block_hash, tx_hash in claims:
        block = blocks[height]
        if block.hash != block_hash or tx_hash not in block.transactions:
            raise WorkloadError(
                "A sampled receipt disagrees with its finalized RPC block."
            )


class ChainSampler:
    """Check finalized block continuity and locate workload hashes awaiting receipts."""

    def __init__(self) -> None:
        self._head: FinalizedBlock | None = None
        self._finalized_pending: set[str] = set()

    def sample(
        self,
        rpc: Rpc,
        accepted_pending: set[str],
        deadline: float,
        *,
        receipt_samples: Sequence[Mapping[str, Any]] = (),
    ) -> dict[str, Any]:
        start = time.monotonic()
        previous = self._head
        head: FinalizedBlock | None = None
        scanned: list[dict[str, Any]] = []
        issues: list[str] = []
        errors: list[str] = []
        pending = {tx_hash.lower() for tx_hash in accepted_pending}
        finalized_pending = self._finalized_pending & pending
        advance: int | None = None
        receipts_checked = 0
        try:
            head = read_block(
                rpc.call("eth_getBlockByNumber", ["finalized", False], deadline)
            )
            advance = head.height - previous.height if previous is not None else 0
            if advance < 0:
                raise WorkloadError("The finalized RPC height decreased.")
            blocks: Iterator[FinalizedBlock] = iter(())
            if previous is None:
                blocks = iter((head,))
            elif advance == 0:
                if head != previous:
                    raise WorkloadError(
                        "The finalized RPC block changed at the same height."
                    )
            elif advance > MAX_SCANNED_BLOCKS:
                issues.append("The finalized block scan limit was exceeded.")
            else:
                blocks = scan_blocks(rpc, previous, head, deadline)
            if len(receipt_samples) > RECEIPT_SAMPLE_LIMIT:
                issues.append("The finalized receipt sample limit was exceeded.")
            samples = receipt_samples[:RECEIPT_SAMPLE_LIMIT]
            claims = receipt_claims(samples, head)
            receipt_heights = {height for height, _, _ in claims}
            receipt_blocks = [head]
            if previous is not None:
                receipt_blocks.append(previous)
            scans = []
            matched_pending = finalized_pending.copy()
            for block in blocks:
                if block.height in receipt_heights:
                    receipt_blocks.append(block)
                matched = pending.intersection(block.transactions)
                if matched_pending & matched:
                    raise WorkloadError(
                        "A pending transaction hash occurs in multiple finalized RPC blocks."
                    )
                matched_pending.update(matched)
                scans.append(
                    {
                        "height": block.height,
                        "hash": block.hash,
                        "transaction_count": len(block.transactions),
                        "workload_pending_count": len(matched),
                    }
                )
            if claims:
                check_receipts(rpc, claims, receipt_blocks, deadline)
                receipts_checked = len(claims)
            scanned = scans
            finalized_pending = matched_pending
        except WorkloadError as error:
            errors.append(str(error))
            issues.extend(errors)
        end = time.monotonic()
        if not issues and end >= deadline:
            issues.append(
                "The finalized block observation finished after its deadline."
            )
        if not issues:
            self._head = head
            self._finalized_pending = finalized_pending
        return {
            "previous_height": previous.height if previous is not None else None,
            "previous_hash": previous.hash if previous is not None else None,
            "height": head.height if head is not None else None,
            "hash": head.hash if head is not None else None,
            "height_advance": advance,
            "sampled_blocks": scanned,
            "finalized_pending": len(finalized_pending),
            "receipt_samples": len(receipt_samples),
            "receipt_samples_checked": receipts_checked,
            "issues": issues,
            "errors": errors,
            "sample_started_at": start,
            "sampled_at": end,
            "duration_seconds": end - start,
        }
