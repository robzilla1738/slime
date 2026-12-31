//! Integration tests for D06 multi-target builds and additive feature pairs.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use slime_diagnostics::SourceMap;
use slime_lower::BuildProfile;
use slime_pkg::{
    check_feature_monotonicity, compile_package_with_target_and_features,
    evaluate_all_feature_pairs, validate_feature_token, AbiExports, CompilePkgOptions,
    FeaturePairOutcome, Manifest, TargetKind,
};
use slime_vm::{Value, Vm};

static COUNTER: AtomicU64 = AtomicU64::new(0);

fn temp_ws(label: &str) -> PathBuf {
    let id = COUNTER.fetch_add(1, Ordering::Relaxed);
    let dir = std::env::temp_dir().join(format!(
        "slime_d06_{label}_{}_{id}",
        std::process::id()
    ));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).expect("create temp workspace");
    dir
}

fn write_pkg(dir: &Path, name: &str, extra_toml: &str, src: &str) {
    fs::create_dir_all(dir.join("src")).expect("create src");
    let toml = format!(
        "[package]\nname = \"{name}\"\nversion = \"0.1.0\"\nedition = \"0.5\"\n{extra_toml}\n"
    );
    fs::write(dir.join("slime.toml"), toml).expect("write slime.toml");
    fs::write(dir.join("src/main.slime"), src).expect("write src/main.slime");
}

fn compile_for(
    pkg_dir: &Path,
    target_kind: TargetKind,
    target_id: &str,
    features: &[&str],
) -> Result<slime_pkg::CompiledPackage, Vec<slime_diagnostics::Diagnostic>> {
    let feats: Vec<String> = features.iter().map(|s| (*s).to_owned()).collect();
    let opts = CompilePkgOptions {
        target: target_kind,
        profile: BuildProfile::Release,
        locked: false,
        offline: true,
        abi_exports: AbiExports::ExplicitOnly,
    };
    compile_package_with_target_and_features(pkg_dir, &opts, Some(target_id), &feats, &mut SourceMap::new())
}

#[test]
fn one_package_builds_for_native_wasm_bare_metal_and_two_oses_with_distinct_host_calls() {
    let ws = temp_ws("five_targets");
    let pkg = ws.join("portable_app");
    let src = r#"
@when(target.os == "linux")
extern "c" {
    fn linux_host_id(x: i32) -> i32
}

@when(target.os == "macos")
extern "c" {
    fn macos_host_id(x: i32) -> i32
}

@when(target.os == "windows")
extern "c" {
    fn win_host_id(x: i32) -> i32
}

@when(target.os == "linux")
fn host_code(x: i32) -> i32 {
    linux_host_id(x)
}

@when(target.os == "macos")
fn host_code(x: i32) -> i32 {
    macos_host_id(x)
}

@when(target.os == "windows")
fn host_code(x: i32) -> i32 {
    win_host_id(x)
}

@when(target.family == "wasm")
fn host_code(x: i32) -> i32 {
    x + 30
}

@when(target.family == "bare_metal")
fn host_code(x: i32) -> i32 {
    x + 40
}

@when(target.os == "ios" || target.os == "android" || target.os == "freebsd")
fn host_code(x: i32) -> i32 {
    x + 50
}

pub fn run(x: i32) -> i32 {
    host_code(x)
}

pub fn main() -> i32 {
    when target.os == "browser" {
        run(1)
    } else when target.os == "none" {
        run(2)
    } else {
        0
    }
}
"#;
    write_pkg(&pkg, "portable_app", "trusted = true\n", src);

    let linux = compile_for(&pkg, TargetKind::Native, "linux-x86_64-gnu", &[]).expect("linux");
    let linux_externs: Vec<&str> = linux.mir.extern_fns.iter().map(|e| e.symbol.as_str()).collect();
    assert_eq!(linux_externs, vec!["linux_host_id"]);

    let macos = compile_for(&pkg, TargetKind::Native, "macos-arm64", &[]).expect("macos");
    let macos_externs: Vec<&str> = macos.mir.extern_fns.iter().map(|e| e.symbol.as_str()).collect();
    assert_eq!(macos_externs, vec!["macos_host_id"]);

    let win = compile_for(&pkg, TargetKind::Native, "windows-x86_64-msvc", &[]).expect("windows");
    let win_externs: Vec<&str> = win.mir.extern_fns.iter().map(|e| e.symbol.as_str()).collect();
    assert_eq!(win_externs, vec!["win_host_id"]);

    let wasm = compile_for(&pkg, TargetKind::Web, "wasm32-browser", &[]).expect("wasm");
    assert!(wasm.mir.extern_fns.is_empty(), "wasm must emit zero host externs");
    let mut vm_w = Vm::new(&wasm.mir);
    assert_eq!(vm_w.call_by_name("main", vec![]), Ok(Value::I32(31)));

    let bare = compile_for(&pkg, TargetKind::Native, "riscv32-none-elf", &[]).expect("bare metal");
    assert!(bare.mir.extern_fns.is_empty(), "bare metal must emit zero host externs");
    let mut vm_b = Vm::new(&bare.mir);
    assert_eq!(vm_b.call_by_name("main", vec![]), Ok(Value::I32(42)));

    let _ = fs::remove_dir_all(&ws);
}

