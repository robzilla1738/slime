//! Independent blind adversarial checker tests for L05:
//! - Remaining-variant `@linear` tracking after `if let`, `while let`, `let ... else`,
//!   guarded `match`, or-patterns, and nested enums/results (incl. `DbRows`).
//! - `linear.rs` early `return`, `?`, `break`, `continue` with `defer` and `errdefer`.
//! - Canonical type propagation and coherent one-hop `From` resolution on `?`.

use slime_check::{check_module_for_target, PointerWidth};
use slime_diagnostics::{Diagnostic, FileId, Severity};
use slime_hir::{lower_module_for_target, ModuleId};
use slime_syntax::{parse_with_edition, Edition};

fn check_v05(src: &str) -> Vec<Diagnostic> {
    let parsed = parse_with_edition(FileId(0), src, Edition::V05);
    if parsed.diagnostics.has_errors() {
        return parsed.diagnostics.into_vec();
    }
    let hir = lower_module_for_target(ModuleId(0), &parsed.module, PointerWidth::W64);
    if hir.diagnostics.has_errors() {
        return hir.diagnostics.into_vec();
    }
    check_module_for_target(&hir, PointerWidth::W64)
        .diagnostics
        .into_vec()
}

fn errors(diags: &[Diagnostic]) -> Vec<&Diagnostic> {
    diags
        .iter()
        .filter(|d| d.severity == Severity::Error)
        .collect()
}

fn assert_ok(name: &str, src: &str) {
    let diags = check_v05(src);
    let errs = errors(&diags);
    assert!(
        errs.is_empty(),
        "case `{name}` expected OK, got errors:\n{errs:#?}\nsource:\n{src}"
    );
}

fn assert_err(name: &str, src: &str) {
    let diags = check_v05(src);
    let errs = errors(&diags);
    assert!(
        !errs.is_empty(),
        "case `{name}` expected error, got OK\nsource:\n{src}"
    );
}

fn assert_err_code(name: &str, src: &str, code: &str) {
    let diags = check_v05(src);
    let codes: Vec<_> = diags
        .iter()
        .filter(|d| d.severity == Severity::Error)
        .filter_map(|d| d.code.map(|c| c.as_str()))
        .collect();
    assert!(
        codes.contains(&code),
        "case `{name}` expected error `{code}`, got {codes:?}\ndiags:\n{diags:#?}\nsource:\n{src}"
    );
}

const TX_PRELUDE: &str = r#"
@linear
pub struct Tx {
    pub id: i32,
}

impl Tx {
    pub fn open(id: i32) -> Tx {
        Tx { id: id }
    }
    pub fn close(take self) -> i32 {
        let Tx { id } = self
        id
    }
}

pub enum Multi {
    A(Tx),
    B(i32),
    C(Tx),
}
"#;

