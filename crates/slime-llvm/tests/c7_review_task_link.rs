//! Exercise IR -> task runtime -> harness on one binary and its trap path.
#![cfg(any(target_os = "linux", target_os = "macos"))]

use slime_llvm::{driver::compile_native, CodegenOptions};
use std::process::Command;

#[test]
fn mixed_task_objects_preserve_calls_and_main_thread_traps() {
    let ir = r#"
declare ptr @slime_task_pool_create(i64, ptr, ptr)
declare i64 @slime_task_pool_parked_count(ptr)
declare void @slime_task_pool_destroy(ptr)
declare void @__slime_trap(i32) cold noreturn nounwind

define i32 @probe(i32 %argc) {
  %pool = call ptr @slime_task_pool_create(i64 0, ptr null, ptr null)
  %missing = icmp eq ptr %pool, null
  br i1 %missing, label %failure, label %check
check:
  %waiting = call i64 @slime_task_pool_parked_count(ptr %pool)
  call void @slime_task_pool_destroy(ptr %pool)
  %empty = icmp eq i64 %waiting, 0
  br i1 %empty, label %ready, label %failure
ready:
  %normal = icmp eq i32 %argc, 1
  br i1 %normal, label %ok, label %trap
ok:
  ret i32 37
trap:
  call void @__slime_trap(i32 7)
  unreachable
failure:
  ret i32 3
}
"#;
    let harness = "extern int probe(int); int main(int argc, char **argv) { return probe(argc); }";
    let root = std::env::temp_dir().join(format!(
        "slime task objects {} {}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .expect("clock")
            .as_nanos()
    ));
    std::fs::create_dir(&root).expect("private test directory");
    let exe = root.join("task probe");
    compile_native(ir, &exe, &CodegenOptions::default(), Some(harness)).expect("link all objects");
    let ok = Command::new(&exe).status().expect("run task probe");
    let trap = Command::new(&exe).arg("trap").status().expect("run trap");
    std::fs::remove_dir_all(&root).expect("clean test directory");
    assert_eq!(ok.code(), Some(37));
    assert_eq!(trap.code(), Some(107));
}
