//! An omitted native target must provide the host's platform headers to the
//! harness, even without a recording or another capability selecting them.
use slime_llvm::{driver::compile_native, CodegenOptions};
use std::{fs, process::Command};

#[test]
fn implicit_native_toolchain_stages_the_host_abi() {
    let root = std::env::temp_dir().join(format!("slime implicit ABI {}", std::process::id()));
    fs::create_dir_all(&root).expect("create ABI fixture");
    let program = root.join(format!("host{}", std::env::consts::EXE_SUFFIX));
    let harness = r#"
#if defined(_WIN32) && defined(_MSC_VER)
#include "slime_win32.h"
#include <sys/socket.h>
#ifndef _CRT_SECURE_NO_WARNINGS
#error missing MSVC runtime flags
#endif
#elif defined(_CRT_SECURE_NO_WARNINGS)
#error MSVC runtime flags on a non-MSVC host
#endif
extern int result(void);
int main(void) { return result() == 42 ? 0 : 1; }
"#;
    let options = CodegenOptions {
        native_triple: String::new(),
        ..Default::default()
    };
    compile_native(
        "define i32 @result() { ret i32 42 }\n",
        &program,
        &options,
        Some(harness),
    )
    .expect("compile harness for the implicit host");
    let status = Command::new(program).status().expect("run host executable");
    assert!(status.success());
    fs::remove_dir_all(root).expect("clean up ABI fixture");
}
