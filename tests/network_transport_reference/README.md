# Aleth transport reference

This fixture runs the pure C++ Aleth Host and Session on loopback. The
workspace Rust peer sends a tarcap status fixture and five payloads. Aleth
echoes the original RLP bytes under the same capability message ID.
The Rust peer compares all bytes, and the runner matches both peers' payload
hashes. The status fixture exercises transport. The separate
`ReferenceTarcapPeer` helper can send the initial status from a node fixture
and collect real validator responses.

Use a pure C++ CMake build configured with Unix Makefiles,
`RUSTAXA_ENABLE=OFF`, and `CMAKE_EXPORT_COMPILE_COMMANDS=ON`. Set
`cpp_build` to its build directory and `results` to a new persistent
directory. Run these commands from the repository root.

```sh
cmake --build "$cpp_build" --target taraxa-bootnode --parallel 12
python3 tests/network_transport_reference/build_peer.py "$cpp_build" "$results/transport_peer_test"
cargo build --manifest-path rust/Cargo.toml --locked --release -p rustaxa-network \
  --example tarcap_peer --features transport-test-legacy-dial
python3 tests/network_transport_reference/run_matrix.py "$results/transport_peer_test" \
  rust/target/release/examples/tarcap_peer "$results/matrix"
```

The runner checks tarcap versions 5 and 6 when Rust dials with legacy auth,
Rust dials with EIP-8, and Aleth dials with legacy auth. It checks authenticated
peer IDs, Hello version 1029, and message offset 16. Payload lengths include
the message ID. The compression edge is 499 and 500 bytes. The fragmentation
edge is 15 MiB minus one byte, exactly 15 MiB, and 15 MiB plus one byte.

A separate test keeps one Rust listener active across two consecutive Aleth
connections with the same identity. Both sessions repeat all six echoes.
The runner saves commands, logs, and exit status for each process.
