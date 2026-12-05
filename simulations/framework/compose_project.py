"""Run and observe isolated Compose projects for the pytest catalog."""

import argparse
import fcntl
import hashlib
import json
import os
import platform
import re
import shutil
import signal
import subprocess
import tempfile
import time
from collections.abc import Callable, Iterator, Mapping, Sequence
from contextlib import contextmanager, suppress
from pathlib import Path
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
    "topology.yaml",
    "initialization-error.txt",
    "readiness.json",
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
    env: dict[str, str] | None = None,
    stop_process_group: bool = False,
) -> subprocess.CompletedProcess[str]:
    stdout = subprocess.PIPE if capture else None
    stderr = subprocess.STDOUT if merge else None
    if stop_process_group:
        with subprocess.Popen(
            command,
            text=True,
            stdout=stdout,
            stderr=stderr,
            env=env,
            start_new_session=True,
        ) as child:
            try:
                output, errors = child.communicate(timeout=timeout)
            except (subprocess.TimeoutExpired, KeyboardInterrupt):
                # A Compose provider can outlive the Docker CLI that invoked it.
                with suppress(ProcessLookupError):
                    os.killpg(child.pid, signal.SIGKILL)
                raise
            result = subprocess.CompletedProcess(
                command, child.returncode, output, errors
            )
    else:
        result = subprocess.run(
            command,
            text=True,
            stdout=stdout,
            stderr=stderr,
            timeout=timeout,
            env=env,
        )
    if check and result.returncode:
        raise SimulationError(
            f"{' '.join(map(str, command[:4]))} exited with {result.returncode}"
        )
    return result


