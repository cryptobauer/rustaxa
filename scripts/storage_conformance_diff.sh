#!/usr/bin/env bash

set -euo pipefail

ROOT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
BUILD_ROOT="${1:-/tmp/rustaxa-storage-conformance}"
CPP_BUILD_DIR="${BUILD_ROOT}/cpp"
RUST_BUILD_DIR="${BUILD_ROOT}/rust"
OUT_ROOT="${STORAGE_CONFORMANCE_OUTPUT_ROOT:-${1:+${BUILD_ROOT}/out}}"
OUT_ROOT="${OUT_ROOT:-${HOME}/artifacts/rustaxa-cleanup/storage-conformance}"

mkdir -p "${CPP_BUILD_DIR}" "${RUST_BUILD_DIR}" "${OUT_ROOT}"

exec 9>"${BUILD_ROOT}/.storage-conformance.lock"
# The shell holds the lock through its copy of descriptor 9.
python3 -c 'import fcntl; fcntl.flock(9, fcntl.LOCK_EX)'

ensure_toolchain() {
  local build_dir="$1"
  if [[ -f "${build_dir}/conan_toolchain.cmake" ]]; then
    return
  fi

  conan install "${ROOT_DIR}" \
    -s "build_type=Release" \
    -s "&:build_type=Release" \
    --profile:host=clang \
    --profile:build=clang \
    --build=missing \
    --output-folder="${build_dir}"
}

configure_and_build() {
  local build_dir="$1"
  shift

  ensure_toolchain "${build_dir}"
  cmake -S "${ROOT_DIR}" -B "${build_dir}" -DCMAKE_BUILD_TYPE=Release "$@"
  cmake --build "${build_dir}" --target storage_conformance_runner --parallel 12
}

echo "[1/4] Configuring and building C++ reference mode..."
configure_and_build "${CPP_BUILD_DIR}" \
  -DRUSTAXA_ENABLE=OFF

echo "[2/4] Configuring and building Rust storage shim mode..."
configure_and_build "${RUST_BUILD_DIR}" \
  -DRUSTAXA_ENABLE=ON

echo "[3/4] Running conformance scenarios..."
OUT_DIR="$(mktemp -d "${OUT_ROOT}/run.XXXXXXXX")"
echo "Transcript directory: ${OUT_DIR}"
"${CPP_BUILD_DIR}/bin/storage_conformance_runner" --output "${OUT_DIR}/cpp.json" >/dev/null
"${RUST_BUILD_DIR}/bin/storage_conformance_runner" --output "${OUT_DIR}/rust.json" >/dev/null
exec 9>&-

echo "[4/4] Diffing transcripts..."
python3 "${ROOT_DIR}/scripts/storage_conformance_compare.py" "${OUT_DIR}/cpp.json" "${OUT_DIR}/rust.json"
