//! Regression suite for Z01 closure Wave 2 (`v0.1.0/opt-z01-closure2`).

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
        "slime_z01_c2_{label}_{}_{nanos}",
        std::process::id()
    ));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).expect("mkdir");
    dir
}

#[test]
fn wave2_module_reexport_shims_and_slime_syntax_90pct() {
    let root = temp_dir("mod_reexport");
    let syn_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .expect("crates")
        .join("slime-syntax");
    let out = root.join("syn_out");
    let rep = translate_crate(&syn_dir, &out, &MigrateOptions::default()).expect("translate slime-syntax");
    assert_eq!(rep.parse_errors, 0);
    assert_eq!(rep.comments_emitted, rep.comments_total, "must preserve 100% of comments");
    assert!(
        rep.clean_prod_pct() >= 90.0,
        "expected slime-syntax >= 90% honest M-clean, got {:.2}% ({}/{})",
        rep.clean_prod_pct(),
        rep.prod_fns_clean,
        rep.prod_fns_total
    );
    let lib_sl = fs::read_to_string(out.join("src/lib.slime")).expect("lib.slime");
    for m in ["cleanup", "contracts", "lanes"] {
        assert!(
            lib_sl.contains(&format!("pub mod {m} {{\n    pub use crate.forms.{m}.*\n}}")),
            "missing forwarding module shim for `{m}`:\n{lib_sl}"
        );
    }
    let sc = check_with_slime(&slime_bin(), &out, false, rep.uses_trusted);
    assert!(
        !sc.summary.contains("E0202")
            && !sc.summary.contains("E0203")
            && !sc.summary.contains("E0212")
            && !sc.summary.contains("E0101"),
        "unexpected resolve/parse error in slime-syntax:\n{}",
        sc.summary
    );
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn wave2_shared_diamond_deps_and_cycle_breaks_for_fn_trait_mod_and_self() {
    let root = temp_dir("diamond_cycles");
    let app = root.join("app");
    let a = root.join("dep_a");
    let b = root.join("dep_b");
    let out = root.join("out");
    fs::create_dir_all(app.join("src")).expect("mkdir");
    fs::create_dir_all(a.join("src")).expect("mkdir");
    fs::create_dir_all(b.join("src")).expect("mkdir");

    fs::write(b.join("Cargo.toml"), "[package]\nname = \"dep-b\"\nversion = \"0.1.0\"\n").expect("w");
    fs::write(b.join("src/lib.rs"), "pub fn base() -> i32 { 7 }\n").expect("w");
    fs::write(
        a.join("Cargo.toml"),
        "[package]\nname = \"dep-a\"\nversion = \"0.1.0\"\n\n[dependencies]\ndep-b = { path = \"../dep_b\" }\n",
    ).expect("w");
    fs::write(a.join("src/lib.rs"), "pub fn mid() -> i32 { dep_b::base() + 1 }\n").expect("w");
    fs::write(
        app.join("Cargo.toml"),
        "[package]\nname = \"app\"\nversion = \"0.1.0\"\n\n[dependencies]\ndep-a = { path = \"../dep_a\" }\ndep-b = { path = \"../dep_b\" }\n",
    ).expect("w");
    fs::write(
        app.join("src/lib.rs"),
        "const _: i32 = 0;\nuse crate::sub as s;\nmod sub;\npub mod flags { pub const ON: i32 = 1; }\npub fn root_helper(x: i32) -> i32 { x + 2 }\npub fn run() -> i32 { dep_a::mid() + dep_b::base() + sub::val() + s::val() }\n",
    ).expect("w");
    fs::write(
        app.join("src/sub.rs"),
        "use crate::flags;\nuse crate::root_helper;\npub fn val() -> i32 { root_helper(flags::ON) }\n",
    ).expect("w");

    let rep = translate_crate(&app, &out, &MigrateOptions::default()).expect("translate");
    assert!(!out.join("deps/dep_a/deps").exists(), "diamond dep must not be duplicated under deps/dep_a/deps");
    let a_toml = fs::read_to_string(out.join("deps/dep_a/slime.toml")).expect("a toml");
    assert!(a_toml.contains("dep_b = { path = \"../dep_b\" }"), "expected sibling dep path:\n{a_toml}");
    let app_lib = fs::read_to_string(out.join("src/lib.slime")).expect("app lib");
    assert!(!app_lib.contains("use crate.sub as s"), "root self-import must rewrite to shim module:\n{app_lib}");
    assert!(app_lib.contains("mod s {\n    pub use crate.sub.*\n}"), "expected forwarding shim for `s`:\n{app_lib}");
    assert!(!app_lib.contains("pub use _crate_root.{_"), "anonymous `const _` must not be re-exported:\n{app_lib}");
    assert!(out.join("src/_crate_root.slime").is_file(), "expected extracted _crate_root.slime");
    let sc = check_with_slime(&slime_bin(), &out, false, rep.uses_trusted);
    assert!(sc.check_ok, "expected whole-package slime check PASS:\n{}", sc.summary);
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn wave2_syntax_lowering_parses_cleanly_and_let_chain_executes_identically() {
    let rust = r#"
use std::{slice, io::{self, Result as IoRes}};

pub struct WhereTuple<R>(R) where R: Clone;

pub fn take_send_sync(_: impl Send + Sync) {}

pub fn tuple_rest(xs: (i32, i32)) -> i32 {
    let (a, ..) = xs;
    a
}

pub fn pat_macro(name: &str) -> i32 {
    match name {
        stringify!(Escape) => 1,
        _ => 0,
    }
}

pub fn contextual_tasks(tasks: &[i32]) -> i32 {
    let mut sum = 0;
    for t in tasks.iter() {
        sum += *t;
    }
    sum
}

pub struct Holder {
    pub tasks: Vec<i32>,
}

pub fn contextual_field_tasks(h: &Holder) -> i32 {
    let mut sum = 0;
    for t in h.tasks {
        sum += t;
    }
    sum
}

pub fn range_if_and_discard(flag: bool) -> i32 {
    let mut acc = 0;
    for i in 0..if flag { 4 } else { 2 } {
        acc += i;
    }
    _ = flag;
    acc
}

pub fn fmt_multiline_json(human: &str) -> String {
    format!("{{\"ok\":false,\"human\":{}}}", {
        let mut s = String::new();
        s.push_str(human);
        s
    })
}

pub fn fmt_concat_args(abs_re: f64, prec: usize) -> String {
    format!(concat!("{:.1$", "", "}"), abs_re, prec)
}

pub fn bad_cast_and_array_qself(x: u8) {
    let _ = x as [u8];
}

pub fn array_qself_ret(v: <[u8; 4] as core::iter::IntoIterator>::Item) -> u8 {
    v
}

pub fn nested_turbofish() -> Vec<Vec<u8>> {
    Vec::<Vec<u8>>::new()
}

pub fn block_method_chain() -> i32 {
    match Some(3i32) {
        Some(v) => { v + 1 }.max(2),
        None => 0,
    }
}

pub fn let_chain_exec(a: bool, opt: Option<i32>, b: bool) -> i32 {
    let mut out = 0;
    if a && let Some(v) = opt && b {
        out = v + 10;
    } else if a {
        out = 5;
    } else {
        out = 1;
    }
    out
}

pub fn raw_addr_flagged() {
    let mut v = 1i32;
    let _p = &raw mut v;
}

pub fn line_leading_neg(n: i32, x: i32) -> i32 {
    assert!(n > 0);
    -(x + 1)
}

pub fn infer_and_tuple_qself() {
    let _a: i32 = <_>::default();
    let _b = <(u8, Vec<u8>)>::size_hint(0);
}

pub struct DummyArrErr;
pub trait ArrTrait {
    type Error;
    fn make() -> Result<Self, Self::Error> where Self: Sized;
}
impl ArrTrait for [u8; 4] {
    type Error = DummyArrErr;
    fn make() -> Result<Self, Self::Error> { Err(DummyArrErr) }
}
"#;
    let m = translate_source(rust, "src/wave2.rs", &MigrateOptions::default()).expect("translate");
    assert!(!m.slime_source.contains("use std.{slice}"), "std group import leaked:\n{}", m.slime_source);
    assert!(m.slime_source.contains("struct WhereTuple<R> where R: Clone(R)"), "tuple struct where placement:\n{}", m.slime_source);
    assert!(m.slime_source.contains("fn take_send_sync(take _unused_1: ())"), "empty impl Send+Sync type:\n{}", m.slime_source);
    assert!(!m.slime_source.contains("stringify") && m.slime_source.contains("\"Escape\" => 1"), "Pat::Macro stringify:\n{}", m.slime_source);
    assert!(m.slime_source.contains("for t in (tasks)"), "contextual tasks parens:\n{}", m.slime_source);
    assert!(m.slime_source.contains("for t in (h.tasks)"), "contextual field .tasks parens:\n{}", m.slime_source);
    assert!(m.slime_source.contains("0..(if flag"), "range bound if parens:\n{}", m.slime_source);
    assert!(m.slime_source.contains("let _ = flag"), "`_ = flag` lowering:\n{}", m.slime_source);
    assert!(m.slime_source.contains("/* as [u8] */"), "`as [_]` must not emit `.to_[u8]()`:\n{}", m.slime_source);
    assert!(!m.slime_source.contains("concat !"), "format concat! must evaluate:\n{}", m.slime_source);
    assert!(m.slime_source.contains("Vec.Item"), "array qself must normalize:\n{}", m.slime_source);
    assert!(m.slime_source.contains("(-(x + 1))"), "line-leading neg must be parenthesized:\n{}", m.slime_source);
    assert!(m.slime_source.contains("Self.default()") && !m.slime_source.contains("_.default()"), "infer qself must not emit `_.default()`:\n{}", m.slime_source);
    assert!(m.slime_source.contains("(u8, Vec<u8>).size_hint"), "tuple qself must preserve balanced generics:\n{}", m.slime_source);
    assert!(m.slime_source.contains("Result<[u8; 4], Vec.Error>") && !m.slime_source.contains("[u8; 4].Error"), "array Self::Error must normalize:\n{}", m.slime_source);
    assert!(m.slime_source.contains("<Vec<u8> >") || m.slime_source.contains(".<Vec<u8> >"), "nested generic `> >` spacing:\n{}", m.slime_source);
    assert!(m.uses_trusted && m.diagnostics.iter().any(|d| d.code == "M_RAW_PTR"), "`&raw mut` must flag M_RAW_PTR & set trusted");
    assert!(m.diagnostics.iter().any(|d| d.code == "M_UNSUPPORTED_PAT"), "tuple rest `..` must stay flagged honestly");
    assert!(m.diagnostics.iter().any(|d| d.code == "M_CAST"), "`as [u8]` must stay flagged honestly");

    // Live-execute the self-contained runnable subset via `slime run`.
    let root = temp_dir("let_chain");
    let runnable_rs = r#"
pub fn pat_macro(name: &str) -> i32 {
    match name {
        stringify!(Escape) => 1,
        _ => 0,
    }
}
pub fn range_if_and_discard(flag: bool) -> i32 {
    let mut acc = 0;
    for i in 0..if flag { 4 } else { 2 } {
        acc += i;
    }
    _ = flag;
    acc
}
pub fn block_method_chain() -> i32 {
    match Some(3i32) {
        Some(v) => { v + 1 }.max(2),
        None => 0,
    }
}
pub fn let_chain_exec(a: bool, opt: Option<i32>, b: bool) -> i32 {
    let mut out = 0;
    if a && let Some(v) = opt && b {
        out = v + 10;
    } else if a {
        out = 5;
    } else {
        out = 1;
    }
    out
}
"#;
    let rm = translate_source(runnable_rs, "src/run.rs", &MigrateOptions::default()).expect("tr");
    let fp = root.join("run.slime");
    fs::write(
        &fp,
        format!(
            "{}\nfn main() {{\n    println(\"{{let_chain_exec(true, Some(7i32), true)}}\")\n    println(\"{{let_chain_exec(true, Some(7i32), false)}}\")\n    println(\"{{let_chain_exec(true, None, true)}}\")\n    println(\"{{let_chain_exec(false, Some(7i32), true)}}\")\n    println(\"{{range_if_and_discard(true)}}\")\n    println(\"{{range_if_and_discard(false)}}\")\n    println(\"{{pat_macro(\"Escape\")}}\")\n    println(\"{{block_method_chain()}}\")\n}}\n",
            rm.slime_source
        ),
    ).expect("write");
    let out = Command::new(slime_bin()).args(["run"]).arg(&fp).output().expect("slime run");
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(
        out.status.success() && stdout.lines().collect::<Vec<_>>() == vec!["17", "5", "5", "1", "6", "1", "1", "4"],
        "unexpected live output:\nstatus={}\nstdout={stdout}\nstderr={}\nsrc:\n{}",
        out.status,
        String::from_utf8_lossy(&out.stderr),
        rm.slime_source
    );

    let _ = fs::remove_dir_all(&root);
}

#[test]
fn wave2_honest_deref_cast_to_owned_and_fmt_bounds() {
    let rust = r#"
pub fn safe_alias_ok(x: i32) -> i32 {
    let r = &x;
    let s = r;
    *s
}

pub fn mut_ref_alias_flagged(x: i32, raw: *const i32) -> i32 {
    let mut r = &x;
    r = raw;
    *r
}

pub fn ref_to_raw_match_flagged(p: *const i32) -> i32 {
    match &p {
        x => *x,
    }
}

pub fn unknown_iter_flagged(obj: MyIter) -> i32 {
    let mut s = 0;
    for x in obj.iter() {
        s += *x;
    }
    s
}

pub fn lossless_casts_ok(b: u8, c: char) -> (char, u32, usize) {
    (b as char, c as u32, 42 as usize)
}

pub fn lossy_casts_flagged(x: i64, f: f64) -> (u8, i32, u32, u32, i32) {
    (256 as u8, 300_u32 as u8 as i32, (-1i32) as u32, x as u32, f as i32)
}

pub fn str_to_owned_ok(s: &str, opt: Option<&str>, a: usize, b: usize) -> (String, String, String) {
    let x = s.get(a..b).unwrap_or("").to_owned();
    let y = s[a..b].to_owned();
    let z = opt.unwrap_or("fallback").to_owned();
    (x, y, z)
}

pub fn try_str_to_owned_ok(s: &str) -> Option<String> {
    let p = s.strip_prefix("x")?;
    Some(p.to_owned())
}

pub fn byte_to_owned_flagged(b: &[u8]) -> Vec<u8> {
    b.to_owned()
}

pub fn invalid_slime_fmt_specs_flagged(v: i32, f: f64) -> String {
    format!("{:0} {:<08} {:.13}", v, v, f)
}
"#;
    let m = translate_source(rust, "src/honesty.rs", &MigrateOptions::default()).expect("translate");
    let by_name: BTreeMap<_, _> = m.functions.iter().map(|f| (f.name.as_str(), f)).collect();
    assert!(by_name["safe_alias_ok"].clean, "immutable &x alias should be clean: {:?}", by_name["safe_alias_ok"]);
    assert!(by_name["mut_ref_alias_flagged"].diag_codes.contains(&"M_DEREF".to_owned()));
    assert!(by_name["ref_to_raw_match_flagged"].diag_codes.contains(&"M_DEREF".to_owned()));
    assert!(by_name["unknown_iter_flagged"].diag_codes.contains(&"M_DEREF".to_owned()));
    assert!(by_name["lossless_casts_ok"].clean, "lossless u8->char/char->u32/42->usize should be clean: {:?}", by_name["lossless_casts_ok"]);
    assert!(by_name["lossy_casts_flagged"].diag_codes.contains(&"M_LOSSY_CAST".to_owned()));
    assert!(by_name["str_to_owned_ok"].clean, "str range/unwrap_or to_owned should be clean: {:?}", by_name["str_to_owned_ok"]);
    assert!(by_name["try_str_to_owned_ok"].clean, "strip_prefix? to_owned should be clean: {:?}", by_name["try_str_to_owned_ok"]);
    assert!(by_name["byte_to_owned_flagged"].diag_codes.contains(&"M_TO_OWNED".to_owned()));
    assert!(by_name["invalid_slime_fmt_specs_flagged"].diag_codes.contains(&"M_FORMAT_SPEC".to_owned()));
}
