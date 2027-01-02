//! Blind adversarial review tests for Wave 4C (Z02, PR #589) by reviewer-birch (helium-birch).
//! Written before inspecting the author's test file `z02_w4c_multilang_parity.rs`.

use slime_port::{port_source, SourceLang};

fn diag_codes(lang: SourceLang, src: &str, label: &str) -> (String, Vec<String>) {
    let m = port_source(lang, src, label, false).expect("port_source failed");
    let mut codes: Vec<String> = m.diagnostics.into_iter().map(|d| d.code).collect();
    codes.sort();
    (m.slime_source, codes)
}

#[test]
fn soundness_markers_not_weakened() {
    let blood = r#"
effect Console {
    op log(msg: i32) -> ();
}
handler StdConsole for Console {
    return(x) { x }
    op log(msg) { resume(()) }
}
fn bad() -> i32 {
    unsafe { 1 }
    comptime { 2 }
    perform Console.log(3);
    0
}
"#;
    let (_, bcodes) = diag_codes(SourceLang::Blood, blood, "sound.blood");
    assert!(
        bcodes.iter().any(|c| c == "M_BLOOD_HANDLER"),
        "expected M_BLOOD_HANDLER in {bcodes:?}"
    );
    assert!(
        bcodes.iter().any(|c| c == "M_BLOOD_UNSAFE"),
        "expected M_BLOOD_UNSAFE in {bcodes:?}"
    );
    assert!(
        bcodes.iter().any(|c| c == "M_BLOOD_COMPTIME"),
        "expected M_BLOOD_COMPTIME in {bcodes:?}"
    );

    let c_src = r#"
#include <stddef.h>
union U { int a; float b; };
int f(int x) {
    int s = (int)sizeof(union U);
    switch (x) {
        case 1:
            s += 1;
        case 2:
            s += 2;
            break;
        default:
            break;
    }
    return s;
}
"#;
    let (_, ccodes) = diag_codes(SourceLang::C, c_src, "sound.c");
    assert!(
        ccodes.iter().any(|c| c == "M_C_UNION"),
        "expected M_C_UNION in {ccodes:?}"
    );
    assert!(
        ccodes.iter().any(|c| c == "M_C_SIZEOF"),
        "expected M_C_SIZEOF in {ccodes:?}"
    );
    assert!(
        ccodes.iter().any(|c| c == "M_C_FALLTHROUGH"),
        "expected M_C_FALLTHROUGH in {ccodes:?}"
    );

    let go_src = r#"
package p
import "reflect"
func run() {
    ch := make(chan int, 1)
    go func() { ch <- 1 }()
    _ = reflect.TypeOf(ch)
}
"#;
    let (_, gcodes) = diag_codes(SourceLang::Go, go_src, "sound.go");
    assert!(
        gcodes.iter().any(|c| c.starts_with("M_GO_")),
        "expected Go unsafe/concurrency markers in {gcodes:?}"
    );

    let ts_src = r#"
export function dyn(x: any): any {
    return eval("1 + 1") + x;
}
"#;
    let (_, tcodes) = diag_codes(SourceLang::TypeScript, ts_src, "sound.ts");
    assert!(
        tcodes.iter().any(|c| c.starts_with("M_TS_")),
        "expected TS eval/any markers in {tcodes:?}"
    );
}

#[test]
fn blood_if_let_while_let_guards_and_closures() {
    let src = r#"
enum Opt {
    Some(i32),
    None,
}

fn test_if_let_no_else(x: Opt) -> i32 {
    let mut acc: i32 = 0;
    if let Opt::Some(v) = x {
        acc = v;
    }
    acc
}

fn test_if_let_else_if(x: Opt, y: bool) -> i32 {
    if let Opt::Some(v) = x {
        v
    } else if y {
        10
    } else {
        20
    }
}

fn test_while_let_break_continue(mut n: i32) -> i32 {
    let mut sum: i32 = 0;
    while let Opt::Some(v) = (if n > 0 { Opt.Some(n) } else { Opt.None }) {
        n = n - 1;
        if v == 3 {
            continue;
        }
        if v == 1 {
            break;
        }
        sum = sum + v;
    }
    sum
}

fn test_guard_binds_var(x: Opt) -> i32 {
    match x {
        Opt::Some(v) if v > 10 => v * 2,
        Opt::Some(v) => v,
        Opt::None => 0,
    }
}

fn test_closures() -> i32 {
    let z = || 7;
    let one = |x| x + 1;
    let two = |a, b| {
        let s = a + b;
        s * 2
    };
    z() + one(3) + two(4, 5)
}
"#;
    let (slime, codes) = diag_codes(SourceLang::Blood, src, "adv.blood");
    assert!(
        !codes.iter().any(|c| c == "M_BLOOD_IF_LET"
            || c == "M_BLOOD_WHILE_LET"
            || c == "M_BLOOD_CLOSURE"),
        "unexpected residual Blood markers {codes:?} in:\n{slime}"
    );
    assert!(
        // `fece6574` propagates `Opt.Some`'s `i32` payload type into match guards (`10i32`).
        slime.contains("Opt.Some(v) if v > 10i32 => v * 2i32,"),
        "match guard lost or mangled:\n{slime}"
    );
    assert!(
        // `e9200a93` lowers `while expr is pat` directly to Slime's native `loop {`.
        slime.contains("loop {"),
        "while let did not lower to loop match:\n{slime}"
    );
    assert!(
        slime.contains("break"),
        "while let missing break arm:\n{slime}"
    );
    assert!(
        slime.contains("continue"),
        "while let lost nested continue:\n{slime}"
    );
    assert!(
        slime.contains("|| { 7 }"),
        "zero-arg closure mangled:\n{slime}"
    );
    assert!(
        slime.contains("|x| { x + 1 }"),
        "single-arg closure mangled:\n{slime}"
    );
    assert!(
        slime.contains("|a, b| {"),
        "two-arg closure mangled:\n{slime}"
    );
}

