whitespace_paths := ". ':(exclude,glob)AI.md' ':(exclude,glob)**/AI.md' ':(exclude,glob)AI.md/**' ':(exclude,glob)**/AI.md/**'"

# Build the release validator.
build:
    cargo build --locked --release --bin rustaxad

# Check formatting, run Clippy, and run the workspace tests.
check:
    cargo fmt --all --check
    cargo clippy --locked --workspace --all-targets
    cargo test --locked --workspace --all-features
    git diff --check -- {{whitespace_paths}}

[private]
pre-commit: && check
    git diff --cached --check -- {{whitespace_paths}}
    scripts/check-staged-file-size
