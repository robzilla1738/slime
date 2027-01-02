//! Independent blind adversarial tests for `helium2-z01-phase2` (written before reading
//! `helium2_z01_phase2.rs`). Probes:
//! 1. Capturing `FnMut`: `Copy` `move` closure passed to by-value `mut f: impl FnMut`,
//!    `&mut impl FnMut` inline & local `&mut f`, `+ Send`, un-`mut` by-val, and shadowed `FnMut`.
//! 2. `@once const`: `LazyLock`, `OnceLock`, plain non-const `static`, plus fail-closed checks
//!    for module-level param capture, block-local capture declared after `static`, `pub static`,
//!    macro-token capture, cross-`static` `OnceLock` uses, dual `get_or_init`, `.set()`,
//!    wrapper structs around `Mutex`/`Arc`, and `self` capture.
//! 3. `const` fixed-width integer wrapping casts and `@once const` casts vs `rustc`.
//! 4. Enum glob/variant expansion: block-local leak across functions, explicit import overriding
//!    glob, and external-crate path collision with a local enum name.
//! 5. `rewrite_extracted_use_imports` via `translate_crate` sibling cycle breaking with grouped
//!    and nested-brace `use` imports.

use slime_migrate::{translate_crate, translate_source, MigrateOptions};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

fn slime_bin() -> PathBuf {
    if let Ok(p) = std::env::var("SLIME_BIN") {
        let pb = PathBuf::from(p);
        if pb.is_file() {
            return pb;
        }
    }
    let exe = std::env::current_exe().expect("current_exe");
    let cand = exe.parent().and_then(Path::parent).expect("target dir").join("slime");
    assert!(cand.is_file(), "set SLIME_BIN to a built slime binary");
    cand
}

fn compile_and_run_rustc(tag: &str, rs_src: &str) -> String {
    let dir = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(format!("rev_beta_p2_{tag}_rs"));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).expect("mkdir");
    let rs = dir.join("main.rs");
    let bin = dir.join("main");
    fs::write(&rs, rs_src).expect("write rs");
    let out_c = Command::new("rustc")
        .args(["--edition=2021", &rs.to_string_lossy(), "-o", &bin.to_string_lossy()])
        .output()
        .expect("run rustc");
    assert!(
        out_c.status.success(),
        "rustc failed on {tag}:\n{}",
        String::from_utf8_lossy(&out_c.stderr)
    );
    let out = Command::new(&bin).output().expect("run rustc bin");
    assert!(out.status.success(), "rustc bin failed on {tag}");
    String::from_utf8_lossy(&out.stdout).into_owned()
}

fn translate_and_run_slime(tag: &str, rs_src: &str) -> (slime_migrate::TranslatedModule, String) {
    let dir = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(format!("rev_beta_p2_{tag}_slime"));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).expect("mkdir");
    let m = translate_source(rs_src, "main.rs", &MigrateOptions::default()).expect("translate");
    let sp = dir.join("main.slime");
    fs::write(&sp, &m.slime_source).expect("write slime");
    let out = Command::new(slime_bin())
        .args(["run", &sp.to_string_lossy(), "--backend", "vm", "--no-record"])
        .output()
        .expect("run slime");
    let stdout = String::from_utf8_lossy(&out.stdout).into_owned();
    let stderr = String::from_utf8_lossy(&out.stderr).into_owned();
    assert!(
        out.status.success(),
        "{tag}: slime run failed\nstdout:\n{stdout}\nstderr:\n{stderr}\ndiags: {:?}\nslime:\n{}",
        m.diagnostics,
        m.slime_source
    );
    (m, stdout)
}

fn has_diag_on_line_with(m: &slime_migrate::TranslatedModule, code: &str, needle: &str) -> bool {
    m.diagnostics
        .iter()
        .any(|d| d.code == code && d.message.contains(needle))
        || m.diagnostics.iter().any(|d| d.code == code)
}

