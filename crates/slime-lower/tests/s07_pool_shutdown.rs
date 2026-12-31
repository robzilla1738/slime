//! Verify shutdown in a real native executable, including the no-use case.
#[allow(dead_code)]
#[path = "support/t11_t12_parity.rs"]
mod support;

use slime_check::{Edition, PointerWidth};
use slime_llvm::{compile_native, emit_module, CodegenOptions, OptLevel};
use std::process::Command;

#[test]
fn the_published_pool_is_joined_once_when_the_native_program_exits() {
    let source = r#"
pub fn capacity() -> usize {
    let c: Chan<i64> = Chan.bounded(3usize)
    c.cap()
}
"#;
    let module = support::compile_mir_opts(
        "pool_exit",
        source,
        PointerWidth::W64,
        Edition::V05,
        None,
        false,
    );
    // Observe only after the real runtime has returned from joining its workers.
    let host = r#"
#include <stdio.h>
#include <stdint.h>
extern uintptr_t capacity(void);
extern void slime_task_pool_destroy(void *);
void observed_destroy(void *pool) {
    if (pool) {
        slime_task_pool_destroy(pool);
        puts("joined");
    }
}
int main(int argc, char **argv) {
    (void)argv;
    if (argc > 1 && (capacity() != 3 || capacity() != 3)) return 1;
    return 0;
}
"#;
    let dir = std::env::temp_dir().join(format!("s07-pool-exit-{}", std::process::id()));
    std::fs::create_dir_all(&dir).expect("create compilation directory");
    for opt_level in [OptLevel::O0, OptLevel::O3] {
        let options = CodegenOptions {
            opt_level,
            ..Default::default()
        };
        let ir = emit_module(&module, &options)
            .expect("emit executable")
            .llvm_ir;
        let instrumented = ir.replace("@slime_task_pool_destroy(", "@observed_destroy(");
        let bin = dir.join(format!(
            "shutdown{opt_level:?}{}",
            std::env::consts::EXE_SUFFIX
        ));
        compile_native(&instrumented, &bin, &options, Some(host)).expect("build native probe");
        for (args, expected) in [(&[][..], ""), (&["use"][..], "joined")] {
            let child = Command::new(&bin)
                .args(args)
                .output()
                .expect("run native probe");
            assert!(child.status.success(), "{child:?}");
            assert_eq!(String::from_utf8_lossy(&child.stdout).trim(), expected);
        }
    }
}
