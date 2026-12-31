//! Independent blind adversarial tests for D06 package checking, lowering, and features.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use slime_check::PointerWidth;
use slime_diagnostics::SourceMap;
use slime_lower::BuildProfile;
use slime_pkg::{
    compile_package_with_target_and_features, AbiExports, CompilePkgOptions, TargetKind,
};

static COUNTER: AtomicU64 = AtomicU64::new(0);

fn temp_ws(label: &str) -> PathBuf {
    let id = COUNTER.fetch_add(1, Ordering::Relaxed);
    let dir = std::env::temp_dir().join(format!(
        "slime_d06_rev_pkg_{label}_{}_{id}",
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
    compile_package_with_target_and_features(
        pkg_dir,
        &opts,
        Some(target_id),
        &feats,
        &mut SourceMap::new(),
    )
}

#[test]
fn pointer_width_matches_32bit_native_and_64bit_wasm_triples() {
    let ws = temp_ws("ptr_width");
    let pkg = ws.join("app");
    write_pkg(&pkg, "app", "", "pub fn main() -> i32 { 0 }\n");

    let rv32 = compile_for(&pkg, TargetKind::Native, "riscv32-none-elf", &[]).expect("rv32");
    assert_eq!(rv32.check.pointer_width, PointerWidth::W32);

    let thumb = compile_for(&pkg, TargetKind::Native, "thumbv7em-none-eabihf", &[]).expect("thumb");
    assert_eq!(thumb.check.pointer_width, PointerWidth::W32);

    let wasm64 = compile_for(&pkg, TargetKind::Web, "wasm64-unknown-unknown", &[]).expect("wasm64");
    assert_eq!(wasm64.check.pointer_width, PointerWidth::W64);

    let _ = fs::remove_dir_all(&ws);
}

#[test]
fn unconditional_impl_drop_with_conditional_siblings_and_impl_methods_stay_active() {
    let ws = temp_ws("drop_impl");
    let pkg = ws.join("app");
    write_pkg(
        &pkg,
        "app",
        "",
        r#"
struct Handle {
    fd: i32,
}

trait Drop {
    fn drop(mut self)
}

impl Drop for Handle {
    @when(target.os == "linux")
    fn drop(mut self) {
        self.fd = self.fd + 1
    }

    @when(target.os != "linux")
    fn drop(mut self) {
        self.fd = 0
    }
}

impl Handle {
    @when(target.os == "linux")
    fn linux_only(self) -> i32 {
        self.fd
    }

    fn always_available(self) -> i32 {
        self.fd + 1
    }
}

pub fn main() -> i32 {
    let h = Handle { fd: 3 }
    h.always_available()
}
"#,
    );

    let mac = compile_for(&pkg, TargetKind::Native, "macos-arm64", &[]).expect("macos compile");
    assert_eq!(
        mac.mir.user_drops.struct_drops.len(),
        1,
        "unconditional impl Drop with conditional drop siblings must stay registered on macos"
    );

    let _ = fs::remove_dir_all(&ws);
}

#[test]
fn non_monotone_module_impl_mod_and_test_are_rejected_with_e0219() {
    let ws = temp_ws("non_monotone");
    let cases = [
        (
            "mod_attr",
            "@!when(!feature(\"slim\"))\npub fn main() -> i32 { 0 }\n",
        ),
        (
            "impl_attr",
            "struct S {}\n@when(!feature(\"slim\"))\nimpl S { fn hi(self) -> i32 { 1 } }\npub fn main() -> i32 { 0 }\n",
        ),
        (
            "submod_attr",
            "@when(!feature(\"slim\"))\nmod sub { pub fn hi() -> i32 { 1 } }\npub fn main() -> i32 { 0 }\n",
        ),
        (
            "test_attr",
            "@when(!feature(\"slim\"))\ntest \"removed\" { assert true }\npub fn main() -> i32 { 0 }\n",
        ),
    ];
    for (name, src) in cases {
        let pkg = ws.join(name);
        write_pkg(&pkg, name, "[features]\nslim = []\n", src);
        let errs = compile_for(&pkg, TargetKind::Native, "linux-x86_64-gnu", &[])
            .expect_err(&format!("{name} must fail with E0219"));
        assert!(
            errs.iter().any(|d| d.code.as_ref().is_some_and(|c| c.0 == "E0219")),
            "{name} expected E0219, got {errs:?}"
        );
    }

    let _ = fs::remove_dir_all(&ws);
}

#[test]
fn unguarded_method_assoc_fn_and_type_references_are_rejected_with_e0219() {
    let ws = temp_ws("unguarded_sites");
    let cases = [
        (
            "instance_method",
            r#"
struct Dev {}
impl Dev {
    @when(target.os == "linux")
    fn ping(self) -> i32 { 1 }
}
pub fn main() -> i32 {
    let d = Dev {}
    d.ping()
}
"#,
        ),
        (
            "assoc_fn",
            r#"
struct Dev {}
impl Dev {
    @when(target.os == "linux")
    fn open() -> i32 { 1 }
}
pub fn main() -> i32 {
    Dev.open()
}
"#,
        ),
        (
            "partial_sibling_method",
            r#"
struct Dev {}
impl Dev {
    @when(target.os == "linux")
    fn open(self) -> i32 { 1 }
    @when(target.os == "macos")
    fn open(self) -> i32 { 2 }
}
pub fn main() -> i32 {
    let d = Dev {}
    d.open()
}
"#,
        ),
        (
            "param_type",
            r#"
@when(target.os == "linux")
struct LinuxOnly { v: i32 }
pub fn use_it(x: LinuxOnly) -> i32 { 0 }
pub fn main() -> i32 { 0 }
"#,
        ),
        (
            "field_type",
            r#"
@when(target.os == "linux")
struct LinuxOnly { v: i32 }
struct Wrapper { inner: LinuxOnly }
pub fn main() -> i32 { 0 }
"#,
        ),
        (
            "enum_variant",
            r#"
@when(target.os == "linux")
enum LinuxEnum { A }
pub fn main() -> i32 {
    let _x = LinuxEnum.A
    0
}
"#,
        ),
    ];
    for (name, src) in cases {
        let pkg = ws.join(name);
        write_pkg(&pkg, name, "", src);
        let errs = compile_for(&pkg, TargetKind::Native, "windows-x86_64-msvc", &[])
            .expect_err(&format!("{name} must fail with E0219"));
        assert!(
            errs.iter().any(|d| d.code.as_ref().is_some_and(|c| c.0 == "E0219")),
            "{name} expected E0219, got {errs:?}"
        );
    }

    let _ = fs::remove_dir_all(&ws);
}

#[test]
fn conditional_sibling_visibility_and_generic_bounds_parity_enforced() {
    let ws = temp_ws("sig_parity");
    let cases = [
        (
            "fn_vis",
            r#"
@when(target.os == "linux")
pub fn api() -> i32 { 1 }
@when(target.os == "macos")
fn api() -> i32 { 2 }
pub fn main() -> i32 { 0 }
"#,
        ),
        (
            "const_vis",
            r#"
@when(target.os == "linux")
pub const MAGIC: i32 = 1
@when(target.os == "macos")
const MAGIC: i32 = 2
pub fn main() -> i32 { 0 }
"#,
        ),
        (
            "type_vis",
            r#"
@when(target.os == "linux")
pub type Word = i32
@when(target.os == "macos")
type Word = i32
pub fn main() -> i32 { 0 }
"#,
        ),
        (
            "fn_bounds",
            r#"
trait Tag {}
@when(target.os == "linux")
fn pick<T: Tag>(x: T) -> i32 { 1 }
@when(target.os == "macos")
fn pick<T>(x: T) -> i32 { 2 }
pub fn main() -> i32 { 0 }
"#,
        ),
    ];
    for (name, src) in cases {
        let pkg = ws.join(name);
        write_pkg(&pkg, name, "", src);
        let errs = compile_for(&pkg, TargetKind::Native, "linux-x86_64-gnu", &[])
            .expect_err(&format!("{name} must fail with E0219"));
        assert!(
            errs.iter().any(|d| d.code.as_ref().is_some_and(|c| c.0 == "E0219")),
            "{name} expected E0219, got {errs:?}"
        );
    }

    let _ = fs::remove_dir_all(&ws);
}

#[test]
fn dependency_feature_conditions_use_dependency_manifest_and_enabled_features() {
    let ws = temp_ws("dep_feat");
    let dep = ws.join("dep");
    let app = ws.join("app");
    fs::create_dir_all(dep.join("src")).expect("dep src");
    fs::write(
        dep.join("slime.toml"),
        "[package]\nname = \"dep\"\nversion = \"0.1.0\"\nedition = \"0.5\"\n[features]\ndep_feat = []\n",
    )
    .expect("dep toml");
    fs::write(
        dep.join("src/lib.slime"),
        r#"
@when(feature("dep_feat"))
pub fn dep_val() -> i32 { 42 }

pub fn call_dep() -> i32 {
    when feature("dep_feat") { dep_val() } else { 0 }
}
"#,
    )
    .expect("dep lib");

    write_pkg(
        &app,
        "app",
        "[dependencies]\ndep = { path = \"../dep\", features = [\"dep_feat\"] }\n",
        "use dep.call_dep\npub fn main() -> i32 { call_dep() }\n",
    );

    let compiled = compile_for(&app, TargetKind::Native, "linux-x86_64-gnu", &[])
        .expect("app using dependency with dep_feat must compile");
    let mut vm = slime_vm::Vm::new(&compiled.mir);
    assert_eq!(vm.call_by_name("main", vec![]), Ok(slime_vm::Value::I32(42)));

    let _ = fs::remove_dir_all(&ws);
}
