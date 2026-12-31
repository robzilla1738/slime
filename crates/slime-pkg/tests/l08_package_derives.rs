//! Package-level tests for L08 `@derive_fn` expansion, `slime.toml` `resources`
//! enforcement, and declaration-blaming diagnostic remapping.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};

use slime_diagnostics::SourceMap;
use slime_pkg::{compile_package, compile_package_with_sources, CompilePkgOptions};
use slime_vm::{Value, Vm};

static NEXT_ID: AtomicUsize = AtomicUsize::new(0);

struct TempPkg(PathBuf);

impl TempPkg {
    fn new(name: &str) -> Self {
        let id = NEXT_ID.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!(
            "slime_l08_pkg_{}_{}_{}",
            name,
            std::process::id(),
            id
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(dir.join("src")).expect("create src dir");
        fs::create_dir_all(dir.join("assets")).expect("create assets dir");
        Self(dir)
    }

    fn write(&self, rel: &str, body: &str) {
        let path = self.0.join(rel);
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).expect("create parent");
        }
        fs::write(path, body).expect("write file");
    }

    fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for TempPkg {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

const DERIVE_WITH_ASSET_SRC: &str = r#"
@derive_fn
fn ScaleFromAsset(info: TypeInfo) -> Items {
    let raw = embed("assets/scale.txt")
    let mut out = items_new()
    let mut factor = 1u32
    if raw.len() > 0usize {
        factor = raw[0usize].to_u32() - 48u32
    }
    let mut body = Vec.new()
    body.push("self.x * {factor}u32")
    let mut ps = Vec.new()
    ps.push(param("self", ""))
    out.items.push(item_method(info.name.as_str(), "scaled", true, ps, "u32", body, ""))
    out
}

@derive(ScaleFromAsset)
struct Meter {
    x: u32,
}

pub fn main() -> u32 {
    let m = Meter { x: 7u32 }
    m.scaled()
}
"#;

#[test]
fn package_derive_reads_declared_manifest_resource() {
    let pkg = TempPkg::new("declared_res");
    pkg.write(
        "slime.toml",
        r#"
resources = ["assets/scale.txt"]

[package]
name = "l08_demo"
version = "0.1.0"
edition = "0.5"

[[bin]]
name = "l08_demo"
path = "src/main.slime"
"#,
    );
    pkg.write("assets/scale.txt", "6");
    pkg.write("src/main.slime", DERIVE_WITH_ASSET_SRC);

    let compiled = compile_package(pkg.path(), &CompilePkgOptions::default())
        .expect("package with declared resource should compile");
    let mut vm = Vm::new(&compiled.mir);
    let val = vm.call_by_name("main", vec![]).expect("run main");
    assert_eq!(val, Value::U32(42));

    // Updating the declared resource must invalidate the comptime cache key.
    pkg.write("assets/scale.txt", "8");
    let recompiled = compile_package(pkg.path(), &CompilePkgOptions::default())
        .expect("package with updated declared resource should recompile");
    let mut vm2 = Vm::new(&recompiled.mir);
    let val2 = vm2.call_by_name("main", vec![]).expect("run updated main");
    assert_eq!(val2, Value::U32(56));
}

#[test]
fn package_derive_rejects_undeclared_manifest_resource() {
    let pkg = TempPkg::new("undeclared_res");
    pkg.write(
        "slime.toml",
        r#"
[package]
name = "l08_demo_denied"
version = "0.1.0"
edition = "0.5"

[[bin]]
name = "l08_demo_denied"
path = "src/main.slime"
"#,
    );
    pkg.write("assets/scale.txt", "6");
    pkg.write("src/main.slime", DERIVE_WITH_ASSET_SRC);

    let mut sources = SourceMap::new();
    let diags = compile_package_with_sources(pkg.path(), &CompilePkgOptions::default(), &mut sources)
        .expect_err("undeclared resource must fail");
    assert!(
        diags.iter().any(|d| d.message.contains("not listed in `slime.toml` `resources`")),
        "unexpected diagnostics: {diags:#?}"
    );
    let span = diags[0].primary_span().expect("primary span");
    let (file, _, _) = sources.locate(span).expect("span resolves in original SourceMap");
    assert!(file.name().replace('\\', "/").ends_with("src/main.slime"), "got {}", file.name());
}

#[test]
fn package_derive_remaps_bad_field_error_to_declaration() {
    let pkg = TempPkg::new("bad_field");
    pkg.write(
        "slime.toml",
        r#"
[package]
name = "l08_blame"
version = "0.1.0"
edition = "0.5"

[[bin]]
name = "l08_blame"
path = "src/main.slime"
"#,
    );
    let src = r#"
@derive_fn
fn BadSum(info: TypeInfo) -> Items {
    let mut out = items_new()
    let mut body = Vec.new()
    body.push(String.from("self.ok + self.bad_text"))
    let mut ps = Vec.new()
    ps.push(param("self", ""))
    out.items.push(item_method(info.name.as_str(), "bad_add", true, ps, "i64", body, "bad_text"))
    out
}

@derive(BadSum)
struct Row {
    ok: i64,
    bad_text: String,
}

pub fn main() -> i64 {
    0
}
"#;
    pkg.write("src/main.slime", src);

    let mut sources = SourceMap::new();
    let diags = compile_package_with_sources(pkg.path(), &CompilePkgOptions::default(), &mut sources)
        .expect_err("type error in derived method must fail");
    let hit = diags
        .iter()
        .find(|d| d.notes.iter().any(|n| n.contains("origin: derive(BadSum) on Row")))
        .unwrap_or_else(|| panic!("expected remapped derive origin note, got: {diags:#?}"));
    let primary = hit.primary_span().expect("primary span");
    let (file, pos, _) = sources.locate(primary).expect("primary resolves in original SourceMap");
    assert!(file.name().replace('\\', "/").ends_with("src/main.slime"), "got {}", file.name());
    let expected_line = src.lines().position(|l| l.contains("@derive(BadSum)")).expect("attr line") + 1;
    let field_line = src.lines().position(|l| l.contains("bad_text: String")).expect("field line") + 1;
    assert!(
        pos.line == expected_line || pos.line == field_line,
        "expected line {expected_line} or {field_line}, got {} ({hit:#?})",
        pos.line
    );
}

#[test]
fn package_comptime_block_enforces_manifest_resources_and_invalidates() {
    let pkg = TempPkg::new("ct_block_res");
    pkg.write(
        "slime.toml",
        r#"
resources = ["assets/scale.txt"]

[package]
name = "l08_ct_pkg"
version = "0.1.0"
edition = "0.5"

[[bin]]
name = "l08_ct_pkg"
path = "src/main.slime"
"#,
    );
    pkg.write("assets/scale.txt", "6");
    let src = r#"
pub fn main() -> u32 {
    comptime {
        let raw = embed("assets/scale.txt")
        raw[0usize].to_u32() - 48u32
    }
}
"#;
    pkg.write("src/main.slime", src);

    let c1 = compile_package(pkg.path(), &CompilePkgOptions::default())
        .expect("declared resource in comptime block must compile");
    let mut vm1 = Vm::new(&c1.mir);
    assert_eq!(vm1.call_by_name("main", vec![]).expect("vm1"), Value::U32(6));

    pkg.write("assets/scale.txt", "9");
    let c2 = compile_package(pkg.path(), &CompilePkgOptions::default())
        .expect("updated resource in comptime block must recompile");
    let mut vm2 = Vm::new(&c2.mir);
    assert_eq!(vm2.call_by_name("main", vec![]).expect("vm2"), Value::U32(9));

    pkg.write(
        "slime.toml",
        r#"
[package]
name = "l08_ct_pkg"
version = "0.1.0"
edition = "0.5"

[[bin]]
name = "l08_ct_pkg"
path = "src/main.slime"
"#,
    );
    let errs = compile_package(pkg.path(), &CompilePkgOptions::default())
        .expect_err("omitting resource from slime.toml must fail comptime block");
    assert!(
        errs.iter().any(|d| d.code.as_ref().map(|c| c.as_str()) == Some("E0313")
            && d.message.contains("not listed in `slime.toml` `resources`")),
        "unexpected errs: {errs:#?}"
    );
}

#[test]
fn round2_dependency_package_uses_own_declared_resources_and_whitespace_blocked() {
    let root = TempPkg::new("dep_res_root");
    root.write(
        "dep/slime.toml",
        r#"
resources = ["dep_table.bin"]

[package]
name = "dep"
version = "0.1.0"
edition = "0.5"
"#,
    );
    root.write("dep/dep_table.bin", "ABC");
    root.write(
        "dep/src/lib.slime",
        r#"
pub fn dep_len() -> usize {
    comptime {
        embed("dep_table.bin").len()
    }
}
"#,
    );
    root.write(
        "slime.toml",
        r#"
[package]
name = "app"
version = "0.1.0"
edition = "0.5"

[dependencies]
dep = { path = "dep" }

[[bin]]
name = "app"
path = "src/main.slime"
"#,
    );
    root.write(
        "src/main.slime",
        r#"
use dep.dep_len

pub fn main() -> usize {
    dep_len()
}
"#,
    );
    let compiled = compile_package(root.path(), &CompilePkgOptions::default())
        .expect("dependency package must use its own declared resources");
    let mut vm = Vm::new(&compiled.mir);
    assert_eq!(vm.call_by_name("main", vec![]).expect("vm"), Value::U64(3));

    // Root listing `dep_table.bin` must NOT grant access to `dep` when `dep` omits it.
    root.write(
        "dep/slime.toml",
        r#"
[package]
name = "dep"
version = "0.1.0"
edition = "0.5"
"#,
    );
    root.write(
        "slime.toml",
        r#"
resources = ["dep_table.bin"]

[package]
name = "app"
version = "0.1.0"
edition = "0.5"

[dependencies]
dep = { path = "dep" }

[[bin]]
name = "app"
path = "src/main.slime"
"#,
    );
    let denied = compile_package(root.path(), &CompilePkgOptions::default())
        .expect_err("root resources must not leak into dependency package");
    assert!(
        denied.iter().any(|d| d.code.as_ref().map(|c| c.as_str()) == Some("E0313")
            && d.message.contains("slime.toml")),
        "unexpected denied errs: {denied:#?}"
    );

    // Whitespace before `(` in `embed ("secret.txt")` must still be rejected by slime-pkg.
    let ws = TempPkg::new("ws_res");
    ws.write(
        "slime.toml",
        r#"
[package]
name = "ws_pkg"
version = "0.1.0"
edition = "0.5"

[[bin]]
name = "ws_pkg"
path = "src/main.slime"
"#,
    );
    ws.write("secret.txt", "nope");
    ws.write(
        "src/main.slime",
        r#"
pub fn main() -> usize {
    comptime {
        embed ("secret.txt").len()
    }
}
"#,
    );
    let ws_errs = compile_package(ws.path(), &CompilePkgOptions::default())
        .expect_err("whitespace embed bypass must be rejected");
    assert!(
        ws_errs.iter().any(|d| d.code.as_ref().map(|c| c.as_str()) == Some("E0313")
            && d.message.contains("slime.toml")),
        "unexpected ws errs: {ws_errs:#?}"
    );
}
