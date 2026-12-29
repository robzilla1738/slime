//! R03: typed storage and transfer tracking for borrowed text.
//! Every unsafe stored-view case has a valid twin that must still check.

use slime_check::check_module;
use slime_diagnostics::SourceMap;
use slime_hir::{lower_module, ModuleId};
use slime_syntax::parse;

const DECLS: &str = r#"
struct R { name: String }
view struct Holder { text: str }
view struct Pair { first: str, second: str }
fn consume(take value: String) {}
"#;

fn check_errors(src: &str) -> Vec<(Option<&'static str>, String)> {
    let mut sources = SourceMap::new();
    let file = sources.add_file("borrowed.slime", src);
    let parsed = parse(file, src);
    assert!(
        !parsed.diagnostics.has_errors(),
        "unexpected parse errors:\n{src}\n{:?}",
        parsed.diagnostics
    );
    let hir = lower_module(ModuleId(0), &parsed.module);
    assert!(
        !hir.diagnostics.has_errors(),
        "unexpected HIR errors:\n{src}\n{:?}",
        hir.diagnostics
    );
    check_module(&hir)
        .diagnostics
        .into_vec()
        .into_iter()
        .filter(|d| d.is_error())
        .map(|d| (d.code.map(|c| c.as_str()), d.message))
        .collect()
}

fn assert_rejected(label: &str, src: &str) {
    let errs = check_errors(src);
    assert!(
        !errs.is_empty(),
        "R03 unsafe case `{label}` was accepted:\n{src}"
    );
    assert!(
        errs.iter().any(|(code, message)| {
            matches!(*code, Some("E0404" | "E0421" | "E_ALIAS_CONFLICT"))
                || (label == "escaping_closure_view"
                    && matches!(*code, Some("E0409"))
                    && message.contains("cannot escape"))
        }),
        "R03 unsafe case `{label}` failed without a conflict diagnostic: {errs:?}\n{src}"
    );
}

fn assert_clean(label: &str, src: &str) {
    let errs = check_errors(src);
    assert!(
        errs.is_empty(),
        "R03 valid twin `{label}` was rejected: {errs:?}\n{src}"
    );
}

#[test]
fn check_only_fixtures_are_refused() {
    for name in ["loop.slime", "entry.slime", "insert.slime"] {
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../docs/v0.1.0/evidence/0.0.10/check-only")
            .join(name);
        let src = std::fs::read_to_string(&path)
            .unwrap_or_else(|e| panic!("read {}: {e}", path.display()));
        let errs = check_errors(&src);
        assert!(
            !errs.is_empty(),
            "check-only fixture {name} must be refused, not accepted"
        );
    }
}

#[test]
fn stored_views_reject_mutation_of_their_owner() {
    let cases: &[(&str, &str)] = &[
        (
            "vec_insert",
            r#"
fn bad() {
    let mut s = String.from("alpha beta")
    let mut v: Vec<str> = Vec.new()
    v.insert(0usize, s.as_str())
    s.clear()
    println(v[0])
}"#,
        ),
        (
            "vec_index_assign",
            r#"
fn bad() {
    let mut s = String.from("alpha beta")
    let mut v: Vec<str> = Vec.new()
    v.push("static")
    v[0usize] = s.as_str()
    s.clear()
    println(v[0])
}"#,
        ),
        (
            "vec_extend",
            r#"
fn bad() {
    let mut s = String.from("alpha beta")
    let parts: Vec<str> = [s.as_str()]
    let mut v: Vec<str> = Vec.new()
    v.extend(parts)
    s.clear()
    println(v[0])
}"#,
        ),
        (
            "vec_slice_into_inner",
            r#"
fn bad() {
    let mut s = String.from("alpha beta")
    let mut outer: Vec<Vec<str>> = Vec.new()
    let inner: Vec<str> = [s.as_str()]
    outer.push(inner)
    s.clear()
    println(outer[0][0])
}"#,
        ),
        (
            "vec_tuple_row",
            r#"
fn bad() {
    let mut s = String.from("alpha beta")
    let mut rows: Vec<(str, i32)> = Vec.new()
    rows.push((s.as_str(), 1))
    s.clear()
    println(rows[0].0)
}"#,
        ),
        (
            "vec_view_struct_row",
            r#"
fn bad() {
    let mut s = String.from("alpha beta")
    let mut rows: Vec<Pair> = Vec.new()
    rows.push(Pair { first: s.as_str(), second: "x" })
    s.clear()
    println(rows[0].first)
}"#,
        ),
        (
            "map_insert_value",
            r#"
fn bad() {
    let mut s = String.from("alpha beta")
    let mut m: Map<i32, str> = Map.new()
    m.insert(1, s.as_str())
    s.clear()
    println(m[1])
}"#,
        ),
        (
            "map_insert_key",
            r#"
fn bad() {
    let mut s = String.from("alpha beta")
    let mut m: Map<str, i32> = Map.new()
    m.insert(s.as_str(), 1)
    s.clear()
    println(m.len())
}"#,
        ),
        (
            "map_index_assign_value",
            r#"
fn bad() {
    let mut s = String.from("alpha beta")
    let mut m: Map<i32, str> = Map.new()
    m.insert(1, "static")
    m[1] = s.as_str()
    s.clear()
    println(m[1])
}"#,
        ),
        (
            "map_entry_or_insert_view",
            r#"
fn bad() {
    let mut s = String.from("alpha beta")
    let mut m: Map<i32, str> = Map.new()
    let e = m.entry(1).or_insert(s.as_str())
    s.clear()
    println(m[1])
    let _ = e.len()
}"#,
        ),
        (
            "map_entry_or_insert_with_view",
            r#"
fn bad() {
    let mut s = String.from("alpha beta")
    let mut m: Map<i32, str> = Map.new()
    m.entry(1).or_insert_with(|| s.as_str())
    s.clear()
    println(m[1])
}"#,
        ),
        (
            "map_entry_local_view",
            r#"
fn bad() {
    let mut s = String.from("alpha beta")
    let mut m: Map<i32, str> = Map.new()
    let mut e = m.entry(1)
    e.or_insert(s.as_str())
    s.clear()
    println(m[1])
}"#,
        ),
        (
            "helper_vec_store",
            r#"
fn stash(mut out: Vec<str>, value: str) {
    out.push(value)
}
fn bad() {
    let mut s = String.from("alpha beta")
    let mut v: Vec<str> = Vec.new()
    stash(mut v, s.as_str())
    s.clear()
    println(v[0])
}"#,
        ),
        (
            "helper_map_store",
            r#"
fn stash(mut out: Map<i32, str>, value: str) {
    out.insert(1, value)
}
fn bad() {
    let mut s = String.from("alpha beta")
    let mut m: Map<i32, str> = Map.new()
    stash(mut m, s.as_str())
    s.clear()
    println(m[1])
}"#,
        ),
        (
            "helper_view_struct_field",
            r#"
fn set_text(mut h: Holder, value: str) {
    h.text = value
}
fn bad() {
    let mut s = String.from("alpha beta")
    let mut h = Holder { text: "static" }
    set_text(mut h, s.as_str())
    s.clear()
    println(h.text)
}"#,
        ),
        (
            "view_struct_field_assign",
            r#"
fn bad() {
    let mut s = String.from("alpha beta")
    let mut h = Holder { text: "static" }
    h.text = s.as_str()
    s.clear()
    println(h.text)
}"#,
        ),
        (
            "view_struct_initializer",
            r#"
fn bad() {
    let mut s = String.from("alpha beta")
    let h = Holder { text: s.as_str() }
    s.clear()
    println(h.text)
}"#,
        ),
        (
            "view_struct_nested_field_assign",
            r#"
view struct Outer { pair: Pair }
fn bad() {
    let mut s = String.from("alpha beta")
    let mut o = Outer { pair: Pair { first: "a", second: "b" } }
    o.pair.first = s.as_str()
    s.clear()
    println(o.pair.first)
}"#,
        ),
        (
            "array_literal_view",
            r#"
fn bad() {
    let mut s = String.from("alpha beta")
    let rows = [Pair { first: s.as_str(), second: "b" }]
    s.clear()
    println(rows[0].first)
}"#,
        ),
        (
            "vec_view_struct_owner_move",
            r#"
fn bad() {
    let s = String.from("alpha beta")
    let mut rows: Vec<Pair> = Vec.new()
    rows.push(Pair { first: s.as_str(), second: "b" })
    let moved = s
    println(rows[0].first)
    println(moved.len())
}"#,
        ),
        (
            "slice_view_stored",
            r#"
fn bad() {
    let mut s = String.from("alpha beta")
    let mut rows: Vec<[u8]> = Vec.new()
    rows.push(s.as_bytes())
    s.clear()
    println(rows[0].len())
}"#,
        ),
        (
            "option_view_stored",
            r#"
fn bad() {
    let mut s = String.from("alpha beta")
    let mut rows: Vec<Option<str>> = Vec.new()
    rows.push(Some(s.as_str()))
    s.clear()
    println(rows[0].len())
}"#,
        ),
        (
            "array_aggregate_stored",
            r#"
fn bad() {
    let mut s = String.from("alpha beta")
    let mut rows: Vec<[str; 2]> = Vec.new()
    rows.push([s.as_str(), "b"])
    s.clear()
    println(rows[0][0].len())
}"#,
        ),
        (
            "view_struct_method_setter",
            r#"
impl Holder {
    fn set_text(mut self, value: str) {
        self.text = value
    }
}
fn bad() {
    let mut s = String.from("alpha beta")
    let mut h = Holder { text: "static" }
    h.set_text(s.as_str())
    s.clear()
    println(h.text)
}"#,
        ),
        (
            "helper_loop_fixed_point",
            r#"
fn keep(mut out: Vec<str>, value: str) {
    out.push(value)
}
fn bad(flag: bool) {
    let mut a = String.from("alpha")
    let mut b = String.from("beta")
    let mut v: Vec<str> = Vec.new()
    let mut text = a.as_str()
    while flag {
        text = b.as_str()
        keep(mut v, text)
        flag = false
    }
    b.clear()
    println(v[0])
}"#,
        ),
        (
            "table_insert_view",
            r#"
fn bad() {
    let mut s = String.from("alpha beta")
    let mut rows: table<str> = table.new()
    let id = rows.insert(s.as_str())
    s.clear()
    println(rows.len())
    println(id)
}"#,
        ),
        (
            "clear_keeps_extracted_view_loan",
            r#"
fn bad() {
    let mut s = String.from("alpha beta")
    let mut v: Vec<str> = Vec.new()
    v.push(s.as_str())
    let x = v[0]
    v.clear()
    s.clear()
    println(x)
}"#,
        ),
        (
            "whole_view_struct_overwrite_owner",
            r#"
fn bad() {
    let mut a = String.from("alpha")
    let mut b = String.from("beta")
    let mut h = Holder { text: a.as_str() }
    h = Holder { text: b.as_str() }
    b.clear()
    println(h.text)
}"#,
        ),
        (
            "option_aggregate_view",
            r#"
fn bad() {
    let mut s = String.from("alpha beta")
    let row = Pair { first: s.as_str(), second: "b" }
    let got = Some(row)
    s.clear()
    match got { Some(r) => println(r.first), None => {} }
}"#,
        ),
        (
            "nested_map_vec_value",
            r#"
fn bad() {
    let mut s = String.from("alpha beta")
    let mut m: Map<i32, Vec<str>> = Map.new()
    let inner: Vec<str> = [s.as_str()]
    m.insert(1, inner)
    s.clear()
    println(m[1][0])
}"#,
        ),
        (
            "split_then_store",
            r#"
fn bad() {
    let mut s = String.from("alpha beta")
    let mut groups: Vec<Vec<str>> = Vec.new()
    groups.push(s.split(" "))
    s.clear()
    println(groups[0][0])
}"#,
        ),
        (
            "lines_view",
            r#"
fn bad() {
    let mut s = String.from("alpha\nbeta")
    let lines = s.lines()
    s.clear()
    println(lines.next())
}"#,
        ),
        (
            "loop_break_view",
            r#"
fn bad() {
    let mut s = String.from("alpha beta")
    let text = loop { break s.as_str() }
    s.clear()
    println(text)
}"#,
        ),
        (
            "loop_body_store_view",
            r#"
fn bad() {
    let mut s = String.from("alpha beta")
    let mut v: Vec<str> = Vec.new()
    let mut i = 0
    while i < 1 {
        v.push(s.as_str())
        i += 1
    }
    s.clear()
    println(v[0])
}"#,
        ),
        (
            "loop_fixed_point_store",
            r#"
fn bad(flag: bool) {
    let mut a = String.from("alpha")
    let mut b = String.from("beta")
    let mut v: Vec<str> = Vec.new()
    let mut text = a.as_str()
    while flag {
        text = b.as_str()
        v.push(text)
        flag = false
    }
    b.clear()
    println(v[0])
}"#,
        ),
        (
            "for_iteration_view",
            r#"
fn bad() {
    let mut s = String.from("alpha beta")
    let mut words: Vec<str> = Vec.new()
    words.push(s.as_str())
    for word in words {
        s.clear()
        println(word)
    }
}"#,
        ),
    ];
    for (label, body) in cases {
        let src = format!("{DECLS}\n{body}\nfn main() {{}}\n");
        assert_rejected(label, &src);
    }
}

