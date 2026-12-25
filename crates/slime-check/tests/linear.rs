//! Tests for opt-in `@linear` must-consume resource types and 400-mutation negative corpus.

use slime_check::{check_module, resolve_hir_type};
use slime_diagnostics::{Diagnostic, FileId};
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
    assert!(
        !hir.diagnostics.has_errors(),
        "unexpected hir errors:\n{:?}\nsource:\n{src}",
        hir.diagnostics.as_slice()
    );
    let _ = resolve_hir_type;
    let res = check_module(&hir);
    res.diagnostics.into_vec()
}

fn assert_ok(name: &str, src: &str) {
    let errs: Vec<_> = check_src(src)
        .into_iter()
        .filter(|d| d.severity == slime_diagnostics::Severity::Error)
        .collect();
    assert!(errs.is_empty(), "positive case `{name}` failed:\n{errs:#?}\nsource:\n{src}");
}

fn assert_err_code(name: &str, src: &str, expected: &str) {
    let diags = check_src(src);
    let codes: Vec<_> = diags
        .iter()
        .filter_map(|d| d.code.map(|c| c.as_str()))
        .collect();
    assert!(
        codes.contains(&expected),
        "case `{name}` expected error `{expected}`, got {codes:?}\ndiags: {diags:#?}\nsource:\n{src}"
    );
}

const TX_PRELUDE: &str = r#"
@linear
pub struct Tx {
    pub id: i64,
    pub active: bool,
}

impl Tx {
    pub fn begin(id: i64) -> Tx {
        Tx { id: id, active: true }
    }

    pub fn peek_id(self) -> i64 {
        self.id
    }

    pub fn touch(mut self) -> Result<i64, i32> {
        self.active = true
        Ok(self.id)
    }

    pub fn commit(take self) -> Result<i64, i32> {
        let Tx { id, active } = self
        if active {
            Ok(id)
        } else {
            Err(-1)
        }
    }

    pub fn rollback(take self) -> i64 {
        let Tx { id, active: _ } = self
        id
    }
}

@linear
pub enum Cmd {
    Write(i64),
    Abort(i64),
}

impl Cmd {
    pub fn finish(take self) -> i64 {
        match self {
            Cmd.Write(n) => n,
            Cmd.Abort(n) => -n,
        }
    }
}

struct Wrap {
    tx: Tx,
    tag: i64,
}

struct Pair {
    a: Tx,
    b: Tx,
}

enum MaybeTx {
    Full(Tx),
    Empty,
}

fn fallible(ok: bool) -> Result<i64, i32> {
    if ok { Ok(1) } else { Err(2) }
}

fn make_tx(id: i64) -> Tx {
    Tx.begin(id)
}

fn take_tx(take tx: Tx) -> i64 {
    tx.commit_or_zero()
}

impl Tx {
    pub fn commit_or_zero(take self) -> i64 {
        match self.commit() {
            Ok(v) => v,
            Err(_) => 0,
        }
    }
}

fn inspect_tx(tx: Tx) -> i64 {
    tx.peek_id()
}
"#;

