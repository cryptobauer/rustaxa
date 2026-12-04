#!/usr/bin/env python3
"""Manage an isolated Rustaxa simulation."""

import argparse
import fcntl
import hashlib
import ipaddress
import json
import os
import platform
import re
import shutil
import subprocess
import sys
import tempfile
import time
from collections.abc import Callable, Iterator, Sequence
from concurrent.futures import ThreadPoolExecutor
from contextlib import contextmanager
from pathlib import Path
from threading import Event
from typing import Any, TypeVar
from urllib.request import ProxyHandler, Request, build_opener

T = TypeVar("T")


HERE = Path(__file__).resolve().parents[1]
REPO = HERE.parent
HTTP = build_opener(ProxyHandler({}))
PORT = 7777
RPC_NODE = "rpc-node-0"
EVIDENCE_FILES = {
    "nodes.log",
    "topology.json",
    "environment.json",
    "status.json",
    "resources.json",
    "readiness-error.txt",
    "readiness-failure.json",
    "failed-startup.log",
    "scenario-report.json",
}
EVIDENCE_REPORT = re.compile(
    r"(?:receipt-0x[0-9a-fA-F]{64}|(?:demo|load|stress)-[0-9]+)\.json"
)


class SimulationError(Exception):
    pass


def write_json(path: Path, value: object) -> None:
    with tempfile.NamedTemporaryFile(mode="w", dir=path.parent, delete=False) as output:
        json.dump(value, output, indent=2)
        output.write("\n")
    os.replace(output.name, path)


def digest(path: Path) -> str:
    return hashlib.sha256(path.read_bytes()).hexdigest()


def remaining(deadline: float | None, cap: float) -> float:
    if deadline is None:
        return cap
    seconds = deadline - time.monotonic()
    if seconds <= 0:
        raise SimulationError("Deadline reached")
    return min(cap, seconds)


def call(url: str, method: str, *params: object, timeout: float = 2) -> Any:
    request = Request(
        url,
        json.dumps(
            {"jsonrpc": "2.0", "id": 1, "method": method, "params": params}
        ).encode(),
        {"Content-Type": "application/json"},
    )
    with HTTP.open(request, timeout=timeout) as response:
        reply = json.load(response)
    if "error" in reply:
        raise SimulationError(
            f"{method} returned RPC error {reply['error'].get('code')}"
        )
    return reply["result"]


def execute(
    command: Sequence[str],
    *,
    capture: bool = True,
    check: bool = True,
    timeout: float | None = None,
    merge: bool = False,
) -> subprocess.CompletedProcess[str]:
    result = subprocess.run(
        command,
        text=True,
        stdout=subprocess.PIPE if capture else None,
        stderr=subprocess.STDOUT if merge else None,
        timeout=timeout,
    )
    if check and result.returncode:
        raise SimulationError(
            f"{' '.join(map(str, command[:4]))} exited with {result.returncode}"
        )
    return result


