//! Independent blind adversarial tests for Z01 closure Wave 2 (`v0.1.0/opt-z01-closure2`).

use slime_migrate::verify::check_with_slime;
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
        "slime_z01_c2_rev_{label}_{}_{nanos}",
        std::process::id()
    ));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).expect("mkdir");
    dir
}

#[test]
fn rev_m_deref_soundness_matrix_never_drops_unsafe_or_raw() {
    let rust = r#"
pub struct RawHolder {
    pub p: *const i32,
}

impl RawHolder {
    pub unsafe fn self_deref_in_unsafe(&self) -> i32 {
        let _ = self;
        unsafe { *self.p }
    }
    pub fn field_raw_match(&self) -> i32 {
        let q = self.p;
        match &q {
            x => *x,
        }
    }
    pub fn safe_self_deref(&self) -> i32 {
        unsafe { *(*self).p }
    }
}

pub fn box_raw_deref(raw: *const i32) -> i32 {
    let b = Box::new(raw);
    *b
}

pub fn box_int_deref() -> i32 {
    let b = Box::new(42i32);
    let r = b;
    *r
}

pub fn vec_raw_iter_ref(raw: *const i32) -> i32 {
    let v: Vec<*const i32> = vec![raw];
    let mut sum = 0;
    for p in &v {
        sum += *p;
    }
    sum
}

pub fn vec_raw_iter_method(raw: *const i32) -> i32 {
    let v: Vec<*const i32> = vec![raw];
    let mut sum = 0;
    for p in v.iter() {
        sum += *p;
    }
    sum
}

pub fn shadow_by_raw(x: i32, raw: *const i32) -> i32 {
    let r = &x;
    {
        let r = raw;
        *r
    }
}

pub fn mut_alias_reassigned(x: i32, raw: *const i32) -> i32 {
    let mut r = &x;
    r = raw;
    let s = r;
    *s
}

pub fn cast_ref_to_raw(x: i32) -> i32 {
    let r = &x;
    let s = r as *const i32;
    *s
}

pub fn raw_addr_const_alias(x: i32) -> i32 {
    let p = &raw const x;
    let q = p;
    *q
}

pub fn raw_addr_mut_deref(mut x: i32) -> i32 {
    let p = &raw mut x;
    *p
}

pub fn ref_inside_unsafe(x: i32) -> i32 {
    let r = &x;
    unsafe { *r }
}

pub fn triple_deref_of_double_ref(r: &&i32) -> i32 {
    ***r
}

pub fn double_deref_of_for_iter(v: &Vec<i32>) -> i32 {
    let mut sum = 0;
    for x in v.iter() {
        sum += **x;
    }
    sum
}

pub fn deref_after_single_deref(x: i32) -> i32 {
    let r = &x;
    let s = *r;
    *s
}

pub fn double_deref_after_double_deref(r: &&i32) -> i32 {
    let s = *r;
    **s
}

pub fn ref_to_raw_if_let(raw: *const i32) -> i32 {
    let opt: Option<*const i32> = Some(raw);
    if let Some(p) = &opt {
        *p
    } else {
        0
    }
}

pub fn raw_match_by_ref_double_deref(raw: *const i32) -> i32 {
    match raw {
        ref x => **x,
    }
}

pub fn unsafe_reborrow_escaped(raw: *const i32) -> i32 {
    let r = unsafe { &*raw };
    *r
}

pub fn ref_to_raw_let_chain(a: bool, raw: *const i32) -> i32 {
    if a && let Some(p) = Some(raw) {
        *p
    } else {
        0
    }
}

pub fn ref_to_raw_typed_alias(raw: *const i32) -> i32 {
    let r: &*const i32 = &raw;
    let s = r;
    *s
}

pub fn raw_holder_double_deref(h: &RawHolder) -> i32 {
    match h {
        RawHolder { p } => **p,
    }
}

pub fn safe_double_ref_unwrapped(x: i32) -> i32 {
    let r = &x;
    let rr = &r;
    let s = *rr;
    *s
}
"#;
    let m = translate_source(rust, "src/deref_adv.rs", &MigrateOptions::default()).expect("translate");
    let by_name: BTreeMap<_, _> = m.functions.iter().map(|f| (f.name.as_str(), f)).collect();
    for must_flag_deref in [
        "RawHolder.self_deref_in_unsafe",
        "RawHolder.field_raw_match",
        "RawHolder.safe_self_deref",
        "box_raw_deref",
        "box_int_deref",
        "vec_raw_iter_ref",
        "vec_raw_iter_method",
        "shadow_by_raw",
        "mut_alias_reassigned",
        "cast_ref_to_raw",
        "raw_addr_const_alias",
        "raw_addr_mut_deref",
        "ref_inside_unsafe",
        "triple_deref_of_double_ref",
        "double_deref_of_for_iter",
        "deref_after_single_deref",
        "double_deref_after_double_deref",
        "ref_to_raw_if_let",
        "raw_match_by_ref_double_deref",
        "unsafe_reborrow_escaped",
        "ref_to_raw_let_chain",
        "ref_to_raw_typed_alias",
        "raw_holder_double_deref",
    ] {
        let f = by_name
            .get(must_flag_deref)
            .unwrap_or_else(|| panic!("missing fn {must_flag_deref}: {:?}", by_name.keys().collect::<Vec<_>>()));
        assert!(
            f.diag_codes.iter().any(|c| c == "M_DEREF"),
            "expected M_DEREF on `{must_flag_deref}`, got {:?}\nsource:\n{}",
            f.diag_codes,
            m.slime_source
        );
    }
    for must_flag_raw in ["raw_addr_const_alias", "raw_addr_mut_deref", "cast_ref_to_raw"] {
        assert!(
            by_name[must_flag_raw].diag_codes.iter().any(|c| c == "M_RAW_PTR"),
            "expected M_RAW_PTR on `{must_flag_raw}`, got {:?}",
            by_name[must_flag_raw].diag_codes
        );
    }
    assert!(m.uses_trusted, "`&raw` and `unsafe` must set uses_trusted = true");
    assert!(
        by_name["safe_double_ref_unwrapped"].clean,
        "safe double ref unwrapped should stay clean: {:?}",
        by_name["safe_double_ref_unwrapped"]
    );
}

