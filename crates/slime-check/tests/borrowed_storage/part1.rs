use super::*;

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
