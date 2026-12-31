#![allow(clippy::unwrap_used, missing_docs)]

use slime_diagnostics::FileId;
use slime_hir::{lower_module_for_target, relower_module, HirModule, ModuleId, PointerWidth};
use slime_syntax::{parse, reparse_module_range};

fn sorted_symbols(hir: &HirModule) -> Vec<(String, u32)> {
    let mut out: Vec<_> = hir.symbols.iter().map(|(k, v)| (k.clone(), v.0)).collect();
    out.sort();
    out
}

fn sorted_fns(hir: &HirModule) -> Vec<(u32, String)> {
    let mut out: Vec<_> = hir.fns.iter().map(|(id, f)| (id.0, format!("{f:?}"))).collect();
    out.sort_by_key(|(id, _)| *id);
    out
}

fn assert_hir_eq(actual: &HirModule, expected: &HirModule, label: &str) {
    assert_eq!(actual.has_shader_operations, expected.has_shader_operations, "{label}: shader");
    assert_eq!(format!("{:?}", actual.items), format!("{:?}", expected.items), "{label}: items");
    assert_eq!(format!("{:?}", actual.defs), format!("{:?}", expected.defs), "{label}: defs");
    assert_eq!(sorted_symbols(actual), sorted_symbols(expected), "{label}: symbols");
    assert_eq!(format!("{:?}", actual.locals), format!("{:?}", expected.locals), "{label}: locals");
    assert_eq!(sorted_fns(actual), sorted_fns(expected), "{label}: fns");
    assert_eq!(format!("{:?}", actual.tests), format!("{:?}", expected.tests), "{label}: tests");
    assert_eq!(
        actual.diagnostics.is_empty(),
        expected.diagnostics.is_empty(),
        "{label}: diagnostics"
    );
}

fn apply_and_check(prev: &str, next: &str, width: PointerWidth, label: &str) -> bool {
    let parsed_prev = parse(FileId(0), prev);
    assert!(parsed_prev.diagnostics.is_empty(), "{label}: prev parse");
    let hir_prev = lower_module_for_target(ModuleId(0), &parsed_prev.module, width);
    assert!(hir_prev.diagnostics.is_empty(), "{label}: prev hir");

    let mut module = parsed_prev.module;
    let edit = reparse_module_range(&mut module, prev, next).expect("reparse");
    let Ok((actual, _summary)) = relower_module(hir_prev, &module, edit, width) else {
        return false;
    };

    let parsed_cold = parse(FileId(0), next);
    let expected = lower_module_for_target(ModuleId(0), &parsed_cold.module, width);
    assert_hir_eq(&actual, &expected, label);
    true
}

#[test]
fn relower_matches_cold_across_body_sig_trivia_move_and_delete_edits() {
    let base = "\
fn price() -> i32 { 7 }
fn limit() -> i32 { 100 }
fn identity<T>(x: T) -> T { x }
pub fn quote(x: i32) -> i32 { identity(x) + price() }
fn entry() -> i32 { quote(3) }
fn draw() {}
fn retired() -> bool { false }
test \"orders\" { assert entry() > 0 }
test \"limits\" { assert limit() > 0 }
// note
fn leaf(units: i32) -> i32 {
    let cost = units * 2
    cost + 1
}
";
    assert!(apply_and_check(base, &base.replace("{ 7 }", "{ 9 }"), PointerWidth::W64, "same size body"));
    assert!(apply_and_check(base, &base.replace("{ 7 }", "{ let v = 7\n    v + 2 }"), PointerWidth::W64, "growing body with local"));
    assert!(apply_and_check(base, &base.replace("cost + 1", "cost + 42"), PointerWidth::W64, "leaf body"));
    assert!(apply_and_check(base, &base.replace("pub fn quote(x: i32) -> i32 { identity(x) + price() }", "pub fn quote(x: i32, fee: i32) -> i32 { identity(x) + price() + fee }"), PointerWidth::W64, "signature edit"));
    assert!(apply_and_check(base, &base.replace("fn identity<T>", "fn identity<T: Ord>"), PointerWidth::W64, "constraint edit"));
    assert!(apply_and_check(base, &base.replace("fn draw() {}", "fn draw() uses { Gpu } {}"), PointerWidth::W64, "effect edit"));
    assert!(apply_and_check(base, &base.replace("// note", "// 🍃 123456"), PointerWidth::W64, "unicode trivia"));
    assert!(apply_and_check(base, &base.replace("fn price() -> i32 { 7 }\nfn limit() -> i32 { 100 }", "fn limit() -> i32 { 100 }\nfn price() -> i32 { 7 }"), PointerWidth::W64, "move"));
    let deleted = base.replace("fn retired() -> bool { false }\n", "");
    assert!(apply_and_check(base, &deleted, PointerWidth::W64, "delete"));
    assert!(apply_and_check(&deleted, base, PointerWidth::W64, "restore"));
    assert!(apply_and_check(base, &base.replace("{ 7 }", "{ true }"), PointerWidth::W32, "w32 diagnostic"));
}

