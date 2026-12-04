"""Run the monitoring configuration against synthetic RPC and exporter endpoints."""

import argparse
import json
import os
import socket
import ssl
import subprocess
import threading
import time
import urllib.parse
import urllib.request
from collections.abc import Callable, Iterator, Mapping, Sequence
from contextlib import ExitStack, contextmanager, suppress
from http.client import HTTPMessage
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path
from typing import Any

DEPLOYMENT = Path(__file__).resolve().parents[2] / "docs" / "deployment"
GENESIS = "0x" + "1" * 64
HASH = "0x" + "2" * 64
OTHER = "0x" + "3" * 64
SECRET = "fixture-credential"
LABELS = 'validator="validator-1",network="replace-with-network"'


def wait(check: Callable[[], bool]) -> None:
    deadline = time.monotonic() + 15
    while time.monotonic() < deadline:
        try:
            if check():
                return
        except OSError:
            pass
        time.sleep(0.1)
    raise AssertionError("monitoring observation did not arrive")


def free_port() -> int:
    with socket.socket() as listener:
        listener.bind(("127.0.0.1", 0))
        return int(listener.getsockname()[1])


@contextmanager
def start(
    command: Sequence[str | Path], logs: Path, env: Mapping[str, str] | None = None
) -> Iterator[subprocess.Popen[bytes]]:
    print("Command:", json.dumps([str(part) for part in command]), flush=True)
    with logs.open("w") as output:
        process = subprocess.Popen(
            command, stdout=output, stderr=subprocess.STDOUT, env=env
        )
        try:
            yield process
        finally:
            if process.poll() is None:
                process.terminate()
            try:
                status = process.wait(timeout=8)
            except subprocess.TimeoutExpired:
                process.kill()
                status = process.wait()
            print(f"{logs.name}: exit {status}", flush=True)


@contextmanager
def fixture(
    respond: Callable[..., Any], tls: ssl.SSLContext | None = None
) -> Iterator[int]:
    class Handler(BaseHTTPRequestHandler):
        def log_message(self, *args: object) -> None:
            pass

        def send_body(self, status: int, body: bytes, content_type: str) -> None:
            self.send_response(status)
            self.send_header("Content-Type", content_type)
            self.send_header("Content-Length", str(len(body)))
            self.end_headers()
            # The timeout fixture closes the client before replying.
            with suppress(OSError):
                self.wfile.write(body)

        def do_GET(self) -> None:
            self.send_body(200, respond(), "text/plain; version=0.0.4")

        def do_POST(self) -> None:
            request = json.loads(self.rfile.read(int(self.headers["Content-Length"])))
            status, response = respond(request, self.headers)
            self.send_body(status, json.dumps(response).encode(), "application/json")

    with ThreadingHTTPServer(("127.0.0.1", 0), Handler) as server:
        if tls:
            server.socket = tls.wrap_socket(server.socket, server_side=True)
        worker = threading.Thread(target=server.serve_forever, daemon=True)
        worker.start()
        try:
            yield server.server_port
        finally:
            server.shutdown()
            worker.join()


class Chain:
    def __init__(self, height: int) -> None:
        self.height = height
        self.hash = HASH
        self.chain_id = "0x539"
        self.genesis = GENESIS
        self.available = True
        self.wrong_height = False
        self.requested: list[int] = []

    def respond(
        self, request: dict[str, Any], _headers: HTTPMessage
    ) -> tuple[int, dict[str, Any]]:
        if not self.available:
            return 503, {}
        assert request["jsonrpc"] == "2.0"
        method = request["method"]
        result: str | dict[str, str]
        if method == "eth_chainId":
            result = self.chain_id
        elif method == "eth_blockNumber":
            result = hex(self.height)
        else:
            assert method == "eth_getBlockByNumber"
            number, full = request["params"]
            assert full is False
            number = int(number, 16)
            self.requested.append(number)
            assert number <= self.height
            returned_height = number + 1 if number and self.wrong_height else number
            result = {
                "number": hex(returned_height),
                "hash": self.genesis if number == 0 else self.hash,
            }
        return 200, {"jsonrpc": "2.0", "id": request["id"], "result": result}


