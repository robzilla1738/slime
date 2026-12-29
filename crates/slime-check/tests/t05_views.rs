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
fn removing_a_borrowed_row_transfers_its_loans() {
    for op in ["pop()", "next()", "remove(0usize)", "swap_remove(0usize)"] {
        let case = format!(r#"
fn check() {{
    let mut text = String.from("green")
    let mut fields: Vec<str> = Vec.new()
    fields.push(text.as_str())
    let Some(word) = fields.{op} else {{ return }}
    text.push_str(" blue")
    println(word)
}}"#);
        assert_err(&case, "E0404", op);
        assert_ok(&case.replace("text.push_str", "fields.push"));
        assert_ok(&case.replace("    println(word)", ""));
    }
}

#[test]
fn next_preserves_the_backing_string_loan() {
    assert_err(r#"
fn stale() {
    let mut text = String.from("red green")
    let mut fields = text.as_str().split(" ")
    let Some(red) = fields.next() else { return }
    let Some(green) = fields.next() else { return }
    text.push_str(" blue")
    println(red)
    println(green)
}"#, "E0409", "removing a descriptor cannot detach its source loan");
    assert_err(r#"
fn readonly() {
    let fields = "red green".split(" ")
    let _ = fields.next()
}"#, "E0405", "next changes the collection");
}

#[test]
fn copied_str_loop_bindings_keep_array_element_owners() {
    assert_ok(r#"
fn choose() -> str {
    let labels = ["red", "green"]
    let mut best = ""
    for label in labels {
        if label.len() > best.len() { best = label }
    }
    best
}"#);
    assert_err(r#"
fn dangling() -> str {
    let s = String.from("local")
    let labels = ["static", s.as_str()]
    let mut best = ""
    for label in labels { best = label }
    best
}"#, "E0409", "loop cannot extend the lifetime of the string backing an array element");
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

#[test]
fn field_loans_follow_every_possible_source_until_last_use() {
    use slime_check::{check_module_for_target, PointerWidth};

    let name = "stock.product.name";
    let other = "stock.other";
    for (borrow, sources) in [
        ("stock.product.name.as_str()", vec![name]),
        ("stock.product.name.as_str().trim()", vec![name]),
        ("read(stock.product.name)", vec![name]),
        ("if flag { stock.product.name.as_str() } else { stock.other.as_str() }", vec![name, other]),
        ("choose(stock.product.name, stock.other, flag)", vec![name, other]),
    ] {
        for (target, write) in [
            (name, r#"stock.product.name = String.from("hot")"#),
            (other, r#"stock.other = String.from("cold")"#),
            ("stock.product", r#"stock.product = Product { name: String.from("iced"), qty: 3 }"#),
            ("stock.product.qty", "stock.product.qty += 1"),
            ("stock", "stock = replacement"),
        ] {
            let overlaps = sources.iter().any(|field| field.starts_with(target));
            for early in [true, false] {
                let observe = "let same = loan == \"tea\"";
                let (first, second) = if early { (write, observe) } else { (observe, write) };
                let src = format!(r#"// café 🍵
struct Product {{ name: String, qty: i32 }}
struct Stock {{ product: Product, other: String }}
fn read(s: String) -> str from s {{ s.as_str() }}
fn choose(a: String, b: String, flag: bool) -> str from a, b {{
    if flag {{ a.as_str() }} else {{ b.as_str() }}
}}
fn inspect(mut stock: Stock, take replacement: Stock, flag: bool) -> bool {{
    let loan = {borrow}
    {first}
    {second}
    same
}}"#);
                let hir = lower(&src);
                for width in [PointerWidth::W32, PointerWidth::W64] {
                    let checked = check_module_for_target(&hir, width);
                    let diags = checked.diagnostics.as_slice();
                    if !early || !overlaps {
                        assert!(!checked.diagnostics.has_errors(), "{src}: {diags:?}");
                        continue;
                    }
                    let write_at = src.find(write).expect("mutation");
                    let use_at = src.rfind("loan").expect("use");
                    for (code, at, len) in [("E0404", write_at, target.len()), ("E0409", use_at, 4)] {
                        let d = diags.iter().find(|d| d.code.is_some_and(|c| c.as_str() == code))
                            .unwrap_or_else(|| panic!("missing {code}: {src}: {diags:?}"));
                        let span = d.primary_span().expect("primary");
                        assert_eq!(span.start as usize..span.end as usize, at..at + len, "{src}");
                        let origin = d.labels[1].span;
                        if code == "E0404" {
                            let start = src.find(borrow).expect("borrow");
                            assert!((start..start + borrow.len()).contains(&(origin.start as usize)), "{src}: {d:?}");
                            assert!(origin.end as usize <= start + borrow.len());
                        } else {
                            assert_eq!(origin.start as usize, write_at);
                        }
                    }
                }
            }
        }
    }
}

#[test]
fn nested_uses_keep_field_loans_live() {
    for observe in [
        r#"assert label == "tea""#,
        "for i in 0usize..label.len() { let _ = i }",
        "let cell = cells[label.len()].value",
        "let present: Option<bool> = .Some(label.len() > 0usize)",
        r#"assert { let copy = label; copy == "tea" }"#,
    ] {
        let src = format!(
            r#"struct Cell {{ value: i32 }}
fn inspect(mut name: String, cells: Vec<Cell>) {{
    let label = name.as_str()
    name = String.from("coffee")
    {observe}
}}"#
        );
        let repaired = src.replace("    name = String.from(\"coffee\")\n", "")
            .replace(observe, &format!("{observe}\n    name = String.from(\"coffee\")"));
        assert_ok(&repaired);
        assert_err(&src, "E0404", observe);
        assert_err(&src, "E0409", observe);
    }
}

#[test]
fn string_conflict_fixes_preserve_the_write_and_view_type() {
    use slime_diagnostics::{synthesize_suggestions, FixContext};

    for attribute in ["", "@no_alloc"] {
        for write in ["replace(mut item.name)", "item.name.clear()", "item.name = replacement"] {
            let src = format!(
                r#"struct Item {{ name: String }}
fn replace(mut text: String) {{ text.clear() }}
{attribute}
fn inspect(mut item: Item, take replacement: String) -> bool {{
    // café 🍵
    let name = item.name.as_str()
    {write}
    name == "tea"
}}"#
            );
            let mut errors = check_errors(&src);
            let mut map = SourceMap::new();
            map.add_file("views.slime", &src);
            synthesize_suggestions(&mut errors, &map, &FixContext::default());
            let conflicts: Vec<_> = errors.iter().filter(|d| d.code.is_some_and(|c| c.as_str() == "E0404")).collect();
            assert_eq!(conflicts.len(), 1, "{src}: {errors:?}");
            assert!(conflicts[0].suggestions.is_empty());
            let invalid = errors.iter().find(|d| d.code.is_some_and(|c| c.as_str() == "E0409")).expect("invalidation");
            if !attribute.is_empty() {
                assert!(invalid.suggestions.is_empty(), "{invalid:?}");
                continue;
            }
            let [fix] = invalid.suggestions.as_slice() else { panic!("expected one repair: {invalid:?}") };
            assert!(!fix.applicability.is_safe());
            let mut repaired = src;
            repaired.replace_range(fix.span.start as usize..fix.span.end as usize, &fix.replacement);
            assert!(repaired.contains(write));
            assert_ok(&repaired);
        }
    }
}

#[test]
fn reassigned_strings_follow_the_reaching_definitions() {
    use slime_check::{check_module_for_target, PointerWidth};

    for (body, protected) in [
        ("v = b.as_str()", "b"),
        ("if flag { v = b.as_str() }", "ab"),
        ("if flag { v = b.as_str() } else { v = c.as_str() }", "bc"),
        ("if flag { v = b.as_str() } else { b.clear() }", "ab"),
        ("if flag { v = b.as_str() } else { return true }", "b"),
        ("if flag { return true } else { v = b.as_str() }", "b"),
        ("match flag { true => { v = b.as_str() }, false => { v = c.as_str() } }", "bc"),
        ("if flag { v = b.as_str() }\nv = c.as_str()", "c"),
        ("if flag { a.clear()\nv = b.as_str() }", "ab"),
        ("if flag { v = b.as_str() }\nv = \"fixed\"", ""),
        ("v = b.as_str()\nlet saved = v\nv = c.as_str()\nv = saved", "b"),
        ("if flag { v = b.as_str() }\nif other { v = c.as_str() }", "abc"),
        ("for i in 0usize..2usize { if flag { v = b.as_str()\nbreak } }", "ab"),
    ] {
        for owner in ['a', 'b', 'c'] {
            let src = format!(r#"// prêt 🍵
fn inspect(mut a: String, mut b: String, mut c: String, flag: bool, other: bool) -> bool {{
    let mut v = a.as_str()
    {body}
    {owner}.clear()
    v == "tea"
}}"#);
            let hir = lower(&src);
            for width in [PointerWidth::W32, PointerWidth::W64] {
                let result = check_module_for_target(&hir, width);
                let diagnostics = result.diagnostics.as_slice();
                if !protected.contains(owner) {
                    assert!(!result.diagnostics.has_errors(), "{src}: {diagnostics:?}");
                    continue;
                }
                for (code, anchor) in [("E0404", format!("{owner}.clear()")), ("E0409", "v == ".into())] {
                    let diagnostic = diagnostics.iter().find(|d| d.code.is_some_and(|c| c.as_str() == code))
                        .unwrap_or_else(|| panic!("missing {code}: {src}: {diagnostics:?}"));
                    let span = diagnostic.primary_span().expect("primary");
                    let start = src.rfind(&anchor).expect("source");
                    assert_eq!(span.start as usize..span.end as usize, start..start+1, "{src}");
                }
            }
        }
    }
}

#[test]
fn reassignment_cannot_extend_a_lifetime_or_hide_a_stale_read() {
    for body in [
        "if flag { let local = String.from(\"tea\")\nv = local.as_str() }",
        "v = { let local = String.from(\"tea\")\nlocal.as_str() }",
        "let saved = v\nv = b.as_str()\na.clear()\nlet _ = saved.len()",
        "a.clear()\nv = v.trim()",
        "v = b.as_str()\na.clear()\nv = a.as_str()\na.clear()",
        "for i in 0usize..2usize { if flag { a.clear()\nbreak } }",
    ] {
        let src = format!("fn f(mut a: String, b: String, flag: bool) -> bool {{\nlet mut v = a.as_str()\n{body}\nv == \"tea\"\n}}");
        assert_err(&src, "E0409", body);
    }
    for owner in ["b", "local"] {
        let src = format!(r#"fn f(a: String, b: String, flag: bool) -> str from a {{
    let local = String.from("coffee")
    let mut v = a.as_str()
    if flag {{ v = {owner}.as_str() }}
    v
}}"#);
        assert_err(&src, "E0409", owner);
    }
    assert_ok(r#"fn f(a: String, b: String, flag: bool) -> bool {
    let mut v = a.as_str()
    if flag {
        let local = String.from("tea")
        v = local.as_str()
        assert v == "tea"
    }
    v = b.as_str()
    v == "coffee"
}"#);
}

#[test]
fn shared_slice_reassignment_tracks_reaching_buffers() {
    use slime_check::{check_module_for_target, PointerWidth};

    for (ty, slice, write) in [
        ("[i32; 3]", "[0..2]", "[0] = 9"),
        ("Vec<i32>", ".as_slice()", ".clear()"),
    ] {
        for (body, protected) in [
            ("v = b@", "b"),
            ("if flag { v = b@ }", "ab"),
            ("if flag { v = b@ } else { v = c@ }", "bc"),
            (
                "match flag { true => { v = b@ }, false => { v = c@ } }",
                "bc",
            ),
            ("if flag { v = b@ } else { return 3 }", "b"),
            ("if flag { v = b@ }\nv = c@", "c"),
            ("let saved = v\nv = b@\nv = saved", "a"),
            ("v = b@\nv = v[0..1]", "b"),
            (
                "for i in 0usize..2usize { if flag { v = b@\nbreak } }",
                "ab",
            ),
        ] {
            let body = body.replace('@', slice);
            for owner in ['a', 'b', 'c'] {
                let src = format!(
                    "fn read(mut a: {ty}, mut b: {ty}, mut c: {ty}, flag: bool) -> i32 {{
                    let mut v = a{slice}
                    {body}
                    {owner}{write}
                    v[0]
                }}"
                );
                let hir = lower(&src);
                for width in [PointerWidth::W32, PointerWidth::W64] {
                    let result = check_module_for_target(&hir, width);
                    let diagnostics = result.diagnostics.as_slice();
                    if protected.contains(owner) {
                        let stale = diagnostics
                            .iter()
                            .find(|d| d.code.is_some_and(|c| c.as_str() == "E0409"))
                            .unwrap_or_else(|| {
                                panic!("missing stale read: {src}: {diagnostics:?}")
                            });
                        assert_eq!(
                            stale.primary_span().expect("expired view location").start as usize,
                            src.rfind("v[0]").expect("final read")
                        );
                    } else {
                        assert!(!result.diagnostics.has_errors(), "{src}: {diagnostics:?}");
                    }
                }
            }
        }
    }
}

#[test]
fn replacing_a_shared_slice_does_not_grant_write_access() {
    for body in ["v[0] = 1", "v.fill(1)", "v.swap(0, 1)"] {
        assert_err(
            &format!(
                "fn f(a: Vec<i32>, b: Vec<i32>) {{
            let mut v = a.as_slice()
            v = b.as_slice()
            {body}
        }}"
            ),
            "E0405",
            body,
        );
    }
    assert_err(
        "fn f(a: Vec<i32>, b: Vec<i32>) { let v = a.as_slice()\nv = b.as_slice() }",
        "E0405",
        "immutable",
    );
    for body in [
        "let saved = v\nv = b.as_slice()\na.clear()\nsaved[0]",
        "a.clear()\nv = v[0..1]\nv[0]",
        "if flag { let inner = [1, 2]\nv = inner[0..1] }\nv[0]",
    ] {
        assert_err(
            &format!(
                "fn f(mut a: Vec<i32>, b: Vec<i32>, flag: bool) -> i32 {{
            let mut v = a.as_slice()
            {body}
        }}"
            ),
            "E0409",
            body,
        );
    }
}

#[test]
fn full_slice_borrows_obey_exclusivity_and_arity() {
    for (body, code) in [
        ("let v = a.as_slice()\nlet w = v.as_mut_slice()", "E0405"),
        (
            "let mut v = a.as_slice()\nlet w = v.as_mut_slice()",
            "E0405",
        ),
        ("let b = [1, 2]\nlet w = b.as_mut_slice()", "E0405"),
        ("let w = a.as_mut_slice(1)", "E0304"),
        ("let w = a.as_slice(1)", "E0304"),
        (
            "let mut w = a.as_mut_slice()\nlet x = a[0]\nw[0] = x",
            "E0404",
        ),
        (
            "let mut w = a.as_mut_slice()\nlet s = a.as_slice()\nw[0] = s[0]",
            "E0404",
        ),
        (
            "let mut w = a.as_mut_slice()\nlet s = w.as_slice()\nw[0] = 2\nlet x = s[0]",
            "E0404",
        ),
        (
            "let mut w = a.as_mut_slice()\nlet mut s = w.as_mut_slice()\nw[0] = 2\ns[0] = 3",
            "E0404",
        ),
    ] {
        assert_err(&format!("fn f(mut a: [i32; 2]) {{ {body} }}"), code, body);
    }
    assert_ok(
        "fn f(mut a: [i32; 2]) -> i32 {
        let mut w = a.as_mut_slice()
        w[0] = 42
        a[0]
    }",
    );
}

#[test]
fn reassigned_slice_storage_cannot_escape() {
    assert_ok(
        "fn choose(a: [i32], b: [i32]) -> [i32] from b {
        let mut v = a[0..1]
        v = b[0..1]
        v
    }",
    );
    for body in [
        "v = [7, 8]",
        "if flag { v = [7, 8] }",
        "v = if flag { [7, 8] } else { a }",
        "let b = [7, 8]\nv = b.as_slice()",
        "let b = [7, 8]\nv = b",
    ] {
        assert_err(
            &format!(
                "fn f(a: [i32], flag: bool) -> [i32] from a {{
            let mut v = a[0..1]
            {body}
            v
        }}"
            ),
            "E0409",
            body,
        );
    }
    assert_err(
        "fn f(mut a: Vec<i32>) -> i32 {
        let mut v: [i32] = [7, 8]
        v = a.as_slice()
        a.clear()
        v[0]
    }",
        "E0409",
        "first owner was a temporary",
    );
}

