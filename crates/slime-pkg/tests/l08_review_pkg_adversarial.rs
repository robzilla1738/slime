//! Independent blind adversarial tests for L08 package-level `resources` isolation
//! (dependency package reading its own declared resource, and whitespace bypass prevention).

use slime_pkg::{compile_package, CompilePkgOptions};
use slime_vm::Value;

fn temp_dir(tag: &str) -> std::path::PathBuf {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    let dir = std::env::temp_dir().join(format!("slime_l08_pkg_rev_{tag}_{}_{nanos}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("mkdir");
    dir
}

#[test]
fn adv_pkg_dependency_uses_own_declared_resource() {
    let ws = temp_dir("dep_res");
    let dep = ws.join("dep");
    let app = ws.join("app");
    std::fs::create_dir_all(dep.join("src")).expect("review test");
    std::fs::create_dir_all(app.join("src")).expect("review test");
    std::fs::write(dep.join("dep_table.bin"), [1u8, 2, 3, 4, 5]).expect("review test");
    std::fs::write(
        dep.join("slime.toml"),
        r#"resources = ["dep_table.bin"]

[package]
name = "dep"
version = "0.1.0"
edition = "0.5"

[lib]
path = "src/lib.slime"
"#,
    )
    .expect("review test");
    std::fs::write(
        dep.join("src/lib.slime"),
        r#"
pub fn dep_len() -> usize {
    comptime {
        let bytes = embed("dep_table.bin")
        bytes.len()
    }
}
"#,
    )
    .expect("review test");
    std::fs::write(
        app.join("slime.toml"),
        r#"[package]
name = "app"
version = "0.1.0"
edition = "0.5"

[dependencies]
dep = { path = "../dep" }

[[bin]]
name = "app"
path = "src/main.slime"
"#,
    )
    .expect("review test");
    std::fs::write(
        app.join("src/main.slime"),
        r#"
use dep.dep_len
pub fn main() -> usize {
    dep_len()
}
"#,
    )
    .expect("review test");
    let res = compile_package(&app, &CompilePkgOptions::default());
    let _ = std::fs::remove_dir_all(&ws);
    let pkg = res.expect("dependency using its OWN declared manifest resource must compile");
    let mut vm = slime_vm::Vm::new(&pkg.mir);
    assert_eq!(vm.call_by_name("main", vec![]).expect("review test"), Value::U64(5));
}

#[test]
fn adv_pkg_undeclared_embed_with_whitespace_in_derive_rejected() {
    let app = temp_dir("derive_ws");
    std::fs::create_dir_all(app.join("src")).expect("review test");
    std::fs::write(app.join("secret.txt"), "SHOULD_NOT_BE_READ").expect("review test");
    std::fs::write(
        app.join("slime.toml"),
        r#"[package]
name = "app"
version = "0.1.0"
edition = "0.5"

[[bin]]
name = "app"
path = "src/main.slime"
"#,
    )
    .expect("review test");
    std::fs::write(
        app.join("src/main.slime"),
        r#"
derive fn peek(info: TypeInfo) -> Items {
    let b = embed ("secret.txt")
    let mut out = items_new()
    out.items.push(item_const("SECRET_LEN", true, "usize", "{b.len()}usize", ""))
    out
}

@derive(peek)
struct S { a: i32 }

pub fn main() -> usize { SECRET_LEN }
"#,
    )
    .expect("review test");
    let res = compile_package(&app, &CompilePkgOptions::default());
    let _ = std::fs::remove_dir_all(&app);
    assert!(
        res.is_err(),
        "package `@derive_fn` with `embed (\"secret.txt\")` must be rejected when undeclared"
    );
}
