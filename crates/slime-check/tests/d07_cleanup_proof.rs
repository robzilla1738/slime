//! D07 failing-first proof tests:
//! - L05 #332: non-linear `errdefer` double-move (vs passing `defer` and `@linear` controls)
//! - User-written `impl Drop for T { fn drop(mut self) [uses { ... }] { ... } }`:
//!   - effect propagation into callers, `pub fn` boundary checks, and `infer_hir_contract`
//!   - `@copy` + `Drop` and `@linear` + `Drop` rejections
//!   - direct `.drop()` call rejection
//!   - invalid `impl Drop` signature rejections
//!   - moving a field out of a `Drop` type (half-dropped value) rejection

use slime_check::{check_module, infer_hir_contracts_with_check};
use slime_diagnostics::{Diagnostic, FileId, Severity};
use slime_hir::{lower_module, ModuleId};
use slime_syntax::parse;

fn check_src(src: &str) -> (slime_hir::HirModule, slime_check::CheckResult, Vec<Diagnostic>) {
    let parsed = parse(FileId(0), src);
    assert!(
        !parsed.diagnostics.has_errors(),
        "unexpected parse errors:\n{:?}\nsource:\n{src}",
        parsed.diagnostics.as_slice()
    );
    let hir = lower_module(ModuleId(0), &parsed.module);
    let check = check_module(&hir);
    let mut diags = hir.diagnostics.as_slice().to_vec();
    diags.extend(check.diagnostics.as_slice().iter().cloned());
    (hir, check, diags)
}

fn error_codes(diags: &[Diagnostic]) -> Vec<&str> {
    diags
        .iter()
        .filter(|d| d.severity == Severity::Error)
        .filter_map(|d| d.code.map(|c| c.as_str()))
        .collect()
}

fn assert_ok(name: &str, src: &str) {
    let (_, _, diags) = check_src(src);
    let errs: Vec<_> = diags
        .iter()
        .filter(|d| d.severity == Severity::Error)
        .collect();
    assert!(
        errs.is_empty(),
        "case `{name}` expected OK, got:\n{errs:#?}\nsource:\n{src}"
    );
}

fn assert_err(name: &str, src: &str, expected_code: &str) {
    let (_, _, diags) = check_src(src);
    let codes = error_codes(&diags);
    assert!(
        codes.contains(&expected_code),
        "case `{name}` expected error `{expected_code}`, got {codes:?}\ndiags:\n{diags:#?}\nsource:\n{src}"
    );
}

#[test]
fn d07_controls_pass_on_baseline() {
    // Control 1: `defer` on non-linear `String` already rejects subsequent consume.
    assert_err(
        "control_defer_non_linear_double_move",
        r#"
fn consume(take s: String) -> usize { s.len() }
fn f() -> usize {
    let s = String.from("hi")
    defer { let _ = consume(s) }
    consume(s)
}
"#,
        "E0407",
    );

    // Control 2: `@linear` `errdefer` double-consume already rejects `E0407`.
    assert_err(
        "control_linear_errdefer_double_consume",
        r#"
@linear struct Tx { id: i64 }
impl Tx {
    fn close(take self) -> i64 { let Tx { id } = self; id }
}
fn f(flag: bool) -> Result<i64, i32> {
    let tx = Tx { id: 1 }
    errdefer { let _ = tx.close() }
    if flag {
        let _ = tx.close()
        return Err(1)
    }
    Ok(tx.close())
}
"#,
        "E0407",
    );

    // Control 3: plain struct without `Drop` carries no effects in its contract.
    let (hir, check, diags) = check_src(
        r#"
struct Plain { x: i32, y: i64 }
fn use_plain(x: i32) -> i64 {
    let p = Plain { x, y: 7i64 }
    p.y
}
"#,
    );
    assert!(error_codes(&diags).is_empty(), "unexpected errors: {diags:#?}");
    let contracts = infer_hir_contracts_with_check(&hir, &check);
    let c = contracts
        .values()
        .find(|c| c.function == "use_plain")
        .expect("use_plain contract");
    assert!(
        c.effects.is_empty(),
        "plain type must have zero cleanup effects, got {:?}",
        c.effects
    );
}

