#![allow(clippy::unwrap_used, missing_docs)]

use slime_diagnostics::FileId;
use slime_hir::{
    lower_module_for_target, relower_module, DefHash, HirExpr, HirExprKind, HirModule,
    HirPattern, HirPatternKind, ModuleId, PointerWidth, Resolution,
};
use slime_syntax::{parse, reparse_module_range};

fn lower(src: &str) -> HirModule {
    let parsed = parse(FileId(0), src);
    assert!(
        parsed.diagnostics.is_empty(),
        "unexpected parse diagnostics for:\n{src}\n{:?}",
        parsed.diagnostics
    );
    lower_module_for_target(ModuleId(0), &parsed.module, PointerWidth::W64)
}

fn struct_hash(src: &str, name: &str) -> DefHash {
    let hir = lower(src);
    assert!(
        hir.diagnostics.is_empty(),
        "unexpected HIR diagnostics for:\n{src}\n{:?}",
        hir.diagnostics
    );
    let id = hir.symbols.get(name).copied().expect("struct symbol");
    hir.defs[id.0 as usize].hash
}

fn fn_tail<'a>(hir: &'a HirModule, name: &str) -> &'a HirExpr {
    let id = hir.symbols.get(name).copied().expect("fn symbol");
    hir.fns[&id].body.as_ref().unwrap().tail.as_deref().expect("fn tail expr")
}

fn first_let_pat<'a>(hir: &'a HirModule, name: &str) -> &'a HirPattern {
    let id = hir.symbols.get(name).copied().expect("fn symbol");
    match &hir.fns[&id].body.as_ref().unwrap().stmts[0].kind {
        slime_hir::HirStmtKind::Let { pattern, .. } => pattern,
        other => panic!("expected let stmt, got {other:?}"),
    }
}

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

fn sorted_structs(hir: &HirModule) -> Vec<(u32, String)> {
    let mut out: Vec<_> = hir.structs.iter().map(|(id, s)| (id.0, format!("{s:?}"))).collect();
    out.sort_by_key(|(id, _)| *id);
    out
}

fn assert_hir_eq(actual: &HirModule, expected: &HirModule, label: &str) {
    assert_eq!(format!("{:?}", actual.items), format!("{:?}", expected.items), "{label}: items");
    assert_eq!(format!("{:?}", actual.defs), format!("{:?}", expected.defs), "{label}: defs");
    assert_eq!(sorted_symbols(actual), sorted_symbols(expected), "{label}: symbols");
    assert_eq!(format!("{:?}", actual.locals), format!("{:?}", expected.locals), "{label}: locals");
    assert_eq!(sorted_fns(actual), sorted_fns(expected), "{label}: fns");
    assert_eq!(sorted_structs(actual), sorted_structs(expected), "{label}: structs");
    assert_eq!(
        actual.diagnostics.is_empty(),
        expected.diagnostics.is_empty(),
        "{label}: diagnostics"
    );
}

