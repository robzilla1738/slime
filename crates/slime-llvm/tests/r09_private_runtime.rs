//! A private run may let Clang omit task entry points. A C host still owns the full ABI.
#![cfg(any(target_os = "macos", target_os = "linux"))]

use slime_llvm::driver::{compile_native, compile_native_run};
use slime_llvm::CodegenOptions;
use std::process::Command;

const PROGRAM: &str = r#"
declare ptr @slime_task_pool_create_default()
declare void @slime_task_pool_destroy(ptr)
define ptr @start_workers() {
    %pool = call ptr @slime_task_pool_create_default()
    ret ptr %pool
}
define void @finish_workers(ptr %pool) {
    call void @slime_task_pool_destroy(ptr %pool)
    ret void
}
"#;

#[test]
fn standalone_task_program_and_external_host_keep_their_own_api() {
    let dir = std::env::temp_dir().join(format!("slime-r09-link-{}", std::process::id()));
    std::fs::create_dir_all(&dir).expect("output directory");
    for mode in ["standalone", "host", "lookup"] {
        let path = dir.join(mode);
        let api = "extern void* start_workers(void); extern void finish_workers(void*);";
        let options = CodegenOptions::default();
        if mode == "standalone" {
            let main = format!("{api} int main(void) {{ void *p = start_workers(); if (!p) return 1; finish_workers(p); return 0; }}");
            compile_native_run(PROGRAM, &path, &options, &main).expect("private executable");
        } else if mode == "lookup" {
            // The lookup must also preserve unrelated symbols that are never
            // mentioned in the shim or LLVM source. Older glibc requires -ldl.
            let lookup = format!(
                r#"{api}
                #include <dlfcn.h>
                int main(void) {{
                    #ifdef __APPLE__
                    if (!dlsym(RTLD_DEFAULT, "malloc")) return 1;
                    #else
                    (void)sizeof(&dlsym);
                    #endif
                    void *p = start_workers();
                    if (!p) return 1;
                    finish_workers(p);
                    return 0;
                }}"#
            );
            compile_native_run(PROGRAM, &path, &options, &lookup).expect("dynamic lookup");
        } else {
            let host = format!(
                r#"{api}
                #include "slime_tasks.h"
                int main(void) {{
                    slime_task_pool_t *p = start_workers();
                    if (!p || slime_task_pool_parked_count(p)) return 1;
                    finish_workers(p);
                    return 0;
                }}"#
            );
            compile_native(PROGRAM, &path, &options, Some(&host)).expect("external harness");
        }
        assert!(Command::new(&path)
            .status()
            .expect("run task pool")
            .success());
        let output = Command::new("nm")
            .arg("-g")
            .arg(&path)
            .output()
            .expect("inspect symbols");
        assert!(output.status.success());
        let symbols = String::from_utf8(output.stdout).expect("symbol names");
        assert!(symbols.contains("slime_task_pool_create_default"));
        assert_eq!(
            symbols.contains("slime_task_pool_parked_count"),
            mode != "standalone"
        );
    }
}

#[test]
fn standalone_task_program_cannot_replace_an_unreferenced_runtime_symbol() {
    let path = std::env::temp_dir().join(format!("slime-r09-conflict-{}", std::process::id()));
    let ir =
        format!("{PROGRAM}\ndefine i32 @slime_task_pool_parked_count(ptr %pool) {{ ret i32 7 }}\n");
    let error = compile_native_run(
        &ir,
        &path,
        &CodegenOptions::default(),
        "int main(void) { return 0; }",
    )
    .expect_err("duplicate task symbol");
    assert!(
        error.to_string().contains("slime_task_pool_parked_count"),
        "{error}"
    );
}
