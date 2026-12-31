//! Regression suite for Z01 closure Wave 3 (`v0.1.0/opt-z01-closure3`).

use slime_migrate::{translate_crate, translate_source, MigrateOptions};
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
        "slime_z01_c3_{label}_{}_{nanos}",
        std::process::id()
    ));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).expect("mkdir");
    dir
}

fn run_slime_file(src: &str, label: &str) -> String {
    let dir = temp_dir(label);
    let path = dir.join("main.slime");
    fs::write(&path, src).expect("write slime");
    let out = Command::new(slime_bin())
        .args(["run", path.to_str().expect("utf8")])
        .output()
        .expect("run slime");
    let _ = fs::remove_dir_all(&dir);
    assert!(
        out.status.success(),
        "slime run failed for {label}:\nsrc:\n{src}\nstdout:\n{}\nstderr:\n{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8_lossy(&out.stdout).into_owned()
}

#[test]
fn wave3_wrapping_int_casts_match_rust_and_keep_float_char_unknown_flagged() {
    let rs = r#"
pub fn narrow_u64_u8(x: u64) -> u8 { x as u8 }
pub fn narrow_i64_i16(x: i64) -> i16 { x as i16 }
pub fn narrow_i32_u8(x: i32) -> u8 { x as u8 }
pub fn reinterp_i32_u32(x: i32) -> u32 { x as u32 }
pub fn reinterp_u64_i64(x: u64) -> i64 { x as i64 }
pub fn signext_i8_u64(x: i8) -> u64 { x as u64 }
pub fn ptr_usize_isize(x: usize) -> isize { x as isize }
pub fn ptr_isize_usize(x: isize) -> usize { x as usize }
pub fn widen_u8_u64(x: u8) -> u64 { x as u64 }
pub fn widen_lit() -> u8 { 0 as u8 }
pub fn widen_char(c: char) -> u32 { c as u32 }
pub fn widen_u8_char(b: u8) -> char { b as char }
pub fn float_to_i32(x: f64) -> i32 { x as i32 }
pub fn float_to_i64(x: f32) -> i64 { x as i64 }
pub fn float_to_u8(x: f64) -> u8 { x as u8 }
pub fn char_to_u8(c: char) -> u8 { c as u8 }
pub fn unknown_to_u8() -> u8 {
    let x = opaque();
    x as u8
}
pub fn neg_lit_to_u8() -> u8 { -1 as u8 }
"#;
    let m = translate_source(rs, "src/casts.rs", &MigrateOptions::default()).expect("translate");
    assert!(m.slime_source.contains("x.wrapping_to_u8()"), "{}", m.slime_source);
    assert!(m.slime_source.contains("x.wrapping_to_i16()"), "{}", m.slime_source);
    assert!(m.slime_source.contains("x.wrapping_to_u32()"), "{}", m.slime_source);
    assert!(m.slime_source.contains("x.wrapping_to_i64()"), "{}", m.slime_source);
    assert!(m.slime_source.contains("x.wrapping_to_u64()"), "{}", m.slime_source);
    assert!(m.slime_source.contains("x.wrapping_to_isize()"), "{}", m.slime_source);
    assert!(m.slime_source.contains("x.wrapping_to_usize()"), "{}", m.slime_source);
    assert!(m.slime_source.contains("x.to_u64()"), "{}", m.slime_source);
    assert!(!m.slime_source.contains("wrapping_to_i32()"), "float must not use wrapping_to");
    assert!(!m.slime_source.contains("wrapping_to_i64() as"), "{}", m.slime_source);

    let by_fn = |name: &str| {
        m.functions
            .iter()
            .find(|f| f.name == name)
            .unwrap_or_else(|| panic!("missing fn {name}"))
    };
    for clean_fn in [
        "narrow_u64_u8",
        "narrow_i64_i16",
        "narrow_i32_u8",
        "reinterp_i32_u32",
        "reinterp_u64_i64",
        "signext_i8_u64",
        "ptr_usize_isize",
        "ptr_isize_usize",
        "widen_u8_u64",
        "widen_lit",
        "widen_char",
        "widen_u8_char",
    ] {
        assert!(by_fn(clean_fn).clean, "{clean_fn} should be clean: {:?}", by_fn(clean_fn));
    }
    for dirty_fn in [
        "float_to_i32",
        "float_to_i64",
        "float_to_u8",
        "char_to_u8",
        "unknown_to_u8",
        "neg_lit_to_u8",
    ] {
        assert!(
            by_fn(dirty_fn).diag_codes.contains(&"M_LOSSY_CAST".to_owned()),
            "{dirty_fn} must stay flagged M_LOSSY_CAST: {:?}",
            by_fn(dirty_fn)
        );
    }

    // Live-execute the concrete int->int conversions and compare with Rust `as`.
    let exec_rs = r#"
pub fn narrow_u64_u8(x: u64) -> u8 { x as u8 }
pub fn narrow_i64_i16(x: i64) -> i16 { x as i16 }
pub fn narrow_i32_u8(x: i32) -> u8 { x as u8 }
pub fn reinterp_i32_u32(x: i32) -> u32 { x as u32 }
pub fn reinterp_u64_i64(x: u64) -> i64 { x as i64 }
pub fn signext_i8_u64(x: i8) -> u64 { x as u64 }
"#;
    let exec_m = translate_source(exec_rs, "src/exec_casts.rs", &MigrateOptions::default()).expect("translate");
    let prog = format!(
        "{}\nfn main() {{\n\
           println(\"{{narrow_u64_u8(256u64)}}\")\n\
           println(\"{{narrow_u64_u8(18446744073709551615u64)}}\")\n\
           println(\"{{narrow_i64_i16(-32769i64)}}\")\n\
           println(\"{{narrow_i32_u8(-1i32)}}\")\n\
           println(\"{{reinterp_i32_u32(-1i32)}}\")\n\
           println(\"{{reinterp_u64_i64(18446744073709551615u64)}}\")\n\
           println(\"{{signext_i8_u64(-1i8)}}\")\n\
         }}\n",
        exec_m.slime_source
    );
    let out = run_slime_file(&prog, "wrap_casts");
    let got: Vec<&str> = out.lines().collect();
    assert_eq!(
        got,
        vec![
            (256u64 as u8).to_string(),
            (u64::MAX as u8).to_string(),
            ((-32769i64) as i16).to_string(),
            ((-1i32) as u8).to_string(),
            ((-1i32) as u32).to_string(),
            (u64::MAX as i64).to_string(),
            ((-1i8) as u64).to_string(),
        ]
    );
}

#[test]
fn wave3_safe_ref_index_for_elem_and_ascii_receiver_rules() {
    let rs = r#"
static SAFE_NUM: &i32 = &7i32;

pub struct Holder<'a> {
    pub safe_ref: &'a i32,
    pub raw_ptr: *const i32,
    pub dbl: &'a &'a i32,
}

pub fn get_safe_ref<'a>(x: &'a i32) -> &'a i32 { x }
pub fn get_raw_ptr(p: *const i32) -> *const i32 { p }

