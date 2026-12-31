//! Independent parked tasks must retain their own stack frames across a wakeup.
use std::process::Command;

#[test]
fn native_parked_arrays_keep_their_own_slots() {
    let source = r#"
pub fn main() uses { Clock } {
    let gate: Chan<u32> = Chan.bounded(128usize)
    let total = AtomicU64.new(0u64)
    let deadline = Clock.deadline_after_ns(10000000000u64)
    tasks(max: 129u32) {
        for i in 0u32..128u32 {
            spawn {
                let mut slots = [0u32; 16384]
                slots[0] = i + 1u32
                match gate.recv_wait(deadline) {
                    RecvWaitResult.Item(idx) => { let _ = total.fetch_add(slots[idx.to_usize()].to_u64()) }
                    _ => {}
                }
            }
        }
        spawn {
            for _ in 0u32..128u32 { let _ = gate.send(0u32) }
        }
    }
    println(total.load())
}
"#;
    let path = std::env::temp_dir().join(format!("stack-split-{}.slime", std::process::id()));
    std::fs::write(&path, source).expect("write program");
    let result = Command::new(env!("CARGO_BIN_EXE_slime"))
        .arg("run")
        .arg(&path)
        .args(["--backend", "native", "--no-record"])
        .env("SLIME_TASK_WORKERS", "1")
        .output()
        .expect("native run");
    std::fs::remove_file(&path).expect("clean program");
    assert!(result.status.success(), "{result:?}");
    assert_eq!(String::from_utf8_lossy(&result.stdout).trim(), "8256");
}
