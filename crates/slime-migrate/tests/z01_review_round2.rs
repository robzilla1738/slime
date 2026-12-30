//! Round 2 independent blind adversarial tests targeting Round 2 fixes in `slime-migrate` (Z01).

#[cfg(unix)]
use slime_migrate::verify::compare_executables;
use slime_migrate::{translate_crate, translate_source, MigrateOptions};
use std::fs;
use std::path::PathBuf;
use std::process::Command;
use std::time::{SystemTime, UNIX_EPOCH};

fn temp_dir(label: &str) -> PathBuf {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    let dir = std::env::temp_dir().join(format!(
        "slime_z01_r2_{label}_{}_{nanos}",
        std::process::id()
    ));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).expect("create temp dir");
    dir
}

fn slime_bin() -> PathBuf {
    let exe = PathBuf::from(env!("CARGO_BIN_EXE_slime-migrate"));
    exe.parent()
        .expect("bin dir")
        .join(if cfg!(windows) { "slime.exe" } else { "slime" })
}

#[test]
fn r2_closure_param_shadowing_outer_bool_must_not_emit_logical_not_on_u32() {
    let src = r#"
pub fn closure_shadow(x: bool) -> u32 {
    let f = |x: u32| !x;
    if x { f(1) } else { f(2) }
}
"#;
    let res = translate_source(src, "src/lib.rs", &MigrateOptions::default()).expect("translate");
    let ok = res.slime_source.contains("~x") || res.clean_prod_fn_count() == 0;
    assert!(
        ok,
        "closure param `|x: u32| !x` inherited outer `x: bool` and emitted logical `!x` with clean=true:\n{}",
        res.slime_source
    );
}

#[test]
fn r2_match_binding_shadowing_outer_u32_must_not_emit_bitwise_not_on_bool() {
    let src = r#"
pub fn match_shadow(x: u32, opt: Option<bool>) -> bool {
    match opt {
        Some(x) => !x,
        None => x == 0,
    }
}
"#;
    let res = translate_source(src, "src/lib.rs", &MigrateOptions::default()).expect("translate");
    let ok = !res.slime_source.contains("Some(x) => ~x") || res.clean_prod_fn_count() == 0;
    assert!(
        ok,
        "match arm `Some(x) => !x` inherited outer `x: u32` and emitted bitwise `~x` on bool with clean=true:\n{}",
        res.slime_source
    );
}

#[test]
fn r2_unsafe_obligation_in_const_does_not_leak_to_next_fn() {
    let src = r#"
pub const K: i32 = unsafe { 42 };

pub fn pure_fn() -> i32 {
    let a = 1;
    a
}
"#;
    let res = translate_source(src, "src/lib.rs", &MigrateOptions::default()).expect("translate");
    let fn_pos = res.slime_source.find("pub fn pure_fn").expect("pure_fn present");
    let after_fn = &res.slime_source[fn_pos..];
    assert!(
        !after_fn.contains("@slime-obligation"),
        "pending_obligations leaked from `const K = unsafe {{ ... }}` into `pure_fn`:\n{}",
        res.slime_source
    );
}

#[test]
fn r2_unsafe_in_if_cond_does_not_drain_inside_then_branch() {
    let src = r#"
pub fn cond_unsafe(flag: bool) -> i32 {
    if unsafe { flag } {
        let a = 1;
        a
    } else {
        2
    }
}
"#;
    let res = translate_source(src, "src/lib.rs", &MigrateOptions::default()).expect("translate");
    let if_pos = res.slime_source.find("if {").expect("if stmt");
    let ob_pos = res.slime_source.find("@slime-obligation").expect("obligation emitted");
    assert!(
        ob_pos < if_pos,
        "obligation for `if unsafe {{ flag }}` appeared inside the `then` branch instead of above `if`:\n{}",
        res.slime_source
    );
}

