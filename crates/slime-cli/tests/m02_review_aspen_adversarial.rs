//! Blind adversarial review tests for PR #503 (`grad` over structs, arrays, and mixed tuples).

use std::fs;
use std::path::PathBuf;
use std::process::{Command, Output};
use std::sync::atomic::{AtomicUsize, Ordering};

static CASE_ID: AtomicUsize = AtomicUsize::new(0);

fn slime_bin() -> PathBuf {
    PathBuf::from(env!("CARGO_BIN_EXE_slime"))
}

fn temp_dir(label: &str) -> PathBuf {
    let id = CASE_ID.fetch_add(1, Ordering::Relaxed);
    let dir = std::env::temp_dir().join(format!(
        "slime_m02_aspen_{label}_{}_{id}",
        std::process::id()
    ));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).expect("create temp dir");
    dir
}

fn run_slime(args: &[&str]) -> Output {
    Command::new(slime_bin())
        .args(args)
        .output()
        .expect("spawn slime")
}

fn assert_ok(out: &Output, ctx: &str) -> String {
    let stdout = String::from_utf8_lossy(&out.stdout).into_owned();
    let stderr = String::from_utf8_lossy(&out.stderr).into_owned();
    assert!(
        out.status.success(),
        "{ctx} failed ({:?}):\nstdout:\n{stdout}\nstderr:\n{stderr}",
        out.status.code()
    );
    assert!(
        !stderr.contains("panicked") && !stderr.contains("ICE"),
        "{ctx} panicked:\n{stderr}"
    );
    stdout
}

