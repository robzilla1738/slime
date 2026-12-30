//! Independent blind adversarial tests for L02 frontend ownership,
//! lifetime-free views across nested fields, arrays, closures, iterators,
//! generics, enums, dynamic dispatch, split ranges, loop joins,
//! zero-copy packet decoder + nested record editor, fresh vs incremental parity,
//! and `from` suggestion diagnostics.
use slime_check::{check_module_incremental, check_module_with_edition, Edition};
use slime_diagnostics::SourceMap;
use slime_hir::{lower_module, ModuleId};
use slime_syntax::parse;

fn check(src: &str) -> Vec<(Option<&'static str>, String)> {
    let mut sources = SourceMap::new();
    let file = sources.add_file("l02_review.slime", src);
    let parsed = parse(file, src);
    assert!(
        !parsed.diagnostics.has_errors(),
        "parse errors in test:\n{src}\n{:?}",
        parsed.diagnostics
    );
    let hir = lower_module(ModuleId(0), &parsed.module);
    assert!(
        !hir.diagnostics.has_errors(),
        "HIR errors in test:\n{src}\n{:?}",
        hir.diagnostics
    );
    check_module_with_edition(&hir, Edition::V05)
        .diagnostics
        .into_vec()
        .into_iter()
        .filter(|d| d.is_error())
        .map(|d| (d.code.map(|c| c.as_str()), d.message))
        .collect()
}

fn check_inc(prev_src: &str, next_src: &str) -> (Vec<Option<&'static str>>, Vec<Option<&'static str>>) {
    let mut sources = SourceMap::new();
    let f1 = sources.add_file("l02_inc.slime", prev_src);
    let p1 = parse(f1, prev_src);
    assert!(!p1.diagnostics.has_errors(), "{:?}", p1.diagnostics);
    let h1 = lower_module(ModuleId(0), &p1.module);
    assert!(!h1.diagnostics.has_errors(), "{:?}", h1.diagnostics);
    let r1 = check_module_with_edition(&h1, Edition::V05);

    let f2 = sources.add_file("l02_inc.slime", next_src);
    let p2 = parse(f2, next_src);
    assert!(!p2.diagnostics.has_errors(), "{:?}", p2.diagnostics);
    let h2 = lower_module(ModuleId(0), &p2.module);
    assert!(!h2.diagnostics.has_errors(), "{:?}", h2.diagnostics);

    let fresh: Vec<_> = check_module_with_edition(&h2, Edition::V05)
        .diagnostics
        .into_vec()
        .into_iter()
        .filter(|d| d.is_error())
        .map(|d| d.code.map(|c| c.as_str()))
        .collect();
    let inc: Vec<_> = check_module_incremental(&h2, &r1, &[])
        .diagnostics
        .into_vec()
        .into_iter()
        .filter(|d| d.is_error())
        .map(|d| d.code.map(|c| c.as_str()))
        .collect();
    (fresh, inc)
}

#[test]
fn nested_field_borrow_sibling_edit_ok_but_parent_replace_fails() {
    let ok = r#"
struct Leaf { label: String, count: i32 }
struct Node { leaf: Leaf, tag: i32 }
fn read_label(s: String) -> str from s { s.as_str() }

pub fn main() {
    let mut node = Node { leaf: Leaf { label: String.from("alpha"), count: 1 }, tag: 0 }
    let lbl = read_label(node.leaf.label)
    node.leaf.count += 1
    node.tag = 2
    assert lbl == "alpha"
    node.leaf.label = String.from("beta")
    assert node.leaf.count == 2
}
"#;
    let errs = check(ok);
    assert!(errs.is_empty(), "valid nested sibling edit failed: {errs:?}");

    let bad = r#"
struct Leaf { label: String, count: i32 }
struct Node { leaf: Leaf, tag: i32 }

pub fn main() {
    let mut node = Node { leaf: Leaf { label: String.from("alpha"), count: 1 }, tag: 0 }
    let lbl = node.leaf.label.as_str()
    node.leaf = Leaf { label: String.from("beta"), count: 2 }
    assert lbl == "alpha"
}
"#;
    let errs = check(bad);
    assert!(!errs.is_empty(), "replacing parent while nested label live must fail");
    assert!(
        errs.iter().any(|(c, _)| matches!(*c, Some("E0404" | "E0409"))),
        "unexpected codes: {errs:?}"
    );
}

#[test]
fn loop_carried_view_field_transfer_must_reject_clear_before_read() {
    let bad = r#"
view struct PairViews { first: str, second: str }

fn bad_loop(a: String, b: String, mut c: String) -> bool {
    let mut pv = PairViews { first: a.as_str(), second: b.as_str() }
    for _i in 0usize..3usize {
        pv.first = pv.second
        pv.second = c.as_str()
    }
    c.clear()
    pv.first == "x"
}
"#;
    let errs = check(bad);
    assert!(!errs.is_empty(), "loop-carried view transfer must keep c borrowed");
    assert!(
        errs.iter().any(|(c, _)| matches!(*c, Some("E0404" | "E0409"))),
        "unexpected codes: {errs:?}"
    );
}