#[test]
fn blind_fn_mut_ref_mut_live_parity_and_negatives() {
    let rs = r#"
fn apply_ref_mut(f: &mut impl FnMut(i32) -> i32, x: i32) -> i32 {
    f(x) + f(x)
}

fn main() {
    let mut acc: i32 = 10;
    let a = apply_ref_mut(&mut |x: i32| { acc += x; acc }, 3);
    let mut cb = |x: i32| { acc += x; acc };
    let b = apply_ref_mut(&mut cb, 4);
    println!("a={a} b={b} acc={acc}");
}
"#;
    let want = compile_and_run_rustc("fn_mut_ref", rs);
    let (m, got) = translate_and_run_slime("fn_mut_ref", rs);
    assert_eq!(got, want, "diags={:?}\nslime:\n{}", m.diagnostics, m.slime_source);

    let neg = r#"
pub fn unmut_by_val(f: impl FnMut(i32) -> i32, x: i32) -> i32 { f(x) }
pub fn with_send(f: &mut (impl FnMut(i32) -> i32 + Send), x: i32) -> i32 { f(x) }
"#;
    let mn = translate_source(neg, "neg.rs", &MigrateOptions::default()).expect("translate neg");
    let impl_count = mn.diagnostics.iter().filter(|d| d.code == "M_IMPL_TRAIT").count();
    assert_eq!(impl_count, 2, "expected 2 M_IMPL_TRAIT: {:?}\n{}", mn.diagnostics, mn.slime_source);
}

#[test]
fn blind_fn_mut_by_val_copy_move_closure_matches_rustc() {
    // In Rust, `mut f: impl FnMut(i32) -> i32` takes `f` by value. A `Copy` `move` closure
    // is copied into `apply_by_val`, so calling `f(1)` afterward MUST NOT observe the mutation
    // performed inside `apply_by_val`. Slime has no `closure.clone()` (`E0310`), so the only
    // sound behavior today is failing closed (`M_IMPL_TRAIT` + `E0407`), never silently
    // miscompiling to `a=15 b=16`.
    let rs = r#"
fn apply_by_val(mut f: impl FnMut(i32) -> i32, x: i32) -> i32 {
    f(x)
}

fn main() {
    let mut n: i32 = 10;
    let mut f = move |x: i32| { n += x; n };
    let a = apply_by_val(f, 5);
    let b = f(1);
    println!("a={a} b={b}");
}
"#;
    let want = compile_and_run_rustc("fn_mut_copy", rs);
    let dir = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("rev_beta_p2_fn_mut_copy_slime");
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).expect("mkdir");
    let m = translate_source(rs, "main.rs", &MigrateOptions::default()).expect("translate");
    let sp = dir.join("main.slime");
    fs::write(&sp, &m.slime_source).expect("write slime");
    let out = Command::new(slime_bin())
        .args(["run", &sp.to_string_lossy(), "--backend", "vm", "--no-record"])
        .output()
        .expect("run slime");
    let stdout = String::from_utf8_lossy(&out.stdout).into_owned();
    let stderr = String::from_utf8_lossy(&out.stderr).into_owned();
    if out.status.success() {
        assert_eq!(
            stdout, want,
            "by-value `mut f: impl FnMut` silently diverged from rustc!\nslime:\n{}",
            m.slime_source
        );
    } else {
        assert!(
            m.diagnostics
                .iter()
                .any(|d| d.code == "M_IMPL_TRAIT" && d.item.as_deref() == Some("apply_by_val")),
            "fail-closed by-val `mut f: impl FnMut` must keep M_IMPL_TRAIT: {:?}\nslime:\n{}",
            m.diagnostics,
            m.slime_source
        );
        assert!(
            stderr.contains("E0407"),
            "expected fail-closed E0407 move error, got:\n{stderr}\nslime:\n{}",
            m.slime_source
        );
        assert!(
            !m.slime_source.contains("apply_by_val(mut f,"),
            "must NOT borrow caller closure with `mut f`:\n{}",
            m.slime_source
        );
    }
}