class Simulation:
    def __init__(self, args: argparse.Namespace) -> None:
        self.args = args
        self.engine = args.engine
        state_root = args.state_dir.resolve()
        state_key = hashlib.sha256(os.fsencode(state_root)).hexdigest()[:10]
        self.project = f"rustaxa-{args.run_id}-{state_key}"
        self.network = f"{self.project}-net"
        # Keep cached discovery routes valid across container restarts.
        pool = ipaddress.IPv4Network("10.128.0.0/9")
        prefix = 28
        slots = 2 ** (prefix - pool.prefixlen)
        slot = (
            int.from_bytes(hashlib.sha256(self.project.encode()).digest()[:4], "big")
            % slots
        )
        address = int(pool.network_address) + slot * 2 ** (32 - prefix)
        self.subnet = ipaddress.IPv4Network((address, prefix))
        self.state = state_root / self.project
        self.artifacts = args.artifacts.resolve() / self.project
        state = self.state.resolve()
        artifacts = self.artifacts.resolve()
        if state.is_relative_to(artifacts) or artifacts.is_relative_to(state):
            raise SimulationError(
                f"State path {state} overlaps artifact path {artifacts}"
            )
        self.manifest = self.state / "run.json"
        self.compose_file = self.state / "compose.json"
        self.lock_file = self.state.parent / f".{self.project}.lock"
        self.user = f"{os.getuid()}:{os.getgid()}"
        self.userns = ["--userns=keep-id"] if self.engine == "podman" else []
        self.metadata: dict[str, Any] = {}

    @contextmanager
    def lock(self) -> Iterator[None]:
        self.state.parent.mkdir(parents=True, exist_ok=True, mode=0o700)
        with self.lock_file.open("a") as lock:
            fcntl.flock(lock, fcntl.LOCK_EX)
            yield

    def command(self, *args: str, **options: Any) -> subprocess.CompletedProcess[str]:
        return execute([self.engine, *args], **options)

    def compose(self, *args: str, **options: Any) -> subprocess.CompletedProcess[str]:
        return self.command(
            "compose",
            "-p",
            self.project,
            "-f",
            str(self.compose_file),
            *args,
            **options,
        )

    def engine_info(self) -> dict[str, object]:
        info = json.loads(
            self.command("version", "--format", "{{json .}}", timeout=30).stdout
        )
        provider = self.command("compose", "version", check=False, timeout=30)
        if provider.returncode:
            raise SimulationError(
                "Install Docker Compose v2 or set PODMAN_COMPOSE_PROVIDER to podman-compose"
            )
        return {
            "engine": self.engine,
            "version": info,
            "compose": provider.stdout.strip(),
            "host": dict(platform.uname()._asdict()),
        }

    def build(self) -> None:
        revision = execute(["git", "-C", str(REPO), "rev-parse", "HEAD"]).stdout.strip()
        for target, image in (
            ("validator", self.args.validator_image),
            ("tools", self.args.tools_image),
        ):
            self.command(
                "build",
                "--file",
                str(HERE / "Dockerfile"),
                "--target",
                target,
                "--label",
                f"org.opencontainers.image.revision={revision}",
                "--tag",
                image,
                str(REPO),
                capture=False,
            )

    def load(self) -> None:
        if not self.manifest.is_file():
            raise SimulationError(f"Run {self.args.run_id} has no prepared state")
        self.metadata = json.loads(self.manifest.read_text())
        if self.metadata["engine"] != self.engine:
            raise SimulationError("Select the engine used to create this run")

    @property
    def nodes(self) -> list[str]:
        nodes = self.metadata["nodes"]
        if not isinstance(nodes, list) or not all(
            isinstance(node, str) for node in nodes
        ):
            raise SimulationError("Invalid node list in the run state")
        return nodes

    def tool(
        self,
        *args: str,
        mounts: Sequence[str] = (),
        network: bool = False,
        **options: Any,
    ) -> subprocess.CompletedProcess[str]:
        name = f"{self.project}-tools-{time.time_ns()}"
        command = ["run", "--rm", "--name", name, *self.userns, "--user", self.user]
        if network:
            command.extend(["--network", self.network])
        for mount in mounts:
            command.extend(["--volume", mount])
        try:
            return self.command(
                *command, self.metadata["images"]["tools"]["id"], *args, **options
            )
        except subprocess.TimeoutExpired:
            self.command("rm", "-f", name, timeout=15, check=False)
            raise

    def image_info(self, image: str) -> dict[str, Any]:
        details = json.loads(self.command("image", "inspect", image).stdout)[0]
        arch = {"x86_64": "amd64", "aarch64": "arm64"}.get(platform.machine())
        if arch is None or details["Architecture"] != arch or details["Os"] != "linux":
            raise SimulationError(f"Image {image} requires native linux/{arch}")
        return {
            "id": details["Id"],
            "architecture": arch,
            "tag": image,
            "digests": details.get("RepoDigests") or [],
            "source_revision": (details["Config"].get("Labels") or {}).get(
                "org.opencontainers.image.revision"
            ),
        }

    def prepare(self) -> None:
        count = 5 if self.args.profile == "integration" else 1
        self.metadata = {
            "engine": self.engine,
            "profile": self.args.profile or "demo",
            "sender_count": self.args.senders or 8,
            "nodes": [*(f"consensus-node-{i}" for i in range(count)), RPC_NODE],
            "images": {
                "validator": self.image_info(self.args.validator_image),
                "tools": self.image_info(self.args.tools_image),
            },
            "launcher_revision": execute(
                ["git", "-C", str(REPO), "rev-parse", "HEAD"]
            ).stdout.strip(),
        }
        with tempfile.TemporaryDirectory(
            dir=self.state.parent, prefix=f".{self.project}-"
        ) as temporary:
            stage = Path(temporary) / "state"
            stage.mkdir(mode=0o700)
            self.tool(
                "python3",
                "/opt/local-net/net_inputs.py",
                "/prepare",
                str(count),
                str(self.metadata["sender_count"]),
                mounts=[f"{stage}:/prepare:Z"],
                capture=False,
                timeout=60,
            )
            self.metadata["chain_id"] = json.loads(
                (stage / "inputs/senders.json").read_text()
            )["chain_id"]
            self.metadata["genesis_sha256"] = digest(stage / RPC_NODE / "genesis.json")
            self.metadata["wallet_hashes"] = {
                name: digest(stage / name / "wallet.json") for name in self.nodes
            }
            self.metadata["senders_sha256"] = digest(stage / "inputs/senders.json")
            for name in self.nodes:
                node = stage / name
                (node / "data").mkdir(mode=0o700)
            write_json(stage / "run.json", self.metadata)
            write_json(stage / "compose.json", self.topology())
            stage.rename(self.state)

    def topology(self) -> dict[str, object]:
        services = {}
        for offset, name in enumerate(self.nodes, start=2):
            services[name] = {
                "image": self.metadata["images"]["validator"]["tag"],
                "pull_policy": "never",
                "user": self.user,
                "working_dir": "/node",
                "command": [
                    "rustaxad",
                    "--config",
                    "config.toml",
                    "--wallet",
                    "wallet.json",
                    "--genesis",
                    "genesis.json",
                ],
                "volumes": [f"{self.state / name}:/node:Z"],
                "ports": [f"127.0.0.1::{PORT}"],
                "networks": {
                    "sim": {"ipv4_address": str(self.subnet.network_address + offset)}
                },
            }
            if self.userns:
                services[name]["userns_mode"] = "keep-id"
        topology: dict[str, object] = {
            "services": services,
            "networks": {
                "sim": {
                    "name": self.network,
                    "ipam": {"config": [{"subnet": str(self.subnet)}]},
                }
            },
        }
        if self.userns:
            topology["x-podman"] = {"in_pod": False}
        return topology

    def check_state(self) -> None:
        if (
            getattr(self.args, "profile", None)
            and self.args.profile != self.metadata["profile"]
        ):
            raise SimulationError("Use a fresh run ID to change the validator set")
        if (
            getattr(self.args, "senders", None)
            and self.args.senders != self.metadata["sender_count"]
        ):
            raise SimulationError("Use a fresh run ID to change the sender count")
        for name in self.nodes:
            node = self.state / name
            if digest(node / "genesis.json") != self.metadata["genesis_sha256"]:
                raise SimulationError(f"Genesis changed for {name}")
            if digest(node / "wallet.json") != self.metadata["wallet_hashes"][name]:
                raise SimulationError(f"Wallet changed for {name}")
            if not os.access(node / "data", os.W_OK):
                raise SimulationError(f"Data directory is not writable for {name}")
        if (
            digest(self.state / "inputs/senders.json")
            != self.metadata["senders_sha256"]
        ):
            raise SimulationError("Sender wallet set changed")
        for image in self.metadata["images"].values():
            if self.image_info(image["tag"])["id"] != image["id"]:
                raise SimulationError(
                    f"Image tag changed for {image['tag']}. Use a fresh run ID"
                )

    def endpoint(self, node: str, deadline: float | None = None) -> str:
        output = self.compose(
            "port", node, str(PORT), timeout=remaining(deadline, 10)
        ).stdout.strip()
        port = output.rsplit(":", 1)[-1]
        if not port.isdecimal() or int(port) == 0:
            raise SimulationError(f"No published RPC port for {node}")
        return f"http://127.0.0.1:{port}"

    def status(self, deadline: float | None = None) -> dict[str, Any]:
        nodes = {}
        for node in self.nodes:
            try:
                url = self.endpoint(node, deadline)
                chain = int(
                    call(url, "eth_chainId", timeout=remaining(deadline, 2)), 16
                )
                height = int(
                    call(url, "eth_blockNumber", timeout=remaining(deadline, 2)), 16
                )
                nodes[node] = {
                    "healthy": chain == self.metadata["chain_id"],
                    "height": height,
                    "rpc_url": url,
                }
            except (
                OSError,
                ValueError,
                SimulationError,
                subprocess.TimeoutExpired,
            ) as error:
                nodes[node] = {"healthy": False, "error": str(error)}
        return {
            "run_id": self.args.run_id,
            "chain_id": self.metadata["chain_id"],
            "genesis_sha256": self.metadata["genesis_sha256"],
            "nodes": nodes,
            "host_rpc_url": nodes[RPC_NODE].get("rpc_url"),
            "internal_rpc_url": f"http://{RPC_NODE}:{PORT}",
            "network": self.network,
            "artifact_path": str(self.artifacts),
            "state_path": str(self.state),
        }

    def wait(self, detail: str, probe: Callable[[], T], deadline: float) -> T:
        last = "deadline reached"
        while time.monotonic() < deadline:
            try:
                result = probe()
                remaining(deadline, 1)
                return result
            except (
                OSError,
                ValueError,
                SimulationError,
                subprocess.TimeoutExpired,
            ) as error:
                last = str(error)
            time.sleep(max(0, min(0.5, deadline - time.monotonic())))
        raise SimulationError(f"{detail}: {last}")

    def check_receipt(self, transaction: dict[str, Any], deadline: float) -> None:
        for node in self.nodes:
            url = self.endpoint(node, deadline)
            receipt = call(
                url,
                "eth_getTransactionReceipt",
                transaction["transaction_hash"],
                timeout=remaining(deadline, 2),
            )
            block = call(
                url,
                "eth_getBlockByNumber",
                hex(transaction["block_number"]),
                False,
                timeout=remaining(deadline, 2),
            )
            if (
                not receipt
                or not block
                or int(receipt["status"], 16) != 1
                or receipt["blockHash"] != transaction["block_hash"]
                or block["hash"] != transaction["block_hash"]
            ):
                raise SimulationError(
                    f"{node} has not confirmed {transaction['transaction_hash']}"
                )

    def workload(
        self,
        options: Sequence[str],
        timeout: float | None = None,
        outer_timeout: float | None = None,
        *,
        rpc_node: str = RPC_NODE,
    ) -> subprocess.CompletedProcess[str]:
        journal = self.state / "workload"
        journal.mkdir(mode=0o700, exist_ok=True)
        return self.tool(
            "python3",
            "/opt/local-net/sim_workload.py",
            "--rpc",
            f"http://{rpc_node}:{PORT}",
            "--wallets",
            "/inputs/senders.json",
            "--journal",
            "/workload",
            "--timeout",
            str(timeout or self.args.timeout),
            *options,
            mounts=[f"{self.state / 'inputs'}:/inputs:ro,Z", f"{journal}:/workload:Z"],
            network=True,
            check=False,
            timeout=outer_timeout,
        )

    def up(self) -> dict[str, Any]:
        self.artifacts.mkdir(parents=True, exist_ok=True)
        self.engine_info()
        if shutil.disk_usage(self.state.parent).free < 1024**3:
            raise SimulationError("At least 1 GiB of free state storage is required")
        if self.manifest.exists():
            self.load()
        else:
            self.prepare()
        self.check_state()
        try:
            self.compose("up", "-d", timeout=120)
            return self.ready()
        except (SimulationError, subprocess.TimeoutExpired) as error:
            self.startup_logs(error)
            raise

    def ready(self) -> dict[str, Any]:
        deadline = time.monotonic() + self.args.timeout

        def health() -> dict[str, Any]:
            status = self.status(deadline)
            errors = {
                name: node
                for name, node in status["nodes"].items()
                if not node["healthy"]
            }
            if errors:
                raise SimulationError(str(errors))
            return status

        self.wait("RPC readiness failed", health, deadline)
        budget = remaining(deadline, self.args.timeout)
        result = self.workload(["demo"], max(0.1, budget - 1), outer_timeout=budget)
        if result.returncode:
            if result.stdout:
                (self.artifacts / "readiness-failure.json").write_text(result.stdout)
            raise SimulationError("Readiness transfer failed")
        transaction = json.loads(result.stdout)
        self.wait(
            "Finalized receipt agreement failed",
            lambda: self.check_receipt(transaction, deadline),
            deadline,
        )
        write_json(
            self.artifacts / f"receipt-{transaction['transaction_hash']}.json",
            transaction,
        )
        try:
            remaining(deadline, 1)
            status = health()
            remaining(deadline, 1)
        except (
            OSError,
            ValueError,
            SimulationError,
            subprocess.TimeoutExpired,
        ) as error:
            raise SimulationError(f"Final RPC readiness failed: {error}") from error
        return status | {"readiness_transfer": transaction}

    def collect_logs(self) -> None:
        self.artifacts.mkdir(parents=True, exist_ok=True)
        log = self.compose("logs", timeout=30, merge=True).stdout
        if not log.strip():
            raise SimulationError("Compose returned no node logs")
        (self.artifacts / "nodes.log").write_text(log)

    def startup_logs(self, error: Exception) -> None:
        try:
            (self.artifacts / "readiness-error.txt").write_text(f"{error}\n")
            self.collect_logs()
        except (SimulationError, OSError, subprocess.TimeoutExpired) as error:
            print(f"Could not collect startup logs: {error}", file=sys.stderr)
        else:
            print(f"Startup evidence: {self.artifacts / 'nodes.log'}", file=sys.stderr)

    def resource_sample(self) -> dict[str, object]:
        container_ids = self.compose("ps", "-q", check=False, timeout=10).stdout.split()
        processes = {}
        if container_ids:
            inspected = self.command("inspect", *container_ids, timeout=15).stdout
            for container in json.loads(inspected):
                pid = container["State"]["Pid"]
                if pid <= 0:
                    continue
                name = container["Name"].lstrip("/")
                try:
                    fields = (
                        Path(f"/proc/{pid}/stat").read_text().rsplit(")", 1)[1].split()
                    )
                    ticks = int(fields[11]) + int(fields[12])
                    status = Path(f"/proc/{pid}/status").read_text().splitlines()
                    rss = next(
                        int(line.split()[1])
                        for line in status
                        if line.startswith("VmRSS:")
                    )
                    limits = container["HostConfig"]
                    processes[name] = {
                        "cpu_seconds": ticks / os.sysconf("SC_CLK_TCK"),
                        "resident_memory_kib": rss,
                        "limits": {
                            field: limits.get(field)
                            for field in (
                                "Memory",
                                "NanoCpus",
                                "CpuQuota",
                                "CpuPeriod",
                                "CpusetCpus",
                            )
                        },
                    }
                except (OSError, StopIteration):
                    processes[name] = {"error": "Process metrics unavailable"}
        disk = {
            name: int(
                execute(
                    ["du", "-sk", str(self.state / name / "data")], timeout=10
                ).stdout.split()[0]
            )
            for name in self.nodes
        }
        return {
            "node_processes": processes,
            "node_disk_kib": disk,
            "sampled_at_unix": time.time(),
        }

    def run(self) -> int:
        self.artifacts.mkdir(parents=True, exist_ok=True)
        options = self.args.options
        if options and options[0] == "--":
            options = options[1:]
        if any(
            option.split("=", 1)[0] in {"--rpc", "--wallets", "--journal"}
            for option in options
        ):
            raise SimulationError(
                "Workloads use RPC, wallets, and nonce records from the selected run"
            )
        stopped = Event()

        def sample() -> list[dict[str, object]]:
            samples = []
            while not stopped.is_set():
                try:
                    samples.append(self.resource_sample())
                except (SimulationError, OSError, subprocess.TimeoutExpired) as error:
                    samples.append({"error": str(error)})
                stopped.wait(5)
            return samples

        with ThreadPoolExecutor(max_workers=1) as executor:
            resources = executor.submit(sample)
            try:
                result = self.workload([self.args.scenario, *options])
            finally:
                stopped.set()
        if not result.stdout:
            raise SimulationError(
                f"Workload exited with {result.returncode} without a report"
            )
        report = json.loads(result.stdout)
        report.update(
            {"resource_samples": resources.result(), "environment": self.engine_info()}
        )
        write_json(
            self.artifacts / f"{self.args.scenario}-{time.time_ns()}.json", report
        )
        print(json.dumps(report))
        return result.returncode

    def collect(self) -> None:
        self.collect_logs()
        shutil.copyfile(self.compose_file, self.artifacts / "topology.json")
        metadata = {
            key: self.metadata[key]
            for key in (
                "launcher_revision",
                "images",
                "chain_id",
                "genesis_sha256",
                "profile",
                "nodes",
            )
        }
        write_json(self.artifacts / "environment.json", metadata | self.engine_info())
        write_json(self.artifacts / "status.json", self.status())
        write_json(self.artifacts / "resources.json", self.resource_sample())
        print(self.artifacts)

    def check_reset_evidence(self) -> None:
        def scan_error(error: OSError) -> None:
            raise SimulationError(
                f"Cannot check state for simulation evidence: {error}"
            ) from error

        # Reset does not follow directory symlinks, so neither does the scan.
        for directory, _, files in os.walk(self.state, onerror=scan_error):
            for name in files:
                if name in EVIDENCE_FILES or EVIDENCE_REPORT.fullmatch(name):
                    raise SimulationError(
                        f"Reset would delete simulation evidence at {Path(directory) / name}. "
                        f"Move the evidence files outside {self.state} before retrying down --reset."
                    )

    def down(self) -> None:
        if self.args.reset:
            self.check_reset_evidence()
            containers = self.command(
                "ps",
                "-a",
                "-q",
                "--filter",
                f"label=com.docker.compose.project={self.project}",
                timeout=15,
            ).stdout
            networks = self.command(
                "network", "ls", "--format", "{{.Name}}", timeout=15
            ).stdout
            if containers.strip() or self.network in networks.splitlines():
                self.compose("down", capture=False, timeout=60)
            shutil.rmtree(self.state)
        else:
            self.compose("down", capture=False, timeout=60)

    def main(self) -> int:
        task = self.args.action
        if task == "build":
            self.build()
            return 0
        # Older state may have no lock file. Check before creating one and check again under lock.
        if (
            task == "down"
            and self.args.reset
            and self.manifest.is_file()
            and not self.lock_file.exists()
        ):
            self.check_reset_evidence()
        with self.lock():
            if task == "up":
                print(json.dumps(self.up()))
                return 0
            if task == "down" and not self.manifest.exists():
                return 0
            self.load()
            if task == "status":
                print(json.dumps(self.status()))
            elif task == "stop":
                self.compose("stop", capture=False, timeout=60)
            elif task == "restart":
                if self.args.node not in self.nodes:
                    raise SimulationError(f"Unknown node {self.args.node}")
                self.artifacts.mkdir(parents=True, exist_ok=True)
                self.check_state()
                try:
                    self.compose("restart", self.args.node, timeout=60)
                    print(json.dumps(self.ready()))
                except (SimulationError, subprocess.TimeoutExpired) as error:
                    self.startup_logs(error)
                    raise
            elif task == "down":
                self.down()
            elif task == "collect":
                self.collect()
            elif task == "run":
                return self.run()
        return 0


