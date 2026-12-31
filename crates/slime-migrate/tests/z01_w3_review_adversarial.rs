//! Independent blind adversarial tests for Z01 Wave 3 (`v0.1.0/opt-z01-closure3`, commit `c837d102`).
//!
//! Probes edge cases across:
//! 1. `.wrapping_to_<T>()` cast soundness (float->int, char, unknown, untyped, ptr, overflow traps,
//!    all 12 concrete int types including `i128`/`u128`/`usize`/`isize` live vs Rust `as`).
//! 2. `is_proven_safe_deref` / `safe_ref_depth` / `bind_pat_safe_refs` / `for` iterators
//!    (raw ptrs, `*mut`, `Box<T>`, `Option<Box<T>>`, `Vec<Box<T>>`, newtype wrappers, qualified
//!    struct pats, local fn shadowing, `unsafe` blocks, cross-crate collisions).
//! 3. `Pat::Slice` lowering (empty, exact, rest-only, middle-rest boundary, guards, unreachable arm,
//!    named/guarded catchall, `let ... else` in loops, `Some([...])` mixed arms, nested `TupleStruct`,
//!    `TupleStruct` w/ subpat, negative literals, side-effect-once scrutinee, temp var collision,
//!    unsupported shapes).
//! 4. Submodule cycle breaker (`mod.rs -> child -> super`, `mod.rs -> b/mod.rs -> super`).
//! 5. Honest telemetry (`M_UNSAFE` never clean, dedup per fn, test fns excluded, `trusted_only_dirty_prod`).

use slime_migrate::{translate_crate, translate_source, MigrateOptions};
use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{SystemTime, UNIX_EPOCH};

fn slime_bin() -> PathBuf {
    if let Ok(p) = std::env::var("SLIME_BIN") {
        let pb = PathBuf::from(p);
        if pb.is_file() {
            return pb;
        }
    }
    let exe = PathBuf::from(env!("CARGO_BIN_EXE_slime-migrate"));
    let cand = exe
        .parent()
        .expect("bin dir")
        .join(if cfg!(windows) { "slime.exe" } else { "slime" });
    if cand.is_file() {
        return cand;
    }
    let ws = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .and_then(Path::parent)
        .expect("workspace root")
        .to_path_buf();
    for rel in ["target/release/slime", "target/debug/slime"] {
        let p = ws.join(rel);
        if p.is_file() {
            return p;
        }
    }
    panic!("build slime-cli first or set SLIME_BIN");
}

fn temp_dir(label: &str) -> PathBuf {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    let dir = std::env::temp_dir().join(format!(
        "slime_z01_w3_rev_{label}_{}_{nanos}",
        std::process::id()
    ));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).expect("mkdir");
    dir
}

fn run_slime_output(src: &str, label: &str) -> std::process::Output {
    let dir = temp_dir(label);
    let path = dir.join("main.slime");
    fs::write(&path, src).expect("write slime");
    let out = Command::new(slime_bin())
        .args(["run", path.to_str().expect("utf8")])
        .output()
        .expect("run slime");
    let _ = fs::remove_dir_all(&dir);
    out
}

fn run_slime_ok(src: &str, label: &str) -> String {
    let out = run_slime_output(src, label);
    assert!(
        out.status.success(),
        "slime run failed for {label}:\nsrc:\n{src}\nstdout:\n{}\nstderr:\n{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8_lossy(&out.stdout).into_owned()
}

#[derive(Debug)]
struct FnSnap<'a> {
    clean: bool,
    diag_codes: &'a [String],
}

fn fn_map(m: &slime_migrate::TranslatedModule) -> BTreeMap<&str, FnSnap<'_>> {
    m.functions
        .iter()
        .map(|f| {
            assert_eq!(f.clean, f.diag_codes.is_empty(), "inconsistent clean flag on {}", f.name);
            (
                f.name.as_str(),
                FnSnap {
                    clean: f.clean,
                    diag_codes: &f.diag_codes,
                },
            )
        })
        .collect()
}