#[test]
fn blind_if_let_and_dbrows_remaining_variants() {
    // 1. SQLite DbRows freed in `if let Ok(rows)` must pass; leaked must fail.
    let db_ok = r#"
pub fn use_rows(take res: Result<DbRows, DbError>) -> i32 uses { Db } {
    if let Ok(rows) = res {
        let _ = rows.free()
        1
    } else {
        0
    }
}
"#;
    assert_ok("dbrows_if_let_closed", db_ok);

    let db_ok_no_else = r#"
pub fn use_rows(take res: Result<DbRows, DbError>) uses { Db } {
    if let Ok(rows) = res {
        let _ = rows.free()
    }
}
"#;
    assert_ok("dbrows_if_let_closed_no_else", db_ok_no_else);

    let db_leak = r#"
pub fn use_rows(take res: Result<DbRows, DbError>) uses { Db } {
    if let Ok(rows) = res {
        let _ = rows.row_count()
    }
}
"#;
    assert_err_code("dbrows_if_let_leaked", db_leak, "E_LINEAR_UNCONSUMED");

    // 2. Custom `@linear` in Result<Tx, i32> vs Result<Tx, Tx>.
    assert_ok(
        "tx_result_if_let_closed",
        &format!(
            "{TX_PRELUDE}
pub fn f(take res: Result<Tx, i32>) -> i32 {{
    if let Ok(tx) = res {{ tx.close() }} else {{ 0 }}
}}"
        ),
    );
    assert_err_code(
        "tx_result_if_let_leaked",
        &format!(
            "{TX_PRELUDE}
pub fn f(take res: Result<Tx, i32>) -> i32 {{
    if let Ok(tx) = res {{ tx.id }} else {{ 0 }}
}}"
        ),
        "E_LINEAR_UNCONSUMED",
    );
    assert_err_code(
        "both_arms_linear_if_let_drops_err",
        &format!(
            "{TX_PRELUDE}
pub fn f(take res: Result<Tx, Tx>) -> i32 {{
    if let Ok(tx) = res {{ tx.close() }} else {{ 0 }}
}}"
        ),
        "E_LINEAR_UNCONSUMED",
    );

    // 3. Option<Tx> with `if let Some(tx)`.
    assert_ok(
        "option_if_let_closed",
        &format!(
            "{TX_PRELUDE}
pub fn f(take opt: Option<Tx>) -> i32 {{
    if let Some(tx) = opt {{ tx.close() }} else {{ 0 }}
}}"
        ),
    );
    assert_err_code(
        "option_if_let_leaked",
        &format!(
            "{TX_PRELUDE}
pub fn f(take opt: Option<Tx>) -> i32 {{
    if let Some(tx) = opt {{ tx.id }} else {{ 0 }}
}}"
        ),
        "E_LINEAR_UNCONSUMED",
    );

    // 4. Multi-variant enum with two linear variants and one non-linear variant.
    assert_err_code(
        "multi_if_let_misses_second_linear_variant",
        &format!(
            "{TX_PRELUDE}
pub fn f(take m: Multi) -> i32 {{
    if let Multi.A(tx) = m {{ tx.close() }} else {{ 0 }}
}}"
        ),
        "E_LINEAR_UNCONSUMED",
    );
    assert_ok(
        "multi_match_covers_both_linear_wildcard_ok",
        &format!(
            "{TX_PRELUDE}
pub fn f(take m: Multi) -> i32 {{
    match m {{
        Multi.A(tx) => tx.close(),
        Multi.C(tx) => tx.close(),
        _ => 0,
    }}
}}"
        ),
    );

    // 5. Nested Result<Option<Tx>, i32> vs Result<Option<Tx>, Tx>.
    assert_ok(
        "nested_result_option_if_let_ok",
        &format!(
            "{TX_PRELUDE}
pub fn f(take r: Result<Option<Tx>, i32>) -> i32 {{
    if let Ok(Some(tx)) = r {{ tx.close() }} else {{ 0 }}
}}"
        ),
    );
    assert_err_code(
        "nested_result_option_if_let_leak",
        &format!(
            "{TX_PRELUDE}
pub fn f(take r: Result<Option<Tx>, i32>) -> i32 {{
    if let Ok(Some(tx)) = r {{ tx.id }} else {{ 0 }}
}}"
        ),
        "E_LINEAR_UNCONSUMED",
    );
    assert_err_code(
        "nested_result_option_linear_err_drops_err",
        &format!(
            "{TX_PRELUDE}
pub fn f(take r: Result<Option<Tx>, Tx>) -> i32 {{
    if let Ok(Some(tx)) = r {{ tx.close() }} else {{ 0 }}
}}"
        ),
        "E_LINEAR_UNCONSUMED",
    );
    assert_err_code(
        "nested_result_option_linear_err_partial_match",
        &format!(
            "{TX_PRELUDE}
pub fn f(take r: Result<Option<Tx>, Tx>) -> i32 {{
    match r {{
        Ok(Some(tx)) => tx.close(),
        Ok(None) => 0,
        _ => 0,
    }}
}}"
        ),
        "E_LINEAR_UNCONSUMED",
    );
}