def run(work: Path, prometheus: Path) -> None:
    validator = Chain(11)
    reference = Chain(14)
    rpc_state = {"mode": "valid"}
    fixture_env = dict(
        os.environ, NO_PROXY="localhost,127.0.0.1", no_proxy="localhost,127.0.0.1"
    )

    def external(
        request: dict[str, Any], headers: HTTPMessage
    ) -> tuple[int, dict[str, Any]]:
        assert headers["Authorization"] == f"Bearer {SECRET}"
        if rpc_state["mode"] == "timeout":
            time.sleep(1)
        if rpc_state["mode"] == "protocol_error":
            return 200, {
                "jsonrpc": "2.0",
                "id": request["id"],
                "error": {"code": -32603, "message": SECRET},
            }
        if rpc_state["mode"] == "invalid_id":
            return 200, {"jsonrpc": "2.0", "id": "wrong", "result": "0x1"}
        if rpc_state["mode"] == "invalid_version":
            return 200, {"jsonrpc": "1.0", "id": request["id"], "result": "0x1"}
        if rpc_state["mode"] == "invalid_result":
            return 200, {"jsonrpc": "2.0", "id": request["id"], "result": "0x01"}
        if rpc_state["mode"] == "http_error":
            return 502, {"jsonrpc": "2.0", "id": request["id"], "result": "0x1"}
        upstream = urllib.request.Request(
            f"http://127.0.0.1:{validator_port}/",
            data=json.dumps(request).encode(),
            headers={"Content-Type": "application/json"},
        )
        with urllib.request.urlopen(upstream, timeout=2) as reply:
            return reply.status, json.load(reply)

    def disk() -> bytes:
        rows = [
            'node_filesystem_avail_bytes{device="/dev/disk",mountpoint="/data",fstype="ext4"} 42000000000',
            'node_filesystem_avail_bytes{device="/dev/disk",mountpoint="/wrong",fstype="ext4"} 1',
            'node_filesystem_size_bytes{device="/dev/disk",mountpoint="/data",fstype="ext4"} 50000000000',
            'node_filesystem_files{device="/dev/disk",mountpoint="/data",fstype="ext4"} 1000',
            'node_filesystem_files_free{device="/dev/disk",mountpoint="/data",fstype="ext4"} 900',
            'node_disk_writes_completed_total{device="disk"} 20',
            'node_disk_writes_completed_total{device="wrong"} 99',
            'node_disk_write_time_seconds_total{device="disk"} 1',
        ]
        return ("\n".join(rows) + "\n").encode()

    cert, key = work / "fixture.pem", work / "fixture.key"
    certificate = [
        "openssl",
        "req",
        "-x509",
        "-newkey",
        "rsa:2048",
        "-nodes",
        "-days",
        "1",
        "-subj",
        "/CN=localhost",
        "-addext",
        "subjectAltName=DNS:localhost",
        "-keyout",
        str(key),
        "-out",
        str(cert),
    ]
    print("Command:", json.dumps(certificate), flush=True)
    subprocess.run(
        certificate, check=True, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL
    )
    context = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
    context.load_cert_chain(cert, key)
    fixture_env["CURL_CA_BUNDLE"] = str(cert)
    headers = work / "fixture-headers"
    headers.touch(mode=0o600)
    headers.write_text(f"Authorization: Bearer {SECRET}\n")

    with ExitStack() as stack:
        validator_port = stack.enter_context(fixture(validator.respond))
        reference_port = stack.enter_context(fixture(reference.respond))
        external_port = stack.enter_context(fixture(external, context))
        disk_port = stack.enter_context(fixture(disk))
        chain_port, rpc_port, prom_port = (free_port() for _ in range(3))
        configs = {
            "chain": dict(
                mode="chain",
                chain_id="0x539",
                genesis_hash=GENESIS,
                validator={"url": f"http://127.0.0.1:{validator_port}/"},
                reference={"url": f"http://127.0.0.1:{reference_port}/"},
            ),
            "rpc": dict(
                mode="rpc",
                timeout_seconds=0.5,
                endpoint={
                    "url": f"https://localhost:{external_port}/",
                    "header_file": str(headers),
                },
            ),
        }
        for mode, port in (("chain", chain_port), ("rpc", rpc_port)):
            path = work / f"{mode}.json"
            path.write_text(json.dumps(configs[mode]))
            stack.enter_context(
                start(
                    [
                        "python3",
                        DEPLOYMENT / "probe.py",
                        "--port",
                        str(port),
                        "--config",
                        path,
                    ],
                    work / f"{mode}.log",
                    fixture_env,
                )
            )
        config = (DEPLOYMENT / "prometheus.example.yml").read_text()
        for old, new in {
            "validator-metrics.example.invalid:9091": f"127.0.0.1:{disk_port}",
            "chain-check.example.invalid:9821": f"127.0.0.1:{chain_port}",
            "client-network-check.example.invalid:9822": f"127.0.0.1:{rpc_port}",
            "validator-host-exporter.example.invalid:9100": f"127.0.0.1:{disk_port}",
            "/dev/mapper/replace-with-data-volume": "/dev/disk",
            "/srv/validator-data": "/data",
            "dm-0": "disk",
            "rustaxa.rules.yml": str(DEPLOYMENT / "rustaxa.rules.yml"),
            "scrape_interval: 1m": "scrape_interval: 1s",
            "scrape_interval: 30s": "scrape_interval: 1s",
            "evaluation_interval: 30s": "evaluation_interval: 1s",
            "scrape_timeout: 15s": "scrape_timeout: 1s",
            "scrape_timeout: 8s": "scrape_timeout: 1s",
            "  scrape_interval: 1s\n  evaluation_interval": "  scrape_interval: 1s\n  scrape_timeout: 1s\n  evaluation_interval",
        }.items():
            config = config.replace(old, new)
        config_path = work / "prometheus.yml"
        config_path.write_text(config)
        stack.enter_context(
            start(
                [
                    prometheus,
                    f"--config.file={config_path}",
                    f"--storage.tsdb.path={work / 'tsdb'}",
                    f"--web.listen-address=127.0.0.1:{prom_port}",
                ],
                work / "prometheus.log",
            )
        )

        def query(expr: str) -> list[float]:
            url = (
                f"http://127.0.0.1:{prom_port}/api/v1/query?"
                + urllib.parse.urlencode({"query": expr})
            )
            with urllib.request.urlopen(url, timeout=2) as response:
                data = json.load(response)
            return [float(item["value"][1]) for item in data["data"]["result"]]

        def assert_query(expr: str, expected: list[float]) -> None:
            wait(lambda: query(expr) == expected)
            print(json.dumps({"query": expr, "values": query(expr)}), flush=True)

        def chain_outcome(outcome: str) -> None:
            assert_query(f'rustaxa_monitor_chain_outcome{{outcome="{outcome}"}}', [1])

        chain_outcome("agreement")
        assert_query("rustaxa_monitor_chain_lag_blocks", [3])
        assert_query("rustaxa_monitor_chain_height", [11])
        assert set(validator.requested) == set(reference.requested) == {0, 11}
        reference.hash = OTHER
        chain_outcome("mismatch")
        assert_query("rustaxa_monitor_chain_height", [11])
        reference.available = False
        chain_outcome("unavailable")
        assert_query("rustaxa_monitor_chain_height", [])
        assert_query("rustaxa_monitor_chain_lag_blocks", [])
        reference.available = True
        reference.hash = HASH
        chain_outcome("agreement")
        reference.genesis = OTHER
        chain_outcome("unavailable")
        reference.genesis = GENESIS
        chain_outcome("agreement")
        reference.chain_id = "0x540"
        chain_outcome("unavailable")
        reference.chain_id = "0x539"
        chain_outcome("agreement")
        reference.wrong_height = True
        chain_outcome("unavailable")
        assert_query("rustaxa_monitor_chain_lag_blocks", [3])
        reference.wrong_height = False
        chain_outcome("agreement")

        assert_query("rustaxa_monitor_rpc_success", [1])
        for mode, reason in (
            ("protocol_error", "rpc_error"),
            ("timeout", "timeout"),
            ("invalid_id", "invalid_envelope"),
            ("invalid_version", "invalid_envelope"),
            ("invalid_result", "invalid_quantity"),
            ("http_error", "http_status"),
        ):
            mark = len((work / "rpc.log").read_text())
            rpc_state["mode"] = mode
            assert_query("rustaxa_monitor_rpc_success", [0])

            def saw_reason(reason: str = reason, mark: int = mark) -> bool:
                return f'"reason": "{reason}"' in (work / "rpc.log").read_text()[mark:]

            wait(saw_reason)
            assert_query("count(rustaxa_monitor_rpc_duration_seconds > 0)", [1])
            if mode == "timeout":
                assert_query(
                    "count(rustaxa_monitor_rpc_duration_seconds >= 0.4 "
                    "and rustaxa_monitor_rpc_duration_seconds < 0.8)",
                    [1],
                )
            rpc_state["mode"] = "valid"
            assert_query("rustaxa_monitor_rpc_success", [1])
        assert_query(f"rustaxa:data_available_bytes{{{LABELS}}}", [42_000_000_000])
        assert_query(f"rustaxa:data_inodes_free_ratio{{{LABELS}}}", [0.9])
        assert_query(
            'node_disk_writes_completed_total{job="rustaxa-volume",device="disk"}', [20]
        )
        assert_query(
            'node_disk_writes_completed_total{job="rustaxa-volume",device="wrong"}', []
        )

    chain_logs = [
        json.loads(line) for line in (work / "chain.log").read_text().splitlines()
    ]
    assert any(
        row.get("outcome") == "mismatch"
        and row["height"] == 11
        and row["validator_hash"] == row["confirmation_validator_hash"] == HASH
        and row["reference_hash"] == row["confirmation_reference_hash"] == OTHER
        for row in chain_logs
    )
    assert SECRET not in (work / "rpc.log").read_text()
    headers.unlink()
    key.unlink()
    print("Pipeline checks passed.", flush=True)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--prometheus", required=True, type=Path)
    parser.add_argument("--evidence", required=True, type=Path)
    args = parser.parse_args()
    args.evidence.mkdir(mode=0o700)
    run(args.evidence.resolve(), args.prometheus.resolve())