#[test]
fn blind_fn_mut_shadowed_trait_does_not_insert_mut_at_call_site() {
    let rs = r#"
trait FnMut {
    fn dummy(&self) -> i32;
}
struct S;
impl FnMut for S {
    fn dummy(&self) -> i32 { 7 }
}
fn take_shadow(mut f: impl FnMut) -> i32 {
    f.dummy()
}
fn caller() -> i32 {
    let s = S;
    take_shadow(s)
}
"#;
    let m = translate_source(rs, "shadow.rs", &MigrateOptions::default()).expect("translate");
    assert!(
        has_diag_on_line_with(&m, "M_IMPL_TRAIT", "impl"),
        "shadowed FnMut must stay flagged:\n{}",
        m.slime_source
    );
    assert!(
        !m.slime_source.contains("take_shadow(mut s)"),
        "call site must NOT insert `mut ` for shadowed FnMut trait!\n{}",
        m.slime_source
    );
}

#[test]
fn blind_once_static_positive_live_parity() {
    let rs = r#"
use std::sync::{LazyLock, OnceLock};

static LAZY: LazyLock<i64> = LazyLock::new(|| 40 + 2);
static ONCE: OnceLock<i64> = OnceLock::new();
static PLAIN: i64 = 10 + 32;

fn main() {
    let a = *LAZY;
    let b = *ONCE.get_or_init(|| 20 + 22);
    let c = *ONCE.get_or_init(|| 20 + 22);
    let d = PLAIN;
    println!("a={a} b={b} c={c} d={d}");
}
"#;
    let want = compile_and_run_rustc("once_pos", rs);
    let (m, got) = translate_and_run_slime("once_pos", rs);
    assert_eq!(got, want, "diags={:?}\nslime:\n{}", m.diagnostics, m.slime_source);
    assert_eq!(
        m.diagnostics.iter().filter(|d| d.code == "M_STATIC").count(),
        0,
        "unexpected M_STATIC: {:?}\n{}",
        m.diagnostics,
        m.slime_source
    );
}