#[test]
fn blind_guarded_match_while_let_and_let_else() {
    // Guarded arm must NOT satisfy coverage of linear variant.
    assert_err_code(
        "guarded_ok_with_wildcard_leaks",
        &format!(
            "{TX_PRELUDE}
pub fn f(take res: Result<Tx, i32>, flag: bool) -> i32 {{
    match res {{
        Ok(tx) if flag => tx.close(),
        _ => 0,
    }}
}}"
        ),
        "E_LINEAR_UNCONSUMED",
    );
    assert_ok(
        "guarded_ok_followed_by_unguarded_ok",
        &format!(
            "{TX_PRELUDE}
pub fn f(take res: Result<Tx, i32>, flag: bool) -> i32 {{
    match res {{
        Ok(tx) if flag => tx.close(),
        Ok(tx) => tx.close(),
        _ => 0,
    }}
}}"
        ),
    );
    assert_ok(
        "guarded_ok_then_err_then_unguarded_ok",
        &format!(
            "{TX_PRELUDE}
pub fn f(take res: Result<Tx, i32>, flag: bool) -> i32 {{
    match res {{
        Ok(tx) if flag => tx.close(),
        Err(_) => 0,
        Ok(tx) => tx.close(),
    }}
}}"
        ),
    );
    assert_err_code(
        "guarded_nested_with_wildcard_leaks",
        &format!(
            "{TX_PRELUDE}
pub fn f(take res: Result<Option<Tx>, i32>, flag: bool) -> i32 {{
    match res {{
        Ok(Some(tx)) if flag => tx.close(),
        _ => 0,
    }}
}}"
        ),
        "E_LINEAR_UNCONSUMED",
    );
    assert_err_code(
        "guarded_multi_only_one_guarded_leaks",
        &format!(
            "{TX_PRELUDE}
pub fn f(take m: Multi, flag: bool) -> i32 {{
    match m {{
        Multi.A(tx) if flag => tx.close(),
        Multi.C(tx) => tx.close(),
        _ => 0,
    }}
}}"
        ),
        "E_LINEAR_UNCONSUMED",
    );
    assert_err_code(
        "guard_consumes_linear_binding",
        &format!(
            "{TX_PRELUDE}
pub fn take_bool(take t: Tx) -> bool {{ t.close() > 0 }}
pub fn f(take res: Result<Tx, i32>) -> i32 {{
    match res {{
        Ok(tx) if take_bool(take tx) => 1,
        Ok(tx) => tx.close(),
        Err(_) => 0,
    }}
}}"
        ),
        "E_LINEAR_UNCONSUMED",
    );

    // `while let` remaining variant tracking + leak on break/continue/body.
    assert_ok(
        "while_let_ok_closed",
        &format!(
            "{TX_PRELUDE}
pub fn next(i: i32) -> Result<Tx, i32> {{
    if i > 0 {{ Ok(Tx.open(i)) }} else {{ Err(0) }}
}}
pub fn f() -> i32 {{
    let mut i = 3
    let mut acc = 0
    while let Ok(tx) = next(i) {{
        i = i - 1
        acc = acc + tx.close()
    }}
    acc
}}"
        ),
    );
    assert_err_code(
        "while_let_ok_leaked_in_body",
        &format!(
            "{TX_PRELUDE}
pub fn next(i: i32) -> Result<Tx, i32> {{
    if i > 0 {{ Ok(Tx.open(i)) }} else {{ Err(0) }}
}}
pub fn f() {{
    let mut i = 3
    while let Ok(tx) = next(i) {{
        i = i - 1
        let _ = tx.id
    }}
}}"
        ),
        "E_LINEAR_UNCONSUMED",
    );
    assert_err_code(
        "while_let_ok_leaked_on_break",
        &format!(
            "{TX_PRELUDE}
pub fn next(i: i32) -> Result<Tx, i32> {{
    if i > 0 {{ Ok(Tx.open(i)) }} else {{ Err(0) }}
}}
pub fn f(stop: bool) {{
    let mut i = 3
    while let Ok(tx) = next(i) {{
        if stop {{ break }}
        i = i - 1
        let _ = tx.close()
    }}
}}"
        ),
        "E_LINEAR_UNCONSUMED",
    );

    // `let ... else` remaining variants.
    assert_ok(
        "let_else_non_linear_err_closed",
        &format!(
            "{TX_PRELUDE}
pub fn f(take res: Result<Tx, i32>) -> i32 {{
    let Ok(tx) = res else {{ return 0 }}
    tx.close()
}}"
        ),
    );
    assert_err_code(
        "let_else_linear_err_dropped",
        &format!(
            "{TX_PRELUDE}
pub fn f(take res: Result<Tx, Tx>) -> i32 {{
    let Ok(tx) = res else {{ return 0 }}
    tx.close()
}}"
        ),
        "E_LINEAR_UNCONSUMED",
    );
    assert_err_code(
        "let_else_ok_leaked_after",
        &format!(
            "{TX_PRELUDE}
pub fn f(take res: Result<Tx, i32>) -> i32 {{
    let Ok(tx) = res else {{ return 0 }}
    tx.id
}}"
        ),
        "E_LINEAR_UNCONSUMED",
    );
}

