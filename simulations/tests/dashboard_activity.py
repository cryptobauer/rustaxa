"""Check a live Compose dashboard while the dashboard activity service sends payments."""

import argparse
import json
import math
import sys
import time
from typing import Any

import requests

from simulations.framework.compose_dashboard import PAYMENT_RECIPIENT
from simulations.workloads.simulation_workload import (
    POLL_SECONDS,
    RPC_SECONDS,
    TRANSFER_VALUE,
    Rpc,
    WorkloadError,
)


def get(
    session: requests.Session, url: str, path: str, deadline: float
) -> requests.Response:
    wait = min(RPC_SECONDS, deadline - time.monotonic())
    if wait <= 0:
        raise WorkloadError("Timed out reading the dashboard.")
    return session.get(url + path, timeout=wait, allow_redirects=False)


def finalized_payment(rpc: Rpc, height: int, deadline: float) -> dict[str, Any] | None:
    block = rpc.call("eth_getBlockByNumber", [hex(height), True], deadline)
    for transaction in block["transactions"]:
        if (
            (transaction.get("to") or "").lower() != PAYMENT_RECIPIENT.lower()
            or int(transaction["value"], 16) != TRANSFER_VALUE
            or transaction["input"] != "0x"
        ):
            continue
        receipt = rpc.call("eth_getTransactionReceipt", [transaction["hash"]], deadline)
        if (
            receipt is not None
            and receipt["transactionHash"] == transaction["hash"]
            and receipt["blockHash"] == block["hash"]
            and int(receipt["status"], 16) == 1
        ):
            return {
                "hash": transaction["hash"],
                "period": height,
                "block_hash": block["hash"],
            }
    return None


def wait_payment(rpc: Rpc, after: int, deadline: float) -> dict[str, Any]:
    while time.monotonic() < deadline:
        head = int(rpc.call("eth_blockNumber", [], deadline), 16)
        for height in range(after + 1, head + 1):
            if payment := finalized_payment(rpc, height, deadline):
                return payment
        after = head
        time.sleep(min(POLL_SECONDS, max(0, deadline - time.monotonic())))
    raise WorkloadError("No later finalized dashboard payment arrived.")


def wait_detail(
    session: requests.Session, url: str, payment: dict[str, Any], deadline: float
) -> tuple[int, int]:
    while time.monotonic() < deadline:
        response = get(session, url, "/snapshot.json", deadline)
        if response.ok:
            snapshot = response.json()
            if snapshot["finalized_period"] >= payment["period"]:
                detail = get(
                    session,
                    url,
                    "/detail/transaction/" + payment["hash"] + "?offset=0&limit=25",
                    deadline,
                )
                envelope = detail.json()
                if detail.ok and envelope["status"] == "available":
                    data = envelope["data"]
                    if (
                        data["hash"] != payment["hash"]
                        or int(data["period"]) != payment["period"]
                        or data["block_hash"] != payment["block_hash"]
                        or data["to"].lower() != PAYMENT_RECIPIENT.lower()
                        or int(data["value_wei"]) != TRANSFER_VALUE
                        or data["success"] is not True
                    ):
                        raise WorkloadError(
                            "Dashboard detail does not match the finalized payment."
                        )
                    return int(snapshot["finalized_period"]), int(snapshot["sequence"])
                if envelope["status"] not in ("busy", "pending", "unavailable"):
                    raise WorkloadError(
                        "Dashboard detail returned an unexpected status."
                    )
        time.sleep(min(POLL_SECONDS, max(0, deadline - time.monotonic())))
    raise WorkloadError("The dashboard did not show the finalized payment.")


def check(rpc_url: str, dashboard_url: str, timeout: float) -> dict[str, Any]:
    deadline = time.monotonic() + timeout
    with requests.Session() as session, Rpc(rpc_url) as rpc:
        session.trust_env = False
        page = get(session, dashboard_url, "/", deadline)
        page.raise_for_status()
        if page.status_code != 200 or "Rustaxa validator dashboard" not in page.text:
            raise WorkloadError("The dashboard page did not load.")
        for path in ("/dashboard.css", "/dashboard.js"):
            asset = get(session, dashboard_url, path, deadline)
            if asset.status_code != 200 or not asset.content:
                raise WorkloadError("A dashboard asset did not load.")

        head = int(rpc.call("eth_blockNumber", [], deadline), 16)
        first = wait_payment(rpc, head, deadline)
        displayed_period, first_sequence = wait_detail(
            session, dashboard_url, first, deadline
        )
        head_at_open = max(
            displayed_period, int(rpc.call("eth_blockNumber", [], deadline), 16)
        )
        later = wait_payment(rpc, head_at_open, deadline)
        _, later_sequence = wait_detail(session, dashboard_url, later, deadline)
        _, rechecked_sequence = wait_detail(session, dashboard_url, first, deadline)
        if not first_sequence < later_sequence <= rechecked_sequence:
            raise WorkloadError(
                "Dashboard snapshot did not advance during the payment check."
            )
        return {
            "passed": True,
            "first_payment": first,
            "head_at_detail_open": head_at_open,
            "later_payment": later,
            "snapshot_sequence_at_open": first_sequence,
            "snapshot_sequence_at_recheck": rechecked_sequence,
        }


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--rpc", required=True)
    parser.add_argument("--dashboard", default="http://127.0.0.1:8080")
    parser.add_argument("--timeout", type=float, default=120)
    args = parser.parse_args()
    if not math.isfinite(args.timeout) or args.timeout <= 0:
        parser.error("--timeout must be finite and positive.")
    try:
        result = check(args.rpc, args.dashboard.rstrip("/"), args.timeout)
    except WorkloadError as error:
        print(error, file=sys.stderr)
        return 1
    except (requests.RequestException, ValueError, KeyError, TypeError) as error:
        print(f"Dashboard check failed ({type(error).__name__}).", file=sys.stderr)
        return 1
    print(json.dumps(result, indent=2, sort_keys=True))
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