#[test]
fn task_captures_follow_reaching_owners_until_the_matching_join() {
    use slime_check::{check_module_for_target_with_edition, Edition, PointerWidth};

    for (setup, protected) in [
        ("", "a"),
        ("v = b.as_slice()", "b"),
        ("if flag { v = b.as_slice() }", "ab"),
        (
            "if flag { v = b.as_slice() } else { v = c.as_slice() }",
            "bc",
        ),
        ("let saved = v\nv = b.as_slice()\nv = saved", "a"),
        ("v = b[0..1]\nv = v[0..1]", "b"),
    ] {
        for owner in ['a', 'b', 'c'] {
            for binding in ["", "let _ = ", "let unit = "] {
                let src = format!("// café 🍵\r\nfn work(mut a: [i32; 2], mut b: [i32; 2], mut c: [i32; 2], flag: bool) {{
                    let mut v = a.as_slice()
                    {setup}
                    tasks {{
                        {binding}spawn {{ let x = v[0] + v[1] }}
                        {owner}[0] = 8
                    }}
                    a[0] = 1
                    b[0] = 2
                    c[0] = 3
                }}");
                let hir = lower(&src);
                for width in [PointerWidth::W32, PointerWidth::W64] {
                    let result = check_module_for_target_with_edition(&hir, width, Edition::V05);
                    let diags = result.diagnostics.as_slice();
                    if !protected.contains(owner) {
                        assert!(!result.diagnostics.has_errors(), "{src}: {diags:?}");
                        continue;
                    }
                    let conflicts: Vec<_> = diags
                        .iter()
                        .filter(|d| d.code.is_some_and(|c| c.as_str() == "E0421"))
                        .collect();
                    assert_eq!(conflicts.len(), 1, "{src}: {diags:?}");
                    let diag = conflicts[0];
                    let write = src.find(&format!("{owner}[0] = 8")).expect("write");
                    assert_eq!(
                        diag.primary_span().expect("write span").start as usize,
                        write
                    );
                    let read = src.find("v[0] +").expect("capture");
                    assert!(diag
                        .labels
                        .iter()
                        .any(|label| label.span.start as usize == read));
                }
            }
        }
    }
}

