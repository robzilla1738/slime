//! Generated R03 ownership matrix: each unsafe stored-view case is paired with
//! a valid twin that ends the view's loan at its last reachable use.

use slime_check::{check_module_with_edition, Edition};
use slime_diagnostics::SourceMap;
use slime_hir::{lower_module, ModuleId};
use slime_syntax::parse;

const PRELUDE: &str = r#"
struct R { name: String }
view struct Holder { text: str }
fn consume_string(take value: String) {}
fn consume_vec(take value: Vec<R>) {}
fn consume_map(take value: Map<i32, R>) {}
fn keep(mut out: Vec<str>, value: str) {
    out.push(value)
}
"#;

fn errors(src: &str) -> Vec<(Option<&'static str>, String)> {
    let mut sources = SourceMap::new();
    let file = sources.add_file("matrix.slime", src);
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
    check_module_with_edition(&hir, Edition::V05)
        .diagnostics
        .into_vec()
        .into_iter()
        .filter(|d| d.is_error())
        .map(|d| (d.code.map(|c| c.as_str()), d.message))
        .collect()
}

struct Owner {
    tag: &'static str,
    ty: &'static str,
    init: &'static str,
    consume: &'static str,
    other: &'static str,
    sources: Vec<&'static str>,
}

fn owners() -> Vec<Owner> {
    vec![
        Owner {
            tag: "string",
            ty: "String",
            init: r#"let mut owner: String = String.from("alpha beta")"#,
            consume: "consume_string",
            other: "String.from(\"other\")",
            sources: vec![
                "owner.as_str()",
                "owner[0usize..2usize]",
                "owner.as_str().trim()",
            ],
        },
        Owner {
            tag: "vec",
            ty: "Vec<R>",
            init: "let mut owner: Vec<R> = Vec.new()\nowner.push(R { name: String.from(\"alpha\") })",
            consume: "consume_vec",
            other: "{ let mut other: Vec<R> = Vec.new()\nother }",
            sources: vec![
                "owner[0usize].name.as_str()",
                "match owner.get(0usize) { Some(row) => row.name.as_str(), None => \"\" }",
            ],
        },
        Owner {
            tag: "map",
            ty: "Map<i32, R>",
            init: "let mut owner: Map<i32, R> = Map.new()\nowner.insert(1, R { name: String.from(\"alpha\") })",
            consume: "consume_map",
            other: "{ let mut other: Map<i32, R> = Map.new()\nother }",
            sources: vec![
                "match owner.get(1) { Some(row) => row.name.as_str(), None => \"\" }",
                "owner[1].name.as_str()",
            ],
        },
    ]
}

fn holder_templates(src: &str) -> Vec<(String, String)> {
    vec![
        ("direct".to_owned(), format!("    let view = {src}\n")),
        (
            "vec_push".to_owned(),
            format!(
                "    let mut holder: Vec<str> = Vec.new()\n    holder.push({src})\n    let view = holder[0usize]\n"
            ),
        ),
        (
            "vec_insert".to_owned(),
            format!(
                "    let mut holder: Vec<str> = Vec.new()\n    holder.insert(0usize, {src})\n    let view = holder[0usize]\n"
            ),
        ),
        (
            "map_insert".to_owned(),
            format!(
                "    let mut holder: Map<i32, str> = Map.new()\n    holder.insert(1, {src})\n    let view = holder[1]\n"
            ),
        ),
        (
            "map_entry".to_owned(),
            format!(
                "    let mut holder: Map<i32, str> = Map.new()\n    holder.entry(1).or_insert({src})\n    let view = holder[1]\n"
            ),
        ),
        (
            "view_struct".to_owned(),
            format!("    let holder = Holder {{ text: {src} }}\n    let view = holder.text\n"),
        ),
        (
            "nested_vec".to_owned(),
            format!(
                "    let mut holder: Vec<Vec<str>> = Vec.new()\n    let inner: Vec<str> = [{src}]\n    holder.push(inner)\n    let view = holder[0usize][0usize]\n"
            ),
        ),
        (
            "helper".to_owned(),
            format!(
                "    let mut holder: Vec<str> = Vec.new()\n    keep(mut holder, {src})\n    let view = holder[0usize]\n"
            ),
        ),
    ]
}

fn use_expr(_tag: &str) -> &'static str {
    "view.len()"
}