#[test]
fn rev_cast_and_fmt_spec_honesty_bounds() {
    let rust = r#"
pub fn lossy_neg_lit() -> u8 { (-1) as u8 }
pub fn lossy_neg_typed() -> u32 { (-1i32) as u32 }
pub fn lossy_256_u8() -> u8 { 256 as u8 }
pub fn lossy_hex_u8() -> u8 { 0x100 as u8 }
pub fn lossy_128_i8() -> i8 { 128 as i8 }
pub fn lossy_u8_to_i8(b: u8) -> i8 { b as i8 }
pub fn lossy_128u8_to_i8() -> i8 { 128u8 as i8 }
pub fn lossy_32768_i16() -> i16 { 32768 as i16 }
pub fn lossy_65536_u16() -> u16 { 65536 as u16 }
pub fn lossy_u64_to_usize() -> usize { 0x1_0000_0000u64 as usize }
pub fn lossy_u64_to_isize() -> isize { 0x8000_0000u64 as isize }
pub fn lossy_u128_to_u64() -> u64 { 18_446_744_073_709_551_616u128 as u64 }
pub fn lossy_int_to_char() -> char { 1000 as char }
pub fn lossy_u32_to_char(x: u32) -> char { x as char }
pub fn lossy_f64_to_i32(f: f64) -> i32 { f as i32 }
pub fn lossy_i64_to_f32(x: i64) -> f32 { x as f32 }
pub fn lossy_lit_to_f32() -> f32 { 16_777_217 as f32 }
pub fn lossless_lit_to_f32() -> f32 { 42 as f32 }
pub fn lossy_narrow_var(x: i64) -> i32 { x as i32 }

pub fn lossless_max_u8() -> u8 { 255 as u8 }
pub fn lossless_max_i8() -> i8 { 127 as i8 }
pub fn lossless_u8_char(b: u8) -> char { b as char }
pub fn lossless_char_u32(c: char) -> u32 { c as u32 }
pub fn lossless_char_i32(c: char) -> i32 { c as i32 }
pub fn lossless_lit_usize() -> usize { 42 as usize }

pub fn fmt_utf8_2byte_fill(v: i32) -> String { format!("{:·>8}", v) }
pub fn fmt_utf8_3byte_fill(v: i32) -> String { format!("{:─>8}", v) }
pub fn fmt_width_1025(v: i32) -> String { format!("{:1025}", v) }
pub fn fmt_width_0(v: i32) -> String { format!("{:0}", v) }
pub fn fmt_zero_zero(v: i32) -> String { format!("{:00}", v) }
pub fn fmt_left_zero(v: i32) -> String { format!("{:<05}", v) }
pub fn fmt_center_zero(v: i32) -> String { format!("{:^05}", v) }
pub fn fmt_prec_13(f: f64) -> String { format!("{:.13}", f) }
pub fn fmt_valid_bounds(v: i32, f: f64) -> String { format!("{:1024} {:.12} {:+08x}", v, f, v) }
"#;
    let m = translate_source(rust, "src/cast_fmt_adv.rs", &MigrateOptions::default()).expect("translate");
    let by_name: BTreeMap<_, _> = m.functions.iter().map(|f| (f.name.as_str(), f)).collect();
    // Wave 3: concrete int->int casts lower to exact `.wrapping_to_<T>()` matching Rust `as`;
    // untyped overflowing literals, float<->int, and char narrowing remain honestly flagged `M_LOSSY_CAST`.
    for (name, expect_substr) in [
        ("lossy_neg_typed", ".wrapping_to_u32()"),
        ("lossy_u8_to_i8", ".wrapping_to_i8()"),
        ("lossy_128u8_to_i8", ".wrapping_to_i8()"),
        ("lossy_u64_to_usize", ".wrapping_to_usize()"),
        ("lossy_u64_to_isize", ".wrapping_to_isize()"),
        ("lossy_u128_to_u64", ".wrapping_to_u64()"),
        ("lossy_narrow_var", ".wrapping_to_i32()"),
    ] {
        assert!(
            by_name[name].clean && m.slime_source.contains(expect_substr),
            "expected clean exact `{expect_substr}` on `{name}`, got {:?}",
            by_name[name].diag_codes
        );
    }
    for name in [
        "lossy_neg_lit",
        "lossy_256_u8",
        "lossy_hex_u8",
        "lossy_128_i8",
        "lossy_32768_i16",
        "lossy_65536_u16",
        "lossy_int_to_char",
        "lossy_u32_to_char",
        "lossy_f64_to_i32",
        "lossy_i64_to_f32",
        "lossy_lit_to_f32",
    ] {
        assert!(
            by_name[name].diag_codes.iter().any(|c| c == "M_LOSSY_CAST"),
            "expected M_LOSSY_CAST on `{name}`, got {:?}",
            by_name[name].diag_codes
        );
    }
    for name in [
        "lossless_max_u8",
        "lossless_max_i8",
        "lossless_u8_char",
        "lossless_char_u32",
        "lossless_char_i32",
        "lossless_lit_usize",
        "lossless_lit_to_f32",
    ] {
        assert!(by_name[name].clean, "expected `{name}` clean, got {:?}", by_name[name]);
    }
    for name in [
        "fmt_utf8_2byte_fill",
        "fmt_utf8_3byte_fill",
        "fmt_width_1025",
        "fmt_width_0",
        "fmt_zero_zero",
        "fmt_left_zero",
        "fmt_center_zero",
        "fmt_prec_13",
    ] {
        assert!(
            by_name[name].diag_codes.iter().any(|c| c == "M_FORMAT_SPEC"),
            "expected M_FORMAT_SPEC on `{name}`, got {:?}",
            by_name[name].diag_codes
        );
    }
    assert!(by_name["fmt_valid_bounds"].clean, "valid bounds flagged: {:?}", by_name["fmt_valid_bounds"]);
}