#[test]
fn blind_wrapping_casts_never_emit_for_non_int_and_match_rust_for_128bit_and_traps() {
    let rs = r#"
pub fn f64_to_u8(x: f64) -> u8 { x as u8 }
pub fn f64_to_u32(x: f64) -> u32 { x as u32 }
pub fn f64_to_u64(x: f64) -> u64 { x as u64 }
pub fn f64_to_u128(x: f64) -> u128 { x as u128 }
pub fn f32_to_i8(x: f32) -> i8 { x as i8 }
pub fn f32_to_i128(x: f32) -> i128 { x as i128 }
pub fn f64_to_usize(x: f64) -> usize { x as usize }
pub fn f64_to_isize(x: f64) -> isize { x as isize }
pub fn char_to_i8(c: char) -> i8 { c as i8 }
pub fn char_to_u16(c: char) -> u16 { c as u16 }
pub fn ptr_to_usize(p: *const i32) -> usize { p as usize }
pub fn mut_ptr_to_u64(p: *mut u8) -> u64 { p as u64 }
pub fn untyped_local_to_u8() -> u8 {
    let x = 300;
    x as u8
}
pub fn unknown_call_to_i16() -> i16 {
    opaque_val() as i16
}
pub fn int_to_f32(x: i64) -> f32 { x as f32 }
pub fn add_then_wrap(a: u32, b: u32) -> u8 { (a + b) as u8 }
pub fn neg_i8_to_u16(x: i8) -> u16 { x as u16 }
pub fn neg_i8_to_u128(x: i8) -> u128 { x as u128 }
pub fn u128_to_i8(x: u128) -> i8 { x as i8 }
pub fn i128_to_u8(x: i128) -> u8 { x as u8 }
pub fn u128_to_i128(x: u128) -> i128 { x as i128 }
pub fn i128_to_u128(x: i128) -> u128 { x as u128 }
pub fn u128_to_u32(x: u128) -> u32 { x as u32 }
pub fn i128_to_i64(x: i128) -> i64 { x as i64 }
"#;
    let m = translate_source(rs, "src/blind_casts.rs", &MigrateOptions::default()).expect("translate");
    let by = fn_map(&m);
    for must_flag in [
        "f64_to_u8",
        "f64_to_u32",
        "f64_to_u64",
        "f64_to_u128",
        "f32_to_i8",
        "f32_to_i128",
        "f64_to_usize",
        "f64_to_isize",
        "char_to_i8",
        "char_to_u16",
        "ptr_to_usize",
        "mut_ptr_to_u64",
        "untyped_local_to_u8",
        "unknown_call_to_i16",
        "int_to_f32",
    ] {
        assert!(
            by[must_flag].diag_codes.contains(&"M_LOSSY_CAST".to_owned()),
            "{must_flag} must flag M_LOSSY_CAST: {:?}\n{}",
            by[must_flag],
            m.slime_source
        );
    }
    // Never emit wrapping_to_ on float, char, ptr, or unknown expressions.
    for line in m.slime_source.lines() {
        if line.contains("wrapping_to_") {
            for bad in ["c.", "p.", "opaque_val()", "300"] {
                assert!(!line.contains(bad), "wrapping_to_ emitted on non-concrete-int line: {line}");
            }
        }
    }
    // Arithmetic overflow trap in `(a + b) as u8` must NOT be masked by wrapping_to_u8().
    assert!(
        m.slime_source.contains("(a + b).wrapping_to_u8()"),
        "expected checked add preserved before wrapping_to_u8:\n{}",
        m.slime_source
    );

    // Live-execute 128-bit & signed/unsigned widening casts and compare with Rust `as`.
    let exec_rs = r#"
pub fn add_then_wrap(a: u32, b: u32) -> u8 { (a + b) as u8 }
pub fn neg_i8_to_u16(x: i8) -> u16 { x as u16 }
pub fn neg_i8_to_u128(x: i8) -> u128 { x as u128 }
pub fn u128_to_i8(x: u128) -> i8 { x as i8 }
pub fn i128_to_u8(x: i128) -> u8 { x as u8 }
pub fn u128_to_i128(x: u128) -> i128 { x as i128 }
pub fn i128_to_u128(x: i128) -> u128 { x as u128 }
pub fn u128_to_u32(x: u128) -> u32 { x as u32 }
pub fn i128_to_i64(x: i128) -> i64 { x as i64 }
"#;
    let exec_m = translate_source(exec_rs, "src/exec_w.rs", &MigrateOptions::default()).expect("translate");
    let prog = format!(
        "{}\nfn main() {{\n\
           println(\"{{add_then_wrap(200u32, 100u32)}}\")\n\
           println(\"{{neg_i8_to_u16(-128i8)}}\")\n\
           println(\"{{neg_i8_to_u128(-1i8)}}\")\n\
           println(\"{{u128_to_i8(340282366920938463463374607431768211455u128)}}\")\n\
           println(\"{{i128_to_u8(-1i128)}}\")\n\
           println(\"{{u128_to_i128(340282366920938463463374607431768211455u128)}}\")\n\
           println(\"{{i128_to_u128(-1i128)}}\")\n\
           println(\"{{u128_to_u32(340282366920938463463374607431768211455u128)}}\")\n\
           println(\"{{i128_to_i64(-170141183460469231731687303715884105728i128)}}\")\n\
         }}\n",
        exec_m.slime_source
    );
    let out = run_slime_ok(&prog, "blind_128_casts");
    let got: Vec<&str> = out.lines().collect();
    assert_eq!(
        got,
        vec![
            ((200u32 + 100u32) as u8).to_string(),
            ((-128i8) as u16).to_string(),
            ((-1i8) as u128).to_string(),
            (u128::MAX as i8).to_string(),
            ((-1i128) as u8).to_string(),
            (u128::MAX as i128).to_string(),
            ((-1i128) as u128).to_string(),
            (u128::MAX as u32).to_string(),
            (i128::MIN as i64).to_string(),
        ]
    );

    // Overflow inside `(a + b) as u8` must STILL trap in Slime!
    let trap_prog = format!(
        "{}\nfn main() {{ println(\"{{add_then_wrap(4294967295u32, 1u32)}}\") }}\n",
        exec_m.slime_source
    );
    let trap_out = run_slime_output(&trap_prog, "blind_cast_trap");
    assert!(
        !trap_out.status.success(),
        "wrapping_to_u8 must NOT mask u32 addition overflow trap! stdout={} stderr={}",
        String::from_utf8_lossy(&trap_out.stdout),
        String::from_utf8_lossy(&trap_out.stderr)
    );
}