#[test]
fn forward_ref_nested_generic_alias_and_shadowing() {
    let src = "\
fn make_outer(a: i64, b: bool) -> Outer<i64, bool> {
    Outer(Inner(a, b), a, b)
}
fn make_via_alias(x: i64, y: bool) -> Inner {
    AliasInner(x, y)
}
fn shadowed(x: i64) -> i64 {
    let Inner = |v: i64| v + 10
    Inner(x)
}
fn unit_not_tuple() -> i64 {
    Unit()
}
fn empty_is_tuple() -> Empty {
    Empty()
}
fn unpack_nested(o: Outer<i64, bool>) -> i64 {
    let Outer(Inner(a, _), b, _) = o
    a + b
}
fn unpack_alias(v: Inner) -> i64 {
    let AliasInner(a, _) = v
    a
}
fn unpack_empty(e: Empty) -> i64 {
    let Empty() = e
    1
}
struct Inner(pub i64, bool)
struct Outer<A, B>(Inner, A, B)
struct Empty()
struct Unit
type AliasInner = Inner
impl Inner {
    fn new(a: i64, b: bool) -> Self { Self(a, b) }
}
";
    let hir = lower(src);
    assert!(
        hir.diagnostics.is_empty(),
        "unexpected HIR diagnostics: {:?}",
        hir.diagnostics
    );

    let outer_id = hir.symbols["Outer"];
    let inner_id = hir.symbols["Inner"];
    let empty_id = hir.symbols["Empty"];

    // Struct fields are stringified positional indices with preserved visibility.
    let inner_fields = &hir.structs[&inner_id].fields;
    assert_eq!(inner_fields.len(), 2);
    assert_eq!(inner_fields[0].name, "0");
    assert!(inner_fields[0].vis.is_pub());
    assert_eq!(inner_fields[1].name, "1");
    assert!(!inner_fields[1].vis.is_pub());

    // Forward-referenced nested generic constructor lowers to nested StructLit.
    match &fn_tail(&hir, "make_outer").kind {
        HirExprKind::StructLit { res: Resolution::Def(id), fields, rest: None, .. } => {
            assert_eq!(*id, outer_id);
            assert_eq!(fields.len(), 3);
            assert_eq!(fields[0].0, "0");
            assert!(matches!(
                &fields[0].1.kind,
                HirExprKind::StructLit { res: Resolution::Def(inner), .. } if *inner == inner_id
            ));
            assert_eq!(fields[1].0, "1");
            assert_eq!(fields[2].0, "2");
        }
        other => panic!("expected nested StructLit, got {other:?}"),
    }

    // Type alias constructor resolves to nominal tuple struct.
    assert!(matches!(
        &fn_tail(&hir, "make_via_alias").kind,
        HirExprKind::StructLit { res: Resolution::Def(id), fields, .. }
            if *id == inner_id && fields.len() == 2
    ));

    // Local binding shadowing tuple struct keeps Call semantics.
    assert!(matches!(
        &fn_tail(&hir, "shadowed").kind,
        HirExprKind::Call { .. }
    ));

    // Unit struct call stays Call; zero-field tuple struct becomes StructLit.
    assert!(matches!(
        &fn_tail(&hir, "unit_not_tuple").kind,
        HirExprKind::Call { .. }
    ));
    assert!(matches!(
        &fn_tail(&hir, "empty_is_tuple").kind,
        HirExprKind::StructLit { res: Resolution::Def(id), fields, .. }
            if *id == empty_id && fields.is_empty()
    ));

    // Nested pattern lowers to nested HirPatternKind::Struct with positional keys.
    match &first_let_pat(&hir, "unpack_nested").kind {
        HirPatternKind::Struct { res: Resolution::Def(id), fields, has_rest: false, .. } => {
            assert_eq!(*id, outer_id);
            assert_eq!(fields.len(), 3);
            assert_eq!(fields[0].name, "0");
            assert!(matches!(
                &fields[0].pattern.as_ref().unwrap().kind,
                HirPatternKind::Struct { res: Resolution::Def(inner), fields: sub, has_rest: false, .. }
                    if *inner == inner_id && sub.len() == 2
            ));
        }
        other => panic!("expected nested Struct pattern, got {other:?}"),
    }

    // Alias and empty patterns resolve to nominal tuple struct.
    assert!(matches!(
        &first_let_pat(&hir, "unpack_alias").kind,
        HirPatternKind::Struct { res: Resolution::Def(id), fields, has_rest: false, .. }
            if *id == inner_id && fields.len() == 2
    ));
    assert!(matches!(
        &first_let_pat(&hir, "unpack_empty").kind,
        HirPatternKind::Struct { res: Resolution::Def(id), fields, has_rest: false, .. }
            if *id == empty_id && fields.is_empty()
    ));

    // Self(...) inside impl resolves to nominal tuple struct StructLit.
    let new_id = *hir
        .inherent_methods
        .get(&(inner_id, "new".to_string()))
        .expect("Inner.new");
    let new_tail = hir.fns[&new_id].body.as_ref().unwrap().tail.as_deref().unwrap();
    assert!(matches!(
        &new_tail.kind,
        HirExprKind::StructLit { res: Resolution::Def(id), fields, .. }
            if *id == inner_id && fields.len() == 2
    ));
}

