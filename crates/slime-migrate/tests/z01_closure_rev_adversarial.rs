//! Independent blind adversarial tests for Z01 closure PR #136 (`v0.1.0/opt-z01-closure`).

use slime_migrate::index::CrateIndex;
use slime_migrate::verify::check_with_slime;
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
        "slime_z01_crev_{label}_{}_{nanos}",
        std::process::id()
    ));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).expect("mkdir");
    dir
}

fn run_slime_snippet(root: &Path, name: &str, code: &str) -> std::process::Output {
    let fp = root.join(format!("{name}.slime"));
    fs::write(&fp, code).expect("write snippet");
    Command::new(slime_bin())
        .args(["run"])
        .arg(&fp)
        .output()
        .expect("run slime snippet")
}

#[test]
fn adv_m_deref_shadowed_by_untyped_or_pattern_let_must_stay_flagged() {
    let cases = [
        (
            "ext_fn_shadow",
            r#"
pub fn ext_fn_shadow(r: &i32) -> i32 {
    let r = external_get_raw_ptr();
    *r
}
"#,
        ),
        (
            "box_shadow",
            r#"
pub fn box_shadow(r: &i32) -> i32 {
    let r = Box::new(42);
    *r
}
"#,
        ),
        (
            "tuple_pat_shadow",
            r#"
pub fn tuple_pat_shadow(r: &i32) -> i32 {
    let (r, _) = (external_get_raw_ptr(), 0);
    *r
}
"#,
        ),
        (
            "uninit_shadow",
            r#"
pub fn uninit_shadow(r: &mut i32) -> i32 {
    let r;
    r = external_get_raw_ptr();
    *r
}
"#,
        ),
        (
            "safe_ref_to_box_double_deref",
            r#"
pub fn safe_ref_to_box_double_deref(r: &Box<i32>) -> i32 {
    **r
}
"#,
        ),
        (
            "ref_to_raw_outer_deref",
            r#"
pub fn ref_to_raw_outer_deref(r: &*const u8) -> u8 {
    let _p = *r;
    unsafe { **r }
}
"#,
        ),
        (
            "shadow_by_raw_ptr_param",
            r#"
pub fn shadow_by_raw_ptr_param(r: &i32, p: *const i32) -> i32 {
    let r = p;
    *r
}
"#,
        ),
    ];

    for (name, src) in cases {
        let m = translate_source(src, "src/lib.rs", &MigrateOptions::default()).expect("translate");
        assert!(
            m.diagnostics.iter().any(|d| d.code == "M_DEREF"),
            "case `{name}` dropped M_DEREF!\ndiags: {:?}\nsrc:\n{}",
            m.diagnostics,
            m.slime_source
        );
    }
}

