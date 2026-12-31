//! End-to-end compile-and-execute parity tests comparing C (`clang`), Go (`go run`),
//! and TypeScript (`node`) reference outputs against unedited Slime output from `slime-port`.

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

#[test]
fn c_wrapping_hash_and_for_continue_match_clang_and_pass_slime_test() {
    let c_src = r#"
#include <stdint.h>
#include <assert.h>

#define FNV_OFFSET 2166136261u
#define FNV_PRIME 16777619u

uint32_t xorshift32(uint32_t x) {
    x = x ^ (x << 13u);
    x = x ^ (x >> 17u);
    x = x ^ (x << 5u);
    return x;
}

uint32_t sum_skip_mult3(uint32_t n) {
    uint32_t acc = FNV_OFFSET;
    for (uint32_t i = 0u; i < n; i++) {
        if (i % 3u == 0u) {
            continue;
        }
        acc = (acc ^ i) * FNV_PRIME;
    }
    return acc;
}

void test_c_kernels(void) {
    assert(xorshift32(1u) == 270369u);
    assert(sum_skip_mult3(10u) == 295378962u);
}
"#;
    let m = port_source(SourceLang::C, c_src, "kernels.c", true).expect("port c");
    assert_eq!(m.clean_prod_fn_count(), 2, "diags: {:?}", m.diagnostics);
    assert_eq!(m.clean_test_fn_count(), 1, "diags: {:?}", m.diagnostics);

    let Some(slime) = find_slime_bin() else {
        return;
    };
    let tmp = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("z02_c_parity");
    let _ = fs::remove_dir_all(&tmp);
    fs::create_dir_all(&tmp).expect("mkdir");
    let c_main = tmp.join("ref.c");
    fs::write(
        &c_main,
        format!("{c_src}\n#include <stdio.h>\nint main(void){{ test_c_kernels(); printf(\"OK %u %u\\n\", xorshift32(1u), sum_skip_mult3(10u)); return 0; }}\n"),
    )
    .expect("write ref.c");
    let c_bin = tmp.join("ref");
    assert!(Command::new("clang")
        .args(["-std=c11", "-O2"])
        .arg(&c_main)
        .arg("-o")
        .arg(&c_bin)
        .status()
        .expect("clang")
        .success());
    assert!(Command::new(&c_bin).status().expect("run c ref").success());

    let slime_file = tmp.join("kernels.slime");
    fs::write(&slime_file, &m.slime_source).expect("write slime");
    let st = Command::new(&slime)
        .args(["test"])
        .arg(&slime_file)
        .arg("--no-record")
        .output()
        .expect("slime test");
    assert!(
        st.status.success(),
        "C->Slime test failed:\n{}\nstdout:\n{}\nstderr:\n{}",
        m.slime_source,
        String::from_utf8_lossy(&st.stdout),
        String::from_utf8_lossy(&st.stderr)
    );
    let _ = fs::remove_dir_all(&tmp);
}