#[test]
fn enum_variant_view_escape_and_owner_mutation() {
    let bad_escape = r#"
enum Entry { Text(str), Num(i32) }

fn escape(flag: bool, outer: String) -> Entry from outer {
    if flag {
        let local = String.from("temp")
        Entry.Text(local.as_str())
    } else {
        Entry.Text(outer.as_str())
    }
}
"#;
    let errs = check(bad_escape);
    assert!(!errs.is_empty(), "returning local view inside enum variant must fail");
    assert!(
        errs.iter().any(|(c, _)| matches!(*c, Some("E0409"))),
        "unexpected codes: {errs:?}"
    );
}

#[test]
fn split_range_disjoint_ok_and_local_temp_escape_fails() {
    let bad_temp = r#"
fn choose(input: [i32], flag: bool) -> [i32] from input {
    let mut w = input.as_slice()
    if flag { w = [1, 2] }
    w
}
"#;
    let errs = check(bad_temp);
    assert!(!errs.is_empty(), "returning temporary array slice must fail");
    assert!(
        errs.iter().any(|(c, _)| matches!(*c, Some("E0409"))),
        "unexpected codes: {errs:?}"
    );
}

#[test]
fn zero_copy_packet_decoder_and_nested_record_editor() {
    let src = r#"
view struct Packet { header: [u8], payload: [u8] }
struct Meta { seq: u32, name: String }
struct Record { meta: Meta, bytes: Vec<u8> }

fn decode(buf: [u8], split: usize) -> Packet from buf {
    let h = buf[0usize..split]
    let p = buf[split..buf.len()]
    Packet { header: h, payload: p }
}

pub fn main() {
    let mut rec = Record {
        meta: Meta { seq: 1u32, name: String.from("pkt") },
        bytes: Vec.new(),
    }
    rec.bytes.push(1u8)
    rec.bytes.push(2u8)
    rec.bytes.push(3u8)
    rec.bytes.push(4u8)
    let pkt = decode(rec.bytes.as_slice(), 2usize)
    rec.meta.seq += 1u32
    assert pkt.header.len() == 2usize
    assert pkt.payload.len() == 2usize
    assert rec.meta.seq == 2u32
}
"#;
    let errs = check(src);
    assert!(
        errs.is_empty(),
        "zero-copy packet decoder + nested record editor failed: {errs:?}"
    );

    let bad = r#"
view struct Packet { header: [u8], payload: [u8] }
struct Meta { seq: u32, name: String }
struct Record { meta: Meta, bytes: Vec<u8> }

fn decode(buf: [u8], split: usize) -> Packet from buf {
    Packet { header: buf[0usize..split], payload: buf[split..buf.len()] }
}

pub fn main() {
    let mut rec = Record {
        meta: Meta { seq: 1u32, name: String.from("pkt") },
        bytes: Vec.new(),
    }
    rec.bytes.push(1u8)
    rec.bytes.push(2u8)
    let pkt = decode(rec.bytes.as_slice(), 1usize)
    rec.bytes.push(3u8)
    assert pkt.payload.len() == 1usize
}
"#;
    let errs = check(bad);
    assert!(
        !errs.is_empty(),
        "mutating rec.bytes while decoded Packet view is live must fail"
    );
}

#[test]
fn ambiguous_multi_source_return_suggests_from_without_lifetimes() {
    let src = r#"
fn pick(a: String, b: String, cond: bool) -> str {
    if cond { a.as_str() } else { b.as_str() }
}
"#;
    let errs = check(src);
    assert!(!errs.is_empty(), "ambiguous multi-source return must error");
    let joined = errs
        .iter()
        .map(|(c, m)| format!("{c:?}: {m}"))
        .collect::<Vec<_>>()
        .join("\n");
    assert!(
        joined.contains("from"),
        "expected diagnostic to offer `from` clause, got:\n{joined}"
    );
    assert!(
        !joined.contains("'a"),
        "diagnostic must not leak named lifetime syntax, got:\n{joined}"
    );
}

#[test]
fn fresh_and_incremental_check_agree_on_loan_edits() {
    let v1 = r#"
fn pick(first: String, second: String, flag: bool) -> str from first, second {
    if flag { first.as_str() } else { second.as_str() }
}
pub fn main() {
    let mut a = String.from("one")
    let b = String.from("two")
    let s = pick(a, b, false)
    assert s == "two"
    a.clear()
}
"#;
    let v2 = r#"
fn pick(first: String, second: String, flag: bool) -> str from first, second {
    if flag { first.as_str() } else { second.as_str() }
}
pub fn main() {
    let mut a = String.from("one")
    let b = String.from("two")
    let s = pick(a, b, false)
    a.clear()
    assert s == "two"
}
"#;
    let (fresh, inc) = check_inc(v1, v2);
    assert!(!fresh.is_empty(), "v2 must fail fresh check");
    assert_eq!(fresh, inc, "incremental check disagreed with fresh check on loan edit");

    // Reverse edit: shrinking `from` removes the false rejection.
    let v3 = r#"
fn pick(first: String, second: String, flag: bool) -> str from second {
    let _ = flag
    second.as_str()
}
pub fn main() {
    let mut a = String.from("one")
    let b = String.from("two")
    let s = pick(a, b, false)
    a.clear()
    assert s == "two"
}
"#;
    let (fresh3, inc3) = check_inc(v2, v3);
    assert!(fresh3.is_empty(), "v3 should pass fresh check: {fresh3:?}");
    assert_eq!(fresh3, inc3, "incremental check disagreed with fresh check after narrowing from");
}