#[test]
fn stored_views_reject_owner_moves_until_last_use() {
    let cases: &[(&str, &str)] = &[
        (
            "assignment",
            r#"
fn bad() {
    let s = String.from("alpha beta")
    let mut v: Vec<str> = Vec.new()
    v.insert(0usize, s.as_str())
    let moved = s
    println(v[0])
}"#,
        ),
        (
            "take_argument",
            r#"
fn bad() {
    let s = String.from("alpha beta")
    let mut v: Vec<str> = Vec.new()
    v.insert(0usize, s.as_str())
    consume(take s)
    println(v[0])
}"#,
        ),
        (
            "return",
            r#"
fn bad() -> (String, usize) {
    let s = String.from("alpha beta")
    let mut v: Vec<str> = Vec.new()
    v.insert(0usize, s.as_str())
    return (s, v[0].len())
}"#,
        ),
        (
            "nested_literal",
            r#"
fn bad() {
    let s = String.from("alpha beta")
    let mut v: Vec<str> = Vec.new()
    v.insert(0usize, s.as_str())
    let rows: Vec<String> = [s]
    println(v[0])
    println(rows.len())
}"#,
        ),
        (
            "branch",
            r#"
fn bad(flag: bool) {
    let s = String.from("alpha beta")
    let mut v: Vec<str> = Vec.new()
    v.insert(0usize, s.as_str())
    let moved = if flag { s } else { String.from("other") }
    println(v[0])
    println(moved.len())
}"#,
        ),
        (
            "match",
            r#"
fn bad(flag: bool) {
    let s = String.from("alpha beta")
    let mut v: Vec<str> = Vec.new()
    v.insert(0usize, s.as_str())
    let moved = match flag { true => s, false => String.from("other") }
    println(v[0])
    println(moved.len())
}"#,
        ),
        (
            "collection_insertion",
            r#"
fn bad() {
    let s = String.from("alpha beta")
    let mut v: Vec<str> = Vec.new()
    v.insert(0usize, s.as_str())
    let mut rows: Vec<String> = Vec.new()
    rows.push(s)
    println(v[0])
    println(rows.len())
}"#,
        ),
        (
            "map_entry_owner_move",
            r#"
fn bad() {
    let o = String.from("alpha alpha alpha")
    let parts = o.split("zz")
    let mut m: Map<i32, String> = Map.new()
    { let e = m.entry(1).or_insert(o) }
    m.clear()
    println(parts[0])
}"#,
        ),
        (
            "loop_break_owner_move",
            r#"
fn bad() {
    let o = String.from("alpha alpha alpha")
    let parts = o.split("zz")
    let mut w = loop { break o }
    w.clear()
    println(parts[0])
}"#,
        ),
        (
            "spawn_capture",
            r#"
fn bad() {
    let o = String.from("alpha beta")
    let mut v: Vec<str> = Vec.new()
    v.insert(0usize, o.as_str())
    tasks {
        spawn { println(v[0]) }
        let moved = o
    }
}"#,
        ),
        (
            "captured_closure_move",
            r#"
fn bad() {
    let o = String.from("alpha beta")
    let mut v: Vec<str> = Vec.new()
    v.insert(0usize, o.as_str())
    let f = || println(v[0])
    let moved = o
    f()
    println(moved.len())
}"#,
        ),
        (
            "captured_closure_mutation",
            r#"
fn bad() {
    let mut o = String.from("alpha beta")
    let mut v: Vec<str> = Vec.new()
    v.insert(0usize, o.as_str())
    let f = || println(v[0])
    o.clear()
    f()
}"#,
        ),
        (
            "stored_view_from_map_get_move",
            r#"
fn bad() {
    let mut rows: Vec<R> = Vec.new()
    rows.push(R { name: String.from("alpha") })
    let text = match rows.get(0usize) { Some(r) => r.name.as_str(), None => "" }
    let moved = rows
    println(text)
    println(moved.len())
}"#,
        ),
        (
            "nested_store_move_owner",
            r#"
fn bad() {
    let s = String.from("alpha beta")
    let mut outer: Vec<Vec<str>> = Vec.new()
    let inner: Vec<str> = [s.as_str()]
    outer.push(inner)
    consume(take s)
    println(outer[0][0])
}"#,
        ),
    ];
    for (label, body) in cases {
        let src = format!("{DECLS}\n{body}\nfn main() {{}}\n");
        assert_rejected(label, &src);
    }
}

