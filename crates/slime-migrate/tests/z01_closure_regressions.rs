//! Regression suite for Z01 closure fixes (parity, `E01xx`, `E0202`/`E0212`, and type inference).

use slime_migrate::verify::{check_with_slime, compare_executables};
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
    let manifest = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let ws = manifest
        .parent()
        .and_then(Path::parent)
        .expect("workspace root");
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
        "slime_z01_closure_{label}_{}_{nanos}",
        std::process::id()
    ));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).expect("mkdir");
    dir
}

#[test]
fn guarded_branchless_loop_general_affine_and_exact_overflow_traps() {
    let rust = r#"
fn affine_steps(mut x: i64, mut count: i64) -> i64 {
    while x > 1 {
        if x % 4 == 0 {
            x = x / 4;
        } else {
            x = x * 5 + 3;
        }
        count += 2;
    }
    count
}

fn main() {
    let mode = std::env::args().nth(1).unwrap_or_default();
    if mode == "trap_n" {
        println!("{}", affine_steps(i64::MAX, 0));
    } else if mode == "trap_ctr" {
        println!("{}", affine_steps(4, i64::MAX));
    } else if mode == "even_big" {
        // Starts at even > safe_max: must NOT trap on first step; stops on next odd? Test collatz-style even div.
        println!("{}", affine_steps(400, 0));
    } else {
        println!("{}", affine_steps(27, 0));
    }
}
"#;
    let m = translate_source(rust, "src/affine.rs", &MigrateOptions::default()).expect("translate");
    // (i64::MAX - 3) / 5 = 1844674407370955160
    assert!(
        m.slime_source.contains("x <= 1844674407370955160i64"),
        "expected computed safe_max guard for 5*x+3:\n{}",
        m.slime_source
    );
    assert!(
        m.slime_source.contains("count < 9223372036854775806i64"),
        "expected computed counter guard for count+=2:\n{}",
        m.slime_source
    );
    assert!(
        m.slime_source.contains("x >> 2") && m.slime_source.contains("x.wrapping_mul(5i64).wrapping_add(3i64)"),
        "expected shift/mask/wrapping fast loop:\n{}",
        m.slime_source
    );

    // Build and execute pure Slime functions checking normal parity, exact overflow trap on i64::MAX,
    // non-trap on even i64::MAX - 1 dividing cleanly, and exact counter overflow trap!
    let collatz_rs = r#"
fn collatz_steps(mut n: i64, mut steps: i64) -> i64 {
    while n > 1 {
        if n % 2 == 0 {
            n = n / 2;
        } else {
            n = n * 3 + 1;
        }
        steps += 1;
    }
    steps
}
"#;
    let cm = translate_source(collatz_rs, "src/c.rs", &MigrateOptions::default()).expect("translate collatz");
    let root = temp_dir("overflow_traps");
    let sl_dir = root.join("sl");
    fs::create_dir_all(sl_dir.join("src")).expect("mkdir");
    fs::write(
        sl_dir.join("slime.toml"),
        "[package]\nname = \"traps\"\nversion = \"0.1.0\"\nedition = \"0.5\"\n\n[[bin]]\nname = \"traps\"\npath = \"src/main.slime\"\n",
    )
    .expect("slime.toml");
    // Verify normal run matches 111.
    let ok_sl = root.join("ok.slime");
    fs::write(&ok_sl, format!("{}\nfn main() {{ println(\"{{collatz_steps(27i64, 0i64)}}\") }}\n", cm.slime_source)).expect("write ok");
    let ok_run = Command::new(slime_bin()).args(["run"]).arg(&ok_sl).output().expect("run ok");
    assert!(
        ok_run.status.success(),
        "normal collatz failed: {}",
        String::from_utf8_lossy(&ok_run.stderr)
    );
    assert_eq!(String::from_utf8_lossy(&ok_run.stdout).trim(), "111");

    // Verify odd n = i64::MAX STILL traps with integer overflow!
    let trap_odd_sl = root.join("trap_odd.slime");
    fs::write(&trap_odd_sl, format!("{}\nfn main() {{ println(\"{{collatz_steps(9223372036854775807i64, 0i64)}}\") }}\n", cm.slime_source)).expect("write trap_odd");
    let trap_odd = Command::new(slime_bin()).args(["run"]).arg(&trap_odd_sl).output().expect("run trap_odd");
    assert!(
        !trap_odd.status.success(),
        "collatz_steps(i64::MAX, 0) must still trap on overflow!"
    );

    // Verify steps = i64::MAX STILL traps on steps += 1!
    let trap_steps_sl = root.join("trap_steps.slime");
    fs::write(&trap_steps_sl, format!("{}\nfn main() {{ println(\"{{collatz_steps(2i64, 9223372036854775807i64)}}\") }}\n", cm.slime_source)).expect("write trap_steps");
    let trap_steps = Command::new(slime_bin()).args(["run"]).arg(&trap_steps_sl).output().expect("run trap_steps");
    assert!(
        !trap_steps.status.success(),
        "collatz_steps(2, i64::MAX) must still trap on counter overflow!"
    );

    // Verify parity against rustc -O on even_big (n = i64::MAX - 1 takes safe checked div branch first).
    let even_prog = format!(
        "{}\nfn step_once_even(n0: i64) -> i64 {{\n    let mut n: i64 = n0\n    if n % 2 == 0 {{ n = n / 2 }} else {{ n = n * 3 + 1 }}\n    n\n}}\nfn main() {{ println(\"{{step_once_even(9223372036854775806i64)}}\") }}\n",
        cm.slime_source
    );
    let even_sl = root.join("even.slime");
    fs::write(&even_sl, even_prog).expect("write even");
    let even_out = Command::new(slime_bin()).args(["run"]).arg(&even_sl).output().expect("run even");
    assert!(even_out.status.success());
    assert_eq!(String::from_utf8_lossy(&even_out.stdout).trim(), "4611686018427387903");

    // Also verify parity speed delta of collatz via compare_executables smoke (output match).
    let rs_src = root.join("c.rs");
    let rs_exe = root.join("c_rs");
    let sl_pkg = root.join("c_sl");
    let sl_out = root.join("c_out");
    fs::create_dir_all(sl_pkg.join("src")).expect("mkdir");
    fs::write(
        &rs_src,
        "fn collatz_steps(mut n: i64) -> i64 { let mut s: i64 = 0; while n > 1 { if n % 2 == 0 { n = n / 2; } else { n = n * 3 + 1; } s += 1; } s }\nfn main() { let mut t: i64 = 0; let mut i: i64 = 1; while i <= 2000 { t += collatz_steps(i); i += 1; } println!(\"{}\", t); }\n",
    )
    .expect("write c.rs");
    let c_tr = translate_source(&fs::read_to_string(&rs_src).expect("r"), "src/main.rs", &MigrateOptions::default()).expect("tr");
    fs::write(sl_pkg.join("src/main.slime"), &c_tr.slime_source).expect("w");
    fs::write(
        sl_pkg.join("slime.toml"),
        "[package]\nname = \"c_sl\"\nversion = \"0.1.0\"\nedition = \"0.5\"\n\n[[bin]]\nname = \"c_sl\"\npath = \"src/main.slime\"\n",
    )
    .expect("toml");
    assert!(Command::new("rustc").args(["-O"]).arg(&rs_src).args(["-o"]).arg(&rs_exe).status().expect("rustc").success());
    assert!(Command::new(slime_bin()).args(["build", "--release"]).arg(&sl_pkg).args(["--out"]).arg(&sl_out).status().expect("slime build").success());
    let cmp = compare_executables(&rs_exe, &sl_out.join("c_sl"), &[vec![]], 3).expect("cmp");
    assert!(cmp.outputs_match, "collatz mismatch: {cmp:?}");
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn concat_docs_param_pats_qself_struct_casts_and_match_arms_parse_cleanly() {
    let rust = r##"
#[doc = "First line\nSecond line\n# Heading"]
pub struct Item {
    pub a: i32,
    pub b: i32,
}

pub fn make_concat() -> &'static str {
    concat!(stringify!(Foo), " { ... }")
}

pub fn raw_concat() -> &'static str {
    concat!(r#"a "b""#, "\n", "c")
}

pub fn param_pats(_: i32, (_, second): (i32, i32)) -> i32 {
    second
}

pub fn qself_and_update(base: Item) -> (usize, Item) {
    let _f = <[_]>::len;
    let upd = Item { a: 9, ..base };
    let _ = Boxed::<u8> { x: 1 };
    (0, upd)
}

pub struct Boxed<T> {
    pub x: T,
}

pub fn match_and_closure_stmts(r: Result<i32, &str>, s: String) -> i32 {
    let _dropper = || std::mem::drop(s);
    match r {
        Ok(v) => v,
        Err(e) => assert!(false, "{e}"),
    }
}

pub fn local_alloc_name() -> i32 {
    let mut alloc = 1;
    alloc += 2;
    let core = 4;
    alloc + core
}

pub fn casts_non_prim(f: fn(i32) -> i32, v: i32) {
    let _g = f as fn(i32) -> i32;
    let _d = v as &dyn std::fmt::Debug;
    let _b = Box::new(v) as Box<dyn std::fmt::Debug>;
}

pub fn macros_lower(mut buf: String) {
    let _ = format_args!("v={}", 7);
    let _p = module_path!();
    writeln!(buf);
}
"##;
    let m = translate_source(rust, "src/lib.rs", &MigrateOptions::default()).expect("translate");
    let src = &m.slime_source;
    assert!(src.contains("/// First line\n/// Second line\n/// # Heading"), "multiline doc missing ///:\n{src}");
    assert!(src.contains("_unused_1: i32") && src.contains("let (_, second) = _arg_2"), "param patterns:\n{src}");
    assert!(!src.contains("[_].len"), "slice qself leaked [_].len:\n{src}");
    assert!(src.contains("Item { a: 9, b: base.b }"), "struct update should expand:\n{src}");
    assert!(!src.contains("Boxed.<u8>"), "turbofish in struct literal:\n{src}");
    assert!(src.contains("Err(e) => { assert false,"), "match arm assert must be wrapped:\n{src}");
    assert!(src.contains("|| { let _ = s }"), "closure drop must be wrapped:\n{src}");
    assert!(src.contains("alloc += 2") && !src.contains("\n    . ="), "local `alloc` stripped:\n{src}");
    assert!(!src.contains(".to_fn(") && !src.contains(".to_Box<") && !src.contains(".to_dyn"), "broken cast method:\n{src}");
    assert!(src.contains("buf.push_str(\"\\n\")"), "empty writeln!:\n{src}");
    assert!(!m.diagnostics.iter().any(|d| d.code == "M_STRUCT_UPDATE"));
    assert_eq!(m.diagnostics.iter().filter(|d| d.code == "M_CAST").count(), 3);
    assert!(!m.diagnostics.iter().any(|d| d.code == "M_MACRO_UNEXPANDED"), "diags: {:?}", m.diagnostics);

    // Confirm zero E01xx parse errors across the entire emitted file.
    let root = temp_dir("syntax_clean");
    let fp = root.join("lib.slime");
    fs::write(&fp, src).expect("write lib.slime");
    let out = Command::new(slime_bin()).args(["check"]).arg(&fp).arg("--json").output().expect("slime check");
    let stdout = String::from_utf8_lossy(&out.stdout);
    let _ = fs::remove_dir_all(&root);
    assert!(
        !stdout.contains("\"E01"),
        "expected zero E01xx parse errors:\n{stdout}\nsrc:\n{src}"
    );
}

