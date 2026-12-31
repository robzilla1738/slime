//! The native C harness must call narrow numerics using their MIR scalar ABI.
//! Win64 does not extend C char or short arguments to a complete 32-bit value.

use slime_llvm::{emit_module, CodegenOptions, Target};
use slime_lower::compile_to_mir;
use slime_mir::verify_all;

#[test]
fn win64_narrow_numeric_arguments_and_returns_use_full_32_bit_lanes() {
    let source = r#"
pub fn signed_byte(a: i8) -> i8 { a.wrapping_neg() }
pub fn unsigned_byte(a: u8) -> u8 { a.wrapping_neg() }
pub fn signed_word(a: i16) -> i16 { a.swap_bytes() }
pub fn unsigned_word(a: u16) -> u16 { a.swap_bytes() }
pub fn negative(a: i8) -> bool { a < 0i8 }
"#;
    let mut module = compile_to_mir("win_numeric", source).expect("lower numeric harness");
    verify_all(&mut module).expect("verify numeric harness");
    let options = CodegenOptions {
        target: Target::Native,
        native_triple: "x86_64-pc-windows-msvc".to_owned(),
        ..Default::default()
    };
    let ir = emit_module(&module, &options).expect("emit Win64").llvm_ir;
    for (name, result) in [
        ("signed_byte", "i32"),
        ("unsigned_byte", "i32"),
        ("signed_word", "i32"),
        ("unsigned_word", "i32"),
        ("negative", "i1"),
    ] {
        let signature = format!("{result} @{name}(i32 ");
        assert!(
            ir.lines()
                .any(|line| line.starts_with("define ") && line.contains(&signature)),
            "expected Win64 scalar signature {signature}…)"
        );
    }
}
