# Build the release validator.
build:
    cargo build --locked --release --bin rustaxad

# Build and check the Linux release validator and bootnode.
check-release:
    scripts/check-release-hardening --build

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
    cargo test --locked --manifest-path fuzz/Cargo.toml --test pbft_fixtures

# Run one bounded PBFT fuzz campaign and save its inputs and logs.
fuzz-pbft:
    scripts/run-pbft-fuzz

# Report known advisories and dependency sources.
audit-dependencies:
    scripts/check-rust-dependencies report

[private]
pre-commit: && check
    git diff --cached --check
    scripts/check-staged-file-size
