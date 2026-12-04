"""Bounded latency summaries and receipt samples for transfer scenarios."""

import math
from dataclasses import dataclass, field
from typing import Any

RECEIPT_SAMPLE_LIMIT = 4
SOAK_WINDOW_LIMIT = 256


class LatencyDistribution:
    """Nearest-rank latency estimates with a fixed number of buckets.

    Buckets are one millisecond wide up to one second. Above one second,
    each doubling of latency has 64 buckets, up to 2**21 seconds.
    Return the largest observed value in the bucket for the requested rank.
    """

    def __init__(self) -> None:
        self.buckets: dict[int, tuple[int, float, float]] = {}
        self.count = 0

    def add(self, seconds: float) -> None:
        if seconds < 1:
            bucket = int(seconds * 1000)
        elif seconds >= 2**21:
            bucket = 1000 + 64 * 21
        else:
            fraction, exponent = math.frexp(seconds)
            bucket = 1000 + 64 * (exponent - 1) + int(128 * (fraction - 0.5))
        count, minimum, maximum = self.buckets.get(bucket, (0, seconds, seconds))
        self.buckets[bucket] = count + 1, min(minimum, seconds), max(maximum, seconds)
        self.count += 1

    def percentile(self, fraction: float) -> float | None:
        bounds = self.rank_bounds(math.ceil(fraction * self.count))
        return bounds[1] if bounds is not None else None

    def rank_bounds(self, rank: int) -> tuple[float, float] | None:
        if not 1 <= rank <= self.count:
            return None
        for _, (count, minimum, maximum) in sorted(self.buckets.items()):
            rank -= count
            if rank <= 0:
                return minimum, maximum
        return None


def sample_receipt(samples: list[dict[str, Any]], receipt: dict[str, Any]) -> None:
    if any(sample["blockHash"] == receipt["blockHash"] for sample in samples):
        return
    sample = {
        key: receipt[key]
        for key in ("transactionHash", "blockHash", "blockNumber", "status")
    }
    if len(samples) < RECEIPT_SAMPLE_LIMIT:
        samples.append(sample)
    else:
        samples[-1] = sample


@dataclass
class ReceiptMeasurements:
    successful: int = 0
    failed: int = 0
    latency: LatencyDistribution = field(default_factory=LatencyDistribution)
    samples: list[dict[str, Any]] = field(default_factory=list)

    def add(self, receipt: dict[str, Any], latency: float, successful: bool) -> None:
        if successful:
            self.successful += 1
            self.latency.add(latency)
            sample_receipt(self.samples, receipt)
        else:
            self.failed += 1

    def report(self, duration: float) -> dict[str, Any]:
        return {
            "finalized": self.successful + self.failed,
            "successful_finalized": self.successful,
            "failed_receipts": self.failed,
            "finalized_tps": self.successful / duration if duration > 0 else 0,
            "median_finalization_seconds": self.latency.percentile(0.5),
            "p95_finalization_seconds": self.latency.percentile(0.95),
            "receipt_samples": self.samples,
        }