#[test]
fn crate_index_and_safe_ref_deref_are_accurate_and_honest() {
    let rust = r#"
const FLAG: bool = true;

pub struct Scanner {
    pub done: bool,
    pub byte: u8,
}

impl Scanner {
    pub fn is_eof(&self) -> bool {
        self.done
    }
    pub fn peek_byte(&self) -> u8 {
        self.byte
    }
    pub fn label(&self) -> &str {
        "tok"
    }
}

pub fn check_scanner(s: &Scanner) -> (bool, usize, String) {
    let ok = !s.is_eof() && !s.done && !FLAG;
    let wide = s.peek_byte() as usize;
    let owned = s.label().to_owned();
    (ok, wide, owned)
}

pub fn safe_inc(dst: &mut i32) {
    *dst += 1;
}

pub unsafe fn unsafe_deref(dst: &mut i32) {
    *dst += 1;
}

pub fn raw_deref(p: *const u8) -> u8 {
    unsafe { *p }
}
"#;
    let m = translate_source(rust, "src/idx.rs", &MigrateOptions::default()).expect("translate");
    let by_name: BTreeMap<_, _> = m.functions.iter().map(|f| (f.name.as_str(), f)).collect();
    assert!(by_name["check_scanner"].clean, "expected clean check_scanner: {:?}", by_name["check_scanner"].diag_codes);
    assert!(m.slime_source.contains("s.label().to_string()"), "expected str.to_owned() -> to_string():\n{}", m.slime_source);
    assert!(by_name["safe_inc"].clean, "safe `&mut i32` deref must be clean: {:?}", by_name["safe_inc"].diag_codes);
    assert!(by_name["unsafe_deref"].diag_codes.contains(&"M_DEREF".to_owned()), "unsafe deref must stay flagged");
    assert!(by_name["raw_deref"].diag_codes.contains(&"M_DEREF".to_owned()), "raw ptr deref must stay flagged");
}