#[test]
fn rev_let_chain_expr_value_and_short_circuit_and_fmt_interp() {
    let root = temp_dir("let_chain_expr");
    let rust = r#"
pub fn let_chain_expr_val(a: bool, opt: Option<i32>, b: bool) -> i32 {
    if a && let Some(v) = opt && b {
        v + 10
    } else if a {
        5
    } else {
        1
    }
}

pub fn let_chain_short_circuit() -> i32 {
    let mut hits = 0i32;
    let mut out = 0i32;
    if false && let Some(v) = { hits += 1; Some(7i32) } {
        out = v;
    } else {
        out = 99;
    }
    hits * 100 + out
}

pub fn let_chain_early_return(a: bool, opt: Option<i32>) -> i32 {
    if a && let Some(v) = opt {
        return v + 100;
    } else {
        return 3;
    }
}

pub fn fmt_multiline_run(human: &str) -> String {
    format!("{{\"ok\":false,\"human\":\"{}\"}}", {
        let mut s = String::new();
        s.push_str(human);
        s
    })
}

pub fn lossless_casts_run(b: u8, c: char) -> u32 {
    let _ch: char = b as char;
    let n: u32 = c as u32;
    let m: usize = 42 as usize;
    n + (m as u32)
}
"#;
    let m = translate_source(rust, "src/expr_adv.rs", &MigrateOptions::default()).expect("translate");
    let fp = root.join("expr_adv.slime");
    fs::write(
        &fp,
        format!(
            "{}\nfn main() {{\n    println(\"{{let_chain_expr_val(true, Some(7i32), true)}}\")\n    println(\"{{let_chain_expr_val(true, Some(7i32), false)}}\")\n    println(\"{{let_chain_expr_val(true, None, true)}}\")\n    println(\"{{let_chain_expr_val(false, Some(7i32), true)}}\")\n    println(\"{{let_chain_short_circuit()}}\")\n    println(\"{{let_chain_early_return(true, Some(5i32))}}\")\n    println(\"{{let_chain_early_return(false, Some(5i32))}}\")\n    println(\"{{fmt_multiline_run(\"hi\")}}\")\n    println(\"{{lossless_casts_run(65u8, 'A')}}\")\n}}\n",
            m.slime_source
        ),
    )
    .expect("write");
    let out = Command::new(slime_bin())
        .args(["run"])
        .arg(&fp)
        .output()
        .expect("slime run");
    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    let _ = fs::remove_dir_all(&root);
    assert!(
        out.status.success()
            && stdout.lines().collect::<Vec<_>>()
                == vec![
                    "17",
                    "5",
                    "5",
                    "1",
                    "99",
                    "105",
                    "3",
                    "{\"ok\":false,\"human\":\"hi\"}",
                    "107",
                ],
        "let-chain expr / short-circuit / multiline fmt / lossless casts mismatch:\nstatus={}\nstdout={stdout}\nstderr={stderr}\nsrc:\n{}",
        out.status,
        m.slime_source
    );
}