#[test]
fn blind_safe_deref_adversarial_probes() {
    let rs = r#"
pub struct Inner<'a> {
    pub r: &'a i32,
    pub mut_raw: *mut i32,
    pub const_raw: *const i32,
    pub raw_ref: &'a *mut i32,
    pub raw_of_ref: *const &'a i32,
    pub opt_box: Option<Box<i32>>,
    pub boxes: Vec<Box<i32>>,
    pub raw_ptrs: Vec<*mut i32>,
}

pub struct BoxWrap(pub Box<i32>);

pub fn get_safe_ref<'a>(x: &'a i32) -> &'a i32 { x }

impl<'a> Inner<'a> {
    pub fn deref_mut_raw(&self) -> i32 { *self.mut_raw }
    pub fn deref_raw_ref_once(&self) -> *mut i32 { *self.raw_ref }
    pub fn deref_raw_ref_twice(&self) -> i32 { **self.raw_ref }
    pub fn deref_raw_of_ref(&self) -> i32 { *self.raw_of_ref }
    pub fn deref_raw_of_ref_twice(&self) -> i32 { **self.raw_of_ref }
    pub fn deref_through_raw_base(p: *mut Inner<'a>) -> i32 { *(*p).r }
    pub fn deref_match_mut_raw_field(&self) -> i32 {
        match &self.mut_raw {
            p => **p,
        }
    }
    pub fn deref_match_raw_vec(&self) -> i32 {
        match &self.raw_ptrs {
            v => { let _ = v; *self.mut_raw }
        }
    }
    pub fn deref_for_raw_vec(&self) -> i32 {
        let mut acc = 0;
        for p in self.raw_ptrs.iter() {
            acc = acc + **p;
        }
        acc
    }
    pub fn deref_for_raw_vec_ref(&self) -> i32 {
        let mut acc = 0;
        for p in &self.raw_ptrs {
            acc = acc + **p;
        }
        acc
    }
    pub fn deref_iter_box_vec(&self) -> i32 {
        let mut acc = 0;
        for b in self.boxes.iter() {
            acc = acc + *b;
        }
        acc
    }
    pub fn deref_iter_box_vec_ref(&self) -> i32 {
        let mut acc = 0;
        for b in &self.boxes {
            acc = acc + *b;
        }
        acc
    }
    pub fn deref_match_opt_box(&self) -> i32 {
        match &self.opt_box {
            Some(b) => *b,
            None => 0,
        }
    }
    pub fn deref_match_box_wrap(w: &BoxWrap) -> i32 {
        match w {
            BoxWrap(b) => *b,
        }
    }
    pub fn deref_local_shadow_fn(get_safe_ref: fn() -> *mut i32) -> i32 {
        *get_safe_ref()
    }
    pub fn deref_match_qual_struct(&self) -> i32 {
        match self {
            mymod::Inner { mut_raw, .. } => *mut_raw,
        }
    }
    pub fn deref_in_unsafe_block(&self) -> i32 {
        unsafe { *self.r }
    }
    pub fn deref_parenthesized_raw(&self) -> i32 {
        *(self.const_raw)
    }
    pub fn deref_ref_to_raw_expr(&self) -> i32 {
        let rr = &self.mut_raw;
        **rr
    }
}
"#;
    let m = translate_source(rs, "src/blind_deref.rs", &MigrateOptions::default()).expect("translate");
    let by = fn_map(&m);

