//! The fifth Win64 argument is stack-passed. Exercise both high unsigned
//! values and negative signed values with the native C carrier types.
use slime_llvm::{compile_native, emit_module, CodegenOptions, OptLevel, Target};
use slime_lower::compile_to_mir;
use std::process::Command;

#[test]
fn mixed_narrow_params_across_register_and_stack_boundary() {
    let source = r#"
pub fn narrow_neg(a: u8,b: i8,c: u16,d: u8,e: i16) -> i16 { e }
pub fn narrow_hi(a: i8,b: i16,c: u8,d: i8,e: u16) -> u16 { e }
"#;
    let m = compile_to_mir("mixed", source).expect("lower mixed parameters");
    let options = CodegenOptions {
        target: Target::Native,
        opt_level: OptLevel::O0,
        ..Default::default()
    };
    let win = CodegenOptions {
        native_triple: "x86_64-pc-windows-msvc".to_owned(),
        ..options.clone()
    };
    let ir = emit_module(&m, &win).expect("Win64 module").llvm_ir;
    for name in ["narrow_neg", "narrow_hi"] {
        let signature = ir
            .lines()
            .find(|l| l.starts_with("define ") && l.contains(&format!("@{name}(")))
            .expect("export");
        assert_eq!(signature.matches("i32").count(), 6, "{signature}");
    }
    let harness = r#"
#include <stdint.h>
extern int32_t narrow_neg(uint32_t,int32_t,uint32_t,uint32_t,int32_t);
extern uint32_t narrow_hi(int32_t,int32_t,uint32_t,int32_t,uint32_t);
int main(void) {
    if (narrow_neg(255,-128,65535,255,-32768) != -32768) return 1;
    if (narrow_hi(-128,-32768,255,-128,65535) != 65535) return 2;
    return 0;
}
"#;
    let bin = std::env::temp_dir().join(format!(
        "slime-c7-mixed-{}{}",
        std::process::id(),
        std::env::consts::EXE_SUFFIX
    ));
    let host = emit_module(&m, &options).expect("native module");
    compile_native(&host.llvm_ir, &bin, &options, Some(harness)).expect("compile mixed harness");
    let result = Command::new(&bin).status().expect("run harness");
    std::fs::remove_file(&bin).expect("remove harness");
    assert!(result.success(), "{result}");
}