#[test]
fn advanced_storage_paths_reject_their_owners() {
    let cases: &[(&str, &str)] = &[
        (
            "helper_owner_argument",
            r#"
fn keep(mut out: Vec<str>, text: String) {
    out.push(text.as_str())
}
fn bad() {
    let mut s = String.from("alpha beta")
    let mut v: Vec<str> = Vec.new()
    keep(mut v, s)
    s.clear()
    println(v[0])
}"#,
        ),
        (
            "helper_owner_move",
            r#"
fn keep(mut out: Vec<str>, text: String) {
    out.push(text.as_str())
}
fn bad() {
    let s = String.from("alpha beta")
    let mut v: Vec<str> = Vec.new()
    keep(mut v, s)
    let moved = s
    println(v[0])
    println(moved.len())
}"#,
        ),
        (
            "view_struct_container_field_push",
            r#"
view struct Holder2 { items: Vec<str> }
fn bad() {
    let mut s = String.from("alpha beta")
    let mut h = Holder2 { items: Vec.new() }
    h.items.push(s.as_str())
    s.clear()
    println(h.items[0])
}"#,
        ),
        (
            "view_struct_container_field_assign",
            r#"
view struct Holder2 { items: Vec<str> }
fn bad() {
    let mut s = String.from("alpha beta")
    let mut h = Holder2 { items: Vec.new() }
    h.items = [s.as_str()]
    s.clear()
    println(h.items[0])
}"#,
        ),
        (
            "view_struct_container_field_helper",
            r#"
view struct Holder2 { items: Vec<str> }
fn keep(mut h: Holder2, text: str) {
    h.items.push(text)
}
fn bad() {
    let mut s = String.from("alpha beta")
    let mut h = Holder2 { items: Vec.new() }
    keep(mut h, s.as_str())
    s.clear()
    println(h.items[0])
}"#,
        ),
        (
            "set_str_insert",
            r#"
fn bad() {
    let mut s = String.from("alpha beta")
    let mut set: Set<str> = Set.new()
    set.insert(s.as_str())
    s.clear()
    println(set.len())
}"#,
        ),
        (
            "map_owner_move",
            r#"
fn bad() {
    let s = String.from("alpha beta")
    let mut v: Vec<str> = Vec.new()
    v.insert(0usize, s.as_str())
    let mut m: Map<i32, String> = Map.new()
    m.insert(1, s)
    println(v[0])
    println(m.len())
}"#,
        ),
        (
            "index_assign_dynamic",
            r#"
fn bad(i: usize) {
    let mut s = String.from("alpha beta")
    let mut v: Vec<str> = Vec.new()
    v.push("static")
    v[i] = s.as_str()
    s.clear()
    println(v[0])
}"#,
        ),
        (
            "map_index_assign_owner_move",
            r#"
fn bad() {
    let s = String.from("alpha beta")
    let mut v: Vec<str> = Vec.new()
    v.insert(0usize, s.as_str())
    let mut m: Map<i32, String> = Map.new()
    m.insert(1, String.from("x"))
    m[1] = s
    println(v[0])
    println(m.len())
}"#,
        ),
        (
            "split_owner_move",
            r#"
fn bad() {
    let s = String.from("alpha beta")
    let parts = s.split(" ")
    let moved = s
    println(parts[0])
    println(moved.len())
}"#,
        ),
        (
            "lines_owner_move",
            r#"
fn bad() {
    let s = String.from("alpha\nbeta")
    let lines = s.lines()
    let moved = s
    println(lines.next())
    println(moved.len())
}"#,
        ),
        (
            "split_loop_binding_mutation",
            r#"
fn bad() {
    let mut s = String.from("alpha\nbeta")
    let mut last = ""
    for line in s.lines() {
        last = line
    }
    s.clear()
    println(last)
}"#,
        ),
        (
            "loop_break_view_owner_move",
            r#"
fn bad() {
    let s = String.from("alpha beta")
    let text = loop { break s.as_str() }
    let moved = s
    println(text)
    println(moved.len())
}"#,
        ),
        (
            "loop_break_tuple_view_owner_move",
            r#"
fn bad() {
    let s = String.from("alpha beta")
    let row = loop { break (s.as_str(), 1) }
    let moved = s
    println(row.0)
    println(moved.len())
}"#,
        ),
        (
            "loop_conditional_break_owner_move",
            r#"
fn bad(flag: bool) {
    let o = String.from("alpha alpha")
    let parts = o.split("zz")
    let mut w = loop {
        if flag { break o }
        break String.from("other")
    }
    w.clear()
    println(parts[0])
}"#,
        ),
        (
            "if_view_owner_move",
            r#"
fn bad(flag: bool) {
    let s = String.from("alpha beta")
    let text = if flag { s.as_str() } else { "static" }
    let moved = s
    println(text)
    println(moved.len())
}"#,
        ),
        (
            "match_view_owner_move",
            r#"
fn bad(flag: bool) {
    let s = String.from("alpha beta")
    let text = match flag { true => s.as_str(), false => "static" }
    let moved = s
    println(text)
    println(moved.len())
}"#,
        ),
        (
            "conditional_owner_move",
            r#"
fn bad(flag: bool) {
    let s = String.from("alpha beta")
    let mut v: Vec<str> = Vec.new()
    v.insert(0usize, s.as_str())
    let moved = if flag { s } else { String.from("other") }
    println(v[0])
    println(moved.len())
}"#,
        ),
        (
            "conditional_store_view",
            r#"
fn bad(flag: bool) {
    let mut s = String.from("alpha beta")
    let mut v: Vec<str> = Vec.new()
    if flag { v.push(s.as_str()) } else { v.push("static") }
    s.clear()
    println(v[0])
}"#,
        ),
        (
            "array_literal_owner_move",
            r#"
fn bad() {
    let s = String.from("alpha beta")
    let row = [s.as_str(), "static"]
    let moved = s
    println(row[0])
    println(moved.len())
}"#,
        ),
        (
            "returned_vec_view_owner_move",
            r#"
fn words(s: str) -> Vec<str> from s { s.split(" ") }
fn bad() {
    let s = String.from("alpha beta")
    let parts = words(s.as_str())
    let moved = s
    println(parts[0])
    println(moved.len())
}"#,
        ),
        (
            "returned_view_struct_owner_move",
            r#"
fn make(s: str) -> Pair from s { Pair { first: s, second: "x" } }
fn bad() {
    let s = String.from("alpha beta")
    let pair = make(s.as_str())
    let moved = s
    println(pair.first)
    println(moved.len())
}"#,
        ),
        (
            "closure_captures_stored_view_move",
            r#"
fn bad() {
    let s = String.from("alpha beta")
    let mut v: Vec<str> = Vec.new()
    v.insert(0usize, s.as_str())
    let view = v[0]
    let f = || println(view)
    let moved = s
    f()
    println(moved.len())
}"#,
        ),
        (
            "closure_stores_view_owner_mutation",
            r#"
fn bad() {
    let mut s = String.from("alpha beta")
    let mut v: Vec<str> = Vec.new()
    let f = || v.push(s.as_str())
    f()
    s.clear()
    println(v.len())
    println(v[0])
}"#,
        ),
        (
            "closure_parameter_store_mutation",
            r#"
fn bad() {
    let mut s = String.from("alpha beta")
    let mut v: Vec<str> = Vec.new()
    let store = |text: str| { v.push(text) }
    store(s.as_str())
    s.clear()
    println(v[0])
}"#,
        ),
        (
            "closure_parameter_store_owner_move",
            r#"
fn bad() {
    let s = String.from("alpha beta")
    let mut v: Vec<str> = Vec.new()
    let store = |text: str| { v.push(text) }
    store(s.as_str())
    let moved = s
    println(v[0])
    println(moved.len())
}"#,
        ),
        (
            "inline_closure_parameter_store",
            r#"
fn bad() {
    let mut s = String.from("alpha beta")
    let mut v: Vec<str> = Vec.new()
    (|text: str| { v.push(text) })(s.as_str())
    s.clear()
    println(v[0])
}"#,
        ),
        (
            "closure_store_owner_argument",
            r#"
fn bad() {
    let mut s = String.from("alpha beta")
    let mut v: Vec<str> = Vec.new()
    let store = |text: String| { v.push(text.as_str()) }
    store(s)
    s.clear()
    println(v[0])
}"#,
        ),
        (
            "escaping_closure_view",
            r#"
fn bad() -> fn() -> usize {
    let s = String.from("alpha beta")
    let mut v: Vec<str> = Vec.new()
    v.push(s.as_str())
    let f = || v[0].len()
    f
}"#,
        ),
    ];
    for (label, body) in cases {
        let src = format!("{DECLS}\n{body}\nfn main() {{}}\n");
        assert_rejected(label, &src);
    }
}

#[test]
fn advanced_valid_controls_remain_accepted() {
    let cases: &[(&str, &str)] = &[
        (
            "map_lookup_view_ends_with_call",
            r#"
fn good() {
    let mut m: Map<String, i32> = Map.new()
    m.insert(String.from("key"), 1)
    let mut s = String.from("key")
    let got = m.get(s.as_str())
    s.clear()
    println(m.len())
    println(got)
}"#,
        ),
        (
            "remove_lookup_view_ends_with_call",
            r#"
fn good() {
    let mut m: Map<String, i32> = Map.new()
    m.insert(String.from("a"), 1)
    m.insert(String.from("b"), 2)
    let mut s = String.from("b")
    let _ = m.remove(s.as_str())
    s.clear()
    println(m.len())
}"#,
        ),
        (
            "helper_store_last_use",
            r#"
fn keep(mut out: Vec<str>, text: String) {
    out.push(text.as_str())
}
fn good() {
    let mut s = String.from("alpha beta")
    let mut v: Vec<str> = Vec.new()
    keep(mut v, s)
    println(v[0])
    s.clear()
}"#,
        ),
        (
            "view_struct_container_last_use",
            r#"
view struct Holder2 { items: Vec<str> }
fn good() {
    let mut s = String.from("alpha beta")
    let mut h = Holder2 { items: Vec.new() }
    h.items.push(s.as_str())
    println(h.items[0])
    s.clear()
}"#,
        ),
        (
            "conditional_store_disjoint_owner",
            r#"
fn good(flag: bool) {
    let mut a = String.from("alpha")
    let mut b = String.from("beta")
    let mut v: Vec<str> = Vec.new()
    if flag { v.push(a.as_str()) } else { v.push(b.as_str()) }
    println(v[0])
    a.clear()
    b.clear()
}"#,
        ),
        (
            "container_clear_ends_stored_loan",
            r#"
fn good() {
    let mut a = String.from("alpha")
    let mut v: Vec<str> = Vec.new()
    v.push(a.as_str())
    v.clear()
    a.clear()
    println(v.len())
}"#,
        ),
        (
            "map_clear_ends_stored_loan",
            r#"
fn good() {
    let mut a = String.from("alpha")
    let mut m: Map<i32, str> = Map.new()
    m.insert(1, a.as_str())
    m.clear()
    a.clear()
    println(m.len())
}"#,
        ),
        (
            "container_reassign_ends_stored_loan",
            r#"
fn good() {
    let mut a = String.from("alpha")
    let mut b = String.from("beta")
    let mut v: Vec<str> = [a.as_str()]
    v = [b.as_str()]
    a.clear()
    println(v[0])
    b.clear()
}"#,
        ),
        (
            "whole_view_struct_overwrite_last_use",
            r#"
fn good() {
    let mut a = String.from("alpha")
    let mut b = String.from("beta")
    let mut h = Holder { text: a.as_str() }
    h = Holder { text: b.as_str() }
    a.clear()
    println(h.text)
    b.clear()
}"#,
        ),
        (
            "view_from_loop_last_use",
            r#"
fn good() {
    let mut s = String.from("alpha beta")
    let text = loop { break s.as_str() }
    println(text)
    s.clear()
}"#,
        ),
        (
            "closure_parameter_store_last_use",
            r#"
fn good() {
    let mut s = String.from("alpha beta")
    let mut v: Vec<str> = Vec.new()
    let store = |text: str| { v.push(text) }
    store(s.as_str())
    println(v[0])
    s.clear()
}"#,
        ),
        (
            "helper_take_owner_not_reused",
            r#"
fn store(mut out: Vec<String>, take text: String) {
    out.push(text)
}
fn good() {
    let s = String.from("alpha")
    let mut v: Vec<String> = Vec.new()
    store(mut v, take s)
    println(v[0])
}"#,
        ),
    ];
    for (label, body) in cases {
        let src = format!("{DECLS}\n{body}\nfn main() {{}}\n");
        assert_clean(label, &src);
    }
}

#[test]
fn helper_local_views_cannot_escape_through_mut_parameters() {
    for (label, body) in [
        (
            "mut_param_local",
            r#"
fn bad(mut out: Vec<str>) {
    let s = String.from("alpha")
    out.push(s.as_str())
}"#,
        ),
        (
            "mut_param_take",
            r#"
fn bad(mut out: Vec<str>, take text: String) {
    out.push(text.as_str())
}"#,
        ),
        (
            "mut_struct_local",
            r#"
fn bad(mut out: Holder) {
    let s = String.from("alpha")
    out.text = s.as_str()
}"#,
        ),
    ] {
        let src = format!("{DECLS}\n{body}\n");
        let errs = check_errors(&src);
        assert!(
            errs.iter().any(|(code, message)| {
                matches!(*code, Some("E0409")) && message.contains("outlives")
            }),
            "R03 helper escape `{label}` not rejected for escaping: {errs:?}\n{src}"
        );
    }
}

#[test]
fn helper_view_transfers_from_parameters_are_allowed() {
    assert_clean(
        "parameter_view_escape_check_allows_borrowing_params",
        r#"
fn allow(mut out: Vec<str>, text: str) {
    out.push(text)
}
fn allow_owner(mut out: Vec<str>, text: String) {
    out.push(text.as_str())
}
fn allow_struct(mut out: Holder, text: str) {
    out.text = text
}
"#,
    );
}