fn function_source(owner: &Owner, setup: &str, name: &str, body: &str) -> String {
    format!(
        "{PRELUDE}\nfn {name}(flag: bool) {{\n    {init}\n{setup}{body}}}\n",
        init = owner.init,
        setup = setup,
        body = body
    )
}

#[test]
fn generated_owner_source_transfer_and_storage_matrix() {
    let mut unsafe_count = 0usize;
    let mut valid_count = 0usize;
    for owner in owners() {
        for source in &owner.sources {
            for (holder_tag, setup) in holder_templates(source) {
                let use_expr = use_expr(&holder_tag);
                let label = format!("{}:{}:{}", owner.tag, holder_tag, source);
                let fail = |label: &str, bad_src: &str, errs: &[(Option<&'static str>, String)]| {
                    panic!("{label} failed: {errs:?}\n{bad_src}");
                };
                let mut check_bad_good = |bad_body: String, good_body: String, form: &str| {
                    let bad = function_source(&owner, &setup, "bad", &bad_body);
                    let good = function_source(&owner, &setup, "good", &good_body);
                    let bad_errs = errors(&bad);
                    assert!(
                        bad_errs.iter().any(|(code, _)| matches!(
                            *code,
                            Some("E0404" | "E0421" | "E_ALIAS_CONFLICT")
                        )),
                        "{label} {form} unsafe wrong reason: {bad_errs:?}\n{bad}"
                    );
                    let good_errs = errors(&good);
                    if !good_errs.is_empty() {
                        fail(&format!("{label} {form} valid"), &good, &good_errs);
                    }
                    unsafe_count += 1;
                    valid_count += 1;
                };
                // mutation of owner while the view is live
                check_bad_good(
                    format!("    owner.clear()\n    let _n = {use_expr}\n    println(_n)\n"),
                    format!("    let _n = {use_expr}\n    println(_n)\n    owner.clear()\n"),
                    "mutate",
                );
                // assignment move
                check_bad_good(
                    format!(
                        "    let moved = owner\n    let _n = {use_expr}\n    println(_n)\n    println(moved.len())\n"
                    ),
                    format!(
                        "    let _n = {use_expr}\n    let moved = owner\n    println(_n)\n    println(moved.len())\n"
                    ),
                    "assign",
                );
                // take
                check_bad_good(
                    format!(
                        "    {consume}(take owner)\n    let _n = {use_expr}\n    println(_n)\n",
                        consume = owner.consume
                    ),
                    format!(
                        "    let _n = {use_expr}\n    {consume}(take owner)\n    println(_n)\n",
                        consume = owner.consume
                    ),
                    "take",
                );
                // nested literal
                check_bad_good(
                    format!(
                        "    let nested = (owner, 1)\n    let _n = {use_expr}\n    println(_n)\n    println(nested.0.len())\n"
                    ),
                    format!(
                        "    let _n = {use_expr}\n    let nested = (owner, 1)\n    println(_n)\n    println(nested.0.len())\n"
                    ),
                    "nested",
                );
                // branch
                check_bad_good(
                    format!(
                        "    let moved = if flag {{ owner }} else {{ {other} }}\n    let _n = {use_expr}\n    println(_n)\n    println(moved.len())\n",
                        other = owner.other
                    ),
                    format!(
                        "    let _n = {use_expr}\n    let moved = if flag {{ owner }} else {{ {other} }}\n    println(_n)\n    println(moved.len())\n",
                        other = owner.other
                    ),
                    "branch",
                );
                // match
                check_bad_good(
                    format!(
                        "    let moved = match flag {{ true => owner, false => {{ {other} }} }}\n    let _n = {use_expr}\n    println(_n)\n    println(moved.len())\n",
                        other = owner.other
                    ),
                    format!(
                        "    let _n = {use_expr}\n    let moved = match flag {{ true => owner, false => {{ {other} }} }}\n    println(_n)\n    println(moved.len())\n",
                        other = owner.other
                    ),
                    "match",
                );
                // collection insertion
                check_bad_good(
                    format!(
                        "    let mut rows: Vec<{ty}> = Vec.new()\n    rows.push(owner)\n    let _n = {use_expr}\n    println(_n)\n    println(rows.len())\n",
                        ty = owner.ty
                    ),
                    format!(
                        "    let _n = {use_expr}\n    let mut rows: Vec<{ty}> = Vec.new()\n    rows.push(owner)\n    println(_n)\n    println(rows.len())\n",
                        ty = owner.ty
                    ),
                    "insert_collection",
                );
                // captured closure move
                check_bad_good(
                    format!(
                        "    let reader = || {{ let _ = {use_expr} }}\n    let moved = owner\n    reader()\n    println(moved.len())\n"
                    ),
                    format!(
                        "    let reader = || {{ let _ = {use_expr} }}\n    reader()\n    let moved = owner\n    println(moved.len())\n"
                    ),
                    "captured_closure",
                );
                // spawn capture while owner moves inside the scope
                check_bad_good(
                    format!(
                        "    tasks {{\n        spawn {{ let _ = {use_expr} }}\n        let moved = owner\n    }}\n"
                    ),
                    format!(
                        "    tasks {{\n        spawn {{ let _ = {use_expr} }}\n    }}\n    let moved = owner\n    println(moved.len())\n"
                    ),
                    "spawn",
                );
                // spawn capture while owner mutates inside the scope
                check_bad_good(
                    format!(
                        "    tasks {{\n        spawn {{ let _ = {use_expr} }}\n        owner.clear()\n    }}\n"
                    ),
                    format!(
                        "    tasks {{\n        spawn {{ let _ = {use_expr} }}\n    }}\n    owner.clear()\n"
                    ),
                    "spawn_mutate",
                );
                // captured closure alive while owner mutates
                check_bad_good(
                    format!(
                        "    let reader = || {{ let _ = {use_expr} }}\n    owner.clear()\n    reader()\n"
                    ),
                    format!(
                        "    let reader = || {{ let _ = {use_expr} }}\n    reader()\n    owner.clear()\n"
                    ),
                    "captured_closure_mutate",
                );
            }
        }
    }
    assert!(unsafe_count >= 500, "matrix too small: {unsafe_count}");
    assert_eq!(unsafe_count, valid_count);
}

#[test]
fn generated_return_transfer_matrix() {
    let mut count = 0usize;
    for owner in owners() {
        for source in &owner.sources {
            for (holder_tag, setup) in holder_templates(source) {
                let use_expr = use_expr(&holder_tag);
                let bad_body = format!(
                    "    return (owner, {use_expr})\n"
                );
                let good_body = format!(
                    "    let _n = {use_expr}\n    return (owner, _n)\n"
                );
                let bad = format!(
                    "{PRELUDE}\nfn bad(flag: bool) -> ({ty}, usize) {{\n{init}\n{setup}{bad_body}}}\n",
                    init = owner.init,
                    ty = owner.ty
                );
                let good = format!(
                    "{PRELUDE}\nfn good(flag: bool) -> ({ty}, usize) {{\n{init}\n{setup}{good_body}}}\n",
                    init = owner.init,
                    ty = owner.ty
                );
                let bad_errs = errors(&bad);
                assert!(
                    bad_errs.iter().any(|(code, _)| matches!(*code, Some("E0404" | "E_ALIAS_CONFLICT"))),
                    "return matrix {}:{source} unsafe wrong reason: {bad_errs:?}\n{bad}",
                    holder_tag
                );
                let good_errs = errors(&good);
                assert!(
                    good_errs.is_empty(),
                    "return matrix {}:{source} valid rejected: {good_errs:?}\n{good}",
                    holder_tag
                );
                count += 1;
            }
        }
    }
    assert!(count >= 50, "return matrix too small: {count}");
}

#[test]
fn generated_escaping_closure_matrix() {
    let mut count = 0usize;
    for owner in owners() {
        for source in &owner.sources {
            for (holder_tag, setup) in holder_templates(source) {
                let use_expr = use_expr(&holder_tag);
                let src = format!(
                    "{PRELUDE}\n{init}\n{setup}    let reader = || {{ let _ = {use_expr} }}\n    reader\n",
                    init = owner.init,
                    use_expr = use_expr
                );
                let wrapped = format!(
                    "{PRELUDE}\nfn bad(flag: bool) -> fn() -> usize {{\n{init}\n{setup}    let reader = || {{ let _ = {use_expr} }}\n    reader\n}}\n",
                    init = owner.init,
                    use_expr = use_expr
                );
                let _ = src;
                let errs = errors(&wrapped);
                assert!(
                    errs.iter().any(|(code, msg)| {
                        matches!(*code, Some("E0409")) && msg.contains("cannot escape")
                    }),
                    "escaping closure matrix {}:{source} accepted: {errs:?}\n{wrapped}",
                    holder_tag
                );
                count += 1;
            }
        }
    }
    assert!(count >= 50, "escaping matrix too small: {count}");
}
