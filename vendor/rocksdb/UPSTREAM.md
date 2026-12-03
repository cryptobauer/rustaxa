# RocksDB Rust binding

This directory contains the Rust source, tests, manifest, and license from
[rocksdb 0.24.0](https://crates.io/crates/rocksdb/0.24.0).
Cargo still uses the registry copy of `librocksdb-sys` 0.17.3+10.4.2.

The local patch adapts [upstream fix #1057](https://github.com/rust-rocksdb/rust-rocksdb/pull/1057)
to column-family descriptors. The descriptor holds its options privately.
Every descriptor-based open retains the options' comparator owner until
the database closes. This keeps the comparator lifetime tied to the open
path. Dynamic column-family creation still uses the upstream Options API.

The copy allows the upstream lifetime spelling under the workspace compiler.
The unused `automatically_derived` marker on the statistics enum's inherent
implementation was removed to support the workspace warnings check.
