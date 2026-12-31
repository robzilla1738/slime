//! Compile multithreaded C trap probes against the host threading implementation.
use std::path::Path;
use std::process::Command;

pub fn compiler() -> Command {
    let mut cc = Command::new("clang");
    if cfg!(windows) {
        let root = Path::new(env!("CARGO_MANIFEST_DIR"));
        cc.arg("-D_CRT_SECURE_NO_WARNINGS").arg("-I").arg(root.join("tests/support"));
    }
    if cfg!(all(windows, target_env = "msvc")) {
        cc.arg("-isystem").arg(Path::new(env!("CARGO_MANIFEST_DIR")).join("../../runtime/win32-compat"));
    } else {
        cc.arg("-pthread");
    }
    cc
}
