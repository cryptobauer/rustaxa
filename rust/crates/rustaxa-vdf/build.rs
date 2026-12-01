//! Build the pinned Taraxa VRF library for native Cargo builds. The submodule
//! includes the configure script. A POSIX shell, a C toolchain, and make are
//! required. Legacy builders can supply a compatible static archive.

use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

fn main() {
    println!("cargo:rerun-if-env-changed=TARAXA_VRF_LIB_DIR");
    let lib_dir = match env::var_os("TARAXA_VRF_LIB_DIR") {
        Some(path) => {
            let lib_dir = PathBuf::from(path);
            println!(
                "cargo:rerun-if-changed={}",
                lib_dir.join("libsodium.a").display()
            );
            lib_dir
        }
        None => build_vrf(),
    };
    let archive = lib_dir.join("libsodium.a");
    assert!(
        archive.is_file(),
        "Taraxa VRF static archive is missing: {}",
        archive.display()
    );
    println!("cargo:rustc-link-search=native={}", lib_dir.display());
}

fn build_vrf() -> PathBuf {
    let host = env::var("HOST").expect("Cargo sets HOST");
    let target = env::var("TARGET").expect("Cargo sets TARGET");
    assert!(
        host == target,
        "To build Taraxa VRF for {target} on {host}, set TARAXA_VRF_LIB_DIR to a directory containing a compatible libsodium.a"
    );

    let manifest_dir =
        PathBuf::from(env::var_os("CARGO_MANIFEST_DIR").expect("Cargo sets CARGO_MANIFEST_DIR"));
    let source = manifest_dir.join("../../../submodules/taraxa-vrf");
    let configure = source.join("configure");
    assert!(
        configure.is_file(),
        "Taraxa VRF source is missing. Run git submodule update --init submodules/taraxa-vrf from the repository root"
    );
    println!("cargo:rerun-if-changed={}", source.display());
    for name in [
        "AR", "ARFLAGS", "CC", "CFLAGS", "CPPFLAGS", "LD", "LDFLAGS", "LIBS", "NM", "RANLIB",
        "STRIP",
    ] {
        println!("cargo:rerun-if-env-changed={name}");
    }

    let out_dir = PathBuf::from(env::var_os("OUT_DIR").expect("Cargo sets OUT_DIR"));
    let build_dir = out_dir.join("taraxa-vrf");
    // Reconfigure and rebuild when Cargo detects a change to the source or toolchain options.
    if build_dir.exists() {
        fs::remove_dir_all(&build_dir).expect("Remove the previous Taraxa VRF build");
    }
    fs::create_dir(&build_dir).expect("Create the Taraxa VRF build directory");

    run(
        Command::new("sh")
            .arg(configure)
            .args([
                "--disable-maintainer-mode",
                "--enable-static",
                "--disable-shared",
                "--with-pic",
            ])
            .env("CONFIG_SITE", "/dev/null"),
        &build_dir,
    );
    let library_build_dir = build_dir.join("src/libsodium");
    let mut make = Command::new("make");
    if let Some(flags) = env::var_os("CARGO_MAKEFLAGS") {
        make.env("MAKEFLAGS", flags);
    }
    run(make.args(["V=1", "libsodium.la"]), &library_build_dir);
    library_build_dir.join(".libs")
}

fn run(command: &mut Command, directory: &Path) {
    let status = command
        .current_dir(directory)
        .status()
        .unwrap_or_else(|error| panic!("Cannot run {command:?} for Taraxa VRF: {error}"));
    assert!(
        status.success(),
        "Taraxa VRF command {command:?} failed: {status}"
    );
}
