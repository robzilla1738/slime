//! Z01 Phase 2 regression tests for `@once const` (`OnceLock`, `LazyLock`, non-const `static`),
//! capturing `FnMut` parameter/call-site lowering, `const` fixed-width cast folding,
//! enum glob/variant imports, `unwrap_or`/`std::env::consts` `to_owned`, and live
//! VM/JIT/Native parity against `rustc`.

use slime_migrate::{translate_crate, translate_source, MigrateOptions};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering};

fn slime_bin() -> PathBuf {
    if let Ok(p) = std::env::var("SLIME_BIN") {
        let pb = PathBuf::from(p);
        if pb.is_file() {
            return pb;
        }
    }
    let exe = std::env::current_exe().expect("current_exe");
    let cand = exe.parent().and_then(Path::parent).expect("target dir").join("slime");
    if cand.is_file() {
        return cand;
    }
    panic!("set SLIME_BIN to a built slime binary from staging f69e87a5+");
}

fn temp_dir(label: &str) -> PathBuf {
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let id = NEXT.fetch_add(1, Ordering::Relaxed);
    let dir = std::env::temp_dir().join(format!(
        "slime_p2_{label}_{}_{id}",
        std::process::id()
    ));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).expect("mkdir");
    dir
}

#[test]
fn once_const_lowers_pure_oncelock_lazylock_and_nonconst_static_and_rejects_unsafe_cases() {
    let rs = r#"
use std::sync::{LazyLock, Mutex, OnceLock};

fn compute_base() -> i32 { 20 + 22 }
fn make_greeting() -> String { String::from("hi-once") }

static LAZY_NUM: LazyLock<i32> = LazyLock::new(|| compute_base());
static ONCE_STR: OnceLock<String> = OnceLock::new();
static NONCONST: i32 = compute_base();

pub fn read_all() -> String {
    let a = *LAZY_NUM;
    let b = ONCE_STR.get_or_init(|| make_greeting());
    let c = NONCONST;
    format!("{a}:{b}:{c}")
}

pub fn forward_ref_before_decl() -> &'static String {
    FWD_ONCE.get_or_init(|| String::from("fwd"))
}
static FWD_ONCE: OnceLock<String> = OnceLock::new();

pub struct Holder { file: u32 }
impl Holder {
    pub fn self_capturing(&self) -> &'static u32 {
        static EMPTY: OnceLock<u32> = OnceLock::new();
        EMPTY.get_or_init(|| self.file)
    }
}

pub fn local_capturing(x: i32) -> &'static i32 {
    static CAP: OnceLock<i32> = OnceLock::new();
    CAP.get_or_init(|| x)
}

pub fn dual_init_flagged() -> &'static i32 {
    static DUAL: OnceLock<i32> = OnceLock::new();
    let _ = DUAL.get_or_init(|| 1);
    DUAL.get_or_init(|| 2)
}

static LOCKED: OnceLock<Mutex<i32>> = OnceLock::new();
static mut MUT_VAL: i32 = 0;
pub fn locked_and_mut_flagged() -> i32 {
    let _ = LOCKED.get_or_init(|| Mutex::new(0));
    unsafe { MUT_VAL }
}
"#;
    let m = translate_source(rs, "src/lib.rs", &MigrateOptions::default()).expect("translate");
    assert!(
        m.slime_source.contains("@once\nconst LAZY_NUM: i32 = compute_base()"),
        "{}",
        m.slime_source
    );
    assert!(
        m.slime_source.contains("@once\nconst ONCE_STR: String = make_greeting()"),
        "{}",
        m.slime_source
    );
    assert!(
        m.slime_source.contains("@once\nconst NONCONST: i32 = compute_base()"),
        "{}",
        m.slime_source
    );
    assert!(
        m.slime_source.contains("@once\nconst FWD_ONCE: String = \"fwd\".to_string()"),
        "{}",
        m.slime_source
    );
    let has = |item: &str, code: &str| {
        m.diagnostics
            .iter()
            .any(|d| d.item.as_deref() == Some(item) && d.code == code)
    };
    assert!(!has("read_all", "M_DEREF"), "*LAZY_NUM should not flag M_DEREF:\n{}", m.slime_source);
    assert!(!m.diagnostics.iter().any(|d| d.line == 7 && d.code == "M_STATIC"));
    assert!(!m.diagnostics.iter().any(|d| d.line == 8 && d.code == "M_STATIC"));
    assert!(!m.diagnostics.iter().any(|d| d.line == 9 && d.code == "M_STATIC"));
    assert!(
        m.diagnostics
            .iter()
            .any(|d| d.code == "M_STATIC" && d.item.as_deref().is_some_and(|n| n.ends_with("self_capturing"))),
        "self-capturing OnceLock must stay flagged: {:?}",
        m.diagnostics
    );
    assert!(has("local_capturing", "M_STATIC"), "local-capturing OnceLock must stay flagged");
    assert!(has("dual_init_flagged", "M_STATIC"), "dual-init OnceLock must stay flagged");
    assert!(
        m.diagnostics.iter().any(|d| d.code == "M_STATIC" && d.line == 42),
        "OnceLock<Mutex<i32>> must stay flagged: {:?}",
        m.diagnostics
    );
    assert!(
        m.diagnostics.iter().any(|d| d.code == "M_STATIC_MUT"),
        "static mut must stay flagged M_STATIC_MUT"
    );
}