impl<'a> Holder<'a> {
    pub fn borrow_val(&self) -> &i32 { self.safe_ref }
    pub fn read_safe(&self) -> i32 {
        *self.safe_ref + *get_safe_ref(self.safe_ref) + *self.borrow_val() + *SAFE_NUM + **self.dbl
    }
    pub fn read_raw_field(&self) -> i32 {
        unsafe { *self.raw_ptr }
    }
    pub fn read_raw_field_no_unsafe(&self) -> i32 {
        *self.raw_ptr
    }
    pub fn read_raw_fn(&self, p: *const i32) -> i32 {
        *get_raw_ptr(p)
    }
    pub fn read_over_deref(&self) -> i32 {
        ***self.dbl
    }
    pub fn read_safe_in_unsafe(&self) -> i32 {
        unsafe { *self.safe_ref }
    }
}

pub fn for_bytes_and_ascii(s: &str, bytes: &[u8]) -> u32 {
    let mut acc: u32 = 0;
    for b in s.as_bytes() {
        let lo = b.to_ascii_lowercase();
        let inv = !lo;
        acc = acc.wrapping_add(inv as u32);
    }
    for &b in bytes.iter() {
        acc = acc.wrapping_add((b as i8) as u32);
    }
    let _upper: String = s.to_ascii_uppercase();
    acc
}