#[test]
fn task_failure_preserves_shared_loans_until_join() {
    let program = |body: &str| format!(
        "struct Pair {{ live: String, other: String }}
        enum Message {{ Text(String) }}
        fn consume(take value: String) {{}}
        @on_cancel
        fn f(fail: bool) {{
            let mut p = Pair {{ live: String.from(\"a\"), other: String.from(\"b\") }}
            let label = p.live.as_str()
            tasks {{
                spawn {{ if fail {{ return 1i32 }} }}
                {body}
            }}
        }}"
    );
    for body in [
        "spawn { consume(take p.live) }",
        "spawn { let lost = p.live }",
        "spawn { let lost: Message = .Text(p.live) }",
        "spawn { let lost = (p.live, 1i32) }",
        "spawn { let lost = [p.live] }",
        "spawn { let lost = if fail { p.live } else { String.from(\"\") } }",
        "spawn { let n = label.len() }\nconsume(take p.live)",
        "spawn { let n = label.len() }\nlet lost = Some(p.live)",
        "spawn { let n = label.len() }\np.other = p.live",
    ] {
        let src = program(body);
        let errors = check_errors(&src);
        let conflict = errors.iter().find(|d| d.code.is_some_and(|c| c.as_str() == "E0421"))
            .unwrap_or_else(|| panic!("missing task conflict for {body}: {errors:?}"));
        let span = conflict.primary_span().expect("move span");
        assert_eq!(&src[span.start as usize..span.end as usize], "p.live");
        let capture = src.find("label.len()").unwrap_or(span.start as usize);
        assert!(conflict.labels.iter().any(|l| {
            l.span.start as usize == capture && l.span != span
        }), "{conflict:?}");
    }
    assert_ok(&program("spawn { let n = label.len() }\nconsume(take p.other)"));
    assert_ok(&program("spawn { let n = p.live.len() }"));
    assert_ok(&program("spawn { let text = p.live.as_str()\nlet n = text.len() }"));
    assert_ok("fn consume(take value: String) {}
        fn f(fail: bool) {
            let owner = String.from(\"ok\")
            let label = owner.as_str()
            tasks {
                spawn { let n = label.len() }
                spawn { if fail { return 1i32 } }
            }
            consume(take owner)
        }");
}

#[test]
fn task_conflicts_include_mutating_methods_aliases_and_outer_scopes() {
    for body in [
        "spawn { data.fill(2) }",
        "spawn { data.swap(0, 1) }",
        "spawn { let mut child = data.as_mut_slice()\nchild[0] = 1 }",
        "spawn { let n = v[0] }\nif flag { data.fill(3) }",
        "spawn { let n = v[0] }\ntasks { spawn { let k = 1 } }\ndata[0] = 8",
        "spawn { let n = v[0] }\nv = other.as_slice()",
        "let alias = v\nspawn { let n = alias[0] }\ndata[0] = 1",
        "spawn { let n = v[0] }\nreset(mut data)",
    ] {
        let src = format!(
            "fn reset(mut a: [i32; 2]) {{ a[0] = 0 }}
        fn f(flag: bool) {{
            let mut data = [1i32, 2i32]
            let other = [3i32, 4i32]
            let mut v = data.as_slice()
            tasks {{ {body} }}
        }}"
        );
        assert_err(&src, "E0421", body);
    }
    assert_err(
        "fn f(mut data: [i32; 2]) {
        let mut writer = data.as_mut_slice()
        let view = writer.as_slice()
        tasks { spawn { let n = view[1] }\nwriter[0] = 42 }
    }",
        "E0421",
        "write through exclusive alias",
    );
    assert_err(
        "fn f(mut data: [i32; 2]) {
        let view = data.as_slice()
        tasks { spawn { let n = view[1] }\nlet mut writer = data.as_mut_slice() }
    }",
        "E0421",
        "new exclusive access",
    );
    assert_err(
        "fn f(mut s: String) {
        let label = Some(s.as_str())
        tasks { spawn { let present = label.is_some() }\ns.clear() }
    }",
        "E0421",
        "option of a borrowed string",
    );
    assert_err(
        "fn f(mut s: String) {
        let label = s.as_str()
        tasks { spawn { let n = label.len() }\ns.clear() }
    }",
        "E0421",
        "string owner",
    );
    assert_ok(
        "fn f(mut a: [i32; 2]) {
        tasks {
            a.fill(1)
            let view = a.as_slice()
            tasks { spawn { let n = view[0] } }
            a.fill(2)
            spawn { let mut own = [1, 2]\nown.fill(4) }
        }
    }",
    );
}