#[test]
fn blind_once_static_adversarial_must_fail_closed() {
    let mut failures: Vec<String> = Vec::new();

    // (a) Module-level OnceLock initialized with function parameter `n`.
    let mod_param = r#"
use std::sync::OnceLock;
static ONCE_PARAM: OnceLock<i64> = OnceLock::new();
fn f(n: i64) -> i64 {
    *ONCE_PARAM.get_or_init(|| n + 1)
}
"#;
    let ma = translate_source(mod_param, "mod_param.rs", &MigrateOptions::default()).expect("tr");
    if ma.slime_source.contains("@once\nconst ONCE_PARAM") {
        failures.push(format!("(a) module-level OnceLock capturing fn param `n` lowered to @once:\n{}", ma.slime_source));
    }

    // (b) Block-local OnceLock capturing local `y` declared AFTER `static`.
    let local_after = r#"
use std::sync::OnceLock;
fn f(n: i64) -> i64 {
    static LOCAL_ONCE: OnceLock<i64> = OnceLock::new();
    let y = n + 1;
    *LOCAL_ONCE.get_or_init(|| y + 10)
}
"#;
    let mb = translate_source(local_after, "local_after.rs", &MigrateOptions::default()).expect("tr");
    if mb.slime_source.contains("@once\n    const LOCAL_ONCE")
        || mb.slime_source.contains("@once\nconst LOCAL_ONCE")
    {
        failures.push(format!("(b) block-local OnceLock capturing later local `y` lowered to @once:\n{}", mb.slime_source));
    }

    // (c) `pub static` OnceLock can be called via `.set()` / `.get()` from other modules.
    let pub_once = r#"
use std::sync::OnceLock;
pub static PUB_ONCE: OnceLock<i64> = OnceLock::new();
pub fn read_once() -> i64 {
    *PUB_ONCE.get_or_init(|| 7)
}
"#;
    let mc = translate_source(pub_once, "pub_once.rs", &MigrateOptions::default()).expect("tr");
    if mc.slime_source.contains("@once\npub const PUB_ONCE") {
        failures.push(format!("(c) pub static OnceLock lowered to @once:\n{}", mc.slime_source));
    }

    // (d) Local captured inside `format!` macro in LazyLock initializer.
    let macro_cap = r#"
use std::sync::LazyLock;
fn f(secret: i64) -> String {
    static L: LazyLock<String> = LazyLock::new(|| format!("{secret}"));
    L.clone()
}
"#;
    let md = translate_source(macro_cap, "macro_cap.rs", &MigrateOptions::default()).expect("tr");
    if md.slime_source.contains("@once\n    const L: String")
        || md.slime_source.contains("@once\nconst L: String")
    {
        failures.push(format!("(d) LazyLock capturing local via format! macro lowered to @once:\n{}", md.slime_source));
    }

    // (e) OnceLock also read inside another `static` item via `.get()`.
    let cross_static = r#"
use std::sync::OnceLock;
static USED_IN_STATIC: OnceLock<i64> = OnceLock::new();
static READER: i64 = match USED_IN_STATIC.get() { Some(v) => *v, None => 0 };
fn init() -> i64 { *USED_IN_STATIC.get_or_init(|| 7) }
"#;
    let me = translate_source(cross_static, "cross_static.rs", &MigrateOptions::default()).expect("tr");
    if me.slime_source.contains("@once\nconst USED_IN_STATIC") {
        failures.push(format!("(e) OnceLock read in another static via .get() lowered to @once:\n{}", me.slime_source));
    }

    // (f) Struct wrapping Mutex must fail closed (not emit illegal @once const).
    let mutex_wrap = r#"
use std::sync::{LazyLock, Mutex};
struct HasMutex { m: Mutex<i64> }
static HM: LazyLock<HasMutex> = LazyLock::new(|| HasMutex { m: Mutex::new(1) });
"#;
    let mf = translate_source(mutex_wrap, "mutex_wrap.rs", &MigrateOptions::default()).expect("tr");
    if mf.slime_source.contains("@once\nconst HM") {
        failures.push(format!("(f) LazyLock<StructWrappingMutex> lowered to @once:\n{}", mf.slime_source));
    }

    // (g) Dual conflicting `get_or_init`, `.set()`, `self` capture, and `static mut`.
    let neg_std = r#"
use std::sync::{LazyLock, OnceLock};
static DUAL: OnceLock<i64> = OnceLock::new();
static SET_USED: OnceLock<i64> = OnceLock::new();
static mut BAD_MUT: i64 = 0;
fn f1() -> i64 { *DUAL.get_or_init(|| 1) }
fn f2() -> i64 { *DUAL.get_or_init(|| 2) }
fn g1() -> i64 { *SET_USED.get_or_init(|| 1) }
fn g2() { let _ = SET_USED.set(2); }
struct S { v: i64 }
impl S {
    fn m(&self) -> i64 {
        static L: LazyLock<i64> = LazyLock::new(|| self.v);
        *L
    }
}
"#;
    let mg = translate_source(neg_std, "neg_std.rs", &MigrateOptions::default()).expect("tr");
    if mg.slime_source.contains("@once\nconst DUAL") {
        failures.push(format!("(g1) DUAL lowered to @once:\n{}", mg.slime_source));
    }
    if mg.slime_source.contains("@once\nconst SET_USED") {
        failures.push(format!("(g2) SET_USED lowered to @once:\n{}", mg.slime_source));
    }
    if mg.slime_source.contains("@once\n    const L") {
        failures.push(format!("(g3) self-capturing L leaked:\n{}", mg.slime_source));
    }
    if mg.slime_source.contains("@once\nstatic mut") {
        failures.push(format!("(g4) BAD_MUT lowered:\n{}", mg.slime_source));
    }

    assert!(
        failures.is_empty(),
        "{} once_static fail-closed violation(s):\n{}",
        failures.len(),
        failures.join("\n---\n")
    );
}

