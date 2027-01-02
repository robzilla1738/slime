//! Round 2 regression suite covering every defect returned in Z01 Round 1 review.

use slime_migrate::verify::compare_executables;
use slime_migrate::{parse_cargo_metadata, translate_crate, translate_source, CrateReport, MigrateOptions};
use std::collections::BTreeMap;
use std::fs;
use std::path::PathBuf;
use std::process::Command;

fn opts() -> MigrateOptions {
    MigrateOptions::default()
}

fn temp_dir(label: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("slime_z01_r2_{label}_{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).expect("mkdir");
    dir
}

#[test]
fn mut_ref_call_site_preserves_mut_and_unsafe_preserves_block_scope() {
    let rust = r#"
fn add_into(dst: &mut i32, delta: i32) {
    *dst += delta;
}

pub fn run_all() -> i32 {
    let mut total = 1;
    add_into(&mut total, 4);
    let y = 10;
    unsafe {
        let y = 20;
        assert_eq!(y, 20);
    }
    let z = total + unsafe { 1 + 2 };
    y + z
}
"#;
    let m = translate_source(rust, "src/lib.rs", &opts()).expect("translate");
    assert!(m.slime_source.contains("add_into(mut total, 4)"), "must preserve call-site mut:\n{}", m.slime_source);
    assert!(m.slime_source.contains("    {\n        let y = 20\n"), "unsafe block must keep scope:\n{}", m.slime_source);
    assert!(m.slime_source.contains("let z = total + {\n"), "expr unsafe must hoist obligation comments above stmt:\n{}", m.slime_source);
    assert!(m.slime_source.contains("@slime-obligation("));
}

#[test]
fn casts_and_bitwise_vs_logical_not_are_sound() {
    let rust = r#"
pub fn narrow(x: u32) -> u8 {
    300_u32 as u8
}

pub fn trunc_float(f: f64) -> i32 {
    -1.5_f64 as i32
}

pub fn flip_bits(x: u32) -> u32 {
    !x
}

pub fn neg_bool_and(a: bool, b: bool) -> bool {
    !(a & b)
}

pub fn widen_ok(b: u8) -> u32 {
    b as u32
}

pub fn range_widen_ok(limit: i32) -> i64 {
    let mut acc = 0i64;
    for i in 1..=limit {
        acc += (i as i64) + ((i % 7) as i64);
    }
    acc
}
"#;
    let m = translate_source(rust, "src/ops.rs", &opts()).expect("translate");
    let by_name: BTreeMap<_, _> = m.functions.iter().map(|f| (f.name.as_str(), f)).collect();
    assert!(
        by_name["narrow"].clean && m.slime_source.contains("300u32.wrapping_to_u8()"),
        "concrete int->int `300_u32 as u8` must emit exact `.wrapping_to_u8()`:\n{}",
        m.slime_source
    );
    assert!(!by_name["trunc_float"].clean && by_name["trunc_float"].diag_codes.contains(&"M_LOSSY_CAST".to_owned()));
    assert!(m.slime_source.contains("~x"), "u32 !x must emit ~x:\n{}", m.slime_source);
    assert!(m.slime_source.contains("!(a & b)"), "bool !(a & b) must stay logical !:\n{}", m.slime_source);
    assert!(by_name["flip_bits"].clean && by_name["neg_bool_and"].clean && by_name["widen_ok"].clean && by_name["range_widen_ok"].clean);
}

#[test]
fn silent_semantic_changes_are_fixed_or_flagged() {
    let rust = r#"
pub fn emit_err() {
    eprint!("chunk");
}

pub fn byte_own(b: &[u8]) -> Vec<u8> {
    b.to_owned()
}

pub fn opt_copy(o: Option<&i32>) -> Option<i32> {
    o.copied()
}

pub fn labeled(x: i32) -> i32 {
    'blk: {
        if x > 0 { break 'blk 10; }
        20
    }
}

pub fn ctrl_chars() -> (char, char) {
    ('\x07', '\x1b')
}

pub fn fmt_cases(v: u32) -> String {
    let a = format!("{:08x}", v);
    let b = format!("{0}-{0}", next_id());
    let _c = format!("{:?}", v);
    let _d = format!("{:e}", v);
    format!("{a}{b}")
}

fn next_id() -> u32 { 1 }

#[test]
fn must_fail() -> Result<(), &'static str> {
    Err("boom")
}

#[cfg(unix)]
pub fn os_val() -> i32 { 1 }

#[cfg(windows)]
pub fn os_val() -> i32 { 2 }

pub fn pick_tuple<'a>((a, _b): (&'a str, &'a str)) -> &'a str {
    a
}

pub enum Borrowed<'a> {
    Slice(&'a str),
}

#[derive(Default)]
pub struct Gen2<T> {
    pub count: i32,
    pub _p: std::marker::PhantomData<T>,
}

#[derive(Clone, PartialEq)]
pub struct Archive {
    pub name: String,
    pub label: String,
}

#[derive(Clone, PartialEq)]
pub struct Toolbox {
    pub id: i32,
}

#[derive(Clone, PartialEq)]
pub struct Sandbox {
    pub id: i32,
}
"#;
    let m = translate_source(rust, "src/sem.rs", &opts()).expect("translate");
    assert!(m.slime_source.contains("eprint(\"chunk\")"), "must not turn eprint! into eprintln:\n{}", m.slime_source);
    assert!(m.diagnostics.iter().any(|d| d.code == "M_EPRINT"));
    assert!(!m.slime_source.contains("b.to_string()"), "byte slice to_owned must not become to_string:\n{}", m.slime_source);
    assert!(m.diagnostics.iter().any(|d| d.code == "M_TO_OWNED"));
    assert!(m.diagnostics.iter().any(|d| d.code == "M_CLONED_COPIED"));
    assert!(m.slime_source.contains("'blk: {") && m.diagnostics.iter().any(|d| d.code == "M_LABELED_BLOCK"));
    assert!(m.slime_source.contains("'\\x07'") && m.slime_source.contains("'\\x1b'"), "control chars must be escaped:\n{}", m.slime_source);
    assert!(m.slime_source.contains("{v:08x}"), "08x padding must be preserved:\n{}", m.slime_source);
    assert!(m.diagnostics.iter().any(|d| d.code == "M_FORMAT_DUP_ARG"));
    assert!(
        m.diagnostics
            .iter()
            .any(|d| d.code == "M_FORMAT_SPEC" && d.message.contains(":e")),
        "unsupported `:e` format specifier must stay flagged M_FORMAT_SPEC:\n{:?}",
        m.diagnostics
    );
    assert!(
        !m.diagnostics
            .iter()
            .any(|d| d.code == "M_FORMAT_SPEC" && d.message.contains(":?")),
        "`{{:?}}` on u32 lowers identically to rustc across VM/JIT/Native:\n{:?}",
        m.diagnostics
    );
    assert!(m.diagnostics.iter().any(|d| d.code == "M_TEST_RESULT"));
    assert!(m.diagnostics.iter().any(|d| d.code == "M_CFG_ATTR"));
    assert!(m.slime_source.contains("from a"), "tuple-destructured lifetime must not silently drop from:\n{}", m.slime_source);
    assert!(m.diagnostics.iter().any(|d| d.code == "M_VIEW_ENUM"));
    assert!(m.slime_source.contains("@derive(Clone, PartialEq)\npub struct Archive"), "Archive must not false-positive Arc:\n{}", m.slime_source);
    assert!(m.slime_source.contains("@derive(Clone, PartialEq)\npub struct Toolbox"), "Toolbox must not false-positive Box:\n{}", m.slime_source);
    assert!(m.slime_source.contains("@derive(Clone, PartialEq)\npub struct Sandbox"), "Sandbox must not false-positive Box:\n{}", m.slime_source);
    assert!(!m.slime_source.contains("impl Gen2 {"), "generic Default impl must not drop <T>");
}

