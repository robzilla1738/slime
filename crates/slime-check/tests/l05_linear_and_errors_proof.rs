//! L05 proof-first tests: residual linearity after `if let` / `while let` / guarded
//! `match` / `let ... else`, `defer` / `errdefer` on early exits, partial init with `?`,
//! and canonical coherent one-hop `From` resolution.

use slime_check::check_module;
use slime_diagnostics::{Diagnostic, FileId, Severity};
use slime_hir::{lower_module, ModuleId};
use slime_syntax::parse;

fn check_src(src: &str) -> Vec<Diagnostic> {
    let parsed = parse(FileId(0), src);
    assert!(
        !parsed.diagnostics.has_errors(),
        "unexpected parse errors:\n{:?}\nsource:\n{src}",
        parsed.diagnostics.as_slice()
    );
    let hir = lower_module(ModuleId(0), &parsed.module);
    let mut diags = hir.diagnostics.as_slice().to_vec();
    if diags.iter().any(|d| d.severity == Severity::Error) {
        return diags;
    }
    diags.extend(check_module(&hir).diagnostics.into_vec());
    diags
}

fn assert_ok(name: &str, src: &str) {
    let errs: Vec<_> = check_src(src)
        .into_iter()
        .filter(|d| d.severity == Severity::Error)
        .collect();
    assert!(
        errs.is_empty(),
        "case `{name}` expected OK, got:\n{errs:#?}\nsource:\n{src}"
    );
}

fn assert_err_code(name: &str, src: &str, expected: &str) {
    let diags = check_src(src);
    let codes: Vec<_> = diags
        .iter()
        .filter(|d| d.severity == Severity::Error)
        .filter_map(|d| d.code.map(|c| c.as_str()))
        .collect();
    assert!(
        codes.contains(&expected),
        "case `{name}` expected `{expected}`, got {codes:?}\ndiags:\n{diags:#?}\nsource:\n{src}"
    );
}

const PRELUDE: &str = r#"
@linear
pub struct Tx {
    pub id: i64,
}

impl Tx {
    pub fn begin(id: i64) -> Tx { Tx { id } }
    pub fn peek_id(self) -> i64 { self.id }
    pub fn commit(take self) -> Result<i64, i32> { let Tx { id } = self; Ok(id) }
    pub fn commit_or_zero(take self) -> i64 {
        match self.commit() { Ok(v) => v, Err(_) => 0 }
    }
    pub fn rollback(take self) -> i64 { let Tx { id } = self; id }
}

fn make_tx(id: i64) -> Tx { Tx.begin(id) }
fn fallible(ok: bool) -> Result<i64, i32> { if ok { Ok(1) } else { Err(2) } }
fn fallible_tx(ok: bool) -> Result<Tx, i32> { if ok { Ok(Tx.begin(1)) } else { Err(2) } }
fn both_linear(ok: bool) -> Result<Tx, Tx> { if ok { Ok(Tx.begin(1)) } else { Err(Tx.begin(2)) } }
fn next_tx(ok: bool) -> Option<Tx> { if ok { Some(Tx.begin(1)) } else { None } }

struct Pair { a: Tx, b: Tx }
struct Holder { res: Result<Tx, i32>, flag: bool }
enum E3 { A(Tx), B(i32), C(bool) }
enum E2Lin { A(Tx), B(Tx), C(i32) }
enum Outer { Wrap(Result<Tx, i32>), Empty }
enum OuterLin { Wrap(Result<Tx, Tx>), Empty }
"#;

