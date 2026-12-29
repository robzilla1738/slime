//! Temporary text must retain both its storage and its UTF-8 byte stride.
use slime_check::PointerWidth;
use slime_llvm::{compile_native, emit_module, CodegenOptions, OptLevel, Target};
use slime_lower::{compile_to_mir_for_target_with_edition, verify_mir, BuildProfile};
use slime_syntax::Edition;
use std::process::Command;

fn compile(source: &str, width: PointerWidth) -> slime_mir::Module {
    let mut module = compile_to_mir_for_target_with_edition(
        "r05",
        source,
        BuildProfile::Dev,
        width,
        Edition::V05,
    )
    .expect("valid temporary text");
    verify_mir(&mut module).expect("valid ownership and drops");
    module
}

fn expect_native_output(name: &str, statements: &str, expected: &str) {
    let source = format!("pub fn probe() {{\n{statements}\n}}");
    let module = compile(&source, PointerWidth::W64);
    let options = CodegenOptions {
        target: Target::Native,
        opt_level: OptLevel::O3,
        ..Default::default()
    };
    let ir = emit_module(&module, &options).expect("native IR");
    let path = std::env::temp_dir().join(format!("r05_{}_{name}", std::process::id()));
    let harness = "extern void probe(void); int main(void) { probe(); return 0; }";
    let bin = compile_native(&ir.llvm_ir, &path, &options, Some(harness)).expect("native build");
    let run = Command::new(bin.path).output().expect("run native");
    assert!(run.status.success(), "{run:?}");
    assert_eq!(run.stdout, expected.as_bytes());
}

#[test]
fn named_text_containers() {
    expect_native_output(
        "named",
        r#"
        let lines = "one\ntwo\nthree".lines()
        println(lines[1usize])
        let parts = "a|two|three".split("|")
        let copy = parts[1usize].to_string()
        println(copy)
        "#,
        "two\ntwo\n",
    );
}

#[test]
fn print_directly_indexed_line() {
    expect_native_output(
        "lines",
        r#"println("one\ntwo\nthree".lines()[1usize])"#,
        "two\n",
    );
}

#[test]
fn copy_directly_indexed_split() {
    expect_native_output(
        "split",
        r#"
        let copy = "a|two|three".split("|")[1usize].to_string()
        println(copy)
        "#,
        "two\n",
    );
}
