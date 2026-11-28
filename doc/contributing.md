# Contributing to the Rust rewrite

Start with the [repository instructions](../AGENTS.md) for branch names, compatibility
rules, and build commands. Use the [rewrite plan](../PLAN.md) to find the production
caller and the Rust module that owns the behavior.

Before implementing a change, identify the result that caller must observe. Select
the check for it from the [rewrite validation strategy](rewrite_validation_strategy.md).
For execution or recovery work, see the [EVM cutover validation guide](evm_cutover_validation.md).

The [Git guide](git_practices.md) covers upstream synchronization. The
[C++ coding guide](coding_practices.md) covers C++ implementation practices.