#[test]
fn labeled_tuple_constructor_behavior() {
    let src = "\
struct Pair(i64, i64)
fn via_label() -> Pair {
    Pair(a: 1, b: 2)
}
";
    let hir = lower(src);
    assert!(
        hir.diagnostics.is_empty(),
        "unexpected HIR diagnostics: {:?}",
        hir.diagnostics
    );
    // Labeled calls stay Call in HIR so the checker rejects them instead of dropping labels.
    assert!(matches!(
        &fn_tail(&hir, "via_label").kind,
        HirExprKind::Call { args, .. } if args.len() == 2
    ));
}

#[test]
fn incomplete_pattern_reports_e0320_and_extra_fields_preserve_index() {
    let too_few = "\
struct Pair(i64, i64)
fn bad(p: Pair) -> i64 {
    let Pair(a) = p
    a
}
";
    let hir = lower(too_few);
    assert!(
        hir.diagnostics.as_slice().iter().any(|d| d.code.is_some_and(|c| c.as_str() == "E0320")),
        "expected E0320 for incomplete tuple struct pattern, got: {:?}",
        hir.diagnostics
    );

    let too_many = "\
struct Pair(i64, i64)
fn bad(p: Pair) -> i64 {
    let Pair(a, b, c) = p
    a + b + c
}
";
    let hir_extra = lower(too_many);
    match &first_let_pat(&hir_extra, "bad").kind {
        HirPatternKind::Struct { fields, .. } => {
            assert_eq!(fields.len(), 3);
            assert_eq!(fields[2].name, "2");
        }
        other => panic!("expected Struct pattern with extra field 2 for checker rejection, got {other:?}"),
    }
}

#[test]
fn def_hash_distinguishes_tuple_struct_shape_vis_attrs_and_generic_args() {
    let unit = struct_hash("struct S", "S");
    let empty = struct_hash("struct S()", "S");
    let named = struct_hash("struct S { a: i32 }", "S");
    let one_i32 = struct_hash("struct S(i32)", "S");
    let one_i64 = struct_hash("struct S(i64)", "S");
    let one_pub = struct_hash("struct S(pub i32)", "S");
    let two_i32 = struct_hash("struct S(i32, i32)", "S");
    let attr_a = struct_hash("struct S(@location(0) i32)", "S");
    let attr_b = struct_hash("struct S(@location(1) i32)", "S");
    let gen_i32 = struct_hash("struct S(Box<i32>)", "S");
    let gen_i64 = struct_hash("struct S(Box<i64>)", "S");
    let cgen_4 = struct_hash("struct S(Buf<4>)", "S");
    let cgen_8 = struct_hash("struct S(Buf<8>)", "S");

    assert_ne!(unit, empty, "unit vs zero-field tuple");
    assert_ne!(empty, one_i32, "zero-field vs one-field tuple");
    assert_ne!(one_i32, named, "tuple vs named struct");
    assert_ne!(one_i32, one_i64, "field type change");
    assert_ne!(one_i32, one_pub, "field visibility change");
    assert_ne!(one_i32, two_i32, "arity change");
    assert_ne!(one_i32, attr_a, "adding field attr");
    assert_ne!(attr_a, attr_b, "changing field attr");
    assert_ne!(gen_i32, gen_i64, "generic type arg change");
    assert_ne!(cgen_4, cgen_8, "const generic arg change");
}

