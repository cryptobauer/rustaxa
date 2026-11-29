fn main() {
    let fixture_headers = std::env::var_os("CARGO_FEATURE_PRODUCTION_INTEGRATION_TEST")
        .is_some()
        .then_some("../../../tests/rust/consensus");
    cxx_build::bridges([
        "src/ffi.rs",
        "src/application_ffi.rs",
        "src/network_ffi.rs",
        "src/production_ffi.rs",
    ])
    .include("../../../libraries/core_libs/consensus/include")
    .includes(fixture_headers)
    .std("c++20")
    .flag("-fvisibility=hidden")
    .compile("rustaxa-bridge");

    // Keep concrete application-host callbacks in a separate native archive.
    // Leaf users of the Rust staticlib must not select this CXX object merely
    // because it also contains generic CXX runtime support symbols.
    cxx_build::bridge("src/application_host_ffi.rs")
        .include("../../../libraries/core_libs/consensus/include")
        .includes(fixture_headers)
        .std("c++20")
        .flag("-fvisibility=hidden")
        .cargo_metadata(false)
        .compile("rustaxa_application_host_bridge");

    if fixture_headers.is_some() {
        cxx_build::bridge("src/historical_fixture.rs")
            .includes(fixture_headers)
            .include("../../../libraries/core_libs/consensus/include")
            .std("c++20")
            .flag("-fvisibility=hidden")
            .compile("rustaxa_historical_fixture");
    }
    if let Ok(destination) = std::env::var("RUSTAXA_APPLICATION_HOST_BRIDGE_OUT") {
        let source =
            std::path::PathBuf::from(std::env::var_os("OUT_DIR").expect("Cargo sets OUT_DIR"))
                .join("librustaxa_application_host_bridge.a");
        std::fs::copy(&source, &destination).expect("copy application host bridge archive");
    }
    println!("cargo:rerun-if-env-changed=RUSTAXA_APPLICATION_HOST_BRIDGE_OUT");
    println!("cargo:rerun-if-changed=src/ffi.rs");
    println!("cargo:rerun-if-changed=src/production_ffi.rs");
    println!("cargo:rerun-if-changed=../rustaxa-native-config/src/lib.rs");
    println!("cargo:rerun-if-changed=../../../tests/rust/consensus/rustaxa/selected_production_config.hpp");
    println!("cargo:rerun-if-changed=src/application_host_ffi.rs");
    println!("cargo:rerun-if-changed=src/historical_fixture.rs");
    println!("cargo:rerun-if-changed=../../../tests/rust/consensus/historical_state.hpp");
    println!(
        "cargo:rerun-if-changed=../../../libraries/core_libs/consensus/include/consensus/consensus_host_ports.hpp"
    );
    println!("cargo:rerun-if-changed=src/application_ffi.rs");
    println!("cargo:rerun-if-changed=src/network_ffi.rs");
}