#[test]
fn go_iota_wrapping_and_result_match_go_and_pass_slime_test() {
    let go_src = r#"
package demo

import (
    "errors"
    "testing"
)

const (
    FlagNone = iota
    FlagRead
    FlagWrite
)

func safeDiv(a int64, b int64) (int64, error) {
    if b == 0 {
        return 0, errors.New("div_zero")
    }
    return a / b, nil
}

func foldOdd(n uint32) uint32 {
    acc := uint32(17)
    for i := uint32(0); i < n; i++ {
        if i%2 == 0 {
            continue
        }
        acc = acc*31 + i
    }
    return acc
}

func TestGoPort(t *testing.T) {
    if FlagWrite != 2 {
        t.Fatal("iota mismatch")
    }
    if foldOdd(10) != 487713492 {
        t.Fatal("foldOdd mismatch")
    }
}
"#;
    let m = port_source(SourceLang::Go, go_src, "demo_test.go", true).expect("port go");
    assert_eq!(m.result_conversions, 1);
    assert!(m.slime_source.contains("-> Result<i64, str>"));
    assert_eq!(m.clean_prod_fn_count(), 2, "diags: {:?}", m.diagnostics);
    assert_eq!(m.clean_test_fn_count(), 1, "diags: {:?}", m.diagnostics);

    let Some(slime) = find_slime_bin() else {
        return;
    };
    let tmp = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("z02_go_parity");
    let _ = fs::remove_dir_all(&tmp);
    fs::create_dir_all(&tmp).expect("mkdir");
    fs::write(tmp.join("go.mod"), "module example.com/z02demo\ngo 1.21\n").expect("go.mod");
    fs::write(tmp.join("demo_test.go"), go_src).expect("demo_test.go");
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

    let slime_file = tmp.join("demo.slime");
    fs::write(&slime_file, &m.slime_source).expect("write slime");
    let st = Command::new(&slime)
        .args(["test"])
        .arg(&slime_file)
        .arg("--no-record")
        .output()
        .expect("slime test");
    assert!(
        st.status.success(),
        "Go->Slime test failed:\n{}\nstdout:\n{}\nstderr:\n{}",
        m.slime_source,
        String::from_utf8_lossy(&st.stdout),
        String::from_utf8_lossy(&st.stderr)
    );
    let _ = fs::remove_dir_all(&tmp);
}

#[test]
fn ts_functions_union_and_test_match_node_and_pass_slime_test() {
    let ts_src = r#"
import assert from "node:assert";

export type Shape = { kind: "Circle"; r: number } | { kind: "Rect"; w: number; h: number };

export function clamp(x: number, lo: number, hi: number): number {
    if (x < lo) {
        return lo;
    }
    if (x > hi) {
        return hi;
    }
    return x;
}

export function sumRange(n: number): number {
    let acc: number = 0;
    for (let i: number = 0; i < n; i++) {
        if (i === 3) {
            continue;
        }
        acc += i;
    }
    return acc;
}

test("ts clamp and loop", () => {
    assert.strictEqual(clamp(15, 0, 10), 10);
    assert.strictEqual(clamp(-2, 0, 10), 0);
    assert.strictEqual(sumRange(6), 12);
});
"#;
    let m = port_source(SourceLang::TypeScript, ts_src, "math.test.ts", true).expect("port ts");
    assert!(m.slime_source.contains("enum Shape"));
    assert_eq!(m.clean_prod_fn_count(), 2, "diags: {:?}", m.diagnostics);
    assert_eq!(m.clean_test_fn_count(), 1, "diags: {:?}", m.diagnostics);

    let Some(slime) = find_slime_bin() else {
        return;
    };
    let tmp = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("z02_ts_parity");
    let _ = fs::remove_dir_all(&tmp);
    fs::create_dir_all(&tmp).expect("mkdir");
    let ts_file = tmp.join("math.test.ts");
    fs::write(
        &ts_file,
        format!("import test from \"node:test\";\n{ts_src}"),
    )
    .expect("write ts");
    let node_out = Command::new("node")
        .arg("--test")
        .arg(&ts_file)
        .output()
        .expect("node --test");
    assert!(
        node_out.status.success(),
        "node ref failed:\n{}\n{}",
        String::from_utf8_lossy(&node_out.stdout),
        String::from_utf8_lossy(&node_out.stderr)
    );

    let slime_file = tmp.join("math.slime");
    fs::write(&slime_file, &m.slime_source).expect("write slime");
    let st = Command::new(&slime)
        .args(["test"])
        .arg(&slime_file)
        .arg("--no-record")
        .output()
        .expect("slime test");
    assert!(
        st.status.success(),
        "TS->Slime test failed:\n{}\nstdout:\n{}\nstderr:\n{}",
        m.slime_source,
        String::from_utf8_lossy(&st.stdout),
        String::from_utf8_lossy(&st.stderr)
    );
    let _ = fs::remove_dir_all(&tmp);
}