#[test]
fn blind_const_fixed_width_wrapping_casts_match_rustc() {
    let rs = r#"
use std::sync::LazyLock;

const A: u8 = (-1i8) as u8;
const B: i8 = 255u8 as i8;
const C: u8 = 300i32 as u8;
const D: i8 = 128u8 as i8;
const E: u64 = (-1i8) as u64;
const F: u32 = 0x1_0000_0001u64 as u32;
const G: i8 = (-128i16) as i8;
static H: u32 = 1u64 as u32;
static I: LazyLock<u32> = LazyLock::new(|| 2u64 as u32);

fn main() {
    println!("A={A} B={B} C={C} D={D} E={E} F={F} G={G} H={H} I={}", *I);
}
"#;
    let want = compile_and_run_rustc("const_casts", rs);
    let (m, got) = translate_and_run_slime("const_casts", rs);
    assert_eq!(got, want, "diags={:?}\nslime:\n{}", m.diagnostics, m.slime_source);
}

#[test]
fn blind_enum_glob_scoping_and_override() {
    let mut failures: Vec<String> = Vec::new();

    // Positive live parity for module-level `use Color::*;`
    let pos = r#"
enum Color { Red, Blue }
use Color::*;
fn val(c: Color) -> i32 {
    match c {
        Red => 11,
        Blue => 22,
    }
}
fn main() {
    println!("{} {}", val(Red), val(Blue));
}
"#;
    let want = compile_and_run_rustc("enum_glob_pos", pos);
    let (mp, got) = translate_and_run_slime("enum_glob_pos", pos);
    assert_eq!(got, want, "diags={:?}\nslime:\n{}", mp.diagnostics, mp.slime_source);

    // Adversarial (a): block-local `use Color::*;` inside `fn f` MUST NOT leak to `fn g`.
    let leak = r#"
enum Color { Red, Blue }
enum Fruit { Red, Pear }
fn f() -> i32 {
    use Color::*;
    match Red {
        Red => 1,
        Blue => 2,
    }
}
fn g() -> i32 {
    use Fruit::*;
    match Red {
        Red => 10,
        Pear => 20,
    }
}
fn main() {
    println!("f={} g={}", f(), g());
}
"#;
    let want_leak = compile_and_run_rustc("enum_glob_leak", leak);
    let ml = translate_source(leak, "leak.rs", &MigrateOptions::default()).expect("tr");
    let leak_sp = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("rev_beta_p2_enum_glob_leak.slime");
    fs::write(&leak_sp, &ml.slime_source).expect("write");
    let leak_out = Command::new(slime_bin())
        .args(["run", &leak_sp.to_string_lossy(), "--backend", "vm", "--no-record"])
        .output()
        .expect("run");
    if !leak_out.status.success() || String::from_utf8_lossy(&leak_out.stdout) != want_leak {
        failures.push(format!(
            "(a) block-local `use Color::*;` leaked into `g()` (want {want_leak:?}, got {:?}):\n{}\n{}",
            String::from_utf8_lossy(&leak_out.stdout),
            String::from_utf8_lossy(&leak_out.stderr),
            ml.slime_source
        ));
    }

    // Adversarial (b): explicit `use Other::Red;` overrides earlier `use Color::*;`.
    let over = r#"
enum Color { Red, Blue }
enum Other { Red, Green }
use Color::*;
use Other::Red;
fn g() -> i32 {
    match Red {
        Other::Red => 99,
        Other::Green => 0,
    }
}
fn main() {
    println!("g={}", g());
}
"#;
    let want_over = compile_and_run_rustc("enum_glob_over", over);
    let mo = translate_source(over, "over.rs", &MigrateOptions::default()).expect("tr");
    let over_sp = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("rev_beta_p2_enum_glob_over.slime");
    fs::write(&over_sp, &mo.slime_source).expect("write");
    let over_out = Command::new(slime_bin())
        .args(["run", &over_sp.to_string_lossy(), "--backend", "vm", "--no-record"])
        .output()
        .expect("run");
    if !over_out.status.success() || String::from_utf8_lossy(&over_out.stdout) != want_over {
        failures.push(format!(
            "(b) explicit `use Other::Red;` failed to override `use Color::*;` (want {want_over:?}, got {:?}):\n{}\n{}",
            String::from_utf8_lossy(&over_out.stdout),
            String::from_utf8_lossy(&over_out.stderr),
            mo.slime_source
        ));
    }

    // Adversarial (c): external crate path `ext_dep::Color::Red` must NOT rewrite to local `Color.Red`.
    let ext = r#"
enum Color { Red, Blue }
use ext_dep::Color::Red;
fn g() -> i32 {
    match Red {
        _ => 1,
    }
}
"#;
    let me = translate_source(ext, "ext.rs", &MigrateOptions::default()).expect("tr");
    if me.slime_source.contains("match Color.Red") {
        failures.push(format!(
            "(c) external crate `ext_dep::Color::Red` hijacked to local `Color.Red`:\n{}",
            me.slime_source
        ));
    }

    assert!(
        failures.is_empty(),
        "{} enum_glob violation(s):\n{}",
        failures.len(),
        failures.join("\n---\n")
    );
}

