//! A loadable library without the CLAP entry must fail before plugin initialization.
#[path = "support/x07_host.rs"]
mod x07_host;

use std::path::Path;
use std::process::Command;

#[test]
fn library_without_clap_entry_is_rejected() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let tmp = std::env::temp_dir().join(format!("x07 invalid plugin {}", std::process::id()));
    std::fs::create_dir_all(&tmp).expect("temporary directory");
    let host = x07_host::build_clap_host(&root, &root.join("tools/audio/x07_clap_host.c"), &tmp);
    let source = tmp.join("invalid.c");
    let plugin = tmp.join("invalid.clap");
    std::fs::write(&source, "int other(void) { return 1; }\n").expect("write fixture");
    let built = Command::new("clang")
        .arg("-shared")
        .arg(source)
        .arg("-o")
        .arg(&plugin)
        .output()
        .expect("build library");
    assert!(built.status.success(), "{built:?}");
    let result = Command::new(host)
        .args(["--kind", "synth"])
        .arg(plugin)
        .output()
        .expect("run verifier");
    assert_eq!(result.status.code(), Some(1), "{result:?}");
    assert!(
        String::from_utf8_lossy(&result.stderr).contains("missing clap_entry"),
        "{result:?}"
    );
    std::fs::remove_dir_all(tmp).expect("clean up fixture");
}
