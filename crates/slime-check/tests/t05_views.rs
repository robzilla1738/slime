//! Ticket T05 Phase A tests: lifetime-free returned views (`view T`, `mut T`, contextual `from`),
//! compact return-loan bitmasks, escape/mutability/aliasing diagnostics (>= 60 negative cases),
//! and NLL caller loan tracking.

use slime_check::{check_module, infer_fn_return_loans};
use slime_diagnostics::{Diagnostic, SourceMap};
use slime_hir::{lower_module, HirModule, ModuleId};
use slime_syntax::parse;

fn lower(src: &str) -> HirModule {
    let mut sources = SourceMap::new();
    let file = sources.add_file("views.slime", src);
    let parsed = parse(file, src);
    assert!(
        !parsed.diagnostics.has_errors(),
        "unexpected parse errors in:\n{src}\n{:?}",
        parsed.diagnostics
    );
    let hir = lower_module(ModuleId(0), &parsed.module);
    assert!(
        !hir.diagnostics.has_errors(),
        "unexpected HIR errors in:\n{src}\n{:?}",
        hir.diagnostics
    );
    hir
}

fn check_errors(src: &str) -> Vec<Diagnostic> {
    let hir = lower(src);
    check_module(&hir)
        .diagnostics
        .into_vec()
        .into_iter()
        .filter(|d| d.is_error())
        .collect()
}

fn assert_ok(src: &str) {
    let errs = check_errors(src);
    assert!(errs.is_empty(), "expected clean check for:\n{src}\ngot: {errs:?}");
}

fn assert_err(src: &str, expected_code: &str, label: &str) {
    let errs = check_errors(src);
    assert!(
        errs.iter()
            .any(|d| d.code.map(|c| c.as_str()) == Some(expected_code)),
        "case `{label}` expected {expected_code} for:\n{src}\ngot: {errs:?}"
    );
}

