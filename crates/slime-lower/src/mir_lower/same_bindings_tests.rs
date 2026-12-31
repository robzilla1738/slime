use super::*;
use slime_check::{check_module_for_target, PointerWidth};
use slime_diagnostics::FileId;
use slime_hir::{lower_module, ModuleId};
use slime_syntax::parse;

#[test]
fn editing_a_private_factory_or_its_callback_rebuilds_clock_variants() {
    let source = r#"
fn full(x: i32) -> f32 uses { Clock } { Clock.delta_secs() * 1.0f32 }
fn half(x: i32) -> f32 uses { Clock } { Clock.delta_secs() * 0.5f32 }
fn pick() -> fn(i32) -> f32 uses { Clock } { full }
pub fn main() -> f32 {
    let f = pick()
    with { Clock.Fixed(0.5f32) } { f(1i32) }
}
"#;
    let lower = |text: &str| {
        let parsed = slime_syntax::parse_with_edition(FileId(0), text, slime_syntax::Edition::V05);
        assert!(!parsed.diagnostics.has_errors());
        let hir = lower_module(ModuleId(0), &parsed.module);
        let check = check_module_for_target(&hir, PointerWidth::W64);
        assert!(!check.diagnostics.has_errors(), "{:?}", check.diagnostics);
        (hir, check)
    };
    let (hir, check) = lower(source);
    let (previous, _) = lower_to_mir_reusing_owned("clock", &hir, &check, BuildProfile::Dev, None)
        .expect("lower private factory");
    let index = build_mir_fn_index(&hir, &check.shader_only, true).expect("function index");
    for (name, edit) in [("pick", source.replace("{ full }", "{ half }")), ("full", source.replace("1.0f32", "2.0f32"))] {
        let original = hir.fns.values().find(|f| f.name == name).expect("function");
        let (edited, checked) = lower(&edit);
        let same = MirSameBindings {
            previous: previous.clone(),
            definitions: &BTreeSet::new(),
            edit_old_range: original.span.start..original.span.end,
            byte_delta: 0,
            unique_names: true,
        };
        let outcome = lower_to_mir_in_place_same_bindings(
            "clock", &edited, &checked, same, &index, &[original.def_id],
        );
        assert!(matches!(outcome, InPlaceMirOutcome::Fallback(_)), "{name}");
    }
}

#[test]
fn editing_alias_constructors_reuses_the_existing_nominal_maps() {
    let src = "@copy struct Point { x: u32 }\ntype P = Point\nfn read() -> u32 { P { x: 3u32 }.x }\n";
    let edited = src.replace("3u32", "4u32");
    let (h0, c0) = crate::compile_source(src).expect("initial alias source");
    let (previous, _) = lower_to_mir_reusing_owned("m", &h0, &c0, BuildProfile::Dev, None).expect("initial MIR");
    let index = build_mir_fn_index(&h0, &c0.shader_only, true).expect("function index");
    let read = h0.fns.values().find(|f| f.name == "read").expect("read function");
    let same = MirSameBindings {
        previous,
        definitions: &BTreeSet::new(),
        edit_old_range: read.span.start..read.span.end,
        byte_delta: 0,
        unique_names: true,
    };
    let (hir, check) = crate::compile_source(&edited).expect("edited alias source");
    let InPlaceMirOutcome::Updated(actual, _) =
        lower_to_mir_in_place_same_bindings("m", &hir, &check, same, &index, &[read.def_id])
    else {
        panic!("unchanged nominal aliases should permit incremental lowering");
    };
    let (clean, _) = lower_to_mir_reusing_owned("m", &hir, &check, BuildProfile::Dev, None).expect("clean MIR");
    assert_eq!(actual.functions, clean.functions);
    assert_eq!(actual.structs, clean.structs);
}

#[test]
fn in_place_fallback_does_not_shift_earlier_suffix_functions() {
    let src = "fn first() -> i32 { 1 }\nfn mid() -> i32 { 2 }\nfn last() -> i32 { 3 }\n";
    let edited = "fn first() -> i32 { 100 }\nfn mid() -> i32 { 2 }\nfn last() -> i32 { 3 }\n";
    let p0 = parse(FileId(0), src);
    let h0 = lower_module(ModuleId(0), &p0.module);
    let c0 = check_module_for_target(&h0, PointerWidth::W64);
    let (mut m0, _) = lower_to_mir_reusing_owned("m", &h0, &c0, BuildProfile::Dev, None)
        .expect("initial lower");
    let fn_idx =
        build_mir_fn_index(&h0, &c0.shader_only, has_unique_fn_keys(&h0)).expect("fn index");
    // Corrupt a location inside the second suffix function (`last`).
    let last_idx = m0
        .functions
        .iter()
        .position(|f| f.name == "last")
        .expect("last");
    let mid_idx = m0
        .functions
        .iter()
        .position(|f| f.name == "mid")
        .expect("mid");
    let first_old_span = h0
        .fns
        .values()
        .find(|f| f.name == "first")
        .expect("first")
        .span;
    let first_id = h0
        .fns
        .values()
        .find(|f| f.name == "first")
        .expect("first")
        .def_id;
    let mid_before = m0.functions[mid_idx].span;
    m0.functions[last_idx].add_local("bad", Type::I32, false, MirSpan::new(0, 0, 1));

    let p1 = parse(FileId(0), edited);
    let h1 = lower_module(ModuleId(0), &p1.module);
    let c1 = check_module_for_target(&h1, PointerWidth::W64);
    let same = MirSameBindings {
        previous: m0,
        definitions: &BTreeSet::new(),
        edit_old_range: first_old_span.start..first_old_span.end,
        byte_delta: 2,
        unique_names: true,
    };
    let InPlaceMirOutcome::Fallback(returned) =
        lower_to_mir_in_place_same_bindings("m", &h1, &c1, same, &fn_idx, &[first_id])
    else {
        panic!("expected fallback when later suffix function fails relocation preflight");
    };
    assert_eq!(returned.functions[mid_idx].span, mid_before);
}
