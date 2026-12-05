"""Check that Compose runs only the validator pinned in the state manifest."""

import hashlib
import json
import os
import sys
import time
from pathlib import Path

import pytest

from simulations.framework import compose_node as node

SECRET = "private-key-value"
SUCCESS_ID = b"0123456789abcdef0123456789abcdef\n"


@pytest.fixture
def node_paths(tmp_path: Path, monkeypatch: pytest.MonkeyPatch) -> tuple[Path, Path]:
    binary = tmp_path / "rustaxad"
    manifest = tmp_path / "run/run.json"
    manifest.parent.mkdir()
    binary.write_bytes(b"test validator")
    (tmp_path / node.INIT_SUCCESS_FILE).write_bytes(SUCCESS_ID)
    monkeypatch.setenv("RUSTAXA_TIMEOUT", "0")
    monkeypatch.delenv("RUSTAXA_DASHBOARD", raising=False)
    monkeypatch.setattr(node, "VALIDATOR", binary)
    monkeypatch.setattr(node, "STORAGE", tmp_path)
    monkeypatch.setattr(sys, "argv", ["/opt/compose_node.py", "rpc-node-0"])

    def fail_exec(path: Path, args: list[str]) -> None:
        pytest.fail("The node must refuse startup before invoking the validator")

    monkeypatch.setattr(node.os, "execv", fail_exec)
    return binary, manifest


def write_manifest(path: Path, binary: Path) -> str:
    checksum = hashlib.sha256(binary.read_bytes()).hexdigest()
    path.write_text(
        json.dumps(
            {"version": 1, "validator_sha256": checksum, "nodes": ["rpc-node-0"]}
        )
    )
    return checksum


def test_exec_with_original_arguments(
    node_paths: tuple[Path, Path], monkeypatch: pytest.MonkeyPatch
) -> None:
    binary, manifest = node_paths
    write_manifest(manifest, binary)
    args = ["--config", "node config.toml", "--data-dir", "/storage/run/node/data"]
    monkeypatch.setattr(sys, "argv", ["/opt/compose_node.py", "rpc-node-0", *args])
    expected_directory = manifest.parent / "rpc-node-0"
    directory = None

    def observe_chdir(path: Path) -> None:
        nonlocal directory
        directory = path

    class ExecCalled(Exception):
        pass

    def observe_exec(path: Path, argv: list[str]) -> None:
        assert path == binary
        assert directory == expected_directory
        assert argv == [str(binary), *args]
        raise ExecCalled

    monkeypatch.setattr(node.os, "chdir", observe_chdir)
    monkeypatch.setattr(node.os, "execv", observe_exec)
    with pytest.raises(ExecCalled):
        node.main()


@pytest.mark.parametrize(
    "content",
    [
        None,
        "{",
        "[]",
        '{"version": true}',
        '{"version": 2}',
        '{"version": 1}',
        json.dumps({"version": 1, "validator_sha256": SECRET}),
    ],
)
def test_reject_missing_or_invalid_manifest(
    node_paths: tuple[Path, Path],
    capsys: pytest.CaptureFixture[str],
    content: str | None,
) -> None:
    _, manifest = node_paths
    if content is not None:
        manifest.write_text(content)
    assert node.main() == 1
    assert capsys.readouterr().err == "Missing or invalid simulation run manifest\n"


def test_reject_changed_validator(
    node_paths: tuple[Path, Path], capsys: pytest.CaptureFixture[str]
) -> None:
    binary, manifest = node_paths
    write_manifest(manifest, binary)
    binary.write_text(SECRET)
    assert node.main() == 1
    assert capsys.readouterr().err == "Validator binary differs from the prepared run\n"


@pytest.mark.parametrize("marker", ["absent", "directory", "symlink", "empty"])
def test_reject_unsuccessful_initialization(
    node_paths: tuple[Path, Path], capsys: pytest.CaptureFixture[str], marker: str
) -> None:
    binary, manifest = node_paths
    write_manifest(manifest, binary)
    success = node.STORAGE / node.INIT_SUCCESS_FILE
    success.unlink()
    if marker == "directory":
        success.mkdir()
    elif marker == "symlink":
        success.symlink_to(manifest)
    elif marker == "empty":
        success.touch()
    assert node.main() == 1
    assert capsys.readouterr().err == "Simulation initialization did not succeed\n"