    // Core safety invariants: raw pointers / *mut / unsafe / over-derefs MUST ALWAYS flag M_DEREF.
    for must_flag in [
        "Inner.deref_mut_raw",
        "Inner.deref_raw_ref_once",
        "Inner.deref_raw_ref_twice",
        "Inner.deref_raw_of_ref",
        "Inner.deref_raw_of_ref_twice",
        "Inner.deref_through_raw_base",
        "Inner.deref_match_mut_raw_field",
        "Inner.deref_match_raw_vec",
        "Inner.deref_for_raw_vec",
        "Inner.deref_for_raw_vec_ref",
        "Inner.deref_in_unsafe_block",
        "Inner.deref_parenthesized_raw",
        "Inner.deref_ref_to_raw_expr",
    ] {
        assert!(
            by[must_flag].diag_codes.contains(&"M_DEREF".to_owned()),
            "CRITICAL: {must_flag} dropped M_DEREF! {:?}",
            by[must_flag]
        );
    }

    // Track whether the suspected Wave 3 soundness/consistency gaps actually reproduce.
    let mut findings = Vec::new();
    for probe in [
        "Inner.deref_iter_box_vec",
        "Inner.deref_iter_box_vec_ref",
        "Inner.deref_match_opt_box",
        "Inner.deref_match_box_wrap",
        "Inner.deref_local_shadow_fn",
        "Inner.deref_match_qual_struct",
    ] {
        if !by[probe].diag_codes.contains(&"M_DEREF".to_owned()) {
            findings.push(probe);
        }
    }
    eprintln!("BLIND_DEREF_GAPS={findings:?}");
    for probe in &findings {
        eprintln!("  gap {probe}: {:?}", by[probe]);
    }
    assert!(
        findings.is_empty(),
        "Wave 3 dropped M_DEREF on non-proven/Box/shadowed/qualified probes: {findings:?}"
    );
}