#[test]
fn fn_mut_lowering_and_call_site_mut_forwarding_with_negatives() {
    let rs = r#"
pub fn apply_ref_mut(f: &mut impl FnMut(i32) -> i32, a: i32, b: i32) -> i32 {
    f(a) + f(b)
}

pub fn apply_val_mut(mut f: impl FnMut(i32) -> i32, x: i32) -> i32 {
    f(x)
}

pub fn caller_closures() -> i32 {
    let mut acc = 10i32;
    let r1 = apply_ref_mut(&mut |x: i32| {
        acc += x;
        acc
    }, 3, 5);
    let r2 = apply_val_mut(|x: i32| x + 1, 4);
    r1 + r2 + acc
}

pub fn bad_unmut(f: impl FnMut(i32) -> i32, x: i32) -> i32 { f(x) }
pub fn bad_send(f: &mut (impl FnMut(i32) -> i32 + Send), x: i32) -> i32 { f(x) }
"#;
    let m = translate_source(rs, "src/lib.rs", &MigrateOptions::default()).expect("translate");
    assert!(
        m.slime_source.contains("fn apply_ref_mut(mut f: FnMut(i32) -> i32"),
        "{}",
        m.slime_source
    );
    assert!(
        m.slime_source.contains("fn apply_val_mut(mut f: FnMut(i32) -> i32"),
        "{}",
        m.slime_source
    );
    assert!(
        m.slime_source.contains("apply_val_mut(mut |x: i32|"),
        "call site passing closure to mut FnMut must insert `mut `:\n{}",
        m.slime_source
    );
    let has = |item: &str, code: &str| {
        m.diagnostics
            .iter()
            .any(|d| d.item.as_deref() == Some(item) && d.code == code)
    };
    assert!(!has("apply_ref_mut", "M_IMPL_TRAIT"));
    assert!(!has("apply_val_mut", "M_IMPL_TRAIT"));
    assert!(has("bad_unmut", "M_IMPL_TRAIT"));
    assert!(has("bad_send", "M_IMPL_TRAIT"));
}

#[test]
fn const_fixed_width_casts_enum_globs_unwrap_or_and_env_consts() {
    let rs = r#"
pub const SEED: i64 = 0x2545_f491_4f6c_dd1d_u64 as i64;
pub const NEG_WEIGHT: i64 = 0x9e37_79b9_7f4a_7c15_u64 as i64;

pub enum Token { Alpha, Beta(i32) }
use Token::{Alpha, Beta};

pub fn pick(t: Token) -> i32 {
    match t {
        Alpha => 1,
        Beta(v) => v,
    }
}

pub fn text_helpers(o: Option<&str>) -> (String, String) {
    (o.unwrap_or("fallback").to_owned(), std::env::consts::ARCH.to_owned())
}

pub fn byte_slice_stays_flagged(b: &[u8]) -> Vec<u8> {
    b.to_owned()
}
"#;
    let m = translate_source(rs, "src/lib.rs", &MigrateOptions::default()).expect("translate");
    assert!(
        m.slime_source.contains("const SEED: i64 = 2685821657736338717i64"),
        "{}",
        m.slime_source
    );
    assert!(
        m.slime_source.contains("const NEG_WEIGHT: i64 = -7046029254386353131i64"),
        "{}",
        m.slime_source
    );
    assert!(
        !m.slime_source.contains("\nuse Token."),
        "enum variant import must expand rather than emit `use Token.*`:\n{}",
        m.slime_source
    );
    assert!(
        m.slime_source.contains("Token.Alpha => 1") && m.slime_source.contains("Token.Beta(v) => v"),
        "{}",
        m.slime_source
    );
    let has = |item: &str, code: &str| {
        m.diagnostics
            .iter()
            .any(|d| d.item.as_deref() == Some(item) && d.code == code)
    };
    assert!(!has("text_helpers", "M_TO_OWNED"), "{:?}\n{}", m.diagnostics, m.slime_source);
    assert!(has("byte_slice_stays_flagged", "M_TO_OWNED"));
}

