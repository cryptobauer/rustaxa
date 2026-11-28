# Rustaxa

Follow the [repository guidelines](../AGENTS.md) for compatibility requirements, C++ overlay design, and validation. The [rewrite roadmap](../PLAN.md) identifies the Rust owner of each subsystem. Get approval before changing original C++ code.

Use `rg` to search text and `fdfind` to find files. When practical, put callers above their callees. Add comments only when they explain a technical constraint.

Use `tracing` for Rust logging and `anyhow` for application error handling.

Run `make build` to build the daemon. The Makefile uses `/build` by default and places test executables in its `bin` directory. To build or test the Rust workspace separately, run `cargo build` or `cargo test` from the `rust` directory.