#[test]
fn trust_boundary_covers_unsafe_tests_extern_statics_and_ptr_ops() {
    let rust = r#"
extern "C" {
    static mut GLOBAL_C: i32;
}

#[test]
unsafe fn unsafe_test_case() {
    unsafe {
        let mut x = 0i32;
        let a: *mut i32 = &mut x;
        std::ptr::write(a, 1);
        std::ptr::copy_nonoverlapping(a, a, 1);
        let _ = a.add(1).read();
    }
}
"#;
    let m = translate_source(rust, "src/trust.rs", &opts()).expect("translate");
    assert!(m.uses_trusted);
    assert!(m.slime_source.contains("extern \"c\" static mut GLOBAL_C"), "extern static dropped:\n{}", m.slime_source);
    assert!(m.obligations.iter().any(|o| o.kind == "static_mut"));
    assert!(m.obligations.iter().any(|o| o.kind == "unsafe_fn"));
    assert!(m.obligations.iter().any(|o| o.kind == "pointer_mem_op"));
    assert!(m.obligations.iter().any(|o| o.kind == "pointer_arithmetic"));
    assert!(m.diagnostics.iter().any(|d| d.code == "M_EXTERN_STATIC"));
}

#[test]
fn stmt_macros_expand_and_private_macros_stay_module_scoped() {
    let rust = r#"
macro_rules! bump {
    ($x:ident) => { $x += 1; };
}

pub fn go() -> i32 {
    let mut n = 0;
    bump!(n);
    n
}
"#;
    let m = translate_source(rust, "src/stmt_mac.rs", &opts()).expect("translate");
    assert!(m.macros_expanded >= 1);
    assert!(m.slime_source.contains("n += 1"), "stmt macro did not expand:\n{}", m.slime_source);

    let root = temp_dir("macro_scope");
    let rs = root.join("rs");
    let sl = root.join("sl");
    fs::create_dir_all(rs.join("src")).expect("mkdir");
    fs::write(rs.join("Cargo.toml"), "[package]\nname = \"mac_scope\"\nversion = \"0.1.0\"\nlicense = \"MIT\"\n").expect("toml");
    fs::write(rs.join("src/lib.rs"), "mod a;\nmod b;\n").expect("lib");
    fs::write(rs.join("src/a.rs"), "macro_rules! val { () => { 11 }; }\npub fn fa() -> i32 { val!() }\n").expect("a");
    fs::write(rs.join("src/b.rs"), "macro_rules! val { () => { 22 }; }\npub fn fb() -> i32 { val!() }\n").expect("b");
    let _ = translate_crate(&rs, &sl, &opts()).expect("translate_crate");
    assert!(fs::read_to_string(sl.join("src/a.slime")).expect("ra").contains("11"));
    assert!(fs::read_to_string(sl.join("src/b.slime")).expect("rb").contains("22"));
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn comments_metadata_parse_error_pct_and_stderr_parity_are_honest() {
    let rust = "// copyright header\n//! module doc line\n/// outer fn doc\npub fn f() -> i32 {\n    /// inner orphan doc\n    let x = 1;\n    x\n}\n";
    let m = translate_source(rust, "src/c.rs", &opts()).expect("translate");
    assert!(m.slime_source.contains("// copyright header"), "missing copyright:\n{}", m.slime_source);
    assert!(m.slime_source.contains("//! module doc line"), "missing module doc:\n{}", m.slime_source);
    assert_eq!(m.slime_source.matches("/// outer fn doc").count(), 1, "outer doc duplicated:\n{}", m.slime_source);
    assert_eq!(m.slime_source.matches("/// inner orphan doc").count(), 1, "inner orphan doc missing or duplicated:\n{}", m.slime_source);
    assert_eq!(m.comments_emitted, 4);
    assert_eq!(m.comments_total, 4);

    // Workspace metadata must inherit real values (not fabricated defaults) and fall back to "unknown".
    let root = temp_dir("ws_meta");
    let member = root.join("member");
    fs::create_dir_all(&member).expect("mkdir");
    fs::write(root.join("Cargo.toml"), "[workspace]\nmembers = [\"member\"]\n[workspace.package]\nversion = \"2.3.4\"\nlicense = \"BSD-3-Clause\"\n").expect("ws toml");
    let (_, v, l) = parse_cargo_metadata("[package]\nname = \"m\"\nversion.workspace = true\nlicense.workspace = true\n", &member);
    assert_eq!((v.as_str(), l.as_str()), ("2.3.4", "BSD-3-Clause"));
    let orphan = temp_dir("ws_orphan");
    let (_, ov, ol) = parse_cargo_metadata("[package]\nname = \"o\"\nversion = { workspace = true }\nlicense = { workspace = true }\n", &orphan);
    assert_eq!((ov.as_str(), ol.as_str()), ("unknown", "unknown"));
    let _ = fs::remove_dir_all(&root);
    let _ = fs::remove_dir_all(&orphan);

    // A crate with parse_errors > 0 and 0 functions must report 0.0%, never 100.0%.
    let bad_rep = CrateReport {
        name: "bad".to_owned(),
        version: "unknown".to_owned(),
        license: "unknown".to_owned(),
        files_total: 1,
        parse_errors: 1,
        rust_loc: 5,
        slime_loc: 0,
        prod_fns_total: 0,
        prod_fns_clean: 0,
        test_fns_total: 0,
        test_fns_clean: 0,
        macros_expanded: 0,
        comments_emitted: 0,
        comments_total: 0,
        uses_trusted: false,
        obligations_count: 0,
        trusted_only_dirty_prod: 0,
        diag_counts: BTreeMap::new(),
        dirty_prod_by_diag: BTreeMap::new(),
        slime_check: None,
        rust_check_ok: None,
    };
    assert_eq!(bad_rep.clean_prod_pct(), 0.0);

    // `compare_executables` must detect stderr mismatches.
    let vdir = temp_dir("stderr_cmp");
    let r_src = vdir.join("r.rs");
    let s_src = vdir.join("s.rs");
    let r_bin = vdir.join("r_bin");
    let s_bin = vdir.join("s_bin");
    fs::write(&r_src, "fn main() { eprintln!(\"err-rust\"); }\n").expect("wr");
    fs::write(&s_src, "fn main() { eprintln!(\"err-slime\"); }\n").expect("ws");
    assert!(Command::new("rustc").arg(&r_src).arg("-o").arg(&r_bin).status().expect("cr").success());
    assert!(Command::new("rustc").arg(&s_src).arg("-o").arg(&s_bin).status().expect("cs").success());
    let rep = compare_executables(&r_bin, &s_bin, &[vec![]], 2).expect("cmp");
    assert!(!rep.outputs_match, "stderr mismatch must fail parity");
    let _ = fs::remove_dir_all(&vdir);
}

#[test]
fn round3_obligations_shadowing_bool_casts_and_cfg_mod_are_sound() {
    let rust = r#"
pub const K: i32 = unsafe { 42 };

pub fn pure_fn() -> i32 {
    let a = 1;
    a
}

pub fn if_unsafe_cond(flag: bool) -> i32 {
    if unsafe { flag } {
        let a = 1;
        a
    } else {
        2
    }
}

pub fn closure_shadow(x: bool) -> u32 {
    let f = |x: u32| !x;
    let g = |x| !x;
    let _ = g(true);
    let _ = x;
    f(7)
}

pub fn match_and_if_let_shadow(x: u32, opt: Option<bool>) -> bool {
    let r = match opt {
        Some(x) => !x,
        None => x == 0,
    };
    if let Some(x) = opt {
        let _ = !x;
    }
    r
}

pub fn bool_casts(b: bool) -> (u32, i32, u8) {
    (b as u32, b as i32, b as u8)
}

#[cfg(unix)]
pub mod os_impl {
    pub const TAG: i32 = 1;
}

#[cfg(unix)]
pub const OS_CONST: i32 = 1;

#[cfg(unix)]
pub type OsInt = i32;

#[cfg(unix)]
pub trait OsTrait {}

#[cfg(unix)]
impl OsTrait for i32 {}

#[cfg(test)]
mod cfg_test_should_not_flag {}
"#;
    let m = translate_source(rust, "src/r3.rs", &opts()).expect("translate");
    let src = &m.slime_source;
    // 1. const K's obligation must precede `const K`, NEVER leak into `pure_fn`.
    let k_ob = src.find("@slime-obligation(").expect("K obligation");
    let k_decl = src.find("pub const K:").expect("const K");
    let pure_decl = src.find("pub fn pure_fn()").expect("pure_fn");
    assert!(k_ob < k_decl, "obligation must sit above const K:\n{src}");
    let pure_body = &src[pure_decl..src.find("pub fn if_unsafe_cond").expect("if_unsafe_cond")];
    assert!(!pure_body.contains("@slime-obligation("), "K's obligation leaked into pure_fn:\n{pure_body}");

    // 2. `if unsafe { flag }` obligation must sit above `if`, NOT inside `then` branch.
    let if_fn = &src[src.find("pub fn if_unsafe_cond").expect("if_unsafe_cond")..src.find("pub fn closure_shadow").expect("closure_shadow")];
    let if_ob = if_fn.find("@slime-obligation(").expect("if_unsafe_cond obligation");
    let if_kw = if_fn.find("if {").expect("if {");
    assert!(if_ob < if_kw, "obligation leaked inside then branch:\n{if_fn}");

    // 3. Closure typed param shadows outer bool -> ~x; untyped shadows to unknown -> M_AMBIGUOUS_NOT.
    let cl_fn = &src[src.find("pub fn closure_shadow").expect("closure_shadow")..src.find("pub fn match_and_if_let_shadow").expect("match_and_if_let_shadow")];
    assert!(cl_fn.contains("|x: u32| ~x"), "closure typed shadow must emit ~x:\n{cl_fn}");
    let by_name: BTreeMap<_, _> = m.functions.iter().map(|f| (f.name.as_str(), f)).collect();
    assert!(by_name["closure_shadow"].diag_codes.contains(&"M_AMBIGUOUS_NOT".to_owned()), "untyped closure shadow must flag M_AMBIGUOUS_NOT");

    // 4. match / if-let arm shadows outer u32 -> must NOT emit ~x on bool.
    // Wave 4 unwraps `Option<bool>` payload type cleanly, so `!x` is now proven bool (clean!).
    let ma_fn = &src[src.find("pub fn match_and_if_let_shadow").expect("match_and_if_let_shadow")..src.find("pub fn bool_casts").expect("bool_casts")];
    assert!(!ma_fn.contains("~x"), "match/if-let shadow leaked outer u32 into bool arm:\n{ma_fn}");
    assert!(ma_fn.contains("Some(x) => !x"), "match arm must stay !x:\n{ma_fn}");
    assert!(by_name["match_and_if_let_shadow"].clean, "proven Option<bool> shadow must be clean: {:?}", by_name["match_and_if_let_shadow"]);
    let unk_m = translate_source(
        "pub fn match_unknown_shadow(x: u32) -> bool { let opt = opaque(); match opt { Some(x) => !x, None => false } }\n",
        "src/unk_shadow.rs",
        &opts(),
    )
    .expect("translate unknown shadow");
    assert!(
        unk_m.slime_source.contains("Some(x) => !x")
            && !unk_m.slime_source.contains("~x")
            && unk_m.diagnostics.iter().any(|d| d.code == "M_AMBIGUOUS_NOT"),
        "opaque Option match shadow must keep !x + M_AMBIGUOUS_NOT:\n{}",
        unk_m.slime_source
    );

    // 5. bool casts: only `to_u32()` exists in Slime; `i32`/`u8` lower to exact `if b { 1T } else { 0T }`.
    let bc_fn = &src[src.find("pub fn bool_casts").expect("bool_casts")..src.find("// #[cfg").expect("cfg comment")];
    assert!(bc_fn.contains("b.to_u32()"), "bool as u32 should use to_u32:\n{bc_fn}");
    assert!(!bc_fn.contains(".to_i32()") && !bc_fn.contains(".to_u8()"), "unsupported bool.to_* emitted:\n{bc_fn}");
    assert!(bc_fn.contains("if b { 1i32 } else { 0i32 }"), "bool as i32 must emit if/else:\n{bc_fn}");
    assert!(bc_fn.contains("if b { 1u8 } else { 0u8 }"), "bool as u8 must emit if/else:\n{bc_fn}");
    assert!(by_name["bool_casts"].clean);

    // 6. #[cfg(unix)] flagged on mod, const, type, trait, impl (all 5).
    let cfg_count = m.diagnostics.iter().filter(|d| d.code == "M_CFG_ATTR").count();
    assert_eq!(cfg_count, 5, "expected 5 M_CFG_ATTR diags (mod/const/type/trait/impl), got {cfg_count}: {:?}", m.diagnostics);
}