#[test]
fn blind_pat_slice_edge_cases_and_execution() {
    let rs = r#"
pub fn rest_only(s: &[i32]) -> i32 {
    match s {
        [rest @ ..] => rest.len() as i32,
    }
}

pub fn both_ends_rest(s: &[i32]) -> i32 {
    match s {
        [a, mid @ .., b] => a * 100 + (mid.len() as i32) * 10 + b,
        [only] => only,
        [] => -1,
    }
}

pub fn guarded_fallthrough(s: &[i32]) -> i32 {
    match s {
        [a, b] if a > b => a - b,
        [a, b] => b - a,
        other if other.len() == 3 => other[0] + other[1] + other[2],
        other => -(other.len() as i32),
    }
}

pub fn non_exhaustive_trap(s: &[i32]) -> i32 {
    match s {
        [1i32] => 10,
        [2i32] => 20,
    }
}

pub fn mixed_opt_arms(opt: Option<&[i32]>) -> i32 {
    match opt {
        Some([1i32, 2i32]) => 12,
        Some(v) => v.len() as i32,
        None => -99,
    }
}

pub fn let_else_in_loop(items: &[&[i32]]) -> i32 {
    let mut sum = 0;
    for s in items {
        let [a, b] = s else {
            continue;
        };
        sum = sum + a + b;
    }
    sum
}

pub fn match_with_nested_tuple_struct(s: &[Option<i32>]) -> i32 {
    match s {
        [Some(x), y] if x > 0 => x + y.unwrap_or(0),
        _ => -1,
    }
}

pub fn match_scrut_collision(s: &[i32]) -> i32 {
    let _m_scrut = 7;
    let _m_done = 3;
    match s {
        [a, b] => a + b + _m_scrut + _m_done,
        _ => _m_scrut,
    }
}

pub fn match_mut_bindings(s: &[i32]) -> i32 {
    match s {
        [mut a, mut rest @ ..] => {
            a = a + 10;
            a + (rest.len() as i32)
        }
        [] => 0,
    }
}
"#;
    let m = translate_source(rs, "src/blind_slices.rs", &MigrateOptions::default()).expect("translate");
    let by = fn_map(&m);
    for (name, rec) in &by {
        assert!(
            !rec.diag_codes.contains(&"M_UNSUPPORTED_PAT".to_owned()),
            "{name} unexpectedly flagged M_UNSUPPORTED_PAT: {rec:?} (clean={})\n{}",
            rec.clean,
            m.slime_source
        );
    }

    // Unsupported shapes MUST stay honestly flagged M_UNSUPPORTED_PAT.
    let bad_rs = r#"
pub fn bad_if_let(s: &[i32]) -> i32 {
    if let [a, b] = s { a + b } else { 0 }
}
pub fn bad_tuple_slice(a: i32, s: &[i32]) -> i32 {
    match (a, s) {
        (1, [x, ..]) => x,
        _ => 0,
    }
}
pub fn bad_subpat_in_slice(s: &[i32]) -> i32 {
    match s {
        [x @ 1..=3, ..] => x,
        _ => 0,
    }
}
pub fn bad_dup_binding(s: &[i32]) -> i32 {
    match s {
        [a, a] => a,
        _ => 0,
    }
}
pub fn bad_nested_subpat(s: &[Option<i32>]) -> i32 {
    match s {
        [Some(x @ 1i32), _] => x,
        _ => 0,
    }
}
"#;
    let bm = translate_source(bad_rs, "src/bad_slices.rs", &MigrateOptions::default()).expect("translate");
    let bby = fn_map(&bm);
    for must_flag in ["bad_subpat_in_slice", "bad_dup_binding"] {
        assert!(
            bby[must_flag].diag_codes.contains(&"M_UNSUPPORTED_PAT".to_owned()),
            "{must_flag} must flag M_UNSUPPORTED_PAT: {:?}",
            bby[must_flag]
        );
    }
    // Wave 4 genuinely lowers `if let [a, b] = s` and `match (a, s) { (1, [x, ..]) => x, _ => 0 }`.
    for now_lowered in ["bad_if_let", "bad_tuple_slice"] {
        assert!(
            !bby[now_lowered].diag_codes.contains(&"M_UNSUPPORTED_PAT".to_owned()),
            "{now_lowered} should lower cleanly in Wave 4: {:?}",
            bby[now_lowered]
        );
    }
    let lowered_rs = r#"
pub fn lowered_if_let(s: &[i32]) -> i32 {
    if let [a, b] = s { a + b } else { 0i32 }
}
pub fn lowered_tuple_slice(a: i32, s: &[i32]) -> i32 {
    match (a, s) {
        (1i32, [x, ..]) => x,
        _ => 0i32,
    }
}
"#;
    let lm = translate_source(lowered_rs, "src/lowered_slices.rs", &MigrateOptions::default()).expect("translate");
    let prog = format!(
        "{}\nfn main() {{\n\
           let two = [3i32, 4i32]\n\
           let one = [9i32]\n\
           println(\"{{lowered_if_let(two.as_slice())}}\")\n\
           println(\"{{lowered_if_let(one.as_slice())}}\")\n\
           println(\"{{lowered_tuple_slice(1i32, two.as_slice())}}\")\n\
           println(\"{{lowered_tuple_slice(2i32, two.as_slice())}}\")\n\
         }}\n",
        lm.slime_source
    );
    assert_eq!(run_slime_ok(&prog, "w4_lowered_slices").lines().collect::<Vec<_>>(), vec!["7", "0", "3", "0"]);
    eprintln!("BLIND_NESTED_SUBPAT={:?}\n{}", bby["bad_nested_subpat"], bm.slime_source);
    assert!(
        bby["bad_nested_subpat"].diag_codes.contains(&"M_UNSUPPORTED_PAT".to_owned()),
        "bad_nested_subpat must flag M_UNSUPPORTED_PAT: {:?}",
        bby["bad_nested_subpat"]
    );

    // Live-execute valid slice edge cases + side-effect-once scrutinee + non-exhaustive trap!
    let exec_rs = r#"
pub fn rest_only(s: &[i32]) -> i32 {
    match s {
        [rest @ ..] => rest.len() as i32,
    }
}
pub fn both_ends_rest(s: &[i32]) -> i32 {
    match s {
        [a, mid @ .., b] => a * 100 + (mid.len() as i32) * 10 + b,
        [only] => only,
        [] => -1,
    }
}
pub fn guarded_fallthrough(s: &[i32]) -> i32 {
    match s {
        [a, b] if a > b => a - b,
        [a, b] => b - a,
        other if other.len() == 3 => other[0] + other[1] + other[2],
        other => -(other.len() as i32),
    }
}
pub fn non_exhaustive_trap(s: &[i32]) -> i32 {
    match s {
        [1i32] => 10,
        [2i32] => 20,
    }
}
pub fn mixed_opt_arms(opt: Option<&[i32]>) -> i32 {
    match opt {
        Some([1i32, 2i32]) => 12,
        Some(v) => v.len() as i32,
        None => -99,
    }
}
pub fn match_with_nested_tuple_struct(s: &[Option<i32>]) -> i32 {
    match s {
        [Some(x), y] if x > 0 => x + y.unwrap_or(0),
        _ => -1,
    }
}
pub fn match_scrut_collision(s: &[i32]) -> i32 {
    let _m_scrut = 7;
    let _m_done = 3;
    match s {
        [a, b] => a + b + _m_scrut + _m_done,
        _ => _m_scrut,
    }
}
"#;
    let em = translate_source(exec_rs, "src/exec_bs.rs", &MigrateOptions::default()).expect("translate");
    let prog = format!(
        "{}\nfn main() {{\n\
           let empty: Vec<i32> = Vec.new()\n\
           let one = [9i32]\n\
           let two_asc = [3i32, 8i32]\n\
           let two_desc = [8i32, 3i32]\n\
           let three = [2i32, 5i32, 4i32]\n\
           let four = [1i32, 2i32, 3i32, 4i32]\n\
           let p12 = [1i32, 2i32]\n\
           let o_hit: [Option<i32>; 2] = [Some(5i32), Some(6i32)]\n\
           let o_neg: [Option<i32>; 2] = [Some(-1i32), Some(6i32)]\n\
           let o_none: [Option<i32>; 2] = [None, Some(6i32)]\n\
           println(\"{{rest_only(empty.as_slice())}}\")\n\
           println(\"{{rest_only(three.as_slice())}}\")\n\
           println(\"{{both_ends_rest(empty.as_slice())}}\")\n\
           println(\"{{both_ends_rest(one.as_slice())}}\")\n\
           println(\"{{both_ends_rest(two_asc.as_slice())}}\")\n\
           println(\"{{both_ends_rest(three.as_slice())}}\")\n\
           println(\"{{both_ends_rest(four.as_slice())}}\")\n\
           println(\"{{guarded_fallthrough(two_desc.as_slice())}}\")\n\
           println(\"{{guarded_fallthrough(two_asc.as_slice())}}\")\n\
           println(\"{{guarded_fallthrough(three.as_slice())}}\")\n\
           println(\"{{guarded_fallthrough(four.as_slice())}}\")\n\
           println(\"{{mixed_opt_arms(Some(p12.as_slice()))}}\")\n\
           println(\"{{mixed_opt_arms(Some(three.as_slice()))}}\")\n\
           println(\"{{mixed_opt_arms(None)}}\")\n\
           println(\"{{match_with_nested_tuple_struct(o_hit.as_slice())}}\")\n\
           println(\"{{match_with_nested_tuple_struct(o_neg.as_slice())}}\")\n\
           println(\"{{match_with_nested_tuple_struct(o_none.as_slice())}}\")\n\
           println(\"{{match_scrut_collision(two_asc.as_slice())}}\")\n\
         }}\n",
        em.slime_source
    );
    let out = run_slime_ok(&prog, "blind_slices");
    let got: Vec<&str> = out.lines().collect();
    assert_eq!(
        got,
        vec![
            "0", "3",
            "-1", "9", "308", "214", "124",
            "5", "5", "11", "-4",
            "12", "3", "-99",
            "11", "-1", "-1",
            "21",
        ]
    );

    // Non-exhaustive match arm must trap cleanly rather than return garbage.
    let trap_prog = format!(
        "{}\nfn main() {{ let t = [3i32]; println(\"{{non_exhaustive_trap(t.as_slice())}}\") }}\n",
        em.slime_source
    );
    let trap = run_slime_output(&trap_prog, "blind_slice_trap");
    assert!(
        !trap.status.success(),
        "non-exhaustive slice match must fail on unmatched slice"
    );

    // Scrutinee side-effect evaluated exactly once.
    let once_rs = r#"
pub fn match_once(mut calls: i32, s: &[i32]) -> i32 {
    let pick = || -> &[i32] { calls = calls + 1; s };
    let r = match pick() {
        [1i32] => 10,
        [2i32] => 20,
        [a, b] => a + b,
        _ => 0,
    };
    r * 10 + calls
}
"#;
    let om = translate_source(once_rs, "src/once.rs", &MigrateOptions::default()).expect("translate");
    assert!(
        om.slime_source.matches("pick()").count() == 1,
        "slice match scrutinee must be evaluated once:\n{}",
        om.slime_source
    );
}