#[test]
fn rev_macro_args_fallback_parses_cleanly_and_stays_flagged() {
    let root = temp_dir("macro_args");
    let rust = r#"
pub fn bad_fmt_tokens(x: i32) -> String {
    let _ = x;
    format!(unknown_ident, "hi {x}")
}

pub fn bad_println_tokens(x: i32) {
    let _ = x;
    println!(unknown_ident, "hi {x}");
}
"#;
    let m = translate_source(rust, "src/mac_adv.rs", &MigrateOptions::default()).expect("translate");
    assert!(
        m.diagnostics.iter().filter(|d| d.code == "M_MACRO_ARGS").count() == 2,
        "expected 2 M_MACRO_ARGS diags, got {:?}",
        m.diagnostics
    );
    let fp = root.join("mac_adv.slime");
    fs::write(&fp, &m.slime_source).expect("write");
    let out = Command::new(slime_bin())
        .args(["check", "--json"])
        .arg(&fp)
        .output()
        .expect("slime check");
    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    let _ = fs::remove_dir_all(&root);
    assert!(
        !stdout.contains("\"E01") && !stderr.contains("E01"),
        "M_MACRO_ARGS fallback produced E01xx parse error:\nstatus={}\nstdout={stdout}\nstderr={stderr}\nsrc:\n{}",
        out.status,
        m.slime_source
    );
}

