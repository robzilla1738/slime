//! Native task programs link a generated LLVM module to C runtime and harness objects.
#![cfg(any(target_os = "linux", target_os = "macos"))]

use slime_llvm::CodegenError;
use std::{fs, process::Command};

#[path = "../src/runtime/driver/runtime_objects.rs"]
mod runtime_objects;

#[test]
fn mixed_task_objects_keep_their_language_flags_and_link_order() {
    let dir = std::env::temp_dir().join(format!("slime task units {}", std::process::id()));
    fs::create_dir_all(&dir).expect("create task build directory");
    let sources = [
        dir.join("module.ll"),
        dir.join("tasks.c"),
        dir.join("shim.c"),
    ];
    fs::write(&sources[0], "define i32 @answer() { ret i32 41 }\n").expect("write generated IR");
    fs::write(
        &sources[1],
        r#"
        #if !SLIME_RECORD_HEAP || !SLIME_HAS_TASKS
        #error missing task runtime flags
        #endif
        extern int answer(void);
        int run_task(void) { return answer() + OFFSET; }
        "#,
    )
    .expect("write task runtime");
    fs::write(
        &sources[2],
        "extern int run_task(void); int main(void) { return run_task() != 42; }",
    )
    .expect("write main");
    let mut clang = Command::new("clang");
    clang.args(["-O3", "-Werror=unused-command-line-argument"]);
    let objects = runtime_objects::compile(
        &clang,
        &dir,
        &sources,
        &["-DSLIME_HAS_TASKS".into()],
        &["-DOFFSET=1".into()],
        true,
        true,
    )
    .expect("compile IR and both C sources");
    let program = dir.join("program");
    let link = Command::new("clang")
        .args(&objects)
        .arg("-o")
        .arg(&program)
        .output()
        .expect("link mixed objects");
    assert!(
        link.status.success(),
        "{}",
        String::from_utf8_lossy(&link.stderr)
    );
    assert!(Command::new(&program)
        .status()
        .expect("execute task")
        .success());
    for (object, symbol) in objects.iter().zip(["answer", "run_task", "main"]) {
        let names = Command::new("llvm-nm")
            .arg("--defined-only")
            .arg(object)
            .output()
            .expect("read object symbols");
        assert!(names.status.success());
        assert!(String::from_utf8_lossy(&names.stdout)
            .split_whitespace()
            .any(|name| name.trim_start_matches('_') == symbol));
    }
    fs::remove_dir_all(dir).expect("clean up task fixture");
}
