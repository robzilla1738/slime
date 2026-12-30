//! A copied i32 can release its slice before the next argument.
//! Passing the slice itself still loans its owner to the callee.
use slime_check::{check_module_with_edition, Edition};
use slime_diagnostics::SourceMap;
use slime_hir::{lower_module, ModuleId};
use slime_syntax::parse;

const OWNERS: [(&str, &str); 3] = [
    ("z: [i32]", "b"),
    ("mut z: Vec<i32>", "mut b"),
    ("take z: Vec<i32>", "take b"),
];

fn errors(first_type: &str, first: &str, owner: (&str, &str)) -> Vec<Option<&'static str>> {
    let (param, argument) = owner;
    let src = format!(
        r#"
fn inspect(w: {first_type}, {param}) -> i32 {{
    z.len().to_i32()
}}
pub fn main() {{
    let mut b: Vec<i32> = Vec.new()
    b.push(5i32)
    let _ = inspect({first}, {argument})
}}
"#
    );
    let mut sources = SourceMap::new();
    let file = sources.add_file("call.slime", &src);
    let parsed = parse(file, &src);
    assert!(!parsed.diagnostics.has_errors(), "{:?}", parsed.diagnostics);
    let hir = lower_module(ModuleId(0), &parsed.module);
    assert!(!hir.diagnostics.has_errors(), "{:?}", hir.diagnostics);
    check_module_with_edition(&hir, Edition::V05)
        .diagnostics
        .into_vec()
        .into_iter()
        .filter(|d| d.is_error())
        .map(|d| d.code.map(|c| c.as_str()))
        .collect()
}

#[test]
fn indexed_scalar_is_a_copy_even_when_the_slice_was_exclusive() {
    let mut failures = Vec::new();
    for owner in OWNERS {
        for first in [
            "b.as_mut_slice()[0usize]",
            "b.as_slice()[0usize]",
            "{ let mut m = b.as_mut_slice()\n m[0usize] = 6i32\n m[0usize] }",
            "{ let mut m = b.as_mut_slice()\n let scalar = m[0usize]\n scalar }",
        ] {
            let observed = errors("i32", first, owner);
            if !observed.is_empty() {
                failures.push((first, owner.1, observed));
            }
        }
    }
    assert!(failures.is_empty(), "{failures:#?}");
}

#[test]
fn a_slice_argument_itself_keeps_the_original_loan() {
    for owner in OWNERS {
        let exclusive = errors("[i32]", "b.as_mut_slice()", owner);
        assert!(
            exclusive.contains(&Some("E0404")),
            "{owner:?} {exclusive:?}"
        );
        let shared = errors("[i32]", "b.as_slice()", owner);
        if owner.1 == "b" {
            assert!(shared.is_empty(), "{shared:?}");
        } else {
            assert!(shared.contains(&Some("E0404")), "{owner:?} {shared:?}");
        }
    }
}
