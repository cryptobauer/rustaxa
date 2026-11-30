#!/usr/bin/env python3
"""Compare the workspace Rust peer with the pure C++ Aleth transport."""

import argparse
from contextlib import ExitStack, contextmanager
import re
import shlex
import socket
import subprocess
import time
from pathlib import Path

CPP_KEY = (
    "c6047f9441ed7d6d3045406e95c07cd85c778e4b8cef3ca7abac09b95c709ee5"
    "1ae168fea63dc339a3c58419466ceaeef7f632653266d0e1236431a950cfe52a"
)
FRAME_LIMIT = 15 * 1024 * 1024
# Message ID, bytes including the ID, frame count, compressed-frame count.
PROBES = [
    (9, 7, 1, 0),
    (0, 499, 1, 0),
    (0, 500, 1, 1),
    (0, FRAME_LIMIT - 1, 1, 1),
    (0, FRAME_LIMIT, 2, 1),
    (0, FRAME_LIMIT + 1, 2, 1),
]
TIMEOUT = 30


def check(condition, message):
    if not condition:
        raise RuntimeError(message)


def free_port():
    # Aleth requires a nonzero port before it creates the acceptor.
    with socket.socket() as sock:
        sock.bind(("127.0.0.1", 0))
        return sock.getsockname()[1]


def lines(directory, name):
    return (directory / f"{name}.log").read_text().splitlines()


@contextmanager
def start(directory, name, command):
    command = [str(part) for part in command]
    with (directory / "commands.txt").open("a") as commands:
        commands.write(shlex.join(command) + "\n")
    with (directory / f"{name}.log").open("w") as log:
        child = subprocess.Popen(command, stdout=log, stderr=subprocess.STDOUT)
        try:
            yield child
        finally:
            if child.poll() is None:
                child.terminate()
                try:
                    child.wait(timeout=3)
                except subprocess.TimeoutExpired:
                    child.kill()
                    child.wait()
            (directory / f"{name}.exit").write_text(f"{child.returncode}\n")


def wait_line(directory, name, child, pattern, timeout=TIMEOUT):
    deadline = time.monotonic() + timeout
    while time.monotonic() < deadline:
        for line in lines(directory, name):
            if match := pattern.fullmatch(line):
                return match
        if child.poll() is not None:
            raise RuntimeError(f"{name} exited with {child.returncode} while waiting for {pattern.pattern}")
        time.sleep(0.025)
    raise RuntimeError(f"{name} timed out waiting for {pattern.pattern}")


def wait_success(child, name):
    code = child.wait(timeout=TIMEOUT)
    check(code == 0, f"{name} exited with {code}")


RUST_ECHO = re.compile(
    r"ECHO (status|payload) bytes=(\d+) sent_frames=(\d+) received_frames=(\d+)"
    r" compressed_frames=(\d+) payload_keccak=0x([0-9a-f]{64})"
)
CPP_ECHO = re.compile(r"ECHO (\d+) (\d+) ([0-9a-f]{64})")


def verify(directory, version, rust_key, cpp_names):
    rust_log = lines(directory, "rust")
    connects = [line for line in rust_log if line.startswith("CONNECTED ")]
    check(
        connects == [
            f"CONNECTED taraxa/{version} peer={CPP_KEY} offset=16 session={index} hello=1029"
            for index in range(1, len(cpp_names) + 1)
        ],
        f"Unexpected Rust connections: {connects}",
    )
    check(rust_log.count("PASS") == 1, "Rust did not record one pass")
    echoes = [match.groups() for line in rust_log if (match := RUST_ECHO.fullmatch(line))]
    check(len(echoes) == len(PROBES) * len(cpp_names), f"Rust recorded {len(echoes)} echoes")
    expected_echoes = []
    for result, probe in zip(echoes, PROBES * len(cpp_names)):
        kind, size, sent, received, compressed, digest = result
        packet_id, expected_size, frames, expected_compressed = probe
        check(
            (kind, int(size), int(sent), int(received), int(compressed))
            == ("status" if packet_id == 9 else "payload", expected_size, frames, frames, expected_compressed),
            f"Rust recorded unexpected framing: {result}",
        )
        expected_echoes.append((str(packet_id), str(expected_size - 1), digest))

    cpp_echoes = []
    for name in cpp_names:
        cpp_log = lines(directory, name)
        connections = [line for line in cpp_log if line.startswith(("CONNECTED ", "DISCONNECTED "))]
        check(
            connections == [f"CONNECTED {version} {rust_key}", f"DISCONNECTED {rust_key}"],
            f"Unexpected {name} connection sequence: {connections}",
        )
        for message in ("protocol: V1029", "idOffset: 16"):
            count = sum(message in line for line in cpp_log)
            check(count == 1, f"{name} recorded {count} lines with {message}")
        cpp_echoes.extend(match.groups() for line in cpp_log if (match := CPP_ECHO.fullmatch(line)))
        check(f"DONE {len(PROBES)}" in cpp_log, f"{name} did not record the expected echo count")
    check(cpp_echoes == expected_echoes, f"C++ and Rust message IDs, lengths, or hashes differ: {cpp_echoes}")


