//! R03 reviewer adversarial cases: labeled argument slot mapping across
//! storage helpers, trait/generic methods with defaults, and helper-returned
//! Option views. Each unsafe case has a valid last-use twin.

use slime_check::{check_module_with_edition, Edition};
use slime_diagnostics::SourceMap;
use slime_hir::{lower_module, ModuleId};
use slime_syntax::parse;

const DECLS: &str = r#"
view struct Holder { text: str }
"#;

fn errors(src: &str) -> Vec<(Option<&'static str>, String)> {
    let mut sources = SourceMap::new();
    let file = sources.add_file("r03_adversarial.slime", src);
    let parsed = parse(file, src);
    assert!(!parsed.diagnostics.has_errors(), "parse errors:\n{src}\n{:?}", parsed.diagnostics);
    let hir = lower_module(ModuleId(0), &parsed.module);
    assert!(!hir.diagnostics.has_errors(), "HIR errors:\n{src}\n{:?}", hir.diagnostics);
    check_module_with_edition(&hir, Edition::V05)
        .diagnostics
        .into_vec()
        .into_iter()
        .filter(|d| d.is_error())
        .map(|d| (d.code.map(|c| c.as_str()), d.message))
        .collect()
}

fn assert_rejected(label: &str, body: &str) {
    let src = format!("{DECLS}\n{body}\nfn main() {{}}\n");
    let errs = errors(&src);
    assert!(
        errs.iter().any(|(code, _)| matches!(*code, Some("E0404" | "E0409" | "E_ALIAS_CONFLICT"))),
        "{label} not rejected for a conflict: {errs:?}\n{src}"
    );
}

fn assert_clean(label: &str, body: &str) {
    let src = format!("{DECLS}\n{body}\nfn main() {{}}\n");
    let errs = errors(&src);
    assert!(errs.is_empty(), "{label} valid twin rejected: {errs:?}\n{src}");
}

#[test]
fn labeled_storage_helper_reordering_rejects_owner_mutation() {
    let helper = r#"
fn keep(tag: i32, mut out: Vec<str>, value: str) {
    out.push(value)
}
"#;
    assert_rejected(
        "labeled_storage_helper_reorder",
        &format!(
            "{helper}
fn bad() {{
    let mut s = String.from(\"alpha\")
    let mut v: Vec<str> = Vec.new()
    keep(value: s.as_str(), out: mut v, tag: 1)
    s.clear()
    println(v[0])
}}"
        ),
    );
    assert_clean(
        "labeled_storage_helper_reorder_last_use",
        &format!(
            "{helper}
fn good() {{
    let mut s = String.from(\"alpha\")
    let mut v: Vec<str> = Vec.new()
    keep(value: s.as_str(), out: mut v, tag: 1)
    println(v[0])
    s.clear()
}}"
        ),
    );
}

#[test]
fn labeled_trait_method_with_defaults_reordering_rejects_owner_mutation() {
    let decls = r#"
trait Picker {
    fn pick(self, tag: i32 = 9, mut outer: Vec<Vec<str>>, span: i32 = 3) -> mut Vec<str> from outer
}
struct RowPicker { id: i32 }
impl Picker for RowPicker {
    fn pick(self, tag: i32 = 9, mut outer: Vec<Vec<str>>, span: i32 = 3) -> mut Vec<str> from outer {
        outer.get_mut(0usize).unwrap()
    }
}
"#;
    assert_rejected(
        "labeled_trait_method_defaults_reorder",
        &format!(
            "{decls}
fn bad() {{
    let mut s = String.from(\"alpha\")
    let p = RowPicker {{ id: 1 }}
    let mut outer: Vec<Vec<str>> = Vec.new()
    outer.push([\"static\"])
    p.pick(outer: mut outer)[0usize] = s.as_str()
    s.clear()
    println(outer[0][0])
}}"
        ),
    );
    assert_clean(
        "labeled_trait_method_defaults_reorder_last_use",
        &format!(
            "{decls}
fn good() {{
    let mut s = String.from(\"alpha\")
    let p = RowPicker {{ id: 1 }}
    let mut outer: Vec<Vec<str>> = Vec.new()
    outer.push([\"static\"])
    p.pick(outer: mut outer)[0usize] = s.as_str()
    println(outer[0][0])
    s.clear()
}}"
        ),
    );
}

#[test]
fn labeled_generic_method_with_type_args_reordering_rejects_owner_mutation() {
    let decls = r#"
struct Boxer { id: i32 }
impl Boxer {
    fn pick<T>(self, tag: i32, mut outer: Vec<T>) -> mut T from outer {
        outer.get_mut(0usize).unwrap()
    }
}
"#;
    assert_rejected(
        "labeled_generic_method_type_args_reorder",
        &format!(
            "{decls}
fn bad() {{
    let mut s = String.from(\"alpha\")
    let b = Boxer {{ id: 1 }}
    let mut outer: Vec<Vec<str>> = Vec.new()
    outer.push([\"static\"])
    b.pick.<Vec<str>>(outer: mut outer, tag: 1)[0usize] = s.as_str()
    s.clear()
    println(outer[0][0])
}}"
        ),
    );
    assert_clean(
        "labeled_generic_method_type_args_reorder_last_use",
        &format!(
            "{decls}
fn good() {{
    let mut s = String.from(\"alpha\")
    let b = Boxer {{ id: 1 }}
    let mut outer: Vec<Vec<str>> = Vec.new()
    outer.push([\"static\"])
    b.pick.<Vec<str>>(outer: mut outer, tag: 1)[0usize] = s.as_str()
    println(outer[0][0])
    s.clear()
}}"
        ),
    );
}

#[test]
fn helper_returned_option_view_match_rejects_owner_mutation() {
    let helper = r#"
fn make_opt(mut outer: Vec<Holder>) -> Option<mut Holder> from outer {
    outer.get_mut(0usize)
}
"#;
    assert_rejected(
        "helper_option_match_field_assign",
        &format!(
            "{helper}
fn bad() {{
    let mut s = String.from(\"alpha\")
    let mut outer: Vec<Holder> = Vec.new()
    outer.push(Holder {{ text: \"static\" }})
    match make_opt(mut outer) {{
        Some(row) => {{ row.text = s.as_str() }}
        None => {{}}
    }}
    s.clear()
    println(outer[0].text)
}}"
        ),
    );
    assert_clean(
        "helper_option_match_field_assign_last_use",
        &format!(
            "{helper}
fn good() {{
    let mut s = String.from(\"alpha\")
    let mut outer: Vec<Holder> = Vec.new()
    outer.push(Holder {{ text: \"static\" }})
    match make_opt(mut outer) {{
        Some(row) => {{ row.text = s.as_str() }}
        None => {{}}
    }}
    println(outer[0].text)
    s.clear()
}}"
        ),
    );
}
