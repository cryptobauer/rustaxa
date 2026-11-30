use std::{env, fs, path::Path};

fn main() {
    let mut build = cc::Build::new();
    build
        .cpp(true)
        .std("c++20")
        .file("src/validation/binomial.cpp");
    // Standalone Cargo uses the headers selected by the default node build.
    // CMake passes its own selection for builds in other directories.
    let configured = Path::new("/build/rust/boost-include-dirs.txt");
    println!("cargo:rerun-if-env-changed=RUSTAXA_BOOST_INCLUDE_DIRS");
    let includes = env::var("RUSTAXA_BOOST_INCLUDE_DIRS").ok().or_else(|| {
        println!("cargo:rerun-if-changed={}", configured.display());
        fs::read_to_string(configured).ok()
    });
    if let Some(includes) = includes {
        build.includes(includes.trim().split(';').filter(|path| !path.is_empty()));
    }
    build.include(env::var_os("DEP_GMP_INCLUDE_DIR").expect("MPFR and GMP headers"));
    println!("cargo:rerun-if-changed=src/validation/binomial.cpp");
    build.compile("rustaxa_binomial");
}