#[test]
fn blind_linear_early_return_with_defer_and_errdefer() {
    // Early return with `defer` consuming the linear value must pass.
    assert_ok(
        "defer_consumes_linear_on_early_return_and_tail",
        &format!(
            "{TX_PRELUDE}
pub fn f(early: bool) -> i32 {{
    let tx = Tx.open(7)
    defer {{ let _ = tx.close() }}
    if early {{ return 1 }}
    2
}}"
        ),
    );

    // Double-consume: `defer` consumes `tx` AND fallthrough also consumes `tx`.
    assert_err(
        "defer_plus_manual_close_double_consumes",
        &format!(
            "{TX_PRELUDE}
pub fn f(early: bool) -> i32 {{
    let tx = Tx.open(7)
    defer {{ let _ = tx.close() }}
    if early {{ return 1 }}
    tx.close()
}}"
        ),
    );

    // `defer` covers `tx`, NOT `tx2` on early return.
    assert_err_code(
        "defer_only_covers_deferred_local_on_early_return",
        &format!(
            "{TX_PRELUDE}
pub fn f(early: bool) -> i32 {{
    let tx = Tx.open(1)
    defer {{ let _ = tx.close() }}
    let tx2 = Tx.open(2)
    if early {{ return 1 }}
    tx2.close()
}}"
        ),
        "E_LINEAR_UNCONSUMED",
    );

    // `defer` inside inner block runs on `break` and `continue`.
    assert_ok(
        "defer_consumes_linear_on_loop_break_and_continue",
        &format!(
            "{TX_PRELUDE}
pub fn f(stop: bool, skip: bool) -> i32 {{
    loop {{
        let tx = Tx.open(3)
        defer {{ let _ = tx.close() }}
        if skip {{ continue }}
        if stop {{ break 9 }}
    }}
}}"
        ),
    );

    // `defer` covers linear value across `?` early error return too.
    assert_ok(
        "defer_consumes_linear_across_try",
        &format!(
            "{TX_PRELUDE}
pub fn may_fail(bad: bool) -> Result<i32, i32> {{
    if bad {{ Err(9) }} else {{ Ok(3) }}
}}
pub fn f(bad: bool) -> Result<i32, i32> {{
    let tx = Tx.open(1)
    defer {{ let _ = tx.close() }}
    let v = may_fail(bad)?
    Ok(v)
}}"
        ),
    );

    // `errdefer` does NOT run on `Ok` return, so leaving `tx` unconsumed on `Ok` MUST fail.
    assert_err_code(
        "errdefer_does_not_cover_ok_early_return",
        &format!(
            "{TX_PRELUDE}
pub fn f(early: bool) -> Result<i32, i32> {{
    let tx = Tx.open(1)
    errdefer {{ let _ = tx.close() }}
    if early {{ return Ok(1) }}
    let _ = tx.close()
    Ok(2)
}}"
        ),
        "E_LINEAR_UNCONSUMED",
    );
    assert_err_code(
        "errdefer_does_not_cover_ok_tail",
        &format!(
            "{TX_PRELUDE}
pub fn f(bad: bool) -> Result<i32, i32> {{
    let tx = Tx.open(1)
    errdefer {{ let _ = tx.close() }}
    if bad {{ return Err(9) }}
    Ok(2)
}}"
        ),
        "E_LINEAR_UNCONSUMED",
    );

    // Conditional `defer` registered only inside `if` branch must NOT satisfy later return.
    assert_err_code(
        "conditional_defer_does_not_cover_other_branch",
        &format!(
            "{TX_PRELUDE}
pub fn f(reg: bool, early: bool) -> i32 {{
    let tx = Tx.open(1)
    if reg {{
        defer {{ let _ = tx.close() }}
        if early {{ return 1 }}
    }}
    if early {{ return 2 }}
    0
}}"
        ),
        "E_LINEAR_UNCONSUMED",
    );
}

