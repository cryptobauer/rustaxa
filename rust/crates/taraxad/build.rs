//! Emit the same Git metadata fields as the reference command.

use std::process::Command;

fn git(args: &[&str]) -> String {
    Command::new("git")
        .args(args)
        .output()
        .ok()
        .filter(|output| output.status.success())
        .and_then(|output| String::from_utf8(output.stdout).ok())
        .map(|value| value.trim_end().to_owned())
        .unwrap_or_default()
}

fn main() {
    for name in ["HEAD", "packed-refs", "refs/heads", "refs/tags"] {
        let path = git(&["rev-parse", "--git-path", name]);
        if !path.is_empty() && std::path::Path::new(&path).exists() {
            println!("cargo:rerun-if-changed={path}");
        }
    }
    println!("cargo:rerun-if-changed=build.rs");
    for (key, args) in [
        ("TARAXAD_GIT_BRANCH", &["branch", "--show-current"][..]),
        ("TARAXAD_GIT_COMMIT_HASH", &["rev-parse", "HEAD"]),
        ("TARAXAD_GIT_COMMIT_DATE", &["show", "-s", "--format=%aD"]),
        ("TARAXAD_GIT_DESCRIPTION", &["describe"]),
    ] {
        println!("cargo:rustc-env={key}={}", git(args));
    }
}