pub fn std_int_assoc_consts() -> u32 {
    let a = u8::MAX as u32;
    let b = i32::MIN as u64;
    let c = u64::BITS;
    let d = std::mem::size_of::<u64>() as u32;
    a + (b as u32) + c + d
}

pub fn ambig_pair_safe_vs_raw(p: *const i32) -> i32 {
    *pick(p)
}
pub fn pick(x: &i32) -> &i32 { x }
pub fn pick(p: *const i32) -> *const i32 { p }
"#;
    let m = translate_source(rs, "src/refs.rs", &MigrateOptions::default()).expect("translate");
    let by_fn = |name: &str| {
        m.functions
            .iter()
            .find(|f| f.name == name)
            .unwrap_or_else(|| panic!("missing fn {name}"))
    };
    assert!(by_fn("Holder.read_safe").clean, "{:?}", by_fn("Holder.read_safe"));
    assert!(by_fn("for_bytes_and_ascii").clean, "{:?}\n{}", by_fn("for_bytes_and_ascii"), m.slime_source);
    assert!(m.slime_source.contains("~lo"), "u8::to_ascii_lowercase must stay u8 for bitwise ~: {}", m.slime_source);
    assert!(by_fn("std_int_assoc_consts").clean, "{:?}", by_fn("std_int_assoc_consts"));

    for dirty in [
        "Holder.read_raw_field",
        "Holder.read_raw_field_no_unsafe",
        "Holder.read_raw_fn",
        "Holder.read_over_deref",
        "Holder.read_safe_in_unsafe",
        "ambig_pair_safe_vs_raw",
    ] {
        assert!(
            by_fn(dirty).diag_codes.contains(&"M_DEREF".to_owned()),
            "{dirty} must keep M_DEREF flagged: {:?}",
            by_fn(dirty)
        );
    }
}