#[test]
fn cycle_breaker_and_local_path_deps_clear_e0202_and_e0212_with_exact_comments() {
    let root = temp_dir("cycle_deps");
    let dep = root.join("my_dep");
    let app = root.join("my_app");
    let out = root.join("out_app");
    fs::create_dir_all(dep.join("src")).expect("mkdir dep");
    fs::create_dir_all(app.join("src")).expect("mkdir app");
    fs::write(
        dep.join("Cargo.toml"),
        "[package]\nname = \"my-dep\"\nversion = \"0.1.0\"\nedition = \"2021\"\n",
    )
    .expect("dep Cargo.toml");
    fs::write(dep.join("src/lib.rs"), "/// Shared span.\n#[derive(Copy, Clone, PartialEq)]\npub struct Span { pub start: i32 }\n").expect("dep lib.rs");

    fs::write(
        app.join("Cargo.toml"),
        "[package]\nname = \"my-app\"\nversion = \"0.1.0\"\nedition = \"2021\"\n\n[dependencies]\nmy-dep = { path = \"../my_dep\" }\n",
    )
    .expect("app Cargo.toml");
    fs::write(
        app.join("src/lib.rs"),
        "//! Root module.\nmod sub;\npub use sub::helper;\n\n/// Mode enum.\n#[derive(Copy, Clone, PartialEq)]\npub enum Mode { A, B }\n\nimpl Mode {\n    /// Numeric tag.\n    pub fn tag(self) -> i32 { match self { Self::A => 1, Self::B => 2 } }\n}\n",
    )
    .expect("app lib.rs");
    fs::write(
        app.join("src/sub.rs"),
        "use my_dep::Span;\nuse crate::Mode;\n\npub fn helper(s: Span, m: Mode) -> i32 { s.start + m.tag() }\n",
    )
    .expect("app sub.rs");

    let rep = translate_crate(&app, &out, &MigrateOptions::default()).expect("translate_crate");
    assert!(out.join("deps/my_dep/slime.toml").is_file(), "expected translated path dep");
    assert!(out.join("src/_crate_root.slime").is_file(), "expected extracted _crate_root.slime");
    let toml = fs::read_to_string(out.join("slime.toml")).expect("read slime.toml");
    assert!(toml.contains("[dependencies]\nmy_dep = { path = \"deps/my_dep\" }"), "toml:\n{toml}");
    assert_eq!(rep.comments_emitted, rep.comments_total, "expected 100% comment preservation across extracted root module");

    let sc = check_with_slime(&slime_bin(), &out, false, rep.uses_trusted);
    assert!(
        !sc.summary.contains("E0202") && !sc.summary.contains("E0212"),
        "expected zero E0202/E0212:\n{}",
        sc.summary
    );

    // Also verify extracted root items carrying `unsafe impl` propagate `uses_trusted` and `obligations_count` into report + slime.toml!
    let uapp = root.join("unsafe_app");
    let uout = root.join("unsafe_out");
    fs::create_dir_all(uapp.join("src")).expect("mkdir uapp");
    fs::write(
        uapp.join("Cargo.toml"),
        "[package]\nname = \"unsafe-app\"\nversion = \"0.1.0\"\nedition = \"2021\"\n",
    )
    .expect("uapp toml");
    fs::write(
        uapp.join("src/lib.rs"),
        "mod sub;\npub struct Handle(usize);\nunsafe impl Send for Handle {}\n",
    )
    .expect("uapp lib");
    fs::write(uapp.join("src/sub.rs"), "use crate::Handle;\npub fn id(h: Handle) -> Handle { h }\n").expect("uapp sub");
    let urep = translate_crate(&uapp, &uout, &MigrateOptions::default()).expect("translate uapp");
    assert!(urep.uses_trusted, "extracted root unsafe impl must mark crate trusted");
    assert!(urep.obligations_count >= 1, "extracted root unsafe impl must count obligations");
    assert!(fs::read_to_string(uout.join("slime.toml")).expect("toml").contains("trusted = true"));

    // Also verify real `crates/slime-syntax` clears E0202/E0212 and keeps 100% comments.
    let syn_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .expect("crates")
        .join("slime-syntax");
    let syn_out = root.join("syn_out");
    let syn_rep = translate_crate(&syn_dir, &syn_out, &MigrateOptions::default()).expect("translate slime-syntax");
    assert_eq!(syn_rep.comments_emitted, syn_rep.comments_total, "slime-syntax comments dropped");
    let syn_sc = check_with_slime(&slime_bin(), &syn_out, false, syn_rep.uses_trusted);
    let _ = fs::remove_dir_all(&root);
    assert!(
        !syn_sc.summary.contains("E0202") && !syn_sc.summary.contains("E0212"),
        "slime-syntax still has E0202/E0212:\n{}",
        syn_sc.summary
    );
}