def test_reject_node_outside_manifest(
    node_paths: tuple[Path, Path],
    capsys: pytest.CaptureFixture[str],
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    binary, manifest = node_paths
    write_manifest(manifest, binary)
    monkeypatch.setattr(sys, "argv", ["/opt/compose_node.py", "consensus-node-1"])
    assert node.main() == 1
    assert capsys.readouterr().err == "Node is not in the simulation run manifest\n"


def test_wait_for_initialization_without_holding_lock(
    node_paths: tuple[Path, Path],
    capsys: pytest.CaptureFixture[str],
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    binary, manifest = node_paths
    write_manifest(manifest, binary)
    binary.write_text(SECRET)
    success = node.STORAGE / node.INIT_SUCCESS_FILE
    success.unlink()
    monkeypatch.setenv("RUSTAXA_TIMEOUT", "1")

    def complete_initialization(seconds: float) -> None:
        descriptor = os.open(node.STORAGE, os.O_RDONLY | os.O_DIRECTORY)
        try:
            node.fcntl.flock(descriptor, node.fcntl.LOCK_EX | node.fcntl.LOCK_NB)
            success.write_bytes(SUCCESS_ID)
        finally:
            os.close(descriptor)

    monkeypatch.setattr(node.time, "sleep", complete_initialization)
    assert node.main() == 1
    assert capsys.readouterr().err == "Validator binary differs from the prepared run\n"


def test_timeout_during_competing_initialization(
    node_paths: tuple[Path, Path], capsys: pytest.CaptureFixture[str]
) -> None:
    binary, manifest = node_paths
    write_manifest(manifest, binary)
    descriptor = os.open(node.STORAGE, os.O_RDONLY | os.O_DIRECTORY)
    try:
        node.fcntl.flock(descriptor, node.fcntl.LOCK_EX)
        assert node.main() == 1
    finally:
        os.close(descriptor)
    assert capsys.readouterr().err == "Simulation initialization did not succeed\n"


def test_dashboard_releases_init_lock_before_supervising(
    node_paths: tuple[Path, Path], monkeypatch: pytest.MonkeyPatch
) -> None:
    binary, manifest = node_paths
    write_manifest(manifest, binary)
    monkeypatch.setenv("RUSTAXA_DASHBOARD", "1")

    def check_start(
        args: list[str], directory: Path, storage: Path, started_ns: int
    ) -> int:
        assert args == [str(binary)]
        assert directory == manifest.parent / "rpc-node-0"
        assert started_ns <= time.time_ns()
        descriptor = os.open(storage, os.O_RDONLY | os.O_DIRECTORY)
        try:
            node.fcntl.flock(descriptor, node.fcntl.LOCK_EX | node.fcntl.LOCK_NB)
        finally:
            os.close(descriptor)
        return 17

    monkeypatch.setattr(node, "supervise_dashboard", check_start)
    assert node.main() == 17


def test_dashboard_ignores_stale_marker_and_returns_child_exit(tmp_path: Path) -> None:
    node.signal_demo_stop(tmp_path)
    started_ns = time.time_ns()
    marker_time = started_ns - 1_000_000_000
    os.utime(tmp_path / node.DEMO_STOP_FILE, ns=(marker_time, marker_time))
    status = node.supervise_dashboard(
        [sys.executable, "-c", "raise SystemExit(7)"], tmp_path, tmp_path, started_ns
    )
    assert status == 7


@pytest.mark.parametrize("stop_source", ["marker", "signal"])
def test_dashboard_stops_and_reaps_child(tmp_path: Path, stop_source: str) -> None:
    started_ns = time.time_ns()
    child_program = """
import os
import signal
import sys
from pathlib import Path

def stopped(signum, frame):
    Path("child-stopped").write_text(str(signum))
    raise SystemExit(0)

signal.signal(signal.SIGTERM, stopped)
signal.alarm(3)
if sys.argv[1] == "marker":
    Path(sys.argv[2]).touch()
else:
    os.kill(os.getppid(), signal.SIGINT)
while True:
    signal.pause()
"""
    status = node.supervise_dashboard(
        [sys.executable, "-c", child_program, stop_source, node.DEMO_STOP_FILE],
        tmp_path,
        tmp_path,
        started_ns,
    )
    assert status == 0
    assert node.demo_stopping(tmp_path, started_ns)
    assert (tmp_path / "child-stopped").read_text() == str(node.signal.SIGTERM)


def test_dashboard_ignores_link_and_directory_markers(tmp_path: Path) -> None:
    marker = tmp_path / node.DEMO_STOP_FILE
    marker.mkdir()
    assert not node.demo_stopping(tmp_path, 0)
    marker.rmdir()
    linked = tmp_path / "linked"
    linked.touch()
    marker.symlink_to(linked)
    assert not node.demo_stopping(tmp_path, 0)