#[test]
fn valid_stored_view_twins_remain_accepted() {
    let cases: &[(&str, &str)] = &[
        (
            "use_before_clear",
            r#"
fn good() {
    let mut s = String.from("alpha beta")
    let mut v: Vec<str> = Vec.new()
    v.insert(0usize, s.as_str())
    println(v[0])
    s.clear()
}"#,
        ),
        (
            "last_use_then_move",
            r#"
fn good() {
    let s = String.from("alpha beta")
    let mut v: Vec<str> = Vec.new()
    v.insert(0usize, s.as_str())
    println(v[0])
    let moved = s
    println(moved.len())
}"#,
        ),
        (
            "static_stored_view_allows_mutation",
            r#"
fn good() {
    let mut s = String.from("alpha beta")
    let mut v: Vec<str> = Vec.new()
    v.insert(0usize, "static text")
    let x = v[0]
    println(x)
    v.push("second")
    s.clear()
}"#,
        ),
        (
            "unrelated_owner_mutation",
            r#"
fn good() {
    let mut a = String.from("alpha")
    let mut b = String.from("beta")
    let mut v: Vec<str> = Vec.new()
    v.insert(0usize, a.as_str())
    b.clear()
    println(v[0])
}"#,
        ),
        (
            "map_entry_last_use",
            r#"
fn good() {
    let mut s = String.from("alpha beta")
    let mut m: Map<i32, str> = Map.new()
    m.entry(1).or_insert(s.as_str())
    println(m[1])
    s.clear()
}"#,
        ),
        (
            "view_struct_overwrite_then_mutation",
            r#"
fn good() {
    let mut a = String.from("alpha")
    let mut b = String.from("beta")
    let mut h = Holder { text: a.as_str() }
    h.text = b.as_str()
    println(h.text)
    a.clear()
    b.clear()
}"#,
        ),
        (
            "view_struct_last_use",
            r#"
fn good() {
    let mut a = String.from("alpha")
    let mut b = String.from("beta")
    let h = Holder { text: a.as_str() }
    println(h.text)
    a.clear()
    b.clear()
}"#,
        ),
        (
            "split_last_use",
            r#"
fn good() {
    let mut s = String.from("alpha beta")
    let parts = s.split(" ")
    println(parts[0])
    s.clear()
}"#,
        ),
        (
            "helper_last_use",
            r#"
fn stash(mut out: Vec<str>, value: str) {
    out.push(value)
}
fn good() {
    let mut s = String.from("alpha beta")
    let mut v: Vec<str> = Vec.new()
    stash(mut v, s.as_str())
    println(v[0])
    s.clear()
}"#,
        ),
        (
            "loop_break_view_last_use",
            r#"
fn good() {
    let mut s = String.from("alpha beta")
    let text = loop { break s.as_str() }
    println(text)
    s.clear()
}"#,
        ),
        (
            "closure_last_use",
            r#"
fn good() {
    let mut s = String.from("alpha beta")
    let mut v: Vec<str> = Vec.new()
    v.insert(0usize, s.as_str())
    let f = || println(v[0])
    f()
    s.clear()
    let f2 = || println(s.len())
    f2()
}"#,
        ),
        (
            "stored_owner_used_before_move",
            r#"
fn good(flag: bool) {
    let s = String.from("alpha beta")
    let mut v: Vec<str> = Vec.new()
    v.push(s.as_str())
    let n = v[0].len()
    let moved = if flag { s } else { String.from("other") }
    println(n)
    println(moved.len())
}"#,
        ),
        (
            "match_get_mut_vec_nested_last_use",
            r#"
fn good() {
    let mut s = String.from("alpha")
    let mut outer: Vec<Vec<str>> = Vec.new()
    outer.push(Vec.new())
    match outer.get_mut(0usize) {
        Some(row) => { row.push(s.as_str()) }
        None => {}
    }
    println(outer[0][0].len())
    s.clear()
}"#,
        ),
        (
            "match_get_mut_vec_insert_last_use",
            r#"
fn good() {
    let mut s = String.from("alpha")
    let mut outer: Vec<Vec<str>> = Vec.new()
    outer.push(Vec.new())
    match outer.get_mut(0usize) {
        Some(row) => { row.insert(0usize, s.as_str()) }
        None => {}
    }
    println(outer[0][0].len())
    s.clear()
}"#,
        ),
        (
            "match_get_mut_map_insert_last_use",
            r#"
fn good() {
    let mut s = String.from("alpha")
    let mut outer: Map<i32, Map<i32, str>> = Map.new()
    outer.insert(1, Map.new())
    match outer.get_mut(1) {
        Some(row) => { row.insert(2, s.as_str()) }
        None => {}
    }
    println(outer[1][2].len())
    s.clear()
}"#,
        ),
        (
            "match_get_mut_map_entry_last_use",
            r#"
fn good() {
    let mut s = String.from("alpha")
    let mut outer: Map<i32, Map<i32, str>> = Map.new()
    outer.insert(1, Map.new())
    match outer.get_mut(1) {
        Some(row) => { let _ = row.entry(2).or_insert(s.as_str()) }
        None => {}
    }
    println(outer[1][2].len())
    s.clear()
}"#,
        ),
        (
            "match_get_mut_vec_index_last_use",
            r#"
fn good() {
    let mut s = String.from("alpha")
    let mut outer: Vec<Vec<str>> = Vec.new()
    let inner: Vec<str> = ["static"]
    outer.push(inner)
    match outer.get_mut(0usize) {
        Some(row) => { row[0usize] = s.as_str() }
        None => {}
    }
    println(outer[0][0].len())
    s.clear()
}"#,
        ),
        (
            "match_get_mut_view_struct_last_use",
            r#"
view struct ViewHolder { text: str }
fn good() {
    let mut s = String.from("alpha")
    let mut outer: Vec<ViewHolder> = Vec.new()
    outer.push(ViewHolder { text: "static" })
    match outer.get_mut(0usize) {
        Some(row) => { row.text = s.as_str() }
        None => {}
    }
    println(outer[0].text.len())
    s.clear()
}"#,
        ),
        (
            "if_let_mut_view_last_use",
            r#"
fn good() {
    let mut s = String.from("alpha")
    let mut outer: Vec<Vec<str>> = Vec.new()
    outer.push(Vec.new())
    if let Some(row) = outer.get_mut(0usize) {
        row.push(s.as_str())
    }
    println(outer[0][0].len())
    s.clear()
}"#,
        ),
        (
            "let_else_mut_view_last_use",
            r#"
fn good() {
    let mut s = String.from("alpha")
    let mut outer: Vec<Vec<str>> = Vec.new()
    outer.push(Vec.new())
    let Some(row) = outer.get_mut(0usize) else { return }
    row.push(s.as_str())
    println(outer[0][0].len())
    s.clear()
}"#,
        ),
        (
            "unwrap_mut_view_last_use",
            r#"
fn good() {
    let mut s = String.from("alpha")
    let mut outer: Vec<Vec<str>> = Vec.new()
    outer.push(Vec.new())
    let row = outer.get_mut(0usize).unwrap()
    row.push(s.as_str())
    println(outer[0][0].len())
    s.clear()
}"#,
        ),
        (
            "for_mut_binder_nested_last_use",
            r#"
fn good() {
    let mut s = String.from("alpha")
    let mut outer: Vec<Vec<str>> = Vec.new()
    outer.push(Vec.new())
    for mut row in outer {
        row.push(s.as_str())
    }
    println(outer[0][0].len())
    s.clear()
}"#,
        ),
        (
            "helper_returned_mut_view_last_use",
            r#"
fn borrow_row(mut outer: Vec<Vec<str>>) -> mut Vec<str> from outer {
    outer.get_mut(0usize).unwrap()
}
fn good() {
    let mut s = String.from("alpha")
    let mut outer: Vec<Vec<str>> = Vec.new()
    outer.push(Vec.new())
    let row = borrow_row(mut outer)
    row.push(s.as_str())
    println(outer[0][0].len())
    s.clear()
}"#,
        ),
        (
            "conditional_mut_view_last_use",
            r#"
fn good(flag: bool) {
    let mut s = String.from("alpha")
    let mut outer: Vec<Vec<str>> = Vec.new()
    outer.push(Vec.new())
    outer.push(Vec.new())
    let row = if flag { outer.get_mut(0usize).unwrap() } else { outer.get_mut(1usize).unwrap() }
    row.push(s.as_str())
    println(outer[0][0].len())
    println(outer[1][0].len())
    s.clear()
}"#,
        ),
        (
            "chained_holder_get_mut_unwrap_field_last_use",
            r#"
fn good() {
    let mut s = String.from("alpha")
    let mut outer: Vec<Holder> = Vec.new()
    outer.push(Holder { text: "static" })
    outer.get_mut(0usize).unwrap().text = s.as_str()
    println(outer[0].text.len())
    s.clear()
}"#,
        ),
        (
            "chained_vec_get_mut_unwrap_index_last_use",
            r#"
fn good() {
    let mut s = String.from("alpha")
    let mut outer: Vec<Vec<str>> = Vec.new()
    let inner: Vec<str> = ["static"]
    outer.push(inner)
    outer.get_mut(0usize).unwrap()[0usize] = s.as_str()
    println(outer[0][0].len())
    s.clear()
}"#,
        ),
        (
            "chained_holder_first_mut_field_last_use",
            r#"
fn good() {
    let mut s = String.from("alpha")
    let mut outer: Vec<Holder> = Vec.new()
    outer.push(Holder { text: "static" })
    outer.first_mut().unwrap().text = s.as_str()
    println(outer[0].text.len())
    s.clear()
}"#,
        ),
        (
            "chained_holder_last_mut_field_last_use",
            r#"
fn good() {
    let mut s = String.from("alpha")
    let mut outer: Vec<Holder> = Vec.new()
    outer.push(Holder { text: "static" })
    outer.last_mut().unwrap().text = s.as_str()
    println(outer[0].text.len())
    s.clear()
}"#,
        ),
        (
            "chained_vec_first_mut_index_last_use",
            r#"
fn good() {
    let mut s = String.from("alpha")
    let mut outer: Vec<Vec<str>> = Vec.new()
    let inner: Vec<str> = ["static"]
    outer.push(inner)
    outer.first_mut().unwrap()[0usize] = s.as_str()
    println(outer[0][0].len())
    s.clear()
}"#,
        ),
        (
            "chained_vec_last_mut_index_last_use",
            r#"
fn good() {
    let mut s = String.from("alpha")
    let mut outer: Vec<Vec<str>> = Vec.new()
    let inner: Vec<str> = ["static"]
    outer.push(inner)
    outer.last_mut().unwrap()[0usize] = s.as_str()
    println(outer[0][0].len())
    s.clear()
}"#,
        ),
        (
            "chained_map_get_mut_index_last_use",
            r#"
fn good() {
    let mut s = String.from("alpha")
    let mut outer: Map<i32, Vec<str>> = Map.new()
    let inner: Vec<str> = ["static"]
    outer.insert(1, inner)
    outer.get_mut(1).unwrap()[0usize] = s.as_str()
    println(outer[1][0].len())
    s.clear()
}"#,
        ),
        (
            "helper_holder_field_last_use",
            r#"
fn borrow_holder(mut outer: Vec<Holder>) -> mut Holder from outer {
    outer.get_mut(0usize).unwrap()
}
fn good() {
    let mut s = String.from("alpha")
    let mut outer: Vec<Holder> = Vec.new()
    outer.push(Holder { text: "static" })
    borrow_holder(mut outer).text = s.as_str()
    println(outer[0].text.len())
    s.clear()
}"#,
        ),
        (
            "helper_vec_index_last_use",
            r#"
fn borrow_row(mut outer: Vec<Vec<str>>) -> mut Vec<str> from outer {
    outer.get_mut(0usize).unwrap()
}
fn good() {
    let mut s = String.from("alpha")
    let mut outer: Vec<Vec<str>> = Vec.new()
    let inner: Vec<str> = ["static"]
    outer.push(inner)
    borrow_row(mut outer)[0usize] = s.as_str()
    println(outer[0][0].len())
    s.clear()
}"#,
        ),
        (
            "helper_vec_insert_last_use",
            r#"
fn borrow_row(mut outer: Vec<Vec<str>>) -> mut Vec<str> from outer {
    outer.get_mut(0usize).unwrap()
}
fn good() {
    let mut s = String.from("alpha")
    let mut outer: Vec<Vec<str>> = Vec.new()
    outer.push(Vec.new())
    borrow_row(mut outer).insert(0usize, s.as_str())
    println(outer[0][0].len())
    s.clear()
}"#,
        ),
        (
            "helper_nested_map_index_last_use",
            r#"
fn borrow_map(mut outer: Map<i32, Map<i32, str>>) -> mut Map<i32, str> from outer {
    outer.get_mut(1).unwrap()
}
fn good() {
    let mut s = String.from("alpha")
    let mut outer: Map<i32, Map<i32, str>> = Map.new()
    outer.insert(1, Map.new())
    outer[1].insert(2, "static")
    borrow_map(mut outer)[2] = s.as_str()
    println(outer[1][2].len())
    s.clear()
}"#,
        ),
        (
            "helper_nested_map_vec_index_last_use",
            r#"
fn borrow_map_row(mut outer: Map<i32, Vec<str>>) -> mut Vec<str> from outer {
    outer.get_mut(1).unwrap()
}
fn good() {
    let mut s = String.from("alpha")
    let mut outer: Map<i32, Vec<str>> = Map.new()
    let inner: Vec<str> = ["static"]
    outer.insert(1, inner)
    borrow_map_row(mut outer)[0usize] = s.as_str()
    println(outer[1][0].len())
    s.clear()
}"#,
        ),
        (
            "helper_nested_vec_holder_index_last_use",
            r#"
fn borrow_holders(mut outer: Vec<Vec<Holder>>) -> mut Vec<Holder> from outer {
    outer.get_mut(0usize).unwrap()
}
fn good() {
    let mut s = String.from("alpha")
    let mut outer: Vec<Vec<Holder>> = Vec.new()
    let inner: Vec<Holder> = [Holder { text: "static" }]
    outer.push(inner)
    borrow_holders(mut outer)[0usize].text = s.as_str()
    println(outer[0][0].text.len())
    s.clear()
}"#,
        ),
        (
            "helper_deep_vec_holder_field_last_use",
            r#"
fn borrow_deep(mut outer: Vec<Vec<Holder>>) -> mut Holder from outer {
    outer.get_mut(0usize).unwrap()[0usize]
}
fn good() {
    let mut s = String.from("alpha")
    let mut outer: Vec<Vec<Holder>> = Vec.new()
    let inner: Vec<Holder> = [Holder { text: "static" }]
    outer.push(inner)
    borrow_deep(mut outer).text = s.as_str()
    println(outer[0][0].text.len())
    s.clear()
}"#,
        ),
        (
            "helper_multiple_params_first_last_use",
            r#"
fn borrow_first(mut first: Vec<Vec<str>>, mut second: Vec<Vec<str>>) -> mut Vec<str> from first {
    first.get_mut(0usize).unwrap()
}
fn good() {
    let mut s = String.from("alpha")
    let mut first: Vec<Vec<str>> = Vec.new()
    let mut second: Vec<Vec<str>> = Vec.new()
    let a: Vec<str> = ["one"]
    let b: Vec<str> = ["two"]
    first.push(a)
    second.push(b)
    borrow_first(mut first, mut second)[0usize] = s.as_str()
    println(first[0][0].len())
    s.clear()
    println(second[0][0].len())
}"#,
        ),
        (
            "helper_multiple_params_second_last_use",
            r#"
fn borrow_second(mut first: Vec<Vec<str>>, mut second: Vec<Vec<str>>) -> mut Vec<str> from second {
    second.get_mut(0usize).unwrap()
}
fn good() {
    let mut s = String.from("alpha")
    let mut first: Vec<Vec<str>> = Vec.new()
    let mut second: Vec<Vec<str>> = Vec.new()
    let a: Vec<str> = ["one"]
    let b: Vec<str> = ["two"]
    first.push(a)
    second.push(b)
    borrow_second(mut first, mut second)[0usize] = s.as_str()
    println(second[0][0].len())
    s.clear()
    println(first[0][0].len())
}"#,
        ),
        (
            "helper_method_arg_borrow_last_use",
            r#"
struct Keeper { tag: i32 }
impl Keeper {
    fn borrow_row(self, mut outer: Vec<Vec<str>>) -> mut Vec<str> from outer {
        outer.get_mut(0usize).unwrap()
    }
}
fn good() {
    let mut s = String.from("alpha")
    let k = Keeper { tag: 1 }
    let mut outer: Vec<Vec<str>> = Vec.new()
    let inner: Vec<str> = ["static"]
    outer.push(inner)
    k.borrow_row(mut outer)[0usize] = s.as_str()
    println(outer[0][0].len())
    s.clear()
}"#,
        ),
        (
            "helper_block_base_field_last_use",
            r#"
fn borrow_holder(mut outer: Vec<Holder>) -> mut Holder from outer {
    outer.get_mut(0usize).unwrap()
}
fn good() {
    let mut s = String.from("alpha")
    let mut outer: Vec<Holder> = Vec.new()
    outer.push(Holder { text: "static" })
    { borrow_holder(mut outer) }.text = s.as_str()
    println(outer[0].text.len())
    s.clear()
}"#,
        ),
        (
            "helper_if_base_field_last_use",
            r#"
fn borrow_holder(mut outer: Vec<Holder>) -> mut Holder from outer {
    outer.get_mut(0usize).unwrap()
}
fn good(flag: bool) {
    let mut s = String.from("alpha")
    let mut outer: Vec<Holder> = Vec.new()
    outer.push(Holder { text: "static" })
    (if flag { borrow_holder(mut outer) } else { borrow_holder(mut outer) }).text = s.as_str()
    println(outer[0].text.len())
    s.clear()
}"#,
        ),
        (
            "helper_match_base_field_last_use",
            r#"
fn borrow_holder(mut outer: Vec<Holder>) -> mut Holder from outer {
    outer.get_mut(0usize).unwrap()
}
fn good(flag: bool) {
    let mut s = String.from("alpha")
    let mut outer: Vec<Holder> = Vec.new()
    outer.push(Holder { text: "static" })
    (match flag { true => borrow_holder(mut outer), false => borrow_holder(mut outer) }).text = s.as_str()
    println(outer[0].text.len())
    s.clear()
}"#,
        ),
        (
            "helper_try_base_field_last_use",
            r#"
fn borrow_holder_opt(mut outer: Vec<Holder>) -> Option<mut Holder> from outer {
    outer.get_mut(0usize)
}
fn good() -> Option<i32> {
    let mut s = String.from("alpha")
    let mut outer: Vec<Holder> = Vec.new()
    outer.push(Holder { text: "static" })
    borrow_holder_opt(mut outer)?.text = s.as_str()
    println(outer[0].text.len())
    s.clear()
    Some(0)
}"#,
        ),
        (
            "helper_loop_base_field_last_use",
            r#"
fn borrow_holder(mut outer: Vec<Holder>) -> mut Holder from outer {
    outer.get_mut(0usize).unwrap()
}
fn good() {
    let mut s = String.from("alpha")
    let mut outer: Vec<Holder> = Vec.new()
    outer.push(Holder { text: "static" })
    loop { break borrow_holder(mut outer) }.text = s.as_str()
    println(outer[0].text.len())
    s.clear()
}"#,
        ),
        (
            "labeled_helper_direct_reorder_last_use",
            r#"
fn pick(tag: i32, mut outer: Vec<Vec<str>>) -> mut Vec<str> from outer {
    outer.get_mut(0usize).unwrap()
}
fn good() {
    let mut s = String.from("alpha")
    let mut outer: Vec<Vec<str>> = Vec.new()
    outer.push(["static"])
    pick(outer: mut outer, tag: 1)[0usize] = s.as_str()
    println(outer[0][0].len())
    s.clear()
}"#,
        ),
        (
            "labeled_method_reorder_last_use",
            r#"
struct K { tag: i32 }
impl K {
    fn pick(self, tag: i32, mut outer: Vec<Vec<str>>) -> mut Vec<str> from outer {
        outer.get_mut(0usize).unwrap()
    }
}
fn good() {
    let mut s = String.from("alpha")
    let k = K { tag: 0 }
    let mut outer: Vec<Vec<str>> = Vec.new()
    outer.push(["static"])
    k.pick(outer: mut outer, tag: 1)[0usize] = s.as_str()
    println(outer[0][0].len())
    s.clear()
}"#,
        ),
        (
            "labeled_helper_named_binding_last_use",
            r#"
fn pick(tag: i32, mut outer: Vec<Vec<str>>) -> mut Vec<str> from outer {
    outer.get_mut(0usize).unwrap()
}
fn good() {
    let mut s = String.from("alpha")
    let mut outer: Vec<Vec<str>> = Vec.new()
    outer.push(["static"])
    let row = pick(outer: mut outer, tag: 1)
    row[0usize] = s.as_str()
    println(outer[0][0].len())
    s.clear()
}"#,
        ),
        (
            "labeled_three_param_reorder_last_use",
            r#"
fn pick3(a: i32, b: i32, mut outer: Vec<Vec<str>>) -> mut Vec<str> from outer {
    outer.get_mut(0usize).unwrap()
}
fn good() {
    let mut s = String.from("alpha")
    let mut outer: Vec<Vec<str>> = Vec.new()
    outer.push(["static"])
    pick3(b: 2, outer: mut outer, a: 1)[0usize] = s.as_str()
    println(outer[0][0].len())
    s.clear()
}"#,
        ),
        (
            "labeled_three_param_second_permutation_last_use",
            r#"
fn pick3(a: i32, b: i32, mut outer: Vec<Vec<str>>) -> mut Vec<str> from outer {
    outer.get_mut(0usize).unwrap()
}
fn good() {
    let mut s = String.from("alpha")
    let mut outer: Vec<Vec<str>> = Vec.new()
    outer.push(["static"])
    pick3(outer: mut outer, a: 1, b: 2)[0usize] = s.as_str()
    println(outer[0][0].len())
    s.clear()
}"#,
        ),
        (
            "labeled_default_before_borrow_last_use",
            r#"
fn pick_default(tag: i32 = 7, mut outer: Vec<Vec<str>>) -> mut Vec<str> from outer {
    outer.get_mut(0usize).unwrap()
}
fn good() {
    let mut s = String.from("alpha")
    let mut outer: Vec<Vec<str>> = Vec.new()
    outer.push(["static"])
    pick_default(outer: mut outer)[0usize] = s.as_str()
    println(outer[0][0].len())
    s.clear()
}"#,
        ),
        (
            "labeled_mixed_positional_reorder_last_use",
            r#"
fn pick_mixed(tag: i32, mut outer: Vec<Vec<str>>, span: i32) -> mut Vec<str> from outer {
    outer.get_mut(0usize).unwrap()
}
fn good() {
    let mut s = String.from("alpha")
    let mut outer: Vec<Vec<str>> = Vec.new()
    outer.push(["static"])
    pick_mixed(1, span: 2, outer: mut outer)[0usize] = s.as_str()
    println(outer[0][0].len())
    s.clear()
}"#,
        ),
        (
            "labeled_method_mixed_reorder_last_use",
            r#"
struct MixedPicker { id: i32 }
impl MixedPicker {
    fn pick_mixed(self, tag: i32, mut outer: Vec<Vec<str>>, span: i32) -> mut Vec<str> from outer {
        outer.get_mut(0usize).unwrap()
    }
}
fn good() {
    let mut s = String.from("alpha")
    let p = MixedPicker { id: 1 }
    let mut outer: Vec<Vec<str>> = Vec.new()
    outer.push(["static"])
    p.pick_mixed(1, span: 2, outer: mut outer)[0usize] = s.as_str()
    println(outer[0][0].len())
    s.clear()
}"#,
        ),
        (
            "labeled_two_borrow_second_provenance_last_use",
            r#"
fn pick_second(tag: i32, mut first: Vec<Vec<str>>, mut second: Vec<Vec<str>>) -> mut Vec<str> from second {
    second.get_mut(0usize).unwrap()
}
fn good() {
    let mut s = String.from("alpha")
    let mut first: Vec<Vec<str>> = Vec.new()
    let mut second: Vec<Vec<str>> = Vec.new()
    let a: Vec<str> = ["one"]
    let b: Vec<str> = ["two"]
    first.push(a)
    second.push(b)
    pick_second(second: mut second, tag: 1, first: mut first)[0usize] = s.as_str()
    println(second[0][0].len())
    s.clear()
    println(first[0][0].len())
}"#,
        ),
        (
            "labeled_nested_projection_last_use",
            r#"
fn pick_holder(tag: i32, mut outer: Vec<Vec<Holder>>) -> mut Vec<Holder> from outer {
    outer.get_mut(0usize).unwrap()
}
fn good() {
    let mut s = String.from("alpha")
    let mut outer: Vec<Vec<Holder>> = Vec.new()
    let inner: Vec<Holder> = [Holder { text: "static" }]
    outer.push(inner)
    pick_holder(outer: mut outer, tag: 1)[0usize].text = s.as_str()
    println(outer[0][0].text.len())
    s.clear()
}"#,
        ),
        (
            "labeled_trait_method_reorder_last_use",
            r#"
trait Picker {
    fn pick_row(self, tag: i32, mut outer: Vec<Vec<str>>) -> mut Vec<str> from outer
}
struct RowPicker { id: i32 }
impl Picker for RowPicker {
    fn pick_row(self, tag: i32, mut outer: Vec<Vec<str>>) -> mut Vec<str> from outer {
        outer.get_mut(0usize).unwrap()
    }
}
fn good() {
    let mut s = String.from("alpha")
    let p = RowPicker { id: 1 }
    let mut outer: Vec<Vec<str>> = Vec.new()
    outer.push(["static"])
    p.pick_row(outer: mut outer, tag: 1)[0usize] = s.as_str()
    println(outer[0][0].len())
    s.clear()
}"#,
        ),
        (
            "labeled_generic_helper_reorder_last_use",
            r#"
fn pick_generic<T>(tag: i32, mut outer: Vec<T>) -> mut T from outer {
    outer.get_mut(0usize).unwrap()
}
fn good() {
    let mut s = String.from("alpha")
    let mut outer: Vec<Vec<str>> = Vec.new()
    outer.push(["static"])
    pick_generic.<Vec<str>>(outer: mut outer, tag: 1)[0usize] = s.as_str()
    println(outer[0][0].len())
    s.clear()
}"#,
        ),
        (
            "labeled_nested_map_projection_last_use",
            r#"
fn pick_map(tag: i32, mut outer: Map<i32, Vec<str>>, span: i32) -> mut Vec<str> from outer {
    outer.get_mut(1).unwrap()
}
fn good() {
    let mut s = String.from("alpha")
    let mut outer: Map<i32, Vec<str>> = Map.new()
    let inner: Vec<str> = ["static"]
    outer.insert(1, inner)
    pick_map(span: 2, tag: 1, outer: mut outer)[0usize] = s.as_str()
    println(outer[1][0].len())
    s.clear()
}"#,
        ),
        (
            "labeled_method_named_binding_last_use",
            r#"
struct K { tag: i32 }
impl K {
    fn pick(self, tag: i32, mut outer: Vec<Vec<str>>) -> mut Vec<str> from outer {
        outer.get_mut(0usize).unwrap()
    }
}
fn good() {
    let mut s = String.from("alpha")
    let k = K { tag: 0 }
    let mut outer: Vec<Vec<str>> = Vec.new()
    outer.push(["static"])
    let row = k.pick(outer: mut outer, tag: 1)
    row[0usize] = s.as_str()
    println(outer[0][0].len())
    s.clear()
}"#,
        ),
        (
            "labeled_method_default_before_borrow_last_use",
            r#"
struct K { tag: i32 }
impl K {
    fn pick_default(self, tag: i32 = 7, mut outer: Vec<Vec<str>>) -> mut Vec<str> from outer {
        outer.get_mut(0usize).unwrap()
    }
}
fn good() {
    let mut s = String.from("alpha")
    let k = K { tag: 0 }
    let mut outer: Vec<Vec<str>> = Vec.new()
    outer.push(["static"])
    k.pick_default(outer: mut outer)[0usize] = s.as_str()
    println(outer[0][0].len())
    s.clear()
}"#,
        ),
    ];
    for (label, body) in cases {
        let src = format!("{DECLS}\n{body}\nfn main() {{}}\n");
        assert_clean(label, &src);
    }
}

