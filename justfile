# Build the release validator.
build:
    cargo build --locked --release --bin rustaxad

# Build and check the Linux release validator and bootnode.
check-release:
    scripts/check-release-hardening --build

# Check formatting and documentation, run Clippy, and run the workspace tests.
check:
    cargo fmt --all --check
    cargo clippy --locked --workspace --lib --bins
    cargo clippy --locked --workspace --all-targets
    cargo clippy --locked --workspace --all-targets --all-features
    cargo doc --locked --workspace --all-features --no-deps
    cargo test --locked --workspace --all-features
    git diff --check

# Report known advisories and dependency sources.
audit-dependencies:
    scripts/check-rust-dependencies report

[private]
pre-commit: && check
    git diff --cached --check
    scripts/check-staged-file-size