#[test]
fn return_loan_bitmasks_and_positive_view_workflows() {
    let src = r#"
struct Inner { score: i32 }
struct User { name: String, inner: Inner }

impl User {
    fn peek(self, flag: bool) -> Option<view User> {
        if flag { Some(self) } else { None }
    }
    fn peek_mut(mut self, flag: bool) -> Option<mut User> {
        if flag { Some(self) } else { None }
    }
    fn score(self) -> i32 { self.inner.score }
    fn bump(mut self) { self.inner.score += 1 }
}

fn trim(s: str) -> str { s }
fn pick_str(s: str, n: usize) -> str { s }
fn longer(a: str, b: str, take_first: bool) -> str from a, b {
    if take_first { a } else { b }
}
fn static_label() -> str { "ready" }
fn view_user(u: User, flag: bool) -> view User { u }
fn edit_user(mut u: User, flag: bool) -> mut User { u }
fn downgrade(mut u: User) -> view User { u }
fn pick_mut(mut a: User, mut b: User, first: bool) -> mut User from a, b {
    if first { a } else { b }
}
fn ok_view(u: User) -> Result<view User, i32> { Ok(u) }
fn pair_views(a: User, b: User) -> (view User, view User) from a, b { (a, b) }
fn mixed_pair(mut a: User, b: User) -> (mut User, view User) from a, b { (a, b) }
fn project_inner(u: User) -> view Inner { u.inner }
fn project_view_chain(u: view User) -> view Inner { u.inner }
fn forward_local_view(u: User) -> view User from u {
    let v = view_user(u, true)
    v
}

fn use_string_from_contextual() -> i32 {
    let from = 40
    let view = 2
    from + view
}

fn nll_allows_mutation_after_last_read() {
    let mut u = User { name: String.new(), inner: Inner { score: 0 } }
    let v = view_user(u, true)
    let _s = v.score()
    u.bump()
}

fn nll_allows_disjoint_field_mutation() {
    let mut u = User { name: String.new(), inner: Inner { score: 0 } }
    let v = project_inner(u)
    let mut other = User { name: String.new(), inner: Inner { score: 1 } }
    other.bump()
    let _ = v.score
    u.bump()
}

fn nll_allows_shared_read_alongside_shared_view() {
    let u = User { name: String.new(), inner: Inner { score: 3 } }
    let v = view_user(u, true)
    let _a = u.score()
    let _b = v.score()
}

fn nll_allows_mutation_in_none_arm() {
    let mut u = User { name: String.new(), inner: Inner { score: 0 } }
    let opt = u.peek(true)
    match opt {
        Some(v) => { let _ = v.score() },
        None => u.bump(),
    }
}

fn nll_allows_mut_view_field_write_and_method() {
    let mut u = User { name: String.new(), inner: Inner { score: 0 } }
    let v = edit_user(mut u, true)
    v.bump()
    u.bump()
}

fn nll_allows_view_option_unwrap_and_chained_projection() {
    let u = User { name: String.new(), inner: Inner { score: 5 } }
    let opt = u.peek(true)
    let Some(v) = opt else { return }
    let inner = project_view_chain(v)
    let _ = inner.score
}

fn nll_allows_tuple_split_after_last_use() {
    let mut a = User { name: String.new(), inner: Inner { score: 1 } }
    let b = User { name: String.new(), inner: Inner { score: 2 } }
    let (va, vb) = pair_views(a, b)
    let _ = va.score() + vb.score()
    a.bump()
}
"#;
    let hir = lower(src);
    let errs: Vec<_> = check_module(&hir)
        .diagnostics
        .into_vec()
        .into_iter()
        .filter(|d| d.is_error())
        .collect();
    assert!(errs.is_empty(), "unexpected errors: {errs:?}");

    let mask_of = |name: &str| {
        let f = hir
            .fns
            .values()
            .find(|f| f.name == name)
            .unwrap_or_else(|| panic!("missing fn `{name}`"));
        infer_fn_return_loans(&hir, f)
    };
    assert_eq!((mask_of("trim").shared_mask, mask_of("trim").mut_mask), (0b1, 0));
    assert_eq!((mask_of("pick_str").shared_mask, mask_of("pick_str").mut_mask), (0b1, 0));
    assert_eq!((mask_of("longer").shared_mask, mask_of("longer").mut_mask), (0b11, 0));
    assert!(mask_of("static_label").is_empty());
    assert_eq!((mask_of("peek").shared_mask, mask_of("peek").mut_mask), (0b1, 0));
    assert_eq!((mask_of("peek_mut").shared_mask, mask_of("peek_mut").mut_mask), (0, 0b1));
    assert_eq!((mask_of("edit_user").shared_mask, mask_of("edit_user").mut_mask), (0, 0b1));
    assert_eq!((mask_of("pick_mut").shared_mask, mask_of("pick_mut").mut_mask), (0, 0b11));
    assert_eq!((mask_of("mixed_pair").shared_mask, mask_of("mixed_pair").mut_mask), (0b10, 0b01));
    assert_eq!((mask_of("pair_views").shared_mask, mask_of("pair_views").mut_mask), (0b11, 0));
    assert_eq!((mask_of("ok_view").shared_mask, mask_of("ok_view").mut_mask), (0b1, 0));
}

