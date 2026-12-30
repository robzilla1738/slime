//! L02 proof-first tests for lifetime-free views across tagged variants,
//! regular/generic structs, generic functions, dynamic dispatch, closures,
//! iterators, exact `from` suggestions, and fresh vs incremental parity.

use slime_check::{
    check_module, check_module_incremental, check_module_with_edition, Edition,
};
use slime_diagnostics::{Diagnostic, SourceMap};
use slime_hir::{lower_module, HirModule, ModuleId};
use slime_syntax::parse;

fn lower(src: &str) -> HirModule {
    let mut sources = SourceMap::new();
    let file = sources.add_file("l02.slime", src);
    let parsed = parse(file, src);
    assert!(
        !parsed.diagnostics.has_errors(),
        "parse errors:\n{src}\n{:?}",
        parsed.diagnostics
    );
    let hir = lower_module(ModuleId(0), &parsed.module);
    assert!(
        !hir.diagnostics.has_errors(),
        "HIR errors:\n{src}\n{:?}",
        hir.diagnostics
    );
    hir
}

fn check_errors(src: &str) -> Vec<Diagnostic> {
    let hir = lower(src);
    check_module_with_edition(&hir, Edition::V05)
        .diagnostics
        .into_vec()
        .into_iter()
        .filter(|d| d.is_error())
        .collect()
}

fn assert_ok(src: &str, label: &str) {
    let errs = check_errors(src);
    assert!(
        errs.is_empty(),
        "case `{label}` expected clean check:\n{src}\ngot: {errs:?}"
    );
}

fn assert_err(src: &str, expected_code: &str, label: &str) {
    let errs = check_errors(src);
    assert!(
        errs.iter()
            .any(|d| d.code.map(|c| c.as_str()) == Some(expected_code)),
        "case `{label}` expected {expected_code}:\n{src}\ngot: {errs:?}"
    );
}

#[test]
fn tagged_variant_holding_views_prevents_escape_and_owner_mutation() {
    // Tuple enum variant with borrowed `str`
    assert_err(
        r#"
enum Token { Word(str), Num(i32) }
fn bad() -> Token {
    let s = String.from("alpha")
    Token.Word(s.as_str())
}
"#,
        "E0409",
        "enum tuple variant escaping local str",
    );
    assert_ok(
        r#"
enum Token { Word(str), Num(i32) }
fn ok(s: str) -> Token {
    Token.Word(s)
}
"#,
        "enum tuple variant borrowing param str",
    );
    // Struct enum variant with borrowed `str`
    assert_err(
        r#"
enum Entry { Text { body: str }, Empty }
fn bad() -> Entry {
    let s = String.from("beta")
    Entry.Text { body: s.as_str() }
}
"#,
        "E0409",
        "enum struct variant escaping local str",
    );
    // Mutating owner while tagged variant is live
    assert_err(
        r#"
enum Token { Word(str), Num(i32) }
fn bad() {
    let mut s = String.from("gamma")
    let t = Token.Word(s.as_str())
    s.clear()
    match t {
        Token.Word(w) => println(w),
        Token.Num(_) => {},
    }
}
"#,
        "E0404",
        "mutating owner while enum tuple variant holds view",
    );
    // Mut view inside enum escalation check
    assert_err(
        r#"
struct Cell { val: i32 }
enum MaybeMut { Some(mut Cell), None }
fn bad(c: Cell) -> MaybeMut {
    MaybeMut.Some(c)
}
"#,
        "E0405",
        "escalating read-only param into enum holding mut view",
    );
}

#[test]
fn regular_and_generic_structs_holding_views_track_stored_loans() {
    assert_err(
        r#"
struct Wrap<T> { item: T }
fn put(mut w: Wrap<str>, v: str) {
    w.item = v
}
fn bad() {
    let mut s = String.from("secret")
    let mut w = Wrap { item: "init" }
    put(mut w, s.as_str())
    s.clear()
    println(w.item)
}
"#,
        "E0404",
        "storing view into generic non-view struct via helper",
    );
    assert_ok(
        r#"
struct Wrap<T> { item: T }
fn put(mut w: Wrap<str>, v: str) {
    w.item = v
}
fn ok() {
    let mut s = String.from("secret")
    let mut w = Wrap { item: "init" }
    put(mut w, s.as_str())
    println(w.item)
    s.clear()
}
"#,
        "generic non-view struct loan released after last use",
    );
    assert_err(
        r#"
view struct Pair { first: str, second: str }
fn bad() {
    let mut a = String.from("one")
    let mut b = String.from("two")
    let mut p = Pair { first: a.as_str(), second: b.as_str() }
    p.first = b.as_str()
    b.clear()
    println(p.first)
}
"#,
        "E0404",
        "non-view struct field reassignment tracks new owner",
    );
    assert_ok(
        r#"
view struct Pair { first: str, second: str }
fn ok() {
    let mut a = String.from("one")
    let mut b = String.from("two")
    let mut p = Pair { first: a.as_str(), second: b.as_str() }
    p.first = b.as_str()
    a.clear()
    println(p.first)
}
"#,
        "non-view struct field reassignment retires overwritten slot",
    );
}