#[test]
fn live_parity_once_const_fn_mut_const_cast_and_enum_import_vs_rustc() {
    let dir = temp_dir("live_parity");
    let rs = r#"
use std::sync::{LazyLock, OnceLock};

const NEG_WEIGHT: i64 = 0x9e37_79b9_7f4a_7c15_u64 as i64;

fn seed_num() -> i32 {
    let mut s = 0i32;
    let mut i = 1i32;
    while i <= 6i32 {
        s += i * 2i32;
        i += 1i32;
    }
    s
}

static BASE: LazyLock<i32> = LazyLock::new(|| seed_num());
static LABEL: OnceLock<String> = OnceLock::new();

enum Kind { Zero, Val(i32) }
use Kind::{Zero, Val};

fn kind_score(k: Kind) -> i32 {
    match k {
        Zero => 0,
        Val(v) => v,
    }
}

fn apply_mut(f: &mut impl FnMut(i32) -> i32, a: i32, b: i32) -> i32 {
    f(a) + f(b)
}

fn main() {
    let mut acc = 10i32;
    let r = apply_mut(&mut |x: i32| {
        acc += x;
        acc
    }, 3, 5);
    let lbl = LABEL.get_or_init(|| String::from("ok-once"));
    println!("base={} lbl={} mut={} acc={} k={} w={}", *BASE, lbl, r, acc, kind_score(Val(7)), NEG_WEIGHT);
}
"#;
    let rs_path = dir.join("p2.rs");
    let rs_bin = dir.join("p2_rs");
    let sl_path = dir.join("p2.slime");
    let nat_dir = dir.join("p2_nat");
    fs::write(&rs_path, rs).expect("write rs");
    assert!(
        Command::new("rustc")
            .args(["--edition=2021", &rs_path.to_string_lossy(), "-o", &rs_bin.to_string_lossy()])
            .status()
            .expect("rustc")
            .success()
    );
    let want = String::from_utf8_lossy(&Command::new(&rs_bin).output().expect("run rs").stdout).into_owned();

    let m = translate_source(rs, "main.rs", &MigrateOptions::default()).expect("translate");
    assert!(
        m.diagnostics.is_empty(),
        "expected 0 diagnostics, got {:?}\n{}",
        m.diagnostics,
        m.slime_source
    );
    fs::write(&sl_path, &m.slime_source).expect("write slime");

    let sb = slime_bin();
    let vm = Command::new(&sb)
        .args(["run", &sl_path.to_string_lossy(), "--backend", "vm", "--no-record"])
        .output()
        .expect("vm");
    assert!(vm.status.success(), "vm failed:\n{}\n{}", String::from_utf8_lossy(&vm.stderr), m.slime_source);
    assert_eq!(String::from_utf8_lossy(&vm.stdout), want, "VM mismatch");

    let jit = Command::new(&sb)
        .args(["run", &sl_path.to_string_lossy(), "--backend", "jit", "--no-record"])
        .output()
        .expect("jit");
    assert!(jit.status.success(), "jit failed:\n{}", String::from_utf8_lossy(&jit.stderr));
    assert_eq!(String::from_utf8_lossy(&jit.stdout), want, "JIT mismatch");

    assert!(
        Command::new(&sb)
            .args(["build", &sl_path.to_string_lossy(), "-o", &nat_dir.to_string_lossy()])
            .status()
            .expect("build")
            .success()
    );
    let nat = Command::new(nat_dir.join("p2")).output().expect("nat");
    assert!(nat.status.success());
    assert_eq!(String::from_utf8_lossy(&nat.stdout), want, "Native mismatch");

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn root_shared_module_rewrite_stays_scoped_to_root_parent() {
    let dir = temp_dir("scope_guard");
    let pkg = dir.join("pkg");
    let out = dir.join("out");
    fs::create_dir_all(pkg.join("src/ops")).expect("mkdir");
    fs::write(
        pkg.join("Cargo.toml"),
        "[package]\nname = \"scope_guard\"\nversion = \"0.1.0\"\nedition = \"2021\"\n",
    )
    .expect("toml");
    fs::write(pkg.join("src/lib.rs"), "pub mod a;\npub mod b;\npub mod ops;\n").expect("lib");
    fs::write(
        pkg.join("src/a.rs"),
        "use crate::b::B;\npub struct A { pub x: i32 }\npub fn use_b(v: B) -> i32 { v.y }\n",
    )
    .expect("a");
    fs::write(
        pkg.join("src/b.rs"),
        "use crate::a::A;\npub struct B { pub y: i32 }\npub fn use_a(v: A) -> i32 { v.x }\n",
    )
    .expect("b");
    fs::write(pkg.join("src/ops/mod.rs"), "pub mod t;\npub fn v() -> i32 { t::zero() }\n").expect("ops");
    fs::write(pkg.join("src/ops/t.rs"), "pub fn zero() -> i32 { 0 }\n").expect("t");

    let rep = translate_crate(&pkg, &out, &MigrateOptions::default()).expect("translate");
    assert_eq!(rep.parse_errors, 0);
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn root_shared_broadcast_rewrites_already_extracted_subdir_helper() {
    // Regression for `slime-mir`: `ops/_table_shared.slime` was extracted before
    // `semantics.BackendKind` moved to `_semantics_shared.slime`; the root broadcast
    // must rewrite already-extracted helpers so `ops._table_shared -> semantics`
    // does not leave a cross-directory cycle.
    let dir = temp_dir("extracted_broadcast");
    let pkg = dir.join("pkg");
    let out = dir.join("out");
    fs::create_dir_all(pkg.join("src/ops")).expect("mkdir");
    fs::write(
        pkg.join("Cargo.toml"),
        "[package]\nname = \"exb\"\nversion = \"0.1.0\"\nedition = \"2021\"\n",
    )
    .expect("toml");
    fs::write(pkg.join("src/lib.rs"), "pub mod ops;\npub mod sem;\n").expect("lib");
    fs::write(
        pkg.join("src/ops/mod.rs"),
        "pub mod check;\npub mod table;\n",
    )
    .expect("ops mod");
    fs::write(
        pkg.join("src/ops/table.rs"),
        "use crate::sem::Kind;\npub struct Spec { pub k: Kind }\npub fn helper(s: Spec) -> i32 { s.k as i32 }\npub fn top(s: Spec) -> i32 { crate::ops::check::verify(s) }\n",
    )
    .expect("table");
    fs::write(
        pkg.join("src/ops/check.rs"),
        "use crate::ops::table::Spec;\npub fn verify(s: Spec) -> i32 { crate::ops::table::helper(s) }\n",
    )
    .expect("check");
    fs::write(
        pkg.join("src/sem.rs"),
        "use crate::ops::check::verify;\nuse crate::ops::table::Spec;\n#[derive(Copy, Clone)]\npub enum Kind { A = 1, B = 2 }\npub fn run(k: Kind) -> i32 { verify(Spec { k }) }\n",
    )
    .expect("sem");

    let rep = translate_crate(&pkg, &out, &MigrateOptions::default()).expect("translate");
    assert_eq!(rep.parse_errors, 0);
    let sb = slime_bin();
    let chk = Command::new(&sb)
        .args(["check", &out.to_string_lossy(), "--json"])
        .output()
        .expect("slime check");
    let stdout = String::from_utf8_lossy(&chk.stdout);
    assert!(
        !stdout.contains("E0212"),
        "unexpected cycle after extracted-helper broadcast:\n{stdout}"
    );
    let _ = fs::remove_dir_all(&dir);
}
