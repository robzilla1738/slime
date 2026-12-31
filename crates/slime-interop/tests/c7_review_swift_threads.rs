//! Keep all owners alive so thread IDs cannot be recycled during this check.
use slime_interop::{emit_ecosystem_package, Ecosystem, ExportModule};
use std::fs;
use std::process::Command;
use std::time::{SystemTime, UNIX_EPOCH};

#[test]
fn swift_nested_workers_keep_distinct_live_owners() {
    let stamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("clock")
        .as_nanos();
    let dir = std::env::temp_dir().join(format!("nested-{}-{stamp}", std::process::id()));
    emit_ecosystem_package(&ExportModule::new("nested"), Ecosystem::Swift, &dir)
        .expect("generate nested Swift binding");
    fs::write(
        dir.join("main.swift"),
        r#"
import Foundation
import Dispatch
#if os(Windows)
import WinSDK
#endif

func descend(_ ancestors: [SlimeThreadAffinity]) throws {
    let local = SlimeThreadAffinity()
    try local.check()
    precondition(local.ownerToken != 0)
    #if os(Windows)
    precondition(local.ownerToken == UInt64(WinSDK.GetCurrentThreadId()))
    #endif
    for other in ancestors {
        precondition(!other.isOwnerThread)
        do {
            try other.check()
            fatalError("accepted a live ancestor as owner")
        } catch let error as SlimeAbiError {
            precondition(error.code == 1 && error.message == "thread affinity violation")
        }
    }
    if ancestors.count < 3 {
        let done = DispatchSemaphore(value: 0)
        Thread.detachNewThread {
            do {
                try descend(ancestors + [local])
            } catch {
                fatalError("unexpected nested error: \(error)")
            }
            done.signal()
        }
        precondition(done.wait(timeout: .now() + 15) == .success)
        try local.check()
    }
}
try descend([])
"#,
    )
    .expect("write Swift host");
    let bin = dir.join(format!("probe{}", std::env::consts::EXE_SUFFIX));
    let build = Command::new("swiftc")
        .current_dir(&dir)
        .args(["-I", ".", "Nested.swift", "main.swift", "-o"])
        .arg(&bin)
        .status()
        .expect("compile host");
    assert!(build.success());
    assert!(Command::new(bin).status().expect("run host").success());
    fs::remove_dir_all(dir).expect("clean up generated binding");
}
