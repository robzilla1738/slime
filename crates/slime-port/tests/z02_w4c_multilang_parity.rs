//! Wave 4C multi-language coverage & differential execution parity tests across
//! Blood, C (`clang`), Go (`go test`), and TypeScript (`node --test`).

use slime_port::{port_source, SourceLang};
use std::fs;
use std::path::PathBuf;
use std::process::Command;

fn find_slime_bin() -> Option<PathBuf> {
    if let Ok(p) = std::env::var("SLIME_BIN") {
        let pb = PathBuf::from(p);
        if pb.is_file() {
            return Some(pb);
        }
    }
    let exe = std::env::current_exe().ok()?;
    let cand = exe.parent()?.parent()?.join("slime");
    cand.is_file().then_some(cand)
}

fn run_slime_test(slime: &PathBuf, name: &str, src: &str) {
    let tmp = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(format!("z02_w4c_{name}"));
    let _ = fs::remove_dir_all(&tmp);
    fs::create_dir_all(&tmp).expect("mkdir");
    let f = tmp.join(format!("{name}.slime"));
    fs::write(&f, src).expect("write slime");
    let out = Command::new(slime)
        .args(["test"])
        .arg(&f)
        .arg("--no-record")
        .output()
        .expect("slime test");
    assert!(
        out.status.success(),
        "{name} slime test failed:\n{src}\nstdout:\n{}\nstderr:\n{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    let _ = fs::remove_dir_all(&tmp);
}

#[test]
fn blood_if_let_while_let_closure_and_guard_emit_clean_slime() {
    let src = r#"
pub fn sum_opt(v: Option<i32>) -> i32 {
    let a = if let Some(x) = v {
        x + 1
    } else {
        0
    };
    let mut n = 0;
    let mut cur: Option<i32> = v;
    while let Some(k) = cur {
        n = n + k;
        cur = None;
    }
    let inc = |y: i32| y + 2;
    let g = match a {
        z if z > 10 => z,
        _ => inc(n),
    };
    g
}

pub fn guard_tail(x: Option<i32>) -> i32 {
    match x {
        Some(v) if v > 10 => {
            v * 2
        },
        Some(v) if v > 0 => v + 1,
        Some(_) => -1,
        None => 0,
    }
}

test "blood w4c constructs" {
    assert sum_opt(Some(5)) == 7;
    assert sum_opt(Some(12)) == 13;
    assert sum_opt(None) == 2;
    assert guard_tail(Some(12)) == 24;
    assert guard_tail(Some(5)) == 6;
    assert guard_tail(Some(-3)) == -1;
    assert guard_tail(None) == 0;
}
"#;
    let m = port_source(SourceLang::Blood, src, "w4c.blood", true).expect("port blood");
    assert!(
        !m.diagnostics.iter().any(|d| d.code == "M_BLOOD_UNSUPPORTED"),
        "expected if_let/while_let/closure/guard to lower without M_BLOOD_UNSUPPORTED: {:?}\n{}",
        m.diagnostics,
        m.slime_source
    );
    assert!(m.slime_source.contains("match v"), "{}", m.slime_source);
    // `bba011dd` lowers Blood `while true` directly to Slime's native `loop {`.
    assert!(m.slime_source.contains("loop {"), "{}", m.slime_source);
    assert!(m.slime_source.contains("|y|"), "{}", m.slime_source);
    assert!(m.slime_source.contains("z if z > 10 =>"), "{}", m.slime_source);
    assert!(m.slime_source.contains("Some(v) if v > 10"), "{}", m.slime_source);
    assert!(m.slime_source.contains("Some(v) if v > 0"), "{}", m.slime_source);
    let m_ns = port_source(
        SourceLang::Blood,
        "pub fn f(x: Opt<i32>) -> i32 { if let Opt::Some(w) = x { w } else { 0 } }\npub fn g(x: Opt<i32>) -> i32 { match x { Opt::Some(v) if v > 10 => v * 2, Opt::Some(v) => v, Opt::None => 0 } }",
        "ns.blood",
        false,
    )
    .expect("port blood :: pattern");
    assert!(m_ns.slime_source.contains("Opt.Some(w)"), "{}", m_ns.slime_source);
    assert!(m_ns.slime_source.contains("Opt.Some(v) if v > 10"), "{}", m_ns.slime_source);
    if let Some(slime) = find_slime_bin() {
        run_slime_test(&slime, "blood_w4c", &m.slime_source);
    }
}

#[test]
fn c_enum_switch_const_global_and_bitwise_match_clang() {
    let c_src = r#"
#include <stdint.h>
#include <assert.h>

enum Op {
    OP_ADD = 1,
    OP_XOR = 2,
    OP_SHL = 3
};

const uint32_t DEFAULT_BIAS = 7u;

uint32_t apply_op(int32_t op, uint32_t a, uint32_t b) {
    uint32_t out = DEFAULT_BIAS;
    switch (op) {
        case OP_ADD:
            out = a + b;
            break;
        case OP_XOR:
            out = a ^ b;
            break;
        case OP_SHL:
            out = a << (b & 7u);
            break;
        default:
            out = 0u;
            break;
    }
    return out;
}

void test_c_w4c(void) {
    assert(apply_op(OP_ADD, 10u, 20u) == 30u);
    assert(apply_op(OP_XOR, 0xF0u, 0x0Fu) == 0xFFu);
    assert(apply_op(OP_SHL, 3u, 4u) == 48u);
    assert(apply_op(99, 1u, 2u) == 0u);
}
"#;
    let m = port_source(SourceLang::C, c_src, "ops.c", true).expect("port c");
    assert_eq!(m.clean_prod_fn_count(), 1, "diags: {:?}", m.diagnostics);
    assert_eq!(m.clean_test_fn_count(), 1, "diags: {:?}", m.diagnostics);
    assert!(m.slime_source.contains("match op"));

    let tmp = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("z02_w4c_c_ref");
    let _ = fs::remove_dir_all(&tmp);
    fs::create_dir_all(&tmp).expect("mkdir");
    let c_main = tmp.join("ref.c");
    fs::write(&c_main, format!("{c_src}\nint main(void){{ test_c_w4c(); return 0; }}\n")).expect("write ref.c");
    let c_bin = tmp.join("ref");
    assert!(Command::new("clang")
        .args(["-std=c11", "-O2"])
        .arg(&c_main)
        .arg("-o")
        .arg(&c_bin)
        .status()
        .expect("clang")
        .success());
    assert!(Command::new(&c_bin).status().expect("run c").success());
    let _ = fs::remove_dir_all(&tmp);

    if let Some(slime) = find_slime_bin() {
        run_slime_test(&slime, "c_w4c", &m.slime_source);
    }
}

#[test]
fn go_err_propagate_and_switch_match_go_test() {
    let go_src = r#"
package w4c

import (
    "errors"
    "testing"
)

func parsePos(x int64) (int64, error) {
    if x <= 0 {
        return 0, errors.New("non_positive")
    }
    return x, nil
}

func doublePos(x int64) (int64, error) {
    v, err := parsePos(x)
    if err != nil {
        return 0, err
    }
    return v * 2, nil
}

func classify(n int64) int64 {
    switch n {
    case 1:
        return 10
    case 2:
        return 20
    default:
        return 30
    }
}

func TestGoW4C(t *testing.T) {
    got, err := doublePos(7)
    if err != nil || got != 14 {
        t.Fatal("doublePos failed")
    }
    if classify(2) != 20 {
        t.Fatal("classify failed")
    }
}
"#;
    let m = port_source(SourceLang::Go, go_src, "w4c_test.go", true).expect("port go");
    assert!(
        m.slime_source.contains("let mut v = parsePos(x)?"),
        "expected `?` propagation in Go->Slime:\n{}",
        m.slime_source
    );
    assert_eq!(m.result_conversions, 2);

    let tmp = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("z02_w4c_go_ref");
    let _ = fs::remove_dir_all(&tmp);
    fs::create_dir_all(&tmp).expect("mkdir");
    fs::write(tmp.join("go.mod"), "module example.com/z02w4c\ngo 1.21\n").expect("go.mod");
    fs::write(tmp.join("w4c_test.go"), go_src).expect("w4c_test.go");
    let go_out = Command::new("go")
        .args(["test", "."])
        .current_dir(&tmp)
        .output()
        .expect("go test");
    assert!(
        go_out.status.success(),
        "go ref failed:\n{}\n{}",
        String::from_utf8_lossy(&go_out.stdout),
        String::from_utf8_lossy(&go_out.stderr)
    );
    let _ = fs::remove_dir_all(&tmp);

    // Negative control: returning a non-zero partial value `return v, err` must NOT collapse to `?`.
    let partial_go = r#"
package partial

func readPartial(x int64) (int64, error) {
    v, err := parsePos(x)
    if err != nil {
        return v, err
    }
    return v, nil
}
"#;
    let mp = port_source(SourceLang::Go, partial_go, "partial.go", false).expect("port partial go");
    assert!(
        !mp.slime_source.contains("parsePos(x)?"),
        "non-zero partial return `return v, err` must NOT collapse to `?`:\n{}",
        mp.slime_source
    );
}

#[test]
fn ts_switch_math_minmax_and_mut_push_emit_clean_slime() {
    let ts_src = r#"
import assert from "node:assert";

export function scoreKind(kind: number, a: number, b: number): number {
    switch (kind) {
        case 1:
            return Math.max(a, b);
        case 2:
            return Math.min(a, b);
        default:
            return a + b;
    }
}

export function pushDemo(): number {
    const xs: number[] = [];
    xs.push(4);
    xs.push(9);
    return xs.length;
}

export function maxOnceDemo(): number {
    const xs: number[] = [];
    xs.push(1);
    xs.push(5);
    const popped = Math.max(xs.pop() ?? 0, xs.length);
    const nanCheck = Math.max(0.0 / 0.0, 1.0);
    if (!(nanCheck === nanCheck)) {
        return popped + xs.length;
    }
    return -1;
}

test("ts w4c", () => {
    assert.strictEqual(scoreKind(1, 3, 8), 8);
    assert.strictEqual(scoreKind(2, 3, 8), 3);
    assert.strictEqual(pushDemo(), 2);
    assert.strictEqual(maxOnceDemo(), 6);
});
"#;
    let m = port_source(SourceLang::TypeScript, ts_src, "w4c.test.ts", true).expect("port ts");
    assert!(m.slime_source.contains("let mut xs"), "push receiver must be mut:\n{}", m.slime_source);
    assert!(m.slime_source.contains("match kind"), "{}", m.slime_source);
    assert_eq!(m.clean_prod_fn_count(), 3, "diags: {:?}", m.diagnostics);

    let tmp = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("z02_w4c_ts_ref");
    let _ = fs::remove_dir_all(&tmp);
    fs::create_dir_all(&tmp).expect("mkdir");
    let ts_file = tmp.join("w4c.test.ts");
    fs::write(&ts_file, format!("import test from \"node:test\";\n{ts_src}")).expect("write ts");
    let node_out = Command::new("node").arg("--test").arg(&ts_file).output().expect("node --test");
    assert!(node_out.status.success(), "node ref failed:\n{}", String::from_utf8_lossy(&node_out.stderr));
    let _ = fs::remove_dir_all(&tmp);

    if let Some(slime) = find_slime_bin() {
        run_slime_test(&slime, "ts_w4c", &m.slime_source);
    }
}
