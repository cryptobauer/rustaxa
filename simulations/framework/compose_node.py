"""Check the validator binary against the prepared Compose state before startup."""

import fcntl
import hashlib
import json
import os
import re
import signal
import stat
import subprocess
import sys
import time
from pathlib import Path
from uuid import UUID

STORAGE = Path("/storage")
VALIDATOR = Path("/usr/local/bin/rustaxad")
MANIFEST_VERSION = 1
INIT_SUCCESS_FILE = ".init-success"
READY_SUCCESS_FILE = ".ready-success"
READINESS_LOCK_FILE = ".readiness.lock"
DEMO_STOP_FILE = ".dashboard-stop"


def digest(path: Path) -> str:
    checksum = hashlib.sha256()
    with path.open("rb") as source:
        for chunk in iter(lambda: source.read(1024 * 1024), b""):
            checksum.update(chunk)
    return checksum.hexdigest()


def is_sha256(value: object) -> bool:
    return isinstance(value, str) and re.fullmatch("[0-9a-f]{64}", value) is not None


def read_success_marker(path: Path) -> bytes | None:
    if path.is_symlink() or not path.is_file():
        return None
    try:
        with path.open("rb") as source:
            marker = source.read(34)
    except FileNotFoundError:
        return None
    if re.fullmatch(rb"[0-9a-f]{32}\n", marker) is not None:
        return marker
    return None


def requested_launch_marker() -> bytes | None:
    value = os.getenv("RUSTAXA_DASHBOARD_LAUNCH")
    if value is None:
        return None
    try:
        return (UUID(value).hex + "\n").encode("ascii")
    except ValueError:
        raise ValueError("Set RUSTAXA_DASHBOARD_LAUNCH to a fresh UUID") from None


def read_init_marker(storage: Path) -> bytes | None:
    expected = requested_launch_marker()
    observed = read_success_marker(storage / INIT_SUCCESS_FILE)
    return observed if expected is None or observed == expected else None


def signal_demo_stop(storage: Path) -> None:
    descriptor = os.open(
        storage / DEMO_STOP_FILE,
        os.O_RDONLY | os.O_CREAT | os.O_NOFOLLOW | os.O_NONBLOCK,
        0o600,
    )
    try:
        if not stat.S_ISREG(os.fstat(descriptor).st_mode):
            raise OSError("Invalid dashboard stop marker")
        os.utime(descriptor)
    finally:
        os.close(descriptor)


def demo_stopping(storage: Path, started_ns: int) -> bool:
    try:
        marker = (storage / DEMO_STOP_FILE).lstat()
    except FileNotFoundError:
        return False
    return stat.S_ISREG(marker.st_mode) and marker.st_mtime_ns >= started_ns


def manifest_identity(path: Path) -> tuple[str, list[str]] | None:
    try:
        if path.is_symlink() or not path.is_file():
            return None
        manifest = json.loads(path.read_bytes())
    except (OSError, ValueError, RecursionError):
        return None
    if (
        not isinstance(manifest, dict)
        or type(manifest.get("version")) is not int
        or manifest["version"] != MANIFEST_VERSION
    ):
        return None
    expected = manifest.get("validator_sha256")
    names = manifest.get("nodes")
    if (
        isinstance(expected, str)
        and is_sha256(expected)
        and isinstance(names, list)
        and names
        and all(
            isinstance(name, str)
            and re.fullmatch("consensus-node-[0-4]|rpc-node-0", name) is not None
            for name in names
        )
    ):
        return expected, names
    return None


def fail(detail: str) -> int:
    print(detail, file=sys.stderr)
    return 1


def stop_child(child: subprocess.Popen[bytes]) -> None:
    child.terminate()
    try:
        child.wait(timeout=5)
    except subprocess.TimeoutExpired:
        child.kill()
        child.wait(timeout=2)


def supervise_dashboard(
    args: list[str], directory: Path, storage: Path, started_ns: int
) -> int:
    stop_requested = False

    def request_stop(signum: int, frame: object) -> None:
        nonlocal stop_requested
        stop_requested = True

    signals = (signal.SIGINT, signal.SIGTERM)
    previous = {signum: signal.signal(signum, request_stop) for signum in signals}
    try:
        if demo_stopping(storage, started_ns):
            return 0
        child = subprocess.Popen(args, cwd=directory, start_new_session=True)
        try:
            while True:
                if stop_requested:
                    signal_demo_stop(storage)
                    return 0
                if demo_stopping(storage, started_ns):
                    return 0
                try:
                    status = child.wait(timeout=0.2)
                    return status if status >= 0 else 128 - status
                except subprocess.TimeoutExpired:
                    pass
        finally:
            if child.poll() is None:
                stop_child(child)
    finally:
        for signum, handler in previous.items():
            signal.signal(signum, handler)


def start_validator(descriptor: int, started_ns: int) -> int:
    run = STORAGE / "run"
    identity = manifest_identity(run / "run.json")
    if identity is None:
        return fail("Missing or invalid simulation run manifest")
    expected, names = identity
    if len(sys.argv) < 2 or sys.argv[1] not in names:
        return fail("Node is not in the simulation run manifest")
    try:
        actual = digest(VALIDATOR)
    except OSError:
        return fail("Could not read the validator binary")
    if actual != expected:
        return fail("Validator binary differs from the prepared run")
    directory = run / sys.argv[1]
    args = [str(VALIDATOR), *sys.argv[2:]]
    try:
        if os.environ.get("RUSTAXA_DASHBOARD") == "1":
            fcntl.flock(descriptor, fcntl.LOCK_UN)
            return supervise_dashboard(args, directory, STORAGE, started_ns)
        os.chdir(directory)
        os.execv(VALIDATOR, args)
    except OSError:
        return fail("Could not run the validator")
    except subprocess.TimeoutExpired:
        return fail("Could not stop the validator")


def wait_for_init(descriptor: int, deadline: float, started_ns: int) -> int:
    success = STORAGE / INIT_SUCCESS_FILE
    while True:
        try:
            fcntl.flock(descriptor, fcntl.LOCK_SH | fcntl.LOCK_NB)
        except BlockingIOError:
            pass
        else:
            if read_success_marker(success) is not None:
                return start_validator(descriptor, started_ns)
            fcntl.flock(descriptor, fcntl.LOCK_UN)
        remaining = deadline - time.monotonic()
        if remaining <= 0:
            return fail("Simulation initialization did not succeed")
        time.sleep(min(0.2, remaining))


def main() -> int:
    started_ns = time.time_ns()
    try:
        timeout = int(os.environ.get("RUSTAXA_TIMEOUT", "90"))
        if timeout < 0:
            raise ValueError
        deadline = time.monotonic() + timeout
    except (ValueError, OverflowError):
        return fail("RUSTAXA_TIMEOUT must be a nonnegative number of seconds")
    try:
        descriptor = os.open(STORAGE, os.O_RDONLY | os.O_DIRECTORY)
        try:
            return wait_for_init(descriptor, deadline, started_ns)
        finally:
            os.close(descriptor)
    except OSError:
        return fail("Could not check simulation initialization")


if __name__ == "__main__":
    raise SystemExit(main())
