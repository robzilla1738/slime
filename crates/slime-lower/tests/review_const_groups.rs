//! Qualified and shorthand variants inside nested array constants.
#[allow(dead_code)]
#[path = "support/t11_t12_parity.rs"]
mod support;

const SOURCE: &str = r#"
@copy
enum Tone { Rest, Note(i32) }
@copy
enum Group { Empty, Play(Tone) }
const OFFSET: i32 = 6i32
const TRACK: [(i32, Group); 3] = [
    (3, Group.Play(Tone.Note(OFFSET * 2))),
    (7, .Play(.Rest)),
    (9, .Empty),
]
fn value(group: Group) -> i32 {
    match group {
        .Play(tone) => match tone { .Note(n) => n, .Rest => 2 },
        .Empty => 0,
    }
}
pub fn sum() -> i32 {
    let mut result = 0i32
    for i in 0usize..3usize {
        let (k, group) = TRACK[i]
        result += k * value(group)
    }
    result
}
"#;

#[test]
fn nested_constructors_are_values() {
    support::run_4_backends_i32("review_const_groups", SOURCE, &[("sum", 50)], false);
}

#[test]
fn nonconstant_leaf_rejected_at_every_depth() {
    let base = format!("{SOURCE}\nfn runtime() -> i32 {{ 3 }}");
    for body in [
        base.replace("OFFSET * 2", "runtime()"),
        base.replace(".Play(.Rest)", ".Play(.Note(runtime()))"),
    ] {
        let diagnostics = support::check_diags(&body, slime_check::Edition::V05, None, false);
        assert!(
            support::diag_codes(&diagnostics).iter().any(|code| code == "E0321"),
            "{diagnostics:?}"
        );
    }
}