def positive(value: str) -> int:
    number = int(value)
    if number < 1:
        raise argparse.ArgumentTypeError("Specify a positive integer")
    return number


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--engine", choices=["podman", "docker"], default="docker")
    parser.add_argument("--run-id")
    parser.add_argument("--timeout", type=positive, default=90)
    parser.add_argument(
        "--state-dir",
        type=Path,
        default=Path(os.environ.get("XDG_STATE_HOME", Path.home() / ".local/state"))
        / "rustaxa/sim",
    )
    default_artifacts = Path.home() / "artifacts/rustaxa"
    parser.add_argument("--artifacts", type=Path, default=default_artifacts)
    parser.add_argument(
        "--validator-image", default="localhost/rustaxa-sim-validator:dev"
    )
    parser.add_argument("--tools-image", default="localhost/rustaxa-sim-tools:dev")
    commands = parser.add_subparsers(dest="action", required=True)
    commands.add_parser("build")
    up = commands.add_parser("up")
    up.add_argument("--profile", choices=["demo", "integration"])
    up.add_argument("--senders", type=int, choices=range(2, 65), metavar="2..64")
    for name in ("status", "stop", "collect"):
        commands.add_parser(name)
    commands.add_parser("restart").add_argument("node")
    commands.add_parser("down").add_argument("--reset", action="store_true")
    run = commands.add_parser("run")
    run.add_argument("scenario", choices=["demo", "load", "stress"])
    run.add_argument("options", nargs=argparse.REMAINDER)
    args = parser.parse_args()
    if args.action != "build" and not re.fullmatch(
        r"[a-z0-9][a-z0-9-]{0,39}", args.run_id or ""
    ):
        parser.error(
            "Specify --run-id with 1 to 40 lowercase letters, digits, or hyphens"
        )
    try:
        return Simulation(args).main()
    except (SimulationError, OSError, ValueError, subprocess.TimeoutExpired) as error:
        print(f"sim: {error}", file=sys.stderr)
        return 1


if __name__ == "__main__":
    sys.exit(main())