#[test]
fn nested_container_mutable_view_aliases_reject_owner_mutations() {
    let cases: &[(&str, &str)] = &[
        (
            "match_get_mut_vec_push",
            r#"
fn bad() {
    let mut s = String.from("alpha")
    let mut outer: Vec<Vec<str>> = Vec.new()
    outer.push(Vec.new())
    match outer.get_mut(0usize) {
        Some(row) => { row.push(s.as_str()) }
        None => {}
    }
    s.clear()
    s.push_str("omega omega omega omega omega omega omega omega")
    println(outer[0][0])
}"#,
        ),
        (
            "match_get_mut_vec_insert",
            r#"
fn bad() {
    let mut s = String.from("alpha")
    let mut outer: Vec<Vec<str>> = Vec.new()
    outer.push(Vec.new())
    match outer.get_mut(0usize) {
        Some(row) => { row.insert(0usize, s.as_str()) }
        None => {}
    }
    s.clear()
    println(outer[0][0])
}"#,
        ),
        (
            "match_get_mut_map_insert",
            r#"
fn bad() {
    let mut s = String.from("alpha")
    let mut outer: Map<i32, Map<i32, str>> = Map.new()
    outer.insert(1, Map.new())
    match outer.get_mut(1) {
        Some(row) => { row.insert(2, s.as_str()) }
        None => {}
    }
    s.clear()
    println(outer[1][2])
}"#,
        ),
        (
            "match_get_mut_map_entry",
            r#"
fn bad() {
    let mut s = String.from("alpha")
    let mut outer: Map<i32, Map<i32, str>> = Map.new()
    outer.insert(1, Map.new())
    match outer.get_mut(1) {
        Some(row) => { let _ = row.entry(2).or_insert(s.as_str()) }
        None => {}
    }
    s.clear()
    println(outer[1][2])
}"#,
        ),
        (
            "match_get_mut_vec_index_assign",
            r#"
fn bad() {
    let mut s = String.from("alpha")
    let mut outer: Vec<Vec<str>> = Vec.new()
    let inner: Vec<str> = ["static"]
    outer.push(inner)
    match outer.get_mut(0usize) {
        Some(row) => { row[0usize] = s.as_str() }
        None => {}
    }
    s.clear()
    println(outer[0][0])
}"#,
        ),
        (
            "match_get_mut_view_struct_field",
            r#"
view struct ViewHolder { text: str }
fn bad() {
    let mut s = String.from("alpha")
    let mut outer: Vec<ViewHolder> = Vec.new()
    outer.push(ViewHolder { text: "static" })
    match outer.get_mut(0usize) {
        Some(row) => { row.text = s.as_str() }
        None => {}
    }
    s.clear()
    println(outer[0].text)
}"#,
        ),
        (
            "if_let_mut_view_push",
            r#"
fn bad() {
    let mut s = String.from("alpha")
    let mut outer: Vec<Vec<str>> = Vec.new()
    outer.push(Vec.new())
    if let Some(row) = outer.get_mut(0usize) {
        row.push(s.as_str())
    }
    s.clear()
    println(outer[0][0])
}"#,
        ),
        (
            "let_else_mut_view_push",
            r#"
fn bad() {
    let mut s = String.from("alpha")
    let mut outer: Vec<Vec<str>> = Vec.new()
    outer.push(Vec.new())
    let Some(row) = outer.get_mut(0usize) else { return }
    row.push(s.as_str())
    s.clear()
    println(outer[0][0])
}"#,
        ),
        (
            "unwrap_mut_view_push",
            r#"
fn bad() {
    let mut s = String.from("alpha")
    let mut outer: Vec<Vec<str>> = Vec.new()
    outer.push(Vec.new())
    let row = outer.get_mut(0usize).unwrap()
    row.push(s.as_str())
    s.clear()
    println(outer[0][0])
}"#,
        ),
        (
            "direct_get_mut_unwrap_push",
            r#"
fn bad() {
    let mut s = String.from("alpha")
    let mut outer: Vec<Vec<str>> = Vec.new()
    outer.push(Vec.new())
    outer.get_mut(0usize).unwrap().push(s.as_str())
    s.clear()
    println(outer[0][0])
}"#,
        ),
        (
            "for_mut_binder_nested_push",
            r#"
fn bad() {
    let mut s = String.from("alpha")
    let mut outer: Vec<Vec<str>> = Vec.new()
    outer.push(Vec.new())
    for mut row in outer {
        row.push(s.as_str())
    }
    s.clear()
    println(outer[0][0])
}"#,
        ),
        (
            "helper_returned_mut_view_push",
            r#"
fn borrow_row(mut outer: Vec<Vec<str>>) -> mut Vec<str> from outer {
    outer.get_mut(0usize).unwrap()
}
fn bad() {
    let mut s = String.from("alpha")
    let mut outer: Vec<Vec<str>> = Vec.new()
    outer.push(Vec.new())
    let row = borrow_row(mut outer)
    row.push(s.as_str())
    s.clear()
    println(outer[0][0])
}"#,
        ),
        (
            "conditional_mut_view_push",
            r#"
fn bad(flag: bool) {
    let mut s = String.from("alpha")
    let mut outer: Vec<Vec<str>> = Vec.new()
    outer.push(Vec.new())
    outer.push(Vec.new())
    let row = if flag { outer.get_mut(0usize).unwrap() } else { outer.get_mut(1usize).unwrap() }
    row.push(s.as_str())
    s.clear()
    println(outer[0][0])
    println(outer[1][0])
}"#,
        ),
    ];
    for (label, body) in cases {
        let src = format!("{DECLS}\n{body}\nfn main() {{}}\n");
        assert_rejected(label, &src);
    }
}