#[test]
fn wave3_pat_slice_lowers_cleanly_executes_and_flags_unsupported_shapes() {
    let rs = r#"
pub fn let_else_slice(args: &[i32]) -> i32 {
    let [a, b, rest @ ..] = args else {
        return -1i32;
    };
    a + b + (rest.len() as i32)
}

pub fn let_else_some_slice(opt: Option<&[i32]>) -> i32 {
    let Some([10i32, v, ..]) = opt else {
        return -2i32;
    };
    v
}

pub fn match_slice_flags(args: &[i32]) -> i32 {
    match args {
        [] => 0i32,
        [x] => x,
        [rest @ .., tag, n] if tag == 99i32 => n + (rest.len() as i32),
        [a, b] => a + b,
        _ => -9i32,
    }
}

pub fn match_opt_slice(opt: Option<&[i32]>) -> i32 {
    match opt {
        Some([1i32, 2i32]) => 12i32,
        Some([x, ..]) => x,
        _ => -1i32,
    }
}

pub fn bad_nested(s: &[i32]) -> i32 {
    match s {
        [[a, b]] => a + b,
        _ => 0i32,
    }
}

pub fn bad_or(s: &[i32]) -> i32 {
    match s {
        [1i32] | [2i32] => 1i32,
        _ => 0i32,
    }
}

pub fn bad_multi_rest(s: &[i32]) -> i32 {
    match s {
        [.., x, ..] => x,
    }
}

pub fn bad_while_let(mut s: &[i32]) -> i32 {
    while let [_, rest @ ..] = s {
        s = rest;
    }
    0i32
}
"#;
    let m = translate_source(rs, "src/slices.rs", &MigrateOptions::default()).expect("translate");
    let by_fn = |name: &str| {
        m.functions
            .iter()
            .find(|f| f.name == name)
            .unwrap_or_else(|| panic!("missing fn {name}"))
    };
    for ok_fn in [
        "let_else_slice",
        "let_else_some_slice",
        "match_slice_flags",
        "match_opt_slice",
    ] {
        assert!(
            !by_fn(ok_fn).diag_codes.contains(&"M_UNSUPPORTED_PAT".to_owned()),
            "{ok_fn} should lower Pat::Slice cleanly: {:?}\n{}",
            by_fn(ok_fn),
            m.slime_source
        );
    }
    for bad_fn in ["bad_nested", "bad_or", "bad_multi_rest", "bad_while_let"] {
        assert!(
            by_fn(bad_fn).diag_codes.contains(&"M_UNSUPPORTED_PAT".to_owned()),
            "{bad_fn} must stay honestly flagged M_UNSUPPORTED_PAT: {:?}",
            by_fn(bad_fn)
        );
    }

    let exec_rs = r#"
pub fn let_else_slice(args: &[i32]) -> i32 {
    let [a, b, rest @ ..] = args else {
        return -1i32;
    };
    a + b + (rest.len() as i32)
}

pub fn match_slice_flags(args: &[i32]) -> i32 {
    match args {
        [] => 0i32,
        [x] => x,
        [rest @ .., tag, n] if tag == 99i32 => n + (rest.len() as i32),
        [a, b] => a + b,
        _ => -9i32,
    }
}

pub fn match_opt_slice(opt: Option<&[i32]>) -> i32 {
    match opt {
        Some([1i32, 2i32]) => 12i32,
        Some([x, ..]) => x,
        _ => -1i32,
    }
}
"#;
    let exec_m = translate_source(exec_rs, "src/exec_slices.rs", &MigrateOptions::default()).expect("translate");
    let prog = format!(
        "{}\nfn main() {{\n\
           let empty: Vec<i32> = Vec.new()\n\
           let one = [7i32]\n\
           let two = [3i32, 4i32]\n\
           let flag_hit = [5i32, 99i32, 40i32]\n\
           let flag_miss = [5i32, 88i32, 40i32]\n\
           let p12 = [1i32, 2i32]\n\
           let p9 = [9i32, 8i32, 7i32]\n\
           println(\"{{let_else_slice(one.as_slice())}}\")\n\
           println(\"{{let_else_slice(flag_hit.as_slice())}}\")\n\
           println(\"{{match_slice_flags(empty.as_slice())}}\")\n\
           println(\"{{match_slice_flags(one.as_slice())}}\")\n\
           println(\"{{match_slice_flags(two.as_slice())}}\")\n\
           println(\"{{match_slice_flags(flag_hit.as_slice())}}\")\n\
           println(\"{{match_slice_flags(flag_miss.as_slice())}}\")\n\
           println(\"{{match_opt_slice(Some(p12.as_slice()))}}\")\n\
           println(\"{{match_opt_slice(Some(p9.as_slice()))}}\")\n\
           println(\"{{match_opt_slice(None)}}\")\n\
         }}\n",
        exec_m.slime_source
    );
    let out = run_slime_file(&prog, "pat_slices");
    let got: Vec<&str> = out.lines().collect();
    assert_eq!(got, vec!["-1", "105", "0", "7", "7", "41", "-9", "12", "9", "-1"]);
}