#[test]
fn l05_residual_variants_if_let_while_let_and_match() {
    let pass_cases = [
        (
            "sqlite_explicit_match_control",
            "fn f(mut stmt: DbStmt) -> i64 uses { Db } { match stmt.query(100u64) { Ok(rows) => { let _ = rows.free(); 1 }, Err(_) => 0 } }",
        ),
        (
            "sqlite_if_let_ok_frees_rows",
            "fn f(mut stmt: DbStmt) -> i64 uses { Db } { if let Ok(rows) = stmt.query(100u64) { let _ = rows.free(); 1 } else { 0 } }",
        ),
        (
            "sqlite_if_let_no_else_frees_rows",
            "fn f(mut stmt: DbStmt) uses { Db } { if let Ok(rows) = stmt.query(100u64) { let _ = rows.free(); } }",
        ),
        (
            "sqlite_match_wildcard_after_unguarded_ok",
            "fn f(mut stmt: DbStmt) -> i64 uses { Db } { match stmt.query(100u64) { Ok(rows) => { let _ = rows.free(); 1 }, _ => 0 } }",
        ),
        (
            "while_let_some_tx_consumed",
            "fn f(flag: bool) { while let Some(tx) = next_tx(flag) { let _ = tx.commit_or_zero(); } }",
        ),
        (
            "match_enum_remaining_non_linear",
            "fn f(take e: E3) -> i64 { match e { E3.A(tx) => tx.commit_or_zero(), _ => 0 } }",
        ),
        (
            "match_tuple_both_bool_covered",
            "fn f(take opt: Option<Tx>, b: bool) -> i64 { match (opt, b) { (Some(tx), true) => tx.commit_or_zero(), (Some(tx), false) => tx.rollback(), _ => 0 } }",
        ),
        (
            "match_nested_enum_result_remaining_non_linear",
            "fn f(take o: Outer) -> i64 { match o { Outer.Wrap(Ok(tx)) => tx.commit_or_zero(), _ => 0 } }",
        ),
        (
            "match_struct_result_field_remaining_non_linear",
            "fn f(take h: Holder) -> i64 { match h { Holder { res: Ok(tx), flag: _ } => tx.commit_or_zero(), _ => 0 } }",
        ),
        (
            "let_else_non_linear_err_variant",
            "fn f(ok: bool) -> i64 { let Ok(tx) = fallible_tx(ok) else { return 0 }; tx.commit_or_zero() }",
        ),
    ];
    for (name, body) in pass_cases {
        assert_ok(name, &format!("{PRELUDE}\n{body}\n"));
    }

    let fail_cases = [
        (
            "sqlite_if_let_ok_leaks_rows",
            "fn f(mut stmt: DbStmt) uses { Db } { if let Ok(rows) = stmt.query(100u64) { let _ = rows.row_count(); } }",
        ),
        (
            "sqlite_if_let_err_drops_ok_rows",
            "fn f(mut stmt: DbStmt) uses { Db } { if let Err(_) = stmt.query(100u64) { } }",
        ),
        (
            "match_guarded_ok_leaves_linear_variant",
            "fn f(mut stmt: DbStmt, cond: bool) -> i64 uses { Db } { match stmt.query(100u64) { Ok(rows) if cond => { let _ = rows.free(); 1 }, _ => 0 } }",
        ),
        (
            "match_both_linear_wildcard_drops_err",
            "fn f(ok: bool) -> i64 { match both_linear(ok) { Ok(tx) => tx.commit_or_zero(), _ => 0 } }",
        ),
        (
            "if_let_both_linear_drops_err",
            "fn f(ok: bool) -> i64 { if let Ok(tx) = both_linear(ok) { tx.commit_or_zero() } else { 0 } }",
        ),
        (
            "let_else_both_linear_drops_err",
            "fn f(ok: bool) -> i64 { let Ok(tx) = both_linear(ok) else { return 0 }; tx.commit_or_zero() }",
        ),
        (
            "match_enum_remaining_linear_b",
            "fn f(take e: E2Lin) -> i64 { match e { E2Lin.A(tx) => tx.commit_or_zero(), _ => 0 } }",
        ),
        (
            "match_tuple_missing_false_case",
            "fn f(take opt: Option<Tx>, b: bool) -> i64 { match (opt, b) { (Some(tx), true) => tx.commit_or_zero(), _ => 0 } }",
        ),
        (
            "match_nested_both_linear",
            "fn f(take o: OuterLin) -> i64 { match o { OuterLin.Wrap(Ok(tx)) => tx.commit_or_zero(), _ => 0 } }",
        ),
        (
            "match_struct_missing_flag_false",
            "fn f(take h: Holder) -> i64 { match h { Holder { res: Ok(tx), flag: true } => tx.commit_or_zero(), _ => 0 } }",
        ),
        (
            "while_let_some_tx_leaks",
            "fn f(flag: bool) { while let Some(tx) = next_tx(flag) { let _ = tx.peek_id(); } }",
        ),
        (
            "match_partial_then_ok_wildcard",
            "fn f(take opt: Option<Tx>, b: bool) -> i64 { match (opt, b) { (Some(tx), true) => tx.commit_or_zero(), (Some(_), _) => 0, _ => 0 } }",
        ),
    ];
    for (name, body) in fail_cases {
        assert_err_code(name, &format!("{PRELUDE}\n{body}\n"), "E_LINEAR_UNCONSUMED");
    }
}