#[test]
fn chained_method_base_mutation_targets_reject_owner_mutations() {
    let cases: &[(&str, &str)] = &[
        (
            "chained_holder_get_mut_unwrap_field",
            r#"
fn bad() {
    let mut s = String.from("alpha")
    let mut outer: Vec<Holder> = Vec.new()
    outer.push(Holder { text: "static" })
    outer.get_mut(0usize).unwrap().text = s.as_str()
    s.clear()
    s.push_str("omega omega omega omega omega omega omega omega")
    println(outer[0].text)
}"#,
        ),
        (
            "chained_vec_get_mut_unwrap_index",
            r#"
fn bad() {
    let mut s = String.from("alpha")
    let mut outer: Vec<Vec<str>> = Vec.new()
    let inner: Vec<str> = ["static"]
    outer.push(inner)
    outer.get_mut(0usize).unwrap()[0usize] = s.as_str()
    s.clear()
    s.push_str("omega omega omega omega omega omega omega omega")
    println(outer[0][0])
}"#,
        ),
        (
            "chained_holder_first_mut_field",
            r#"
fn bad() {
    let mut s = String.from("alpha")
    let mut outer: Vec<Holder> = Vec.new()
    outer.push(Holder { text: "static" })
    outer.first_mut().unwrap().text = s.as_str()
    s.clear()
    println(outer[0].text)
}"#,
        ),
        (
            "chained_holder_last_mut_field",
            r#"
fn bad() {
    let mut s = String.from("alpha")
    let mut outer: Vec<Holder> = Vec.new()
    outer.push(Holder { text: "static" })
    outer.last_mut().unwrap().text = s.as_str()
    s.clear()
    println(outer[0].text)
}"#,
        ),
        (
            "chained_vec_first_mut_index",
            r#"
fn bad() {
    let mut s = String.from("alpha")
    let mut outer: Vec<Vec<str>> = Vec.new()
    let inner: Vec<str> = ["static"]
    outer.push(inner)
    outer.first_mut().unwrap()[0usize] = s.as_str()
    s.clear()
    println(outer[0][0])
}"#,
        ),
        (
            "chained_vec_last_mut_index",
            r#"
fn bad() {
    let mut s = String.from("alpha")
    let mut outer: Vec<Vec<str>> = Vec.new()
    let inner: Vec<str> = ["static"]
    outer.push(inner)
    outer.last_mut().unwrap()[0usize] = s.as_str()
    s.clear()
    println(outer[0][0])
}"#,
        ),
        (
            "chained_map_get_mut_index",
            r#"
fn bad() {
    let mut s = String.from("alpha")
    let mut outer: Map<i32, Vec<str>> = Map.new()
    let inner: Vec<str> = ["static"]
    outer.insert(1, inner)
    outer.get_mut(1).unwrap()[0usize] = s.as_str()
    s.clear()
    println(outer[1][0])
}"#,
        ),
    ];
    for (label, body) in cases {
        let src = format!("{DECLS}\n{body}\nfn main() {{}}\n");
        assert_rejected(label, &src);
    }
}