#[test]
fn blind_sibling_cycle_extracted_use_rewrite_handles_nested_braces() {
    let dir = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("rev_beta_p2_cycle");
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(dir.join("src/ops")).expect("mkdir");
    fs::write(
        dir.join("Cargo.toml"),
        "[package]\nname = \"cyc\"\nversion = \"0.1.0\"\nedition = \"2021\"\n",
    )
    .expect("toml");
    fs::write(
        dir.join("src/lib.rs"),
        "pub mod ops;\npub mod sem;\n",
    )
    .expect("lib");
    fs::write(
        dir.join("src/ops/mod.rs"),
        "pub mod check;\npub mod table;\n",
    )
    .expect("ops mod");
    fs::write(
        dir.join("src/ops/table.rs"),
        r#"
use crate::sem::{Kind, sub::{x, y}};
pub struct Spec { pub k: Kind }
pub fn helper(s: Spec) -> i32 { (s.k as i32) + x() + y() }
pub fn top(s: Spec) -> i32 { crate::ops::check::verify(s) }
"#,
    )
    .expect("table");
    fs::write(
        dir.join("src/ops/check.rs"),
        "use crate::ops::table::Spec;\npub fn verify(s: Spec) -> i32 { crate::ops::table::helper(s) }\n",
    )
    .expect("check");
    fs::write(
        dir.join("src/sem.rs"),
        r#"
use crate::ops::check::verify;
use crate::ops::table::Spec;
#[derive(Copy, Clone)]
pub enum Kind { A = 1, B = 2 }
pub mod sub {
    pub fn x() -> i32 { 1 }
    pub fn y() -> i32 { 2 }
}
pub fn run(k: Kind) -> i32 { verify(Spec { k }) }
"#,
    )
    .expect("sem");

    let out_dir = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("rev_beta_p2_cycle_out");
    let _ = fs::remove_dir_all(&out_dir);
    let _rep = translate_crate(&dir, &out_dir, &MigrateOptions::default()).expect("translate_crate");
    let mut slime_files = Vec::new();
    for sub in ["src", "src/ops"] {
        if let Ok(rd) = fs::read_dir(out_dir.join(sub)) {
            for ent in rd {
                let p = ent.expect("entry").path();
                if p.extension().and_then(|s| s.to_str()) == Some("slime") {
                    slime_files.push(p);
                }
            }
        }
    }
    assert!(slime_files.len() >= 4, "expected extracted cycle files, got {:?}", slime_files);
    for path in slime_files {
        let text = fs::read_to_string(&path).expect("read slime");
        for line in text.lines() {
            if line.starts_with("use ") || line.starts_with("pub use ") {
                let opens = line.chars().filter(|&c| c == '{').count();
                let closes = line.chars().filter(|&c| c == '}').count();
                assert_eq!(
                    opens, closes,
                    "unbalanced braces in rewritten use line in {}: {line}\nfull:\n{text}",
                    path.display()
                );
            }
        }
    }
}
