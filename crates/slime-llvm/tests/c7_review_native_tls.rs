//! TLS and clock APIs must link the same way with the explicit and implicit host ABI.
use slime_llvm::{compile_native, CodegenOptions};
use std::{env, fs, process::Command};

#[test]
fn thread_local_clock_runs_under_implicit_and_explicit_host_abis() {
    let root = env::temp_dir().join(format!("slime ABI clocks {}", std::process::id()));
    fs::create_dir_all(&root).expect("create clock build root");
    let harness = r#"
#define _POSIX_C_SOURCE 200809L
#include <sys/time.h>
#include <time.h>
#if defined(_WIN32) && defined(_MSC_VER)
#ifndef SLIME_WIN32_H
#error Missing MSVC platform shims
#endif
#elif defined(SLIME_WIN32_H)
#error The MSVC compatibility shim must not shadow system headers
#endif
extern int next_value(void);
int main(void) {
    struct timespec now;
    if (clock_gettime(CLOCK_MONOTONIC, &now) != 0) return 1;
    return next_value() == 8 && next_value() == 9 ? 0 : 2;
}
"#;
    let ir = r#"
@counter = internal thread_local global i32 7
define i32 @next_value() {
  %v = load i32, ptr @counter
  %next = add i32 %v, 1
  store i32 %next, ptr @counter
  ret i32 %next
}
"#;
    let explicit = if cfg!(all(windows, target_env = "gnu", target_arch = "x86_64")) {
        "x86_64-pc-windows-gnu".to_owned()
    } else {
        CodegenOptions::default().native_triple
    };
    for (name, native_triple) in [("explicit", explicit), ("implicit", String::new())] {
        let file = root.join(format!("{name}{}", env::consts::EXE_SUFFIX));
        let opts = CodegenOptions {
            native_triple,
            ..Default::default()
        };
        compile_native(ir, &file, &opts, Some(harness)).expect("link host clock and TLS");
        let status = Command::new(file).status().expect("execute clock");
        assert!(status.success(), "{name} {status}");
    }
    fs::remove_dir_all(root).expect("clean up generated binaries");
}