#[test]
fn relower_body_edit_preserves_tuple_and_unit_distinction() {
    let prev = "\
struct Unit
struct Empty()
struct Pair(i64, i64)
fn make(a: i64, b: i64) -> Pair {
    Pair(a, b)
}
fn use_empty() -> i64 {
    let Empty() = Empty()
    1
}
fn sum(p: Pair) -> i64 {
    let Pair(x, y) = p
    x + y
}
";
    let next = prev.replace(
        "let Empty() = Empty()\n    1",
        "let Empty() = Empty()\n    let Pair(a, _) = Pair(2, 3)\n    a",
    );
    let parsed_prev = parse(FileId(0), prev);
    assert!(parsed_prev.diagnostics.is_empty());
    let hir_prev = lower_module_for_target(ModuleId(0), &parsed_prev.module, PointerWidth::W64);
    assert!(hir_prev.diagnostics.is_empty());

    let mut module = parsed_prev.module;
    let edit = reparse_module_range(&mut module, prev, &next).expect("reparse");
    let (actual, _) = relower_module(hir_prev, &module, edit, PointerWidth::W64)
        .expect("relower should succeed for body edit after tuple struct declarations");

    let parsed_cold = parse(FileId(0), &next);
    let expected = lower_module_for_target(ModuleId(0), &parsed_cold.module, PointerWidth::W64);
    assert_hir_eq(&actual, &expected, "tuple + empty + unit body edit");
}

#[test]
fn relower_falls_back_when_tuple_struct_follows_edited_fn() {
    let prev = "\
fn make(a: i64) -> Wrap {
    Wrap(a)
}
struct Wrap(i64)
";
    let next = prev.replace("Wrap(a)", "Wrap(a + 1)");
    let parsed_prev = parse(FileId(0), prev);
    let hir_prev = lower_module_for_target(ModuleId(0), &parsed_prev.module, PointerWidth::W64);
    let mut module = parsed_prev.module;
    let edit = reparse_module_range(&mut module, prev, &next).expect("reparse");
    let res = relower_module(hir_prev, &module, edit, PointerWidth::W64);
    assert!(res.is_err(), "expected RelowerFallback when struct follows edited fn");
}

#[test]
fn const_validation_tuple_structs_valid_and_negative() {
    let valid = "\
struct Empty()
struct Pair(i64, i64)
const E: Empty = Empty()
const P: Pair = Pair(10, 20)
";
    assert!(
        lower(valid).diagnostics.is_empty(),
        "valid tuple struct consts failed: {:?}",
        lower(valid).diagnostics
    );

    let non_const_arg = "\
fn rt() -> i64 { 1 }
struct Pair(i64, i64)
const P: Pair = Pair(rt(), 2)
";
    assert!(
        !lower(non_const_arg).diagnostics.is_empty(),
        "non-const arg in tuple struct const must fail"
    );

    let unit_call = "\
struct Unit
const U: Unit = Unit()
";
    assert!(
        !lower(unit_call).diagnostics.is_empty(),
        "unit struct call in const must fail"
    );
}

#[test]
fn relower_body_edit_preserves_tuple_struct_in_pattern_and_const_fallback() {
    let prev = "\
struct Wrap(i64)
const BASE: Wrap = Wrap(1)
fn read() -> i64 {
    BASE.0
}
";
    let next = prev.replace("BASE.0", "Wrap(2).0");
    let parsed_prev = parse(FileId(0), prev);
    assert!(parsed_prev.diagnostics.is_empty());
    let hir_prev = lower_module_for_target(ModuleId(0), &parsed_prev.module, PointerWidth::W64);
    assert!(hir_prev.diagnostics.is_empty());

    let mut module = parsed_prev.module;
    let edit = reparse_module_range(&mut module, prev, &next).expect("reparse");
    // Modules with const declarations populate constant_scopes and must fall back safely.
    let res = relower_module(hir_prev, &module, edit, PointerWidth::W64);
    assert!(res.is_err(), "expected safe RelowerFallback when module has const declarations");
}
