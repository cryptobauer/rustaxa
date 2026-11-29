#!/usr/bin/env python3
"""Validate the Rust operator example and the five managed node profiles."""

import argparse
from contextlib import chdir
import json
import os
from pathlib import Path
import shutil
import signal
import subprocess
import sys
import tempfile

from common.node.settings import read_node_settings

REPO = Path(__file__).resolve().parents[2]


def check(daemon, input_path, chain_id, work):
    node = work / input_path.stem
    node.mkdir()
    config = node / "config.toml"
    shutil.copyfile(input_path, config)
    selector = ["--chain", "devnet"] if chain_id == 843 else ["--chain-id", str(chain_id)]
    subprocess.run(
        [daemon, "--command", "config", *selector, "--config", "config.toml",
         "--wallet", "wallet.json", "--genesis", "genesis.json"],
        cwd=node, check=True, timeout=30,
    )
    if config.read_bytes() != input_path.read_bytes():
        raise AssertionError(f"Config generation changed {input_path.name}")
    if {path.name for path in node.iterdir()} != {"config.toml", "genesis.json", "wallet.json"}:
        raise AssertionError(f"Unexpected files for {input_path.name}")
    with (node / "genesis.json").open() as source:
        if json.load(source)["chain_id"] != chain_id:
            raise AssertionError(f"Wrong genesis chain for {input_path.name}")
    print(f"Validated {input_path.relative_to(REPO)}", flush=True)


def check_restart(daemon, seed, work):
    from node_configuration_restart import copy_seed, observe, redact, wait_for_rpc

    node = work / "operator"
    secrets = copy_seed(seed, node, "toml")
    shutil.copyfile(REPO / "doc/example_config.toml", node / "config.toml")
    files = [node / name for name in ("config.toml", "genesis.json", "wallet.json")]
    original = [path.read_bytes() for path in files]
    observations = []
    for step in ("start", "restart"):
        with tempfile.TemporaryFile(dir=work) as output:
            process = subprocess.Popen(
                [daemon, "--config", "config.toml", "--wallet", "wallet.json", "--genesis", "genesis.json"],
                cwd=node, stdout=output, stderr=subprocess.STDOUT,
            )
            try:
                observations.append(observe(wait_for_rpc(process)))
            finally:
                if process.poll() is None:
                    process.terminate()
                try:
                    status = process.wait(timeout=10)
                except subprocess.TimeoutExpired:
                    process.kill()
                    process.wait()
                    raise
                if status not in (0, -signal.SIGTERM):
                    output.seek(0)
                    raise RuntimeError(redact(output.read(), secrets))
        if original != [path.read_bytes() for path in files]:
            raise AssertionError(f"The documented {step} changed operator inputs")
        print(f"Validated example {step} at height {observations[-1]['height']}", flush=True)
    if observations[0] != observations[1]:
        raise AssertionError("The documented restart changed the finalized RPC observations")

    from common.node.node import Node

    with chdir(node):
        managed = Node("config.toml", "wallet.json", "genesis.json",
                       Node.ManagedProcessInitMode(str(daemon), clean_data=False))
        try:
            for step in ("start", "restart"):
                if step == "restart":
                    managed.restart()
                if observe(hex(managed.eth.block_number)) != observations[0]:
                    raise AssertionError(f"Managed {step} returned different finalized RPC results")
                if original != [path.read_bytes() for path in files]:
                    raise AssertionError(f"Managed {step} changed operator inputs")
                print(f"Validated managed {step} at height {managed.eth.block_number}", flush=True)
        finally:
            managed.stop()


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--daemon", type=Path, required=True)
    parser.add_argument("--seed", type=Path, help="Also replay the qualified height-four integration seed on Linux")
    parser.add_argument("--isolated", action="store_true", help=argparse.SUPPRESS)
    args = parser.parse_args()
    daemon = args.daemon.resolve()
    if args.seed and not args.isolated:
        os.execvp("unshare", ["unshare", "--user", "--map-root-user", "--net", "--mount", "--fork",
                             sys.executable, str(Path(__file__).resolve()), *sys.argv[1:], "--isolated"])
    with tempfile.TemporaryDirectory() as directory:
        work = Path(directory)
        if args.seed:
            from node_configuration_restart import configure_namespace
            configure_namespace(work)
        check(daemon, REPO / "doc/example_config.toml", 843, work)
        for index in range(1, 6):
            profile = REPO / f"tests/py/config/config{index}.toml"
            reference = read_node_settings(profile.with_suffix(".json"))
            # The managed launcher selects chain zero for genesis generation.
            chain_id = reference.pop("chain_id")
            if chain_id != 0 or read_node_settings(profile) != reference:
                raise AssertionError(f"{profile.name} differs from the C++ reference settings")
            check(daemon, profile, chain_id, work)
        if args.seed:
            check_restart(daemon, args.seed.resolve(), work)


if __name__ == "__main__":
    main()