#[test]
fn wave3_dirty_prod_by_diag_and_trusted_only_dirty_are_honest() {
    let dir = temp_dir("telemetry");
    let src_dir = dir.join("src");
    fs::create_dir_all(&src_dir).expect("mkdir src");
    fs::write(
        dir.join("Cargo.toml"),
        "[package]\nname = \"tel\"\nversion = \"0.1.0\"\nedition = \"2021\"\nlicense = \"MIT\"\n",
    )
    .expect("write Cargo.toml");
    fs::write(
        src_dir.join("lib.rs"),
        r#"
pub fn clean_one(x: i32) -> i64 { x as i64 }
pub fn trusted_only() {
    unsafe { ext_call() }
}
pub fn mixed_multi_cast(a: f64, b: f64, c: f64, p: *const i32) -> i32 {
    let _ = a as i32;
    let _ = b as i32;
    let _ = c as i32;
    unsafe { *p }
}
"#,
    )
    .expect("write lib.rs");
    let out_dir = temp_dir("telemetry_out");
    let rep = translate_crate(&dir, &out_dir, &MigrateOptions::default()).expect("translate crate");
    let _ = fs::remove_dir_all(&dir);
    let _ = fs::remove_dir_all(&out_dir);

    assert_eq!(rep.prod_fns_total, 3);
    assert_eq!(rep.prod_fns_clean, 1, "M_UNSAFE must NEVER be folded into prod_fns_clean");
    assert_eq!(rep.trusted_only_dirty_prod, 1);
    assert_eq!(rep.diag_counts.get("M_LOSSY_CAST").copied(), Some(3));
    assert_eq!(rep.dirty_prod_by_diag.get("M_LOSSY_CAST").copied(), Some(1));
    assert_eq!(rep.dirty_prod_by_diag.get("M_UNSAFE").copied(), Some(2));
    assert_eq!(rep.dirty_prod_by_diag.get("M_DEREF").copied(), Some(1));
    let j = rep.to_json();
    assert!(j.contains("\"trusted_only_dirty_prod\": 1"), "{j}");
    assert!(j.contains("\"dirty_prod_by_diag\""), "{j}");
}

#[test]
fn wave3b_iter_closures_enum_variants_and_safe_field_scrutinees() {
    let rs = r#"
pub enum Cond {
    Bool(bool),
    Not(Box<Cond>),
    Field { negated: bool },
}

pub struct Node {
    pub cond: Cond,
    pub aliases: Vec<String>,
    pub raw_ptrs: Vec<*const i32>,
    pub boxes: Vec<Box<i32>>,
}

impl Node {
    pub fn check_cond(&self) -> bool {
        match &self.cond {
            Cond::Bool(b) => !b,
            Cond::Field { negated } => *negated,
            Cond::Not(_inner) => true,
        }
    }

    pub fn check_field_scrut(&self) -> bool {
        match self.cond {
            Cond::Bool(b) => !b,
            Cond::Field { negated } => *negated,
            Cond::Not(_inner) => true,
        }
    }

    pub fn check_box_still_flagged(&self) -> Cond {
        match &self.cond {
            Cond::Not(inner) => *inner,
            _ => Cond::Bool(false),
        }
    }

    pub fn has_alias(&self, key: &str) -> bool {
        self.aliases.iter().any(|a| *a == key)
    }

    pub fn copied_closure_no_deref_proof(&self) -> bool {
        self.aliases.iter().copied().any(|a| *a == "x")
    }

    pub fn raw_vec_still_flagged(&self) -> bool {
        self.raw_ptrs.iter().any(|p| *p == 0)
    }

    pub fn box_vec_still_flagged(&self) -> bool {
        self.boxes.iter().any(|b| **b == 1)
    }
}
"#;
    let m = translate_source(rs, "src/w3b.rs", &MigrateOptions::default()).expect("translate");
    let by_fn = |name: &str| {
        m.functions
            .iter()
            .find(|f| f.name == name)
            .unwrap_or_else(|| panic!("missing fn {name}"))
    };
    assert!(by_fn("Node.check_cond").clean, "{:?}", by_fn("Node.check_cond"));
    assert!(by_fn("Node.check_field_scrut").clean, "{:?}", by_fn("Node.check_field_scrut"));
    assert!(by_fn("Node.has_alias").clean, "{:?}", by_fn("Node.has_alias"));
    for dirty in [
        "Node.check_box_still_flagged",
        "Node.copied_closure_no_deref_proof",
        "Node.raw_vec_still_flagged",
        "Node.box_vec_still_flagged",
    ] {
        assert!(
            by_fn(dirty).diag_codes.contains(&"M_DEREF".to_owned()),
            "{dirty} must keep M_DEREF flagged: {:?}",
            by_fn(dirty)
        );
    }
}