#[test]
fn positive_linear_workflows() {
    let cases: Vec<(&str, &str)> = vec![
        (
            "direct_commit",
            "fn f() -> i64 { let tx = make_tx(1); tx.commit_or_zero() }",
        ),
        (
            "direct_rollback",
            "fn f() -> i64 { let tx = make_tx(1); tx.rollback() }",
        ),
        (
            "commit_with_try",
            "fn f() -> Result<i64, i32> { let tx = make_tx(1); let id = tx.commit()?; Ok(id) }",
        ),
        (
            "borrow_then_commit",
            "fn f() -> i64 { let mut tx = make_tx(7); let a = inspect_tx(tx); let b = tx.peek_id(); let _ = tx.touch(); let c = tx.commit_or_zero(); a + b + c }",
        ),
        (
            "destructure_struct",
            "fn f() -> i64 { let tx = make_tx(9); let Tx { id, active } = tx; if active { id } else { 0 } }",
        ),
        (
            "branch_both_consume",
            "fn f(c: bool) -> i64 { let tx = make_tx(3); if c { tx.commit_or_zero() } else { tx.rollback() } }",
        ),
        (
            "return_linear",
            "fn f() -> Tx { let tx = make_tx(5); tx }",
        ),
        (
            "wrap_struct_destructure",
            "fn f() -> i64 { let w = Wrap { tx: make_tx(2), tag: 1 }; let Wrap { tx, tag } = w; tx.commit_or_zero() + tag }",
        ),
        (
            "wrap_enum_match",
            "fn f(c: bool) -> i64 { let m = if c { MaybeTx.Full(make_tx(4)) } else { MaybeTx.Empty }; match m { MaybeTx.Full(tx) => tx.commit_or_zero(), MaybeTx.Empty => 0 } }",
        ),
        (
            "option_match_guard_borrow",
            "fn f(take opt: Option<Tx>) -> i64 { match opt { Some(tx) if tx.peek_id() > 0 => tx.commit_or_zero(), Some(tx) => tx.rollback(), None => 0 } }",
        ),
        (
            "linear_enum_finish",
            "fn f(c: bool) -> i64 { let cmd = if c { Cmd.Write(10) } else { Cmd.Abort(10) }; cmd.finish() }",
        ),
        (
            "tuple_destructure",
            "fn f() -> i64 { let p = (make_tx(1), make_tx(2)); let (a, b) = p; a.commit_or_zero() + b.rollback() }",
        ),
        (
            "retry_loop_consume_on_break",
            "fn f(n: i32) -> i64 { let mut i = 0; let tx = make_tx(1); loop { i = i + 1; if i >= n { break tx.commit_or_zero() } } }",
        ),
        (
            "while_recreate_after_consume",
            "fn f(mut n: i64) -> i64 { let mut tx = make_tx(1); while n > 0 { let _ = tx.commit_or_zero(); tx = make_tx(n); n = n - 1; }; tx.rollback() }",
        ),
        (
            "overwrite_after_self_consume",
            "fn f() -> i64 { let mut tx = make_tx(1); let id = take_tx(take tx); tx = make_tx(id); tx.commit_or_zero() }",
        ),
        (
            "temp_chain_commit",
            "fn f() -> i64 { make_tx(42).commit_or_zero() }",
        ),
        (
            "let_else_early_return",
            "fn f(take opt: Option<Tx>) -> i64 { let Some(tx) = opt else { return 0 }; tx.commit_or_zero() }",
        ),
        (
            "temp_field_consumed_in_destructure",
            "fn f() -> i64 { let Pair { a, b } = Pair { a: make_tx(1), b: make_tx(2) }; a.commit_or_zero() + b.rollback() }",
        ),
    ];

    for (name, body) in cases {
        let src = format!("{TX_PRELUDE}\n{body}\n");
        assert_ok(name, &src);
    }
}

