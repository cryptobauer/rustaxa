#!/usr/bin/env bash

set -euo pipefail

# Pass pytest arguments through. Use --setup-only to install Python dependencies.
cd "$(dirname "$0")"

python_bin=${PYTHON_BIN:-python3.11}
if ! command -v "$python_bin" >/dev/null 2>&1; then
  echo "Error: Python 3.11 is required (set PYTHON_BIN to an explicit Python 3.11 executable)." >&2
  exit 1
fi
if ! "$python_bin" -c 'import sys; raise SystemExit(sys.version_info[:2] != (3, 11))'; then
  echo "Error: $python_bin is not Python 3.11." >&2
  exit 1
fi

environment=$("$python_bin" -c 'import hashlib, pathlib, sys
print(pathlib.Path(sys.executable).resolve(), sys.version, hashlib.sha256(pathlib.Path("requirements.txt").read_bytes()).hexdigest())')
if [[ ! -x venv/bin/python || ! -f venv/.requirements || $(<venv/.requirements) != "$environment" ]]; then
  "$python_bin" -m venv --clear venv
  venv/bin/python -m pip install --disable-pip-version-check --requirement requirements.txt
  printf '%s\n' "$environment" > venv/.requirements
fi

if [[ ${1:-} == "--setup-only" ]]; then
  exit 0
fi
exec venv/bin/python -m pytest "$@"
