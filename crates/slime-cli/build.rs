//! Platform-specific linker arguments for the Slime CLI and its test binaries.
fn main() {
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        // Match the 8 MiB main-thread stack available on Unix so recursive
        // parser/checker/driver paths do not overflow Windows' 1 MiB default.
        println!("cargo:rustc-link-arg-bin=slime=/STACK:8388608");
        println!("cargo:rustc-link-arg-tests=/STACK:8388608");
    }
}
