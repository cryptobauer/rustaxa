# Reth ECIES source

This is the Reth `reth-ecies` crate from tag `v1.8.3`, commit
`42197415102b7a20be42e4fe919f024b81ceb55b`. The MIT and Apache-2.0 license
files are from the root of that revision.

[Source at the pinned revision](https://github.com/paradigmxyz/reth/tree/42197415102b7a20be42e4fe919f024b81ceb55b/crates/net/ecies)

The Taraxa Cargo workspace uses this exact version as a local path dependency.
The copy sits outside the Taraxa Rust workspace to keep the upstream source
layout and allow the standalone test suite to use its own lockfile.

## Local patch

Apply `taraxa.patch` with `patch -p1` from the upstream
`crates/net/ecies` directory, then run `cargo fmt` with the workspace toolchain.
The patch makes the crate standalone and adapts the peer-ID conversions from
`crates/net/peers/src/lib.rs` at the same revision.

The compatibility code adds legacy auth and ack to the low-level ECIES API and
lets the caller supply the 13 authenticated frame header bytes. It allows the
established connection to transfer its ingress and egress state to separate
socket owners. Both directions use the original Reth frame encryption and MAC.
The original Reth codec and stream still use EIP-8. Taraxa's production dial path
uses Reth's EIP-8 auth. Its listener accepts both forms and replies in the same
form as the initiator. Taraxa owns Hello, compression, and packet reassembly in
`rustaxa-network`.

## Update procedure

When advancing Reth or correcting the compatibility code, update the source and
the patch together. Apply the patch to a clean copy of the pinned crate. Format
the reconstructed crate and compare its manifest and source with this copy.
Review changes to auth parsing, frame key setup, and authenticated header
handling. Refresh the workspace lockfile and the standalone lockfile used for
the upstream tests.

Run both Rust test suites and the independent C++ matrix before accepting an
update.

```sh
cargo test --locked --manifest-path vendor/reth-ecies/Cargo.toml
cargo test --locked --manifest-path rust/Cargo.toml -p rustaxa-network
cargo build --locked --manifest-path rust/Cargo.toml -p rustaxa-network \
  --example tarcap_peer --features transport-test-legacy-dial
```

See [the C++ reference harness](../../tests/network_transport_reference) for
the interoperability matrix. The legacy dial feature is for that harness.