#[test]
fn wave3c_cross_crate_local_dep_index_resolves_and_preserves_ambiguity() {
    let root = temp_dir("xdep");
    let dep = root.join("dep");
    let dep_b = root.join("dep_b");
    let app = root.join("app");
    fs::create_dir_all(dep.join("src")).expect("mkdir dep");
    fs::create_dir_all(dep_b.join("src")).expect("mkdir dep_b");
    fs::create_dir_all(app.join("src")).expect("mkdir app");
    fs::write(
        dep.join("Cargo.toml"),
        "[package]\nname = \"dep\"\nversion = \"0.1.0\"\nedition = \"2021\"\nlicense = \"MIT\"\n",
    )
    .expect("dep toml");
    fs::write(
        dep.join("src/lib.rs"),
        r#"
pub struct Span { pub start: u32, pub end: u32 }
pub struct Tok<'a> { pub span: Span, pub r: &'a i32, pub raw: *const i32 }
impl<'a> Tok<'a> {
    pub fn is_ok(&self) -> bool { true }
    pub fn clash(&self) -> bool { true }
}
"#,
    )
    .expect("dep lib");
    fs::write(
        dep_b.join("Cargo.toml"),
        "[package]\nname = \"dep_b\"\nversion = \"0.1.0\"\nedition = \"2021\"\nlicense = \"MIT\"\n",
    )
    .expect("dep_b toml");
    fs::write(
        dep_b.join("src/lib.rs"),
        r#"
pub struct Tok;
impl Tok {
    pub fn clash(&self) -> u32 { 0 }
}
"#,
    )
    .expect("dep_b lib");
    fs::write(
        app.join("Cargo.toml"),
        "[package]\nname = \"app\"\nversion = \"0.1.0\"\nedition = \"2021\"\nlicense = \"MIT\"\n[dependencies]\ndep = { path = \"../dep\" }\ndep_b = { path = \"../dep_b\" }\n",
    )
    .expect("app toml");
    fs::write(
        app.join("src/lib.rs"),
        r#"
pub fn span_len(t: &Tok) -> usize {
    (t.span.end as usize) - (t.span.start as usize)
}
pub fn ok_flag(t: &Tok) -> bool {
    !t.is_ok()
}
pub fn safe_field(t: &Tok) -> i32 {
    *t.r
}
pub fn raw_field(t: &Tok) -> i32 {
    *t.raw
}
pub fn ambig_not(t: &Tok) -> bool {
    !t.clash()
}
"#,
    )
    .expect("app lib");
    let out = root.join("out");
    let rep = translate_crate(&app, &out, &MigrateOptions::default()).expect("translate app");
    let _ = fs::remove_dir_all(&root);
    // Clean: span_len, ok_flag, safe_field (3/5). Dirty: raw_field (M_DEREF), ambig_not (M_AMBIGUOUS_NOT).
    assert_eq!(rep.prod_fns_clean, 3, "expected 3 clean cross-crate fns: {:?}", rep.dirty_prod_by_diag);
    assert_eq!(rep.dirty_prod_by_diag.get("M_DEREF").copied(), Some(1));
    assert_eq!(rep.dirty_prod_by_diag.get("M_AMBIGUOUS_NOT").copied(), Some(1));
}

