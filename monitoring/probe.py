#!/usr/bin/env python3
"""Expose a bounded Rustaxa deployment check on a private Prometheus listener."""

import argparse
import json
import math
import re
import subprocess
import time
from collections.abc import Callable, Sequence
from http.server import BaseHTTPRequestHandler, HTTPServer
from pathlib import Path
from socket import socket
from typing import Any, NoReturn
from urllib.parse import urlsplit

OUTCOMES = ("agreement", "mismatch", "unavailable")
BODY_LIMIT = 8 * 1024 * 1024


class CheckError(Exception):
    """A bounded diagnostic reason that is safe to log."""


def quantity(value: object) -> int:
    if isinstance(value, str) and re.fullmatch(
        r"0x(?:0|[1-9a-fA-F][0-9a-fA-F]{0,15})", value
    ):
        return int(value, 16)
    raise CheckError("invalid_quantity")


def block_hash(value: object) -> str:
    if isinstance(value, str) and re.fullmatch(r"0x[0-9a-fA-F]{64}", value):
        return value.lower()
    raise CheckError("invalid_hash")


def json_object(pairs: list[tuple[str, object]]) -> dict[str, object]:
    result = {}
    for key, value in pairs:
        if key in result:
            raise ValueError("duplicate JSON object key")
        result[key] = value
    return result


def invalid_constant(_value: str) -> NoReturn:
    raise ValueError("invalid JSON constant")


class Endpoint:
    def __init__(self, config: dict[str, str], https: bool = False) -> None:
        self.url = config["url"]
        parsed = urlsplit(self.url)
        if (
            parsed.scheme not in (("https",) if https else ("http", "https"))
            or not parsed.hostname
            or parsed.username is not None
            or self.url != parsed.geturl()
            or parsed.query
            or parsed.fragment
            or any(c.isspace() for c in self.url)
        ):
            raise ValueError("invalid endpoint URL")
        self.headers = config.get("header_file")
        if self.headers is not None and not Path(self.headers).is_absolute():
            raise ValueError("header file must be an absolute path")

    def call(self, method: str, params: Sequence[object], deadline: float) -> object:
        left = deadline - time.monotonic()
        if left < 0.01:
            raise CheckError("timeout")
        budget = min(left, 5)
        command = [
            "curl",
            "--disable",
            "--silent",
            "--globoff",
            "--max-time",
            f"{budget:.3f}",
            "--connect-timeout",
            f"{min(budget, 2):.3f}",
            "--max-filesize",
            str(BODY_LIMIT),
            "--header",
            "Content-Type: application/json",
            "--write-out",
            "\n%{http_code}",
            "--data-binary",
            "@-",
        ]
        if self.headers:
            command.extend(["--header", "@" + self.headers])
        command.extend(["--url", self.url])
        payload = json.dumps(
            {
                "jsonrpc": "2.0",
                "id": "rustaxa-monitor",
                "method": method,
                "params": params,
            }
        ).encode()
        try:
            reply = subprocess.run(
                command,
                input=payload,
                stdout=subprocess.PIPE,
                stderr=subprocess.DEVNULL,
                timeout=left,
            )
        except subprocess.TimeoutExpired:
            raise CheckError("timeout") from None
        except OSError:
            raise CheckError("client_failure") from None
        if reply.returncode == 28:
            raise CheckError("timeout")
        if reply.returncode:
            raise CheckError("transport_failure")
        body, _, status = reply.stdout.rpartition(b"\n")
        if status != b"200":
            raise CheckError("http_status")
        try:
            response = json.loads(
                body, object_pairs_hook=json_object, parse_constant=invalid_constant
            )
        except (ValueError, RecursionError):
            raise CheckError("invalid_json") from None
        if (
            not isinstance(response, dict)
            or response.get("jsonrpc") != "2.0"
            or response.get("id") != "rustaxa-monitor"
        ):
            raise CheckError("invalid_envelope")
        if "error" in response:
            raise CheckError("rpc_error")
        if "result" not in response:
            raise CheckError("missing_result")
        return response["result"]

    def height(self, deadline: float) -> int:
        return quantity(self.call("eth_blockNumber", [], deadline))

    def hash_at(self, height: int, deadline: float) -> str:
        result = self.call("eth_getBlockByNumber", [hex(height), False], deadline)
        if not isinstance(result, dict) or quantity(result.get("number")) != height:
            raise CheckError("block_unavailable_or_wrong_height")
        return block_hash(result.get("hash"))


def check_chain(
    validator: Endpoint,
    reference: Endpoint,
    chain_id: int,
    genesis: str,
    deadline: float,
) -> dict[str, Any]:
    evidence: dict[str, Any] = {
        "event": "finalized_chain_comparison",
        "outcome": "unavailable",
    }
    stage = "identity"
    try:
        for role, endpoint in (("validator", validator), ("reference", reference)):
            stage = role + "_identity"
            observed_id = quantity(endpoint.call("eth_chainId", [], deadline))
            evidence[role + "_chain_id"] = hex(observed_id)
            if observed_id != chain_id:
                raise CheckError("unexpected_chain_id")
            observed_genesis = endpoint.hash_at(0, deadline)
            evidence[role + "_genesis_hash"] = observed_genesis
            if observed_genesis != genesis:
                raise CheckError("unexpected_genesis")
        stage = "validator_head"
        evidence["validator_head"] = validator.height(deadline)
        stage = "reference_head"
        evidence["reference_head"] = reference.height(deadline)
        height = min(evidence["validator_head"], evidence["reference_head"])
        if height == 0:
            raise CheckError("no_common_post_genesis_block")
        evidence["height"] = height
        stage = "validator_hash"
        evidence["validator_hash"] = validator.hash_at(height, deadline)
        stage = "reference_hash"
        evidence["reference_hash"] = reference.hash_at(height, deadline)
        first = evidence["validator_hash"], evidence["reference_hash"]
        if first[0] == first[1]:
            evidence["outcome"] = "agreement"
        else:
            stage = "confirm_hashes"
            confirmed = (
                validator.hash_at(height, deadline),
                reference.hash_at(height, deadline),
            )
            (
                evidence["confirmation_validator_hash"],
                evidence["confirmation_reference_hash"],
            ) = confirmed
            if confirmed != first:
                raise CheckError("unstable_hash")
            evidence["outcome"] = "mismatch"
    except CheckError as error:
        evidence.update(stage=stage, reason=str(error))
    return evidence