#[test]
fn go_err_propagate_negative_controls() {
    let src = r#"
package p

import "fmt"

func fallible(x int) (int, error) {
    if x < 0 {
        return 0, fmt.Errorf("neg")
    }
    return x + 1, nil
}

func wrapped(x int) (int, error) {
    v, err := fallible(x)
    if err != nil {
        return 0, fmt.Errorf("wrap: %w", err)
    }
    return v, nil
}

func extra_stmt(x int) (int, error) {
    v, err := fallible(x)
    if err != nil {
        println("failed")
        return 0, err
    }
    return v, nil
}

func diff_err_var(x int, err2 error) (int, error) {
    v, err := fallible(x)
    if err != nil {
        return 0, err2
    }
    return v, nil
}

func partial_val_on_err(x int) (int, error) {
    v, err := fallible(x)
    if err != nil {
        return v, err
    }
    return v, nil
}

func non_result(x int) int {
    v, err := fallible(x)
    if err != nil {
        return 0
    }
    return v
}

func clean_prop(x int) (int, error) {
    v, err := fallible(x)
    if err != nil {
        return 0, err
    }
    return v, nil
}
"#;
    let (slime, _codes) = diag_codes(SourceLang::Go, src, "adv.go");

    let fn_slice = |name: &str| -> String {
        let needle = format!("fn {name}(");
        let start = slime
            .find(&needle)
            .unwrap_or_else(|| panic!("missing {needle} in:\n{slime}"));
        let rest = &slime[start..];
        let end = rest.find("\nfn ").unwrap_or(rest.len());
        rest[..end].to_owned()
    };

    assert!(
        fn_slice("wrapped").contains("fmt.Errorf"),
        "wrapped error collapsed into bare ?:\n{}",
        fn_slice("wrapped")
    );
    assert!(
        !fn_slice("wrapped").contains("fallible(x)?"),
        "wrapped error wrongly used ?:\n{}",
        fn_slice("wrapped")
    );
    assert!(
        fn_slice("extra_stmt").contains("println"),
        "extra statement in if err != nil was silently dropped:\n{}",
        fn_slice("extra_stmt")
    );
    assert!(
        !fn_slice("extra_stmt").contains("fallible(x)?"),
        "extra_stmt wrongly used ?:\n{}",
        fn_slice("extra_stmt")
    );
    assert!(
        fn_slice("diff_err_var").contains("err2"),
        "different returned error var was silently replaced with ?:\n{}",
        fn_slice("diff_err_var")
    );
    assert!(
        !fn_slice("diff_err_var").contains("fallible(x)?"),
        "diff_err_var wrongly used ?:\n{}",
        fn_slice("diff_err_var")
    );
    assert!(
        !fn_slice("non_result").contains("fallible(x)?"),
        "non-Result fn wrongly used ?:\n{}",
        fn_slice("non_result")
    );
    assert!(
        fn_slice("clean_prop").contains("let mut v = fallible(x)?"),
        "clean propagation failed to lower to ?:\n{}",
        fn_slice("clean_prop")
    );
    // Returning non-zero `v` on the error path carries payload info that bare `?` would lose.
    assert!(
        !fn_slice("partial_val_on_err").contains("fallible(x)?"),
        "partial_val_on_err silently discarded returned `v` on error path:\n{}",
        fn_slice("partial_val_on_err")
    );
}

#[test]
fn ts_math_max_side_effects_and_nested_mut_locals() {
    let side_effect_src = r#"
export function pickMax(xs: number[]): number {
    return Math.max(xs.pop() ?? 0, xs.length);
}
export function max3(a: number, b: number, c: number): number {
    return Math.max(a, b, c);
}
export function nestedPush(xs: number[], cond: boolean): number {
    const buf: number[] = [];
    if (cond) {
        buf.push(xs[0]);
    }
    return buf.length;
}
"#;
    let (slime, _codes) = diag_codes(SourceLang::TypeScript, side_effect_src, "adv.ts");

    let fn_slice = |name: &str| -> String {
        let needle = format!("fn {name}(");
        let start = slime
            .find(&needle)
            .unwrap_or_else(|| panic!("missing {needle} in:\n{slime}"));
        let rest = &slime[start..];
        let end = rest.find("\nfn ").unwrap_or(rest.len());
        rest[..end].to_owned()
    };

    // Math.max with 3 args must NOT silently drop the 3rd arg `c`.
    let m3 = fn_slice("max3");
    assert!(
        m3.contains('c'),
        "Math.max(a, b, c) dropped 3rd argument:\n{m3}"
    );

    // Side-effecting call passed to Math.max must NOT be evaluated twice!
    let pm = fn_slice("pickMax");
    let pop_count = pm.matches(".pop()").count();
    assert!(
        pop_count <= 1,
        "Math.max evaluated side-effecting arg {pop_count} times:\n{pm}"
    );

    // Mutating method call inside `if` branch must still mark `buf` as `let mut buf`.
    let np = fn_slice("nestedPush");
    assert!(
        np.contains("let mut buf"),
        "nested buf.push() inside if did not mark `buf` mut:\n{np}"
    );
}
