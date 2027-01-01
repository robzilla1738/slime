//! Blind adversarial review tests for PR #562 (Z02 LP64 C sizeof & Blood v0.0.27 parser).

use slime_port::{blood, c};

#[test]
fn c_sizeof_lp64_structs_arrays_pointers_and_typedefs() {
    let src = r#"
#define LEN 4
struct Padded {
    char a;
    int b;
    char c;
};
struct Outer {
    char tag;
    struct Padded inner;
};
typedef struct Padded P;
struct Node {
    int val;
    struct Node *next;
};

int check_sizes(void) {
    char buf[5];
    int nums[3];
    int a[LEN];
    int *p = 0;
    return (int)(sizeof(struct Padded)
        + sizeof(struct Outer)
        + sizeof(P)
        + sizeof(struct Node)
        + sizeof(buf)
        + sizeof(nums)
        + sizeof(a)
        + sizeof(p));
}
"#;
    let m = c::translate(src, "sizes.c", false).expect("translate sizes.c");
    assert!(
        !m.diagnostics.iter().any(|d| d.code == "M_C_SIZEOF"),
        "expected no M_C_SIZEOF for complete LP64 types, got: {:?}",
        m.diagnostics
    );
    let out = &m.slime_source;
    for expected in ["12usize", "16usize", "5usize", "8usize"] {
        assert!(
            out.contains(expected),
            "expected {expected} in emitted Slime:\n{out}"
        );
    }
    // Padded=12, Outer=16, P=12, Node=16, buf=5, nums=12, a=16, p=8.
    assert!(
        out.matches("12usize").count() >= 3,
        "expected >=3 occurrences of 12usize (Padded, P, nums):\n{out}"
    );
    assert!(
        out.matches("16usize").count() >= 3,
        "expected >=3 occurrences of 16usize (Outer, Node, a):\n{out}"
    );
}

#[test]
fn c_sizeof_incomplete_union_and_recursive_value_emit_diagnostic_without_looping() {
    let src = r#"
struct Opaque;
union U {
    char c;
    int i;
};
struct BadRec {
    int x;
    struct BadRec self_val;
};

int bad_sizes(void) {
    return (int)(sizeof(struct Opaque) + sizeof(union U) + sizeof(struct BadRec));
}
"#;
    let m = c::translate(src, "opaque.c", false).expect("translate opaque.c");
    let sizeof_diags = m.diagnostics.iter().filter(|d| d.code == "M_C_SIZEOF").count();
    assert_eq!(
        sizeof_diags, 3,
        "expected 3 M_C_SIZEOF diagnostics (Opaque, union U, BadRec), got {sizeof_diags}: {:?}",
        m.diagnostics
    );
}

#[test]
fn blood_v027_nested_generics_if_let_vs_if_block_where_and_guards() {
    let src = r#"
pub(crate) struct Wrap<T> {
    inner: T,
}

pub(crate) fn demo<T>(flag: bool, v: Option<Vec<Option<Vec<i32>>>>, base: Wrap<T>) -> i32
where
    T: Clone,
{
    let a = if let Some(xs) = v {
        xs.len() as i32
    } else {
        0
    };
    let b = if flag {
        let k = 7;
        k
    } else {
        3
    };
    let _c = Wrap { ..base };
    let _f = |x: i32| x + 1;
    let _r = ..10;
    match a {
        n if n > 0 => n + b,
        0 | 1 | 2 => b,
        _ => 0,
    }
}
"#;
    let m = blood::translate(src, "v027.blood", false).expect("parse Blood v0.0.27 constructs");
    assert!(m.slime_source.contains("demo"), "expected demo fn:\n{}", m.slime_source);
}

#[test]
fn blood_v027_malformed_input_fails_cleanly() {
    for bad in [
        "fn broken( { }",
        "pub(crate) fn x<T>(v: Vec<Option<i32> { }",
        "fn m(a: i32) { match a { if > 0 => 1 } }",
    ] {
        assert!(
            blood::translate(bad, "bad.blood", false).is_err(),
            "expected parse error for: {bad}"
        );
    }
}