#[test]
fn blind_canonical_from_coherence_and_one_hop_rules() {
    // 1. Canonical type alias equality without needing `From`.
    assert_ok(
        "canonical_alias_no_from_needed",
        r#"
@copy
pub struct IoErr { code: i32 }
pub type ErrAlias = IoErr
pub fn inner() -> Result<i32, ErrAlias> { Err(IoErr { code: 5 }) }
pub fn outer() -> Result<i32, IoErr> {
    let v = inner()?
    Ok(v)
}
pub fn outer_rev() -> Result<i32, ErrAlias> {
    let v = outer()?
    Ok(v)
}
"#,
    );

    // 2. Single coherent one-hop `From` resolves through type aliases too.
    assert_ok(
        "canonical_alias_one_hop_from",
        r#"
@copy
pub struct LowErr { code: i32 }
@copy
pub struct HighErr { code: i32 }
pub type LowAlias = LowErr
pub type HighAlias = HighErr
pub trait From {
    fn from(e: LowErr) -> HighErr
}
impl From for HighErr {
    fn from(e: LowErr) -> HighErr { HighErr { code: e.code } }
}
pub fn step() -> Result<i32, LowAlias> { Err(LowErr { code: 4 }) }
pub fn top() -> Result<i32, HighAlias> {
    let v = step()?
    Ok(v)
}
"#,
    );

    // 3. Two-hop `From` (A -> B -> C without A -> C) MUST be rejected.
    assert_err_code(
        "two_hop_from_rejected",
        r#"
@copy
pub struct A { x: i32 }
@copy
pub struct B { x: i32 }
@copy
pub struct C { x: i32 }
pub trait From {
    fn from(e: A) -> B
}
impl From for B {
    fn from(e: A) -> B { B { x: e.x } }
}
impl From for C {
    fn from(e: B) -> C { C { x: e.x } }
}
pub fn f() -> Result<i32, A> { Err(A { x: 1 }) }
pub fn g() -> Result<i32, C> {
    let v = f()?
    Ok(v)
}
"#,
        "E0313",
    );

    // 4. Ambiguous/overlapping `From` impls (even via alias) MUST be rejected.
    assert_err(
        "ambiguous_duplicate_from_rejected",
        r#"
@copy
pub struct Src { x: i32 }
@copy
pub struct Dst { x: i32 }
pub type SrcAlias = Src
pub trait From {
    fn from(e: Src) -> Dst
}
impl From for Dst {
    fn from(e: Src) -> Dst { Dst { x: e.x + 1 } }
}
impl From for Dst {
    fn from(e: SrcAlias) -> Dst { Dst { x: e.x + 2 } }
}
pub fn step() -> Result<i32, Src> { Err(Src { x: 1 }) }
pub fn top() -> Result<i32, Dst> {
    let v = step()?
    Ok(v)
}
"#,
    );

    // 5. Wrong param type or wrong return type on `From` impl must NOT match.
    assert_err(
        "wrong_from_return_type_rejected",
        r#"
@copy
pub struct Src { x: i32 }
@copy
pub struct Dst { x: i32 }
@copy
pub struct Other { x: i32 }
pub trait From {
    fn from(e: Src) -> Dst
}
impl From for Dst {
    fn from(e: Src) -> Other { Other { x: e.x } }
}
pub fn step() -> Result<i32, Src> { Err(Src { x: 1 }) }
pub fn top() -> Result<i32, Dst> {
    let v = step()?
    Ok(v)
}
"#,
    );
    assert_err_code(
        "wrong_from_param_type_rejected",
        r#"
@copy
pub struct Src { x: i32 }
@copy
pub struct Other { x: i32 }
@copy
pub struct Dst { x: i32 }
pub trait From {
    fn from(e: Other) -> Dst
}
impl From for Dst {
    fn from(e: Other) -> Dst { Dst { x: e.x } }
}
pub fn step() -> Result<i32, Src> { Err(Src { x: 1 }) }
pub fn top() -> Result<i32, Dst> {
    let v = step()?
    Ok(v)
}
"#,
        "E0313",
    );

    // 6. Control: `?` on unrelated error type without `From` fails E0313.
    assert_err_code(
        "unrelated_err_no_from",
        r#"
@copy
pub struct E1 { a: i32 }
@copy
pub struct E2 { b: i32 }
pub fn step() -> Result<i32, E1> { Err(E1 { a: 1 }) }
pub fn top() -> Result<i32, E2> {
    let v = step()?
    Ok(v)
}
"#,
        "E0313",
    );
}