#[test]
fn trivia_edits_preserve_node_ranges_and_relocate_only_the_suffix() {
    let source = "fn first() -> i32 { 1 }\n\
                  pub fn next(x: i32) -> i32 { let y = first()\n x + y }\n\
                  test \"sum\" { assert next(1) == 2 }\n";
    let offsets = [0, source.find("pub fn").unwrap(), source.find("test").unwrap(), source.len()];
    for (index, offset) in offsets.into_iter().enumerate() {
        let mut longer = source.to_owned();
        longer.insert_str(offset, "// 生 🍃\n");
        for (before, after) in [(source, longer.as_str()), (longer.as_str(), source)] {
            let mut module = parse(FileId(9), before).module;
            let width = PointerWidth::W64;
            let old = lower_module_for_target(ModuleId(0), &module, width);
            let edit = reparse_module_range(&mut module, before, after).unwrap();
            assert_eq!(edit.old_items, index..index);
            let (updated, summary) = relower_module(old, &module, edit, width).unwrap();
            let cold = lower_module_for_target(ModuleId(0), &parse(FileId(9), after).module, width);
            assert_hir_eq(&updated, &cold, "trivia");
            assert!(summary.same_bindings);
            assert!(summary.changed_defs.is_empty());
            assert_eq!(summary.byte_delta, after.len() as i64 - before.len() as i64);
            assert_eq!(summary.suffix_first_item, index);
            let suffix = module.items.get(index).map_or(module.span.end, |i| i.span.start);
            assert_eq!(summary.suffix_new_start, suffix);
            assert_eq!(summary.unchanged_ranges.len(), 3);
            for (_, old, new) in summary.unchanged_ranges {
                assert_eq!(old, new);
            }
        }
    }
}

#[test]
fn relower_falls_back_on_referenced_delete_shadowing_insert_and_type_edit() {
    let referenced = "fn helper() -> i32 { 1 }\nfn sep() -> i32 { 2 }\nfn caller() -> i32 { helper() }\n";
    let removed = "fn sep() -> i32 { 2 }\nfn caller() -> i32 { helper() }\n";
    assert!(!apply_and_check(referenced, removed, PointerWidth::W64, "delete referenced fn"));

    let shadowing = "fn sep() -> bool { true }\nfn caller() -> i32 { 1 }\n";
    let inserted = "fn i32() -> i32 { 0 }\nfn sep() -> bool { true }\nfn caller() -> i32 { 1 }\n";
    assert!(!apply_and_check(shadowing, inserted, PointerWidth::W64, "shadowing fn name"));

    let with_struct = "struct S { x: i32 }\nfn sep() -> i32 { 0 }\nfn f(s: S) -> i32 { s.x }\n";
    let edited_struct = "struct S { x: i32, y: i32 }\nfn sep() -> i32 { 0 }\nfn f(s: S) -> i32 { s.x }\n";
    let parsed_prev = parse(FileId(0), with_struct);
    let hir_prev = lower_module_for_target(ModuleId(0), &parsed_prev.module, PointerWidth::W64);
    let mut module = parsed_prev.module;
    if let Some(edit) = reparse_module_range(&mut module, with_struct, edited_struct) {
        assert!(relower_module(hir_prev, &module, edit, PointerWidth::W64).is_err());
    }
    // Editing a trailing fn separated by a brace-terminated fn boundary succeeds incrementally.
    assert!(apply_and_check(with_struct, &with_struct.replace("s.x", "s.x + 1"), PointerWidth::W64, "fn after struct"));
}

#[test]
fn replay_fixture_edits_and_relocation_match_clean_lowering() {
    let base = r#"fn replay() -> bool { true }
test "one" uses { Clock } replay "a" { assert replay() }
test "two" uses { Clock } replay "b" { assert replay() }
"#;
    let edited = base.replace("replay \"a\"", "replay \"changed\"");
    assert!(apply_and_check(base, &edited, PointerWidth::W64, "fixture edit"));
    let without = edited.replace(" replay \"changed\"", "");
    assert!(apply_and_check(&edited, &without, PointerWidth::W64, "fixture removal"));
    assert!(apply_and_check(&without, base, PointerWidth::W64, "fixture addition"));
}

#[test]
fn type_annotations_relocate_after_a_growing_edit() {
    let base = r#"struct Sample { x: i32 }
fn offset() -> i32 { 2 }
fn transform() {
    let scale = |x: i32| -> i32 { x + 1 }
    let n: i32 = 3
    comptime for f in Sample.fields { let index = f.index }
}
"#;
    let shader = r#"@gpu(compute) @workgroup_size(64, 1, 1)
fn kernel() uses { Gpu } {
    @workgroup_var var tile: [f32; 64]
}
"#;
    let changed = base.replace("{ 2 }", "{ 12345 }");
    for width in [PointerWidth::W32, PointerWidth::W64] {
        assert!(apply_and_check(base, &changed, width, "shift annotated nodes"));
        assert!(apply_and_check(&changed, base, width, "restore annotated nodes"));
        // Workgroup declarations require complete shader revalidation.
        assert!(!apply_and_check(
            &format!("{base}{shader}"),
            &format!("{changed}{shader}"),
            width,
            "workgroup recheck",
        ));
    }
}

#[test]
#[cfg(target_pointer_width = "64")]
fn common_nodes_stay_compact() {
    // Upper bounds allow layout variation while catching an inline type
    // payload that would be paid for by every expression or statement.
    use slime_hir::{HirExpr, HirStmt};
    use slime_syntax::ast::{Expr, Stmt};
    use std::mem::size_of;

    assert!(size_of::<Expr>() <= 144);
    assert!(size_of::<HirExpr>() <= 128);
    assert!(size_of::<Stmt>() <= 320);
    assert!(size_of::<HirStmt>() <= 304);
}

#[test]
fn relower_preserves_alias_static_override_after_body_edit() {
    // The parser needs a function boundary (origin) after the impl block
    // to isolate the edited entry body for incremental lowering.
    let base = "\
struct Point { x: u32 }
impl Point { fn make(n: u32) -> Point { Point { x: n } } }
type P = Point
impl P { fn make(n: u32) -> P { Point.make(n + 1u32) } }
fn origin() -> Point { Point.make(0u32) }
fn entry() -> P { P.make(3u32) }
";
    assert!(apply_and_check(
        base,
        &base.replace("P.make(3u32)", "P.make(4u32)"),
        PointerWidth::W64,
        "alias static body edit",
    ));
}