#[test]
fn l05_defer_and_errdefer_on_early_exits_and_partial_init() {
    let pass_cases = [
        (
            "defer_covers_early_return",
            "fn f(flag: bool) -> i64 { let tx = make_tx(1); defer { let _ = tx.rollback() }; if flag { return 10 }; 20 }",
        ),
        (
            "defer_covers_try_early_return",
            "fn f(ok: bool) -> Result<i64, i32> { let tx = make_tx(1); defer { let _ = tx.rollback() }; let v = fallible(ok)?; Ok(v) }",
        ),
        (
            "errdefer_covers_try_and_return_err",
            "fn f(ok: bool, stop: bool) -> Result<i64, i32> { let tx = make_tx(1); errdefer { let _ = tx.rollback() }; if stop { return Err(9) }; let v = fallible(ok)?; Ok(v + tx.commit_or_zero()) }",
        ),
        (
            "defer_covers_break_and_continue",
            "fn f(a: bool, b: bool) { loop { let tx = make_tx(1); defer { let _ = tx.rollback() }; if a { break }; if b { continue }; } }",
        ),
    ];
    for (name, body) in pass_cases {
        assert_ok(name, &format!("{PRELUDE}\n{body}\n"));
    }

    let fail_cases = [
        (
            "return_before_defer_still_leaks",
            "fn f(flag: bool) -> i64 { let tx = make_tx(1); if flag { return 0 }; defer { let _ = tx.rollback() }; 20 }",
        ),
        (
            "errdefer_does_not_cover_return_ok",
            "fn f(flag: bool) -> Result<i64, i32> { let tx = make_tx(1); errdefer { let _ = tx.rollback() }; if flag { return Ok(1) }; Ok(tx.commit_or_zero()) }",
        ),
        (
            "errdefer_does_not_cover_dynamic_return_result",
            "fn f(ok: bool) -> Result<i64, i32> { let tx = make_tx(1); errdefer { let _ = tx.rollback() }; return fallible(ok) }",
        ),
        (
            "defer_body_internal_leak_on_early_return",
            "fn f(flag: bool) -> i64 { defer { let leaked = make_tx(2) }; if flag { return 1 }; 2 }",
        ),
        (
            "partial_struct_init_try_leaks_linear_field",
            "fn f(ok: bool) -> Result<i64, i32> { let p = Pair { a: make_tx(1), b: fallible_tx(ok)? }; Ok(p.a.commit_or_zero() + p.b.rollback()) }",
        ),
        (
            "partial_tuple_init_try_leaks_linear_elem",
            "fn f(ok: bool) -> Result<i64, i32> { let t = (make_tx(1), fallible_tx(ok)?); let (a, b) = t; Ok(a.commit_or_zero() + b.rollback()) }",
        ),
        (
            "partial_call_arg_try_leaks_linear_arg",
            "fn take2(take a: Tx, take b: Tx) -> i64 { a.commit_or_zero() + b.rollback() }\nfn f(ok: bool) -> Result<i64, i32> { Ok(take2(make_tx(1), fallible_tx(ok)?)) }",
        ),
    ];
    for (name, body) in fail_cases {
        assert_err_code(name, &format!("{PRELUDE}\n{body}\n"), "E_LINEAR_UNCONSUMED");
    }

    // Moving a `@linear` local in the body after `defer`/`errdefer` already owns cleanup must fail `E0407`.
    for (name, body) in [
        (
            "defer_double_consume_normal_exit",
            "fn f() -> i64 { let tx = make_tx(1); defer { let _ = tx.rollback() }; tx.commit_or_zero() }",
        ),
        (
            "errdefer_double_consume_err_exit",
            "fn f(flag: bool) -> Result<i64, i32> { let tx = make_tx(1); errdefer { let _ = tx.rollback() }; if flag { let _ = tx.commit_or_zero(); return Err(1) }; Ok(tx.commit_or_zero()) }",
        ),
        (
            "defer_double_consume_early_return",
            "fn f(flag: bool) -> i64 { let tx = make_tx(1); defer { let _ = tx.rollback() }; if flag { return tx.commit_or_zero() }; 0 }",
        ),
    ] {
        assert_err_code(name, &format!("{PRELUDE}\n{body}\n"), "E0407");
    }
}