#[test]
fn rejects_65_plus_dangling_ambiguous_escalation_and_aliasing_cases() {
    const PREAMBLE: &str = r#"
@copy
struct Point { x: i32, y: i32 }
struct Inner { score: i32 }
struct User { name: String, inner: Inner }
impl User {
    fn score(self) -> i32 { self.inner.score }
    fn bump(mut self) { self.inner.score += 1 }
    fn consume(take self) -> i32 { self.inner.score }
}
fn trim(s: str) -> str { s }
fn get_view(u: User) -> view User { u }
fn get_mut(mut u: User) -> mut User { u }
fn get_inner(u: User) -> view Inner { u.inner }
fn get_inner_mut(mut u: User) -> mut Inner { u.inner }
fn get_opt(u: User) -> Option<view User> { Some(u) }
fn use_view(v: view User) -> i32 { v.score() }
fn use_mut_view(v: mut User) { v.bump() }
fn use_both(v: view User, u: User) -> i32 { v.score() + u.score() }
fn use_both_mut(v: mut User, u: User) -> i32 { v.score() + u.score() }
"#;

    let cases: &[(&str, &str, &str)] = &[
        // --- 1. Dangling local returns (16 cases, E0409) ---
        ("local_str", "fn bad() -> str { let s = String.new()\ns }", "E0409"),
        ("local_str_via_trim", "fn bad() -> str { let s = String.new()\ntrim(s) }", "E0409"),
        ("local_slice", "fn bad() -> [i32] { let a = [1, 2, 3]\na[0..2] }", "E0409"),
        ("local_view", "fn bad() -> view User { let u = User { name: String.new(), inner: Inner { score: 0 } }\nu }", "E0409"),
        ("local_mut_view", "fn bad() -> mut User { let mut u = User { name: String.new(), inner: Inner { score: 0 } }\nu }", "E0409"),
        ("local_opt_view", "fn bad() -> Option<view User> { let u = User { name: String.new(), inner: Inner { score: 0 } }\nSome(u) }", "E0409"),
        ("local_res_view", "fn bad() -> Result<view User, i32> { let u = User { name: String.new(), inner: Inner { score: 0 } }\nOk(u) }", "E0409"),
        ("local_res_err_view", "fn bad() -> Result<i32, str> { let s = String.new()\nErr(s) }", "E0409"),
        ("local_tuple_view_0", "fn bad(u: User) -> (view User, view User) from u { let l = User { name: String.new(), inner: Inner { score: 0 } }\n(l, u) }", "E0409"),
        ("local_tuple_view_1", "fn bad(u: User) -> (view User, view User) from u { let l = User { name: String.new(), inner: Inner { score: 0 } }\n(u, l) }", "E0409"),
        ("local_block_view", "fn bad() -> view User { { let u = User { name: String.new(), inner: Inner { score: 0 } }\nu } }", "E0409"),
        ("local_if_view", "fn bad(u: User, c: bool) -> view User from u { if c { u } else { let l = User { name: String.new(), inner: Inner { score: 0 } }\nl } }", "E0409"),
        ("local_match_view", "fn bad(u: User, o: Option<i32>) -> view User from u { match o { Some(_) => u, None => { let l = User { name: String.new(), inner: Inner { score: 0 } }\nl } } }", "E0409"),
        ("local_explicit_return", "fn bad() -> view User { let u = User { name: String.new(), inner: Inner { score: 0 } }\nreturn u }", "E0409"),
        ("local_inner_view", "fn bad() -> view Inner { let u = User { name: String.new(), inner: Inner { score: 0 } }\nu.inner }", "E0409"),
        ("local_via_helper", "fn bad() -> view User { let u = User { name: String.new(), inner: Inner { score: 0 } }\nget_view(u) }", "E0409"),

        // --- 2. `take` parameter escapes (6 cases, E0409) ---
        ("take_self_view", "impl Inner { fn self_view(take self) -> view Inner { self } }", "E0409"),
        ("take_str_param", "fn bad(take s: String) -> str from s { s }", "E0409"),
        ("take_user_view", "fn bad(take u: User) -> view User from u { u }", "E0409"),
        ("take_user_opt", "fn bad(take u: User) -> Option<view User> from u { Some(u) }", "E0409"),
        ("take_user_implicit", "fn bad(take u: User) -> view User { u }", "E0409"),
        ("take_inner_field", "fn bad(take u: User) -> view Inner from u { u.inner }", "E0409"),

        // --- 3. Multi-source ambiguity (8 cases, E0409) ---
        ("ambig_two_str", "fn bad(a: str, b: str) -> str { a }", "E0409"),
        ("ambig_two_users", "fn bad(a: User, b: User) -> view User { a }", "E0409"),
        ("ambig_three_params", "fn bad(a: str, b: str, c: str) -> str { b }", "E0409"),
        ("ambig_opt_view", "fn bad(a: User, b: User) -> Option<view User> { Some(a) }", "E0409"),
        ("ambig_res_str", "fn bad(a: str, b: str) -> Result<str, i32> { Ok(a) }", "E0409"),
        ("ambig_tuple_views", "fn bad(a: User, b: User) -> (view User, view User) { (a, b) }", "E0409"),
        ("ambig_two_mut_users", "fn bad(mut a: User, mut b: User) -> mut User { a }", "E0409"),
        ("ambig_str_and_string", "fn bad(a: str, b: String) -> str { a }", "E0409"),

        // --- 4. Invalid / incomplete `from` clauses (11 cases, E0409) ---
        ("from_unknown", "fn bad(a: str) -> str from ghost { a }", "E0409"),
        ("from_duplicate", "fn bad(a: str) -> str from a, a { a }", "E0409"),
        ("from_copy_i32", "fn bad(a: i32) -> view i32 from a { a }", "E0409"),
        ("from_copy_bool", "fn bad(a: bool) -> view bool from a { a }", "E0409"),
        ("from_copy_struct", "fn bad(p: Point) -> view Point from p { p }", "E0409"),
        ("from_non_view_ret", "fn bad(a: str) -> i32 from a { 1 }", "E0409"),
        ("from_wrong_param", "fn bad(a: str, b: str) -> str from a { b }", "E0409"),
        ("from_wrong_if_branch", "fn bad(a: str, b: str, c: bool) -> str from a { if c { a } else { b } }", "E0409"),
        ("from_wrong_match_arm", "fn bad(a: str, b: str, o: Option<i32>) -> str from a { match o { Some(_) => a, None => b } }", "E0409"),
        ("from_wrong_helper_arg", "fn bad(a: str, b: str) -> str from a { trim(b) }", "E0409"),
        ("from_missing_tuple_src", "fn bad(a: User, b: User) -> (view User, view User) from a { (a, b) }", "E0409"),

        // --- 5. Mutability escalation (13 cases, E0405) ---
        ("escalate_read_param", "fn bad(u: User) -> mut User { u }", "E0405"),
        ("escalate_view_param", "fn bad(v: view User) -> mut User { v }", "E0405"),
        ("escalate_view_opt", "fn bad(v: view User) -> Option<mut User> { Some(v) }", "E0405"),
        ("escalate_view_res", "fn bad(v: view User) -> Result<mut User, i32> { Ok(v) }", "E0405"),
        ("escalate_read_self", "impl Inner { fn bad(self) -> mut Inner { self } }", "E0405"),
        ("escalate_mixed_only_mut", "fn bad(mut a: User, b: User) -> mut User from a, b { a }", "E0405"),
        ("escalate_all_read_from", "fn bad(a: User, b: User) -> (mut User, view User) from a, b { (a, b) }", "E0405"),
        ("escalate_tuple_second", "fn bad(mut a: User, b: User) -> (mut User, mut User) from a, b { (a, b) }", "E0405"),
        ("escalate_mut_method_on_view", "fn bad(v: view User) { v.bump() }", "E0405"),
        ("escalate_take_method_on_view", "fn bad(v: view User) -> i32 { v.consume() }", "E0405"),
        ("escalate_take_method_on_mut_view", "fn bad(v: mut User) -> i32 { v.consume() }", "E0405"),
        ("escalate_write_field_on_view", "fn bad(v: view Inner) { v.score = 9 }", "E0405"),
        ("escalate_pass_view_as_mut", "fn take_mut(mut u: User) {}\nfn bad(v: view User) { take_mut(mut v) }", "E0405"),

        // --- 6. Aliasing & NLL caller loan conflicts (15 cases, E0404) ---
        ("nll_mutate_while_view_live", "fn bad() { let mut u = User { name: String.new(), inner: Inner { score: 0 } }\nlet v = get_view(u)\nu.bump()\nlet _ = v.score() }", "E0404"),
        ("nll_mutate_while_opt_view_live", "fn bad() { let mut u = User { name: String.new(), inner: Inner { score: 0 } }\nlet o = get_opt(u)\nu.bump()\nlet _ = o }", "E0404"),
        ("nll_read_while_mut_view_live", "fn bad() { let mut u = User { name: String.new(), inner: Inner { score: 0 } }\nlet v = get_mut(mut u)\nlet _x = u.score()\nv.bump() }", "E0404"),
        ("nll_mutate_while_mut_view_live", "fn bad() { let mut u = User { name: String.new(), inner: Inner { score: 0 } }\nlet v = get_mut(mut u)\nu.bump()\nv.bump() }", "E0404"),
        ("nll_read_field_while_mut_inner_live", "fn bad() { let mut u = User { name: String.new(), inner: Inner { score: 0 } }\nlet v = get_inner_mut(mut u)\nlet _x = u.inner.score\nv.score = 1 }", "E0404"),
        ("nll_mut_field_while_shared_inner_live", "fn bad() { let mut u = User { name: String.new(), inner: Inner { score: 0 } }\nlet v = get_inner(u)\nu.inner.score = 2\nlet _ = v.score }", "E0404"),
        ("nll_match_some_arm_mutates", "fn bad() { let mut u = User { name: String.new(), inner: Inner { score: 0 } }\nlet o = get_opt(u)\nmatch o { Some(v) => { u.bump()\nlet _ = v.score() }, None => {} } }", "E0404"),
        ("nll_chained_view_loan", "fn chain(v: view User) -> view Inner { v.inner }\nfn bad() { let mut u = User { name: String.new(), inner: Inner { score: 0 } }\nlet v = get_view(u)\nlet c = chain(v)\nu.bump()\nlet _ = c.score }", "E0404"),
        ("nll_tuple_elem_loan", "fn pair(a: User, b: User) -> (view User, view User) from a, b { (a, b) }\nfn bad() { let mut a = User { name: String.new(), inner: Inner { score: 0 } }\nlet b = User { name: String.new(), inner: Inner { score: 1 } }\nlet (va, _vb) = pair(a, b)\na.bump()\nlet _ = va.score() }", "E0404"),
        ("nll_loop_conflict", "fn bad() { let mut u = User { name: String.new(), inner: Inner { score: 0 } }\nlet v = get_view(u)\nlet mut i = 0\nwhile i < 2 { u.bump()\nlet _ = v.score()\ni += 1 } }", "E0404"),
        ("nll_pass_mut_arg_while_view_live", "fn touch(mut u: User) {}\nfn bad() { let mut u = User { name: String.new(), inner: Inner { score: 0 } }\nlet v = get_view(u)\ntouch(mut u)\nlet _ = v.score() }", "E0404"),
        ("nll_str_view_owner_mut", "fn bad() { let mut s = String.new()\nlet v = trim(s)\ns = String.new()\nlet _ = v }", "E0404"),
        ("nll_sibling_call_alias_shared", "fn bad() { let mut u = User { name: String.new(), inner: Inner { score: 0 } }\nlet _ = use_both(get_mut(mut u), u) }", "E0404"),
        ("return_alias_tuple_same_mut", "fn bad(mut u: User) -> (mut User, mut User) from u { (u, u) }", "E0404"),
        ("return_alias_tuple_parent_child_mut", "fn bad(mut u: User) -> (mut User, mut Inner) from u { (u, u.inner) }", "E0404"),
        ("return_alias_tuple_local_mut_view", "fn bad(mut u: User) -> (mut User, mut User) from u { let v = get_mut(mut u)\n(u, v) }", "E0404"),
        ("return_alias_tuple_two_mut_calls", "fn bad(mut u: User) -> (mut User, mut User) from u { (get_mut(mut u), get_mut(mut u)) }", "E0404"),
        ("nll_subview_conflict_on_parent_view", "fn chain_mut(v: mut User) -> mut Inner { v.inner }\nfn bad() { let mut u = User { name: String.new(), inner: Inner { score: 0 } }\nlet v = get_mut(mut u)\nlet c = chain_mut(v)\nv.bump()\nlet _ = c.score }", "E0404"),
        ("nll_method_receiver_mut_vs_arg_view", "impl User { fn take_view(mut self, other: view User) -> i32 { self.inner.score + other.score() } }\nfn bad() { let mut u = User { name: String.new(), inner: Inner { score: 0 } }\nlet _ = u.take_view(get_view(u)) }", "E0404"),
        ("nll_method_receiver_mut_view_vs_arg_owner", "impl User { fn compare(self, other: User) -> i32 { self.inner.score + other.score() } }\nfn bad() { let mut u = User { name: String.new(), inner: Inner { score: 0 } }\nlet _ = get_mut(mut u).compare(u) }", "E0404"),
        ("nll_call_vs_call_mut_and_shared", "fn both_views(a: mut User, b: view User) -> i32 { a.score() + b.score() }\nfn bad() { let mut u = User { name: String.new(), inner: Inner { score: 0 } }\nlet _ = both_views(get_mut(mut u), get_view(u)) }", "E0404"),
        ("nll_call_vs_call_two_mut", "fn two_mut(a: mut User, b: mut User) -> i32 { a.score() + b.score() }\nfn bad() { let mut u = User { name: String.new(), inner: Inner { score: 0 } }\nlet _ = two_mut(get_mut(mut u), get_mut(mut u)) }", "E0404"),
        ("nll_reassign_view_tracks_new_owner", "fn bad() { let mut a = User { name: String.new(), inner: Inner { score: 0 } }\nlet mut b = User { name: String.new(), inner: Inner { score: 1 } }\nlet mut v = get_view(a)\nv = get_view(b)\nb.bump()\nlet _ = v.score() }", "E0404"),
        ("nll_nested_assign_target_index", "struct BoxArr { arr: [Inner; 2] }\nfn idx_from_v(v: view User) -> usize { 0usize }\nfn bad() { let mut u = User { name: String.new(), inner: Inner { score: 0 } }\nlet mut box_arr = BoxArr { arr: [Inner { score: 0 }, Inner { score: 1 }] }\nlet v = get_view(u)\nu.bump()\nbox_arr.arr[idx_from_v(v)].score = 5 }", "E0404"),
        ("nll_deep_loop_fixed_point", "fn bad() { let mut u = User { name: String.new(), inner: Inner { score: 0 } }\nlet v0 = get_view(u)\nlet mut v1 = get_view(u)\nlet mut v2 = get_view(u)\nlet mut v3 = get_view(u)\nlet mut v4 = get_view(u)\nlet mut i = 0\nwhile i < 5 { u.bump()\nv4 = v3\nv3 = v2\nv2 = v1\nv1 = v0\ni += 1 }\nlet _ = v4.score() }", "E0404"),
    ];

    assert!(cases.len() >= 60, "expected >= 60 negative cases, got {}", cases.len());
    for (label, body, expected_code) in cases {
        let src = format!("{PREAMBLE}\n{body}\n");
        assert_err(&src, expected_code, label);
    }

    // Also confirm mutating `mut` view itself via helper preserves clean check.
    assert_ok(&format!(
        "{PREAMBLE}\nfn ok() {{ let mut u = User {{ name: String.new(), inner: Inner {{ score: 0 }} }}\nlet v = get_mut(mut u)\nuse_mut_view(v)\nlet _ = use_view(u) }}\n"
    ));
}

#[test]
fn unknown_enum_variant_access_emits_e0305_with_suggestion() {
    let field_src = "\
enum Color { Red, Alpha, Blue }
fn bad() -> Color { Color.Alhpa }
";
    let errs = check_errors(field_src);
    let e = errs
        .iter()
        .find(|d| d.code.as_ref().map(|c| c.0) == Some("E0305"))
        .unwrap_or_else(|| panic!("expected E0305, got {errs:?}"));
    assert!(
        e.helps.iter().any(|h| h.contains("Color.Alpha")),
        "expected suggestion for Color.Alpha, got {:?}",
        e.helps
    );

    let call_src = "\
enum Shape { Circle(f32), Square(f32) }
fn bad() -> Shape { Shape.Cirlce(1.0) }
";
    let errs2 = check_errors(call_src);
    let e2 = errs2
        .iter()
        .find(|d| d.code.as_ref().map(|c| c.0) == Some("E0305"))
        .unwrap_or_else(|| panic!("expected E0305 on tuple variant typo, got {errs2:?}"));
    assert!(
        e2.helps.iter().any(|h| h.contains("Shape.Circle")),
        "expected suggestion for Shape.Circle, got {:?}",
        e2.helps
    );
}