def gauge(name: str, description: str, rows: Sequence[tuple[str, int | str]]) -> str:
    header = [f"# HELP {name} {description}", f"# TYPE {name} gauge"]
    return (
        "\n".join(header + [f"{name}{labels} {value}" for labels, value in rows]) + "\n"
    )


def chain_metrics(evidence: dict[str, Any], elapsed: float) -> str:
    result = gauge(
        "rustaxa_monitor_chain_outcome",
        "Most recent finalized comparison outcome.",
        [
            (f'{{outcome="{value}"}}', int(evidence["outcome"] == value))
            for value in OUTCOMES
        ],
    )
    if "reference_head" in evidence:
        lag = max(evidence["reference_head"] - evidence["validator_head"], 0)
        result += gauge(
            "rustaxa_monitor_chain_lag_blocks",
            "Finalized reference lead over validator.",
            [("", lag)],
        )
    if evidence["outcome"] != "unavailable":
        result += gauge(
            "rustaxa_monitor_chain_height",
            "Finalized block number compared.",
            [("", evidence["height"])],
        )
    return result + gauge(
        "rustaxa_monitor_chain_duration_seconds",
        "Elapsed comparison time.",
        [("", f"{elapsed:.6f}")],
    )


def load_check(path: Path) -> Callable[[float], tuple[str, dict[str, Any]]]:
    config = json.loads(path.read_text())
    mode = config["mode"]
    budget = float(config.get("timeout_seconds", 12 if mode == "chain" else 5))
    if not math.isfinite(budget) or not 0.1 <= budget <= 30:
        raise ValueError("invalid timeout")
    if mode == "chain":
        validator = Endpoint(config["validator"])
        reference = Endpoint(config["reference"])
        if validator.url == reference.url:
            raise ValueError("reference must use a different endpoint")
        chain_id = quantity(config["chain_id"])
        genesis = block_hash(config["genesis_hash"])

        def run(start: float) -> tuple[str, dict[str, Any]]:
            evidence = check_chain(
                validator, reference, chain_id, genesis, start + budget
            )
            return chain_metrics(evidence, time.monotonic() - start), evidence

    elif mode == "rpc":
        endpoint = Endpoint(config["endpoint"], https=True)

        def run(start: float) -> tuple[str, dict[str, Any]]:
            evidence: dict[str, Any] = {"event": "external_rpc_probe", "success": False}
            try:
                endpoint.height(start + budget)
                evidence["success"] = True
            except CheckError as error:
                evidence["reason"] = str(error)
            elapsed = time.monotonic() - start
            result = gauge(
                "rustaxa_monitor_rpc_success",
                "External JSON-RPC probe validated its reply.",
                [("", int(evidence["success"]))],
            )
            result += gauge(
                "rustaxa_monitor_rpc_duration_seconds",
                "Elapsed external JSON-RPC probe time.",
                [("", f"{elapsed:.6f}")],
            )
            return result, evidence
    else:
        raise ValueError("unknown mode")
    return run


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--config", type=Path, required=True)
    parser.add_argument("--listen", default="127.0.0.1")
    parser.add_argument("--port", type=int, required=True)
    args = parser.parse_args()
    try:
        run = load_check(args.config)
    except (CheckError, KeyError, OSError, TypeError, ValueError):
        parser.exit(2, "Invalid or unreadable monitoring configuration.\n")

    class Handler(BaseHTTPRequestHandler):
        def log_message(self, *args: object) -> None:
            pass

        def do_GET(self) -> None:
            if self.path != "/metrics":
                self.send_error(404)
                return
            start = time.monotonic()
            body, evidence = run(start)
            evidence["elapsed_seconds"] = round(time.monotonic() - start, 6)
            evidence["observed_at_unix_seconds"] = round(time.time(), 3)
            print(json.dumps(evidence, sort_keys=True), flush=True)
            payload = body.encode()
            self.send_response(200)
            self.send_header("Content-Type", "text/plain; version=0.0.4; charset=utf-8")
            self.send_header("Content-Length", str(len(payload)))
            self.end_headers()
            self.wfile.write(payload)

    class Server(HTTPServer):
        def get_request(self) -> tuple[socket, Any]:
            connection, address = super().get_request()
            connection.settimeout(5)
            return connection, address

        def handle_error(self, request: object, address: object) -> None:
            # A disconnected scraper can end the write. Do not log peer or request data.
            print('{"event":"monitor_scrape_failed"}', flush=True)

    with Server((args.listen, args.port), Handler) as server:
        server.serve_forever()


if __name__ == "__main__":
    main()