#[test]
fn l05_from_canonical_one_hop_and_ambiguity() {
    let base_from = r#"
trait From<T> { fn from(take val: T) -> Self }
@copy struct ErrA { code: i32 }
@copy struct ErrB { code: i32 }
@copy struct ErrC { code: i32 }
type ErrAAlias = ErrA
type ErrCAlias = ErrC
struct Wrap<T> { inner: T }
"#;
    assert_ok(
        "control_same_type_via_alias",
        &format!(
            "{base_from}
fn f_a() -> Result<i32, ErrAAlias> {{ Err(ErrA {{ code: 1 }}) }}
fn g() -> Result<i32, ErrA> {{ let x = f_a()?; Ok(x) }}"
        ),
    );
    assert_ok(
        "control_one_hop_from",
        &format!(
            "{base_from}
impl From<ErrA> for ErrB {{ fn from(take val: ErrA) -> ErrB {{ ErrB {{ code: val.code }} }} }}
fn f_a() -> Result<i32, ErrA> {{ Err(ErrA {{ code: 1 }}) }}
fn g() -> Result<i32, ErrB> {{ let x = f_a()?; Ok(x) }}"
        ),
    );
    assert_ok(
        "one_hop_from_to_dst_alias",
        &format!(
            "{base_from}
impl From<ErrA> for ErrC {{ fn from(take val: ErrA) -> ErrC {{ ErrC {{ code: val.code }} }} }}
fn f_a() -> Result<i32, ErrAAlias> {{ Err(ErrA {{ code: 1 }}) }}
fn g() -> Result<i32, ErrCAlias> {{ let x = f_a()?; Ok(x) }}"
        ),
    );
    assert_ok(
        "generic_from_impl",
        &format!(
            "{base_from}
impl<T> From<T> for Wrap<T> {{ fn from(take val: T) -> Wrap<T> {{ Wrap {{ inner: val }} }} }}
fn f_a() -> Result<i32, ErrA> {{ Err(ErrA {{ code: 1 }}) }}
fn g() -> Result<i32, Wrap<ErrA>> {{ let x = f_a()?; Ok(x) }}"
        ),
    );
    assert_err_code(
        "two_hop_from_must_not_chain",
        &format!(
            "{base_from}
impl From<ErrA> for ErrB {{ fn from(take val: ErrA) -> ErrB {{ ErrB {{ code: val.code }} }} }}
impl From<ErrB> for ErrC {{ fn from(take val: ErrB) -> ErrC {{ ErrC {{ code: val.code }} }} }}
fn f_a() -> Result<i32, ErrA> {{ Err(ErrA {{ code: 1 }}) }}
fn g() -> Result<i32, ErrC> {{ let x = f_a()?; Ok(x) }}"
        ),
        "E0313",
    );
    assert_err_code(
        "duplicate_from_via_alias_rejected",
        &format!(
            "{base_from}
impl From<ErrA> for ErrB {{ fn from(take val: ErrA) -> ErrB {{ ErrB {{ code: val.code }} }} }}
impl From<ErrAAlias> for ErrB {{ fn from(take val: ErrAAlias) -> ErrB {{ ErrB {{ code: val.code + 1 }} }} }}"
        ),
        "E0316",
    );
    assert_err_code(
        "overlapping_blanket_from_rejected",
        &format!(
            "{base_from}
impl From<ErrA> for ErrB {{ fn from(take val: ErrA) -> ErrB {{ ErrB {{ code: val.code }} }} }}
impl<T> From<T> for ErrB {{ fn from(take _val: T) -> ErrB {{ ErrB {{ code: 0 }} }} }}"
        ),
        "E0316",
    );
    assert_err_code(
        "generic_from_unsatisfied_bound_rejected",
        &format!(
            "{base_from}
trait Marker {{ fn mark(self) -> i32 }}
impl<T: Marker> From<T> for ErrB {{ fn from(take _val: T) -> ErrB {{ ErrB {{ code: 0 }} }} }}
fn f_a() -> Result<i32, ErrA> {{ Err(ErrA {{ code: 1 }}) }}
fn g() -> Result<i32, ErrB> {{ let x = f_a()?; Ok(x) }}"
        ),
        "E0313",
    );
    assert_err_code(
        "from_implicit_unit_return_rejected",
        "trait From { fn from(e: ErrA) }
@copy struct ErrA { code: i32 }
@copy struct ErrB { code: i32 }
impl From for ErrB { fn from(e: ErrA) { let _ = e.code } }
fn step() -> Result<i32, ErrA> { Err(ErrA { code: 1 }) }
fn top() -> Result<i32, ErrB> { let v = step()?; Ok(v) }",
        "E0313",
    );
}