def run_case(args, case, version, rust_key, rust_mode, sessions=1):
    directory = args.results / f"{case}-v{version}"
    directory.mkdir()
    cpp_names = ["cpp", "cpp-reconnect"] if sessions == 2 else ["cpp"]
    with ExitStack() as stack:
        if rust_mode == "listen":
            rust_command = [args.rust, rust_mode, 0, CPP_KEY, version, sessions]
            rust = stack.enter_context(start(directory, "rust", rust_command))
            listening = wait_line(directory, "rust", rust, re.compile(rf"READY (\d+) {rust_key}"))
            cpp_command = [args.cpp, free_port(), version, len(PROBES), rust_key, listening[1]]
            for name in cpp_names:
                with start(directory, name, cpp_command) as cpp:
                    wait_success(cpp, name)
            wait_success(rust, "rust")
        else:
            cpp_port = free_port()
            cpp_command = [args.cpp, cpp_port, version, len(PROBES), rust_key]
            cpp = stack.enter_context(start(directory, "cpp", cpp_command))
            wait_line(directory, "cpp", cpp, re.compile(rf"READY {cpp_port} {CPP_KEY}"))
            rust_command = [args.rust, rust_mode, cpp_port, CPP_KEY, version]
            with start(directory, "rust", rust_command) as rust:
                wait_success(rust, "rust")
            wait_success(cpp, "cpp")
    verify(directory, version, rust_key, cpp_names)
    print(f"{directory.name}: {len(cpp_names)} sessions, {len(cpp_names) * len(PROBES)} exact echoes", flush=True)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("cpp", type=Path, help="reference binary built by build_peer.py")
    parser.add_argument("rust", type=Path, help="workspace tarcap_peer example binary")
    parser.add_argument("results", type=Path, help="new directory for logs, commands, and exit codes")
    args = parser.parse_args()
    args.cpp = args.cpp.resolve(strict=True)
    args.rust = args.rust.resolve(strict=True)
    args.results.mkdir(parents=True)

    with start(args.results, "identity", [args.rust, "identity"]) as peer:
        wait_success(peer, "identity")
    [rust_key] = lines(args.results, "identity")
    check(re.fullmatch(r"[0-9a-f]{128}", rust_key), "Invalid Rust peer identity")

    modes = (
        ("rust-legacy-dials", "dial"),
        ("rust-eip8-dials", "dial-eip8"),
        ("cpp-legacy-dials", "listen"),
    )
    cases = [
        (case, version, rust_mode, 1)
        for case, rust_mode in modes
        for version in (5, 6)
    ]
    cases.append(("reconnect", 6, "listen", 2))
    failures = []
    for case, version, rust_mode, sessions in cases:
        try:
            run_case(args, case, version, rust_key, rust_mode, sessions)
        except (OSError, RuntimeError, subprocess.TimeoutExpired) as error:
            failures.append(f"{case}-v{version}: {error}")
    if failures:
        parser.exit(1, "\n".join(failures) + "\n")


if __name__ == "__main__":
    main()