#[test]
fn blind_telemetry_and_submod_and_cross_crate_collision() {
    let root = temp_dir("tel_xdep");
    let dep_a = root.join("dep_a");
    let dep_b = root.join("dep_b");
    let app = root.join("app");
    fs::create_dir_all(dep_a.join("src")).expect("mkdir");
    fs::create_dir_all(dep_b.join("src")).expect("mkdir");
    fs::create_dir_all(app.join("src/a/b")).expect("mkdir");

    fs::write(dep_a.join("Cargo.toml"), "[package]\nname=\"dep_a\"\nversion=\"0.1.0\"\nedition=\"2021\"\nlicense=\"MIT\"\n").expect("dep_a toml");
    fs::write(dep_a.join("src/lib.rs"), "pub fn clash_ref<'a>(x: &'a i32) -> &'a i32 { x }\n").expect("dep_a lib");
    fs::write(dep_b.join("Cargo.toml"), "[package]\nname=\"dep_b\"\nversion=\"0.1.0\"\nedition=\"2021\"\nlicense=\"MIT\"\n").expect("dep_b toml");
    fs::write(dep_b.join("src/lib.rs"), "pub fn clash_ref(p: *mut i32) -> *mut i32 { p }\n").expect("dep_b lib");

    fs::write(
        app.join("Cargo.toml"),
        "[package]\nname=\"app\"\nversion=\"0.1.0\"\nedition=\"2021\"\nlicense=\"MIT\"\n[dependencies]\ndep_a={path=\"../dep_a\"}\ndep_b={path=\"../dep_b\"}\n",
    ).expect("app toml");
    fs::write(app.join("src/lib.rs"), "pub mod a;\n").expect("app lib");
    fs::write(
        app.join("src/a/mod.rs"),
        r#"
pub mod child;
pub mod b;
pub struct RootTok { pub v: i32 }
pub fn safe_clean(x: i32) -> i64 { x as i64 }
pub fn double_unsafe() {
    unsafe { ext_a() }
    unsafe { ext_b() }
}
pub fn unsafe_plus_cast(f: f64) -> i32 {
    unsafe { ext_a() }
    let _ = f as i32;
    let _ = f as i32;
    0
}
pub fn call_clash(p: *mut i32) -> i32 {
    *clash_ref(p)
}
#[test]
fn test_unsafe_excluded() {
    unsafe { ext_t() }
}
"#,
    ).expect("app a/mod");
    fs::write(
        app.join("src/a/child.rs"),
        "use super::RootTok;\npub fn make(v: i32) -> RootTok { RootTok { v } }\n",
    ).expect("app a/child");
    fs::write(
        app.join("src/a/b/mod.rs"),
        "use super::RootTok;\npub fn make_b(v: i32) -> RootTok { RootTok { v } }\n",
    ).expect("app a/b/mod");

    let out = root.join("out");
    let rep = translate_crate(&app, &out, &MigrateOptions::default()).expect("translate app");
    let child_slime = fs::read_to_string(out.join("src/a/child.slime")).expect("child slime");
    let bmod_slime = fs::read_to_string(out.join("src/a/b/mod.slime")).expect("b mod slime");
    let _ = fs::remove_dir_all(&root);

    // Telemetry checks:
    // prod fns: safe_clean, double_unsafe, unsafe_plus_cast, call_clash, make, make_b = 6
    assert_eq!(rep.prod_fns_total, 6, "unexpected prod_fns_total: {rep:?}");
    assert_eq!(rep.prod_fns_clean, 3, "safe_clean + make + make_b only; M_UNSAFE must NOT be clean");
    assert_eq!(rep.trusted_only_dirty_prod, 1, "only double_unsafe is trusted-only");
    assert_eq!(rep.dirty_prod_by_diag.get("M_UNSAFE").copied(), Some(2), "dedup double_unsafe + unsafe_plus_cast");
    assert_eq!(rep.diag_counts.get("M_UNSAFE").copied(), Some(4), "2 + 1 + 1 test");
    assert_eq!(rep.dirty_prod_by_diag.get("M_LOSSY_CAST").copied(), Some(1));
    assert_eq!(rep.diag_counts.get("M_LOSSY_CAST").copied(), Some(2));
    assert_eq!(rep.dirty_prod_by_diag.get("M_DEREF").copied(), Some(1), "cross-crate clash_ref must keep M_DEREF");

    assert!(
        child_slime.contains("crate.a._crate_root.RootTok"),
        "direct child.rs super::RootTok should rewrite:\n{child_slime}"
    );
    eprintln!("BLIND_SUBMOD_B_MOD:\n{bmod_slime}");
    assert!(
        bmod_slime.contains("crate.a._crate_root.RootTok"),
        "direct child b/mod.rs super::RootTok should also rewrite (missed by `!rest.contains('/')`):\n{bmod_slime}"
    );
}