#[test]
fn rev_relative_module_shim_prefers_local_child_and_implicit_dep_in_submodule() {
    let root = temp_dir("mod_shim_sub");
    let app = root.join("app");
    let dep = root.join("dep_b");
    let out = root.join("out");
    fs::create_dir_all(app.join("src/a")).expect("mkdir");
    fs::create_dir_all(dep.join("src")).expect("mkdir");

    fs::write(dep.join("Cargo.toml"), "[package]\nname = \"dep-b\"\nversion = \"0.1.0\"\n").expect("w");
    fs::write(dep.join("src/lib.rs"), "pub fn base() -> i32 { 7 }\n").expect("w");
    fs::write(
        app.join("Cargo.toml"),
        "[package]\nname = \"app\"\nversion = \"0.1.0\"\n\n[dependencies]\ndep-b = { path = \"../dep_b\" }\n",
    )
    .expect("w");
    fs::write(app.join("src/lib.rs"), "pub mod foo;\npub mod a;\n").expect("w");
    fs::write(app.join("src/foo.rs"), "pub fn val() -> i32 { 1 }\n").expect("w");
    fs::write(app.join("src/a/foo.rs"), "pub fn val() -> i32 { 2 }\n").expect("w");
    fs::write(
        app.join("src/a/mod.rs"),
        "pub mod foo;\nuse foo as local_foo;\npub fn run() -> i32 { local_foo::val() + dep_b::base() }\n",
    )
    .expect("w");

    let rep = translate_crate(&app, &out, &MigrateOptions::default()).expect("translate");
    let a_mod = fs::read_to_string(out.join("src/a/mod.slime")).expect("a/mod.slime");
    assert!(
        !a_mod.contains("pub use crate.foo.*"),
        "local child module `a::foo` wrongly rewritten to root `crate.foo`:\n{a_mod}"
    );
    let sc = check_with_slime(&slime_bin(), &out, false, rep.uses_trusted);
    let _ = fs::remove_dir_all(&root);
    assert!(
        sc.check_ok,
        "expected whole-package slime check PASS:\n{}\na/mod.slime:\n{a_mod}",
        sc.summary
    );
}

#[test]
fn rev_cycle_break_does_not_leak_private_mod_visibility_or_unrelated_fn() {
    let root = temp_dir("cycle_vis");
    let app = root.join("app");
    let out = root.join("out");
    fs::create_dir_all(app.join("src")).expect("mkdir");
    fs::write(app.join("Cargo.toml"), "[package]\nname = \"app\"\nversion = \"0.1.0\"\n").expect("w");
    fs::write(
        app.join("src/lib.rs"),
        r#"
mod sub;
pub struct Item {
    pub helper: i32,
}
fn helper() -> i32 { 99 }
mod priv_inner {
    pub fn secret() -> i32 { 7 }
}
pub fn use_inner() -> i32 { priv_inner::secret() + helper() }
"#,
    )
    .expect("w");
    fs::write(
        app.join("src/sub.rs"),
        "use crate::Item;\nuse crate::priv_inner;\npub fn make() -> Item { Item { helper: priv_inner::secret() } }\n",
    )
    .expect("w");
    let rep = translate_crate(&app, &out, &MigrateOptions::default()).expect("translate");
    let lib_sl = fs::read_to_string(out.join("src/lib.slime")).expect("lib.slime");
    let root_sl = fs::read_to_string(out.join("src/_crate_root.slime")).expect("_crate_root.slime");
    let _ = fs::remove_dir_all(&root);
    // Private `mod priv_inner` must not be broadened to `pub mod priv_inner`, and
    // unrelated `fn helper()` must not be dragged into `_crate_root.slime` by field token `helper`.
    assert!(
        !lib_sl.contains("pub mod priv_inner"),
        "private mod `priv_inner` broadened to `pub mod`:\n{lib_sl}"
    );
    assert!(
        !root_sl.contains("fn helper("),
        "unrelated `fn helper` extracted due to struct field token `helper`:\n{root_sl}"
    );
    let _ = rep;
}
