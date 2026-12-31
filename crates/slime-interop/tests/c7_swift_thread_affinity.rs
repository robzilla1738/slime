//! Compile the generated package and exercise both sides of the affinity check.
use slime_interop::{emit_ecosystem_package, Ecosystem, ExportModule};
use std::fs;
use std::process::Command;
use std::time::{SystemTime, UNIX_EPOCH};

#[test]
fn swift_owner_token_distinguishes_a_second_thread() {
    let stamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("clock")
        .as_nanos();
    let root = std::env::temp_dir().join(format!("affinity-{}-{stamp}", std::process::id()));
    emit_ecosystem_package(&ExportModule::new("affinity"), Ecosystem::Swift, &root)
        .expect("generate Swift package");
    let wrapper = root.join("Affinity.swift");
    let source = fs::read_to_string(&wrapper).expect("read generated wrapper");
    assert!(
        source.contains("GetCurrentThreadId()"),
        "missing Windows thread identity"
    );
    fs::write(
        root.join("main.swift"),
        r#"
import Foundation
import Dispatch
let owner = SlimeThreadAffinity()
try owner.check()
let done = DispatchSemaphore(value: 0)
Thread.detachNewThread {
    precondition(!owner.isOwnerThread)
    do {
        try owner.check()
        fatalError("foreign thread accepted")
    } catch {}
    done.signal()
}
precondition(done.wait(timeout: .now() + 10) == .success)
try owner.check()
"#,
    )
    .expect("write Swift host");
    let bin = root.join(format!("host{}", std::env::consts::EXE_SUFFIX));
    let compiled = Command::new("swiftc")
        .arg("-I")
        .arg(&root)
        .arg(wrapper)
        .arg(root.join("main.swift"))
        .arg("-o")
        .arg(&bin)
        .status()
        .expect("compile Swift host");
    assert!(compiled.success());
    assert!(Command::new(bin)
        .status()
        .expect("run Swift host")
        .success());
    fs::remove_dir_all(root).expect("clean up package");
}