#[test]
fn typing_mistakes_in_inactive_branches_are_caught_on_this_target() {
    let ws = temp_ws("inactive_type_errors");

    // 1. Wrong type in another OS's @when function.
    let p1 = ws.join("bad_fn");
    write_pkg(
        &p1,
        "bad_fn",
        "",
        r#"
@when(target.os == "none")
fn bare_only() -> i32 {
    "wrong_type"
}
pub fn main() -> i32 { 0 }
"#,
    );
    let errs = compile_for(&p1, TargetKind::Native, "macos-arm64", &[]).expect_err("must catch typo");
    assert!(errs.iter().any(|d| d.code.as_ref().is_some_and(|c| c.0 == "E0301")), "{errs:?}");

    // 2. Unknown identifier in inactive `when` expression branch.
    let p2 = ws.join("bad_when_expr");
    write_pkg(
        &p2,
        "bad_when_expr",
        "",
        r#"
pub fn main() -> i32 {
    when target.arch == "wasm32" {
        missing_symbol_for_wasm()
    } else {
        0
    }
}
"#,
    );
    let errs = compile_for(&p2, TargetKind::Native, "linux-x86_64-gnu", &[]).expect_err("must catch name error");
    assert!(errs.iter().any(|d| d.code.as_ref().is_some_and(|c| c.0 == "E0211")), "{errs:?}");

    // 3. Undeclared feature typo inside inactive branch.
    let p3 = ws.join("bad_feat");
    write_pkg(
        &p3,
        "bad_feat",
        "[features]\ntls = []\n",
        r#"
pub fn main() -> i32 {
    when feature("tla") { 1 } else { 0 }
}
"#,
    );
    let errs = compile_for(&p3, TargetKind::Native, "linux-x86_64-gnu", &[]).expect_err("must catch undeclared feature");
    assert!(errs.iter().any(|d| d.code.as_ref().is_some_and(|c| c.0 == "E0218")), "{errs:?}");

    // 4. Typing mistake inside inactive @when test block.
    let p4 = ws.join("bad_test");
    write_pkg(
        &p4,
        "bad_test",
        "",
        r#"
@when(target.os == "windows")
test "windows only" {
    let flag: bool = 42
    assert flag
}
pub fn main() -> i32 { 0 }
"#,
    );
    let errs = compile_for(&p4, TargetKind::Native, "macos-arm64", &[]).expect_err("must catch test type error");
    assert!(errs.iter().any(|d| d.code.as_ref().is_some_and(|c| c.0 == "E0301")), "{errs:?}");

    let _ = fs::remove_dir_all(&ws);
}