#[test]
fn l05_round2_review_regressions() {
    assert_ok(
        "errdefer_with_if_tail_expr",
        &format!(
            "{PRELUDE}
fn f(flag: bool) -> Result<i64, i32> {{
    let tx = make_tx(1)
    errdefer {{ let _ = tx.rollback() }}
    if flag {{ Err(1) }} else {{ let _ = tx.commit_or_zero(); Ok(2) }}
}}"
        ),
    );
    assert_ok(
        "errdefer_with_match_tail_expr",
        &format!(
            "{PRELUDE}
fn f(flag: bool) -> Result<i64, i32> {{
    let tx = make_tx(1)
    errdefer {{ let _ = tx.rollback() }}
    match flag {{
        true => Err(1),
        false => {{ let _ = tx.commit_or_zero(); Ok(2) }},
    }}
}}"
        ),
    );
    assert_err_code(
        "defer_maybe_live_double_consume",
        &format!(
            "{PRELUDE}
fn f(cond: bool) -> i64 {{
    let tx = make_tx(1)
    defer {{ let _ = tx.rollback() }}
    if cond {{ let _ = tx.commit_or_zero() }}
    0
}}"
        ),
        "E0407",
    );
    assert_err_code(
        "outer_consume_after_inner_block_defer",
        &format!(
            "{PRELUDE}
fn f() -> i64 {{
    let tx = make_tx(1)
    {{
        defer {{ let _ = tx.rollback() }}
        let _ = tx.peek_id()
    }}
    tx.commit_or_zero()
}}"
        ),
        "E0407",
    );
    assert_err_code(
        "outer_borrow_after_inner_block_defer",
        &format!(
            "{PRELUDE}
fn f() -> i64 {{
    let tx = make_tx(1)
    {{
        defer {{ let _ = tx.rollback() }}
        let _ = tx.peek_id()
    }}
    tx.peek_id()
}}"
        ),
        "E0407",
    );
    assert_err_code(
        "errdefer_tail_dynamic_result_still_rejects",
        &format!(
            "{PRELUDE}
fn f(ok: bool) -> Result<i64, i32> {{
    let tx = make_tx(1)
    errdefer {{ let _ = tx.rollback() }}
    fallible(ok)
}}"
        ),
        "E_LINEAR_UNCONSUMED",
    );
    // 34-deep wrapper matching wildcard must conservatively report E_LINEAR_UNCONSUMED instead of leaking MIR verify.
    let mut ty = "Tx".to_owned();
    let mut pat_open = String::new();
    let mut pat_close = String::new();
    for _ in 0..34 {
        ty = format!("W<{ty}>");
        pat_open.push_str("W { v: ");
        pat_close.push_str(" }");
    }
    let deep = format!(
        "{PRELUDE}
struct W<T> {{ pub v: T }}
fn f(take x: {ty}) -> i64 {{
    match x {{
        {pat_open}_{pat_close} => 0,
    }}
}}"
    );
    assert_err_code("deep_nested_linear_wildcard_depth_cap", &deep, "E_LINEAR_UNCONSUMED");
}