#[test]
fn helper_returned_mut_view_chains_reject_owner_mutations() {
    let cases: &[(&str, &str)] = &[
        (
            "helper_returned_holder_field_assign",
            r#"
fn borrow_holder(mut outer: Vec<Holder>) -> mut Holder from outer {
    outer.get_mut(0usize).unwrap()
}
fn bad() {
    let mut s = String.from("alpha")
    let mut outer: Vec<Holder> = Vec.new()
    outer.push(Holder { text: "static" })
    borrow_holder(mut outer).text = s.as_str()
    s.clear()
    s.push_str("omega omega omega omega omega omega omega omega")
    println(outer[0].text)
}"#,
        ),
        (
            "helper_returned_vec_index_assign",
            r#"
fn borrow_row(mut outer: Vec<Vec<str>>) -> mut Vec<str> from outer {
    outer.get_mut(0usize).unwrap()
}
fn bad() {
    let mut s = String.from("alpha")
    let mut outer: Vec<Vec<str>> = Vec.new()
    let inner: Vec<str> = ["static"]
    outer.push(inner)
    borrow_row(mut outer)[0usize] = s.as_str()
    s.clear()
    s.push_str("omega omega omega omega omega omega omega omega")
    println(outer[0][0])
}"#,
        ),
        (
            "helper_returned_vec_insert_call",
            r#"
fn borrow_row(mut outer: Vec<Vec<str>>) -> mut Vec<str> from outer {
    outer.get_mut(0usize).unwrap()
}
fn bad() {
    let mut s = String.from("alpha")
    let mut outer: Vec<Vec<str>> = Vec.new()
    outer.push(Vec.new())
    borrow_row(mut outer).insert(0usize, s.as_str())
    s.clear()
    s.push_str("omega omega omega omega omega omega omega omega")
    println(outer[0][0])
}"#,
        ),
        (
            "helper_returned_nested_map_index_assign",
            r#"
fn borrow_map(mut outer: Map<i32, Map<i32, str>>) -> mut Map<i32, str> from outer {
    outer.get_mut(1).unwrap()
}
fn bad() {
    let mut s = String.from("alpha")
    let mut outer: Map<i32, Map<i32, str>> = Map.new()
    outer.insert(1, Map.new())
    outer[1].insert(2, "static")
    borrow_map(mut outer)[2] = s.as_str()
    s.clear()
    println(outer[1][2])
}"#,
        ),
        (
            "helper_returned_nested_map_vec_index_assign",
            r#"
fn borrow_map_row(mut outer: Map<i32, Vec<str>>) -> mut Vec<str> from outer {
    outer.get_mut(1).unwrap()
}
fn bad() {
    let mut s = String.from("alpha")
    let mut outer: Map<i32, Vec<str>> = Map.new()
    let inner: Vec<str> = ["static"]
    outer.insert(1, inner)
    borrow_map_row(mut outer)[0usize] = s.as_str()
    s.clear()
    println(outer[1][0])
}"#,
        ),
        (
            "helper_returned_nested_vec_holder_index_assign",
            r#"
fn borrow_holders(mut outer: Vec<Vec<Holder>>) -> mut Vec<Holder> from outer {
    outer.get_mut(0usize).unwrap()
}
fn bad() {
    let mut s = String.from("alpha")
    let mut outer: Vec<Vec<Holder>> = Vec.new()
    let inner: Vec<Holder> = [Holder { text: "static" }]
    outer.push(inner)
    borrow_holders(mut outer)[0usize].text = s.as_str()
    s.clear()
    println(outer[0][0].text)
}"#,
        ),
        (
            "helper_returned_deep_vec_holder_field_assign",
            r#"
fn borrow_deep(mut outer: Vec<Vec<Holder>>) -> mut Holder from outer {
    outer.get_mut(0usize).unwrap()[0usize]
}
fn bad() {
    let mut s = String.from("alpha")
    let mut outer: Vec<Vec<Holder>> = Vec.new()
    let inner: Vec<Holder> = [Holder { text: "static" }]
    outer.push(inner)
    borrow_deep(mut outer).text = s.as_str()
    s.clear()
    println(outer[0][0].text)
}"#,
        ),
        (
            "helper_multiple_params_first_borrow",
            r#"
fn borrow_first(mut first: Vec<Vec<str>>, mut second: Vec<Vec<str>>) -> mut Vec<str> from first {
    first.get_mut(0usize).unwrap()
}
fn bad() {
    let mut s = String.from("alpha")
    let mut first: Vec<Vec<str>> = Vec.new()
    let mut second: Vec<Vec<str>> = Vec.new()
    let a: Vec<str> = ["one"]
    let b: Vec<str> = ["two"]
    first.push(a)
    second.push(b)
    borrow_first(mut first, mut second)[0usize] = s.as_str()
    s.clear()
    println(first[0][0])
}"#,
        ),
        (
            "helper_multiple_params_second_borrow",
            r#"
fn borrow_second(mut first: Vec<Vec<str>>, mut second: Vec<Vec<str>>) -> mut Vec<str> from second {
    second.get_mut(0usize).unwrap()
}
fn bad() {
    let mut s = String.from("alpha")
    let mut first: Vec<Vec<str>> = Vec.new()
    let mut second: Vec<Vec<str>> = Vec.new()
    let a: Vec<str> = ["one"]
    let b: Vec<str> = ["two"]
    first.push(a)
    second.push(b)
    borrow_second(mut first, mut second)[0usize] = s.as_str()
    s.clear()
    println(second[0][0])
}"#,
        ),
        (
            "helper_method_arg_borrow",
            r#"
struct Keeper { tag: i32 }
impl Keeper {
    fn borrow_row(self, mut outer: Vec<Vec<str>>) -> mut Vec<str> from outer {
        outer.get_mut(0usize).unwrap()
    }
}
fn bad() {
    let mut s = String.from("alpha")
    let k = Keeper { tag: 1 }
    let mut outer: Vec<Vec<str>> = Vec.new()
    let inner: Vec<str> = ["static"]
    outer.push(inner)
    k.borrow_row(mut outer)[0usize] = s.as_str()
    s.clear()
    println(outer[0][0])
}"#,
        ),
        (
            "helper_returned_view_through_block",
            r#"
fn borrow_holder(mut outer: Vec<Holder>) -> mut Holder from outer {
    outer.get_mut(0usize).unwrap()
}
fn bad() {
    let mut s = String.from("alpha")
    let mut outer: Vec<Holder> = Vec.new()
    outer.push(Holder { text: "static" })
    { borrow_holder(mut outer) }.text = s.as_str()
    s.clear()
    println(outer[0].text)
}"#,
        ),
        (
            "helper_returned_view_through_if",
            r#"
fn borrow_holder(mut outer: Vec<Holder>) -> mut Holder from outer {
    outer.get_mut(0usize).unwrap()
}
fn bad(flag: bool) {
    let mut s = String.from("alpha")
    let mut outer: Vec<Holder> = Vec.new()
    outer.push(Holder { text: "static" })
    (if flag { borrow_holder(mut outer) } else { borrow_holder(mut outer) }).text = s.as_str()
    s.clear()
    println(outer[0].text)
}"#,
        ),
        (
            "helper_returned_view_through_match",
            r#"
fn borrow_holder(mut outer: Vec<Holder>) -> mut Holder from outer {
    outer.get_mut(0usize).unwrap()
}
fn bad(flag: bool) {
    let mut s = String.from("alpha")
    let mut outer: Vec<Holder> = Vec.new()
    outer.push(Holder { text: "static" })
    (match flag { true => borrow_holder(mut outer), false => borrow_holder(mut outer) }).text = s.as_str()
    s.clear()
    println(outer[0].text)
}"#,
        ),
        (
            "helper_returned_view_through_try",
            r#"
fn borrow_holder_opt(mut outer: Vec<Holder>) -> Option<mut Holder> from outer {
    outer.get_mut(0usize)
}
fn bad() -> Option<i32> {
    let mut s = String.from("alpha")
    let mut outer: Vec<Holder> = Vec.new()
    outer.push(Holder { text: "static" })
    borrow_holder_opt(mut outer)?.text = s.as_str()
    s.clear()
    println(outer[0].text)
    Some(0)
}"#,
        ),
        (
            "helper_returned_view_through_loop",
            r#"
fn borrow_holder(mut outer: Vec<Holder>) -> mut Holder from outer {
    outer.get_mut(0usize).unwrap()
}
fn bad() {
    let mut s = String.from("alpha")
    let mut outer: Vec<Holder> = Vec.new()
    outer.push(Holder { text: "static" })
    loop { break borrow_holder(mut outer) }.text = s.as_str()
    s.clear()
    println(outer[0].text)
}"#,
        ),
    ];
    for (label, body) in cases {
        let src = format!("{DECLS}\n{body}\nfn main() {{}}\n");
        assert_rejected(label, &src);
    }
}

