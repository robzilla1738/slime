use super::*;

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
