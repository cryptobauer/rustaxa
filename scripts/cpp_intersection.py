#!/usr/bin/env python3
"""List, write, or apply changes to files present in the upstream C++ tree."""

import argparse
import os
from pathlib import Path
import subprocess
import sys


def git(*args):
    return subprocess.check_output(["git", *args])


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("operation", choices=["list", "patch", "apply"])
    parser.add_argument("upstream")
    parser.add_argument("base")
    parser.add_argument("head")
    parser.add_argument("--output", type=Path)
    parser.add_argument("paths", nargs="*")
    args = parser.parse_intermixed_args()
    if not args.base or not args.head:
        parser.error("set both ends of the commit range")
    if args.operation == "apply":
        for flags in [[], ["--cached"]]:
            subprocess.run(["git", "diff", *flags, "--quiet"], check=True)

    upstream_files = set(git("ls-tree", "-rz", "--name-only", args.upstream).split(b"\0"))
    changed = git("diff", "--no-renames", "--diff-filter=M", "--name-only", "-z",
                  args.base, args.head, "--", *args.paths)
    paths = [os.fsdecode(path) for path in changed.split(b"\0") if path and path in upstream_files]
    if not paths:
        parser.exit(1, "No intersection paths detected\n")

    if args.operation == "list":
        for path in paths:
            print(path)
        return
    patch = git("--literal-pathspecs", "diff", "--binary", args.base, args.head, "--", *paths)
    if args.operation == "patch":
        if args.output is None:
            parser.error("patch requires --output")
        args.output.parent.mkdir(parents=True, exist_ok=True)
        args.output.write_bytes(patch)
        print(f"Wrote intersection patch to {args.output}")
    else:
        subprocess.run(["git", "apply", "--index", "--3way", "-"], input=patch, check=True)


if __name__ == "__main__":
    try:
        main()
    except subprocess.CalledProcessError as error:
        sys.exit(error.returncode)
