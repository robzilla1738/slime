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
    let source = format!("pub fn probe() uses {{ Console }} {{\n{statements}\n}}");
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

#[test]
fn loop_item_borrow_starts_with_the_loop() {
    expect_native_output(
        "split_loop",
        r#"
        let mut rest = "a,b,c"
        if rest.starts_with("a,") {
            rest = rest[2usize..rest.len()].trim()
        }
        for part in rest.split(",") {
            println(part)
        }
        "#,
        "b\nc\n",
    );
}

#[test]
fn live_item_still_protects_its_storage() {
    let errors = compile_to_mir_for_target_with_edition(
        "borrowed_split",
        r#"
        fn main() {
            let mut text = String.from("a,b")
            for field in text.as_str().split(",") {
                text.push_str("x")
                println(field)
            }
        }"#,
        BuildProfile::Dev,
        PointerWidth::W64,
        Edition::V05,
    )
    .expect_err("changing the backing buffer must invalidate its borrowed fields");
    for code in ["E0404", "E0409"] {
        assert!(
            errors
                .iter()
                .any(|e| e.code.as_ref().map(|c| c.as_str()) == Some(code)),
            "{errors:?}"
        );
    }
}

#[test]
fn indexed_field_view_cannot_outlive_backing_storage() {
    let errors = compile_to_mir_for_target_with_edition(
        "escaping_field",
        r#"
        fn bad() -> str {
            let field = String.from("a| b ").as_str().split("|")[1usize].trim()
            field
        }"#,
        BuildProfile::Dev,
        PointerWidth::W64,
        Edition::V05,
    )
    .expect_err("a borrowed field cannot escape a temporary buffer");
    assert!(
        errors
            .iter()
            .any(|e| e.code.as_ref().map(|c| c.as_str()) == Some("E0409")
                && e.message.contains("cannot escape")),
        "{errors:?}"
    );
}

#[test]
fn a_trimmed_split_field_still_borrows_the_original_owner() {
    let source = r#"
pub fn main() {
    let mut owner = String.from("prefix|  λé  |tail")
    let saved = owner.as_str().split("|")[1usize].trim()
    owner.push_str("0123456789abcdef0123456789abcdef")
    println(saved)
}
"#;
    let errors = compile_to_mir_for_target_with_edition(
        "trimmed_field",
        source,
        BuildProfile::Dev,
        PointerWidth::W64,
        Edition::V05,
    )
    .expect_err("writing the borrowed string while its field is live must fail");
    assert!(
        errors.iter().any(|e| e.code.as_ref().map(|c| c.as_str()) == Some("E0404")),
        "{errors:?}"
    );
    let after = source.replace("    println(saved)", "").replace(
        "    owner.push_str",
        "    println(saved)\n    owner.push_str",
    );
    compile(&after, PointerWidth::W64);
}
