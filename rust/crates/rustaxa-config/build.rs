#[cfg(not(feature = "legacy_cxx"))]
fn main() {}

#[cfg(feature = "legacy_cxx")]
fn main() {
    let mut build = cxx_build::bridge("src/lib.rs");
    if std::env::var_os("CARGO_FEATURE_PRODUCTION_INTEGRATION_TEST").is_some() {
        let fixture = "../../../tests/rust/consensus";
        build
            .file(format!("{fixture}/selected_production_config.cpp"))
            .include(fixture);
        println!("cargo:rerun-if-changed={fixture}/rustaxa/selected_production_config.hpp");
        println!("cargo:rerun-if-changed={fixture}/selected_production_config.cpp");
    }
    build
        .std("c++20")
        .flag("-fvisibility=hidden")
        .compile("rustaxa_config");
    println!("cargo:rerun-if-changed=src/lib.rs");
}