#[test]
fn transferring_a_nested_view_is_distinct_from_a_scoped_read() {
    for ty in [
        "Option<str>",
        "Result<i32, [i32]>",
        "(i32, str)",
        "[str; 3]",
        "Envelope",
        "Choice",
        "Record",
        "Wrap<str>",
        "Option<Wrap<[i32]>>",
        "Chan<Option<str>>",
        "Lock<Option<str>>",
    ] {
        let src = format!(
            "struct Envelope {{ body: str }}
            enum Choice {{ Empty, Body(str) }}
            enum Record {{ Empty, Body {{ data: [i32] }} }}
            struct Wrap<T> {{ value: T }}
            fn f() {{ let ch: Chan<{ty}> = Chan.bounded(1usize) }}"
        );
        assert_err(&src, "E0425", ty);
    }
    for src in [
        "fn f(ch: Chan<Option<str>>, s: str) { let _ = ch.send(Some(s)) }",
        "fn f(ch: Chan<Option<str>>) { let _ = ch.recv() }",
        "fn f(s: str) { let l = Lock.new(Some(s)) }",
        "fn f(l: Lock<Option<str>>) { let _ = l.with(|mut data| 0i64) }",
    ] {
        assert_err(src, "E0425", "nested payload");
    }
    assert_ok(
        "fn f(label: str, a: [i32]) {
        let ch: Chan<Option<i32>> = Chan.bounded(1usize)
        let arg = Some(label)
        tasks { spawn { let present = arg.is_some()\nlet _ = ch.send(Some(a[0])) } }
    }",
    );
}

