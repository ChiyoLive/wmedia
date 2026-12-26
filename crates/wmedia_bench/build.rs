//! Identify the build that actually ran, even when it was copied from another host.
use std::{env, process::Command};

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    let rustc = Command::new(env::var_os("RUSTC").unwrap())
        .arg("--version")
        .output()
        .expect("rustc --version");
    assert!(rustc.status.success());
    let compiler = String::from_utf8(rustc.stdout).unwrap();
    let target = env::var("TARGET").unwrap();
    let profile = env::var("PROFILE").unwrap();
    let opt = env::var("OPT_LEVEL").unwrap();
    let features = env::var("CARGO_CFG_TARGET_FEATURE").unwrap_or_default();
    println!(
        "cargo:rustc-env=WMEDIA_BUILD={} {target} {profile} opt={opt} cpu={features}",
        compiler.trim()
    );
}
