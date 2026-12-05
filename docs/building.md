# Build and test

Run these commands from the repository root.

## Ubuntu 24.04

Install the native build tools for RocksDB, bindgen, and GMP. Install rustup before running Cargo. The repository toolchain file selects Rust 1.100.0 with rustfmt and Clippy.

```sh
sudo apt-get update
sudo apt-get install binutils build-essential clang-18 cmake libclang-18-dev m4 pkg-config python3
```

## macOS

Install Rust with rustup and install Xcode or its Command Line Tools. The
RocksDB build uses `libclang` from the Apple toolchain. If Bindgen cannot find
`libclang` in a custom LLVM installation, set `LIBCLANG_PATH` to the directory
that contains `libclang.dylib`.

## Release executables

```sh
cargo build --locked --release
target/release/rustaxad --version
cargo build --locked --release -p rustaxa-bootnode
target/release/rustaxa-bootnode --version
```

Run `just check-release` to build both Linux release executables and verify that they are position-independent, use full RELRO, and have a non-executable stack. To check binaries from a packaging build, pass their paths to `tests/check-release-hardening` in validator and bootnode order.

Release builds check integer overflow in workspace crates. Use explicit wrapping operations for arithmetic that must wrap.

New installations use `~/.rustaxa` for validator files and the bootnode key.
The validator looks for operator files and chain data in `~/.rustaxa` first,
then in an existing `~/.taraxa` installation.
The bootnode uses an existing `~/.taraxa/taraxa-bootnode.key` when the new key is absent.
Update service commands to use the `rustaxa-bootnode` executable.

The validator runs the chain. The bootnode provides peer discovery. To start a validator, follow the [operator quickstart](quickstart_guide.md).

## Development checks

Install [just](https://just.systems/man/en/installation.html) for the build and check recipes and the Git pre-commit hook. Run `just --list` to see the available recipes.

`just check` runs the Python checks, checks Rust formatting, runs Clippy, builds the Rustdoc documentation, and runs the workspace tests. Clippy checks production libraries and binaries with the default features. It also checks all targets with the default features and with all features. Rustdoc and the tests use all features. The workspace manifest sets the lint levels. To test a single crate first, use its Cargo package name in the focused command.

Cargo treats lint warnings in local packages as errors. This applies to workspace crates and vendored path dependencies, including when you run Cargo directly.

```sh
cargo test --locked -p rustaxa-network
just check
```

For wallet, proof, or VRF changes, run the [draft-03 reference vectors](vrf_compatibility.md). Toolchain or target changes also require checking that the release signer clears SHA-512 working registers on x86-64 Linux.

```sh
cargo test --locked -p rustaxa-vdf --test vrf-draft03
```

Use the [Validator black-box tests](../crates/rustaxa-blackbox/README.md) for public node behavior and the [release qualification guide](evm_cutover_validation.md) for execution and restart changes. Branch and commit conventions are in the [repository guidelines](../AGENTS.md).

## Python checks

Use Python 3.12 to install the check tools and script dependencies in a
virtual environment. Activate that environment when running `just check`
or committing with the repository's pre-commit hook.

```sh
python3.12 -m venv ~/.venvs/rustaxa-checks
. ~/.venvs/rustaxa-checks/bin/activate
python3 -m pip install -r dev-requirements.txt
just check-python
```

Enable the repository hooks with `git config core.hooksPath .githooks` if the
checkout has no hook path configured.

Ruff checks imports, common bugs, and formatting. Mypy requires annotations
on function parameters and return values. Both tools check the extensionless
Python commands as well as the `.py` files. Run `python3 -m ruff format .`
to apply the formatter.

## Dashboard browser tests

Use Node.js 20 or later and a host with the Chromium system dependencies.
From the repository root, install Playwright in your user cache and run the
tests. They use local fixtures.

```sh
dashboard_deps="${XDG_CACHE_HOME:-$HOME/.cache}/rustaxa/dashboard-tests"
mkdir -p "$dashboard_deps"
npm install --prefix "$dashboard_deps" playwright@1.65.2
"$dashboard_deps/node_modules/.bin/playwright" install --only-shell chromium
NODE_PATH="$dashboard_deps/node_modules" node tests/dashboard/freshness.cjs
NODE_PATH="$dashboard_deps/node_modules" node tests/dashboard/drilldowns.cjs
NODE_PATH="$dashboard_deps/node_modules" node tests/dashboard/packet-activity.cjs
```

## Dependency audit

Install Cargo Deny 0.22.2, then run the report from the repository root.

```sh
cargo install cargo-deny --locked --version 0.22.2
just audit-dependencies
```

The report checks the locked dependency graph for RustSec advisories and approved sources. It returns Cargo Deny's exit status. To save the JSON report, run `just audit-dependencies 2> dependency-audit.jsonl`. Review the report separately from `just check`.
