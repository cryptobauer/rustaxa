# Build the release validator.
build:
    cargo build --locked --release --bin rustaxad

# Check formatting, run Clippy, and run the workspace tests.
check:
    cargo fmt --all --check
    cargo clippy --locked --workspace --all-targets --all-features
    cargo test --locked --workspace --all-features
    git diff --check

[private]
pre-commit: && check
    git diff --cached --check
    scripts/check-staged-file-size