#[test]
fn d07_nonlinear_errdefer_double_move_rejected() {
    assert_err(
        "errdefer_then_consume_and_err",
        r#"
fn consume(take s: String) -> usize { s.len() }
fn f(flag: bool) -> Result<usize, i32> {
    let s = String.from("hi")
    errdefer { let _ = consume(s) }
    let n = consume(s)
    if flag { return Err(1) }
    Ok(n)
}
"#,
        "E0407",
    );

    assert_err(
        "two_errdefers_consuming_same_string",
        r#"
fn consume(take s: String) -> usize { s.len() }
fn f(flag: bool) -> Result<usize, i32> {
    let s = String.from("hi")
    errdefer { let _ = consume(s) }
    errdefer { let _ = consume(s) }
    if flag { return Err(1) }
    Ok(0usize)
}
"#,
        "E0407",
    );
}

#[test]
fn d07_user_drop_effects_and_contracts() {
    let bad_pub = r#"
trait Drop {
    fn drop(mut self)
}
struct FileGuard { fd: i32 }
impl Drop for FileGuard {
    fn drop(mut self) uses { Fs } {
        let _ = Fs.exists("/tmp/d07_check_only")
        self.fd = -1
    }
}
pub fn missing_fs_cap() {
    let _g = FileGuard { fd: 3 }
}
"#;
    assert_err("pub_fn_missing_drop_cap", bad_pub, "E0315");

    let good = r#"
trait Drop {
    fn drop(mut self)
}
struct FileGuard { fd: i32 }
impl Drop for FileGuard {
    fn drop(mut self) uses { Fs } {
        let _ = Fs.exists("/tmp/d07_check_only")
        self.fd = -1
    }
}
fn private_user() {
    let _g = FileGuard { fd: 3 }
}
pub fn public_user() uses { Fs } {
    private_user()
}
"#;
    let (hir, check, diags) = check_src(good);
    assert!(error_codes(&diags).is_empty(), "expected OK, got: {diags:#?}");
    let contracts = infer_hir_contracts_with_check(&hir, &check);
    let priv_c = contracts
        .values()
        .find(|c| c.function == "private_user")
        .expect("private_user contract");
    assert!(
        priv_c.effects.iter().any(|f| f.value == "Fs"),
        "expected Fs effect inferred from FileGuard::drop, got {:?}",
        priv_c.effects
    );
}