fn check_positive_all_backends(label: &str, src: &str) {
    let dir = temp_dir(label);
    let file = dir.join("case.slime");
    fs::write(&file, src).expect("write slime source");
    let file_s = file.to_str().expect("utf8 path");

    let vm = run_slime(&["run", file_s, "--backend", "vm", "--no-record", "--io-mode", "memory"]);
    let _ = assert_ok(&vm, &format!("{label} [vm]"));

    let jit = run_slime(&["run", file_s, "--backend", "jit", "--no-record", "--io-mode", "memory"]);
    let _ = assert_ok(&jit, &format!("{label} [jit]"));

    let bin = dir.join("native_out");
    let bin_s = bin.to_str().expect("utf8 bin path");
    let build = run_slime(&[
        "build",
        file_s,
        "--target",
        "native",
        "--release",
        "--out",
        bin_s,
    ]);
    assert_ok(&build, &format!("{label} [native build]"));
    let exe_path = bin.join(if cfg!(windows) { "case.exe" } else { "case" });
    let native = Command::new(&exe_path).output().expect("run native binary");
    let _ = assert_ok(&native, &format!("{label} [native run]"));

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn deeply_nested_mixed_structs_with_i32_u32_bool_match_fd_and_zero_non_floats() {
    let src = r#"
@copy
struct Tag {
    id: i32,
    active: bool,
}

@copy
struct Leaf {
    w: f64,
    code: u32,
    flag: bool,
    tag: Tag,
}

@copy
struct Root {
    bias: f64,
    leaf: Leaf,
    pair: (f64, f64),
    non_diff_pair: (i32, bool),
    counts: [i32; 2],
}

fn near(a: f64, b: f64) -> bool {
    abs(a - b) <= 1.0e-5 * (1.0 + abs(b))
}

fn objective(r: Root) -> f64 {
    let scale = if r.leaf.flag { 2.0 } else { 1.0 }
    let bonus = r.leaf.tag.id.to_f64() * 0.1 + r.counts[0].to_f64()
    scale * (r.bias * r.leaf.w + r.pair.0 * r.pair.0 + 3.0 * r.pair.1 * r.leaf.w) + bonus
}

pub fn main() -> i32 {
    let r = Root {
        bias: 1.5,
        leaf: Leaf {
            w: 2.0,
            code: 42u32,
            flag: true,
            tag: Tag { id: 7i32, active: true },
        },
        pair: (3.0, -4.0),
        non_diff_pair: (9i32, true),
        counts: [5i32, 6i32],
    }
    let (val, g) = grad(objective)(r)
    if !near(val, objective(r)) { return 1 }
    let h = 1.0e-6
    let mut rp = r
    let mut rm = r
    rp.bias = r.bias + h
    rm.bias = r.bias - h
    if !near(g.bias, (objective(rp) - objective(rm)) / (2.0 * h)) { return 2 }
    rp = r
    rm = r
    rp.leaf.w = r.leaf.w + h
    rm.leaf.w = r.leaf.w - h
    if !near(g.leaf.w, (objective(rp) - objective(rm)) / (2.0 * h)) { return 3 }
    rp = r
    rm = r
    rp.pair.0 = r.pair.0 + h
    rm.pair.0 = r.pair.0 - h
    if !near(g.pair.0, (objective(rp) - objective(rm)) / (2.0 * h)) { return 4 }
    rp = r
    rm = r
    rp.pair.1 = r.pair.1 + h
    rm.pair.1 = r.pair.1 - h
    if !near(g.pair.1, (objective(rp) - objective(rm)) / (2.0 * h)) { return 5 }

    if g.leaf.code != 0u32 { return 6 }
    if g.leaf.flag { return 7 }
    if g.leaf.tag.id != 0i32 { return 8 }
    if g.leaf.tag.active { return 9 }
    if g.non_diff_pair.0 != 0i32 || g.non_diff_pair.1 { return 10 }
    if g.counts[0] != 0i32 || g.counts[1] != 0i32 { return 11 }
    0
}
"#;
    check_positive_all_backends("nested_mixed_structs", src);
}

#[test]
fn struct_with_char_and_narrow_ints_must_zero_cleanly_not_emit_unit() {
    let src = r#"
@copy
struct Meta {
    x: f64,
    ch: char,
    b: u8,
    s: i16,
    n: usize,
}

fn f(m: Meta) -> f64 {
    m.x * m.x + m.b.to_f64() + m.s.to_f64()
}

pub fn main() -> i32 {
    let m = Meta { x: 2.5, ch: 'z', b: 7u8, s: -3i16, n: 9usize }
    let (v, g) = grad(f)(m)
    if abs(v - f(m)) > 1.0e-6 { return 1 }
    if abs(g.x - 5.0) > 1.0e-5 { return 2 }
    if g.ch != '\0' { return 3 }
    if g.b != 0u8 { return 4 }
    if g.s != 0i16 { return 5 }
    if g.n != 0usize { return 6 }
    0
}
"#;
    check_positive_all_backends("char_and_narrow_ints", src);
}

#[test]
fn multi_arg_struct_repeated_grad_calls_and_array_of_structs() {
    let src = r#"
@copy
struct Cell {
    x: f64,
    weight: i32,
}

@copy
struct Params {
    gain: f64,
    enabled: bool,
}

fn near(a: f64, b: f64) -> bool {
    abs(a - b) <= 1.0e-5 * (1.0 + abs(b))
}

fn pair_loss(a: Params, scale: f64, b: Params) -> f64 {
    let ea = if a.enabled { 1.0 } else { 0.5 }
    let eb = if b.enabled { 2.0 } else { 1.0 }
    ea * a.gain * a.gain * scale + eb * b.gain * a.gain
}

fn array_loss(cells: [Cell; 3]) -> f64 {
    let mut acc = 0.0
    for i in 0..3 {
        let w = cells[i].weight.to_f64()
        acc = acc + w * cells[i].x * cells[i].x
    }
    acc
}

pub fn main() -> i32 {
    let a = Params { gain: 2.0, enabled: true }
    let b = Params { gain: -3.0, enabled: true }
    let (v1, (ga1, gs1, gb1)) = grad(pair_loss)(a, 4.0, b)
    let (v2, (ga2, gs2, gb2)) = grad(pair_loss)(a, 1.5, b)
    if !near(v1, pair_loss(a, 4.0, b)) || !near(v2, pair_loss(a, 1.5, b)) { return 1 }
    if !near(ga1.gain, 10.0) || !near(gs1, 4.0) || !near(gb1.gain, 4.0) { return 2 }
    if ga1.enabled || gb1.enabled { return 3 }
    if !near(ga2.gain, 0.0) || !near(gs2, 4.0) || !near(gb2.gain, 4.0) { return 4 }

    let cells = [
        Cell { x: 1.5, weight: 2i32 },
        Cell { x: -2.0, weight: 3i32 },
        Cell { x: 4.0, weight: 1i32 },
    ]
    let (vl, gcells) = grad(array_loss)(cells)
    if !near(vl, array_loss(cells)) { return 5 }
    if !near(gcells[0].x, 6.0) || !near(gcells[1].x, -12.0) || !near(gcells[2].x, 8.0) { return 6 }
    if gcells[0].weight != 0i32 || gcells[1].weight != 0i32 || gcells[2].weight != 0i32 { return 7 }
    0
}
"#;
    check_positive_all_backends("multi_arg_and_array", src);
}

#[test]
fn mixed_tuples_with_multiple_floats_non_floats_and_all_int_structs() {
    let src = r#"
@copy
struct OnlyInt {
    k: i32,
    ok: bool,
}

@copy
struct Boxed {
    v: f64,
    id: u32,
}

fn near(a: f64, b: f64) -> bool {
    abs(a - b) <= 1.0e-5 * (1.0 + abs(b))
}

fn multi_tup(t: (f64, i32, f64, bool)) -> f64 {
    let (x, k, y, on) = t
    let m = if on { 1.0 } else { 0.0 }
    m * (x * y + k.to_f64() * y * y)
}

fn struct_tup(t: (Boxed, OnlyInt, Boxed)) -> f64 {
    let (a, tag, b) = t
    if tag.ok {
        a.v * b.v + tag.k.to_f64() * a.v
    } else {
        0.0
    }
}

fn single_float_tup(t: (OnlyInt, f64)) -> f64 {
    let (tag, x) = t
    x * x * tag.k.to_f64()
}

pub fn main() -> i32 {
    let (v1, (gx, gy)) = grad(multi_tup)((2.0, 3i32, -5.0, true))
    if !near(v1, 65.0) || !near(gx, -5.0) || !near(gy, -28.0) { return 1 }

    let (v2, (ga, gb)) = grad(struct_tup)((Boxed { v: 2.0, id: 1u32 }, OnlyInt { k: 4i32, ok: true }, Boxed { v: 3.0, id: 2u32 }))
    if !near(v2, 14.0) || !near(ga.v, 7.0) || !near(gb.v, 2.0) { return 2 }
    if ga.id != 0u32 || gb.id != 0u32 { return 3 }

    let (v3, gx_only) = grad(single_float_tup)((OnlyInt { k: 5i32, ok: true }, 3.0))
    if !near(v3, 45.0) || !near(gx_only, 30.0) { return 4 }
    0
}
"#;
    check_positive_all_backends("mixed_tuples", src);
}

#[test]
fn negative_controls_rejected_cleanly_without_ice() {
    let cases: &[(&str, &str)] = &[
        (
            "enum_param",
            r#"
@copy
enum Mode { A, B }
fn f(m: Mode, x: f64) -> f64 { match m { Mode.A => x, Mode.B => 2.0 * x } }
pub fn main() -> i32 { let _ = grad(f)(Mode.A, 1.0)
 0 }
"#,
        ),
        (
            "string_field",
            r#"
struct Named { label: String, x: f64 }
fn f(n: Named) -> f64 { n.x * n.x }
pub fn main() -> i32 { let _ = grad(f)(Named { label: String.from("hi"), x: 2.0 })
 0 }
"#,
        ),
        (
            "nested_mixed_tuple_in_struct",
            r#"
@copy
struct Bad { p: (f64, i32) }
fn f(b: Bad) -> f64 { b.p.0 * 2.0 }
pub fn main() -> i32 { let _ = grad(f)(Bad { p: (1.0, 2i32) })
 0 }
"#,
        ),
        (
            "nested_mixed_tuple_in_tuple",
            r#"
fn f(t: ((f64, i32), f64)) -> f64 { t.0.0 * t.1 }
pub fn main() -> i32 { let _ = grad(f)(((1.0, 2i32), 3.0))
 0 }
"#,
        ),
        (
            "mut_struct_param",
            r#"
@copy
struct S { x: f64 }
fn f(mut s: S) -> f64 { s.x = s.x + 1.0
 s.x * s.x }
pub fn main() -> i32 { let mut s = S { x: 2.0 }
 let _ = grad(f)(mut s)
 0 }
"#,
        ),
        (
            "indirect_closure_target",
            r#"
pub fn main() -> i32 {
    let g = fn(x: f64) -> f64 { x * x }
    let _ = grad(g)(2.0)
    0
}
"#,
        ),
    ];

    for (name, src) in cases {
        let dir = temp_dir(name);
        let file = dir.join("bad.slime");
        fs::write(&file, src).expect("write bad case");
        let out = run_slime(&["check", file.to_str().expect("utf8 path")]);
        let stderr = String::from_utf8_lossy(&out.stderr);
        let stdout = String::from_utf8_lossy(&out.stdout);
        assert!(
            !out.status.success(),
            "negative control `{name}` unexpectedly passed:\nstdout={stdout}\nstderr={stderr}"
        );
        assert!(
            !stderr.contains("panicked") && !stderr.contains("E_AD_INTERNAL") && !stderr.contains("ICE"),
            "negative control `{name}` panicked/ICE'd instead of clean error:\n{stderr}"
        );
        let _ = fs::remove_dir_all(&dir);
    }
}