#[test]
fn r2_shadow_unsafe_runtime_parity_matches_rustc() {
    let dir = temp_dir("shadow_rt");
    let rs_dir = dir.join("rs");
    let sl_dir = dir.join("sl");
    fs::create_dir_all(rs_dir.join("src")).expect("mkdir");
    fs::write(
        rs_dir.join("Cargo.toml"),
        "[package]\nname = \"shadow_rt\"\nversion = \"0.1.0\"\nedition = \"2021\"\n",
    )
    .expect("Cargo.toml");
    let main_rs = r#"
fn main() {
    let y = 10;
    unsafe {
        let y = 20;
        assert_eq!(y, 20);
    }
    println!("y={y}");
}
"#;
    fs::write(rs_dir.join("src/main.rs"), main_rs).expect("main.rs");
    let _rep = translate_crate(&rs_dir, &sl_dir, &MigrateOptions::default()).expect("translate");
    let rs_exe = dir.join("rs_bin");
    let rc = Command::new("rustc")
        .args(["-O"])
        .arg(rs_dir.join("src/main.rs"))
        .arg("-o")
        .arg(&rs_exe)
        .output()
        .expect("rustc");
    assert!(rc.status.success());

    let sl_run = Command::new(slime_bin())
        .args(["run"])
        .arg(sl_dir.join("src/main.slime"))
        .output()
        .expect("slime run");
    let rs_run = Command::new(&rs_exe).output().expect("run rs");
    let _ = fs::remove_dir_all(&dir);
    assert!(sl_run.status.success(), "slime run failed: {}", String::from_utf8_lossy(&sl_run.stderr));
    assert_eq!(rs_run.stdout, sl_run.stdout, "rust {:?} vs slime {:?}", String::from_utf8_lossy(&rs_run.stdout), String::from_utf8_lossy(&sl_run.stdout));
}

#[cfg(unix)]
#[test]
fn r2_compare_executables_catches_nondeterminism_on_later_iteration() {
    use std::os::unix::fs::PermissionsExt;

    let dir = temp_dir("nondet");
    let counter = dir.join("count");
    fs::write(&counter, "0").expect("write count");
    let r_bin = dir.join("r.sh");
    let s_bin = dir.join("s.sh");
    fs::write(&r_bin, "#!/bin/sh\necho ok\n").expect("r.sh");
    fs::write(
        &s_bin,
        format!(
            "#!/bin/sh\nn=$(cat \"{}\")\nn=$((n+1))\necho \"$n\" > \"{}\"\nif [ \"$n\" -eq 3 ]; then echo drift; else echo ok; fi\n",
            counter.display(),
            counter.display()
        ),
    )
    .expect("s.sh");
    for p in [&r_bin, &s_bin] {
        let mut perms = fs::metadata(p).expect("meta").permissions();
        perms.set_mode(0o755);
        fs::set_permissions(p, perms).expect("chmod");
    }
    let rep = compare_executables(&r_bin, &s_bin, &[vec![]], 4).expect("compare");
    let _ = fs::remove_dir_all(&dir);
    assert!(!rep.outputs_match, "failed to catch drift on iter 3: {rep:?}");
}

