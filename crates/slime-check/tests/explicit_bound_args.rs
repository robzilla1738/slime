//! Test that explicit trait arguments and Copy constrain view use.
use slime_check::{check_module_with_edition, Edition};
use slime_diagnostics::SourceMap;
use slime_hir::{lower_module, ModuleId};
use slime_syntax::parse;

fn diagnostics(source: &str) -> String {
    let mut sources = SourceMap::new();
    let parsed = parse(sources.add_file("bounds.slime", source), source);
    assert!(!parsed.diagnostics.has_errors(), "{:?}", parsed.diagnostics);
    let hir = lower_module(ModuleId(0), &parsed.module);
    assert!(!hir.diagnostics.has_errors(), "{:?}", hir.diagnostics);
    format!("{:?}", check_module_with_edition(&hir, Edition::V05).diagnostics)
}

#[test]
fn bound_arguments_constrain_the_receiver_even_without_a_method_call() {
    let source = r#"
struct Cell<T> { value: T }
trait Tag<T> { fn tag(self) -> u64 }
impl<T> Tag<T> for Cell<T> { fn tag(self) -> u64 { 1u64 } }
fn accept<C: Tag<u64>>(x: C) -> u64 { 7u64 }
fn main() {
    let a = Cell { value: 0u64 }
    assert accept(a) == 7u64
}
"#;
    let valid = diagnostics(source);
    assert!(!valid.contains("ErrorCode"), "{valid}");
    let invalid = diagnostics(&source.replace("0u64", "0u32"));
    assert!(invalid.contains("E0318"), "{invalid}");
}

#[test]
fn copy_requires_a_copyable_target() {
    for ty in ["String", "Vec<u64>", "mut u64", "T"] {
        let source = format!("fn f<T>(v: view {ty}) -> {ty} {{ v.copied() }}");
        let invalid = diagnostics(&source);
        assert!(invalid.contains("E0310"), "{invalid}");
    }
}