class Simulation:
    def __init__(self, args: argparse.Namespace) -> None:
        self.args = args
        state_root = args.state_dir.resolve()
        state_key = hashlib.sha256(os.fsencode(state_root)).hexdigest()[:10]
        self.project = f"rustaxa-{args.run_id}-{state_key}"
        self.network = f"{self.project}_default"
        self.state = state_root / self.project
        self.artifacts = args.artifacts.resolve() / self.project
        state = self.state.resolve()
        artifacts = self.artifacts.resolve()
        if state.is_relative_to(artifacts) or artifacts.is_relative_to(state):
            raise SimulationError(
                f"State path {state} overlaps artifact path {artifacts}"
            )
        self.run_state = self.state / "run"
        self.manifest = self.run_state / "run.json"
        self.compose_options = ["-p", self.project, "-f", str(HERE / "compose.yaml")]
        if self.args.profile == "integration":
            self.compose_options.extend(("-f", str(HERE / "compose.integration.yaml")))
        self.lock_file = self.state.parent / f".{self.project}.lock"
        self.user = f"{os.getuid()}:{os.getgid()}"
        self.metadata: dict[str, Any] = {}

    @contextmanager
    def lock(self) -> Iterator[None]:
        self.state.parent.mkdir(parents=True, exist_ok=True, mode=0o700)
        with self.lock_file.open("a") as lock:
            fcntl.flock(lock, fcntl.LOCK_EX)
            yield

    def compose_settings(self) -> dict[str, str]:
        return {
            "RUSTAXA_STATE_MOUNT": str(self.state),
            "RUSTAXA_EVIDENCE_MOUNT": str(self.artifacts),
            "RUSTAXA_USER": self.user,
            "RUSTAXA_INIT_USER": self.user,
            "RUSTAXA_PROFILE": self.args.profile,
            "RUSTAXA_SENDERS": str(self.args.senders),
            "RUSTAXA_VALIDATOR_IMAGE": self.args.validator_image,
            "RUSTAXA_TOOLS_IMAGE": self.args.tools_image,
            "RUSTAXA_TIMEOUT": str(self.args.timeout),
            "RUSTAXA_ADOPT_LEGACY": "0",
        }

    def compose(self, *args: str, **options: Any) -> subprocess.CompletedProcess[str]:
        return execute(
            ["docker", "compose", *self.compose_options, *args],
            env=os.environ | self.compose_settings(),
            stop_process_group=True,
            **options,
        )

    def engine_info(self) -> dict[str, object]:
        info = json.loads(
            execute(["docker", "version", "--format", "{{json .}}"], timeout=30).stdout
        )
        provider = self.compose("version", check=False, timeout=30)
        if provider.returncode:
            raise SimulationError(
                "Docker Compose is unavailable. Check docker compose version"
            )
        return {
            "engine": "docker",
            "version": info,
            "compose": provider.stdout.strip(),
            "host": dict(platform.uname()._asdict()),
        }

    def load(self) -> None:
        if not self.manifest.is_file():
            raise SimulationError(f"Run {self.args.run_id} has no prepared state")
        self.metadata = json.loads(self.manifest.read_text())

    @property
    def nodes(self) -> list[str]:
        nodes = self.metadata["nodes"]
        if not isinstance(nodes, list) or not all(
            isinstance(node, str) for node in nodes
        ):
            raise SimulationError("Invalid node list in the run state")
        return nodes

    def image_info(self, image: str) -> dict[str, Any]:
        details = json.loads(
            execute(
                ["docker", "image", "inspect", image],
                timeout=max(30, self.args.timeout),
            ).stdout
        )[0]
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

    def endpoint(self, node: str, deadline: float | None = None) -> str:
        output = self.compose(
            "port", node, str(PORT), timeout=remaining(deadline, 10)
        ).stdout.strip()
        port = output.rsplit(":", 1)[-1]
        if not port.isdecimal() or int(port) == 0:
            raise SimulationError(f"No published RPC port for {node}")
        return f"http://127.0.0.1:{port}"

    def status(
        self,
        deadline: float | None = None,
        *,
        endpoints: Mapping[str, str] | None = None,
    ) -> dict[str, Any]:
        nodes = {}
        for node in self.nodes:
            try:
                url = (
                    self.endpoint(node, deadline)
                    if endpoints is None
                    else endpoints[node]
                )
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
        return self.status_report(nodes)

    def status_report(self, nodes: dict[str, dict[str, Any]]) -> dict[str, Any]:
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
        last = None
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
                if last is None or time.monotonic() < deadline:
                    last = str(error)
            time.sleep(max(0, min(0.5, deadline - time.monotonic())))
        raise SimulationError(f"{detail}: {last or 'deadline reached'}")

    def check_receipt(
        self,
        transaction: dict[str, Any],
        deadline: float,
        *,
        endpoints: Mapping[str, str] | None = None,
    ) -> None:
        for node in self.nodes:
            url = (
                self.endpoint(node, deadline) if endpoints is None else endpoints[node]
            )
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
            try:
                confirmed = (
                    isinstance(receipt, dict)
                    and isinstance(block, dict)
                    and receipt["transactionHash"] == transaction["transaction_hash"]
                    and int(receipt["status"], 16) == 1
                    and int(receipt["blockNumber"], 16) == transaction["block_number"]
                    and int(block["number"], 16) == transaction["block_number"]
                    and receipt["blockHash"]
                    == block["hash"]
                    == transaction["block_hash"]
                    and isinstance(block["transactions"], list)
                    and transaction["transaction_hash"] in block["transactions"]
                )
            except (KeyError, TypeError, ValueError):
                confirmed = False
            if not confirmed:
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
        return self.compose(
            "--profile",
            "workload",
            "run",
            "--rm",
            "--no-deps",
            "-T",
            "workload",
            "--rpc",
            f"http://{rpc_node}:{PORT}",
            "--timeout",
            str(timeout or self.args.timeout),
            *options,
            check=False,
            timeout=outer_timeout,
        )

    def up(self) -> dict[str, Any]:
        self.artifacts.mkdir(parents=True, exist_ok=True, mode=0o700)
        self.state.mkdir(parents=True, exist_ok=True, mode=0o700)
        self.engine_info()
        if shutil.disk_usage(self.state).free < 1024**3:
            raise SimulationError("At least 1 GiB of free state storage is required")
        images = {
            "validator": self.image_info(self.args.validator_image),
            "tools": self.image_info(self.args.tools_image),
        }
        revision = execute(["git", "-C", str(REPO), "rev-parse", "HEAD"]).stdout.strip()
        compose_timeout = max(self.args.timeout, 120)
        self.compose("up", "-d", "--no-build", "init", timeout=compose_timeout)
        self.wait_job("init", time.monotonic() + self.args.timeout)
        self.load()
        self.compose(
            "up",
            "-d",
            "--no-deps",
            "--no-build",
            *self.nodes,
            "ready",
            timeout=compose_timeout,
        )
        self.wait_job("ready", time.monotonic() + self.args.timeout + 20)
        self.metadata.update(images=images, launcher_revision=revision)
        return self.readiness_status()

    def wait_job(self, name: str, deadline: float) -> None:
        ids = execute(
            [
                "docker",
                "ps",
                "-a",
                "-q",
                "--filter",
                f"label=com.docker.compose.project={self.project}",
                "--filter",
                f"label=com.docker.compose.service={name}",
            ],
            timeout=remaining(deadline, 15),
        ).stdout.split()
        if len(ids) != 1:
            raise SimulationError(f"Expected one Compose {name} job")
        result = execute(["docker", "wait", ids[0]], timeout=remaining(deadline, 120))
        if result.stdout.strip() != "0":
            raise SimulationError(
                f"Compose {name} job exited with {result.stdout.strip()}"
            )

    def ready(self) -> dict[str, Any]:
        self.compose(
            "run",
            "--rm",
            "--no-deps",
            "-T",
            "ready",
            timeout=self.args.timeout + 20,
        )
        return self.readiness_status()

    def readiness_status(self) -> dict[str, Any]:
        ready = json.loads((self.artifacts / "readiness.json").read_text())
        if (
            ready["chain_id"] != self.metadata["chain_id"]
            or ready["genesis_sha256"] != self.metadata["genesis_sha256"]
            or ready["nodes"] != self.nodes
        ):
            raise SimulationError("Readiness report describes a different network")
        health = ready["health"]
        if set(health) != set(self.nodes) or any(
            not node["healthy"] for node in health.values()
        ):
            raise SimulationError("Compose readiness report has an unhealthy node")
        deadline = time.monotonic() + self.args.timeout
        for name, node in health.items():
            node["rpc_url"] = self.endpoint(name, deadline)
        return self.status_report(health) | {
            "readiness_transfer": ready["readiness_transfer"]
        }

    def collect_logs(self) -> None:
        self.artifacts.mkdir(parents=True, exist_ok=True)
        log = self.compose("logs", timeout=30, merge=True).stdout
        if not log.strip():
            raise SimulationError("Compose returned no node logs")
        (self.artifacts / "nodes.log").write_text(log)

    def node_instances(self, deadline: float) -> dict[str, dict[str, Any]]:
        ids = execute(
            [
                "docker",
                "ps",
                "-aq",
                "--filter",
                f"label=com.docker.compose.project={self.project}",
            ],
            timeout=remaining(deadline, 10),
        ).stdout.split()
        if not ids:
            return {}
        result = execute(["docker", "inspect", *ids], timeout=remaining(deadline, 15))
        nodes = {}
        for entry in json.loads(result.stdout):
            service = entry["Config"]["Labels"].get("com.docker.compose.service")
            if service in self.nodes:
                nodes[service] = {
                    "id": entry["Id"],
                    "running": entry["State"]["Running"],
                    "started_at": entry["State"]["StartedAt"],
                    "exit_code": entry["State"]["ExitCode"],
                }
        return nodes

    def resource_sample(
        self, *, container_ids: Sequence[str] | None = None, include_disk: bool = True
    ) -> dict[str, object]:
        if container_ids is None:
            container_ids = self.compose(
                "ps", "-q", check=False, timeout=10
            ).stdout.split()
        processes = {}
        if container_ids:
            inspected = execute(
                ["docker", "inspect", *container_ids], timeout=15
            ).stdout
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
        disk = (
            {
                name: int(
                    execute(
                        ["du", "-sk", str(self.run_state / name / "data")], timeout=10
                    ).stdout.split()[0]
                )
                for name in self.nodes
            }
            if include_disk
            else {}
        )
        return {
            "node_processes": processes,
            "node_disk_kib": disk,
            "sampled_at_unix": time.time(),
        }

    def collect(self, *, endpoints: Mapping[str, str] | None = None) -> None:
        self.collect_logs()
        rendered = self.compose("config", timeout=30).stdout
        (self.artifacts / "topology.yaml").write_text(rendered)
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
            if key in self.metadata
        }
        write_json(self.artifacts / "environment.json", metadata | self.engine_info())
        if self.metadata:
            write_json(self.artifacts / "status.json", self.status(endpoints=endpoints))
            try:
                resources = self.resource_sample()
            except (
                OSError,
                ValueError,
                SimulationError,
                subprocess.TimeoutExpired,
            ) as error:
                if endpoints is None:
                    raise
                resources = {"error": str(error)}
            write_json(self.artifacts / "resources.json", resources)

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
        self.compose(
            "down",
            "--remove-orphans",
            capture=False,
            timeout=max(60, getattr(self.args, "timeout", 60)),
        )
        label = f"label=com.docker.compose.project={self.project}"
        containers = execute(["docker", "ps", "-aq", "--filter", label], timeout=15)
        networks = execute(
            ["docker", "network", "ls", "-q", "--filter", label], timeout=15
        )
        if containers.stdout.strip() or networks.stdout.strip():
            raise SimulationError(
                f"Compose teardown left project containers or networks for {self.project}. "
                f"State retained at {self.state}"
            )
        if self.args.reset:
            shutil.rmtree(self.state)