#[test]
fn d07_user_drop_safety_rules() {
    assert_err(
        "copy_and_drop_rejected",
        r#"
trait Drop { fn drop(mut self) }
@copy struct Bad { x: i32 }
impl Drop for Bad {
    fn drop(mut self) { self.x = 0 }
}
"#,
        "E0320",
    );

    assert_err(
        "linear_and_drop_rejected",
        r#"
trait Drop { fn drop(mut self) }
@linear struct BadLin { x: i32 }
impl Drop for BadLin {
    fn drop(mut self) { self.x = 0 }
}
"#,
        "E0320",
    );

    assert_err(
        "explicit_drop_call_rejected",
        r#"
trait Drop { fn drop(mut self) }
struct Guard { id: i32 }
impl Drop for Guard {
    fn drop(mut self) { self.id = -1 }
}
fn f() {
    let mut g = Guard { id: 1 }
    g.drop()
}
"#,
        "E0320",
    );

    assert_err(
        "move_out_of_drop_struct_rejected",
        r#"
trait Drop { fn drop(mut self) }
struct Named { label: String }
impl Drop for Named {
    fn drop(mut self) { let _ = self.label.len() }
}
fn take_str(take s: String) -> usize { s.len() }
fn f() -> usize {
    let n = Named { label: String.from("hi") }
    take_str(n.label)
}
"#,
        "E0320",
    );

    assert_err(
        "drop_wrong_receiver_mode_rejected",
        r#"
trait Drop { fn drop(mut self) }
struct Bad { id: i32 }
impl Drop for Bad {
    fn drop(take self) { let _ = self.id }
}
"#,
        "E0320",
    );

    assert_err(
        "drop_non_unit_return_rejected",
        r#"
trait Drop { fn drop(mut self) }
struct Bad { id: i32 }
impl Drop for Bad {
    fn drop(mut self) -> i32 { self.id }
}
"#,
        "E0320",
    );

    assert_ok(
        "non_drop_pair_can_move_drop_field",
        r#"
trait Drop { fn drop(mut self) }
struct Guard { id: i32 }
impl Drop for Guard {
    fn drop(mut self) { self.id = -1 }
}
struct Pair { a: Guard, b: Guard }
fn take_guard(take g: Guard) -> i32 { g.id }
fn f() -> i32 {
    let p = Pair { a: Guard { id: 1 }, b: Guard { id: 2 } }
    take_guard(p.a)
}
"#,
    );

    assert_err(
        "duplicate_drop_impl_rejected",
        r#"
trait Drop { fn drop(mut self) }
struct Dup { id: i32 }
impl Drop for Dup { fn drop(mut self) { self.id = 0 } }
impl Drop for Dup { fn drop(mut self) { self.id = 1 } }
"#,
        "E0317",
    );

    assert_err(
        "drop_try_escape_rejected",
        r#"
trait Drop { fn drop(mut self) }
fn may_fail() -> Result<i32, i32> { Err(1) }
struct Bad { id: i32 }
impl Drop for Bad {
    fn drop(mut self) {
        let _ = may_fail()?
        self.id = 0
    }
}
"#,
        "E0320",
    );

    assert_err(
        "drop_extra_method_rejected",
        r#"
trait Drop { fn drop(mut self) }
struct Bad { id: i32 }
impl Drop for Bad {
    fn drop(mut self) { self.id = 0 }
    fn extra(mut self) { self.id = 1 }
}
"#,
        "E0320",
    );

    assert_err(
        "real_time_rejects_blocking_drop",
        r#"
trait Drop { fn drop(mut self) }
@worker_blocking
fn close_blocking(fd: i32) { let _ = fd }
struct BlockingGuard { fd: i32 }
impl Drop for BlockingGuard {
    fn drop(mut self) { close_blocking(self.fd) }
}
@real_time
fn tick() {
    let _g = BlockingGuard { fd: 3 }
}
"#,
        "E_BLOCKING_IN_REAL_TIME",
    );

    assert_ok(
        "enum_and_generic_drop_valid",
        r#"
trait Drop { fn drop(mut self) }
enum Handle { Open(i32), Closed }
impl Drop for Handle {
    fn drop(mut self) { self = Handle.Closed }
}
struct Wrap<T> { val: T }
impl<T> Drop for Wrap<T> {
    fn drop(mut self) {}
}
fn use_both() {
    let _h = Handle.Open(7)
    let _w = Wrap { val: 42 }
}
"#,
    );

    assert_err(
        "match_destructure_drop_enum_rejected",
        r#"
trait Drop { fn drop(mut self) }
struct Named { label: String }
impl Drop for Named {
    fn drop(mut self) { let _ = self.label.len() }
}
fn f() -> usize {
    let n = Named { label: String.from("hi") }
    match n {
        Named { label } => label.len(),
    }
}
"#,
        "E0320",
    );
}