#[test]
fn blind_nested_fn_diag_accounting_and_never_type_anomaly() {
    let dir = temp_dir("nested_fn_diag");
    fs::create_dir_all(dir.join("src")).expect("mkdir");
    fs::write(
        dir.join("Cargo.toml"),
        "[package]\nname=\"nf\"\nversion=\"0.1.0\"\nedition=\"2021\"\nlicense=\"MIT\"\n",
    )
    .expect("nf toml");
    fs::write(
        dir.join("src/lib.rs"),
        r#"
pub fn outer_hides_unsafe() {
    unsafe { ext_call() }
    fn inner_clean() {}
    inner_clean();
}

pub fn outer_double_counts_never() {
    fn inner_never() -> ! { panic!("boom") }
    inner_never()
}
"#,
    )
    .expect("nf lib");
    let out = dir.join("out");
    let rep = translate_crate(&dir, &out, &MigrateOptions::default()).expect("translate");
    let _ = fs::remove_dir_all(&dir);
    eprintln!(
        "NESTED_FN_REPORT: prod_total={} prod_clean={} trusted_only={} diag_counts={:?} dirty_prod={:?}",
        rep.prod_fns_total,
        rep.prod_fns_clean,
        rep.trusted_only_dirty_prod,
        rep.diag_counts,
        rep.dirty_prod_by_diag
    );
    let m_never_occ = rep.diag_counts.get("M_NEVER_TYPE").copied().unwrap_or(0);
    let m_never_dirty = rep.dirty_prod_by_diag.get("M_NEVER_TYPE").copied().unwrap_or(0);
    assert!(
        m_never_dirty <= m_never_occ,
        "dirty_prod_by_diag[M_NEVER_TYPE] ({m_never_dirty}) exceeds diag_counts ({m_never_occ})!"
    );
    let m_unsafe_dirty = rep.dirty_prod_by_diag.get("M_UNSAFE").copied().unwrap_or(0);
    assert_eq!(
        m_unsafe_dirty, 1,
        "outer_hides_unsafe must NOT lose M_UNSAFE due to nested fn inner_clean!"
    );
}