#[test]
fn guards_reject_unprotected_calls_overlaps_sig_mismatches_and_subtractive_features() {
    let ws = temp_ws("guard_errors");

    // 1. Unconditional call to Linux-only function.
    let p1 = ws.join("unguarded");
    write_pkg(
        &p1,
        "unguarded",
        "",
        r#"
@when(target.os == "linux")
fn linux_only() -> i32 { 1 }
pub fn main() -> i32 { linux_only() }
"#,
    );
    let errs = compile_for(&p1, TargetKind::Native, "linux-x86_64-gnu", &[]).expect_err("unguarded call must fail");
    assert!(errs.iter().any(|d| d.code.as_ref().is_some_and(|c| c.0 == "E0219")), "{errs:?}");

    // 2. Overlapping feature siblings without `conflicts`.
    let p2 = ws.join("overlap");
    write_pkg(
        &p2,
        "overlap",
        "[features]\na = []\nb = []\n",
        r#"
@when(feature("a"))
fn pick() -> i32 { 1 }
@when(feature("b"))
fn pick() -> i32 { 2 }
pub fn main() -> i32 { 0 }
"#,
    );
    let errs = compile_for(&p2, TargetKind::Native, "linux-x86_64-gnu", &["a"]).expect_err("overlap must fail");
    assert!(errs.iter().any(|d| d.code.as_ref().is_some_and(|c| c.0 == "E0219")), "{errs:?}");

    // 3. Signature mismatch across conditional siblings.
    let p3 = ws.join("sig_mismatch");
    write_pkg(
        &p3,
        "sig_mismatch",
        "",
        r#"
@when(target.os == "linux")
fn api() -> i32 { 1 }
@when(target.os == "macos")
fn api() -> i64 { 2 }
pub fn main() -> i32 { 0 }
"#,
    );
    let errs = compile_for(&p3, TargetKind::Native, "linux-x86_64-gnu", &[]).expect_err("sig mismatch must fail");
    assert!(errs.iter().any(|d| d.code.as_ref().is_some_and(|c| c.0 == "E0219")), "{errs:?}");

    // 4. Standalone negated feature condition violates "features only add".
    let p4 = ws.join("subtractive_item");
    write_pkg(
        &p4,
        "subtractive_item",
        "[features]\nslim = []\n",
        r#"
@when(!feature("slim"))
pub fn extra() -> i32 { 1 }
pub fn main() -> i32 { 0 }
"#,
    );
    let errs = compile_for(&p4, TargetKind::Native, "linux-x86_64-gnu", &[]).expect_err("negated standalone item must fail");
    assert!(errs.iter().any(|d| d.code.as_ref().is_some_and(|c| c.0 == "E0219")), "{errs:?}");

    // 5. Disabling manifest key & disabling feature token rejected.
    assert!(Manifest::parse(
        "[package]\nname = \"x\"\nversion = \"0.1.0\"\n[features]\nfast = { disables = [\"safe\"] }\n"
    )
    .expect_err("disables key forbidden")
    .contains("features only add"));
    assert!(validate_feature_token("!tls")
        .expect_err("negation token forbidden")
        .contains("features only add"));
    assert!(validate_feature_token("-tls").is_err());
    assert!(validate_feature_token("disable:tls").is_err());

    let _ = fs::remove_dir_all(&ws);
}

#[test]
fn unused_target_branch_emits_zero_mir_instructions_and_locals() {
    let ws = temp_ws("zero_mir");
    let small = ws.join("small");
    let big = ws.join("big");
    write_pkg(
        &small,
        "app",
        "",
        "pub fn main() -> i32 { 7 }\n",
    );
    let mut dead_stmts = String::new();
    for i in 0..40 {
        dead_stmts.push_str(&format!("        let v{i}: i32 = {i}\n"));
    }
    write_pkg(
        &big,
        "app",
        "",
        &format!(
            "@when(target.os == \"none\")\nfn unused_bare_helper() -> i32 {{\n{dead_stmts}        99\n}}\npub fn main() -> i32 {{\n    when target.os == \"none\" {{\n        unused_bare_helper()\n    }} else {{\n        7\n    }}\n}}\n"
        ),
    );
    let s_pkg = compile_for(&small, TargetKind::Native, "linux-x86_64-gnu", &[]).expect("small");
    let b_pkg = compile_for(&big, TargetKind::Native, "linux-x86_64-gnu", &[]).expect("big");
    assert_eq!(s_pkg.mir.functions.len(), b_pkg.mir.functions.len());
    assert_eq!(
        s_pkg.mir.func_by_name("main").expect("small main").blocks.len(),
        b_pkg.mir.func_by_name("main").expect("big main").blocks.len()
    );
    assert!(b_pkg.mir.func_by_name("unused_bare_helper").is_none());
    let _ = fs::remove_dir_all(&ws);
}

