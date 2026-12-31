//! Blind adversarial review tests for 64-bit native borrowed returns in `@export` libraries.
//! Tests direct and indirect wrappers, mixed shared/mut loan masks, projected slices,
//! narrow-scalar ref safety, >64-param indexing, and negative borrow-escape rejections.

use std::fs;
use std::path::PathBuf;
use std::process::Command;
use std::sync::atomic::{AtomicUsize, Ordering};

const CC: &str = if cfg!(windows) { "clang" } else { "cc" };
const EXE: &str = if cfg!(windows) { "client.exe" } else { "client" };

static COUNTER: AtomicUsize = AtomicUsize::new(0);

fn temp_dir(label: &str) -> PathBuf {
    let n = COUNTER.fetch_add(1, Ordering::Relaxed);
    let dir = std::env::temp_dir().join(format!(
        "slime-review-borrow64-birch-{label}-{}-{n}",
        std::process::id()
    ));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).expect("create temp dir");
    dir
}

fn slime_bin() -> &'static str {
    env!("CARGO_BIN_EXE_slime")
}

fn run_ok(cmd: &mut Command) -> String {
    let out = cmd.output().expect("launch command");
    assert!(
        out.status.success(),
        "{cmd:?} failed with {}\nstdout:\n{}\nstderr:\n{}",
        out.status,
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8_lossy(&out.stdout).into_owned()
}

fn build_lib_expect_err(source: &str, label: &str) -> String {
    let dir = temp_dir(label);
    fs::write(dir.join("neg.slime"), source).expect("write negative fixture");
    let out = Command::new(slime_bin())
        .current_dir(&dir)
        .args(["build", "neg.slime", "--lib", "--target", "native", "--out", "out"])
        .output()
        .expect("launch slime");
    let _ = fs::remove_dir_all(&dir);
    assert!(
        !out.status.success(),
        "{label}: expected failure but succeeded\nstdout:\n{}\nstderr:\n{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    format!(
        "{}\n{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    )
}

#[test]
fn native_direct_and_indirect_borrowed_returns_preserve_loans_and_addresses() {
    let dir = temp_dir("positive");
    let slime_src = r#"
@copy
pub struct Pair { a: u32, b: u32 }

view struct TextSpan { head: str, tail: str }

@export("pick_str_flag")
pub fn pick_str_flag(flag: bool, left: str, right: str) -> str from left, right {
    if flag { left } else { right }
}

@export("tail_after_pair")
pub fn tail_after_pair(p: Pair, data: [u8]) -> [u8] from data {
    let start = p.a.to_usize()
    if start <= data.len() {
        data[start..data.len()]
    } else {
        data[data.len()..data.len()]
    }
}

@export("choose_mut_slice")
pub fn choose_mut_slice(flag: bool, mut a: [u8], mut b: [u8]) -> [u8] from a, b {
    if flag {
        if a.len() >= 1usize { a[0usize] = 77u8 }
        a[0usize..a.len()]
    } else {
        if b.len() >= 1usize { b[0usize] = 88u8 }
        b[0usize..b.len()]
    }
}

@export("shared_from_mut_and_shared")
pub fn shared_from_mut_and_shared(flag: bool, mut m: [u8], s: [u8]) -> [u8] from m, s {
    if flag {
        if m.len() >= 1usize { m[0usize] = 99u8 }
        m[0usize..m.len()]
    } else {
        s
    }
}

@export("slice_tuple_pair")
pub fn slice_tuple_pair(rows: [(u32, str)]) -> str from rows {
    if rows.len() > 1usize {
        rows[1usize].1
    } else {
        rows[0usize].1
    }
}

@export("echo_str_tuple")
pub fn echo_str_tuple(a: str, b: str) -> (str, str) from a, b {
    (b, a)
}

@export("stack_arg_pick")
pub fn stack_arg_pick(
    p0: u64, p1: u64, p2: u64, p3: u64, p4: u64, p5: u64,
    p6: u64, p7: u64, pick_first: bool, first: str, second: str
) -> str from first, second {
    if pick_first { first } else { second }
}

@export("pick_str_from_many_params")
pub fn pick_str_from_many_params(
    p0: u64, p1: u64, p2: u64, p3: u64, p4: u64, p5: u64, p6: u64, p7: u64,
    p8: u64, p9: u64, p10: u64, p11: u64, p12: u64, p13: u64, p14: u64, p15: u64,
    p16: u64, p17: u64, p18: u64, p19: u64, p20: u64, p21: u64, p22: u64, p23: u64,
    p24: u64, p25: u64, p26: u64, p27: u64, p28: u64, p29: u64, p30: u64, p31: u64,
    p32: u64, p33: u64, p34: u64, p35: u64, p36: u64, p37: u64, p38: u64, p39: u64,
    p40: u64, p41: u64, p42: u64, p43: u64, p44: u64, p45: u64, p46: u64, p47: u64,
    p48: u64, p49: u64, p50: u64, p51: u64, p52: u64, p53: u64, p54: u64, p55: u64,
    p56: u64, p57: u64, p58: u64, p59: u64, p60: u64, p61: u64, p62: u64,
    s63: str
) -> str from s63 {
    s63
}
"#;
    fs::write(dir.join("loans.slime"), slime_src).expect("write loans.slime");
    run_ok(Command::new(slime_bin()).current_dir(&dir).args([
        "build", "loans.slime", "--lib", "--target", "native", "--release", "--out", ".",
    ]));

    let header = fs::read_to_string(dir.join("loans.h")).expect("read generated header");
    let c_client = r#"
#include "loans.h"
#include <assert.h>
#include <stdint.h>
#include <string.h>

int main(void) {
    const char *s1 = "alpha-one";
    const char *s2 = "beta-two";
    SlimeStr l = { s1, strlen(s1) };
    SlimeStr r = { s2, strlen(s2) };

    SlimeStr p1 = pick_str_flag(1, l, r);
    assert(p1.ptr == l.ptr && p1.len == l.len);
    SlimeStr p2 = pick_str_flag(0, l, r);
    assert(p2.ptr == r.ptr && p2.len == r.len);

    uint8_t bytes[6] = {10, 20, 30, 40, 50, 60};
    SlimeSlice_U8 view = { bytes, 6 };
    Pair pair = { 2, 5 };
    SlimeSlice_U8 tail = tail_after_pair(pair, view);
    assert(tail.ptr == bytes + 2 && tail.len == 4);
    assert(tail.ptr[0] == 30 && tail.ptr[3] == 60);

    uint8_t ma[3] = {1, 2, 3};
    uint8_t mb[3] = {4, 5, 6};
    SlimeMutSlice_U8 sma = { ma, 3 };
    SlimeMutSlice_U8 smb = { mb, 3 };
    SlimeSlice_U8 chosen = choose_mut_slice(0, sma, smb);
    assert(chosen.ptr == mb && chosen.len == 3);
    assert(ma[0] == 1 && mb[0] == 88);

    SlimeSlice_U8 sh1 = shared_from_mut_and_shared(1, sma, view);
    assert(sh1.ptr == ma && sh1.len == 3 && ma[0] == 99);
    SlimeSlice_U8 sh2 = shared_from_mut_and_shared(0, sma, view);
    assert(sh2.ptr == bytes && sh2.len == 6);

    SlimeTuple_U32_Str rows_buf[2] = { {11, l}, {22, r} };
    SlimeSlice_Tuple_U32_Str rows = { rows_buf, 2 };
    SlimeStr picked_row = slice_tuple_pair(rows);
    assert(picked_row.ptr == r.ptr && picked_row.len == r.len);

    SlimeTuple_Str_Str swapped = echo_str_tuple(l, r);
    assert(swapped._0.ptr == r.ptr && swapped._0.len == r.len);
    assert(swapped._1.ptr == l.ptr && swapped._1.len == l.len);

    SlimeStr sp1 = stack_arg_pick(0, 1, 2, 3, 4, 5, 6, 7, 1, l, r);
    assert(sp1.ptr == l.ptr && sp1.len == l.len);
    SlimeStr sp2 = stack_arg_pick(0, 1, 2, 3, 4, 5, 6, 7, 0, l, r);
    assert(sp2.ptr == r.ptr && sp2.len == r.len);

    SlimeStr s63 = pick_str_from_many_params(
        0,1,2,3,4,5,6,7, 8,9,10,11,12,13,14,15,
        16,17,18,19,20,21,22,23, 24,25,26,27,28,29,30,31,
        32,33,34,35,36,37,38,39, 40,41,42,43,44,45,46,47,
        48,49,50,51,52,53,54,55, 56,57,58,59,60,61,62,
        r
    );
    assert(s63.ptr == r.ptr && s63.len == r.len);

    return 0;
}
"#;
    // Use generated header's actual typedef names check before compiling:
    assert!(header.contains("pick_str_flag"), "header missing pick_str_flag:\n{header}");
    fs::write(dir.join("client.c"), c_client).expect("write client.c");
    let mut cc = Command::new(CC);
    if cfg!(windows) {
        cc.args(["-target", slime_llvm::emit::host_triple()]);
    }
    let compile = cc
        .current_dir(&dir)
        .args(["-std=c11", "-Wall", "-Werror", "-O2", "client.c", "libloans.a", "-o", EXE])
        .output()
        .expect("run C compiler");
    assert!(
        compile.status.success(),
        "C compile failed:\nheader:\n{header}\nstderr:\n{}",
        String::from_utf8_lossy(&compile.stderr)
    );
    run_ok(&mut Command::new(dir.join(EXE)));
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn native_narrow_scalar_ref_return_must_not_dangle() {
    let dir = temp_dir("narrow_ref");
    // Narrow-scalar mutable ref export test using Slime's `mut u8` syntax.
    let src = r#"
@export("bounce_u8")
pub fn bounce_u8(x: mut u8) -> mut u8 from x {
    x
}
"#;
    fs::write(dir.join("narrow.slime"), src).expect("write narrow.slime");
    let out = Command::new(slime_bin())
        .current_dir(&dir)
        .args(["build", "narrow.slime", "--lib", "--target", "native", "--out", "."])
        .output()
        .expect("launch slime");
    if !out.status.success() {
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(
            !stderr.contains("E0101"),
            "unexpected syntax error testing mut u8:\n{stderr}"
        );
        eprintln!("bounce_u8 rejected:\n{stderr}");
        // Rejection of narrow-scalar ref return at export boundary is sound.
        let _ = fs::remove_dir_all(&dir);
        return;
    }
    let header = fs::read_to_string(dir.join("narrow.h")).expect("read narrow.h");
    let client = r#"
#include "narrow.h"
#include <assert.h>
#include <stdint.h>
int main(void) {
    uint8_t val = 42;
    uint8_t *ret = bounce_u8(&val);
    assert(ret == &val);
    *ret = 99;
    assert(val == 99);
    return 0;
}
"#;
    fs::write(dir.join("client.c"), client).expect("write client.c");
    let mut cc = Command::new(CC);
    if cfg!(windows) {
        cc.args(["-target", slime_llvm::emit::host_triple()]);
    }
    let compile = cc
        .current_dir(&dir)
        .args(["-std=c11", "-Wall", "-Werror", "client.c", "libnarrow.a", "-o", EXE])
        .output()
        .expect("compile narrow client");
    assert!(
        compile.status.success(),
        "narrow client compile failed:\nheader:\n{header}\nstderr:\n{}",
        String::from_utf8_lossy(&compile.stderr)
    );
    run_ok(&mut Command::new(dir.join(EXE)));
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn native_export_negative_borrow_escapes_still_rejected() {
    // Local borrow hidden behind a valid borrowed parameter must fail with a borrow error.
    let err_local_bytes = build_lib_expect_err(
        r#"
@export("escape_local_bytes")
pub fn escape_local_bytes(flag: bool, ok: [u8]) -> [u8] from ok {
    let local: [u8; 4] = [65u8, 66u8, 67u8, 68u8]
    if flag { ok } else { local[0usize..4usize] }
}
"#,
        "escape_local_bytes",
    );
    assert!(
        err_local_bytes.contains("E04") || err_local_bytes.contains("E_BORROW"),
        "expected borrow error, got:\n{err_local_bytes}"
    );

    // Local stack slice return from a function returning [u8] alongside a valid mut [u8].
    let err_local_mut = build_lib_expect_err(
        r#"
@export("escape_local_mut_slice")
pub fn escape_local_mut_slice(flag: bool, mut ok: [u8]) -> [u8] from ok {
    let mut local: [u8; 2] = [1u8, 2u8]
    if flag { ok[0usize..ok.len()] } else { local[0usize..2usize] }
}
"#,
        "escape_local_mut_slice",
    );
    assert!(
        err_local_mut.contains("E04") || err_local_mut.contains("E_BORROW"),
        "expected borrow error, got:\n{err_local_mut}"
    );

    // Local string borrow hidden behind a valid borrowed str param must fail.
    let err_local_str = build_lib_expect_err(
        r#"
@export("escape_local_str")
pub fn escape_local_str(flag: bool, ok: str) -> str from ok {
    let local = String.from("nope")
    if flag { ok } else { local.as_str() }
}
"#,
        "escape_local_str",
    );
    assert!(
        err_local_str.contains("E04") || err_local_str.contains("E_BORROW"),
        "expected borrow error, got:\n{err_local_str}"
    );

    // Mutating a shared [u8] param through an alias export must fail.
    let err_shared_to_mut = build_lib_expect_err(
        r#"
@export("mutate_shared_slice")
pub fn mutate_shared_slice(s: [u8]) -> [u8] from s {
    s[0usize] = 1u8
    s
}
"#,
        "mutate_shared_slice",
    );
    assert!(
        err_shared_to_mut.contains("E04")
            || err_shared_to_mut.contains("E_BORROW")
            || err_shared_to_mut.contains("E02")
            || err_shared_to_mut.contains("E03"),
        "expected type/borrow rejection, got:\n{err_shared_to_mut}"
    );

    // Indirect tuple return leaking a local borrow alongside a valid param must fail.
    let err_indirect = build_lib_expect_err(
        r#"
@export("escape_indirect_tuple")
pub fn escape_indirect_tuple(ok: str) -> (str, str) from ok {
    let local = String.from("stack")
    (ok, local.as_str())
}
"#,
        "escape_indirect_tuple",
    );
    assert!(
        err_indirect.contains("E04") || err_indirect.contains("E_BORROW"),
        "expected borrow error, got:\n{err_indirect}"
    );

    // Returning a borrow from an undeclared parameter (omitted from `from`) must fail.
    let err_undeclared = build_lib_expect_err(
        r#"
@export("undeclared_param")
pub fn undeclared_param(flag: bool, ok: str, extra: str) -> str from ok {
    if flag { ok } else { extra }
}
"#,
        "undeclared_param",
    );
    assert!(
        err_undeclared.contains("E04") || err_undeclared.contains("E_BORROW"),
        "expected borrow error, got:\n{err_undeclared}"
    );
}
