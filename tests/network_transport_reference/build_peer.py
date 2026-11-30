#!/usr/bin/env python3
"""Build the reference fixture with the pure C++ bootnode's Aleth libraries."""

import argparse
import json
import shlex
import subprocess
from pathlib import Path


def run(command, directory):
    print(f"cd {shlex.quote(str(directory))} && {shlex.join(command)}", flush=True)
    subprocess.run(command, cwd=directory, check=True)


def replace_argument(command, option, value):
    command[command.index(option) + 1] = str(value)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("build", type=Path, help="pure C++ CMake build directory")
    parser.add_argument("output", type=Path, help="reference binary path")
    args = parser.parse_args()
    build = args.build.resolve()
    output = args.output.resolve()
    config = (build / "CMakeCache.txt").read_text().splitlines()
    for setting in ("RUSTAXA_ENABLE:BOOL=OFF", "CMAKE_GENERATOR:INTERNAL=Unix Makefiles"):
        if setting not in config:
            parser.error(f"build must have {setting}")

    database = json.loads((build / "compile_commands.json").read_text())
    host = next(entry for entry in database if entry["file"].endswith("/libp2p/Host.cpp"))
    repo = Path(host["file"]).parents[3]
    output.parent.mkdir(parents=True, exist_ok=True)
    peer_object = output.with_suffix(".o")
    source = Path(__file__).with_name("transport_peer_test.cpp").resolve()
    command = shlex.split(host["command"])
    replace_argument(command, "-o", peer_object)
    replace_argument(command, "-c", source)
    command.extend(["-I", str(repo / "libraries/common/include")])
    command.extend(["-I", str(repo / "libraries/core_libs/network/include")])
    run(command, host["directory"])

    bootnode = build / "programs/taraxa-bootnode"
    link = shlex.split((bootnode / "CMakeFiles/taraxa-bootnode.dir/link.txt").read_text())
    pending = output.with_suffix(".pending")
    replace_argument(link, "-o", pending)
    link[link.index("CMakeFiles/taraxa-bootnode.dir/main.cpp.o")] = str(peer_object)
    link = [
        f"--dependency-file={output.with_suffix('.link.d')}"
        if arg.startswith("--dependency-file=")
        else arg
        for arg in link
    ]
    run(link, bootnode)
    pending.replace(output)


if __name__ == "__main__":
    main()