#[test]
fn a_worker_cannot_borrow_its_parents_return_contract() {
    for result in ["label", "label.trim()", "Some(label)", "data[0..1]"] {
        let src = format!(
            "fn forward(label: str, data: [i32]) -> str from label {{
            tasks {{ spawn {{ return {result} }} }}
            label
        }}"
        );
        let errors = check_errors(&src);
        let escape = errors
            .iter()
            .find(|d| d.code.is_some_and(|c| c.as_str() == "E0409"))
            .unwrap_or_else(|| panic!("missing task escape: {src}: {errors:?}"));
        assert!(escape.message.contains("spawned task"), "{errors:?}");
        assert!(
            escape.suggestions.is_empty(),
            "copying a view cannot return data through a task status"
        );
    }
    assert_ok(
        "fn forward(label: str) -> str from label {
        tasks { spawn { if label == \"done\" { return } } }
        label
    }",
    );
}

#[test]
fn projected_reassignment_follows_live_fields_and_reaching_branches() {
    use slime_check::{check_module_for_target, PointerWidth};

    for (body, first, second) in [
        ("p.first = c.as_str()", "c", "b"),
        ("p.first = \"fixed\"", "", "b"),
        ("p.first = p.second", "b", "b"),
        ("p.first = p.second.trim()", "b", "b"),
        ("for i in 0usize..2usize { p.first = p.second\np.second = c.as_str() }", "abc", "bc"),
        ("p.first = c.as_str()\np.second = p.first", "c", "c"),
        ("p = Pair { first: c.as_str(), second: a.as_str() }", "c", "a"),
        ("if flag { p.first = c.as_str() }", "ac", "b"),
        ("if flag { p.first = c.as_str() } else { p.first = b.as_str() }", "bc", "b"),
        ("if flag { p.first = c.as_str() } else { return true }", "c", "b"),
        ("if flag { p.first = c.as_str() } else { p.second = a.as_str() }", "ac", "ab"),
        ("match flag { true => { p.first = c.as_str() }, false => { p.first = b.as_str() } }", "bc", "b"),
        ("for i in 0usize..2usize { if flag { p.first = c.as_str()\nbreak } }", "ac", "b"),
        ("if flag { for i in 0usize..2usize { p.first = c.as_str() } } else { p.first = b.as_str() }", "abc", "b"),
        ("for i in 0usize..2usize { let t = p.second\np.first = t\np.second = c.as_str() }", "abc", "bc"),
        ("let saved = p.first\np.first = c.as_str()\np.second = saved", "c", "a"),
    ] {
        for (read, protected) in [("p.first", first), ("p.second", second)] {
            for owner in ['a', 'b', 'c'] {
                let src = format!(r#"// café 🍵
view struct Pair {{ first: str, second: str }}
fn inspect(mut a: String, mut b: String, mut c: String, flag: bool) -> bool {{
    let mut p = Pair {{ first: a.as_str(), second: b.as_str() }}
    {body}
    {owner}.clear()
    {read} == "tea"
}}"#);
                let hir = lower(&src);
                for width in [PointerWidth::W32, PointerWidth::W64] {
                    let result = check_module_for_target(&hir, width);
                    let diagnostics = result.diagnostics.as_slice();
                    if !protected.contains(owner) {
                        assert!(!result.diagnostics.has_errors(), "{src}: {diagnostics:?}");
                        continue;
                    }
                    for (code, anchor) in [("E0404", format!("{owner}.clear()")), ("E0409", read.to_owned())] {
                        let diagnostic = diagnostics.iter().find(|d| d.code.is_some_and(|c| c.as_str() == code))
                            .unwrap_or_else(|| panic!("missing {code}: {src}: {diagnostics:?}"));
                        let span = diagnostic.primary_span().expect("primary");
                        assert_eq!(span.start as usize, src.rfind(&anchor).expect("anchor"), "{src}");
                    }
                }
            }
        }
    }
}

#[test]
fn projected_reassignment_retires_only_overwritten_slots() {
    let check = |body: &str, tail: &str| format!(r#"
view struct Pair {{ first: str, second: str }}
view struct Packet {{ labels: Pair, count: i32 }}
fn inspect(mut a: String, mut b: String, mut c: String, flag: bool) -> bool {{
    let mut p = Packet {{ labels: Pair {{ first: a.as_str(), second: b.as_str() }}, count: 2 }}
    {body}
    {tail} == "tea"
}}"#);
    for (body, tail) in [
        ("if flag { for i in 0usize..2usize { p.labels.first = c.as_str() } } else { c.clear() }", "p.labels.first"),
        ("a.clear()\np.labels.first = c.as_str()", "p.labels.first"),
        ("a.clear()\np.labels.first = c.as_str()", "p.labels.second"),
        ("a.clear()\nb.clear()\np.labels = Pair { first: c.as_str(), second: \"ok\" }", "p.labels.first"),
        ("p.labels.first = c.as_str()\nlet saved = p.labels.first\nb.clear()", "saved"),
        ("let saved = p.labels.first.trim()\np.labels.first = c.as_str()\nb.clear()", "saved"),
        ("let mut saved = p.labels.first\np.labels.first = \"ok\"\nsaved = p.labels.first\na.clear()", "saved"),
        ("p.labels.first = c.as_str()\nlet saved = p.labels.first\np.labels.first = a.as_str()", "saved"),
        ("p.labels.first = c.as_str()\nb.clear()\np.count = 3", "p.labels.first"),
    ] {
        assert_ok(&check(body, tail));
    }
    for (body, tail) in [
        ("b.clear()\np.labels.first = c.as_str()", "p.labels.second"),
        ("a.clear()\np.labels.first = p.labels.first.trim()", "p.labels.first"),
        ("p.labels.first = c.as_str()\nlet saved = p.labels.first\np.labels.first = a.as_str()\nc.clear()", "saved"),
        ("if flag { let temp = String.from(\"tea\")\np.labels.first = temp.as_str() }", "p.labels.first"),
        ("p.labels.first = c.as_str()\nc.clear()\nlet q = p", "q.labels.second"),
    ] {
        assert_err(&check(body, tail), "E0409", body);
    }
}

#[test]
fn projected_return_contract_uses_the_selected_field() {
    for (field, allowed) in [("first", true), ("second", false)] {
        let src = format!(r#"
view struct Pair {{ first: str, second: str }}
fn get(a: String, b: String) -> str from a {{
    let mut p = Pair {{ first: b.as_str(), second: b.as_str() }}
    p.first = a.as_str()
    p.{field}
}}"#);
        if allowed {
            assert_ok(&src);
        } else {
            assert_err(&src, "E0409", field);
        }
    }
}

#[test]
fn projected_slice_reassignment_preserves_shared_access_and_lifetimes() {
    let check = |body: &str| format!(r#"
view struct Packet {{ xs: [i32], ys: [i32] }}
fn inspect(mut a: [i32; 4], mut b: [i32; 4], mut c: [i32; 4], flag: bool) -> i32 {{
    let mut p = Packet {{ xs: a.as_slice(), ys: b.as_slice() }}
    {body}
    p.xs[1]
}}"#);
    for body in [
        "p.xs = c.as_slice()\na[1] = 3",
        "p.xs = c.as_slice()\nb[1] = 3",
        "p.xs = p.ys\na[1] = 3",
    ] {
        assert_ok(&check(body));
    }
    for body in [
        "p.xs = c.as_slice()\nc[1] = 3",
        "p.xs = p.ys\nb[1] = 3",
        "if flag { p.xs = c.as_slice() }\na[1] = 3",
        "if flag { p.xs = c.as_slice() }\nc[1] = 3",
        "if flag { let tmp = [1, 2, 3, 4]\np.xs = tmp.as_slice() }",
    ] {
        assert_err(&check(body), "E0409", body);
    }
    for write in ["p.xs[1] = 3", "overwrite(mut p.xs)", "overwrite(mut p.xs[0..2])"] {
        let src = format!("fn overwrite(mut x: [i32]) {{ x[0] = 3 }}\n{}", check(&format!("p.xs = c.as_slice()\n{write}")));
        assert_err(&src, "E0405", write);
    }
}

#[test]
fn matched_string_views_follow_the_backing_owner_after_the_arm() {
    let split = "fn split(s: str, sep: u8) -> Option<(str, str)> {
        if s.len() == 0usize { return None }
        Some((s[0usize..1usize], s[1usize..s.len()]))
    }";
    for selection in [
        "if let Some((head, tail)) = split(rest, 44u8) { entry = head }",
        "match split(rest, 44u8) { Some((head, tail)) => { entry = tail }, None => {} }",
    ] {
        let src = format!("{split}
fn inspect(mut text: String, mut other: String) -> bool {{
    let mut rest = text.as_str()
    while rest.len() != 0usize {{
        let mut entry = rest
        {selection}
        other.clear()
        if entry.len() > 0usize {{ return true }}
        rest = \"\"
    }}
    false
}}");
        assert_ok(&src);
        let rebound = format!(r#"{split}
fn inspect(mut text: String, mut other: String) -> bool {{
    let rest = text.as_str()
    let mut entry = ""
    {selection}
    other.clear()
    entry.len() > 0usize
}}"#);
        assert_ok(&rebound);
        assert_err(&rebound.replace("other.clear()", "text.clear()"), "E0409", selection);
    }
}

#[test]
fn matched_string_views_do_not_extend_local_or_owned_payload_lifetimes() {
    for body in [
        "let inner = String.from(\"tea\")\nif let Some((head, _)) = Some((inner.as_str(), src)) { entry = head }",
        "if let Some((_, owned)) = Some((src, String.from(\"tea\"))) { entry = owned.as_str() }",
    ] {
        let src = format!("fn inspect(src: str) -> bool {{
            let mut entry = src
            if src.len() > 0usize {{ {body} }}
            entry.len() == 3usize
        }}");
        assert_err(&src, "E0409", body);
    }
}

#[test]
fn indexed_field_writes_keep_possible_owners_and_disjoint_siblings() {
    for (write, read, protected) in [
        ("rows[i].first = c.as_str()", "rows[0].first", "ac"),
        ("rows[i].first = c.as_str()", "rows[1].first", "bc"),
        ("rows[i].first = c.as_str()", "rows[i].first", "abc"),
        ("rows[i].first = c.as_str()", "rows[0].second", "b"),
        ("rows[0].first = c.as_str()", "rows[0].first", "c"),
        ("rows[0].first = c.as_str()", "rows[1].first", "b"),
        ("rows[0].first = c.as_str()", "rows[i].first", "bc"),
        ("rows[0].first = rows[i].second.trim()", "rows[0].first", "ab"),
        ("if flag { rows[i].first = c.as_str() }", "rows[0].first", "ac"),
        ("let saved = rows[i].first\nrows[0].first = c.as_str()", "saved", "ab"),
        ("rows[i].first = c.as_str()\nrows[0].first = b.as_str()", "rows[0].first", "b"),
        ("for j in 0usize..2usize { rows[0].first = rows[i].second\nrows[1].second = c.as_str() }", "rows[0].first", "abc"),
    ] {
        for owner in ['a', 'b', 'c'] {
            let src = format!(r#"
view struct Pair {{ first: str, second: str }}
fn inspect(mut a: String, mut b: String, mut c: String, i: usize, flag: bool) -> bool {{
    let mut rows = [Pair {{ first: a.as_str(), second: b.as_str() }},
                    Pair {{ first: b.as_str(), second: a.as_str() }}]
    {write}
    {owner}.clear()
    {read} == "tea"
}}"#);
            if protected.contains(owner) {
                assert_err(&src, "E0404", write);
                assert_err(&src, "E0409", write);
            } else {
                assert_ok(&src);
            }
        }
    }
}

#[test]
fn indexed_return_contract_includes_dynamic_stores() {
    let source = |write: &str, read: &str| format!(r#"
fn inspect(a: String, i: usize) -> str from a {{
    let c = String.new()
    let mut rows = [a.as_str(), a.as_str()]
    {write}
    {read}
}}"#);
    assert_err(&source("rows[i] = c.as_str()", "rows[0]"), "E0409", "possible local escape");
    assert_err(&source("rows[0] = c.as_str()", "rows[i]"), "E0409", "unknown source");
    assert_ok(&source("rows[0] = c.as_str()", "rows[1]"));
}

#[test]
fn indexed_loans_start_at_the_store_and_cover_subscript_reads() {
    let source = |body: &str| format!(r#"
fn idx(text: str) -> usize {{ text.len() }}
fn inspect(mut a: String, mut b: String, i: usize) -> bool {{
    let mut rows = [a.as_str(), "tea"]
    {body}
    rows[1] == "tea"
}}"#);
    assert_ok(&source("b.clear()\nrows[i] = b.as_str()"));
    assert_ok(&source("a.clear()\nrows[i] = b.as_str()"));
    for access in ["rows[idx(rows[0])] = b.as_str()", "let s = rows[idx(rows[0])]"] {
        let src = source(&format!("a.clear()\n{access}"));
        assert_err(&src, "E0404", access);
        assert_err(&src, "E0409", access);
    }
}

#[test]
fn indexed_array_fields_and_branch_initializers_keep_weak_updates() {
    let source = |init: &str, body: &str| format!(r#"
view struct Packet {{ names: [str; 2], label: str }}
fn inspect(mut a: String, mut b: String, mut c: String, i: usize) -> bool {{
    let mut p = Packet {{ names: {init}, label: b.as_str() }}
    p.names[i] = c.as_str()
    {body}
    p.names[0] == "tea"
}}"#);
    for init in ["[a.as_str(), a.as_str()]", "if i == 0usize { [a.as_str(), a.as_str()] } else { [a.as_str(), a.as_str()] }"] {
        assert_ok(&source(init, "b.clear()"));
        for body in ["a.clear()", "c.clear()"] {
            assert_err(&source(init, body), "E0404", body);
            assert_err(&source(init, body), "E0409", body);
        }
    }
}


#[test]
fn stored_owners_and_conditional_moves_respect_live_views() {
    for transfer in [
        "let mut rows: Vec<String> = Vec.new()\nrows.push(text)",
        "let mut rows: Map<i32, String> = Map.new()\nrows.insert(0, text)",
        "let mut rows: Map<String, i32> = Map.new()\nrows.insert(text, 0)",
        "let mut rows: Set<String> = Set.new()\nrows.insert(text)",
        "let moved = if flag { text } else { String.new() }",
        "let moved = match flag { true => text, false => String.new() }",
    ] {
        let prefix = r#"fn check(flag: bool) {
            let text = String.from("hello")
            let bytes = text.as_bytes()"#;
        let use_view = "let n = bytes.len()";
        assert_err(&format!("{prefix}\n{transfer}\n{use_view}\n}}"), "E0404", transfer);
        assert_ok(&format!("{prefix}\n{use_view}\n{transfer}\n}}"));
    }
}
