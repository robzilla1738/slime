use super::*;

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