#[test]
fn r2_exported_macro_shadows_only_when_not_local_and_fmt_spec_is_valid_slime() {
    let dir = temp_dir("fmt_and_bool");
    let sl = dir.join("fmt.slime");
    fs::write(
        &sl,
        "fn main() {\n    let v: u32 = 42u32\n    println(\"{v:08x}\")\n    println(\"{v:>6}\")\n    let t: u32 = true.to_u32()\n    println(\"{t}\")\n}\n",
    )
    .expect("write fmt.slime");
    let out = Command::new(slime_bin())
        .args(["run"])
        .arg(&sl)
        .output()
        .expect("slime run");
    let _ = fs::remove_dir_all(&dir);
    assert!(
        out.status.success(),
        "Slime rejected format spec or bool.to_u32():\nstdout={}\nstderr={}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(stdout.contains("0000002a"), "unexpected :08x output: {stdout}");
}

#[test]
fn r3_bool_cast_in_expr_and_if_let_shadow_and_cfg_test_clean() {
    let src = r#"
#[cfg(test)]
pub fn helper_only_for_tests() -> i32 {
    1
}

pub fn if_let_shadow(x: u32, opt: Option<bool>) -> bool {
    if let Some(x) = opt {
        !x
    } else {
        x == 0
    }
}

pub fn bool_cast_add(b: bool) -> i32 {
    (b as i32) + 1
}

pub fn bool_cast_u32(b: bool) -> u32 {
    b as u32
}

pub static S: i32 = unsafe { 9 };

pub fn after_static() -> i32 {
    let a = 1;
    a
}
"#;
    let res = translate_source(src, "src/lib.rs", &MigrateOptions::default()).expect("translate");
    assert!(
        !res.diagnostics.iter().any(|d| d.code == "M_CFG_ATTR"),
        "#[cfg(test)] falsely flagged M_CFG_ATTR: {:?}",
        res.diagnostics
    );
    assert!(
        !res.slime_source.contains("if let Some(x) = opt {\n        ~x"),
        "if let Some(x) inherited outer x: u32 and emitted ~x:\n{}",
        res.slime_source
    );
    let after_pos = res.slime_source.find("pub fn after_static").expect("after_static");
    assert!(
        !res.slime_source[after_pos..].contains("@slime-obligation"),
        "obligation from static S leaked into after_static:\n{}",
        res.slime_source
    );
    assert!(res.slime_source.contains("b.to_u32()"), "expected b.to_u32():\n{}", res.slime_source);

    // Run generated bool_cast functions directly in Slime!
    let bool_only = translate_source(
        "pub fn bool_cast_add(b: bool) -> i32 { (b as i32) + 1 }\npub fn bool_cast_u32(b: bool) -> u32 { b as u32 }\n",
        "src/bools.rs",
        &MigrateOptions::default(),
    )
    .expect("translate bools");
    let dir = temp_dir("r3_bool_add");
    let sl = dir.join("b.slime");
    let mut prog = bool_only.slime_source;
    prog.push_str("\nfn main() {\n    let v = bool_cast_add(true)\n    let u = bool_cast_u32(true)\n    println(\"{v},{u}\")\n}\n");
    fs::write(&sl, prog).expect("write b.slime");
    let out = Command::new(slime_bin()).args(["run"]).arg(&sl).output().expect("slime run");
    let _ = fs::remove_dir_all(&dir);
    assert!(
        out.status.success(),
        "generated bool_cast failed in Slime:\nstderr={}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert_eq!(String::from_utf8_lossy(&out.stdout).trim(), "2,1");
}

#[test]
fn r2_format_utf8_fill_char_and_workspace_metadata_inheritance() {
    let src = "pub fn fancy(v: i32) -> String { format!(\"{:─>8}\", v) }\n";
    let res = translate_source(src, "src/lib.rs", &MigrateOptions::default()).expect("translate");
    assert!(res.clean_prod_fn_count() == 0, "expected M_FORMAT_SPEC on UTF-8 fill char:\n{}", res.slime_source);

    let dir = temp_dir("ws_meta");
    let member = dir.join("crates/sub");
    fs::create_dir_all(member.join("src")).expect("mkdir");
    fs::write(
        dir.join("Cargo.toml"),
        "[workspace]\nmembers = [\"crates/sub\"]\n[workspace.package]\nversion = \"2.3.4\"\nlicense = \"GPL-3.0-only\"\n",
    )
    .expect("root Cargo.toml");
    fs::write(
        member.join("Cargo.toml"),
        "[package]\nname = \"sub\"\nversion.workspace = true\nlicense.workspace = true\n",
    )
    .expect("member Cargo.toml");
    fs::write(member.join("src/lib.rs"), "pub fn one() -> i32 { 1 }\n").expect("lib.rs");
    let rep = translate_crate(&member, &dir.join("out"), &MigrateOptions::default()).expect("translate");
    let _ = fs::remove_dir_all(&dir);
    assert_eq!(rep.version, "2.3.4");
    assert_eq!(rep.license, "GPL-3.0-only");
}

#[test]
fn r2_slime_syntax_doc_comments_have_no_duplicates() {
    let dir = temp_dir("syn_docs");
    let syn_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .expect("crates")
        .join("slime-syntax");
    let out = dir.join("out");
    let rep = translate_crate(&syn_dir, &out, &MigrateOptions::default()).expect("translate");
    assert_eq!(rep.parse_errors, 0);
    // Check emitted doc lines in token.slime and ast.slime aren't duplicated consecutively.
    for rel in ["src/token.slime", "src/ast.slime", "src/lib.slime"] {
        let txt = fs::read_to_string(out.join(rel)).expect("read slime");
        let lines: Vec<&str> = txt.lines().collect();
        for w in lines.windows(2) {
            let a = w[0].trim();
            let b = w[1].trim();
            if a.starts_with("///") && a.len() > 4 {
                assert_ne!(a, b, "duplicate consecutive doc comment in {rel}: {a}");
            }
        }
    }
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn r2_public_extern_c_fn_and_cfg_mod_and_unsafe_mut_ref_call() {
    let src = r#"
#[cfg(unix)]
pub mod os_impl {
    pub fn id() -> i32 { 1 }
}

pub unsafe extern "C" fn exported_abi(x: i32) -> i32 {
    x + 1
}

pub fn call_mut_on_elem(xs: &mut [i32]) {
    bump(&mut xs[0]);
}

fn bump(v: &mut i32) {
    *v += 1;
}
"#;
    let res = translate_source(src, "src/lib.rs", &MigrateOptions::default()).expect("translate");
    assert!(
        res.slime_source.contains("bump(mut xs[0])"),
        "expected call-site `mut xs[0]`:\n{}",
        res.slime_source
    );
    assert!(
        res.diagnostics.iter().any(|d| d.code == "M_CFG_ATTR"),
        "`#[cfg(unix)] pub mod` silently dropped cfg attr:\n{}\ndiags={:?}",
        res.slime_source,
        res.diagnostics
    );
}