#[test]
fn wave3_r2_slice_none_diverging_fallback_and_nested_subpat() {
    let rs = r#"
pub fn mixed_opt_arms(opt: Option<&[i32]>) -> i32 {
    match opt {
        Some([a, b]) => a + b,
        Some([x, ..]) => x,
        None => -99i32,
    }
}

pub fn rest_only(s: &[i32]) -> i32 {
    match s {
        [rest @ ..] => rest.len() as i32,
    }
}

pub fn both_ends_rest(s: &[i32]) -> i32 {
    match s {
        [a, mid @ .., b] => a + b + (mid.len() as i32),
        [x] => x,
        [] => 0i32,
    }
}

pub fn non_exhaustive_trap(s: &[i32]) -> i32 {
    match s {
        [a, b] => a + b,
    }
}

pub fn bad_nested_subpat(s: &[Option<i32>]) -> i32 {
    match s {
        [Some(x @ 1i32), _] => x,
        _ => 0i32,
    }
}
"#;
    let m = translate_source(rs, "src/slice_r2.rs", &MigrateOptions::default()).expect("translate");
    let by_fn = |name: &str| {
        m.functions
            .iter()
            .find(|f| f.name == name)
            .unwrap_or_else(|| panic!("missing fn {name}"))
    };
    assert!(
        by_fn("bad_nested_subpat")
            .diag_codes
            .contains(&"M_UNSUPPORTED_PAT".to_owned()),
        "nested subpat must keep M_UNSUPPORTED_PAT: {:?}",
        by_fn("bad_nested_subpat")
    );
    assert!(
        !m.slime_source.contains("let None ="),
        "None must not be lowered as binding:\n{}",
        m.slime_source
    );

    let exec_prog = format!(
        "{}\nfn main() {{\n\
           let empty: Vec<i32> = Vec.new()\n\
           let one = [7i32]\n\
           let two = [3i32, 4i32]\n\
           let four = [10i32, 1i32, 2i32, 20i32]\n\
           println(\"{{mixed_opt_arms(Some(two.as_slice()))}}\")\n\
           println(\"{{mixed_opt_arms(Some(four.as_slice()))}}\")\n\
           println(\"{{mixed_opt_arms(None)}}\")\n\
           println(\"{{rest_only(four.as_slice())}}\")\n\
           println(\"{{both_ends_rest(empty.as_slice())}}\")\n\
           println(\"{{both_ends_rest(one.as_slice())}}\")\n\
           println(\"{{both_ends_rest(four.as_slice())}}\")\n\
           println(\"{{non_exhaustive_trap(two.as_slice())}}\")\n\
         }}\n",
        m.slime_source
    );
    let out = run_slime_file(&exec_prog, "slice_r2_ok");
    let got: Vec<&str> = out.lines().collect();
    assert_eq!(got, vec!["7", "10", "-99", "4", "0", "7", "32", "7"]);

    // Verify non_exhaustive_trap actually traps (non-zero exit) when unmatched.
    let trap_prog = format!(
        "{}\nfn main() {{\n\
           let three = [1i32, 2i32, 3i32]\n\
           println(\"{{non_exhaustive_trap(three.as_slice())}}\")\n\
         }}\n",
        m.slime_source
    );
    let dir = temp_dir("slice_r2_trap");
    let path = dir.join("main.slime");
    fs::write(&path, &trap_prog).expect("write trap");
    let trap_out = Command::new(slime_bin())
        .args(["run", path.to_str().expect("utf8")])
        .output()
        .expect("run trap");
    let _ = fs::remove_dir_all(&dir);
    assert!(
        !trap_out.status.success(),
        "non_exhaustive_trap must trap on unmatched length:\nstdout:{}\nstderr:{}",
        String::from_utf8_lossy(&trap_out.stdout),
        String::from_utf8_lossy(&trap_out.stderr)
    );
}

#[test]
fn wave3_r2_safe_deref_adversarial_probes_stay_flagged() {
    let rs = r#"
pub struct BoxWrap(pub Box<i32>);

pub struct Inner {
    pub boxes: Vec<Box<i32>>,
    pub opt_box: Option<Box<i32>>,
    pub mut_raw: *mut i32,
}

pub fn get_safe_ref<'a>(x: &'a i32) -> &'a i32 { x }

impl Inner {
    pub fn deref_iter_box_vec(&self) -> i32 {
        let mut s = 0i32;
        for b in self.boxes.iter() {
            s += **b;
        }
        s
    }

    pub fn deref_iter_box_vec_ref(&self) -> i32 {
        let mut s = 0i32;
        for b in &self.boxes {
            s += **b;
        }
        s
    }

    pub fn deref_match_opt_box(&self) -> i32 {
        match &self.opt_box {
            Some(b) => **b,
            None => 0i32,
        }
    }