#[test]
fn diff_audit_targeted_adversarial_cases() {
    let mut failures: Vec<String> = Vec::new();
    let mut check_case = |name: &str, src: String, expect: Result<Option<&str>, ()>| {
        let diags = check_v05(&src);
        let errs: Vec<_> = diags
            .iter()
            .filter(|d| d.severity == Severity::Error)
            .collect();
        match expect {
            Ok(None) if !errs.is_empty() => {
                failures.push(format!("{name}: expected OK, got {errs:?}"));
            }
            Ok(Some(code)) => {
                let codes: Vec<_> = errs
                    .iter()
                    .filter_map(|d| d.code.map(|c| c.as_str()))
                    .collect();
                if !codes.contains(&code) {
                    failures.push(format!("{name}: expected {code}, got {codes:?} ({errs:?})"));
                }
            }
            Err(()) if errs.is_empty() => {
                failures.push(format!("{name}: expected ERROR, got OK"));
            }
            _ => {}
        }
    };

    // 1. `defer` double-consume when local was conditionally consumed (`ValState::MaybeLive`!)
    check_case(
        "defer_after_conditional_consume_double_closes",
        format!(
            "{TX_PRELUDE}
pub fn f(cond: bool) -> i32 {{
    let tx = Tx.open(1)
    defer {{ let _ = tx.close() }}
    if cond {{
        let _ = tx.close()
    }}
    0
}}"
        ),
        Ok(Some("E0407")),
    );

    // 2. `errdefer` registered after conditional consume (`ValState::MaybeLive`!)
    check_case(
        "errdefer_after_conditional_consume_double_closes",
        format!(
            "{TX_PRELUDE}
pub fn may_fail(b: bool) -> Result<i32, i32> {{ if b {{ Err(1) }} else {{ Ok(2) }} }}
pub fn f(cond: bool, b: bool) -> Result<i32, i32> {{
    let tx = Tx.open(1)
    if cond {{
        let _ = tx.close()
    }}
    errdefer {{ let _ = tx.close() }}
    let v = may_fail(b)?
    if !cond {{
        let _ = tx.close()
    }}
    Ok(v)
}}"
        ),
        Ok(Some("E0407")),
    );

    // 3. `errdefer` with `if flag { Err(1) } else { tx.close(); Ok(2) }` tail expression
    check_case(
        "errdefer_tail_if_err_vs_ok_closed",
        format!(
            "{TX_PRELUDE}
pub fn f(flag: bool) -> Result<i32, i32> {{
    let tx = Tx.open(1)
    errdefer {{ let _ = tx.close() }}
    if flag {{
        Err(1)
    }} else {{
        let _ = tx.close()
        Ok(2)
    }}
}}"
        ),
        Ok(None),
    );

    // 4. `From` impl omitting return type (`-> ()`) must NOT match non-Unit `Dst`!
    check_case(
        "from_impl_omitted_unit_return_rejected",
        r#"
@copy
pub struct Src { x: i32 }
@copy
pub struct Dst { x: i32 }
pub trait From {
    fn from(e: Src)
}
impl From for Dst {
    fn from(e: Src) {
        let _ = e.x
    }
}
pub fn step() -> Result<i32, Src> { Err(Src { x: 1 }) }
pub fn top() -> Result<i32, Dst> {
    let v = step()?
    Ok(v)
}
"#.to_owned(),
        Ok(Some("E0313")),
    );

    // 5. `defer` consuming `tx` AND `return Ok(take tx)` must fail E0407!
    check_case(
        "defer_plus_return_ok_take_tx_double_consumes",
        format!(
            "{TX_PRELUDE}
pub fn f() -> Result<Tx, i32> {{
    let tx = Tx.open(1)
    defer {{ let _ = tx.close() }}
    return Ok(take tx)
}}"
        ),
        Ok(Some("E0407")),
    );

    // 6. Inner block `defer` followed by outer consume of same `@linear` local must fail E0407!
    check_case(
        "inner_block_defer_then_outer_consume_double_closes",
        format!(
            "{TX_PRELUDE}
pub fn f() -> i32 {{
    let tx = Tx.open(1)
    {{
        defer {{ let _ = tx.close() }}
        let _ = tx.id
    }}
    tx.close()
}}"
        ),
        Ok(Some("E0407")),
    );

    // 6b. Deeply nested (>32) match arm wildcard discarding `@linear` value must fail at check time!
    check_case(
        "depth34_match_struct_arm_discard_rejected_at_check",
        format!(
            "{TX_PRELUDE}
pub struct W<T> {{ pub v: T }}
pub fn f(take x: {}Tx{}) -> i32 {{
    match x {{
        {} _{} => 0,
    }}
}}",
            "W<".repeat(34),
            ">".repeat(34),
            "W { v: ".repeat(34),
            " }".repeat(34),
        ),
        Ok(Some("E_LINEAR_UNCONSUMED")),
    );

    // 7. Generic `From<T>` with unsatisfied trait bound must emit E0313 (not match).
    check_case(
        "generic_from_unsatisfied_bound_rejected",
        r#"
pub trait Marker {
    fn tag(self) -> i32
}
@copy
pub struct Unmarked { x: i32 }
@copy
pub struct Wrap<T> { val: T }
pub trait From<T> {
    fn from(e: T) -> Self
}
impl<T: Marker> From<T> for Wrap<T> {
    fn from(e: T) -> Wrap<T> { Wrap { val: e } }
}
pub fn step() -> Result<i32, Unmarked> { Err(Unmarked { x: 1 }) }
pub fn top() -> Result<i32, Wrap<Unmarked>> {
    let v = step()?
    Ok(v)
}
"#.to_owned(),
        Ok(Some("E0313")),
    );

    // 8. Blanket `impl<T> From<T> for Dst` overlapping concrete `impl From<Src> for Dst` -> E0317.
    check_case(
        "blanket_and_concrete_from_ambiguous_e0317",
        r#"
@copy
pub struct Src { x: i32 }
@copy
pub struct Dst { x: i32 }
pub trait From<T> {
    fn from(e: T) -> Dst
}
impl<T> From<T> for Dst {
    fn from(e: T) -> Dst { Dst { x: 1 } }
}
impl From<Src> for Dst {
    fn from(e: Src) -> Dst { Dst { x: e.x } }
}
pub fn step() -> Result<i32, Src> { Err(Src { x: 2 }) }
pub fn top() -> Result<i32, Dst> {
    let v = step()?
    Ok(v)
}
"#.to_owned(),
        Ok(Some("E0317")),
    );

    assert!(
        failures.is_empty(),
        "targeted audit failures ({}):\n{}",
        failures.len(),
        failures.join("\n---\n")
    );
}