#[test]
fn labeled_argument_reordering_rejects_storage_bypasses() {
    let cases: &[(&str, &str)] = &[
        (
            "labeled_helper_direct_reorder",
            r#"
fn pick(tag: i32, mut outer: Vec<Vec<str>>) -> mut Vec<str> from outer {
    outer.get_mut(0usize).unwrap()
}
fn bad() {
    let mut s = String.from("alpha")
    let mut outer: Vec<Vec<str>> = Vec.new()
    outer.push(["static"])
    pick(outer: mut outer, tag: 1)[0usize] = s.as_str()
    s.clear()
    s.push_str("omega omega omega omega omega omega omega omega")
    println(outer[0][0])
}"#,
        ),
        (
            "labeled_method_reorder",
            r#"
struct K { tag: i32 }
impl K {
    fn pick(self, tag: i32, mut outer: Vec<Vec<str>>) -> mut Vec<str> from outer {
        outer.get_mut(0usize).unwrap()
    }
}
fn bad() {
    let mut s = String.from("alpha")
    let k = K { tag: 0 }
    let mut outer: Vec<Vec<str>> = Vec.new()
    outer.push(["static"])
    k.pick(outer: mut outer, tag: 1)[0usize] = s.as_str()
    s.clear()
    s.push_str("omega omega omega omega omega omega omega omega")
    println(outer[0][0])
}"#,
        ),
        (
            "labeled_helper_named_binding",
            r#"
fn pick(tag: i32, mut outer: Vec<Vec<str>>) -> mut Vec<str> from outer {
    outer.get_mut(0usize).unwrap()
}
fn bad() {
    let mut s = String.from("alpha")
    let mut outer: Vec<Vec<str>> = Vec.new()
    outer.push(["static"])
    let row = pick(outer: mut outer, tag: 1)
    row[0usize] = s.as_str()
    s.clear()
    println(outer[0][0])
}"#,
        ),
        (
            "labeled_three_param_reorder",
            r#"
fn pick3(a: i32, b: i32, mut outer: Vec<Vec<str>>) -> mut Vec<str> from outer {
    outer.get_mut(0usize).unwrap()
}
fn bad() {
    let mut s = String.from("alpha")
    let mut outer: Vec<Vec<str>> = Vec.new()
    outer.push(["static"])
    pick3(b: 2, outer: mut outer, a: 1)[0usize] = s.as_str()
    s.clear()
    println(outer[0][0])
}"#,
        ),
        (
            "labeled_three_param_second_permutation",
            r#"
fn pick3(a: i32, b: i32, mut outer: Vec<Vec<str>>) -> mut Vec<str> from outer {
    outer.get_mut(0usize).unwrap()
}
fn bad() {
    let mut s = String.from("alpha")
    let mut outer: Vec<Vec<str>> = Vec.new()
    outer.push(["static"])
    pick3(outer: mut outer, a: 1, b: 2)[0usize] = s.as_str()
    s.clear()
    println(outer[0][0])
}"#,
        ),
        (
            "labeled_default_before_borrow",
            r#"
fn pick_default(tag: i32 = 7, mut outer: Vec<Vec<str>>) -> mut Vec<str> from outer {
    outer.get_mut(0usize).unwrap()
}
fn bad() {
    let mut s = String.from("alpha")
    let mut outer: Vec<Vec<str>> = Vec.new()
    outer.push(["static"])
    pick_default(outer: mut outer)[0usize] = s.as_str()
    s.clear()
    println(outer[0][0])
}"#,
        ),
        (
            "labeled_mixed_positional_reorder",
            r#"
fn pick_mixed(tag: i32, mut outer: Vec<Vec<str>>, span: i32) -> mut Vec<str> from outer {
    outer.get_mut(0usize).unwrap()
}
fn bad() {
    let mut s = String.from("alpha")
    let mut outer: Vec<Vec<str>> = Vec.new()
    outer.push(["static"])
    pick_mixed(1, span: 2, outer: mut outer)[0usize] = s.as_str()
    s.clear()
    println(outer[0][0])
}"#,
        ),
        (
            "labeled_method_mixed_reorder",
            r#"
struct MixedPicker { id: i32 }
impl MixedPicker {
    fn pick_mixed(self, tag: i32, mut outer: Vec<Vec<str>>, span: i32) -> mut Vec<str> from outer {
        outer.get_mut(0usize).unwrap()
    }
}
fn bad() {
    let mut s = String.from("alpha")
    let p = MixedPicker { id: 1 }
    let mut outer: Vec<Vec<str>> = Vec.new()
    outer.push(["static"])
    p.pick_mixed(1, span: 2, outer: mut outer)[0usize] = s.as_str()
    s.clear()
    println(outer[0][0])
}"#,
        ),
        (
            "labeled_two_borrow_second_provenance",
            r#"
fn pick_second(tag: i32, mut first: Vec<Vec<str>>, mut second: Vec<Vec<str>>) -> mut Vec<str> from second {
    second.get_mut(0usize).unwrap()
}
fn bad() {
    let mut s = String.from("alpha")
    let mut first: Vec<Vec<str>> = Vec.new()
    let mut second: Vec<Vec<str>> = Vec.new()
    let a: Vec<str> = ["one"]
    let b: Vec<str> = ["two"]
    first.push(a)
    second.push(b)
    pick_second(second: mut second, tag: 1, first: mut first)[0usize] = s.as_str()
    s.clear()
    println(second[0][0])
}"#,
        ),
        (
            "labeled_nested_projection",
            r#"
fn pick_holder(tag: i32, mut outer: Vec<Vec<Holder>>) -> mut Vec<Holder> from outer {
    outer.get_mut(0usize).unwrap()
}
fn bad() {
    let mut s = String.from("alpha")
    let mut outer: Vec<Vec<Holder>> = Vec.new()
    let inner: Vec<Holder> = [Holder { text: "static" }]
    outer.push(inner)
    pick_holder(outer: mut outer, tag: 1)[0usize].text = s.as_str()
    s.clear()
    println(outer[0][0].text)
}"#,
        ),
        (
            "labeled_trait_method_reorder",
            r#"
trait Picker {
    fn pick_row(self, tag: i32, mut outer: Vec<Vec<str>>) -> mut Vec<str> from outer
}
struct RowPicker { id: i32 }
impl Picker for RowPicker {
    fn pick_row(self, tag: i32, mut outer: Vec<Vec<str>>) -> mut Vec<str> from outer {
        outer.get_mut(0usize).unwrap()
    }
}
fn bad() {
    let mut s = String.from("alpha")
    let p = RowPicker { id: 1 }
    let mut outer: Vec<Vec<str>> = Vec.new()
    outer.push(["static"])
    p.pick_row(outer: mut outer, tag: 1)[0usize] = s.as_str()
    s.clear()
    println(outer[0][0])
}"#,
        ),
        (
            "labeled_generic_helper_reorder",
            r#"
fn pick_generic<T>(tag: i32, mut outer: Vec<T>) -> mut T from outer {
    outer.get_mut(0usize).unwrap()
}
fn bad() {
    let mut s = String.from("alpha")
    let mut outer: Vec<Vec<str>> = Vec.new()
    outer.push(["static"])
    pick_generic.<Vec<str>>(outer: mut outer, tag: 1)[0usize] = s.as_str()
    s.clear()
    println(outer[0][0])
}"#,
        ),
        (
            "labeled_nested_map_projection",
            r#"
fn pick_map(tag: i32, mut outer: Map<i32, Vec<str>>, span: i32) -> mut Vec<str> from outer {
    outer.get_mut(1).unwrap()
}
fn bad() {
    let mut s = String.from("alpha")
    let mut outer: Map<i32, Vec<str>> = Map.new()
    let inner: Vec<str> = ["static"]
    outer.insert(1, inner)
    pick_map(span: 2, tag: 1, outer: mut outer)[0usize] = s.as_str()
    s.clear()
    println(outer[1][0])
}"#,
        ),
        (
            "labeled_method_named_binding",
            r#"
struct K { tag: i32 }
impl K {
    fn pick(self, tag: i32, mut outer: Vec<Vec<str>>) -> mut Vec<str> from outer {
        outer.get_mut(0usize).unwrap()
    }
}
fn bad() {
    let mut s = String.from("alpha")
    let k = K { tag: 0 }
    let mut outer: Vec<Vec<str>> = Vec.new()
    outer.push(["static"])
    let row = k.pick(outer: mut outer, tag: 1)
    row[0usize] = s.as_str()
    s.clear()
    println(outer[0][0])
}"#,
        ),
        (
            "labeled_method_default_before_borrow",
            r#"
struct K { tag: i32 }
impl K {
    fn pick_default(self, tag: i32 = 7, mut outer: Vec<Vec<str>>) -> mut Vec<str> from outer {
        outer.get_mut(0usize).unwrap()
    }
}
fn bad() {
    let mut s = String.from("alpha")
    let k = K { tag: 0 }
    let mut outer: Vec<Vec<str>> = Vec.new()
    outer.push(["static"])
    k.pick_default(outer: mut outer)[0usize] = s.as_str()
    s.clear()
    println(outer[0][0])
}"#,
        ),
    ];
    for (label, body) in cases {
        let src = format!("{DECLS}\n{body}\nfn main() {{}}\n");
        assert_rejected(label, &src);
    }
}
