//! A closed entry may refer to task functions only through LLVM globals.
//! Host code may additionally form symbol names during C preprocessing.
use slime_llvm::{compile_native, driver::compile_native_run, CodegenOptions, OptLevel};
use std::process::Command;

const IR: &str = r#"
declare ptr @slime_task_pool_create_default()
declare void @slime_task_pool_destroy(ptr)
@maker = private global ptr @slime_task_pool_create_default
@dispose = private global ptr @slime_task_pool_destroy
define ptr @make_pool() {
    %f = load volatile ptr, ptr @maker
    %p = call ptr %f()
    ret ptr %p
}
define void @release_pool(ptr %p) {
    %f = load volatile ptr, ptr @dispose
    call void %f(ptr %p)
    ret void
}
"#;

const MAIN: &str = r#"
#include <stddef.h>
typedef struct slime_task_pool_t Pool;
extern Pool *make_pool(void);
extern void release_pool(Pool *);
#ifdef HOST
#define TASK(sym) slime_task_pool_ ## sym
extern size_t TASK(parked_count)(Pool *);
#endif
int main(void) {
    Pool *p = make_pool();
    if (!p) return 1;
    int status = 0;
#ifdef HOST
    status = TASK(parked_count)(p) != 0;
#endif
    release_pool(p);
    return status;
}
"#;

#[test]
fn indirect_task_entries_and_a_host_only_macro_link_and_execute() {
    let options = CodegenOptions {
        opt_level: OptLevel::O0,
        ..Default::default()
    };
    let dir = std::env::temp_dir().join(format!("slime-r09-refs-{}", std::process::id()));
    std::fs::create_dir_all(&dir).expect("test directory");
    let host = format!("#define HOST\n{MAIN}");
    for (label, ir, harness) in [
        ("closed", IR.to_owned(), MAIN),
        ("external", IR.to_owned(), host.as_str()),
        (
            "dynamic",
            format!("{IR}\ndeclare ptr @dlsym(ptr,ptr)\n"),
            host.as_str(),
        ),
        (
            "definition",
            format!("{IR}\ndefine i32 @slime_custom() {{ ret i32 7 }}\n"),
            host.as_str(),
        ),
    ] {
        let binary = dir.join(format!("{label}{}", std::env::consts::EXE_SUFFIX));
        if label == "external" {
            compile_native(&ir, &binary, &options, Some(harness))
        } else {
            compile_native_run(&ir, &binary, &options, harness)
        }
        .unwrap_or_else(|e| panic!("{label} link: {e:?}"));
        let output = Command::new(&binary).output().expect("run");
        assert!(output.status.success(), "{label} failed: {output:?}");
    }
}
