#!/bin/sh
set -eu

scratch=$(mktemp -d)
trap 'rm -rf -- "$scratch"' EXIT
RUSTAXA_OWNER_TEST_SCRATCH_ROOT="$scratch" "$@"