#[test]
fn generic_forwarding_functions_propagate_view_loans() {
    assert_err(
        r#"
fn id<T>(x: T) -> T { x }
fn bad() -> str {
    let s = String.from("local")
    id(s.as_str())
}
"#,
        "E0409",
        "generic id escaping local str",
    );
    assert_err(
        r#"
fn id<T>(x: T) -> T { x }
fn bad() {
    let mut s = String.from("local")
    let v = id(s.as_str())
    s.clear()
    println(v)
}
"#,
        "E0404",
        "mutating owner while generic id result is live",
    );
    assert_ok(
        r#"
fn id<T>(x: T) -> T { x }
fn ok(a: str) -> str {
    id(a)
}
"#,
        "generic id returning param str",
    );
    assert_err(
        r#"
fn pick<T>(flag: bool, a: T, b: T) -> T {
    if flag { a } else { b }
}
fn bad(a: str, flag: bool) -> str from a {
    let local = String.from("nope")
    pick(flag, a, local.as_str())
}
"#,
        "E0409",
        "generic pick escaping local in second arm",
    );
    assert_err(
        r#"
fn wrap_opt<T>(x: T) -> Option<T> { Some(x) }
fn bad() -> Option<str> {
    let local = String.from("nope")
    wrap_opt(local.as_str())
}
"#,
        "E0409",
        "generic wrap_opt escaping local str",
    );
}

#[test]
fn dynamic_dispatch_methods_keep_receiver_loans_live() {
    assert_err(
        r#"
trait Reader {
    fn text(self) -> str
}
struct Doc { body: String }
impl Reader for Doc {
    fn text(self) -> str { self.body.as_str() }
}
fn bad() {
    let mut b: Box<dyn Reader> = Box.new(Doc { body: String.from("hello") })
    let t = b.text()
    b = Box.new(Doc { body: String.from("other") })
    println(t)
}
"#,
        "E0404",
        "reassigning Box<dyn Reader> while returned str is live",
    );
    assert_err(
        r#"
trait Reader {
    fn text(self) -> str
}
struct Doc { body: String }
impl Reader for Doc {
    fn text(self) -> str { self.body.as_str() }
}
fn bad() -> str {
    let b: Box<dyn Reader> = Box.new(Doc { body: String.from("hello") })
    b.text()
}
"#,
        "E0409",
        "returning str from local Box<dyn Reader>",
    );
    assert_err(
        r#"
trait Reader {
    fn text(self) -> str
}
struct Doc { body: String }
impl Reader for Doc {
    fn text(self) -> str { self.body.as_str() }
}
fn bad() {
    let mut doc = Doc { body: String.from("hello") }
    let d: dyn Reader = doc
    doc.body.clear()
    println(d.text())
}
"#,
        "E0404",
        "mutating doc while dyn Reader borrows it",
    );
}

#[test]
fn ambiguous_signature_suggests_exact_from_parameters() {
    let src = r#"
fn pick_first(a: str, b: str, c: str) -> str {
    a
}
"#;
    let errs = check_errors(src);
    let e = errs
        .iter()
        .find(|d| d.code.map(|c| c.as_str()) == Some("E0409"))
        .unwrap_or_else(|| panic!("expected E0409, got {errs:?}"));
    let helps = e.helps.join("\n");
    assert!(
        helps.contains("from a") && !helps.contains("from a, b"),
        "expected exact `from a` suggestion, got helps:\n{helps}"
    );

    let src2 = r#"
fn pick_ac(a: str, b: str, c: str, flag: bool) -> str {
    if flag { a } else { c }
}
"#;
    let errs2 = check_errors(src2);
    let e2 = errs2
        .iter()
        .find(|d| d.code.map(|c| c.as_str()) == Some("E0409"))
        .unwrap_or_else(|| panic!("expected E0409, got {errs2:?}"));
    let helps2 = e2.helps.join("\n");
    assert!(
        helps2.contains("from a, c") && !helps2.contains("from a, b, c"),
        "expected exact `from a, c` suggestion, got helps:\n{helps2}"
    );
}

#[test]
fn fresh_and_incremental_check_agree_on_packet_decoder_and_editor() {
    let base = r#"
view struct Header { tag: str, payload: [u8] }
enum Frame { Data(Header), Empty }
struct Field { label: String, count: i32 }
struct Record { primary: Field, backup: Field }

fn decode_frame(buf: [u8], tag_text: str) -> Frame from buf, tag_text {
    if buf.len() < 2usize {
        return Frame.Empty
    }
    Frame.Data(Header { tag: tag_text, payload: buf[2usize..buf.len()] })
}

fn edit_record(mut rec: Record, delta: i32) {
    let p = rec.primary
    let b = rec.backup
    let _ = p.label.as_str()
    rec.backup.count = b.count + delta
}

fn driver(buf: [u8]) -> usize {
    let f = decode_frame(buf, "hdr")
    match f {
        Frame.Data(h) => h.payload.len(),
        Frame.Empty => 0usize,
    }
}
"#;
    let hir1 = lower(base);
    let res1 = check_module(&hir1);
    assert!(!res1.diagnostics.has_errors(), "{:?}", res1.diagnostics);

    // Edit only `driver` body with identical length comment to test incremental check.
    let edited = base.replace("Frame.Empty => 0usize,", "Frame.Empty => 1usize,");
    let hir2 = lower(&edited);
    let fresh = check_module(&hir2);
    let reusable: Vec<_> = hir1
        .fns
        .iter()
        .filter(|(_, f)| f.name != "driver")
        .map(|(&id, f)| {
            let new_f = &hir2.fns[&id];
            (id, f.node_ids.clone(), new_f.node_ids.clone())
        })
        .collect();
    let inc = check_module_incremental(&hir2, &res1, &reusable);
    assert_eq!(inc.diagnostics, fresh.diagnostics);
}