#[test]
fn linear_negative_corpus_400_mutations() {
    let mut mutations: Vec<(String, String, &'static str)> = Vec::with_capacity(420);

    // Family 1: scope-exit drop / ignored expr / wildcard bind (40 mutations)
    for i in 0..40 {
        let code = match i % 5 {
            0 => format!("fn mut_f{i}() {{ let tx = make_tx({i}); let _ = tx.peek_id(); }}"),
            1 => format!("fn mut_f{i}() {{ make_tx({i}); }}"),
            2 => format!("fn mut_f{i}() {{ let _ = make_tx({i}); }}"),
            3 => format!("fn mut_f{i}() {{ let tx = make_tx({i}); tx; }}"),
            _ => format!("fn mut_f{i}() {{ {{ let tx = make_tx({i}); let _ = tx.peek_id(); }} }}"),
        };
        mutations.push((format!("scope_drop_{i}"), code, "E_LINEAR_UNCONSUMED"));
    }

    // Family 2: overwrite while live (40 mutations)
    for i in 0..40 {
        let code = match i % 4 {
            0 => format!("fn mut_f{i}() -> i64 {{ let mut tx = make_tx({i}); tx = make_tx({}); tx.commit_or_zero() }}", i + 1),
            1 => format!("fn mut_f{i}(c: bool) -> i64 {{ let mut tx = make_tx({i}); if c {{ let _ = tx.commit_or_zero(); }}; tx = make_tx({}); tx.commit_or_zero() }}", i + 1),
            2 => format!("fn mut_f{i}(c: bool) -> i64 {{ let mut tx = make_tx({i}); if c {{ tx = make_tx({}); }}; tx.commit_or_zero() }}", i + 1),
            _ => format!("fn mut_f{i}(n: i64) -> i64 {{ let mut tx = make_tx({i}); let mut k = 0; while k < n {{ tx = make_tx(k); k = k + 1; }}; tx.commit_or_zero() }}"),
        };
        mutations.push((format!("overwrite_{i}"), code, "E_LINEAR_UNCONSUMED"));
    }

    // Family 3: early `?` leaks (40 mutations)
    for i in 0..40 {
        let code = match i % 4 {
            0 => format!("fn mut_f{i}(ok: bool) -> Result<i64, i32> {{ let tx = make_tx({i}); let v = fallible(ok)?; Ok(v + tx.commit_or_zero()) }}"),
            1 => format!("fn mut_f{i}() -> Result<i64, i32> {{ let mut tx = make_tx({i}); let v = tx.touch()?; Ok(v + tx.commit_or_zero()) }}"),
            2 => format!("fn mut_f{i}() -> Result<i64, i32> {{ let tx1 = make_tx({i}); let tx2 = make_tx({}); let a = tx1.commit()?; Ok(a + tx2.commit_or_zero()) }}", i + 1),
            _ => format!("fn mut_f{i}(ok: bool) -> Result<i64, i32> {{ let tx = make_tx({i}); let _ = {{ let y = fallible(ok)?; y }}; Ok(tx.commit_or_zero()) }}"),
        };
        mutations.push((format!("try_leak_{i}"), code, "E_LINEAR_UNCONSUMED"));
    }

    // Family 4: early `return` leaks (40 mutations)
    for i in 0..40 {
        let code = match i % 4 {
            0 => format!("fn mut_f{i}(c: bool) -> i64 {{ let tx = make_tx({i}); if c {{ return 0 }}; tx.commit_or_zero() }}"),
            1 => format!("fn mut_f{i}(c: bool) -> i64 {{ let tx = make_tx({i}); if c {{ tx.commit_or_zero() }} else {{ return -1 }} }}"),
            2 => format!("fn mut_f{i}(x: i32) -> i64 {{ let tx = make_tx({i}); match x {{ 0 => return 0, _ => tx.commit_or_zero() }} }}"),
            _ => format!("fn mut_f{i}(c: bool) -> i64 {{ let tx = make_tx({i}); loop {{ if c {{ return 1 }}; break tx.commit_or_zero() }} }}"),
        };
        mutations.push((format!("return_leak_{i}"), code, "E_LINEAR_UNCONSUMED"));
    }

    // Family 5: nested `match` & `match` guards (40 mutations)
    for i in 0..40 {
        let code = match i % 5 {
            0 => format!("fn mut_f{i}(take o: Option<Tx>) -> i64 {{ match o {{ Some(tx) if tx.peek_id() > {i} => 1, Some(tx) => tx.rollback(), None => 0 }} }}"),
            1 => format!("fn mut_f{i}(take o: Option<Tx>) -> i64 {{ match o {{ Some(tx) if take_tx(take tx) > {i} => 1, Some(tx) => tx.rollback(), None => 0 }} }}"),
            2 => format!("fn mut_f{i}(o: Option<i64>) -> i64 {{ let outer = make_tx({i}); match o {{ Some(n) if take_tx(take outer) > n => 1, _ => outer.commit_or_zero() }} }}"),
            3 => format!("fn mut_f{i}(o: Option<i32>) -> i64 {{ match o {{ Some(_) if {{ let _t = make_tx({i}); true }} => 1, _ => 0 }} }}"),
            _ => format!("fn mut_f{i}(o: Option<Option<Tx>>) -> i64 {{ match o {{ Some(Some(tx)) => tx.commit_or_zero(), Some(None) => 0, None => 0 }} }}"),
        };
        mutations.push((format!("match_guard_{i}"), code, "E_LINEAR_UNCONSUMED"));
    }
    // Fix arm 4 above to actually leak in nested match:
    for i in (4..40).step_by(5) {
        mutations[4 * 40 + i].1 = format!(
            "fn mut_f{i}(take o: Option<Option<Tx>>) -> i64 {{ match o {{ Some(Some(_)) => 1, Some(None) => 0, None => 0 }} }}"
        );
    }

    // Family 6: loop `break` / `continue` / back-edge leaks (40 mutations)
    for i in 0..40 {
        let code = match i % 4 {
            0 => format!("fn mut_f{i}(c: bool) {{ loop {{ let tx = make_tx({i}); if c {{ continue }}; let _ = tx.commit_or_zero(); break }} }}"),
            1 => format!("fn mut_f{i}(c: bool) {{ loop {{ let tx = make_tx({i}); if c {{ break }}; let _ = tx.commit_or_zero(); }} }}"),
            2 => format!("fn mut_f{i}(mut n: i32) {{ while n > 0 {{ let tx = make_tx({i}); let _ = tx.peek_id(); n = n - 1; }} }}"),
            _ => format!("fn mut_f{i}(mut n: i32) {{ let tx = make_tx({i}); while n > 0 {{ let _ = tx.commit_or_zero(); n = n - 1; }} }}"),
        };
        mutations.push((format!("loop_leak_{i}"), code, "E_LINEAR_UNCONSUMED"));
    }

    // Family 7: container wrappers (struct / enum / Option / Result / array / Vec) (40 mutations)
    for i in 0..40 {
        let code = match i % 5 {
            0 => format!("fn mut_f{i}() {{ let w = Wrap {{ tx: make_tx({i}), tag: {i} }}; let _ = w.tag; }}"),
            1 => format!("fn mut_f{i}() {{ let m = MaybeTx.Full(make_tx({i})); }}"),
            2 => format!("fn mut_f{i}() {{ let o = Some(make_tx({i})); }}"),
            3 => format!("fn mut_f{i}() {{ let r: Result<Tx, i32> = Ok(make_tx({i})); }}"),
            _ => format!("fn mut_f{i}() {{ let a = [make_tx({i})]; }}"),
        };
        mutations.push((format!("container_wrap_{i}"), code, "E_LINEAR_UNCONSUMED"));
    }

    // Family 8: tuple & struct destructuring leaks / field projection drops (40 mutations)
    for i in 0..40 {
        let code = match i % 5 {
            0 => format!("fn mut_f{i}() -> i64 {{ let (a, _) = (make_tx({i}), make_tx({})); a.commit_or_zero() }}", i + 1),
            1 => format!("fn mut_f{i}() -> i64 {{ let (_, b) = (make_tx({i}), make_tx({})); b.commit_or_zero() }}", i + 1),
            2 => format!("fn mut_f{i}() -> i64 {{ let Pair {{ a, .. }} = Pair {{ a: make_tx({i}), b: make_tx({}) }}; a.commit_or_zero() }}", i + 1),
            3 => format!("fn mut_f{i}() -> i64 {{ let id = make_tx({i}).id; id }}"),
            _ => format!("fn mut_f{i}() -> i64 {{ let tx = make_tx({i}); let id = tx.id; id }}"),
        };
        mutations.push((format!("destructure_leak_{i}"), code, "E_LINEAR_UNCONSUMED"));
    }

    // Family 9: non-consuming call on temp & double-consume (40 mutations)
    for i in 0..40 {
        if i % 2 == 0 {
            let code = if i % 4 == 0 {
                format!("fn mut_f{i}() -> i64 {{ make_tx({i}).peek_id() }}")
            } else {
                format!("fn mut_f{i}() -> i64 {{ inspect_tx(make_tx({i})) }}")
            };
            mutations.push((format!("temp_borrow_drop_{i}"), code, "E_LINEAR_UNCONSUMED"));
        } else {
            let code = format!(
                "fn mut_f{i}() -> i64 {{ let tx = make_tx({i}); let a = tx.commit_or_zero(); let b = tx.rollback(); a + b }}"
            );
            mutations.push((format!("double_consume_{i}"), code, "E0407"));
        }
    }

    // Family 10: `@copy` + `@linear`, `@linear` in `@copy` struct, closure capture, short-circuit `&&` (40 mutations)
    for i in 0..40 {
        match i % 4 {
            0 => mutations.push((
                format!("linear_copy_struct_{i}"),
                format!("@copy @linear struct Bad{i} {{ x: i32 }}"),
                "E_LINEAR_COPY",
            )),
            1 => mutations.push((
                format!("copy_wrapping_linear_{i}"),
                format!("@copy struct BadWrap{i} {{ tx: Tx }}"),
                "E0401",
            )),
            2 => mutations.push((
                format!("short_circuit_partial_{i}"),
                format!("fn mut_f{i}(c: bool) -> bool {{ let tx = make_tx({i}); c && (tx.commit_or_zero() > 0) }}"),
                "E_LINEAR_UNCONSUMED",
            )),
            _ => mutations.push((
                format!("if_without_else_partial_{i}"),
                format!("fn mut_f{i}(c: bool) {{ let tx = make_tx({i}); if c {{ let _ = tx.commit_or_zero(); }} }}"),
                "E_LINEAR_UNCONSUMED",
            )),
        }
    }

    assert_eq!(mutations.len(), 400);
    for (name, body, expected_code) in mutations {
        let src = format!("{TX_PRELUDE}\n{body}\n");
        assert_err_code(&name, &src, expected_code);
    }
}