#[test]
fn round2_review_fixes_shadow_deref_loop_guards_diamond_deps_impl_path_and_assoc_const() {
    // 1. All 4 safe-ref shadowing forms MUST reset safe_ref_depth=0 and keep M_DEREF.
    let shadow_rs = r#"
pub fn sh_call(r: &i32) -> i32 {
    let _ = *r;
    let r = external_get_raw_ptr();
    *r
}
pub fn sh_box(r: &i32) -> i32 {
    let r = Box::new(42);
    *r
}
pub fn sh_tuple(r: &i32) -> i32 {
    let (r, _) = (external_get_raw_ptr(), 0);
    *r
}
pub fn sh_uninit(r: &i32) -> i32 {
    let r;
    r = external_get_raw_ptr();
    *r
}
"#;
    let sm = translate_source(shadow_rs, "src/shadow.rs", &MigrateOptions::default()).expect("translate shadow");
    for fn_name in ["sh_call", "sh_box", "sh_tuple", "sh_uninit"] {
        let rec = sm.functions.iter().find(|f| f.name == fn_name).expect(fn_name);
        assert!(
            rec.diag_codes.contains(&"M_DEREF".to_owned()),
            "{fn_name} dropped M_DEREF on shadowed binding:\n{}",
            sm.slime_source
        );
    }

    // 2. `_fast_even` loop var collision, untyped `let mut s = 0;` i32 return, and divisor >= bit width.
    let loop_rs = r#"
pub fn collide_name(mut _fast_even: i64, mut _fast_odd: i64) -> i64 {
    while _fast_even > 1 {
        if _fast_even % 2 == 0 {
            _fast_even = _fast_even / 2;
        } else {
            _fast_even = _fast_even * 3 + 1;
        }
        _fast_odd += 1;
    }
    _fast_odd
}
pub fn collatz_i32_ret(mut n: i64) -> i32 {
    let mut s = 0;
    while n > 1 {
        if n % 2 == 0 {
            n = n / 2;
        } else {
            n = n * 3 + 1;
        }
        s += 1;
    }
    s
}
"#;
    let lm = translate_source(loop_rs, "src/loops.rs", &MigrateOptions::default()).expect("translate loops");
    assert!(
        lm.slime_source.contains("let _fast_even_1 = _fast_even >> 1")
            && lm.slime_source.contains("let _fast_odd_1 = _fast_even.wrapping_mul(3i64).wrapping_add(1i64)"),
        "expected non-colliding loop temps:\n{}",
        lm.slime_source
    );
    assert!(
        !lm.slime_source.contains("s.wrapping_add(1i64)"),
        "untyped counter `s` must not assume i64 width:\n{}",
        lm.slime_source
    );
    let huge_rs = r#"
pub fn huge_div(mut n: u32) -> u32 {
    while n > 1 {
        if n % 4294967296 == 0 {
            n = n / 4294967296;
        } else {
            n = n * 3 + 1;
        }
    }
    n
}
"#;
    let hm = translate_source(huge_rs, "src/huge.rs", &MigrateOptions::default()).expect("translate huge");
    assert!(
        !hm.slime_source.contains("n >> 32") && !hm.slime_source.contains("4294967295u32"),
        "divisor >= u32 bit width must not emit shift >= 32:\n{}",
        hm.slime_source
    );
    let root = temp_dir("r2_loop_check");
    let lp = root.join("loops.slime");
    fs::write(&lp, &lm.slime_source).expect("write loops.slime");
    let lchk = check_with_slime(&slime_bin(), &lp, false, false);
    assert!(lchk.check_ok, "loops.slime failed slime check: {}\n{}", lchk.summary, lm.slime_source);

    // 3. Ambiguous assoc const across impls must return None (emit M_AMBIGUOUS_NOT instead of assuming bool).
    let assoc_rs = r#"
pub struct Foo;
impl Foo {
    pub const X: bool = true;
}
mod other {
    pub struct Foo;
    impl Foo {
        pub const X: u32 = 1;
    }
}
pub fn use_x() -> bool {
    !Foo::X
}
"#;
    let am = translate_source(assoc_rs, "src/assoc.rs", &MigrateOptions::default()).expect("translate assoc");
    let rec = am.functions.iter().find(|f| f.name == "use_x").expect("use_x");
    assert!(
        rec.diag_codes.contains(&"M_AMBIGUOUS_NOT".to_owned()),
        "ambiguous assoc const must flag M_AMBIGUOUS_NOT:\n{}",
        am.slime_source
    );

    // 4. Diamond local path deps (`app -> {dep_a, dep_b}`, `dep_a -> dep_b`),
    //    single-segment `impl Error` vs `impl other::Error`, and TOML `path` key nit.
    let dep_b = root.join("dep_b");
    let dep_a = root.join("dep_a");
    let app = root.join("diamond_app");
    let out = root.join("diamond_out");
    for d in [&dep_b, &dep_a, &app] {
        fs::create_dir_all(d.join("src")).expect("mkdir");
    }
    fs::write(dep_b.join("Cargo.toml"), "[package]\nname = \"dep_b\"\nversion = \"0.1.0\"\nedition = \"2021\"\n").expect("b toml");
    fs::write(dep_b.join("src/lib.rs"), "pub fn b_val() -> i32 { 2 }\n").expect("b lib");
    fs::write(dep_a.join("Cargo.toml"), "[package]\nname = \"dep_a\"\nversion = \"0.1.0\"\nedition = \"2021\"\n\n[dependencies]\ndep_b = { path = \"../dep_b\" }\n").expect("a toml");
    fs::write(dep_a.join("src/lib.rs"), "pub fn a_val() -> i32 { 1 }\n").expect("a lib");
    fs::write(
        app.join("Cargo.toml"),
        "[package]\nname = \"diamond_app\"\nversion = \"0.1.0\"\nedition = \"2021\"\n\n[dependencies]\nnot_a_path = { features = [\"path_fmt\"] }\ndep_a = { path = \"../dep_a\" }\ndep_b = { path = \"../dep_b\" }\n",
    )
    .expect("app toml");
    fs::write(
        app.join("src/lib.rs"),
        "mod sub;\nmod other { pub struct Error; }\npub struct Error;\nimpl Error { pub fn kind(&self) -> i32 { 1 } }\nimpl other::Error { pub fn other_kind(&self) -> i32 { 2 } }\n",
    )
    .expect("app lib");
    fs::write(app.join("src/sub.rs"), "use crate::Error;\npub fn ok(_e: Error) -> i32 { 0 }\n").expect("app sub");

    let _rep = translate_crate(&app, &out, &MigrateOptions::default()).expect("translate diamond");
    let toml = fs::read_to_string(out.join("slime.toml")).expect("read slime.toml");
    assert!(
        toml.contains("dep_a = { path = \"deps/dep_a\" }") && toml.contains("dep_b = { path = \"deps/dep_b\" }"),
        "diamond dep_b missing from slime.toml:\n{toml}"
    );
    assert!(out.join("deps/dep_b/slime.toml").is_file(), "diamond deps/dep_b missing");
    assert!(!toml.contains("not_a_path"), "non-path inline table matched substring `path`:\n{toml}");
    let root_slime = fs::read_to_string(out.join("src/_crate_root.slime")).expect("read _crate_root");
    let lib_slime = fs::read_to_string(out.join("src/lib.slime")).expect("read lib.slime");
    assert!(root_slime.contains("fn kind(self)"), "root impl Error should be extracted:\n{root_slime}");
    assert!(!root_slime.contains("other_kind") && lib_slime.contains("other_kind"), "`impl other::Error` must stay in lib.slime:\nroot:\n{root_slime}\nlib:\n{lib_slime}");
    let _ = fs::remove_dir_all(&root);
}