#[test]
fn every_feature_pair_across_20_packages_builds_or_refuses_with_named_reason() {
    let ws = temp_ws("matrix_20");
    let mut total_pairs = 0usize;
    let mut built_pairs = 0usize;
    let mut refused_pairs = 0usize;

    for idx in 0..20 {
        let pkg_dir = ws.join(format!("pkg_{idx:02}"));
        let conflict_block = if idx % 3 == 0 {
            "fast = { enables = [\"simd\"], conflicts = [\"tiny\"] }\ntiny = { enables = [], conflicts = [\"fast\"] }"
        } else {
            "fast = [\"simd\"]\ntiny = []"
        };
        let extra_toml = format!(
            "[features]\ndefault = [\"core\"]\ncore = []\nsimd = []\ntrace = []\n{conflict_block}\n"
        );
        let mutual_fn = if idx % 3 == 0 {
            r#"
@when(feature("fast"))
fn mode_val() -> i32 { 10 }
@when(feature("tiny"))
fn mode_val() -> i32 { 1 }
"#
        } else {
            r#"
fn mode_val() -> i32 {
    when feature("fast") { 10 } else when feature("tiny") { 1 } else { 0 }
}
"#
        };
        let src = if idx % 3 == 0 {
            format!(
                "{mutual_fn}\npub fn main() -> i32 {{\n    let a = when feature(\"trace\") {{ 2 }} else {{ 0 }}\n    let b = when feature(\"fast\") {{ mode_val() }} else when feature(\"tiny\") {{ mode_val() }} else {{ 0 }}\n    a + b\n}}\n"
            )
        } else {
            "pub fn main() -> i32 {\n    let a = when feature(\"core\") { 1 } else { 0 }\n    let b = when feature(\"simd\") { 2 } else { 0 }\n    let c = when feature(\"trace\") { 4 } else { 0 }\n    let d = when feature(\"fast\") { 8 } else { 0 }\n    let e = when feature(\"tiny\") { 16 } else { 0 }\n    a + b + c + d + e\n}\n".to_owned()
        };
        write_pkg(&pkg_dir, &format!("pkg_{idx:02}"), &extra_toml, &src);

        let manifest = Manifest::load(&pkg_dir.join("slime.toml")).expect("manifest loads");
        check_feature_monotonicity(&manifest, TargetKind::Native).expect("additive monotonicity");
        let results =
            evaluate_all_feature_pairs(&pkg_dir, TargetKind::Native, Some("linux-x86_64-gnu"))
                .expect("pair matrix ran");
        assert_eq!(results.len(), 21, "6 features => 21 unordered pairs (incl. singletons)");
        for row in results {
            total_pairs += 1;
            match row.outcome {
                FeaturePairOutcome::Enabled(set) => {
                    assert!(set.contains(&row.feature_a));
                    assert!(set.contains(&row.feature_b));
                    built_pairs += 1;
                }
                FeaturePairOutcome::Refused { code, reason } => {
                    assert!(!code.is_empty() && !reason.is_empty());
                    assert_eq!(code, "E0213", "unexpected refusal code for pkg_{idx:02}: {reason}");
                    refused_pairs += 1;
                }
            }
        }
    }

    assert_eq!(total_pairs, 420);
    assert_eq!(built_pairs, 413, "built={built_pairs}");
    assert_eq!(refused_pairs, 7, "7 conflict-marked packages x 1 (fast, tiny) conflict pair");
    let _ = fs::remove_dir_all(&ws);
}

#[test]
fn pointer_width_follows_resolved_target_profile() {
    let ws = temp_ws("ptr_width");
    let pkg_dir = ws.join("ptr_demo");
    write_pkg(
        &pkg_dir,
        "ptr_demo",
        "",
        "pub fn main() -> i32 { 0 }\n",
    );
    let rv32 = compile_for(&pkg_dir, TargetKind::Native, "riscv32-none-elf", &[])
        .expect("riscv32 should compile");
    assert_eq!(rv32.check.pointer_width, slime_check::PointerWidth::W32);
    let w64 = compile_for(&pkg_dir, TargetKind::Web, "wasm64-unknown-unknown", &[])
        .expect("wasm64 should compile");
    assert_eq!(w64.check.pointer_width, slime_check::PointerWidth::W64);
    let _ = fs::remove_dir_all(&ws);
}

