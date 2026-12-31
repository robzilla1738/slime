//! Locate Windows failure relative to actual channel use and worker teardown.
#![cfg(windows)]
use slime_llvm::{compile_native, emit_module, CodegenOptions, OptLevel};
use slime_lower::{compile_to_mir, verify_mir};
use std::process::Command;

#[test]
fn trace_default_pool_shutdown() {
    let mut mir = compile_to_mir(
        "exit",
        r#"
pub fn capacity() -> usize {
    let c: Chan<i64> = Chan.bounded(3usize)
    c.cap()
}
"#,
    )
    .unwrap();
    verify_mir(&mut mir).unwrap();
    let host = r#"
#include <stdio.h>
#include <stdlib.h>
#include <stdint.h>
#include <string.h>
#include <windows.h>
extern uintptr_t capacity(void);
extern void slime_task_pool_destroy(void *);
extern void *slime_task_pool_create_default(void);
static void trace(const char *s) {
    DWORD n;
    WriteFile(GetStdHandle(STD_ERROR_HANDLE), s, (DWORD)strlen(s), &n, NULL);
}
static void *manual;
static int quiet;
void observed_destroy(void *pool) {
    trace("join-start ");
    if (!pool) abort();
    slime_task_pool_destroy(pool);
    trace("join-done ");
    if (!quiet) puts("joined");
    trace("printed ");
}
static void at_exit(void) {
    trace("atexit ");
    if (manual) observed_destroy(manual);
}
int main(int argc, char **argv) {
    trace("main ");
    if (atexit(at_exit)) return 5;
    if (argc > 1 && argv[1][0]=='c') {
        manual=slime_task_pool_create_default();
        if (!manual) return 2;
    } else if (argc>1) {
        quiet=argv[1][0]=='q';
        if (capacity()!=3) return 3;
        trace("first ");
        if (capacity()!=3) return 4;
        trace("second ");
    }
    trace("return ");
    return 0;
}
"#;
    let mut failures = Vec::new();
    for opt_level in [OptLevel::O0, OptLevel::O3] {
        let opts = CodegenOptions {
            opt_level,
            ..Default::default()
        };
        let ir = emit_module(&mir, &opts).unwrap().llvm_ir;
        let instrumented = ir.replace("@slime_task_pool_destroy(", "@observed_destroy(");
        let path = std::env::temp_dir().join(format!(
            "s07-phases-{}-{opt_level:?}.exe",
            std::process::id()
        ));
        compile_native(&instrumented, &path, &opts, Some(host)).unwrap();
        for mode in ["", "control", "use", "quiet"] {
            let mut cmd = Command::new(&path);
            if !mode.is_empty() {
                cmd.arg(mode);
            }
            let child = cmd.output().unwrap();
            let trace = String::from_utf8_lossy(&child.stderr);
            let stdout = String::from_utf8_lossy(&child.stdout);
            eprintln!(
                "{opt_level:?} {mode:?} {:?} stdout={stdout:?} phase={trace:?}",
                child.status
            );
            let expected = if matches!(mode, "use" | "control") {
                "joined"
            } else {
                ""
            };
            if !child.status.success()
                || stdout.trim() != expected
                || trace.matches("join-done").count() != usize::from(!mode.is_empty())
            {
                failures.push((opt_level, mode));
            }
        }
    }
    assert!(failures.is_empty(), "{failures:?}");
}
