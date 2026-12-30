use super::*;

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