#[test]
fn unconditional_drop_impl_with_conditional_first_method_keeps_drop() {
    let ws = temp_ws("drop_impl");
    let pkg_dir = ws.join("drop_demo");
    write_pkg(
        &pkg_dir,
        "drop_demo",
        "",
        r#"
struct Handle { id: i32 }
trait Drop {
    fn drop(mut self)
}
impl Drop for Handle {
    @when(target.os == "linux")
    fn drop(mut self) {}
    @when(target.os != "linux")
    fn drop(mut self) {}
}
impl Handle {
    @when(target.os == "linux")
    fn linux_trace(self) {}
    fn keep(self) -> i32 { self.id }
}
pub fn main() -> i32 {
    let h = Handle { id: 1 };
    h.keep()
}
"#,
    );
    let mac = compile_for(&pkg_dir, TargetKind::Native, "macos-arm64", &[])
        .expect("macos compile");
    assert!(
        mac.hir
            .impls
            .iter()
            .any(|imp| imp.trait_id.is_none() && imp.when_cond.is_none()),
        "unconditional inherent impl must not inherit first method's @when"
    );
    assert!(
        !mac.mir.user_drops.struct_drops.is_empty(),
        "conditional Drop impl siblings must stay registered on non-Linux targets"
    );
    let _ = fs::remove_dir_all(&ws);
}

#[test]
fn guards_cover_methods_assoc_fns_types_variants_non_monotone_and_parity() {
    let ws = temp_ws("r2_guards");

    let cases: &[(&str, &str, &str)] = &[
        (
            "method_call",
            "[features]\n",
            "struct Dev { x: i32 }\nimpl Dev {\n    @when(target.os == \"linux\")\n    fn linux_only(self) -> i32 { self.x }\n}\npub fn main() -> i32 { let d = Dev { x: 1 }; d.linux_only() }\n",
        ),
        (
            "assoc_call",
            "[features]\n",
            "struct Dev { x: i32 }\nimpl Dev {\n    @when(target.os == \"linux\")\n    fn linux_new() -> i32 { 1 }\n}\npub fn main() -> i32 { Dev.linux_new() }\n",
        ),
        (
            "param_type",
            "[features]\n",
            "@when(target.os == \"linux\")\nstruct LinOnly { x: i32 }\npub fn take(v: LinOnly) -> i32 { v.x }\npub fn main() -> i32 { 0 }\n",
        ),
        (
            "struct_field_type",
            "[features]\n",
            "@when(target.os == \"linux\")\nstruct LinOnly { x: i32 }\nstruct Wrap { inner: LinOnly }\npub fn main() -> i32 { 0 }\n",
        ),
        (
            "enum_variant",
            "[features]\n",
            "@when(target.os == \"linux\")\nenum LinEnum { A }\npub fn main() -> i32 { let _ = LinEnum.A; 0 }\n",
        ),
        (
            "mod_attr_neg",
            "[features]\nslim = []\n",
            "@!when(!feature(\"slim\"))\npub fn main() -> i32 { 0 }\n",
        ),
        (
            "impl_neg",
            "[features]\nslim = []\n",
            "struct S { x: i32 }\n@when(!feature(\"slim\"))\nimpl S {}\npub fn main() -> i32 { 0 }\n",
        ),
        (
            "mod_neg",
            "[features]\nslim = []\n",
            "@when(!feature(\"slim\"))\nmod sub {}\npub fn main() -> i32 { 0 }\n",
        ),
        (
            "test_neg",
            "[features]\nslim = []\n",
            "@when(!feature(\"slim\"))\ntest \"t\" { assert true }\npub fn main() -> i32 { 0 }\n",
        ),
        (
            "vis_mismatch",
            "[features]\n",
            "@when(target.os == \"linux\")\npub fn f() -> i32 { 1 }\n@when(target.os != \"linux\")\nfn f() -> i32 { 2 }\npub fn main() -> i32 { f() }\n",
        ),
        (
            "generic_bound_mismatch",
            "[features]\n",
            "trait Mark {}\n@when(target.os == \"linux\")\nfn f<T: Mark>(x: T) -> T { x }\n@when(target.os != \"linux\")\nfn f<T>(x: T) -> T { x }\npub fn main() -> i32 { 0 }\n",
        ),
        (
            "alias_generic_mismatch",
            "[features]\n",
            "@when(target.os == \"linux\")\ntype Boxed<T> = (T, i32)\n@when(target.os != \"linux\")\ntype Boxed = (i32, i32)\npub fn main() -> i32 { 0 }\n",
        ),
    ];

    for (name, features, src) in cases {
        let dir = ws.join(name);
        write_pkg(&dir, name, features, src);
        let diags = compile_for(&dir, TargetKind::Native, "linux-x86_64-gnu", &[])
            .expect_err(&format!("expected E0219 for {name}"));
        assert!(
            diags.iter().any(|d| d.code.as_ref().map(|c| c.0) == Some("E0219")),
            "{name}: expected E0219, got {diags:?}"
        );
    }

    let _ = fs::remove_dir_all(&ws);
}