#[test]
fn blind_solo_submod_mod_rs_super_cycle_break() {
    let root = temp_dir("solo_bmod");
    fs::create_dir_all(root.join("src/a/b")).expect("mkdir");
    fs::write(
        root.join("Cargo.toml"),
        "[package]\nname=\"solo\"\nversion=\"0.1.0\"\nedition=\"2021\"\nlicense=\"MIT\"\n",
    )
    .expect("toml");
    fs::write(root.join("src/lib.rs"), "pub mod a;\n").expect("lib");
    fs::write(
        root.join("src/a/mod.rs"),
        "pub mod b;\npub struct SoloTok { pub v: i32 }\n",
    )
    .expect("a mod");
    fs::write(
        root.join("src/a/b/mod.rs"),
        "use super::SoloTok;\npub fn mk(v: i32) -> SoloTok { SoloTok { v } }\n",
    )
    .expect("b mod");
    let out = root.join("out");
    let _rep = translate_crate(&root, &out, &MigrateOptions::default()).expect("translate");
    let bmod = fs::read_to_string(out.join("src/a/b/mod.slime")).expect("read b/mod.slime");
    let _ = fs::remove_dir_all(&root);
    assert!(
        bmod.contains("crate.a._crate_root.SoloTok"),
        "solo src/a/b/mod.rs importing super::SoloTok must rewrite:\n{bmod}"
    );
}
