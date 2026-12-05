# Build the release validator.
build:
    cargo build --locked --release --bin rustaxad

# Build and check the Linux release validator and bootnode.
check-release:
    tests/check-release-hardening --build

# Check Python and Rust, build documentation, and run the workspace tests.
check: check-python
    cargo fmt --all --check
    cargo clippy --locked --workspace --lib --bins
    cargo clippy --locked --workspace --all-targets
    cargo clippy --locked --workspace --all-targets --all-features
    cargo doc --locked --workspace --all-features --no-deps
    cargo test --locked --workspace --all-features
    git diff --check

# Check Python lint, formatting, and types.
check-python:
    python3 -m ruff check .
    python3 -m ruff format --check .
    python3 -m mypy

# Check the fixed PBFT parser inputs without starting a fuzz campaign.
fuzz-pbft-fixtures:
    cargo test --locked --manifest-path tests/fuzz/Cargo.toml --test pbft_fixtures

# Run one bounded PBFT fuzz campaign and save its inputs and logs.
fuzz-pbft:
    tests/fuzz/run-pbft-fuzz

# Report known advisories and dependency sources.
[no-exit-message]
[script("sh")]
audit-dependencies:
    set -eu

    required_version=0.22.2
    if ! installed_version=$(cargo-deny --version 2>/dev/null) ||
        [ "$installed_version" != "cargo-deny $required_version" ]; then
        printf 'Cargo Deny %s is required. Install it with:\n' "$required_version" >&2
        printf '  cargo install --locked cargo-deny --version %s\n' "$required_version" >&2
        exit 1
    fi

    exec cargo-deny --locked --format json --config deny.toml \
        check --show-stats advisories sources

[private]
pre-commit: && check
    git diff --cached --check
    .githooks/check-staged-file-size

# List catalog scenarios without starting containers.
simulation-list:
    python3 -m pytest simulations/scenario_suite.py --collect-only -q

# Select scenarios by pytest keyword expression.
simulation filter:
    python3 -m pytest simulations/scenario_suite.py -k {{quote(filter)}}

simulation-demo:
    python3 -m pytest simulations/scenario_suite.py -m demo

simulation-recovery:
    python3 -m pytest simulations/scenario_suite.py -m recovery

simulation-load:
    python3 -m pytest simulations/scenario_suite.py -m load

simulation-stress:
    python3 -m pytest simulations/scenario_suite.py -m stress

# Run the bounded scenarios for routine integration.
simulation-integration:
    python3 -m pytest simulations/scenario_suite.py -k 'transfer-and-resume or validator-restart and not under-load or steady-transfers'

# Select one exact category/name from the scenario catalog.
simulation-case id:
    python3 -m pytest --capture=tee-sys {{quote("simulations/scenario_suite.py::test_scenario[" + id + "]")}}

# Start a live dashboard in the foreground.
dashboard project="rustaxa-dashboard":
    RUSTAXA_DASHBOARD_LAUNCH={{uuid()}} docker compose -p {{quote(project)}} -f simulations/compose.yaml -f simulations/compose.dashboard.yaml up --build --abort-on-container-failure