#[test]
fn dependency_features_evaluate_against_dependency_manifest() {
    let ws = temp_ws("dep_features");
    write_pkg(
        &ws.join("dep"),
        "dep",
        "[features]\ndep_feat = []\n",
        "@when(feature(\"dep_feat\"))\npub fn bonus() -> i32 { 41 }\n@when(!feature(\"dep_feat\"))\npub fn bonus() -> i32 { 0 }\n",
    );
    write_pkg(
        &ws.join("app"),
        "app",
        "[dependencies]\ndep = { path = \"../dep\", features = [\"dep_feat\"] }\n",
        "use dep.bonus\npub fn main() -> i32 { bonus() + 1 }\n",
    );
    let compiled = compile_for(&ws.join("app"), TargetKind::Native, "linux-x86_64-gnu", &[])
        .expect("dep with dep_feat enabled should compile cleanly");
    let bonus = compiled
        .mir
        .functions
        .iter()
        .find(|f| f.name.ends_with("bonus"))
        .expect("active dep bonus function lowered");
    let mir_dump = format!("{bonus:?}");
    assert!(mir_dump.contains("41"), "expected dep_feat=true bonus body (41), got {mir_dump}");
    let _ = fs::remove_dir_all(&ws);
}

#[test]
fn transitive_manifest_enables_and_conflicts_guide_guard_solver() {
    let ws = temp_ws("transitive_enables");
    write_pkg(
        &ws.join("trans_pkg"),
        "trans_pkg",
        r#"[features]
a = ["b"]
b = ["c"]
c = []
x = { enables = [], conflicts = ["y"] }
y = { enables = [], conflicts = ["x"] }
ax = ["x"]
"#,
        r#"
@when(feature("c"))
fn only_c() -> i32 { 7 }

@when(feature("a"))
fn call_c() -> i32 { only_c() }

@when(feature("ax"))
fn pick() -> i32 { 1 }
@when(feature("y"))
fn pick() -> i32 { 2 }

pub fn main() -> i32 {
    let v1 = when feature("a") { call_c() } else { 0 }
    let v2 = when feature("ax") { pick() } else when feature("y") { pick() } else { 0 }
    v1 + v2
}
"#,
    );
    let compiled = compile_for(
        &ws.join("trans_pkg"),
        TargetKind::Native,
        "linux-x86_64-gnu",
        &["a", "ax"],
    )
    .expect("transitive enables and transitive conflict should satisfy guard solver");
    assert!(compiled.mir.func_by_name("call_c").is_some());
    assert!(compiled.mir.func_by_name("pick").is_some());
    let _ = fs::remove_dir_all(&ws);
}

#[test]
fn module_inner_when_reports_real_source_span() {
    let ws = temp_ws("mod_when_span");
    write_pkg(
        &ws.join("mod_span_pkg"),
        "mod_span_pkg",
        "[features]\nextra = []\n",
        "\n@!when(!feature(\"ghost\"))\npub fn main() -> i32 { 0 }\n",
    );
    let diags = compile_for(&ws.join("mod_span_pkg"), TargetKind::Native, "linux-x86_64-gnu", &[])
        .expect_err("expected E0218 and E0219 on @!when(!feature(\"ghost\"))");
    let e218 = diags
        .iter()
        .find(|d| d.code.as_ref().map(|c| c.0) == Some("E0218"))
        .expect("E0218 for undeclared feature");
    let e219 = diags
        .iter()
        .find(|d| d.code.as_ref().map(|c| c.0) == Some("E0219"))
        .expect("E0219 for non-additive @!when");
    for d in [e218, e219] {
        let span = d.labels.first().expect("primary label").span;
        assert_ne!(span, slime_diagnostics::Span::DUMMY, "dummy span on {d:?}");
        assert!(span.start >= 1 && span.end > span.start, "bad span {span:?} on {d:?}");
    }
    let _ = fs::remove_dir_all(&ws);
}
