//! Win32 probe selection and exit-code handling, independent of the trap bodies.
#![cfg(windows)]

#[path = "support/trap_harness.rs"]
mod trap_harness;

use std::{fs, path::Path, process::Command};

const PROBE: &str = r#"
#include <string.h>
#include "trap_child.h"

static void expected_exit(void) { ExitProcess(71); }
static void normal_return(void) {}
static void illegal_instruction(void) { ExitProcess(EXCEPTION_ILLEGAL_INSTRUCTION); }
static void unrelated_fault(void) { ExitProcess(EXCEPTION_ACCESS_VIOLATION); }
int main(int argc, char **argv) {
    if (argc == 2) {
        TRAP_PROBE(expected_exit);
        TRAP_PROBE(normal_return);
        TRAP_PROBE(illegal_instruction);
        TRAP_PROBE(unrelated_fault);
        return 72;
    }
    if (!EXPECT_CHILD(expected_exit, 71)) return 1;
    if (!EXPECT_CHILD(illegal_instruction, EXCEPTION_ILLEGAL_INSTRUCTION)) return 2;
    if (EXPECT_CHILD(unknown, 71)) return 3;
    if (EXPECT_CHILD(normal_return, 71)) return 4;
    if (EXPECT_CHILD(unrelated_fault, EXCEPTION_ILLEGAL_INSTRUCTION)) return 5;
    if (EXPECT_CHILD(illegal_instruction, 71)) return 6;
    return 0;
}
"#;

#[test]
fn named_children_require_exact_status_even_with_spaces_in_the_executable_path() {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join("child process status");
    fs::create_dir_all(&dir).expect("probe directory");
    let src = dir.join("probe.c");
    let exe = dir.join("status probe.exe");
    fs::write(&src, PROBE).expect("write probe");
    let status = trap_harness::compiler()
        .args(["-std=c11", "-Wall", "-Wextra", "-Werror"])
        .arg(&src)
        .arg("-o")
        .arg(&exe)
        .status()
        .expect("compile probe");
    assert!(status.success(), "compilation failed: {status}");
    let status = Command::new(exe)
        .current_dir(dir)
        .status()
        .expect("run probe");
    assert!(status.success(), "unexpected child result: {status}");
}