    pub fn deref_match_box_wrap(&self, w: &BoxWrap) -> i32 {
        match w {
            BoxWrap(b) => **b,
        }
    }

    pub fn deref_match_qual_struct(&self) -> i32 {
        match self {
            mymod::Inner { mut_raw, .. } => *mut_raw,
        }
    }

    pub fn deref_local_shadow_fn(&self, get_safe_ref: fn() -> *mut i32) -> i32 {
        *get_safe_ref()
    }
}
"#;
    let m = translate_source(rs, "src/deref_r2.rs", &MigrateOptions::default()).expect("translate");
    for dirty in [
        "Inner.deref_iter_box_vec",
        "Inner.deref_iter_box_vec_ref",
        "Inner.deref_match_opt_box",
        "Inner.deref_match_box_wrap",
        "Inner.deref_match_qual_struct",
        "Inner.deref_local_shadow_fn",
    ] {
        let f = m
            .functions
            .iter()
            .find(|f| f.name == dirty)
            .unwrap_or_else(|| panic!("missing fn {dirty}"));
        assert!(
            f.diag_codes.contains(&"M_DEREF".to_owned()),
            "{dirty} must keep M_DEREF flagged: {f:?}"
        );
    }
}

#[test]
fn wave3_r2_nested_fn_diag_stack_and_submod_solo_mod_rs() {
    let dir = temp_dir("r2_stack_submod");
    let sub = dir.join("src/a/b");
    fs::create_dir_all(&sub).expect("mkdir sub");
    fs::write(
        dir.join("Cargo.toml"),
        "[package]\nname = \"r2pkg\"\nversion = \"0.1.0\"\nedition = \"2021\"\nlicense = \"MIT\"\n",
    )
    .expect("Cargo.toml");
    fs::write(dir.join("src/lib.rs"), "pub mod a;\n").expect("lib.rs");
    fs::write(
        dir.join("src/a/mod.rs"),
        "pub struct RootTok { pub v: i32 }\npub mod b;\n",
    )
    .expect("a/mod.rs");
    fs::write(
        sub.join("mod.rs"),
        r#"
use super::RootTok;

pub fn make_tok(v: i32) -> RootTok {
    RootTok { v }
}

pub fn outer_hides_unsafe() {
    unsafe { ext_call() }
    fn inner_clean() {}
    inner_clean();
}

pub fn outer_clean_inner_never() {
    fn inner_never() -> ! { loop {} }
    let _ = inner_never;
}
"#,
    )
    .expect("a/b/mod.rs");
    let out = dir.join("out");
    let rep = translate_crate(&dir, &out, &MigrateOptions::default()).expect("translate crate");
    let root_extracted = out.join("src/a/_crate_root.slime").is_file();
    let b_mod = fs::read_to_string(out.join("src/a/b/mod.slime")).expect("read b/mod.slime");
    let _ = fs::remove_dir_all(&dir);

    assert_eq!(rep.prod_fns_total, 5);
    assert_eq!(
        rep.prod_fns_clean, 3,
        "outer_hides_unsafe and inner_never must be dirty: {:?}",
        rep.dirty_prod_by_diag
    );
    assert_eq!(rep.dirty_prod_by_diag.get("M_UNSAFE").copied(), Some(1));
    assert_eq!(rep.dirty_prod_by_diag.get("M_NEVER_TYPE").copied(), Some(1));
    for (k, &v) in &rep.dirty_prod_by_diag {
        let raw = rep.diag_counts.get(k).copied().unwrap_or(0);
        assert!(v <= raw, "dirty_prod_by_diag[{k}] ({v}) > diag_counts[{k}] ({raw})");
    }
    assert!(
        root_extracted,
        "solo src/a/b/mod.rs importing super::RootTok should extract src/a/_crate_root.slime"
    );
    assert!(
        b_mod.contains("_crate_root"),
        "src/a/b/mod.slime should rewrite super::RootTok to _crate_root:\n{b_mod}"
    );
}