#[test]
fn d07_round2_trait_name_generic_drop_and_check_gaps() {
    // Defect #6: user trait ending in `__Drop` must not be hijacked as `Drop`.
    assert_ok(
        "user_trait_ending_in_dunder_drop",
        r#"
trait Water__Drop { fn drip(self) -> i32 }
@copy struct Rain { n: i32 }
impl Water__Drop for Rain {
    fn drip(self) -> i32 { self.n }
}
pub fn use_rain() -> i32 {
    let r = Rain { n: 7 }
    r.drip()
}
"#,
    );

    // Defect #7: specialized `impl Drop for Wrap<i32>` must be rejected with E0320
    // and must not leak its Console capability onto `Wrap<String>`.
    let (_, _, spec_diags) = check_src(
        r#"
trait Drop { fn drop(mut self) }
struct Wrap<T> { val: T }
impl Drop for Wrap<i32> {
    fn drop(mut self) uses { Console } { println(self.val) }
}
pub fn pure_wrap_str() {
    let _w = Wrap { val: String.from("hi") }
}
"#,
    );
    let spec_codes = error_codes(&spec_diags);
    assert!(
        spec_codes.contains(&"E0320"),
        "expected E0320 for specialized impl Drop, got {spec_codes:?}"
    );
    assert!(
        !spec_codes.contains(&"E0315"),
        "specialized impl Drop must not pollute Wrap<String> with E0315, got {spec_codes:?}"
    );

    assert_err(
        "repeated_type_param_drop_rejected",
        r#"
trait Drop { fn drop(mut self) }
struct Pair<A, B> { a: A, b: B }
impl<T> Drop for Pair<T, T> {
    fn drop(mut self) {}
}
"#,
        "E0320",
    );

    // Defect #8: nested destructuring move-out and EnumShorthand payload move-out.
    assert_err(
        "nested_tuple_destructure_drop_rejected",
        r#"
trait Drop { fn drop(mut self) }
struct Owned { tag: String }
impl Drop for Owned {
    fn drop(mut self) { let _ = self.tag.len() }
}
fn f() -> usize {
    let pair = (Owned { tag: String.from("a") }, 1i32)
    let (Owned { tag }, _) = pair
    tag.len()
}
"#,
        "E0320",
    );

    assert_err(
        "nested_ok_destructure_drop_rejected",
        r#"
trait Drop { fn drop(mut self) }
struct Owned { tag: String }
impl Drop for Owned {
    fn drop(mut self) { let _ = self.tag.len() }
}
fn f(r: Result<Owned, i32>) -> usize {
    match r {
        Ok(Owned { tag }) => tag.len(),
        Err(_) => 0usize,
    }
}
"#,
        "E0320",
    );

    assert_err(
        "enum_shorthand_destructure_drop_rejected",
        r#"
trait Drop { fn drop(mut self) }
enum Boxed { Full(String), Empty }
impl Drop for Boxed {
    fn drop(mut self) {}
}
fn f() -> usize {
    let b = Boxed.Full(String.from("a"))
    match b {
        .Full(s) => s.len(),
        .Empty => 0usize,
    }
}
"#,
        "E0320",
    );

    // Defect #8: partial field move inside `errdefer` caught at `slime-check`.
    assert_err(
        "errdefer_partial_move_rejected_in_check",
        r#"
struct Inner { id: i32 }
struct Outer { a: Inner, b: Inner }
fn sink(take x: Inner) { let _ = x.id }
fn f() -> Result<Outer, i32> {
    let o = Outer { a: Inner { id: 1 }, b: Inner { id: 2 } }
    errdefer { sink(o.a) }
    Ok(o)
}
"#,
        "E0407",
    );

    // Defect #8: `reject_try_expr` and `scan_hir_expr_drops` cover `ArrayRepeat`.
    assert_err(
        "drop_try_inside_array_repeat_rejected",
        r#"
trait Drop { fn drop(mut self) }
fn may_fail() -> Result<i32, i32> { Err(1) }
struct Bad { id: i32 }
impl Drop for Bad {
    fn drop(mut self) {
        let _arr = [may_fail()?; 2]
        self.id = 0
    }
}
"#,
        "E0320",
    );

    assert_err(
        "drop_cap_inside_array_repeat_checked",
        r#"
trait Drop { fn drop(mut self) }
struct Guard { id: i32 }
impl Drop for Guard {
    fn drop(mut self) uses { Console } { println(self.id) }
}
pub fn missing_cap() {
    let _arr = [Guard { id: 1 }; 2]
}
"#,
        "E0315",
    );
}