#[test]
fn adv_guarded_while_var_named_fast_even_and_counter_width_mismatch() {
    let root = temp_dir("while_adv");

    // 1. User variable named `_fast_even` must preserve semantics.
    let fe_rs = r#"
fn steps(mut _fast_even: i64) -> i64 {
    let mut s: i64 = 0;
    while _fast_even > 1 {
        if _fast_even % 2 == 0 {
            _fast_even = _fast_even / 2;
        } else {
            _fast_even = _fast_even * 3 + 1;
        }
        s += 1;
    }
    s
}
"#;
    let fe_tr = translate_source(fe_rs, "src/fe.rs", &MigrateOptions::default()).expect("tr");
    let fe_out = run_slime_snippet(
        &root,
        "fe",
        &format!(
            "{}\nfn main() {{ println(\"{{steps(3i64)}}\") }}\n",
            fe_tr.slime_source
        ),
    );
    assert!(
        fe_out.status.success() && String::from_utf8_lossy(&fe_out.stdout).trim() == "7",
        "`_fast_even` collision broke Collatz(3) -> 7!\nstatus: {}\nstdout: {}\nstderr: {}\nsrc:\n{}",
        fe_out.status,
        String::from_utf8_lossy(&fe_out.stdout),
        String::from_utf8_lossy(&fe_out.stderr),
        fe_tr.slime_source
    );

    // 2. Counter `let mut s = 0;` inferred as `i32` from return type while `n: i64`.
    let cw_rs = r#"
fn collatz_i32_ret(mut n: i64) -> i32 {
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
    let cw_tr = translate_source(cw_rs, "src/cw.rs", &MigrateOptions::default()).expect("tr");
    let cw_out = run_slime_snippet(
        &root,
        "cw",
        &format!(
            "{}\nfn main() {{ println(\"{{collatz_i32_ret(27i64)}}\") }}\n",
            cw_tr.slime_source
        ),
    );
    assert!(
        cw_out.status.success() && String::from_utf8_lossy(&cw_out.stdout).trim() == "111",
        "counter width mismatch broke valid Rust `fn(i64) -> i32`!\nstatus: {}\nstdout: {}\nstderr: {}\nsrc:\n{}",
        cw_out.status,
        String::from_utf8_lossy(&cw_out.stdout),
        String::from_utf8_lossy(&cw_out.stderr),
        cw_tr.slime_source
    );

    // 3. Divisor exceeding bit width of u32 must not emit `>> 32` or overflowing mask.
    let div_rs = r#"
fn huge_div(mut n: u32) -> u32 {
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
    let div_tr = translate_source(div_rs, "src/div.rs", &MigrateOptions::default()).expect("tr");
    assert!(
        !div_tr.slime_source.contains(">> 32") && !div_tr.slime_source.contains("4294967295u32"),
        "divisor > u32::MAX emitted invalid shift/mask:\n{}",
        div_tr.slime_source
    );

    let _ = fs::remove_dir_all(&root);
}

#[test]
fn adv_guarded_while_exact_boundaries_all_widths() {
    let root = temp_dir("while_bounds");
    let src = r#"
fn collatz_i64(mut n: i64, mut s: i64) -> i64 {
    while n > 1 {
        if n % 2 == 0 { n = n / 2; } else { n = n * 3 + 1; }
        s += 1;
    }
    s
}
fn collatz_u64(mut n: u64, mut s: u64) -> u64 {
    while n > 1 {
        if n % 2 == 0 { n = n / 2; } else { n = n * 3 + 1; }
        s += 1;
    }
    s
}
fn collatz_i32(mut n: i32, mut s: i32) -> i32 {
    while n > 1 {
        if n % 2 == 0 { n = n / 2; } else { n = n * 3 + 1; }
        s += 1;
    }
    s
}
fn collatz_u32(mut n: u32, mut s: u32) -> u32 {
    while n > 1 {
        if n % 2 == 0 { n = n / 2; } else { n = n * 3 + 1; }
        s += 1;
    }
    s
}
"#;
    let tr = translate_source(src, "src/b.rs", &MigrateOptions::default()).expect("tr");

    // Non-trapping boundaries:
    let ok_cases = [
        ("i64_pow2", "collatz_i64(4611686018427387904i64, 0i64)", "62"),
        ("i64_ctr_exact_max", "collatz_i64(2i64, 9223372036854775806i64)", "9223372036854775807"),
        ("u64_ctr_exact_max", "collatz_u64(2u64, 18446744073709551614u64)", "18446744073709551615"),
        ("i32_ctr_exact_max", "collatz_i32(2i32, 2147483646i32)", "2147483647"),
        ("u32_ctr_exact_max", "collatz_u32(2u32, 4294967294u32)", "4294967295"),
        ("i64_n_le_1", "collatz_i64(1i64, 9223372036854775807i64)", "9223372036854775807"),
        ("i64_neg", "collatz_i64(-5i64, 12i64)", "12"),
    ];
    for (lbl, call, expected) in ok_cases {
        let out = run_slime_snippet(
            &root,
            lbl,
            &format!("{}\nfn main() {{ println(\"{{{call}}}\") }}\n", tr.slime_source),
        );
        assert!(
            out.status.success() && String::from_utf8_lossy(&out.stdout).trim() == expected,
            "ok case {lbl} failed: status={} stdout={} stderr={}\nsrc:\n{}",
            out.status,
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr),
            tr.slime_source
        );
    }

    // Must-trap boundaries:
    let trap_cases = [
        ("i64_safe_plus_1", "collatz_i64(3074457345618258603i64, 0i64)"),
        ("i64_even_then_odd_trap", "collatz_i64(9223372036854775806i64, 0i64)"),
        ("i64_ctr_second_step_trap", "collatz_i64(4i64, 9223372036854775806i64)"),
        ("u64_safe_plus_1", "collatz_u64(6148914691236517205u64, 0u64)"),
        ("u64_max", "collatz_u64(18446744073709551615u64, 0u64)"),
        ("i32_safe_plus_1", "collatz_i32(715827883i32, 0i32)"),
        ("i32_ctr_second_step_trap", "collatz_i32(4i32, 2147483646i32)"),
        ("u32_safe_plus_1", "collatz_u32(1431655765u32, 0u32)"),
        ("u32_max", "collatz_u32(4294967295u32, 0u32)"),
    ];
    for (lbl, call) in trap_cases {
        let out = run_slime_snippet(
            &root,
            lbl,
            &format!("{}\nfn main() {{ println(\"{{{call}}}\") }}\n", tr.slime_source),
        );
        assert!(
            !out.status.success(),
            "trap case {lbl} failed to trap! stdout={} stderr={}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
    }

    let _ = fs::remove_dir_all(&root);
}

#[test]
fn adv_diamond_path_dep_and_xpath_feature_and_cycle_comments() {
    let root = temp_dir("deps_and_cycle");

    // 1. Diamond dependency: app -> {a, b}, a -> b.
    let app = root.join("app");
    let dep_a = root.join("dep_a");
    let dep_b = root.join("dep_b");
    let out = root.join("app_out");
    fs::create_dir_all(app.join("src")).expect("mkdir");
    fs::create_dir_all(dep_a.join("src")).expect("mkdir");
    fs::create_dir_all(dep_b.join("src")).expect("mkdir");
    fs::write(dep_b.join("Cargo.toml"), "[package]\nname = \"dep-b\"\nversion = \"0.1.0\"\nedition = \"2021\"\n").expect("w");
    fs::write(dep_b.join("src/lib.rs"), "pub fn b_val() -> i32 { 2 }\n").expect("w");
    fs::write(dep_a.join("Cargo.toml"), "[package]\nname = \"dep-a\"\nversion = \"0.1.0\"\nedition = \"2021\"\n\n[dependencies]\ndep-b = { path = \"../dep_b\" }\n").expect("w");
    fs::write(dep_a.join("src/lib.rs"), "pub fn a_val() -> i32 { dep_b::b_val() + 1 }\n").expect("w");
    fs::write(
        app.join("Cargo.toml"),
        "[package]\nname = \"app\"\nversion = \"0.1.0\"\nedition = \"2021\"\n\n[dependencies]\ndep-a = { path = \"../dep_a\" }\ndep-b = { path = \"../dep_b\" }\nfake-xpath = { version = \"1.0\", features = [\"xpath\"] }\n",
    ).expect("w");
    fs::write(app.join("src/lib.rs"), "pub fn all() -> i32 { dep_a::a_val() + dep_b::b_val() }\n").expect("w");
    translate_crate(&app, &out, &MigrateOptions::default()).expect("translate app");
    let toml = fs::read_to_string(out.join("slime.toml")).expect("toml");
    assert!(
        toml.contains("dep_a = { path = \"deps/dep_a\" }") && toml.contains("dep_b = { path = \"deps/dep_b\" }"),
        "diamond dep dropped dep_b!\ntoml:\n{toml}"
    );
    assert!(out.join("deps/dep_b/slime.toml").is_file(), "deps/dep_b missing!");
    assert!(!toml.contains("fake_xpath"), "xpath feature falsely matched as path dep!\ntoml:\n{toml}");

    // 2. Extracted root struct field docs must not be dumped into lib.slime too.
    let cyc = root.join("cyc");
    let cyc_out = root.join("cyc_out");
    fs::create_dir_all(cyc.join("src")).expect("mkdir");
    fs::write(cyc.join("Cargo.toml"), "[package]\nname = \"cyc\"\nversion = \"0.1.0\"\nedition = \"2021\"\n").expect("w");
    fs::write(
        cyc.join("src/lib.rs"),
        "//! Crate doc.\nmod sub;\n\n/// Root struct.\npub struct Shared {\n    /// UNIQUE_FIELD_DOC_MARKER\n    pub val: i32,\n}\n\n/// After struct.\npub fn after() -> i32 { 1 }\n",
    ).expect("w");
    fs::write(cyc.join("src/sub.rs"), "use crate::Shared;\npub fn get(s: Shared) -> i32 { s.val }\n").expect("w");
    translate_crate(&cyc, &cyc_out, &MigrateOptions::default()).expect("translate cyc");
    let lib_sl = fs::read_to_string(cyc_out.join("src/lib.slime")).expect("lib.slime");
    let root_sl = fs::read_to_string(cyc_out.join("src/_crate_root.slime")).expect("_crate_root.slime");
    assert!(root_sl.contains("UNIQUE_FIELD_DOC_MARKER"), "field doc missing from _crate_root.slime");
    assert!(
        !lib_sl.contains("UNIQUE_FIELD_DOC_MARKER"),
        "extracted struct field doc duplicated into lib.slime!\nlib.slime:\n{lib_sl}"
    );

    // 3. `impl other::Error` must not be ripped out of lib.slime when root defines `struct Error`.
    let imp = root.join("imp");
    let imp_out = root.join("imp_out");
    fs::create_dir_all(imp.join("src")).expect("mkdir");
    fs::write(imp.join("Cargo.toml"), "[package]\nname = \"imp\"\nversion = \"0.1.0\"\nedition = \"2021\"\n").expect("w");
    fs::write(
        imp.join("src/lib.rs"),
        "mod sub;\npub mod other { pub struct Error; }\npub struct Error;\nimpl other::Error { pub fn foreign_marker() -> i32 { 9 } }\n",
    ).expect("w");
    fs::write(imp.join("src/sub.rs"), "use crate::Error;\npub fn use_err(_e: Error) {}\n").expect("w");
    translate_crate(&imp, &imp_out, &MigrateOptions::default()).expect("translate imp");
    let imp_lib = fs::read_to_string(imp_out.join("src/lib.slime")).expect("lib.slime");
    assert!(
        imp_lib.contains("foreign_marker"),
        "`impl other::Error` was falsely extracted from lib.slime by bare last segment name!\nlib.slime:\n{imp_lib}"
    );

    let _ = fs::remove_dir_all(&root);
}

#[test]
fn adv_index_assoc_const_ambiguity_and_slime_syntax_dups() {
    let rs = r#"
mod a {
    pub struct Foo;
    impl Foo {
        pub const X: bool = true;
    }
}
mod b {
    pub struct Foo;
    impl Foo {
        pub const X: u32 = 7;
    }
}
"#;
    let file = syn::parse_file(rs).expect("parse");
    let idx = CrateIndex::from_file(&file);
    assert_eq!(
        idx.assoc_const_type("Foo", "X"),
        None,
        "conflicting assoc consts across modules must return None, not first-wins!"
    );

    // Check slime-syntax `lib.slime` vs `_crate_root.slime` and actual `slime check` output.
    let root = temp_dir("syn_adv");
    let syn_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .expect("crates")
        .join("slime-syntax");
    let syn_out = root.join("syn_out");
    let rep = translate_crate(&syn_dir, &syn_out, &MigrateOptions::default()).expect("translate slime-syntax");
    let lib_sl = fs::read_to_string(syn_out.join("src/lib.slime")).expect("lib.slime");
    let root_sl_path = syn_out.join("src/_crate_root.slime");
    if root_sl_path.is_file() {
        let root_sl = fs::read_to_string(&root_sl_path).expect("_crate_root.slime");
        let lib_docs: std::collections::BTreeSet<&str> = lib_sl
            .lines()
            .map(str::trim)
            .filter(|l| l.starts_with("/// ") && l.len() > 25)
            .collect();
        let dups: Vec<&str> = root_sl
            .lines()
            .map(str::trim)
            .filter(|l| l.starts_with("/// ") && l.len() > 25 && lib_docs.contains(l))
            .collect();
        assert!(
            dups.is_empty(),
            "duplicated long doc lines between lib.slime and _crate_root.slime: {dups:?}"
        );
    }
    let sc = check_with_slime(&slime_bin(), &syn_out, false, rep.uses_trusted);
    assert!(
        !sc.summary.contains("E0202") && !sc.summary.contains("E0212"),
        "unexpected E0202/E0212:\n{}",
        sc.summary
    );
    let _ = fs::remove_dir_all(&root);
}
